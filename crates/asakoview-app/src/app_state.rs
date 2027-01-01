//! 会话与 GPU 图集生命周期。后台只产出像素，所有权交接与图集释放必须回主线程。
use super::*;
pub use asakoview_core::config::{PageLayoutMode, ScrollMode, SpreadOrder};
use std::sync::mpsc;
use std::thread;
pub type TabId = usize;
pub type Image = Arc<RenderImage>;

/// 设置步进与阅读快捷键共用上下限；0 表示恢复默认。
pub fn reading_size(current: f32, delta: i8) -> f32 {
    if delta == 0 || !current.is_finite() {
        16.
    } else {
        (current + f32::from(delta)).clamp(9., 48.)
    }
}

fn settings_wait(elapsed: Duration) -> Duration {
    Duration::from_millis(1500)
        .saturating_sub(elapsed)
        .min(Duration::from_millis(350))
}

/// 写入串行化。滚动中连续更新的进度合并成最后一份快照，避免 fsync 阻塞 UI。
struct Writer {
    dirty: async_channel::Sender<()>,
    changes: async_channel::Receiver<()>,
    tx: Option<mpsc::Sender<AppConfig>>,
    status: async_channel::Receiver<Option<String>>,
    thread: Option<thread::JoinHandle<anyhow::Result<()>>>,
}
impl Writer {
    fn start(path: PathBuf, baseline: Arc<std::sync::Mutex<AppConfig>>) -> Self {
        let (tx, rx) = mpsc::channel::<AppConfig>();
        let (dirty, changes) = async_channel::bounded(1);
        let (report, status) = async_channel::unbounded();
        let thread = thread::spawn(move || {
            let mut previous = None;
            let mut last = Ok(());
            while let Ok(mut config) = rx.recv() {
                // 静默 350ms 即提交；连续滚动不能把首条变更推迟超过 1.5s。
                let start = Instant::now();
                loop {
                    let wait = settings_wait(start.elapsed());
                    if wait.is_zero() {
                        break;
                    }
                    let Ok(next) = rx.recv_timeout(wait) else {
                        break;
                    };
                    config = next;
                }
                let mut base = baseline.lock().unwrap();
                last = config.merge_save(&base, &path);
                if last.is_ok() {
                    *base = config;
                }
                drop(base);
                let error = last
                    .as_ref()
                    .err()
                    .map(|e| trf!("阅读设置未保存，下次更改时重试：{e:#}", [e]));
                if error != previous {
                    let _ = report.try_send(error.clone());
                    previous = error;
                }
            }
            last
        });
        Self {
            tx: Some(tx),
            dirty,
            changes,
            status,
            thread: Some(thread),
        }
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// 同一份文档在不同窗口有独立时间线；旋转属于 RasterKey，滤镜是应用层的像素变体。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key(pub RasterKey, pub PaperKey);
pub struct TextureCache {
    pub lru: LruByteBudget<Key, Image>,
    pub drops: usize,
    pub tiles: usize,
    pub stale: usize,
    pub dirty: bool,
}
impl TextureCache {
    fn new(mb: usize) -> Self {
        Self {
            lru: LruByteBudget::new(mb << 20),
            drops: 0,
            tiles: 0,
            stale: 0,
            dirty: false,
        }
    }
    pub fn resize(mb: usize, w: &mut Window, cx: &mut App) {
        picture::trim_parked(mb, cx);
        let target = mb << 20;
        let removed = {
            let a = state(cx);
            a.cache.dirty = true;
            protect_cache(a, target, None);
            a.cache.lru.set_budget(target)
        };
        release(removed, Some(w), cx);
    }
}
pub(super) fn release(images: Vec<Image>, mut window: Option<&mut Window>, cx: &mut App) {
    // 纹理失效时即使页面和倍率都没变，也必须重查缺口。
    if !images.is_empty() {
        let cache = &mut state(cx).cache;
        cache.dirty = true;
        cache.drops += images.len();
    }
    for img in images {
        cx.drop_image(img, window.as_deref_mut());
    }
}

#[derive(Default)]
pub struct Search {
    pub query: String,
    pub hits: Vec<SearchMatch>,
    /// PDFium 原始字符下标，和 hits 共用全局序号；摘录只保留可见页附近的小窗口。
    pub offsets: Vec<i32>,
    pub previews: find::Previews,
    pub index: usize,
    pub pending: bool,
    pub task: Option<gpui::Task<()>>,
}
impl Drop for Search {
    fn drop(&mut self) {
        // 先断开有界流，不能等几十万个小矩形 Vec 逐一析构后才让 worker 停止。
        self.task.take();
        if self.hits.len() >= 8192 {
            let hits = std::mem::take(&mut self.hits);
            rayon::spawn(move || drop(hits));
        }
    }
}
#[derive(Default)]
pub struct Selection {
    pub lines: Vec<TextRect>,
    /// 目录识别与划词共享同一份只读字框，拖选无需重新提取。
    pub text: Option<(usize, Arc<PageText>)>,
    pub range: std::ops::Range<usize>,
    /// range 始终升序；另记活动端，不能用旋转后的屏幕横坐标猜拖选方向。
    pub reversed: bool,
    pub start: Option<(usize, f64, f64)>,
    pub end: Option<(f64, f64)>,
    pub clicks: usize,
}

impl Selection {
    pub fn clear(&mut self) {
        self.start = None;
        self.end = None;
        self.range = 0..0;
        self.reversed = false;
        self.lines.clear();
    }
}
/// 阅读中的跨页状态不回写工作区。PDF 与看图共用命令，但初始值来自各自的偏好。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spread {
    pub mode: PageLayoutMode,
    pub order: SpreadOrder,
    pub cover: bool,
}
impl Spread {
    pub fn pages(c: &WindowPrefs) -> Self {
        Self {
            mode: c.page_layout,
            order: c.spread_order,
            cover: c.double_cover_page,
        }
    }
    pub fn saved(config: &AppConfig, path: &Path) -> Option<Self> {
        let b = config.spread_bookmarks.iter().find(|b| b.path == path)?;
        Some(Self {
            mode: b.mode,
            order: b.order,
            cover: b.cover,
        })
    }
    pub fn remember(self, path: PathBuf, config: &mut AppConfig) {
        config.spread_bookmarks.retain(|b| b.path != path);
        config.spread_bookmarks.insert(
            0,
            config::SpreadBookmark {
                path,
                mode: self.mode,
                order: self.order,
                cover: self.cover,
            },
        );
        config.spread_bookmarks.truncate(1000);
    }
    pub fn apply(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Layout(mode) => self.mode = mode,
            Cmd::Order(order) => self.order = order,
            Cmd::CoverPage => self.cover = !self.cover,
            _ => unreachable!(),
        }
    }
}
#[test]
fn explicit_layout_is_remembered_by_path_without_changing_defaults() {
    let mut c = AppConfig::default();
    let mut a = Spread::pages(&c);
    let b = a;
    a.apply(Cmd::Layout(PageLayoutMode::Double));
    a.remember("one.pdf".into(), &mut c);
    a.apply(Cmd::CoverPage);
    a.remember("one.pdf".into(), &mut c);
    assert_eq!(Spread::saved(&c, Path::new("one.pdf")), Some(a));
    assert_eq!(Spread::saved(&c, Path::new("two.pdf")), None);
    assert_eq!(c.spread_bookmarks.len(), 1);
    assert_eq!(Spread::pages(&c), b);
}
pub struct DocumentSession {
    pub(crate) zoom_state: zoom_policy::State,
    pub(crate) pending_open: Option<Option<Bookmark>>,
    pub jumps: jumps::Trail,
    pub spread: Spread,
    pub local_spread: bool,
    pub deck: Option<presentation::Reader>,
    pub note_draft: Option<Box<annotations::Draft>>,
    pub source: pdf_source_view::PdfSource,
    pub meta: Arc<DocumentMetadata>,
    pub layout: ContinuousLayout,
    pub view: ViewportState,
    /// 多页同屏且已滚到底时，单靠 scroll_y 无法区分用户指定的最后几页。
    pub destination: Option<usize>,
    /// 传统切页的独立页锁。自由缩放会清除跳页目标，但不能因此画出相邻行。
    pub paged: Option<usize>,
    /// 最后一次明确选择的适配方式；换排布时按新行重新计算，自由缩放后失效。
    pub fitted: Option<bool>,
    pub dimensions: (f64, f64, f64),
    pub content_gen: ViewportClock,
    pub(crate) links: canvas::links::Cache,
    pub header_preview: Option<Arc<asakoview_core::pdf_edit::HeaderFooterSpec>>,
    pub thumb_metrics: sidebar::Metrics,
    pub thumb_range: std::ops::Range<usize>,
    pub rail_range: std::ops::Range<usize>,
    // wanted 是本帧需求并集；issued 只含排队、光栅化、转换中尚未交还的键。
    pub plan: Vec<(Key, Priority)>,
    pub base_edges: HashMap<usize, u32>,
    pub raster_target: canvas::RasterTarget,
    wanted: HashMap<Key, Priority>,
    issued: HashMap<Key, PaintTicket>,
    failures: HashMap<Key, Retry>,
    pub owner: gpui::EntityId,
    pub visible: bool,
    /// 离开屏幕时保留上一帧可见页的底图与高清块；切回先复用这些贴图，缺口再补渲染。
    resume: Vec<Key>,
    parked_at: Option<Instant>,
    pub find: Option<Box<find::Pane>>,
    pub search: Search,
    // 与查询结构分开：Esc 清空结果后，再搜同一个词也不能复用代次。
    pub search_generation: u64,
    pub layout_revision: u64,
    pub ruler: std::cell::RefCell<rail::Ruler>,
    pub selection: Selection,
    pub draft: Option<ink::Draft>,
    pub error: Option<String>,
    pub motion: Option<motion::Motion>,
    pub input: motion::Kinetics,
    bookmark_task: Option<(Instant, gpui::Task<()>)>,
    pub free_anchor: bool,
    // 仅冒烟检查记录实际送入场景的键；不保存或重放旧屏幕坐标。
    #[cfg(feature = "smoke")]
    pub painted: Vec<Key>,
}
impl DocumentSession {
    pub fn capabilities(&self) -> DocumentCapabilities {
        self.meta.capabilities()
    }

    /// 明确导航（含搜索跳转）允许再次尝试先前放弃的页，不影响在途任务和短期退避。
    pub fn advance(&mut self) {
        let before = self.failures.len();
        self.failures.retain(|_, retry| retry.next.is_some());
        if self.failures.len() != before {
            // 主动重试可能恰好跳到同一页，同一倍率的计划也要重新派工。
            self.plan.clear();
        }
    }
    #[cfg(any(test, feature = "smoke"))]
    pub fn pending(&self, key: &Key) -> Option<&PaintTicket> {
        self.issued.get(key)
    }
    #[cfg(feature = "smoke")]
    pub fn pending_tiles(&self) -> impl Iterator<Item = (&Key, &PaintTicket)> {
        self.issued
            .iter()
            .filter(|(k, _)| matches!(k.0.layer, Layer::Detail(_)))
    }
    pub fn invalidate_content(&mut self) {
        self.content_gen.advance();
        self.links = Default::default();
        self.clear_resume();
        // 编辑写回可能复用原 DocumentId；不能把旧字框再交给新版目录识别。
        if self.selection.range.is_empty() {
            self.selection.text = None;
        }
        self.issued.clear();
        self.failures.clear();
        self.plan.clear();
        self.wanted.clear();
        #[cfg(feature = "smoke")]
        self.painted.clear();
    }
    /// 离开屏幕时记住上一帧真正可见的底图与高清块，不再为隐藏标签请求新页。
    /// 提取文字模式没有纸面计划，沿用进入该模式前记下的上一屏；已经隐藏的会话
    /// 再次 park 时保留原记录，不能让跨窗转移时的临时状态覆盖它。
    pub(crate) fn park(&mut self) {
        if self.visible {
            self.remember_screen();
            if !self.resume.is_empty() {
                self.parked_at = Some(Instant::now());
            }
        }
        self.visible = false;
        self.clear_demand();
    }
    /// 纸面离开屏幕前记下当前可见键：切走标签，或进入提取文字视图。
    /// 已有记录时不被空计划覆盖；隐藏会话不记录，避免把后台计划当成上一屏。
    pub(crate) fn remember_screen(&mut self) {
        if !self.visible || self.source.active {
            return;
        }
        let mut seen = HashSet::new();
        let keys: Vec<Key> = self
            .plan
            .iter()
            .filter(|(_, p)| matches!(p, Priority::VisibleBase | Priority::VisibleTile))
            .map(|(key, _)| *key)
            .filter(|key| seen.insert(*key))
            .collect();
        if !keys.is_empty() {
            self.resume = keys;
            self.parked_at = Some(Instant::now());
        }
    }
    /// 回到屏幕先保留旧贴图，等新一帧需求进入派发后再清空，避免切回或还原的首帧前被淘汰。
    pub(crate) fn show(&mut self) {
        self.visible = true;
        if !self.resume.is_empty() {
            self.parked_at = Some(Instant::now());
        }
    }
    fn clear_resume(&mut self) {
        self.resume.clear();
        self.parked_at = None;
    }
    /// 只撤回离开并集且尚未开工的键。已开工的离屏工作保留到完成，
    /// 此时若反向滚回，同一张工单仍在 issued 中，不会发第二次。
    fn reconcile(&mut self, wanted: HashMap<Key, Priority>, admitted: &HashSet<Key>) {
        self.issued
            .retain(|key, ticket| admitted.contains(key) || !ticket.withdraw());
        self.failures.retain(|key, _| wanted.contains_key(key));
        self.wanted = wanted;
    }
    pub fn new(meta: Arc<DocumentMetadata>, owner: gpui::EntityId, config: &WindowPrefs) -> Self {
        let mut layout = ContinuousLayout::new(&meta.pages, config.page_gap);
        let caps = meta.capabilities();
        if caps.spread_layout {
            layout.arrange(config.page_layout, config.spread_order);
            layout.set_cover_page(config.double_cover_page);
        }
        let paged = (meta.kind == DocumentKind::Presentation
            || caps.paginated && config.scroll_mode == ScrollMode::Paged)
            .then_some(0);
        Self {
            jumps: Default::default(),
            zoom_state: Default::default(),
            pending_open: None,
            spread: Spread::pages(config),
            local_spread: false,
            deck: None,
            note_draft: None,
            source: Default::default(),
            meta,
            layout,
            view: ViewportState::default(),
            destination: None,
            paged,
            fitted: None,
            dimensions: (0., 0., 0.),
            content_gen: Default::default(),
            links: Default::default(),
            plan: Vec::new(),
            base_edges: Default::default(),
            raster_target: Default::default(),
            wanted: Default::default(),
            failures: Default::default(),
            header_preview: None,
            thumb_metrics: Default::default(),
            thumb_range: 0..0,
            rail_range: 0..0,
            issued: Default::default(),
            owner,
            visible: true,
            resume: Vec::new(),
            parked_at: None,
            find: None,
            search: Default::default(),
            search_generation: 0,
            layout_revision: 0,
            ruler: Default::default(),
            selection: Default::default(),
            draft: None,
            error: None,
            motion: None,
            input: Default::default(),
            bookmark_task: None,
            free_anchor: config.free_zoom_anchor,
            #[cfg(feature = "smoke")]
            painted: vec![],
        }
    }
}

#[cfg(test)]
pub fn test_session() -> DocumentSession {
    let meta = DocumentMetadata {
        id: DocumentId(1),
        path: "test.pdf".into(),
        kind: DocumentKind::Pdf,
        title: None,
        author: None,
        outline: vec![],
        pages: vec![
            PageMetrics {
                width: 600.,
                height: 800.
            };
            521
        ],
    };
    let mut s = DocumentSession::new(Arc::new(meta), 1u64.into(), &AppConfig::default());
    s.dimensions = (900., 720., 1.);
    s.gap(11.);
    s.jump(40);
    s
}

pub struct WindowSnapshot {
    bounds: Option<config::SavedWindowBounds>,
    membership: tabbar::model::Membership,
    name: Option<String>,
    pub tabs: Vec<TabId>,
    pub active: Option<TabId>,
    pub focused: bool,
    restoring: bool,
}

impl WindowSnapshot {
    /// 先过滤不可持久化的条目，再给段和组编号。跨窗口即使运行时组号完全相同也重新起段。
    pub(crate) fn append(
        &self,
        out: &mut config::LastSession,
        mut path: impl FnMut(TabId) -> Option<PathBuf>,
    ) {
        let first = out.files.len();
        let mut active = None;
        let mut last = None;
        for &id in &self.tabs {
            let Some(file) = path(id) else {
                continue;
            };
            let ordinal = out.files.len();
            if Some(id) == self.active {
                active = Some(ordinal);
                out.active = ordinal;
            }
            let group = self.membership.of.get(&id);
            if let Some(meta) = group.and_then(|g| self.membership.groups.get(g)) {
                if group == last {
                    out.groups.last_mut().unwrap().len += 1;
                } else {
                    out.groups.push(meta.saved(ordinal));
                }
            }
            last = group;
            out.files.push(file);
        }
        let len = out.files.len() - first;
        if len > 0 {
            out.windows.push(config::SavedSegment {
                first,
                len,
                active,
                focused: self.focused,
            });
        }
    }
}
impl WorkspaceWindow {
    pub fn session_snapshot(&self, focused: bool, cx: &App) -> WindowSnapshot {
        let a = app(cx);
        WindowSnapshot {
            bounds: self.closing_bounds(),
            membership: self.nav.groups.live.clone(),
            name: a.routing.scope(self.entity_id).map(str::to_owned),
            tabs: self.split.as_ref().map_or_else(
                || self.nav.tabs.clone(),
                |s| {
                    s.panes
                        .iter()
                        .flat_map(|p| p.tabs.iter().copied())
                        .collect()
                },
            ),
            active: self.nav.active,
            focused,
            restoring: a.restoring.contains(&self.entity_id),
        }
    }
}

pub struct AppState {
    pub updates: updates::State,
    pub components: components::State,
    pub backup_busy: bool,
    pub draining_notes: bool,
    pub font_index: font_index::Index,
    #[cfg(any(test, feature = "smoke"))]
    pub test: bool,
    #[cfg(feature = "smoke")]
    pub extensions_test: bool,
    pub focused: Option<gpui::WindowId>,
    pub tab_dock: Option<tabbar::TabDockTarget>,
    pub shutting_down: bool,
    // 恢复过程只呈现已成功打开的项；尚未加载完不可覆盖完整的磁盘会话。
    pub restoring: HashSet<gpui::EntityId>,
    pub routing: routing::Router,
    #[cfg(windows)]
    pub tray: Option<tray::Tray>,
    pub mods: mods::Mods,
    pub notes: annotations::Notes,
    pub flow_writer: flow_notes::Writer,
    pub config: AppConfig,
    /// GPUI 窗口的系统外观只缓存在内存；设置与备份保存用户偏好，不保存今天的明暗。
    pub system_appearance: gpui::WindowAppearance,
    pub theme_preview: Option<ThemePreview>,
    pub theme_revision: u64,
    writer: Option<Writer>,
    pub(crate) settings_base: Arc<std::sync::Mutex<AppConfig>>,
    pub warning: Option<String>,
    pub settings_error: Option<String>,
    pub engine: Option<PdfEngine>,
    pub sessions: HashMap<TabId, TabEntry>,
    pub safe_mode: bool,
    pub data_dir: Option<PathBuf>,
    pub copy_serial: u64,
    pub writing: HashSet<PathBuf>,
    pub next_id: TabId,
    pub cache: TextureCache,
    // 首次离开图片工作集才分配；所有窗口和停放标签共用一份额度。
    pub picture_cache: Option<Box<picture::PictureCache>>,
    pub opens: usize,
}
impl gpui::Global for AppState {}
pub fn state(cx: &mut App) -> &mut AppState {
    cx.global_mut::<AppState>()
}
pub fn prefs<'a>(cx: &'a Context<WorkspaceWindow>) -> &'a WindowPrefs {
    let a = app(cx);
    a.config.prefs(a.routing.scope(cx.entity_id()))
}
/// 由调用控件的实体确定作用域，设置子窗与阅读窗走相同路径。
pub fn set_pref_leaf(cx: &mut Context<WorkspaceWindow>, key: &str, value: impl serde::Serialize) {
    let id = cx.entity_id();
    let a = state(cx);
    if let Err(e) = a.config.set_leaf(a.routing.scope(id), key, value) {
        a.settings_error = Some(e.to_string());
    }
}
pub fn app(cx: &App) -> &AppState {
    cx.global::<AppState>()
}
pub fn doc(cx: &App, id: TabId) -> &DocumentSession {
    tab(cx, id).pdf().expect("纸面命令只能发给 PDF")
}
pub fn edit(cx: &mut App, id: TabId) -> &mut DocumentSession {
    state(cx)
        .sessions
        .get_mut(&id)
        .and_then(TabEntry::pdf_mut)
        .expect("标签应有对应会话")
}

impl AppState {
    /// 正式版没有测试标志；调用方仍可用同一方法判定是否需要隔离系统写入。
    pub fn isolated(&self) -> bool {
        #[cfg(any(test, feature = "smoke"))]
        {
            self.test
        }
        #[cfg(not(any(test, feature = "smoke")))]
        {
            false
        }
    }
    pub fn testing_extensions(&self) -> bool {
        #[cfg(feature = "smoke")]
        {
            self.extensions_test
        }
        #[cfg(not(feature = "smoke"))]
        {
            false
        }
    }
    pub fn new(#[cfg(any(test, feature = "smoke"))] test: bool) -> Self {
        #[cfg(not(any(test, feature = "smoke")))]
        let test = false;
        let root = (!test).then(storage::data_dir).transpose();
        let data_dir = root.as_ref().ok().cloned().flatten();
        let path = data_dir.as_ref().map(|d| d.join("settings.toml"));
        let settings_base = Arc::new(std::sync::Mutex::new(AppConfig::default()));
        let (mut config, writer, warning) = if let Some(path) = &path {
            match AppConfig::load(path) {
                Ok(c) => {
                    *settings_base.lock().unwrap() = c.clone();
                    (
                        c,
                        Some(Writer::start(path.clone(), settings_base.clone())),
                        None,
                    )
                }
                Err(e) => (
                    AppConfig::read_only(path).unwrap_or_default(),
                    None,
                    Some(trf!("配置读取失败，已暂停写入：{e}", [e])),
                ),
            }
        } else {
            (
                AppConfig::default(),
                None,
                root.err().map(|e| trf!("无法读取系统数据目录：{e}", [e])),
            )
        };
        // 标注库加载也可能报错；先选定首窗语言。读取失败继续保留 writer=None，
        // 不能把回退的默认偏好写回损坏的 settings.toml。
        if !test {
            i18n::apply(config.language);
        }
        let notes = path
            .map(|p| annotations::Notes::load(p.with_file_name("annotations.toml")))
            .unwrap_or_default();
        Self::normalize(&mut config);
        keymap::sync(&config);
        let cache = TextureCache::new(config.cache_limit_mb);
        let mut a = Self {
            theme_preview: None,
            theme_revision: 0,
            config,
            system_appearance: Default::default(),
            settings_base,
            updates: Default::default(),
            components: Default::default(),
            #[cfg(any(test, feature = "smoke"))]
            test,
            #[cfg(feature = "smoke")]
            extensions_test: false,
            data_dir,
            backup_busy: false,
            draining_notes: false,
            font_index: Default::default(),
            safe_mode: false,
            copy_serial: 0,
            writing: Default::default(),
            focused: None,
            tab_dock: None,
            shutting_down: false,
            restoring: Default::default(),
            routing: Default::default(),
            #[cfg(windows)]
            tray: None,
            mods: Default::default(),
            notes,
            flow_writer: Default::default(),
            writer,
            warning,
            settings_error: None,
            cache,
            picture_cache: None,
            engine: None,
            sessions: HashMap::new(),
            next_id: 0,
            opens: 0,
        };
        a.refresh_themes();
        a
    }
    /// 只在失败或恢复时唤醒界面，不依赖发起保存的窗口还开着。
    pub fn observe_writers(cx: &mut App) {
        annotations::observe_writes(cx);
        Self::observe_settings(cx);
    }
    pub fn observe_settings(cx: &mut App) {
        let Some(writer) = &app(cx).writer else {
            return;
        };
        // 生产端只发一张脏票。一个批次中即使关掉上百个标签也只冻一次最新配置。
        // 暂停和退出同步刷尾，不依赖下一次事件循环或旧写者的定时器。
        let changes = writer.changes.clone();
        cx.spawn(async move |cx| {
            while changes.recv().await.is_ok() {
                cx.background_executor()
                    .timer(Duration::from_millis(75))
                    .await;
                let _ = changes.try_recv();
                if changes.is_closed() {
                    break;
                }
                cx.update(|cx| app(cx).flush_settings());
            }
        })
        .detach();
        let status = writer.status.clone();
        cx.spawn(async move |cx| {
            while let Ok(error) = status.recv().await {
                cx.update(|cx| {
                    state(cx).settings_error = error;
                    cx.refresh_windows();
                });
            }
        })
        .detach();
    }
    pub fn normalize(config: &mut AppConfig) {
        config.cache_limit_mb = config.cache_limit_mb.clamp(128, 1024);
        routing::migrate(config);
        // 导入旧配置时只修正越界叶子。母版先行，变体不得把刚继承的合法值固化下来。
        let scopes = std::iter::once(None)
            .chain(config.workspaces.iter().map(|g| Some(g.name.clone())))
            .collect::<Vec<_>>();
        for scope in scopes {
            let name = scope.as_deref();
            let c = config.prefs(name);
            let bounded = |v: f32, min: f32, max: f32, fallback: f32| {
                if v.is_finite() {
                    v.clamp(min, max)
                } else {
                    fallback
                }
            };
            for (key, old, value) in [
                ("page_gap", c.page_gap, c.page_gap.clamp(0., 24.)),
                (
                    "ui_font_scale",
                    c.ui_font_scale.into(),
                    bounded(c.ui_font_scale, 0.85, 1.4, 1.).into(),
                ),
                (
                    "content_font_size",
                    c.content_font_size.into(),
                    bounded(c.content_font_size, 9., 48., 16.).into(),
                ),
            ] {
                if old != value {
                    config.set_leaf(name, key, value).expect("修正偏好范围");
                }
            }
        }
        config.normalize().expect("已校验的配置须能解析工作区覆盖");
    }
    /// 只重排有效值确有变化的会话。母版编辑也会影响其它窗口的未覆盖字段；
    /// 各标签使用自己的新值，不能给全部窗口套用设置页正在展示的偏好。
    pub fn sync_preferences(&mut self, previous: &AppConfig) {
        if previous.custom_themes != self.config.custom_themes {
            self.refresh_themes();
        }
        let mut fonts = false;
        for entry in self.sessions.values_mut() {
            let name = self.routing.scope(entry.owner);
            let old = previous.prefs(name);
            let c = self.config.prefs(name);
            fonts |= old.fonts != c.fonts;
            let Some(s) = entry.pdf_mut() else { continue };
            if old.scroll_mode != c.scroll_mode && s.capabilities().paginated {
                s.rearrange(c.scroll_mode);
            }
            if old.page_gap != c.page_gap {
                s.gap(c.page_gap);
            }
            if PaperKey::resolve(previous, old) != PaperKey::resolve(&self.config, c) {
                self.cache.dirty = true;
                s.invalidate_content();
            }
            if old.free_zoom_anchor != c.free_zoom_anchor {
                s.freeze();
                s.free_anchor = c.free_zoom_anchor;
                if !s.free_anchor && s.dimensions.0 > 0. {
                    let b = s.extent(s.view.zoom());
                    s.view.scroll_x =
                        b.x + motion::horizontal(s.view.scroll_x - b.x, b.width, s.dimensions.0);
                }
            }
        }
        self.sync_document_zoom();
        if fonts {
            self.invalidate_fonts();
        }
    }
    /// 备份期间断开发送端，在工作线程等待最终原子写入；两个 join 都完成后才可恢复。
    pub fn pause_writers(&mut self) -> impl FnOnce() -> anyhow::Result<()> + Send + use<> {
        let settings = self.pause_settings();
        let notes = self.notes.pause();
        let flow = self.flow_writer.barrier();
        self.backup_busy = true;
        move || {
            let side = notes();
            let books = flow();
            settings()?;
            books?;
            side
        }
    }
    pub fn pause_settings(&mut self) -> impl FnOnce() -> anyhow::Result<()> + Send + use<> {
        self.flush_settings();
        let mut writer = self.writer.take();
        move || {
            let w = writer
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!(tr("配置写入已暂停")))?;
            w.tx.take();
            w.thread
                .take()
                .unwrap()
                .join()
                .map_err(|_| anyhow::anyhow!(tr("设置写入线程提前退出")))?
        }
    }
    pub fn resume_writers(&mut self) {
        self.resume_settings();
        self.resume_notes();
        self.backup_busy = false;
    }
    pub fn resume_notes(&mut self) {
        if let Some(root) = &self.data_dir {
            self.notes.resume(root.join("annotations.toml"));
        } else {
            self.notes.resume_memory();
        }
    }
    pub fn resume_settings(&mut self) {
        let root = self.data_dir.as_ref().unwrap();
        self.writer = Some(Writer::start(
            root.join("settings.toml"),
            self.settings_base.clone(),
        ));
        self.settings_error = None;
    }
    pub fn next_copy(&mut self) -> u64 {
        self.copy_serial += 1;
        self.copy_serial
    }
    pub fn blocked(&self) -> bool {
        self.backup_busy || self.updates.restarting || self.draining_notes
    }
    pub fn writable(&self) -> bool {
        self.writer.is_some() && self.data_dir.is_some()
    }
    pub fn save(&self) {
        if let Some(w) = &self.writer {
            let _ = w.dirty.try_send(());
        }
    }
    fn flush_settings(&self) {
        if let Some(tx) = self.writer.as_ref().and_then(|w| w.tx.as_ref()) {
            let _ = tx.send(self.config.clone());
        }
    }
    #[cfg(any(test, feature = "smoke"))]
    pub fn smoke_writer(&mut self, path: PathBuf) {
        assert!(self.isolated());
        self.data_dir = path.parent().map(Path::to_owned);
        self.notes = annotations::Notes::load(path.with_file_name("annotations.toml"));
        self.writer = Some(Writer::start(path, self.settings_base.clone()));
    }
    /// 备份只记录会话，不是一次关窗。真正退出则优先取最后聚焦的合法阅读窗口，
    /// 即便焦点停在独立编辑窗，也不让其尺寸或最小化占位坐标覆盖正常窗口。
    pub fn record_closing_windows(&mut self, windows: Vec<WindowSnapshot>, exiting: bool) {
        if self.config.remember_window_bounds
            && let Some((_, bounds)) = windows
                .iter()
                .filter_map(|v| v.bounds.map(|b| (v.focused, b)))
                .max_by_key(|(focused, _)| *focused)
        {
            self.config.remember_bounds(bounds);
        }
        self.record_windows(windows, exiting);
    }

    /// 单独关窗只保存该组；退出和备份同时记录哪些组应当在下次启动时唤醒。
    pub fn record_windows(&mut self, mut windows: Vec<WindowSnapshot>, exiting: bool) {
        // 编辑专窗不属于阅读会话。排除独立编辑标签后，若只剩编辑专窗，保留之前的
        // 启动恢复记录；真正空的阅读窗口仍可按原逻辑清空上次记录。就地编辑保留原图。
        windows.retain_mut(|v| {
            let empty = v.tabs.is_empty();
            v.tabs.retain(|id| {
                !self
                    .sessions
                    .get(id)
                    .and_then(TabEntry::picture)
                    .is_some_and(|p| p.editor.detached)
            });
            empty || !v.tabs.is_empty()
        });
        if windows.is_empty() {
            return;
        }
        if exiting {
            self.config.focused_workspace = None;
            self.config.ordinary.resume_on_start = false;
            for group in &mut self.config.workspaces {
                group.prefs.resume_on_start = false;
            }
        }
        windows.sort_by_key(|v| v.focused);
        let mut groups: HashMap<Option<String>, (config::LastSession, bool)> = HashMap::new();
        let mut seen = HashSet::new();
        for mut v in windows {
            if exiting && v.focused {
                self.config.focused_workspace.clone_from(&v.name);
            }
            v.tabs.retain(|id| seen.insert(*id));
            let (snapshot, loading) = groups.entry(v.name.clone()).or_default();
            *loading |= v.restoring;
            v.append(snapshot, |id| {
                self.sessions.get(&id).and_then(TabEntry::session_path)
            });
            self.remember_tabs(&v.tabs, v.active);
        }
        for (name, (snapshot, restoring)) in groups {
            let prefs = self.config.prefs_mut(name.as_deref());
            if !restoring {
                prefs.store_snapshot(snapshot);
            }
            prefs.resume_on_start = exiting && prefs.keep_open_files;
        }
        self.save();
    }
    #[cfg(test)]
    fn snapshot(&mut self, tabs: &[TabId], active: Option<TabId>) {
        self.record_windows(
            vec![WindowSnapshot {
                bounds: None,
                membership: Default::default(),
                name: None,
                tabs: tabs.to_vec(),
                active,
                focused: true,
                restoring: !self.restoring.is_empty(),
            }],
            true,
        );
    }
    fn remember_tabs(&mut self, tabs: &[TabId], active: Option<TabId>) {
        for &id in tabs
            .iter()
            .filter(|&&id| Some(id) != active)
            .chain(active.iter())
        {
            // 快照已经包含这一帧；不能让先前的节流任务跨过导入边界再写入旧位置。
            if let Some(s) = self.sessions.get_mut(&id).and_then(TabEntry::pdf_mut) {
                s.bookmark_task = None;
            }
            self.update_bookmark(id);
        }
    }
    pub fn shutdown(cx: &mut App) {
        ebook::shutdown();
        let windows: Vec<_> = cx
            .windows()
            .into_iter()
            .filter_map(|h| {
                let view = h.downcast::<WorkspaceWindow>()?.read(cx).ok()?;
                if view.parked {
                    return None;
                }
                Some(view.session_snapshot(Some(h.window_id()) == app(cx).focused, cx))
            })
            .collect();
        let a = state(cx);
        a.shutting_down = true;
        // STA 消息泵仍在时关闭页面。不能等线程局部状态销毁后再让 COM 回调清理窗口。
        for e in a.sessions.values_mut() {
            if let Some(s) = e.text_mut() {
                s.page.detach();
            }
        }
        for run in a.mods.running.values() {
            run.cancel.stop();
        }
        #[cfg(windows)]
        drop(a.tray.take());
        if !windows.is_empty() {
            a.record_closing_windows(windows, true);
        }
        // 关闭通道立即解除 350ms 写入合并等待，等原子替换完成再结束进程。
        a.flush_settings();
        drop(a.writer.take());
        a.notes.shutdown();
        let _ = a.flow_writer.flush();
    }
    /// 输入时只移动截止时间，不在滚轮事件里克隆整份配置（包含历史记录）。
    /// 一次手势只挂一个计时器，停手 150ms 后存最新位置；不停滚动时每秒留一次
    /// 快照。关闭、离开、导入和退出仍会在各自的同步边界直接保存。
    pub fn remember_soon(id: TabId, cx: &mut App) {
        let now = Instant::now();
        let due = now + Duration::from_millis(150);
        if let Some((next, _)) = &mut edit(cx, id).bookmark_task {
            *next = due;
            return;
        }
        let task = cx.spawn(async move |cx| {
            let limit = now + Duration::from_secs(1);
            let mut next = due;
            loop {
                cx.background_executor()
                    .timer(next.saturating_duration_since(Instant::now()))
                    .await;
                let later = cx.update(|cx| {
                    let s = app(cx).sessions.get(&id)?.pdf()?;
                    let deadline = s.bookmark_task.as_ref()?.0.min(limit);
                    if deadline > Instant::now() {
                        return Some(deadline);
                    }
                    state(cx).remember(id);
                    None
                });
                let Some(deadline) = later else { break };
                next = deadline;
            }
        });
        edit(cx, id).bookmark_task = Some((due, task));
    }
    pub fn remember(&mut self, id: TabId) {
        if let Some(s) = self.sessions.get_mut(&id).and_then(TabEntry::pdf_mut) {
            s.bookmark_task = None;
        }
        if self.update_bookmark(id) {
            self.save();
        }
    }
    fn update_bookmark(&mut self, id: TabId) -> bool {
        let Some(entry) = self.sessions.get(&id) else {
            return false;
        };
        if let Some(text) = entry.text() {
            return text.remember(&mut self.config);
        }
        let Some(s) = entry.pdf() else { return false };
        if self.notes.edits.contains_key(&s.meta.id)
            || self.notes.reopen.contains(&s.meta.id)
            || s.pending_open.is_some()
            || s.dimensions.0 == 0.
        {
            return false;
        }
        let current = Bookmark::capture(&s.meta.path, s.current(), &s.layout, &s.view);
        if let Some(pos) = self
            .config
            .bookmarks
            .iter()
            .position(|b| b.path == current.path)
        {
            if self.config.bookmarks[pos] == current {
                return false;
            }
            self.config.bookmarks.remove(pos);
        }
        self.config.bookmarks.push(current);
        const MAX_BOOKMARKS: usize = 1000;
        if self.config.bookmarks.len() > MAX_BOOKMARKS {
            let excess = self.config.bookmarks.len() - MAX_BOOKMARKS;
            self.config.bookmarks.drain(..excess);
        }
        true
    }
    /// 标签切走只撤销请求，保留最近一屏贴图，其余页面由全局 LRU 按预算回收；
    /// 最后一个引用关闭再主动清理。
    /// 拆窗不经过此处，保留在途请求及其代次。
    pub fn retire(id: TabId, close: bool, w: Option<&mut Window>, cx: &mut App) {
        if app(cx)
            .sessions
            .get(&id)
            .and_then(TabEntry::picture)
            .is_some()
        {
            picture::retire(id, close, w, cx);
            return;
        }
        let a = state(cx);
        let Some(entry) = a.sessions.get(&id) else {
            return;
        };
        if entry.pdf().is_none() {
            // 挂起/关闭时释放 GPU 纹理；保留相机与文件共享的矢量树。
            if !a.shutting_down {
                a.remember(id);
            }
            let mut vector = a
                .sessions
                .get_mut(&id)
                .and_then(TabEntry::text_mut)
                .map(|s| std::mem::take(&mut s.vector));
            if close {
                a.sessions.remove(&id);
            }
            if let Some(ref mut v) = vector {
                v.release(cx);
            }
            if !close && let Some(v) = vector {
                tab_mut(cx, id).text_mut().unwrap().vector = v;
            }
            return;
        }
        if entry.pdf().is_some_and(|s| s.visible) && !a.shutting_down {
            a.remember(id);
        }
        a.cache.dirty = true;
        let s = a.sessions.get_mut(&id).and_then(TabEntry::pdf_mut).unwrap();
        if close {
            s.visible = false;
            s.clear_demand();
        } else {
            s.park();
        }
        s.links = Default::default();
        if s.search.pending {
            s.reset_search();
        }
        if close {
            s.invalidate_content();
        } else {
            // 先清本栏计划，等全局分配后再撤票，避免撤掉另一窗仍在等的同一页。
            #[cfg(feature = "smoke")]
            s.painted.clear();
        }
        s.stop_input();
        let document = s.meta.id;
        if close {
            a.sessions.remove(&id);
        }
        if close
            && !a
                .sessions
                .values()
                .filter_map(TabEntry::pdf)
                .any(|s| s.meta.id == document)
        {
            let images = a.cache.lru.remove_where(|k| k.0.document == document);
            a.notes.close(document);
            drop(a.engine.as_ref().unwrap().close(document));
            release(images, w, cx);
        }
        dispatch(cx);
    }
}

/// 显示副本是独占的 BGRA，不在 PDFium、编辑、打印或导出缓冲上工作。
pub(crate) fn convert(mut r: Raster, key: PaperKey) -> anyhow::Result<Image> {
    key.bgra(&mut r.bgra);
    let pixels = image::RgbaImage::from_raw(r.width, r.height, r.bgra)
        .ok_or_else(|| anyhow::anyhow!(tr("BGRA 长度不匹配")))?;
    Ok(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
}

/// 精确底图不在固定档位表里。仅在缺图时查同页最近的旧倍率，
/// 绘制和淘汰保护共用同一选择；不为查找克隆纹理或提升其他键的热度。
pub fn relay_base(
    cached: impl Fn(&Key) -> bool,
    key: Key,
    size: PageMetrics,
    raster: &canvas::RasterTarget,
) -> Option<Key> {
    let edge = |layer| match layer {
        Layer::Base { long_edge } => Some(f64::from(long_edge)),
        Layer::DeviceBase(level) => Some(level.scale() * size.width.max(size.height)),
        Layer::Detail(_) => None,
    };
    let target = edge(key.0.layer)?;
    BASE_TIERS
        .into_iter()
        .map(|long_edge| Layer::Base { long_edge })
        .chain(raster.levels().map(Layer::DeviceBase))
        .filter(|layer| *layer != key.0.layer)
        .map(|layer| Key(RasterKey { layer, ..key.0 }, key.1))
        .filter(cached)
        .filter_map(|k| {
            let old = edge(k.0.layer)?;
            Some((k, (old / target).max(target / old), old))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.2.total_cmp(&a.2)))
        .map(|(k, _, _)| k)
}

/// 各窗保留最后一次实际显示的计划。同级按各栏的中心距离名次轮流取，
/// 最后用标签号打破平局，不能让 HashMap 或本帧最后绘制的栏决定谁被驱逐。
fn allocate<'a>(
    plans: impl Iterator<Item = (TabId, &'a DocumentSession)>,
    mut room: usize,
) -> Vec<(TabId, Key, Priority)> {
    let mut candidates = Vec::new();
    for (id, s) in plans {
        if !s.visible || s.source.active {
            continue;
        }
        for (rank, &(key, p)) in s.plan.iter().enumerate() {
            candidates.push((p, rank, id, key, s));
        }
    }
    // 先为实际显示的侧栏留空间，压力下牺牲的是邻页预热；后端仍按原优先级派工。
    candidates.sort_unstable_by_key(|&(p, rank, id, _, _)| {
        (p == Priority::Prefetch, p as usize, rank, id)
    });
    let mut seen = HashSet::with_capacity(candidates.len());
    let mut accepted = Vec::new();
    let mut tight = false;
    for (priority, _, id, key, s) in candidates {
        if !seen.insert(key) || tight && priority == Priority::Prefetch {
            continue;
        }
        let Some(region) = key.0.layer.region(s.layout.size(key.0.page)) else {
            continue;
        };
        let cost = region.width as usize * region.height as usize * 4;
        if cost > room {
            tight = true;
            continue;
        }
        room -= cost;
        accepted.push((id, key, priority));
    }
    accepted
}

/// 全局只付一份 BGRA 字节和一张工单，工单仍由原会话持有并受其内容代次约束。
pub fn dispatch(cx: &mut App) {
    let a = state(cx);
    if !std::mem::take(&mut a.cache.dirty) {
        return;
    }
    let accepted = allocate(
        a.sessions
            .iter()
            .filter_map(|(&id, e)| Some((id, e.pdf()?))),
        a.cache.lru.budget(),
    );
    let admitted: HashSet<_> = accepted.iter().map(|&(_, k, _)| k).collect();
    let mut issued = HashMap::new();
    for s in a.sessions.values_mut().filter_map(TabEntry::pdf_mut) {
        if s.plan.is_empty() && s.issued.is_empty() && s.wanted.is_empty() {
            continue;
        }
        let mut wanted = std::mem::take(&mut s.wanted);
        wanted.clear();
        if s.visible && !s.source.active {
            for &(key, p) in &s.plan {
                if admitted.contains(&key) {
                    wanted.entry(key).or_insert(p);
                }
            }
        }
        // 新一帧计划已进入派发，切回前保留的旧贴图到此才交出保护权。
        if s.visible && !s.plan.is_empty() {
            s.clear_resume();
        }
        // 原发起栏滚走时，另一栏仍在等同一键，不撤回在途任务。
        s.reconcile(wanted, &admitted);
        issued.extend(s.issued.iter().map(|(&k, t)| (k, t.clone())));
    }
    let mut missing = vec![];
    let now = Instant::now();
    for (index, (id, key, p)) in accepted.into_iter().enumerate() {
        if let Some(ticket) = issued.get(&key) {
            ticket.reprioritize(p, index);
            continue;
        }
        let s = a.sessions.get_mut(&id).and_then(TabEntry::pdf_mut).unwrap();
        // 使用 contains 只查存在性不刷新 LRU，避免高优底图反被后遍历的低优预取推向淘汰端。
        if a.cache.lru.contains(&key) {
            s.failures.remove(&key);
        } else if s
            .failures
            .get(&key)
            .is_none_or(|f| f.next.is_some_and(|t| t <= now))
        {
            missing.push((id, key, p, index));
        }
    }
    for (id, key, p, index) in missing {
        request(id, key, p, index, cx);
    }
}

/// 仅在确实要淘汰时刷新工作集热度。优先层级固定为：当前可见底图与高清块 >
/// 切回但尚未建立新计划的保留键 > 最近停放的后台标签上一屏 > 其它旧缓存。
/// 后台保留合计不超过目标预算的三分之一，提取文字模式的上一屏同样计入。
/// get 会把键移到 MRU，因此统一按优先级从低到高触摸，最后触摸的当前底图最晚被淘汰。
pub(crate) fn protect_cache(a: &mut AppState, target: usize, incoming: Option<(Key, usize)>) {
    let AppState {
        cache, sessions, ..
    } = a;
    let cache = &mut cache.lru;
    let incoming_key = incoming.map(|(key, _)| key);
    let bytes = incoming.map_or(0, |(_, bytes)| bytes);
    if cache.used() + bytes <= target {
        return;
    }
    let mut visible: Vec<(TabId, &DocumentSession)> = sessions
        .iter()
        .filter_map(|(&id, e)| Some((id, e.pdf()?)))
        .filter(|(_, s)| s.visible && !s.source.active)
        .collect();
    visible.sort_unstable_by_key(|(id, _)| *id);
    let mut visible_keys = HashSet::new();
    let mut tiles = Vec::new();
    let mut bases = Vec::new();
    for &(_, s) in &visible {
        for &(key, p) in &s.plan {
            if !matches!(p, Priority::VisibleBase | Priority::VisibleTile)
                || !visible_keys.insert(key)
            {
                continue;
            }
            if p == Priority::VisibleTile {
                tiles.push(key);
            } else {
                bases.push(key);
            }
        }
        for (&key, &p) in &s.wanted {
            if !matches!(p, Priority::VisibleBase | Priority::VisibleTile)
                || !visible_keys.insert(key)
            {
                continue;
            }
            if p == Priority::VisibleTile {
                tiles.push(key);
            } else {
                bases.push(key);
            }
        }
    }
    // 提取文字模式没有可见纸面，但它的上一屏仍属于后台保留项。
    let mut parked: Vec<(bool, Instant, TabId, &DocumentSession)> = sessions
        .iter()
        .filter_map(|(&id, e)| Some((id, e.pdf()?)))
        .filter(|(_, s)| !s.resume.is_empty())
        .filter_map(|(id, s)| Some((s.visible, s.parked_at?, id, s)))
        .collect();
    // 正在屏幕上的保留键（切回但尚未派发）先于任何已停放标签，其次按最近停放，
    // 最后用标签号打破平局；不能只靠时间戳近似分层。
    parked.sort_unstable_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
    });
    let limit = target / 3;
    let mut kept = 0usize;
    let mut seen = HashSet::new();
    let mut chosen = Vec::new();
    for (_, _, _, s) in parked {
        for &key in &s.resume {
            if kept >= limit {
                break;
            }
            if Some(key) == incoming_key || visible_keys.contains(&key) || !seen.insert(key) {
                continue;
            }
            let Some(cost) = cache.bytes_of(&key) else {
                seen.remove(&key);
                continue;
            };
            if kept + cost > limit {
                seen.remove(&key);
                continue;
            }
            kept += cost;
            chosen.push(key);
        }
    }
    for key in chosen.into_iter().rev() {
        cache.get(&key);
    }
    let mut relayed = HashSet::new();
    let mut missing_bases = Vec::new();
    for &(_, s) in &visible {
        let mut note = |key: Key| {
            if Some(key) != incoming_key && !cache.contains(&key) && relayed.insert(key) {
                missing_bases.push((key, s));
            }
        };
        for &(key, p) in &s.plan {
            if p == Priority::VisibleBase {
                note(key);
            }
        }
        for (&key, &p) in &s.wanted {
            if p == Priority::VisibleBase {
                note(key);
            }
        }
    }
    for (key, s) in missing_bases {
        if let Some(old) = relay_base(
            |k| cache.contains(k),
            key,
            s.layout.size(key.0.page),
            &s.raster_target,
        ) {
            cache.get(&old);
        }
    }
    for &key in tiles.iter().rev() {
        if Some(key) != incoming_key {
            cache.get(&key);
        }
    }
    for &key in bases.iter().rev() {
        if Some(key) != incoming_key {
            cache.get(&key);
        }
    }
}

fn protect_visible(a: &mut AppState, incoming: Key, bytes: usize) {
    let target = a.cache.lru.budget();
    protect_cache(a, target, Some((incoming, bytes)));
}

/// 三次退避后停止自动重试；离开需求区、明确重新导航或内容变化可恢复。
#[derive(Default)]
struct Retry {
    attempts: usize,
    next: Option<Instant>,
}
impl Retry {
    fn fail(&mut self, now: Instant) -> Option<Instant> {
        self.next = [80, 240, 720]
            .get(self.attempts)
            .map(|&ms| now + Duration::from_millis(ms));
        self.attempts += 1;
        self.next
    }
}

/// 回调只捕获会话 id，拆窗后由 session.owner 找到新视图。撤回与旧代的回调
/// 不能移除后来为同一键新建的工单。成功和失败都先摘除本次 issued，再做交接。
fn request(id: TabId, key: Key, priority: Priority, index: usize, cx: &mut App) {
    let a = state(cx);
    let Some(engine) = &a.engine else { return };
    let s = a.sessions.get_mut(&id).and_then(TabEntry::pdf_mut).unwrap();
    let generation = s.content_gen.current();
    let ticket = PaintTicket::new(priority, index);
    s.issued.insert(key, ticket.clone());
    let mut physical = key.0;
    let rx = a
        .notes
        .edits
        .get(&key.0.document)
        .and_then(|e| {
            e.render(
                engine,
                &mut physical,
                priority,
                generation.clone(),
                ticket.clone(),
            )
        })
        .unwrap_or_else(|| {
            engine.render_tracked(physical, priority, generation.clone(), ticket.clone())
        });
    let token = generation.clone();
    let task = cx.background_spawn(async move {
        let raster = rx.recv().await??;
        if !token.is_current() {
            anyhow::bail!(tr("内容已失效"));
        }
        let bytes = raster.bgra.len();
        Ok::<_, anyhow::Error>((convert(raster, key.1)?, bytes))
    });
    cx.spawn(async move |cx| {
        let result = task.await;
        let retry = cx.update(|cx| {
            let a = state(cx);
            // 按交付时的实际订阅者通知；原发起标签被关闭或旋转时，其余栏需重新派工。
            let mut needed = false;
            let mut owners = HashSet::new();
            for s in a
                .sessions
                .values()
                .filter_map(TabEntry::pdf)
                .filter(|s| s.visible && !s.source.active)
            {
                if let Some(&p) = s.wanted.get(&key) {
                    needed = true;
                    if p != Priority::Prefetch {
                        owners.insert(s.owner);
                    }
                }
            }
            if !generation.is_current() || ticket.withdrawn() {
                a.cache.dirty = true;
                a.cache.stale += 1;
                for owner in owners {
                    cx.notify(owner);
                }
                return None;
            }
            let s = a.sessions.get_mut(&id)?.pdf_mut()?;
            s.issued.remove(&key);
            if !needed {
                return None;
            }
            match result {
                Ok((image, bytes)) => {
                    s.failures.remove(&key);
                    // 预取可能已经变为可见，反之亦然。回调按最新优先级决定是否唤醒。
                    if a.cache.lru.get(&key).is_none() {
                        if matches!(key.0.layer, Layer::Detail(_)) {
                            a.cache.tiles += 1;
                        }
                        protect_visible(a, key, bytes);
                        let removed = a.cache.lru.insert(key, image, bytes);
                        release(removed, None, cx);
                    }
                }
                Err(e) => {
                    if !s.wanted.contains_key(&key) {
                        a.cache.dirty = true;
                        for owner in owners {
                            cx.notify(owner);
                        }
                        return None;
                    }
                    if let Some(deadline) = s.failures.entry(key).or_default().fail(Instant::now())
                    {
                        return Some(deadline);
                    }
                    s.error = Some(trf!("第 {} 页：{e:#}", [e], key.0.page + 1));
                }
            }
            for owner in owners {
                cx.notify(owner);
            }
            None
        });
        // 无动画时也要能从一次临时失败自行恢复。只唤醒仍需要此键的当前窗口。
        if let Some(deadline) = retry {
            cx.background_executor()
                .timer(deadline.saturating_duration_since(Instant::now()))
                .await;
            cx.update(|cx| {
                if generation.is_current()
                    && let Some(s) = app(cx).sessions.get(&id).and_then(TabEntry::pdf)
                    && s.failures
                        .get(&key)
                        .is_some_and(|f| f.next == Some(deadline))
                {
                    let owner = s.owner;
                    state(cx).cache.dirty = true;
                    cx.notify(owner);
                }
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_cannot_debounce_forever() {
        for (elapsed, wait) in [(0, 350), (1100, 350), (1400, 100), (1500, 0), (1700, 0)] {
            assert_eq!(
                settings_wait(Duration::from_millis(elapsed)),
                Duration::from_millis(wait)
            );
        }
    }

    #[test]
    fn settings_writer_reports_failure_and_recovery() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.toml");
        std::fs::create_dir(&path)?;
        let writer = Writer::start(path.clone(), Default::default());
        let tx = writer.tx.as_ref().unwrap();
        tx.send(AppConfig::default())?;
        assert!(writer.status.recv_blocking()?.unwrap().contains("未保存"));
        std::fs::remove_dir(&path)?;
        tx.send(AppConfig {
            ordinary: WindowPrefs {
                content_font_size: 42.,
                ..Default::default()
            },
            ..Default::default()
        })?;
        assert_eq!(writer.status.recv_blocking()?, None);
        assert_eq!(AppConfig::load(&path)?.content_font_size, 42.);
        Ok(())
    }

    #[test]
    fn reading_steps_match_loaded_bounds() {
        for (size, delta, expected) in [
            (9., -1, 9.),
            (12., -1, 11.),
            (32., 1, 33.),
            (48., 1, 48.),
            (9., 0, 16.),
        ] {
            assert_eq!(reading_size(size, delta), expected);
            let mut config = AppConfig {
                ordinary: WindowPrefs {
                    content_font_size: expected,
                    ..Default::default()
                },
                ..Default::default()
            };
            AppState::normalize(&mut config);
            assert_eq!(config.content_font_size, expected);
        }
    }

    #[test]
    fn preserve_intersection_and_inflight_across_view_changes() {
        let mut s = test_session();
        let token = s.content_gen.current();
        let keys = [4, 5, 6].map(|p| canvas::thumbnail(&s, p, PaperKey::Original));
        let tickets = keys.map(|k| {
            let ticket = PaintTicket::new(Priority::Thumbnail, 0);
            s.issued.insert(k, ticket.clone());
            ticket
        });
        assert!(tickets[1].start());
        s.roll((0., 1.), Instant::now());
        s.zoom_wheel((300., 100.), 1., Instant::now());
        s.reconcile(
            HashMap::from([(keys[0], Priority::Thumbnail)]),
            &HashSet::from([keys[0]]),
        );
        assert!(token.is_current());
        assert!(s.pending(&keys[0]).unwrap().start() && !tickets[0].start());
        assert!(s.pending(&keys[1]).is_some() && !tickets[1].withdrawn());
        assert!(s.pending(&keys[2]).is_none() && tickets[2].withdrawn());
        s.rotate();
        assert!(!token.is_current() && s.issued.is_empty());
    }

    #[test]
    fn hidden_owner_withdraws_only_unshared_queue() {
        let mut a = test_session();
        let mut b = test_session();
        let shared = canvas::thumbnail(&a, 0, PaperKey::Original);
        let own = canvas::thumbnail(&a, 1, PaperKey::Original);
        let p = Priority::Thumbnail;
        b.plan.push((shared, p));
        let tickets = [shared, own].map(|key| {
            let t = PaintTicket::new(p, 0);
            a.issued.insert(key, t.clone());
            t
        });
        a.rail_range = 0..2;
        a.plan = vec![(shared, p), (own, p)];
        a.clear_demand();
        assert!(a.rail_range.is_empty() && a.plan.is_empty());
        a.visible = false;
        let admitted = allocate([(1, &a), (2, &b)].into_iter(), usize::MAX)
            .into_iter()
            .map(|(_, k, _)| k)
            .collect();
        a.reconcile(HashMap::new(), &admitted);
        assert!(!tickets[0].withdrawn() && tickets[1].withdrawn());
        a.reconcile(HashMap::new(), &HashSet::new());
        assert!(tickets[0].withdrawn());
    }

    #[test]
    fn combined_budget_admits_shared_pixels_once_before_prefetch() {
        let mut left = test_session();
        let mut right = test_session();
        let [shared, near, extra] =
            [2, 3, 4].map(|p| canvas::thumbnail(&left, p, PaperKey::Original));
        left.plan = vec![(shared, Priority::VisibleBase), (extra, Priority::Prefetch)];
        right.plan = vec![
            (shared, Priority::VisibleBase),
            (near, Priority::VisibleTile),
        ];
        let r = shared.0.layer.region(left.layout.size(2)).unwrap();
        let budget = (r.width * r.height * 4 * 2) as usize;
        let expected = vec![
            (1, shared, Priority::VisibleBase),
            (2, near, Priority::VisibleTile),
        ];
        for plans in [[(1, &left), (2, &right)], [(2, &right), (1, &left)]] {
            assert_eq!(allocate(plans.into_iter(), budget), expected);
        }
    }

    #[test]
    fn pressure_suppresses_neighbors_before_visible_thumbnails() {
        let mut s = test_session();
        let [a, b, c] = [1, 2, 3].map(|p| canvas::thumbnail(&s, p, PaperKey::Original));
        s.plan = vec![
            (a, Priority::VisibleBase),
            (b, Priority::Prefetch),
            (c, Priority::Thumbnail),
        ];
        let r = a.0.layer.region(s.layout.size(1)).unwrap();
        let budget = (r.width * r.height * 4 * 2) as usize;
        assert_eq!(
            allocate([(1, &s)].into_iter(), budget),
            [(1, a, Priority::VisibleBase), (1, c, Priority::Thumbnail)]
        );
    }
    #[test]
    fn snapshot_groups_filter_slots_and_do_not_merge_across_windows() {
        let mut result = config::LastSession::default();
        for base in [0, 4] {
            let mut nav = Navigation::new(Some(base));
            for i in 1..4 {
                nav.append_tab(base + i);
            }
            let g = nav.new_group(base);
            for i in 1..4 {
                nav.assign(base + i, Some(g));
            }
            let view = WindowSnapshot {
                bounds: None,
                name: None,
                focused: base == 4,
                restoring: false,
                active: Some(base + 2),
                tabs: nav.tabs,
                membership: nav.groups.live,
            };
            view.append(&mut result, |i| match i - base {
                0 | 2 => Some("same.pdf".into()),
                1 => None,
                _ => Some("folder".into()),
            });
        }
        assert_eq!(
            (
                result.files.len(),
                result.active,
                result.groups.len(),
                result.windows.len()
            ),
            (6, 4, 2, 2)
        );
        assert_eq!((result.groups[1].first, result.groups[1].len), (3, 3));
        let filtered = result.project_indices(&[1, 2, 3, 4]);
        assert_eq!(filtered.windows[1].active, Some(3));
        assert_eq!(filtered.groups.len(), 2);
        let mut a = AppState::new(true);
        a.config.keep_open_files = true;
        a.config.store_snapshot(filtered);
        Preference::KeepFiles.apply(&mut a, None).unwrap();
        assert_eq!(a.config.last_session, config::LastSession::default());
    }
    #[test]
    fn restoring_cannot_replace_pending_slots_with_an_empty_snapshot() {
        let mut app = AppState::new(true);
        app.config.keep_open_files = true;
        app.config
            .store_session(vec!["a.epub".into(), "b.pdf".into()], 1);
        let before = app.config.last_session.clone();
        app.restoring.insert(1u64.into());
        app.snapshot(&[], None);
        assert_eq!(app.config.last_session, before);
        app.restoring.clear();
        app.snapshot(&[], None);
        assert!(app.config.last_session.files.is_empty());
    }
    #[test]
    fn failed_work_has_a_bounded_retry_budget() {
        let now = Instant::now();
        let mut retry = Retry::default();
        for delay in [80, 240, 720] {
            assert_eq!(retry.fail(now), Some(now + Duration::from_millis(delay)));
        }
        assert_eq!(retry.fail(now), None);
        let mut s = test_session();
        let key = canvas::thumbnail(&s, 0, PaperKey::Original);
        s.plan.push((key, Priority::Thumbnail));
        s.failures.insert(key, retry);
        s.reconcile(
            HashMap::from([(key, Priority::Thumbnail)]),
            &HashSet::from([key]),
        );
        assert!(s.failures.contains_key(&key));
        s.advance();
        assert!(!s.failures.contains_key(&key));
        assert!(s.plan.is_empty(), "同页重试不能沿用已失败的绘制计划");
    }
    fn pdf_entry(session: DocumentSession) -> TabEntry {
        TabEntry {
            owner: 1u64.into(),
            tree: None,
            content: TabContent::Pdf(session),
        }
    }
    fn test_base_key(session: &DocumentSession, page: usize, long_edge: u32) -> Key {
        Key(
            RasterKey {
                document: session.meta.id,
                page,
                rotation: session.layout.rotation(page),
                layer: Layer::Base { long_edge },
            },
            PaperKey::Original,
        )
    }
    fn test_key(document: u64, page: usize, long_edge: u32) -> Key {
        Key(
            RasterKey {
                document: DocumentId(document),
                page,
                rotation: Rotation::R0,
                layer: Layer::Base { long_edge },
            },
            PaperKey::Original,
        )
    }
    fn unit_image() -> Image {
        convert(
            Raster {
                width: 1,
                height: 1,
                bgra: vec![0, 0, 0, 0],
            },
            PaperKey::Original,
        )
        .unwrap()
    }
    fn push_image(app: &mut AppState, key: Key, cost: usize) {
        protect_visible(app, key, cost);
        let removed = app.cache.lru.insert(key, unit_image(), cost);
        assert!(removed.len() <= 1);
    }
    #[test]
    fn parking_keeps_only_visible_textures_and_clears_on_show() {
        let mut s = test_session();
        let page = s.current();
        let base = test_base_key(&s, page, 720);
        let tile = Key(
            RasterKey {
                layer: Layer::Detail(Tile {
                    level: Level::for_scale(4.),
                    col: 0,
                    row: 0,
                }),
                ..base.0
            },
            PaperKey::Original,
        );
        let next = test_base_key(&s, page + 1, 720);
        s.plan = vec![
            (base, Priority::VisibleBase),
            (tile, Priority::VisibleTile),
            (base, Priority::VisibleTile),
            (next, Priority::Prefetch),
        ];
        s.park();
        assert!(!s.visible && s.plan.is_empty());
        assert_eq!(s.resume, vec![base, tile]);
        assert!(s.parked_at.is_some());
        // 已隐藏时重复 park 保留原记录，跨窗转移的临时空 plan 不能覆盖它。
        s.plan.push((next, Priority::Prefetch));
        s.park();
        assert_eq!(s.resume, vec![base, tile]);
        s.show();
        assert!(s.visible && s.resume == vec![base, tile] && s.parked_at.is_some());
        // 新一帧计划进入派发后，旧保留键才交出保护权。
        s.clear_resume();
        assert!(s.resume.is_empty() && s.parked_at.is_none());
        s.plan.push((base, Priority::VisibleBase));
        s.park();
        s.invalidate_content();
        assert!(s.resume.is_empty() && s.parked_at.is_none());
    }
    #[test]
    fn parked_pdf_survives_other_pdf_churn_without_evicting_visible_pages() {
        let mut active = test_session();
        let mut parked = test_session();
        parked.meta = Arc::new(DocumentMetadata {
            id: DocumentId(2),
            ..(*parked.meta).clone()
        });
        let parked_keys = [
            test_base_key(&parked, 0, 360),
            test_base_key(&parked, 1, 360),
        ];
        let region = Layer::Base { long_edge: 360 }
            .region(parked.layout.size(0))
            .unwrap();
        let cost = region.width as usize * region.height as usize * 4;
        parked.plan = parked_keys
            .iter()
            .map(|&key| (key, Priority::VisibleBase))
            .collect();
        parked.park();
        let visible = test_base_key(&active, 0, 360);
        active.wanted = HashMap::from([(visible, Priority::VisibleBase)]);
        let mut app = AppState::new(true);
        app.cache.lru = LruByteBudget::new(cost * 12);
        app.sessions.insert(1, pdf_entry(active));
        app.sessions.insert(2, pdf_entry(parked));
        for key in parked_keys.into_iter().chain([visible]) {
            assert!(app.cache.lru.insert(key, unit_image(), cost).is_empty());
        }
        let mut incoming = Vec::new();
        for page in 0..12 {
            let key = test_key(3, page, 360);
            protect_visible(&mut app, key, cost);
            let removed = app.cache.lru.insert(key, unit_image(), cost);
            assert!(removed.len() <= 1);
            incoming.push(key);
        }
        assert_eq!(app.cache.lru.used(), cost * 12);
        assert!(
            app.cache.lru.contains(&parked_keys[0]) && app.cache.lru.contains(&parked_keys[1]),
            "活跃 PDF 持续渲染挤掉了后台标签上一屏纹理"
        );
        assert!(
            app.cache.lru.contains(&visible),
            "当前可见底图必须先于后台保留项生存"
        );
        assert!(
            !app.cache.lru.contains(&incoming[0]),
            "普通旧页仍应按 LRU 淘汰"
        );
    }
    #[test]
    fn parked_share_is_bounded_and_yields_to_visible_working_set() {
        let mut active = test_session();
        let mut parked = test_session();
        parked.meta = Arc::new(DocumentMetadata {
            id: DocumentId(2),
            ..(*parked.meta).clone()
        });
        let parked_keys = [
            test_base_key(&parked, 0, 360),
            test_base_key(&parked, 1, 360),
        ];
        let region = Layer::Base { long_edge: 360 }
            .region(parked.layout.size(0))
            .unwrap();
        let cost = region.width as usize * region.height as usize * 4;
        parked.plan = parked_keys
            .iter()
            .map(|&key| (key, Priority::VisibleBase))
            .collect();
        parked.park();
        let visible = test_base_key(&active, 0, 360);
        active.wanted = HashMap::from([(visible, Priority::VisibleBase)]);
        let mut app = AppState::new(true);
        // 四份贴图的预算，后台保留额度为三分之一：只够最近停放标签的一键（一份贴图）。
        app.cache.lru = LruByteBudget::new(cost * 4);
        app.sessions.insert(1, pdf_entry(active));
        app.sessions.insert(2, pdf_entry(parked));
        for key in parked_keys.into_iter().chain([visible]) {
            assert!(app.cache.lru.insert(key, unit_image(), cost).is_empty());
        }
        for page in 0..4 {
            let key = test_key(3, page, 360);
            protect_visible(&mut app, key, cost);
            let removed = app.cache.lru.insert(key, unit_image(), cost);
            assert!(removed.len() <= 1);
        }
        assert!(
            app.cache.lru.contains(&parked_keys[0]),
            "最近停放标签的底图应保留"
        );
        assert!(
            !app.cache.lru.contains(&parked_keys[1]),
            "后台保留总量必须受限"
        );
        assert!(app.cache.lru.contains(&visible), "当前可见底图优先");
        // 当前可见工作集占满三份预算时，再插入第四份不能牺牲当前可见键。
        app.cache.lru = LruByteBudget::new(cost * 3);
        let active = match app.sessions.get_mut(&1).unwrap().content {
            TabContent::Pdf(ref mut s) => s,
            _ => unreachable!(),
        };
        let second = test_base_key(active, 1, 360);
        active.wanted.insert(second, Priority::VisibleBase);
        let parked_key = parked_keys[0];
        assert!(
            app.cache
                .lru
                .insert(parked_key, unit_image(), cost)
                .is_empty()
        );
        assert!(app.cache.lru.insert(visible, unit_image(), cost).is_empty());
        assert!(app.cache.lru.insert(second, unit_image(), cost).is_empty());
        for page in 0..3 {
            let key = test_key(4, page, 360);
            protect_visible(&mut app, key, cost);
            let removed = app.cache.lru.insert(key, unit_image(), cost);
            assert!(removed.len() <= 1);
        }
        assert!(app.cache.lru.contains(&visible) && app.cache.lru.contains(&second));
        assert!(
            !app.cache.lru.contains(&parked_key),
            "空间不足时先牺牲后台保留项"
        );
    }
    fn parked_session(id: u64) -> DocumentSession {
        let mut s = test_session();
        s.meta = Arc::new(DocumentMetadata {
            id: DocumentId(id),
            ..(*s.meta).clone()
        });
        s
    }
    fn cost_of(session: &DocumentSession) -> usize {
        let region = Layer::Base { long_edge: 360 }
            .region(session.layout.size(0))
            .unwrap();
        region.width as usize * region.height as usize * 4
    }
    #[test]
    fn newer_parked_tab_outlives_older_when_visible_set_presses_budget() {
        let now = Instant::now();
        let mut older = parked_session(2);
        let older_key = test_base_key(&older, 0, 360);
        older.visible = false;
        older.resume = vec![older_key];
        older.parked_at = Some(now);
        let mut newer = parked_session(3);
        let newer_key = test_base_key(&newer, 0, 360);
        newer.visible = false;
        newer.resume = vec![newer_key];
        newer.parked_at = Some(now + Duration::from_millis(10));
        let mut active = test_session();
        let visible_keys: Vec<Key> = (0..4)
            .map(|page| test_base_key(&active, page, 360))
            .collect();
        active.wanted = visible_keys
            .iter()
            .map(|&key| (key, Priority::VisibleBase))
            .collect();
        let cost = cost_of(&active);
        let mut app = AppState::new(true);
        app.cache.lru = LruByteBudget::new(cost * 6);
        app.sessions.insert(1, pdf_entry(active));
        app.sessions.insert(2, pdf_entry(older));
        app.sessions.insert(3, pdf_entry(newer));
        for key in [older_key, newer_key]
            .into_iter()
            .chain(visible_keys.iter().copied())
        {
            assert!(app.cache.lru.insert(key, unit_image(), cost).is_empty());
        }
        push_image(&mut app, test_key(4, 0, 360), cost);
        assert!(
            app.cache.lru.contains(&newer_key),
            "最近停放的后台标签应优先保留"
        );
        assert!(
            !app.cache.lru.contains(&older_key),
            "空间不足时先淘汰更旧的后台保留项"
        );
        for key in &visible_keys {
            assert!(app.cache.lru.contains(key), "当前可见底图必须保留");
        }
    }
    #[test]
    fn earlier_parked_keys_survive_before_later_tiles() {
        let mut parked = parked_session(2);
        let keys = [
            test_base_key(&parked, 0, 360),
            test_base_key(&parked, 1, 360),
        ];
        parked.visible = false;
        parked.resume = keys.to_vec();
        parked.parked_at = Some(Instant::now());
        let mut active = test_session();
        let visible_keys: Vec<Key> = (0..4)
            .map(|page| test_base_key(&active, page, 360))
            .collect();
        active.wanted = visible_keys
            .iter()
            .map(|&key| (key, Priority::VisibleBase))
            .collect();
        let cost = cost_of(&active);
        let mut app = AppState::new(true);
        app.cache.lru = LruByteBudget::new(cost * 6);
        app.sessions.insert(1, pdf_entry(active));
        app.sessions.insert(2, pdf_entry(parked));
        for key in keys.into_iter().chain(visible_keys.iter().copied()) {
            assert!(app.cache.lru.insert(key, unit_image(), cost).is_empty());
        }
        push_image(&mut app, test_key(4, 0, 360), cost);
        assert!(
            app.cache.lru.contains(&keys[0]),
            "同一标签靠前的底图应最后淘汰"
        );
        assert!(
            !app.cache.lru.contains(&keys[1]),
            "空间不足时先牺牲后面的保留键"
        );
        for key in &visible_keys {
            assert!(app.cache.lru.contains(key));
        }
    }
    #[test]
    fn shown_tab_keeps_resume_protected_until_first_dispatch() {
        let mut target = parked_session(2);
        let target_key = test_base_key(&target, 0, 360);
        target.plan = vec![(target_key, Priority::VisibleBase)];
        target.visible = true;
        target.park();
        target.show();
        assert!(target.visible && target.resume == vec![target_key]);
        let target_at = target.parked_at.unwrap();
        let mut hidden = parked_session(3);
        let hidden_key = test_base_key(&hidden, 0, 360);
        hidden.visible = false;
        hidden.resume = vec![hidden_key];
        hidden.parked_at = Some(target_at - Duration::from_millis(5));
        let mut active = test_session();
        let visible_key = test_base_key(&active, 0, 360);
        active.wanted = HashMap::from([(visible_key, Priority::VisibleBase)]);
        let cost = cost_of(&active);
        let mut app = AppState::new(true);
        app.cache.lru = LruByteBudget::new(cost * 3);
        app.sessions.insert(1, pdf_entry(active));
        app.sessions.insert(2, pdf_entry(target));
        app.sessions.insert(3, pdf_entry(hidden));
        for key in [target_key, hidden_key, visible_key] {
            assert!(app.cache.lru.insert(key, unit_image(), cost).is_empty());
        }
        push_image(&mut app, test_key(4, 0, 360), cost);
        assert!(
            app.cache.lru.contains(&target_key),
            "切回标签在首帧派发前仍应受保护"
        );
        assert!(app.cache.lru.contains(&visible_key));
        assert!(
            !app.cache.lru.contains(&hidden_key),
            "优先牺牲更旧的后台保留项"
        );
        target = match app.sessions.remove(&2).unwrap().content {
            TabContent::Pdf(session) => session,
            _ => unreachable!(),
        };
        target.clear_resume();
        assert!(target.resume.is_empty() && target.parked_at.is_none());
    }
    #[test]
    fn shared_visible_key_does_not_consume_parked_share() {
        let now = Instant::now();
        let mut active = test_session();
        let visible_keys: Vec<Key> = (0..4)
            .map(|page| test_base_key(&active, page, 360))
            .collect();
        let shared = visible_keys[0];
        active.wanted = visible_keys
            .iter()
            .map(|&key| (key, Priority::VisibleBase))
            .collect();
        let mut newer = parked_session(2);
        let a_key = test_base_key(&newer, 0, 360);
        newer.visible = false;
        newer.resume = vec![shared, a_key];
        newer.parked_at = Some(now + Duration::from_millis(10));
        let mut older = parked_session(3);
        let b_key = test_base_key(&older, 0, 360);
        older.visible = false;
        older.resume = vec![a_key, b_key];
        older.parked_at = Some(now);
        let cost = cost_of(&active);
        let old_a = test_key(4, 0, 360);
        let old_b = test_key(4, 1, 360);
        let mut app = AppState::new(true);
        app.cache.lru = LruByteBudget::new(cost * 8);
        app.sessions.insert(1, pdf_entry(active));
        app.sessions.insert(2, pdf_entry(newer));
        app.sessions.insert(3, pdf_entry(older));
        for key in [shared, a_key, b_key]
            .into_iter()
            .chain(visible_keys.iter().copied().skip(1))
            .chain([old_a, old_b])
        {
            assert!(app.cache.lru.insert(key, unit_image(), cost).is_empty());
        }
        push_image(&mut app, test_key(5, 0, 360), cost);
        assert!(
            app.cache.lru.contains(&a_key) && app.cache.lru.contains(&b_key),
            "共享可见键不得占用后台保留额度"
        );
        assert!(app.cache.lru.contains(&shared), "当前可见键保留");
        assert!(!app.cache.lru.contains(&old_a), "普通旧页先被淘汰");
    }
    #[test]
    fn budget_shrink_keeps_parked_and_visible_before_old_cache() {
        let now = Instant::now();
        let mut active = test_session();
        let visible_key = test_base_key(&active, 0, 360);
        active.wanted = HashMap::from([(visible_key, Priority::VisibleBase)]);
        let mut newest = parked_session(2);
        let newest_key = test_base_key(&newest, 0, 360);
        newest.visible = false;
        newest.resume = vec![newest_key];
        newest.parked_at = Some(now + Duration::from_millis(10));
        let mut older = parked_session(3);
        let older_key = test_base_key(&older, 0, 360);
        older.visible = false;
        older.resume = vec![older_key];
        older.parked_at = Some(now);
        let cost = cost_of(&active);
        let old_keys: Vec<Key> = (0..7).map(|page| test_key(4, page, 360)).collect();
        let mut app = AppState::new(true);
        app.cache.lru = LruByteBudget::new(cost * 10);
        app.sessions.insert(1, pdf_entry(active));
        app.sessions.insert(2, pdf_entry(newest));
        app.sessions.insert(3, pdf_entry(older));
        for key in [newest_key, older_key, visible_key]
            .into_iter()
            .chain(old_keys.iter().copied())
        {
            assert!(app.cache.lru.insert(key, unit_image(), cost).is_empty());
        }
        // 最近刚显示过的普通旧页比停放键更新；缩小预算时仍应先保住工作集与最近停放页。
        for key in &old_keys {
            assert!(app.cache.lru.get(key).is_some());
        }
        let target = cost * 5;
        protect_cache(&mut app, target, None);
        let removed = app.cache.lru.set_budget(target);
        assert!(!removed.is_empty());
        assert!(app.cache.lru.contains(&visible_key), "可见键在缩容时保留");
        assert!(
            app.cache.lru.contains(&newest_key),
            "最近停放键在缩容时保留"
        );
        assert!(
            !app.cache.lru.contains(&older_key),
            "更旧的后台保留项先淘汰"
        );
        assert!(
            !app.cache.lru.contains(&old_keys[0]),
            "普通旧缓存让位于工作集与停放页"
        );
    }
    #[test]
    fn source_mode_keeps_last_paper_screen_and_parks_with_it() {
        let mut s = test_session();
        let page = s.current();
        let base = test_base_key(&s, page, 720);
        let next = test_base_key(&s, page + 1, 720);
        s.plan = vec![(base, Priority::VisibleBase), (next, Priority::Prefetch)];
        s.remember_screen();
        assert_eq!(s.resume, vec![base]);
        let recorded = s.parked_at.unwrap();
        // 进入提取文字：计划清空、纸面不再绘制，但上一屏记录保留，且不会被空计划覆盖。
        s.clear_demand();
        s.source.active = true;
        s.remember_screen();
        assert_eq!(s.resume, vec![base]);
        assert!(s.visible);
        // 提取文字模式下切走标签：记录原样保留，并刷新停放时间。
        s.park();
        assert!(!s.visible && s.resume == vec![base]);
        assert!(s.parked_at.unwrap() >= recorded);
        // 隐藏后重复 park 或 remember_screen 都不能改写记录。
        s.plan.push((next, Priority::VisibleBase));
        s.park();
        s.remember_screen();
        assert_eq!(s.resume, vec![base]);
        // 回到纸面后由新计划接管，记录在派发时清空。
        s.source.active = false;
        s.show();
        assert!(s.visible && s.resume == vec![base]);
        s.clear_resume();
        assert!(s.resume.is_empty() && s.parked_at.is_none());
    }
    #[test]
    fn source_mode_session_still_gets_parked_share() {
        let mut active = test_session();
        let visible = test_base_key(&active, 0, 360);
        active.wanted = HashMap::from([(visible, Priority::VisibleBase)]);
        let mut parked = parked_session(2);
        let key = test_base_key(&parked, 0, 360);
        parked.plan = vec![(key, Priority::VisibleBase)];
        parked.remember_screen();
        parked.clear_demand();
        parked.source.active = true;
        parked.park();
        let cost = cost_of(&active);
        let mut app = AppState::new(true);
        app.cache.lru = LruByteBudget::new(cost * 3);
        app.sessions.insert(1, pdf_entry(active));
        app.sessions.insert(2, pdf_entry(parked));
        for k in [key, visible] {
            assert!(app.cache.lru.insert(k, unit_image(), cost).is_empty());
        }
        // 第一次插入刚好填满预算，第二次才触发淘汰。
        push_image(&mut app, test_key(3, 0, 360), cost);
        push_image(&mut app, test_key(3, 1, 360), cost);
        assert!(
            app.cache.lru.contains(&key),
            "提取文字模式的上一屏应占用后台保留份额"
        );
        assert!(app.cache.lru.contains(&visible), "当前可见键优先");
    }
    #[test]
    fn shown_resume_outranks_newer_parked_tab() {
        let now = Instant::now();
        let mut active = test_session();
        let visible = test_base_key(&active, 0, 360);
        active.wanted = HashMap::from([(visible, Priority::VisibleBase)]);
        let mut shown = parked_session(2);
        let shown_key = test_base_key(&shown, 0, 360);
        shown.visible = false;
        shown.resume = vec![shown_key];
        shown.parked_at = Some(now);
        shown.show();
        // 模拟「已显示但尚未绘制，随后另一标签才停放」：时间戳更旧，仍必须优先。
        shown.parked_at = Some(now);
        let mut hidden = parked_session(3);
        let hidden_key = test_base_key(&hidden, 0, 360);
        hidden.visible = false;
        hidden.resume = vec![hidden_key];
        hidden.parked_at = Some(now + Duration::from_millis(10));
        let cost = cost_of(&active);
        let mut app = AppState::new(true);
        app.cache.lru = LruByteBudget::new(cost * 3);
        app.sessions.insert(1, pdf_entry(active));
        app.sessions.insert(2, pdf_entry(shown));
        app.sessions.insert(3, pdf_entry(hidden));
        for k in [shown_key, hidden_key, visible] {
            assert!(app.cache.lru.insert(k, unit_image(), cost).is_empty());
        }
        push_image(&mut app, test_key(4, 0, 360), cost);
        assert!(
            app.cache.lru.contains(&shown_key),
            "切回待派发的保留键必须先于更晚停放的标签"
        );
        assert!(app.cache.lru.contains(&visible), "当前可见键优先");
        assert!(
            !app.cache.lru.contains(&hidden_key),
            "额度不足时先牺牲已停放标签"
        );
    }
}

#[test]
fn paper_conversion_preserves_dark_widget_and_background_contrast() -> anyhow::Result<()> {
    let bgra = vec![255, 255, 255, 255, 0, 0, 0, 255];
    let image = convert(
        Raster {
            width: 2,
            height: 1,
            bgra,
        },
        PaperKey::preset(&AppConfig::default().paper(PaperId::Dark).unwrap()),
    )?;
    assert_eq!(
        image.as_bytes(0).unwrap(),
        [36, 29, 26, 255, 233, 228, 226, 255]
    );
    Ok(())
}
