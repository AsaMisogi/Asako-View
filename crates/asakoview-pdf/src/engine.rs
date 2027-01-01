use crate::{SaveTargetExpectation, edit, links, renderer, save, text};
use anyhow::{Context, Result, bail, ensure};
use asakoview_core::annotation::{LocalMark, NativeLayer};
use asakoview_core::{pdf_edit::*, tile::Region};
use asakoview_core::{
    tile::{Layer, PaintTicket, Priority, PriorityQueue, RasterKey, ViewportGen},
    *,
};
use async_channel::Sender;
use pdfium_render::prelude::*;
use std::{
    collections::{HashMap, VecDeque},
    env, fmt,
    path::PathBuf,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// 环境变量既可以指定目录也可以指定动态库。显式指定而路径错误时不要静默换成另一版本。
pub fn locate_pdfium() -> Result<PathBuf> {
    let name = Pdfium::pdfium_platform_library_name();
    // 旧版允许用户自定工具位置；显式配置的新路径优先，旧名仅供已有安装读取。
    if let Some(path) =
        env::var_os("ASAKOVIEW_PDFIUM_PATH").or_else(|| env::var_os("ASAKO_PDFIUM_PATH"))
    {
        let path = PathBuf::from(path);
        let file = if path.is_dir() {
            path.join(&name)
        } else {
            path
        };
        ensure!(
            file.is_file(),
            "ASAKOVIEW_PDFIUM_PATH 找不到 {}",
            file.display()
        );
        return Ok(file.canonicalize()?);
    }
    let exe = env::current_exe()?;
    let bin = exe.parent().context("程序没有所在目录")?;
    let cwd = env::current_dir()?;
    let mut folders = vec![bin.to_owned(), bin.join("runtime")];
    // 从资源管理器启动开发版本时，工作目录未必是仓库根目录。
    // 仅识别 Cargo 的 target 结构，不把未知上级目录加入动态库搜索范围。
    if let Some(target) = bin.ancestors().find(|p| p.ends_with("target"))
        && let Some(root) = target.parent()
    {
        folders.push(if root.ends_with("runtime") {
            root.to_owned()
        } else {
            root.join("runtime")
        });
    }
    folders.extend([cwd.join("runtime"), cwd]);
    for folder in folders {
        let file = folder.join(&name);
        if file.is_file() {
            return Ok(file.canonicalize()?);
        }
    }
    bail!(
        "找不到 {:?}，请运行 scripts/fetch-pdfium.ps1 或设置 ASAKOVIEW_PDFIUM_PATH",
        name
    )
}

#[derive(Debug)]
pub struct Cancelled;
impl fmt::Display for Cancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("视口已更新")
    }
}
impl std::error::Error for Cancelled {}

type Tx<T> = Sender<Result<T>>;

/// 增量结果严格按页序发送。上下文与 hits 逐项对应，只用于预览；
/// 跳转、标记仍以 PDFium 的命中框为准，不猜测文字在 PDF 中的字节偏移。
#[derive(Default)]
pub struct SearchBatch {
    pub hits: Vec<SearchMatch>,
    pub excerpts: Vec<String>,
}
enum SearchReply {
    All(Tx<Vec<SearchMatch>>),
    Live(Tx<SearchBatch>, Option<Instant>),
    Positions(Tx<text::PositionBatch>, Option<Instant>),
}
impl SearchReply {
    fn closed(&self) -> bool {
        match self {
            Self::All(tx) => tx.is_closed(),
            Self::Live(tx, _) => tx.is_closed(),
            Self::Positions(tx, _) => tx.is_closed(),
        }
    }
    fn full(&self) -> bool {
        match self {
            Self::All(_) => false,
            Self::Live(tx, _) => tx.is_full(),
            Self::Positions(tx, _) => tx.is_full(),
        }
    }
    fn publish(&mut self, scan: &mut text::Scan, done: bool) {
        let n = scan.positions.hits.len();
        // 每个流只有一个生产者。首个命中页立即送达，此后每 40ms 或 512 处合批。
        let due = |last: &mut Option<Instant>| {
            if n > 0
                && (done
                    || n >= 512
                    || last.is_none_or(|t| t.elapsed() >= Duration::from_millis(40)))
            {
                *last = Some(Instant::now());
                true
            } else {
                false
            }
        };
        match self {
            Self::All(tx) if done => {
                let _ = tx.try_send(Ok(std::mem::take(&mut scan.positions.hits)));
            }
            Self::Live(tx, last) => {
                if due(last) {
                    let _ = tx.try_send(Ok(SearchBatch {
                        hits: std::mem::take(&mut scan.positions.hits),
                        excerpts: std::mem::take(&mut scan.excerpts),
                    }));
                }
            }
            Self::Positions(tx, last) => {
                if due(last) {
                    let _ = tx.try_send(Ok(std::mem::take(&mut scan.positions)));
                }
            }
            _ => {}
        }
    }
}
use edit::export::{Part, Request};

/// 独立打开实际阅读文件，而不是 UI 还原过书名的路径。持有者负责 close。
pub struct ExportSource {
    pub meta: DocumentMetadata,
    pub stamp: storage::Version,
    pub layer: Option<NativeLayer>,
}
enum Job {
    Pin(DocumentId, bool, Tx<ExportSource>),
    Part(Arc<EditSnapshot>, usize, bool, Request, Tx<Part>),
    Open(PathBuf, Option<NativeLayer>, Tx<DocumentMetadata>),
    BackgroundOpen(PathBuf, Option<NativeLayer>, Tx<DocumentMetadata>),
    OpenStep,
    Export(
        Arc<EditSnapshot>,
        PdfExportOptions,
        Arc<AtomicBool>,
        Option<Sender<(usize, usize)>>,
        Tx<()>,
    ),
    ExportStep,
    Headers(
        DocumentId,
        usize,
        save::Stamp,
        Box<edit::header::Inventory>,
        Tx<Option<HeaderFooterSpec>>,
    ),
    ProbePage(Arc<EditSnapshot>, PageId, Tx<PdfEditProbe>),
    PreviewPage(
        Arc<EditSnapshot>,
        PageId,
        Region,
        ViewportGen,
        PaintTicket,
        Tx<Raster>,
    ),
    CommitEdit(
        Arc<EditSnapshot>,
        Option<(PathBuf, SaveTargetExpectation)>,
        Tx<CommitReceipt>,
    ),
    Save(
        DocumentId,
        Option<(PathBuf, SaveTargetExpectation)>,
        NativeLayer,
        Vec<LocalMark>,
        Tx<()>,
    ),
    // 物理操作和路径切换在同一条命令里，避免保存或打印看见半迁移状态。
    Rename(
        Vec<(DocumentId, PathBuf)>,
        Box<dyn Fn() -> Result<()> + Send>,
        Tx<()>,
    ),
    Rebind(DocumentId, Option<NativeLayer>, Tx<()>),
    CheckMarks(DocumentId, usize, Tx<bool>),
    Close(DocumentId, Tx<()>),
    PrintCopy(DocumentId, Tx<Option<(DocumentId, usize)>>),
    PrintPage(DocumentId, usize, (u32, u32), Tx<Raster>),
    Paint(RasterKey, ViewportGen, PaintTicket, Tx<Raster>),
    Text(DocumentId, usize, bool, Tx<PageText>),
    Links(DocumentId, usize, Tx<links::NativeLinks>),
    LinkTop(DocumentId, links::LinkLocation, Tx<Option<f64>>),
    Labels(DocumentId, Tx<Arc<toc::PageLabels>>),
    Previews(DocumentId, usize, Vec<i32>, Tx<Vec<String>>),
    Search {
        doc: DocumentId,
        query: String,
        batch: text::Scan,
        reply: SearchReply,
    },
}

impl Job {
    fn backpressured(&self) -> bool {
        matches!(self,Self::Search{reply,..} if !reply.closed() && reply.full())
    }
}
type Access = Arc<Mutex<HashMap<DocumentId, Option<edit::Restriction>>>>;
struct Inbox {
    tx: mpsc::Sender<(Priority, Job)>,
    access: Access,
}
static SHARED: Mutex<Weak<Inbox>> = Mutex::new(Weak::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// 按需创建，在 GPUI 中可放进 Global。clone 只复制投递端，最后一个投递端释放后线程退出。
#[derive(Clone)]
pub struct PdfEngine(Arc<Inbox>);
impl PdfEngine {
    /// 首次加载 DLL 可能涉及磁盘访问，应用应在后台调用。只有首次启动需要等待握手。
    pub fn new() -> Result<Self> {
        let mut shared = SHARED.lock().expect("PDF 线程注册表被破坏");
        if let Some(existing) = shared.upgrade() {
            return Ok(Self(existing));
        }
        let path = locate_pdfium()?;
        let (ready, init) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let access = Access::default();
        let permissions = access.clone();
        thread::Builder::new()
            .name("asakoview-pdf".into())
            .spawn(move || {
                let pdfium = match Pdfium::bind_to_library(&path) {
                    Ok(bindings) => Pdfium::new(bindings),
                    // 0.9.8 的动态绑定存于全局 OnceCell；只有已绑定时才允许 default 重用。
                    Err(PdfiumError::PdfiumLibraryBindingsAlreadyInitialized) => Pdfium::default(),
                    Err(error) => {
                        let _ = ready.send(Err(anyhow::anyhow!(
                            "加载 {} 失败: {error:?}",
                            path.display()
                        )));
                        return;
                    }
                };
                if ready.send(Ok(())).is_ok() {
                    worker(&pdfium, rx, permissions);
                }
            })?;
        init.recv().context("PDF 工作线程初始化中断")??;
        let inbox = Arc::new(Inbox { tx, access });
        *shared = Arc::downgrade(&inbox);
        Ok(Self(inbox))
    }
    /// 旧电子书副本可能只剩 PDF 中的原生批注，普通目录超链接不算笔记。
    pub fn has_reader_marks(&self, id: DocumentId) -> Reply<bool> {
        self.submit(Priority::Search, |tx| Job::CheckMarks(id, 0, tx))
    }
    /// 只有应用掌握某一本地标注层时才隐藏相应的 PDF 对象；普通 open 始终显示完整 PDF。
    pub fn open_layer(&self, path: PathBuf, layer: Option<NativeLayer>) -> Reply<DocumentMetadata> {
        self.submit(Priority::VisibleTile, |tx| Job::Open(path, layer, tx))
    }
    /// 仅供非前台会话恢复。排在可见图块、划词和缩略图之后，不改变主动打开的延迟。
    pub fn open_layer_background(
        &self,
        path: PathBuf,
        layer: Option<NativeLayer>,
    ) -> Reply<DocumentMetadata> {
        self.submit(Priority::Search, |tx| Job::BackgroundOpen(path, layer, tx))
    }
    /// 导出当前冻结草稿到新路径。调用方置 cancel=true 撤销，不改变当前文档或脏状态。
    pub fn pin_export(&self, id: DocumentId, extract: bool) -> Reply<ExportSource> {
        self.submit(Priority::Search, |tx| Job::Pin(id, extract, tx))
    }
    pub fn export_part(
        &self,
        s: Arc<EditSnapshot>,
        index: usize,
        marks: bool,
        req: Request,
    ) -> Reply<Part> {
        self.submit(Priority::Search, |tx| Job::Part(s, index, marks, req, tx))
    }

    pub fn export(
        &self,
        s: Arc<EditSnapshot>,
        options: PdfExportOptions,
        cancel: Arc<AtomicBool>,
    ) -> Reply<()> {
        self.export_tracked(s, options, cancel, None)
    }
    /// 保留旧调用接口。进度走容量一的覆盖式通知，不让 UI 反压 PDFium。
    pub fn export_tracked(
        &self,
        s: Arc<EditSnapshot>,
        options: PdfExportOptions,
        cancel: Arc<AtomicBool>,
        progress: Option<Sender<(usize, usize)>>,
    ) -> Reply<()> {
        self.submit(Priority::Search, |tx| {
            Job::Export(s, options, cancel, progress, tx)
        })
    }
    /// 修改权限与数字签名必须在进入编辑时检查，提交前仍会在新文件流上复查。
    pub fn check_edit(&self, id: DocumentId) -> Result<Option<edit::Restriction>> {
        self.0
            .access
            .lock()
            .unwrap()
            .get(&id)
            .copied()
            .context("文档已关闭")
    }
    pub fn headers(&self, id: DocumentId, stamp: save::Stamp) -> Reply<Option<HeaderFooterSpec>> {
        self.submit(Priority::Search, |tx| {
            Job::Headers(id, 0, stamp, Default::default(), tx)
        })
    }
    /// 读取源页，不含本轮草稿。关闭接收端可撤回排队中的探测或预览。
    pub fn probe_page(&self, s: Arc<EditSnapshot>, id: PageId) -> Reply<PdfEditProbe> {
        self.submit(Priority::Text, |tx| Job::ProbePage(s, id, tx))
    }
    pub fn preview_page(&self, s: Arc<EditSnapshot>, id: PageId, region: Region) -> Reply<Raster> {
        self.preview_tracked(
            s,
            id,
            region,
            Priority::VisibleTile,
            tile::ViewportClock::default().current(),
            PaintTicket::new(Priority::VisibleTile, 0),
        )
    }
    /// 与原页渲染共用工单排序；缩略图即使需要开临时文档，也只能在 P5 排队。
    pub fn preview_tracked(
        &self,
        s: Arc<EditSnapshot>,
        id: PageId,
        region: Region,
        priority: Priority,
        generation: ViewportGen,
        ticket: PaintTicket,
    ) -> Reply<Raster> {
        self.submit(priority, |tx| {
            Job::PreviewPage(s, id, region, generation, ticket, tx)
        })
    }
    /// None 写回并原 ID 换句柄；Some 只输出副本，不改变原书状态。
    pub fn save_edits_with_target(
        &self,
        s: Arc<EditSnapshot>,
        copy: Option<(PathBuf, SaveTargetExpectation)>,
    ) -> Reply<CommitReceipt> {
        self.submit(Priority::VisibleTile, |tx| Job::CommitEdit(s, copy, tx))
    }
    /// 所有受影响的文档共用一次原子改名。正常情况下保留 PDFium 句柄与热页：
    /// load_pdf_from_file 使用 Rust File::open，Windows 默认允许 FILE_SHARE_DELETE。
    pub fn rename_sources(
        &self,
        paths: Vec<(DocumentId, PathBuf)>,
        rename: impl Fn() -> Result<()> + Send + 'static,
    ) -> Reply<()> {
        self.submit(Priority::VisibleTile, |tx| {
            Job::Rename(paths, Box::new(rename), tx)
        })
    }

    /// 导入备份后按原 ID 重开只读句柄，所有分窗继续使用同一视口和页面索引。
    pub fn rebind(&self, id: DocumentId, layer: Option<NativeLayer>) -> Reply<()> {
        self.submit(Priority::VisibleTile, |tx| Job::Rebind(id, layer, tx))
    }
    /// 阅读窗口默认使用的位置流。折叠列表时既不提取整页纯文本，也不分配摘录。
    pub fn search_positions(&self, doc: DocumentId, query: String) -> Reply<text::PositionBatch> {
        let (tx, rx) = async_channel::bounded(2);
        let job = Job::Search {
            doc,
            query,
            batch: Default::default(),
            reply: SearchReply::Positions(tx.clone(), None),
        };
        if self.0.tx.send((Priority::Search, job)).is_err() {
            let _ = tx.try_send(Err(anyhow::anyhow!("PDF 工作线程已退出")));
        }
        rx
    }
    /// 一页内一组可见行的上下文。优先于后台检索，低于可见底图和瓦片。
    pub fn search_previews(
        &self,
        doc: DocumentId,
        page: usize,
        offsets: Vec<i32>,
    ) -> Reply<Vec<String>> {
        self.submit(Priority::Text, |tx| Job::Previews(doc, page, offsets, tx))
    }
    /// 兼容需要整套摘录的旧调用者；阅读窗口不使用该入口。
    /// 逐批交付、通道关闭即完成。释放接收端会撤销未扫描的页面。
    /// 已有 DocumentBackend::search 仍一次返回全部结果，不生成摘要。
    pub fn search_stream(&self, doc: DocumentId, query: String) -> Reply<SearchBatch> {
        let (tx, rx) = async_channel::bounded(2);
        let job = Job::Search {
            doc,
            query,
            batch: Default::default(),
            reply: SearchReply::Live(tx.clone(), None),
        };
        if self.0.tx.send((Priority::Search, job)).is_err() {
            let _ = tx.try_send(Err(anyhow::anyhow!("PDF 工作线程已退出")));
        }
        rx
    }
    /// 兼容旧调用者，在调用时取得副本版本。已持有确认基线或只允许新建时，
    /// 请使用 save_annotations_with_target，避免在确认后重新采样。
    pub fn save_annotations(
        &self,
        id: DocumentId,
        copy: Option<PathBuf>,
        layer: NativeLayer,
        marks: Vec<LocalMark>,
    ) -> Reply<()> {
        let copy = match copy
            .map(|p| asakoview_core::storage::version(&p).map(|v| (p, v.into())))
            .transpose()
        {
            Ok(copy) => copy,
            Err(e) => {
                let (tx, rx) = async_channel::bounded(1);
                let _ = tx.try_send(Err(e.into()));
                return rx;
            }
        };
        self.save_annotations_with_target(id, copy, layer, marks)
    }
    /// None 仅用于写回原书（沿用打开或上次写回的版本）；Some 必须提供副本
    /// 路径及其确认时的写入意图。副本即使经别名指向原书也不允许覆盖。
    pub fn save_annotations_with_target(
        &self,
        id: DocumentId,
        copy: Option<(PathBuf, SaveTargetExpectation)>,
        layer: NativeLayer,
        marks: Vec<LocalMark>,
    ) -> Reply<()> {
        self.submit(Priority::VisibleTile, |tx| {
            Job::Save(id, copy, layer, marks, tx)
        })
    }
    /// 调度端保留 ticket，就能调整排队顺序而不重发请求。普通后端调用仍走 render。
    pub fn render_tracked(
        &self,
        key: RasterKey,
        priority: Priority,
        generation: ViewportGen,
        ticket: PaintTicket,
    ) -> Reply<Raster> {
        self.submit(priority, |tx| Job::Paint(key, generation, ticket, tx))
    }
    /// 低优先级文本提取（专供后台全文导出），不抢占前台翻页渲染且不污染热页缓存。
    pub fn page_text_low(&self, id: DocumentId, page: usize) -> Reply<PageText> {
        self.submit(Priority::Search, |tx| Job::Text(id, page, false, tx))
    }
    /// 仅在纸面被请求时枚举链接，不增加打开和量页路径的工作。
    pub fn page_links(&self, id: DocumentId, page: usize) -> Reply<links::NativeLinks> {
        self.submit(Priority::Search, |tx| Job::Links(id, page, tx))
    }
    /// 真正点击属于交互请求；只加载一张即将显示的目标页，后续渲染复用热页。
    pub fn link_top(&self, id: DocumentId, at: links::LinkLocation) -> Reply<Option<f64>> {
        self.submit(Priority::Text, |tx| Job::LinkTop(id, at, tx))
    }
    pub fn page_labels(&self, id: DocumentId) -> Reply<Arc<toc::PageLabels>> {
        self.submit(Priority::Search, |tx| Job::Labels(id, tx))
    }
    /// 打印必须重新打开同一版本的磁盘文件：阅读句柄可能已隐藏本地批注镜像，
    /// 而用户刚保存的标注又只存在于新文件。复用引擎记录的真实路径也能处理
    /// 电子书和幻灯片的 PDF 阅读副本。返回 None 表示文档权限不允许打印。
    /// 调用者在结束、取消或失败时都要像普通会话一样 close 返回的独立句柄。
    pub fn print_copy(&self, id: DocumentId) -> Reply<Option<(DocumentId, usize)>> {
        self.submit(Priority::Search, |tx| Job::PrintCopy(id, tx))
    }

    /// 打印尺寸取决于纸张而不是屏幕；逐页以最低优先级排队，不驱逐阅读热页。
    pub fn print_page(&self, id: DocumentId, page: usize, bounds: (u32, u32)) -> Reply<Raster> {
        self.submit(Priority::Search, |tx| Job::PrintPage(id, page, bounds, tx))
    }
    fn submit<T>(&self, p: Priority, build: impl FnOnce(Tx<T>) -> Job) -> Reply<T> {
        let (tx, rx) = async_channel::bounded(1);
        if self.0.tx.send((p, build(tx.clone()))).is_err() {
            let _ = tx.try_send(Err(anyhow::anyhow!("PDF 工作线程已退出")));
        }
        rx
    }
}

impl DocumentBackend for PdfEngine {
    fn open(&self, path: PathBuf) -> Reply<DocumentMetadata> {
        self.open_layer(path, None)
    }
    fn close(&self, id: DocumentId) -> Reply<()> {
        self.submit(Priority::VisibleTile, |tx| Job::Close(id, tx))
    }
    fn render(
        &self,
        key: RasterKey,
        priority: Priority,
        viewport_gen: ViewportGen,
    ) -> Reply<Raster> {
        self.render_tracked(key, priority, viewport_gen, PaintTicket::new(priority, 0))
    }
    fn page_text(&self, id: DocumentId, page: usize) -> Reply<PageText> {
        self.submit(Priority::Text, |tx| Job::Text(id, page, true, tx))
    }
    fn search(&self, id: DocumentId, query: String) -> Reply<Vec<SearchMatch>> {
        self.submit(Priority::Search, |reply| Job::Search {
            doc: id,
            query,
            batch: Default::default(),
            reply: SearchReply::All(reply),
        })
    }
}

/// 保留最近 4 页小 LRU（覆盖双页对开与跨页滚动），避免交错渲染时反复 LoadPage/ClosePage；
/// 搜索与后台导出借用临时页，避免把正在看的热页挤掉。
const HOT_PAGES: usize = 4;
// 每本书可同时留两张约 2240×3360 的全解扫描页。单张大图允许占用更多，
// 但一个设备会影响页内所有拼接图，因此强制升级的上限按整页源图合计。
const HOT_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PAGE_IMAGE_BYTES: u64 = 96 * 1024 * 1024;

#[derive(Default)]
struct DetailImages {
    images: Vec<renderer::ImageProjection>,
    bytes: u64,
}

impl DetailImages {
    /// 只读对象字典和变换，不碰图像流或解码位图。探测失败/超限时保留普通瓦片路径。
    fn probe(page: &PdfPage<'_>) -> Self {
        let b = page.bindings();
        let p = b.get_handle_from_page(page);
        let mut result = Self::default();
        // 限制异常内容流的遍历量和元数据。不能拿截断的清单去估算整页内存。
        let mut remaining = 16_384usize;
        // SAFETY: 只在工作线程同步借用当前页的对象，缓存中不保存任何原生句柄。
        unsafe {
            let count = b.FPDFPage_CountObjects(p);
            if count > remaining as i32 {
                return result;
            }
            for i in 0..count {
                let obj = b.FPDFPage_GetObject(p, i);
                if result
                    .visit(b, obj, PdfMatrix::IDENTITY, 0, &mut remaining)
                    .is_none()
                {
                    return Self::default();
                }
            }
        }
        result
    }

    /// Form XObject 是一组有独立坐标的绘图对象，与需要 FFLDraw 的交互表单无关。
    /// 嵌套时先应用子对象矩阵再应用外层矩阵；同时限制深度，避免异常递归。
    unsafe fn visit(
        &mut self,
        b: &dyn PdfiumLibraryBindings,
        obj: FPDF_PAGEOBJECT,
        parent: PdfMatrix,
        depth: u32,
        remaining: &mut usize,
    ) -> Option<()> {
        *remaining = remaining.checked_sub(1)?;
        // SAFETY: obj 及子对象均由 probe 借用的活动页持有；输出参数仅在调用成功后读取。
        unsafe {
            if obj.is_null() {
                return None;
            }
            let kind = b.FPDFPageObj_GetType(obj) as u32;
            if !matches!(kind, FPDF_PAGEOBJ_IMAGE | FPDF_PAGEOBJ_FORM) {
                return Some(());
            }
            let mut active = 0;
            if b.FPDFPageObj_GetIsActive(obj, &mut active) != 0 && active == 0 {
                return Some(());
            }
            let mut m = FS_MATRIX {
                a: 0.,
                b: 0.,
                c: 0.,
                d: 0.,
                e: 0.,
                f: 0.,
            };
            if b.FPDFPageObj_GetMatrix(obj, &mut m) == 0 {
                return None;
            }
            let matrix = PdfMatrix::new(m.a, m.b, m.c, m.d, m.e, m.f) * parent;
            if kind == FPDF_PAGEOBJ_FORM {
                if depth >= 8 {
                    return None;
                }
                let count = usize::try_from(b.FPDFFormObj_CountObjects(obj)).ok()?;
                if count > *remaining {
                    return None;
                }
                for i in 0..count {
                    self.visit(
                        b,
                        b.FPDFFormObj_GetObject(obj, i as _),
                        matrix,
                        depth + 1,
                        remaining,
                    )?;
                }
                return Some(());
            }

            // 只处理可分档解码的 JPEG / JPEG 2000。滤镜链末项才是图像编码，
            // 固定缓冲足够容纳名称与 NUL，绝不按 PDF 提供的字符串长度分配。
            let count = b.FPDFImageObj_GetImageFilterCount(obj);
            if count <= 0 {
                return Some(());
            }
            let mut filter = [0u8; 16];
            let n = b.FPDFImageObj_GetImageFilter(
                obj,
                count - 1,
                filter.as_mut_ptr().cast(),
                filter.len() as _,
            ) as usize;
            let name = filter.get(..n)?;
            if !matches!(
                name.strip_suffix(&[0]).unwrap_or(name),
                b"DCTDecode" | b"DCT" | b"JPXDecode"
            ) {
                return Some(());
            }
            let (mut width, mut height) = (0, 0);
            if b.FPDFImageObj_GetImagePixelSize(obj, &mut width, &mut height) == 0 {
                return None;
            }
            self.record(width, height, matrix)
        }
    }

    fn record(&mut self, width: u32, height: u32, matrix: PdfMatrix) -> Option<()> {
        // 按源图每像素四字节保守计费，缩小后也不退费：PDFium 可能仍持有高档缓存。
        // 先按像素比较再乘 4，防止伪造的两个 u32 最大值相乘后字节数溢出。
        let pixels = u64::from(width) * u64::from(height);
        if pixels == 0
            || pixels > (MAX_PAGE_IMAGE_BYTES - self.bytes) / 4
            || self.images.len() >= 256
        {
            return None;
        }
        // 图像占一个单位方形。取变换后两条基向量的长度，除以对应源像素数；
        // 页内旋转、阅读旋转、翻转和平移都不改变长度，不可拿 MediaBox 代替。
        let x = f64::from(matrix.a()).hypot(f64::from(matrix.b())) / f64::from(width);
        let y = f64::from(matrix.c()).hypot(f64::from(matrix.d())) / f64::from(height);
        if !x.is_finite() || !y.is_finite() || x == 0. || y == 0. {
            return None;
        }
        self.images.push(renderer::ImageProjection {
            width,
            height,
            points_per_pixel: x.max(y),
        });
        self.bytes += pixels * 4;
        Some(())
    }
}

struct HotPage<'a> {
    index: usize,
    page: PdfPage<'a>,
    forms: bool,
    // None 为未探测，空清单表示已探测的纯矢量页或无需扩边的页。
    detail: Option<DetailImages>,
}

impl HotPage<'_> {
    fn image_bytes(&self) -> u64 {
        self.detail.as_ref().map_or(0, |d| d.bytes)
    }
}

/// 字段按声明顺序析构：先释放热页缓存再关文档。
struct Book<'a> {
    labels: links::Labels,
    hot: VecDeque<HotPage<'a>>,
    doc: PdfDocument<'a>,
    // PDFium 关闭单页后仍可能把解析对象留到文档析构。整书顺扫用短生命周期
    // 的只读文档，绝不在绘制所用的长寿命句柄里逐页堆积，也不挤掉视口热页。
    scan: Option<(PdfDocument<'a>, usize)>,
    source: std::fs::File,
    path: PathBuf,
    // 此层属于 doc 持有的底图文件，而不是路径当前指向的版本。只有重开句柄才可更新。
    original_layer: Option<NativeLayer>,
    stamp: save::Stamp,
}
impl<'a> Book<'a> {
    fn check_source(&self, s: &EditSnapshot) -> Result<()> {
        ensure!(
            s.source_stamp == self.stamp && save::stamp(&self.path)? == self.stamp,
            FileIssue::PdfChanged
        );
        Ok(())
    }
    fn commit(
        &mut self,
        pdfium: &'a Pdfium,
        s: &EditSnapshot,
        copy: Option<(PathBuf, SaveTargetExpectation)>,
    ) -> Result<CommitReceipt> {
        self.check_source(s)?;
        let stamp = edit::commit(
            pdfium,
            &self.path,
            s,
            copy.as_ref().map(|(p, v)| (p.as_path(), *v)),
        )?;
        let path = copy
            .as_ref()
            .map_or_else(|| self.path.clone(), |(p, _)| p.clone());
        // 已过原子替换点。重开失败不能再回报“未写入”，否则上层可能再次插页。
        let fresh =
            Book::open(pdfium, path.clone(), Some(s.committed_layer())).and_then(|(book, meta)| {
                ensure!(book.stamp == stamp, FileIssue::PdfChanged);
                Ok((book, meta))
            });
        let (book, mut metadata) = match fresh {
            Ok(result) => result,
            Err(error) => return Ok(CommitReceipt::CommittedNeedsRecovery { path, stamp, error }),
        };
        if copy.is_none() {
            metadata.id = s.document;
            *self = book;
        }
        Ok(CommitReceipt::Committed { metadata, stamp })
    }
    fn open(
        pdfium: &'a Pdfium,
        path: PathBuf,
        layer: Option<NativeLayer>,
    ) -> Result<(Self, DocumentMetadata)> {
        let book = Self::begin_open(pdfium, path, layer)?;
        let mut pages = Vec::with_capacity(book.doc.pages().len() as usize);
        book.sizes(&mut pages, usize::MAX)?;
        let info = book.metadata(pages);
        Ok((book, info))
    }
    fn begin_open(pdfium: &'a Pdfium, path: PathBuf, layer: Option<NativeLayer>) -> Result<Self> {
        let stamp = save::stamp(&path)?;
        // 所有读者都从同一个文件对象派生，不能按路径重开：重命名、原子写回后
        // 路径可能已经指向另一版。PDFium 在同一线程逐次定位读取，没有并发文件游标。
        let source = std::fs::File::open(&path)?;
        let doc = pdfium
            .load_pdf_from_reader(source.try_clone()?, None)
            .with_context(|| format!("打开 {} 失败", path.display()))?;
        ensure!(!doc.pages().is_empty(), "文档没有页面");
        Ok(Self {
            labels: Default::default(),
            hot: VecDeque::with_capacity(HOT_PAGES),
            doc,
            source,
            scan: None,
            path,
            original_layer: layer,
            stamp,
        })
    }
    fn sizes(&self, pages: &mut Vec<PageMetrics>, limit: usize) -> Result<bool> {
        let source = self.doc.pages();
        // page_size 走 FPDF_GetPageSizeByIndexF，不调用 FPDF_LoadPage，也不解码整本书。
        let count = source.len() as usize;
        for i in pages.len()..pages.len().saturating_add(limit).min(count) {
            let rect = source.page_size(i.try_into()?)?;
            let (width, height) = (rect.width().value, rect.height().value);
            ensure!(
                width.is_finite() && height.is_finite() && width > 0. && height > 0.,
                "第 {} 页尺寸无效",
                i + 1
            );
            pages.push(PageMetrics {
                width: width.into(),
                height: height.into(),
            });
        }
        Ok(pages.len() == count)
    }
    fn metadata(&self, pages: Vec<PageMetrics>) -> DocumentMetadata {
        let doc = &self.doc;
        // PdfBookmarks::iter 已按深度优先遍历且能检测环；parent 只保留直接父节点。
        let mut depths = HashMap::new();
        let mut outline = vec![];
        for item in doc.bookmarks().iter() {
            let depth = item
                .parent()
                .and_then(|p| depths.get(&p).copied())
                .map_or(0, |n: usize| n + 1);
            let page = item
                .destination()
                .and_then(|d| d.page_index().ok())
                .map(|n| n as usize)
                .filter(|&n| n < pages.len());
            outline.push(OutlineItem {
                title: item.title().unwrap_or_default(),
                page,
                depth,
            });
            depths.insert(item, depth);
        }
        let tag = |kind| doc.metadata().get(kind).map(|t| t.value().to_owned());
        DocumentMetadata {
            id: DocumentId(NEXT_ID.fetch_add(1, Ordering::Relaxed)),
            path: self.path.clone(),
            kind: DocumentKind::Pdf,
            title: tag(PdfDocumentMetadataTagType::Title),
            author: tag(PdfDocumentMetadataTagType::Author),
            pages,
            outline,
        }
    }
    fn page(&mut self, i: usize) -> Result<&mut HotPage<'a>> {
        if let Some(pos) = self.hot.iter().position(|entry| entry.index == i) {
            if pos + 1 < self.hot.len()
                && let Some(entry) = self.hot.remove(pos)
            {
                self.hot.push_back(entry);
            }
            return Ok(self.hot.back_mut().unwrap());
        }
        let mut page = self.doc.pages().get(i.try_into()?)?;
        if let Some(layer) = &self.original_layer
            && layer.pages.contains(&i)
        {
            // 仅删除阅读句柄中的镜像，避免本地矢量层与瓦片各画一次。绝不保存该句柄。
            let prefix = layer.prefix();
            let list = page.annotations_mut();
            for j in list.as_range().rev() {
                let a = list.get(j)?;
                if a.name().is_some_and(|name| name.starts_with(&prefix)) {
                    list.delete_annotation(a)?;
                }
            }
        }
        if self.hot.len() >= HOT_PAGES {
            self.hot.pop_front();
        }
        // 只在进入热页时探测一次，不让每块高清瓦片重新遍历全部批注。
        let forms = self.doc.form().is_some()
            && page
                .annotations()
                .iter()
                .any(|a| a.as_form_field().is_some());
        self.hot.push_back(HotPage {
            index: i,
            page,
            forms,
            detail: None,
        });
        Ok(self.hot.back_mut().unwrap())
    }
    fn render(
        &mut self,
        key: RasterKey,
        generation: &ViewportGen,
        scratch: &mut Vec<u8>,
    ) -> Result<Raster> {
        let current = self.page(key.page)?;
        if !generation.is_current() {
            return Err(Cancelled.into());
        }
        // 缩略图、两种底图和交互表单均不探测。仅首次高清请求可能增加源图预算。
        if matches!(key.layer, Layer::Detail(_)) && !current.forms && current.detail.is_none() {
            let detail = DetailImages::probe(&current.page);
            // 探测期间视口可能已经切换，过期预取不能再为解码驱逐其它热页。
            if !generation.is_current() {
                return Err(Cancelled.into());
            }
            current.detail = Some(detail);
            if current.image_bytes() != 0 {
                self.trim_images(key.page);
            }
        }
        let current = self.hot.back().unwrap();
        let images = current
            .detail
            .as_ref()
            .map_or(&[][..], |d| d.images.as_slice());
        renderer::render(
            &current.page,
            current.forms,
            key.rotation,
            key.layer,
            images,
            scratch,
        )
    }

    /// 在解码前按 LRU 顺序释放已计费的旧页，不牺牲矢量页或仅有底图的热页。
    /// 当前页即便单独超出软限额也要保留，不能让每块都重新加载和解码。
    fn trim_images(&mut self, active: usize) {
        let mut bytes: u64 = self.hot.iter().map(HotPage::image_bytes).sum();
        self.hot.retain(|entry| {
            if bytes > HOT_IMAGE_BYTES && entry.index != active && entry.image_bytes() != 0 {
                bytes -= entry.image_bytes();
                false
            } else {
                true
            }
        });
    }
    fn scan_page(&mut self, pdfium: &'a Pdfium, index: usize) -> Result<PdfPage<'a>> {
        // 真书的 10784 页若共享一个文档缓存，单次扫描会留下约 5 GB。
        // 以实际取页次数为预算（而非页号），并发查询、取消重搜也共享同一上限。
        const WINDOW: usize = 128;
        if self.doc.pages().len() as usize <= WINDOW {
            return Ok(self.doc.pages().get(index.try_into()?)?);
        }
        if self.scan.as_ref().is_none_or(|(_, used)| *used >= WINDOW) {
            self.scan = None;
            self.scan = Some((
                pdfium.load_pdf_from_reader(self.source.try_clone()?, None)?,
                0,
            ));
        }
        let (doc, used) = self.scan.as_mut().context("扫描句柄未初始化")?;
        *used += 1;
        Ok(doc.pages().get(index.try_into()?)?)
    }
    fn extract_transient(&mut self, pdfium: &'a Pdfium, i: usize) -> Result<PageText> {
        if let Some(entry) = self.hot.iter().find(|entry| entry.index == i) {
            return text::extract(&entry.page);
        }
        let page = self.scan_page(pdfium, i)?;
        text::extract(&page)
    }
    fn search_step(
        &mut self,
        pdfium: &'a Pdfium,
        query: &str,
        batch: &mut text::Scan,
        reply: &SearchReply,
        interrupt: impl FnMut() -> bool,
    ) -> Result<bool> {
        let index = batch.page;
        let temp;
        let page = if let Some(entry) = self.hot.iter().find(|entry| entry.index == index) {
            &entry.page
        } else {
            temp = self.scan_page(pdfium, index)?;
            &temp
        };
        text::search_page(
            page,
            query,
            batch,
            matches!(reply, SearchReply::Live(..)),
            matches!(reply, SearchReply::Positions(..)),
            || reply.closed(),
            interrupt,
        )
    }
}

fn worker(pdfium: &Pdfium, rx: mpsc::Receiver<(Priority, Job)>, access: Access) {
    let mut books: HashMap<DocumentId, Book> = HashMap::new();
    let mut queue = PriorityQueue::default();
    let mut scratch = Vec::new();
    let mut waiting: Vec<Job> = Vec::new();
    // 每个 ExportStep 对应 FIFO 队首的一个任务，带句柄的实际状态不经过跨线程队列。
    let mut exports = VecDeque::new();
    let mut opening = None;
    loop {
        // 每个原生调用之间接收新请求。没有任务时阻塞休眠，不轮询占用 CPU。
        for (p, job) in rx.try_iter() {
            queue.push(p, job);
        }
        // 每条流只有一个生产任务；满时连下一页都不提取，只保留页码和查询。
        // 已关闭的接收端也移回队列，由下方统一丢弃。渲染任务从不等待 UI 消费。
        for job in waiting.extract_if(.., |job| !job.backpressured()) {
            queue.push(Priority::Search, job);
        }
        // 只清理尚未领走的过期/已取消任务。退回明确的取消结果，让等待方能区分撤回与渲染失败。
        queue.retain(|job| match job {
            Job::Paint(_, generation, ticket, reply)
            | Job::PreviewPage(_, _, _, generation, ticket, reply)
                if ticket.withdrawn() || !generation.is_current() || reply.is_closed() =>
            {
                let _ = reply.try_send(Err(Cancelled.into()));
                false
            }
            Job::Text(_, _, _, reply) if reply.is_closed() => false,
            Job::Links(_, _, reply) if reply.is_closed() => false,
            Job::LinkTop(_, _, reply) if reply.is_closed() => false,
            Job::Labels(_, reply) if reply.is_closed() => false,
            Job::Previews(_, _, _, reply) if reply.is_closed() => false,
            Job::Search { reply, .. } if reply.closed() => false,
            _ => true,
        });
        let job = match queue.pop_ranked(|job| match job {
            Job::Paint(_, _, ticket, _) | Job::PreviewPage(_, _, _, _, ticket, _) => {
                Some(ticket.rank())
            }
            _ => None,
        }) {
            Some(job) => job,
            None if !waiting.is_empty() => match rx.recv_timeout(Duration::from_millis(16)) {
                Ok((priority, job)) => {
                    queue.push(priority, job);
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok((p, j)) => {
                    queue.push(p, j);
                    continue;
                }
                Err(_) => break,
            },
        };
        if job.backpressured() {
            waiting.push(job);
            continue;
        }
        match job {
            Job::Pin(id, extract, tx) => {
                if tx.is_closed() {
                    continue;
                }
                let result = (|| {
                    let old = books.get(&id).context("文档已关闭")?;
                    let layer = old.original_layer.clone();
                    let (book, meta) = Book::open(pdfium, old.path.clone(), layer.clone())?;
                    let stamp = book.stamp;
                    ensure!(stamp == old.stamp, FileIssue::PdfChanged);
                    if extract {
                        check_extract(&book.doc)?;
                    }
                    books.insert(meta.id, book);
                    Ok(ExportSource { meta, stamp, layer })
                })();
                if let Err(err) = tx.try_send(result)
                    && let Ok(source) = err.into_inner()
                {
                    books.remove(&source.meta.id);
                }
            }
            Job::Part(s, i, marks, req, tx) => {
                if tx.is_closed() {
                    continue;
                }
                let result = (|| {
                    let book = books.get(&s.document).context("文档已关闭")?;
                    book.check_source(&s)?;
                    check_extract(&book.doc)?;
                    edit::export::read(pdfium, &book.path, &book.doc, &s, i, marks, req)
                })();
                let _ = tx.try_send(result);
            }
            Job::Export(s, options, cancel, progress, tx) => {
                if tx.is_closed() {
                    continue;
                }
                let start = books
                    .get(&s.document)
                    .context("文档已关闭")
                    .and_then(|book| {
                        book.check_source(&s)?;
                        edit::export::Task::start(
                            pdfium,
                            book.path.clone(),
                            s,
                            options,
                            cancel,
                            progress,
                        )
                    });
                match start {
                    Ok(Some(task)) => {
                        exports.push_back((task, tx));
                        queue.push(Priority::Search, Job::ExportStep);
                    }
                    result => {
                        let _ = tx.try_send(result.map(|_| ()));
                    }
                }
            }
            Job::ExportStep => {
                let Some((mut task, tx)) = exports.pop_front() else {
                    continue;
                };
                if tx.is_closed() {
                    continue;
                }
                match task.step() {
                    Ok(true) => {
                        exports.push_back((task, tx));
                        queue.push(Priority::Search, Job::ExportStep);
                    }
                    Ok(false) => {
                        let _ = tx.try_send(task.finish());
                    }
                    Err(e) => {
                        let _ = tx.try_send(Err(e));
                    }
                }
            }
            Job::Headers(id, i, stamp, mut inventory, tx) => {
                if tx.is_closed() {
                    continue;
                }
                // 每次只读一页，下一轮优先处理正文、缩略图和输入。关闭接收端即停止。
                let read = (|| -> Result<usize> {
                    let book = books.get_mut(&id).context("文档已关闭")?;
                    ensure!(book.stamp == stamp, FileIssue::PdfChanged);
                    let page = book.scan_page(pdfium, i)?;
                    inventory.add(&page, i)?;
                    Ok(book.doc.pages().len() as usize)
                })();
                match read {
                    Ok(n) if i + 1 < n => queue.push(
                        Priority::Search,
                        Job::Headers(id, i + 1, stamp, inventory, tx),
                    ),
                    other => {
                        let _ = tx.try_send(other.and_then(|n| inventory.finish(n)));
                    }
                }
            }
            Job::ProbePage(s, id, tx) => {
                if !tx.is_closed() {
                    let _ = tx.try_send(books.get(&s.document).context("文档已关闭").and_then(
                        |book| {
                            book.check_source(&s)?;
                            edit::probe_page(pdfium, &book.path, &s, id)
                        },
                    ));
                }
            }
            Job::PreviewPage(s, id, region, generation, ticket, tx) => {
                if !tx.is_closed() {
                    let _ = tx.try_send(books.get(&s.document).context("文档已关闭").and_then(
                        |book| {
                            book.check_source(&s)?;
                            if !generation.is_current() || !ticket.start() {
                                return Err(Cancelled.into());
                            }
                            let raster = edit::preview(pdfium, &book.path, &s, id, region)?;
                            ensure!(generation.is_current(), Cancelled);
                            Ok(raster)
                        },
                    ));
                }
            }
            Job::CommitEdit(s, copy, tx) => {
                let receipt = books
                    .get_mut(&s.document)
                    .context("文档已关闭")
                    .and_then(|book| book.commit(pdfium, &s, copy))
                    .unwrap_or_else(|error| CommitReceipt::NotCommitted { error });
                let _ = tx.try_send(Ok(receipt));
            }
            Job::Save(id, copy, layer, marks, tx) => {
                let result = (|| {
                    let b = books.get_mut(&id).context("文档已关闭")?;
                    let saved = save::atomic(
                        pdfium,
                        &b.path,
                        copy.as_ref().map(|(path, v)| (path.as_path(), *v)),
                        b.stamp,
                        b.doc.pages().len() as usize,
                        &layer,
                        &marks,
                    )?;
                    if copy.is_none() {
                        // 原子替换后只推进下次写回的版本戳。doc 仍读取旧文件；若改用
                        // 最新页索引，先删除再保存两次会让未访问过的页重新露出旧标注。
                        b.stamp = saved;
                    }
                    Ok(())
                })();
                let _ = tx.try_send(result);
            }
            Job::BackgroundOpen(path, layer, tx) => {
                if tx.is_closed() {
                    continue;
                }
                match Book::begin_open(pdfium, path, layer) {
                    Ok(book) => {
                        // 后续块优先于下一本后台书，故同一时刻只持有一个半开文档。
                        opening = Some((book, Vec::new(), tx));
                        queue.push(Priority::Thumbnail, Job::OpenStep);
                    }
                    Err(e) => {
                        let _ = tx.try_send(Err(e));
                    }
                }
            }
            Job::OpenStep => {
                let Some((book, mut sizes, tx)) = opening.take() else {
                    continue;
                };
                if tx.is_closed() {
                    continue;
                }
                // 只降低排队优先级仍会被超长页表占满；每 32 页交还给前台缩放。
                match book.sizes(&mut sizes, 32) {
                    Ok(false) => {
                        opening = Some((book, sizes, tx));
                        queue.push(Priority::Thumbnail, Job::OpenStep);
                    }
                    Ok(true) => {
                        let info = book.metadata(sizes);
                        let id = info.id;
                        // 与打开结果一起发布；锁内只更新小枚举，UI 从不等待 PDFium。
                        let limitation = edit::restriction(&book.doc);
                        access.lock().unwrap().insert(id, limitation);
                        if tx.try_send(Ok(info)).is_ok() {
                            books.insert(id, book);
                        } else {
                            access.lock().unwrap().remove(&id);
                        }
                    }
                    Err(e) => {
                        let _ = tx.try_send(Err(e));
                    }
                }
            }
            Job::Open(path, layer, reply) => {
                if reply.is_closed() {
                    continue;
                }
                match Book::open(pdfium, path, layer) {
                    Ok((book, info)) => {
                        let id = info.id;
                        // 与打开结果一起发布；锁内只更新小枚举，UI 从不等待 PDFium。
                        let limitation = edit::restriction(&book.doc);
                        access.lock().unwrap().insert(id, limitation);
                        if reply.try_send(Ok(info)).is_ok() {
                            books.insert(id, book);
                        } else {
                            access.lock().unwrap().remove(&id);
                        }
                    }
                    Err(e) => {
                        let _ = reply.try_send(Err(e));
                    }
                }
            }
            Job::Rename(paths, rename, reply) => {
                let result = (|| {
                    for (id, _) in &paths {
                        let book = books.get(id).context("文档已关闭")?;
                        ensure!(
                            save::stamp(&book.path)? == book.stamp,
                            FileIssue::PdfChanged
                        );
                    }
                    if let Err(error) = rename() {
                        if !matches!(
                            error
                                .downcast_ref::<std::io::Error>()
                                .and_then(|e| e.raw_os_error()),
                            Some(32 | 33)
                        ) {
                            return Err(error);
                        }
                        // 仅共享冲突才重建。先验证全部新句柄可用，版本一致再整批交换，
                        // 避免先关后开失败让某个标签失去可读原件。外部独占时不强行解锁。
                        let mut fresh = HashMap::new();
                        for (id, _) in &paths {
                            let old = &books[id];
                            let next = Book::begin_open(
                                pdfium,
                                old.path.clone(),
                                old.original_layer.clone(),
                            )?;
                            ensure!(next.stamp == old.stamp, FileIssue::PdfChanged);
                            fresh.insert(*id, next);
                        }
                        books.extend(fresh);
                        rename()?;
                    }
                    for (id, new) in paths {
                        // 同步命令执行期间没有 Close 能穿插，失败则原路径和句柄保持不变。
                        books.get_mut(&id).unwrap().path = new;
                    }
                    Ok(())
                })();
                let _ = reply.try_send(result);
            }
            Job::Rebind(id, layer, reply) => {
                let result = (|| {
                    let old = books.get_mut(&id).context("文档已关闭")?;
                    let (fresh, _) = Book::open(pdfium, old.path.clone(), layer)?;
                    ensure!(old.stamp == fresh.stamp, "源文件已更改，请重新打开");
                    // 仅成功后交换，连同旧 hot 页一起销毁，避免残留已删除原生镜像的页。
                    *old = fresh;
                    Ok(())
                })();
                let _ = reply.try_send(result);
            }
            Job::CheckMarks(id, start, tx) => {
                if tx.is_closed() {
                    continue;
                }
                let result = (|| -> Result<Option<bool>> {
                    use PdfPageAnnotationType as T;
                    let book = books.get_mut(&id).context("文档已关闭")?;
                    let count = book.doc.pages().len() as usize;
                    // 每轮最多检查八页，不能因检查历史副本独占 PDFium。
                    for i in start..(start + 8).min(count) {
                        let page = book.scan_page(pdfium, i)?;
                        if page.annotations().iter().any(|a| {
                            matches!(
                                a.annotation_type(),
                                T::Highlight
                                    | T::Underline
                                    | T::Strikeout
                                    | T::Ink
                                    | T::Text
                                    | T::FreeText
                                    | T::Squiggly
                            )
                        }) {
                            return Ok(Some(true));
                        }
                    }
                    Ok((start + 8 >= count).then_some(false))
                })();
                match result.transpose() {
                    Some(result) => {
                        let _ = tx.try_send(result);
                    }
                    None => queue.push(Priority::Search, Job::CheckMarks(id, start + 8, tx)),
                }
            }
            Job::Close(id, reply) => {
                access.lock().unwrap().remove(&id);
                books.remove(&id);
                let _ = reply.try_send(Ok(()));
            }
            Job::PrintCopy(id, reply) if !reply.is_closed() => {
                let result = (|| {
                    let source = books.get(&id).context("文档已关闭")?;
                    let book = Book::begin_open(pdfium, source.path.clone(), None)?;
                    ensure!(book.stamp == source.stamp, FileIssue::PdfChanged);
                    let permissions = book.doc.permissions();
                    if !permissions.can_print_high_quality()?
                        && !permissions.can_print_only_low_quality()?
                    {
                        return Ok(None);
                    }
                    Ok(Some(book))
                })();
                match result {
                    Ok(Some(book)) => {
                        let id = DocumentId(NEXT_ID.fetch_add(1, Ordering::Relaxed));
                        let count = book.doc.pages().len() as usize;
                        if reply.try_send(Ok(Some((id, count)))).is_ok() {
                            books.insert(id, book);
                        }
                    }
                    Ok(None) => {
                        let _ = reply.try_send(Ok(None));
                    }
                    Err(e) => {
                        let _ = reply.try_send(Err(e));
                    }
                }
            }
            Job::PrintPage(id, i, (w, h), reply) if !reply.is_closed() => {
                let result = (|| {
                    let book = books.get(&id).context("文档已关闭")?;
                    let page = book.doc.pages().get(i.try_into()?)?;
                    let width = f64::from(page.width().value);
                    let height = f64::from(page.height().value);
                    let mut scale = (f64::from(w) / width).min(f64::from(h) / height);
                    // 低清打印权限只允许输出低分辨率的栅格图，不走文本提取或矢量复制。
                    if !book.doc.permissions().can_print_high_quality()? {
                        ensure!(
                            book.doc.permissions().can_print_only_low_quality()?,
                            "此 PDF 禁止打印"
                        );
                        scale = scale.min(150. / 72.);
                    }
                    renderer::region(
                        &page,
                        Region {
                            scale,
                            x: 0,
                            y: 0,
                            width: (width * scale).round().max(1.) as u32,
                            height: (height * scale).round().max(1.) as u32,
                        },
                    )
                })();
                let _ = reply.try_send(result);
            }
            Job::PrintCopy(..) | Job::PrintPage(..) => {}
            Job::Paint(key, generation, ticket, reply) => {
                if reply.is_closed() {
                    continue;
                }
                let result = (|| {
                    if !ticket.start() || !generation.is_current() {
                        return Err(Cancelled.into());
                    }
                    books.get_mut(&key.document).context("文档已关闭")?.render(
                        key,
                        &generation,
                        &mut scratch,
                    )
                })();
                // 同步 PDFium 调用不能从外部杀掉；渲染期间失效的像素不回传、不进入图集。
                let _ = reply.try_send(if generation.is_current() {
                    result
                } else {
                    Err(Cancelled.into())
                });
            }
            Job::Links(id, i, tx) => {
                let _ = tx.try_send(books.get_mut(&id).context("文档已关闭").and_then(|b| {
                    let doc = b.doc.bindings().get_handle_from_document(&b.doc);
                    let count = b.doc.pages().len() as usize;
                    links::extract(doc, count, &b.page(i)?.page)
                }));
            }
            Job::LinkTop(id, at, tx) => {
                let _ = tx.try_send(
                    books
                        .get_mut(&id)
                        .context("文档已关闭")
                        .and_then(|b| at.top(&b.page(at.page)?.page)),
                );
            }
            Job::Labels(id, tx) => {
                if let Some(b) = books.get_mut(&id) {
                    if let Some(labels) = b.labels.step(&b.doc) {
                        let _ = tx.try_send(Ok(labels));
                    } else {
                        queue.push(Priority::Search, Job::Labels(id, tx));
                    }
                } else {
                    let _ = tx.try_send(Err(anyhow::anyhow!("文档已关闭")));
                }
            }
            Job::Text(id, i, cache_hot, reply) => {
                if !reply.is_closed() {
                    let _ =
                        reply.try_send(books.get_mut(&id).context("文档已关闭").and_then(|b| {
                            if cache_hot {
                                text::extract(&b.page(i)?.page)
                            } else {
                                b.extract_transient(pdfium, i)
                            }
                        }));
                }
            }
            Job::Previews(doc, page, offsets, tx) => {
                if !tx.is_closed() {
                    let result = books.get_mut(&doc).context("文档已关闭").and_then(|book| {
                        let page = book.scan_page(pdfium, page)?;
                        text::previews(&page, &offsets, || tx.is_closed())
                    });
                    let _ = tx.try_send(result);
                }
            }
            Job::Search {
                doc,
                query,
                mut batch,
                mut reply,
            } => {
                if reply.closed() {
                    continue;
                }
                let step = books.get_mut(&doc).context("文档已关闭").and_then(|b| {
                    let done = b.search_step(pdfium, &query, &mut batch, &reply, || {
                        // 普通页末尾自然让出；异常密集页每 32 处额外收件一次。
                        // 只在已有可见任务时中断，避免反复加载同页。句柄不跨任务。
                        let mut urgent = false;
                        for (p, j) in rx.try_iter() {
                            urgent |= matches!(p, Priority::VisibleBase | Priority::VisibleTile);
                            queue.push(p, j);
                        }
                        urgent
                    })?;
                    if done {
                        batch.page += 1;
                        let finished = batch.page >= b.doc.pages().len() as usize;
                        reply.publish(&mut batch, finished);
                    }
                    Ok(batch.page < b.doc.pages().len() as usize)
                });
                match step {
                    Ok(true) if !reply.closed() => queue.push(
                        Priority::Search,
                        Job::Search {
                            doc,
                            query,
                            batch,
                            reply,
                        },
                    ),
                    Ok(_) => {}
                    Err(e) => match reply {
                        SearchReply::All(tx) => {
                            let _ = tx.try_send(Err(e));
                        }
                        SearchReply::Live(tx, _) => {
                            let _ = tx.try_send(Err(e));
                        }
                        SearchReply::Positions(tx, _) => {
                            let _ = tx.try_send(Err(e));
                        }
                    },
                }
            }
        }
    }
}

fn check_extract(doc: &PdfDocument<'_>) -> Result<()> {
    let b = doc.bindings();
    // SAFETY: 工作线程内借用活动文档，调用结束前不会关闭。
    ensure!(
        unsafe { b.FPDF_GetDocPermissions(b.get_handle_from_document(doc)) } & 16 != 0,
        "此 PDF 不允许提取"
    );
    Ok(())
}

#[test]
fn hot_image_budget_keeps_active_and_uncharged_pages() -> Result<()> {
    use asakoview_core::tile::{Level, Tile, ViewportClock};
    // 用四个真实页句柄验证 LRU，但只注入源图尺寸，不为内存测试实际解码百兆图像。
    let _engine = PdfEngine::new()?;
    let pdfium = Pdfium::default();
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("budget.pdf");
    let mut doc = pdfium.create_new_pdf()?;
    for _ in 0..4 {
        doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
    }
    doc.save_to_file(&path)?;
    let (mut book, meta) = Book::open(&pdfium, path, None)?;
    let mut scratch = Vec::new();
    let key = RasterKey {
        document: meta.id,
        page: 0,
        rotation: viewport::Rotation::R0,
        layer: Layer::Base { long_edge: 225 },
    };
    let generation = ViewportClock::default().current();
    book.render(key, &generation, &mut scratch)?;
    assert!(book.page(0)?.detail.is_none());
    let tile = Layer::Detail(Tile {
        level: Level::device(1.),
        col: 0,
        row: 0,
    });
    book.render(RasterKey { layer: tile, ..key }, &generation, &mut scratch)?;
    assert!(book.page(0)?.detail.as_ref().unwrap().images.is_empty());
    assert!(scratch.is_empty());

    // 旋转图的轴长而非外接矩形决定需求。三张普通扫描图超过软限，保留最近两张。
    let matrix = PdfMatrix::new(0., 1120., -840., 0., 10., 15.);
    for i in 1..=3 {
        let mut detail = DetailImages::default();
        detail.record(2240, 3360, matrix).unwrap();
        assert_eq!(detail.images[0].points_per_pixel, 0.5);
        book.page(i)?.detail = Some(detail);
    }
    book.trim_images(3);
    assert!(book.hot.iter().map(|p| p.index).eq([0, 2, 3]));

    // 当前页即使独自超软限也不驱逐，硬上限对拼接总量和畸形单图都有效。
    let mut large = DetailImages::default();
    large.record(4096, 6144, matrix).unwrap();
    assert_eq!(large.bytes, MAX_PAGE_IMAGE_BYTES);
    assert!(large.record(1, 1, matrix).is_none());
    assert!(
        DetailImages::default()
            .record(u32::MAX, u32::MAX, matrix)
            .is_none()
    );
    book.page(2)?.detail = Some(large);
    book.trim_images(2);
    assert!(book.hot.iter().map(|p| p.index).eq([0, 2]));
    Ok(())
}
