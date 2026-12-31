//! 文件树属于标签，而不是全局文件管理器。只读一层，展开某一行才异步枚举下一级。
//! 异步结果跟随 TabEntry 的 owner，绝不能写回另一个标签或刷新后同名的文件夹。
use super::*;
use gpui::{InteractiveText, ScrollStrategy, StyledText, TextLayout, uniform_list};
use std::{
    ops::Range,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

pub const DRAWER: usize = 3;
#[cfg(all(test, windows))]
mod native_tests;
mod resize;
pub use resize::Resize;
type Cx<'a> = Context<'a, WorkspaceWindow>;
static NEXT: AtomicU64 = AtomicU64::new(1);
fn ticket() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// 槽位和树来源是两件事：Ctrl/＋不占槽位，却仍然来自一次树点击。
#[derive(Default)]
pub enum OpenAt {
    #[default]
    Normal,
    /// 仅在用户点击「以文本打开」时使用，不是读取失败后的自动回退。
    ExplicitText,
    /// 用户要求用内置引擎重新打开这一次，不修改后缀偏好。
    Native,
    /// 仅本次指定电子书引擎。切换时保留原槽位，首次安装后重试也走同一入口。
    Book(Option<TabId>, config::EbookEngine),
    Folders(Vec<PathBuf>),
    New(TabId),
    Replace(TabId, u64),
    Block(TabId, compat::Block),
    As(TabId, DocumentKind),
}

#[derive(Default)]
pub struct Destination {
    pub slot: Option<TabId>,
    pub tree: Option<Box<Tree>>,
    pub switch_book: bool,
}

impl OpenAt {
    // 连续点了几行，先前较慢的 PDF / 电子书不能替换新的文档。
    pub fn valid(&self, view: &WorkspaceWindow, cx: &App) -> bool {
        match *self {
            Self::Book(Some(id), _) => view.nav.tabs.contains(&id),
            Self::As(id, _) | Self::Block(id, _) => view.nav.reading() == Some(id),
            Self::Replace(id, serial) => {
                view.nav.tabs.contains(&id)
                    && tab(cx, id)
                        .tree
                        .as_ref()
                        .is_some_and(|t| t.request == serial)
            }
            _ => true,
        }
    }
    pub fn slot(&self, view: &WorkspaceWindow, cx: &App) -> Option<TabId> {
        match *self {
            // 菜单或外部打开只复用空白主页。目录主页只有点树内文件才会原位交接。
            Self::Book(Some(id), _) => Some(id),
            Self::Normal
            | Self::Native
            | Self::Book(None, _)
            | Self::ExplicitText
            | Self::Folders(_) => view
                .current_home(cx)
                .filter(|&id| tab(cx, id).tree.is_none()),
            Self::New(_) => None,
            Self::Replace(id, _) | Self::As(id, _) | Self::Block(id, _) => Some(id),
        }
    }
    fn source(&self) -> Option<TabId> {
        match *self {
            Self::Book(id, _) => id,
            Self::Normal | Self::Native | Self::ExplicitText | Self::Folders(_) => None,
            Self::New(id) | Self::Replace(id, _) | Self::As(id, _) | Self::Block(id, _) => Some(id),
        }
    }

    /// 在发起读取的这一刻截取视图。只复制展开目录表，不复制文件列表、滚动句柄或票据。
    /// 同批拖入优先；其他打开只在本窗和本工作区内匹配，绝不在切签时重新选根。
    pub fn inherit(&self, path: &Path, view: &WorkspaceWindow, cx: &Cx) -> Option<Box<Tree>> {
        if let Some(id) = self.source() {
            return tab(cx, id).tree.as_ref().map(|t| t.fork());
        }
        let key = file_key(path);

        if let Self::Folders(dirs) = self
            && let Some(root) = deepest(&key, dirs)
        {
            return Some(Box::new(Tree::explicit(root.clone())));
        }
        let existing = view
            .nav
            .tabs
            .iter()
            .filter_map(|&id| {
                let tree = tab(cx, id).tree.as_deref()?;
                tree.anchor.as_ref()?;
                key.starts_with(file_key(&tree.root)).then_some((id, tree))
            })
            .max_by_key(|(id, t)| (Some(*id) == view.nav.active, t.root.components().count()));
        if let Some((id, t)) = existing
            && Some(id) == view.nav.active
        {
            return Some(t.fork());
        }
        let app = app(cx);
        let workspace = app
            .routing
            .scope(cx.entity_id())
            .and_then(|name| app.config.workspaces.iter().find(|g| g.name == name))
            .and_then(|g| deepest(&key, &g.paths));
        if let Some(root) = workspace
            && existing.is_none_or(|(_, t)| root.components().count() > t.root.components().count())
        {
            return Some(Box::new(Tree::explicit(root.clone())));
        }
        existing.map(|(_, t)| t.fork())
    }
}

// paths 也可能含文件。只认成功打开文件的严格祖先（必为目录），不拿文件自身作根。
fn deepest<'a>(key: &Path, paths: &'a [PathBuf]) -> Option<&'a PathBuf> {
    let parent = key.parent()?;
    paths
        .iter()
        .filter(|p| parent.starts_with(file_key(p)))
        .max_by_key(|p| p.components().count())
}

#[derive(Debug)]
struct Entry {
    path: PathBuf,
    key: PathBuf,
    label: String,
    dir: bool,
    supported: bool,
}

// 目录表中有这一项就表示展开。只有父级枚举确实返回了目录才会发起下一级读取。
// Ready 包括空目录和读取失败；失败等用户刷新或重新展开，不靠每帧渲染重试。
#[derive(Default)]
enum Read {
    #[default]
    Wanted,
    Loading(u64),
    Ready,
}
#[derive(Default)]
struct Branch {
    read: Read,
    entries: Rc<[Rc<Entry>]>,
}
struct Row {
    entry: Rc<Entry>,
    depth: usize,
}
struct Load {
    depth: usize,
    path: PathBuf,
    token: u64,
}

const ROW_HEIGHT: f32 = 32.;
/// 每行统一按最拥挤的目录预留：外边距 12、内边距 9、箭头 12、图标 16、
/// 设根及新签各 23，还有四处间隔。文件少一个按钮，但不能因此与同层目录错位。
fn row_spacing(width: f32, depth: usize) -> (f32, f32) {
    let gap = ((width - 160.) / 10.).clamp(2., 6.);
    let step = ((width - 95. - 4. * gap - 60.) / 8.).clamp(0., 14.);
    (gap, step * depth.min(8) as f32)
}

/// 先试完整路径；放不下时只折叠连续的中间层，从当前目录向上填回最近的祖先。
/// widths 已包含按钮内边距；每一级另有 11px 分隔箭头，折叠入口宽 24px。
fn crumb_start(room: f32, widths: &[f32]) -> usize {
    let last = widths.len().saturating_sub(1);
    if last <= 1 || widths.iter().sum::<f32>() + last as f32 * 11. <= room {
        return 1;
    }
    let mut free = room - widths[0] - widths[last] - 46.;
    let mut start = last;
    while start > 2 && free >= widths[start - 1] + 11. {
        free -= widths[start - 1] + 11.;
        start -= 1;
    }
    start
}

/// 不数字符、不找省略号：合法文件名本身就可以带「…」。只有实绘文字发生变化才提示。
fn clipped_tip(name: &str, shown: &str, parent: Option<(&str, &str)>) -> Option<String> {
    match parent {
        Some((path, rendered)) if shown != name || path != rendered => {
            Some(format!("{name}\n{path}"))
        }
        Some(_) => None,
        None => (shown != name).then(|| name.to_owned()),
    }
}

/// 搜索两行共享同一对排版句柄。GPUI 在命中真实字形并经过悬停延迟后才读取 layout，
/// 不抢占行的按键事件，也不为每个可见项每帧构造完整提示。
#[derive(Clone)]
struct LabelTip {
    entry: Rc<Entry>,
    name: TextLayout,
    parent: Option<(Rc<str>, TextLayout)>,
}
impl LabelTip {
    /// GPUI 的延迟回调捕获的是悬停起点的布局。路径和行号在父元素；列表移动或宽度
    /// 变化时即使同一条目仍在屏内，也要废弃旧坐标。每批可见行只生成一次角色键。
    fn key(
        role: &str,
        generation: u64,
        width: f32,
        scroll: &gpui::UniformListScrollHandle,
    ) -> gpui::ElementId {
        let y = f32::from(scroll.0.borrow().base_handle.offset().y);
        gpui::ElementId::NamedInteger(format!("{role}:{width}:{y}").into(), generation)
    }

    fn attach(self, text: StyledText, key: gpui::ElementId, enabled: bool) -> InteractiveText {
        #[cfg(all(test, windows))]
        native_tests::observe(&self);
        let text = InteractiveText::new(key, text);
        if !enabled {
            // 不注册 builder 还会撤销 GPUI 暂存的提示和等待中的延迟任务。
            return text;
        }
        text.tooltip(move |_, _, cx| {
            let parent = self
                .parent
                .as_ref()
                .map(|(p, layout)| (p.as_ref(), layout.text()));
            let label = clipped_tip(
                &self.entry.label,
                &self.name.text(),
                parent.as_ref().map(|(p, s)| (*p, s.as_str())),
            )?;
            #[cfg(all(test, windows))]
            native_tests::TIP.set(Some(label.clone()));
            Some(cx.new(|_| Tip::text(label)).into())
        })
    }
}

type Top = (PathBuf, f32);

pub struct Tree {
    pub(crate) root: PathBuf,
    // None 仅用于没有目录来源的单文件；首次主动导航后，正文不再拥有改根的权力。
    pub(crate) anchor: Option<PathBuf>,
    pub(crate) serial: u64,
    request: u64,
    search: TreeSearch,
    show_all: bool,
    formats: Vec<String>,
    branches: HashMap<PathBuf, Branch>,
    // 虚拟列表只保留筛选后的索引和层级，目录内容是可供多签共享的只读数据。
    rows: Vec<Row>,
    message: Option<String>,
    scroll: gpui::UniformListScrollHandle,
    restore_top: Option<Top>,
    selected: Option<PathBuf>,
    // selected 是折叠大小写后的比较键，不能用于编辑。实际文件名和异步打开令牌共属树，
    // 这样即使另一窗口发起改名，本窗下一次 F2 也能取得新名称（包括只改大小写）。
    focused_file: Option<PathBuf>,
    reveal: bool,
    ancestors_open: bool,
}
fn name(p: &Path) -> String {
    p.file_name()
        .unwrap_or(p.as_os_str())
        .to_string_lossy()
        .into_owned()
}

const HIT_LIMIT: usize = 500;
const TEXT_BUDGET: usize = 2 * 1024 * 1024;
const MAX_DEPTH: usize = 64;
fn allows(e: &Entry, all: bool, formats: &[String]) -> bool {
    all || e.supported
        || e.path
            .extension()
            .and_then(|v| v.to_str())
            .is_some_and(|ext| formats.iter().any(|e| e.eq_ignore_ascii_case(ext)))
}
#[derive(Default)]
struct Summary {
    skipped: usize,
    deep: bool,
    truncated: bool,
    failed: bool,
}
enum Batch {
    Items(Vec<Entry>),
    Done(Summary),
}
/// 独立代次不参与普通目录读取和打开令牌。丢弃任务会关闭有界接收端，
/// 包括阻塞在 send_blocking 的旧任务，慢盘返回后也再无写入机会。
#[derive(Default)]
struct TreeSearch {
    query: String,
    generation: u64,
    dirty: bool,
    task: Option<gpui::Task<()>>,
    busy: Arc<std::sync::atomic::AtomicBool>,
    hits: Vec<Rc<Entry>>,
    cursor: usize,
    summary: Option<Summary>,
    scroll: gpui::UniformListScrollHandle,
}
impl TreeSearch {
    fn invalidate(&mut self) {
        self.task = None;
        self.dirty = !self.query.is_empty();
        self.generation = ticket();
        self.hits.clear();
        self.cursor = 0;
        self.summary = None;
        self.scroll = Default::default();
    }
}
/// 每树最多一个实际 I/O，整个进程最多两个；等候者只占异步定时器，不堵 GPUI 线程池。
static SCANNERS: AtomicU64 = AtomicU64::new(0);
struct Permit(Arc<std::sync::atomic::AtomicBool>);
impl Permit {
    fn get(busy: &Arc<std::sync::atomic::AtomicBool>) -> Option<Self> {
        if busy.swap(true, Ordering::AcqRel) {
            return None;
        }
        if SCANNERS
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |n| {
                (n < 2).then_some(n + 1)
            })
            .is_err()
        {
            busy.store(false, Ordering::Release);
            return None;
        }
        Some(Self(busy.clone()))
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        SCANNERS.fetch_sub(1, Ordering::Release);
        self.0.store(false, Ordering::Release);
    }
}
fn relative_query(root: &Path, q: &str) -> String {
    let q = q.replace('\\', "/");
    let base = root.to_string_lossy().replace('\\', "/");
    let prefix = format!("{}/", base.trim_end_matches('/'));
    if q.get(..prefix.len())
        .is_some_and(|s| s.eq_ignore_ascii_case(&prefix))
    {
        q[prefix.len()..].into()
    } else {
        q
    }
}
fn hit(path: &Path, root: &Path, q: &str) -> bool {
    path.strip_prefix(root)
        .is_ok_and(|p| search_input::matches(&p.to_string_lossy().replace('\\', "/"), q))
}
fn descend(d: &std::fs::DirEntry, kind: std::fs::FileType) -> bool {
    if !kind.is_dir() || kind.is_symlink() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // junction 也属于重解析点，不能只依赖 is_symlink。元数据不可用时保守跳过。
        return d.metadata().is_ok_and(|m| m.file_attributes() & 0x400 == 0);
    }
    #[cfg(not(windows))]
    {
        let _ = d;
        true
    }
}
fn cost(e: &Entry) -> usize {
    e.path.as_os_str().len() + e.key.as_os_str().len() + e.label.len()
}
fn scan(
    root: PathBuf,
    q: String,
    all: bool,
    formats: Vec<String>,
    tx: async_channel::Sender<Batch>,
) {
    let mut stats = Summary::default();
    if tx.is_closed() {
        return;
    }
    let Ok(first) = std::fs::read_dir(&root) else {
        stats.failed = true;
        let _ = tx.send_blocking(Batch::Done(stats));
        return;
    };
    // 栈中每层仅一个流式游标。绝不排序/装入整个目录，也不为每个文件 canonicalize。
    let mut stack = vec![first];
    let mut batch = Vec::new();
    let mut count = 0;
    let mut bytes = 0;
    let mut sent = Instant::now();
    while !stack.is_empty() && !tx.is_closed() {
        if batch.len() >= 64 || !batch.is_empty() && sent.elapsed() >= Duration::from_millis(35) {
            if tx
                .send_blocking(Batch::Items(std::mem::take(&mut batch)))
                .is_err()
            {
                return;
            }
            sent = Instant::now();
        }
        let Some(entry) = stack.last_mut().unwrap().next() else {
            stack.pop();
            continue;
        };
        let Ok((d, kind)) = entry.and_then(|d| d.file_type().map(|k| (d, k))) else {
            stats.skipped += 1;
            continue;
        };
        let path = d.path();
        if hit(&path, &root, &q) {
            let dir = kind.is_dir() || kind.is_symlink() && path.is_dir();
            let e = Entry {
                key: file_key(&path),
                label: name(&path),
                dir,
                supported: dir || DocumentKind::from_path(&path).is_some(),
                path: path.clone(),
            };
            if allows(&e, all, &formats) {
                bytes += cost(&e);
                if count == HIT_LIMIT || bytes > TEXT_BUDGET {
                    stats.truncated = true;
                    break;
                }
                count += 1;
                batch.push(e);
            }
        }
        if descend(&d, kind) && !tx.is_closed() {
            if stack.len() >= MAX_DEPTH {
                stats.deep = true;
                continue;
            }
            match std::fs::read_dir(path) {
                Ok(rd) => stack.push(rd),
                Err(_) => stats.skipped += 1,
            }
        }
    }
    if !batch.is_empty() {
        let _ = tx.send_blocking(Batch::Items(batch));
    }
    let _ = tx.send_blocking(Batch::Done(stats));
}
fn start_search(id: TabId, cx: &mut App) {
    let tree = tab_mut(cx, id).tree.as_mut().unwrap();
    let serial = tree.serial;
    let s = &mut tree.search;
    s.dirty = false;
    if s.query.is_empty() {
        return;
    }
    let generation = s.generation;
    let root = tree.root.clone();
    let q = relative_query(&root, &s.query);
    let all = tree.show_all;
    let formats = tree.formats.clone();
    let busy = s.busy.clone();
    // 给已加载节点一个有上限的即时首屏。未扫描完的缓存由后台磁盘扫描补齐。
    let start = Instant::now();
    let mut bytes = 0;
    for row in &tree.rows {
        if start.elapsed() > Duration::from_millis(3) || s.hits.len() >= 64 {
            break;
        }
        if hit(&row.entry.path, &root, &q) {
            bytes += cost(&row.entry);
            if bytes > TEXT_BUDGET / 8 {
                break;
            }
            s.hits.push(row.entry.clone());
        }
    }
    let task = cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(150))
            .await;
        let permit = loop {
            if let Some(p) = Permit::get(&busy) {
                break p;
            }
            cx.background_executor()
                .timer(Duration::from_millis(30))
                .await;
        };
        let (tx, rx) = async_channel::bounded(4);
        cx.background_executor()
            .spawn(async move {
                let _permit = permit;
                scan(root, q, all, formats, tx)
            })
            .detach();
        let mut seen = HashSet::new();
        let mut disk = Vec::new();
        while let Ok(batch) = rx.recv().await {
            let done = matches!(batch, Batch::Done(_));
            let accepted = cx.update(|cx| {
                let Some((_, owner, tree)) = recipient(&mut state(cx).sessions, id, serial) else {
                    return false;
                };
                let s = &mut tree.search;
                if s.generation != generation {
                    return false;
                }
                match batch {
                    Batch::Items(items) => {
                        for e in items {
                            if !seen.insert(e.key.clone()) {
                                continue;
                            }
                            let e = Rc::new(e);
                            if !s.hits.iter().any(|h| h.key == e.key) && s.hits.len() < HIT_LIMIT {
                                s.hits.push(e.clone());
                            }
                            disk.push(e);
                        }
                    }
                    Batch::Done(status) => {
                        let selected = s.hits.get(s.cursor).cloned();
                        // 即时缓存可能包含已删除的条目，不能因此漏掉上限以内的新命中。
                        s.hits.retain(|h| seen.remove(&h.key));
                        s.hits
                            .extend(disk.drain(..).filter(|e| seen.contains(&e.key)));
                        s.cursor = selected
                            .and_then(|e| s.hits.iter().position(|h| h.key == e.key))
                            .unwrap_or(0);
                        s.summary = Some(status);
                    }
                }
                cx.notify(owner);
                true
            });
            if !accepted || done {
                break;
            }
        }
    });
    tab_mut(cx, id).tree.as_mut().unwrap().search.task = Some(task);
}
impl Load {
    /// 只比较从当前根展开到这里的祖先。不同分支可以指向同一个目标；
    /// canonicalize 可能访问网络盘，因此和目录枚举一样放在后台。
    fn read(&self) -> std::io::Result<(Vec<Entry>, Option<std::io::Error>)> {
        if self.depth > 0 {
            let target = std::fs::canonicalize(&self.path)?;
            if self
                .path
                .ancestors()
                .skip(1)
                .take(self.depth)
                .any(|p| std::fs::canonicalize(p).is_ok_and(|ancestor| ancestor == target))
            {
                return Ok((vec![], None));
            }
        }
        children(&self.path)
    }
}
fn children(root: &Path) -> std::io::Result<(Vec<Entry>, Option<std::io::Error>)> {
    let mut rows = vec![];
    // 单个坏链或权限错误不应吞掉可读的兄弟项；同一目录只报告一次。
    let mut warning = None;
    for item in std::fs::read_dir(root)? {
        let (entry, kind) = match item.and_then(|e| e.file_type().map(|k| (e, k))) {
            Ok(v) => v,
            Err(e) => {
                warning.get_or_insert(e);
                continue;
            }
        };
        let path = entry.path();
        let dir = kind.is_dir() || kind.is_symlink() && path.is_dir();
        let supported = dir || DocumentKind::from_path(&path).is_some();
        let label = name(&path);
        rows.push((
            label.to_lowercase(),
            Entry {
                key: file_key(&path),
                path,
                label,
                dir,
                supported,
            },
        ));
    }
    rows.sort_unstable_by(|(a, x), (b, y)| {
        y.dir
            .cmp(&x.dir)
            .then_with(|| picture::natural_cmp(a, b))
            .then_with(|| x.label.cmp(&y.label))
    });
    Ok((rows.into_iter().map(|(_, e)| e).collect(), warning))
}
// 盘符根和 UNC 共享根都不是普通文件名，不能把 \\server 当成可浏览目录。
pub(crate) fn parent_dir(root: &Path) -> Option<&Path> {
    root.parent().filter(|p| p.is_absolute())
}

impl Tree {
    pub fn title(&self) -> String {
        name(&self.root)
    }
    fn new(root: PathBuf) -> Self {
        Self {
            branches: HashMap::from([(file_key(&root), Branch::default())]),
            root,
            anchor: None,
            serial: ticket(),
            request: 0,
            search: Default::default(),
            show_all: false,
            formats: Vec::new(),
            rows: vec![],
            message: None,
            scroll: Default::default(),
            restore_top: None,
            selected: None,
            focused_file: None,
            reveal: false,
            ancestors_open: false,
        }
    }
    fn explicit(root: PathBuf) -> Self {
        let root = std::path::absolute(&root).unwrap_or(root);
        let mut tree = Self::new(root.clone());
        tree.anchor = Some(root);
        tree
    }
    fn fork(&self) -> Box<Self> {
        let mut tree = Tree::new(self.root.clone());
        tree.anchor.clone_from(&self.anchor);
        tree.show_all = self.show_all;
        tree.formats.clone_from(&self.formats);
        tree.restore_top = self.top();
        for (key, branch) in &self.branches {
            let read = match branch.read {
                Read::Ready => Read::Ready,
                // 在途读取仍属于原签。新签首次显示时才补读，不给普通原位打开增加 I/O。
                _ => Read::Wanted,
            };
            tree.branches.insert(
                key.clone(),
                Branch {
                    read,
                    entries: branch.entries.clone(),
                },
            );
        }
        Box::new(tree)
    }
    #[cfg(any(test, feature = "smoke"))]
    pub(crate) fn index_of(&self, path: &Path) -> Option<usize> {
        let key = file_key(path);
        self.rows.iter().position(|row| row.entry.key == key)
    }
    #[cfg(any(test, feature = "smoke"))]
    pub(crate) fn expanded(&self, path: &Path) -> bool {
        self.branches.contains_key(&file_key(path))
    }
    pub(crate) fn selected_at(&self, index: usize) -> bool {
        self.rows
            .get(index)
            .is_some_and(|r| !r.entry.dir && self.selected.as_ref() == Some(&r.entry.key))
    }
    fn top(&self) -> Option<Top> {
        if self.restore_top.is_some() {
            return self.restore_top.clone();
        }
        let y = f32::from(-self.scroll.0.borrow().base_handle.offset().y).max(0.);
        let row = self.rows.get((y / ROW_HEIGHT) as usize)?;
        Some((row.entry.key.clone(), y % ROW_HEIGHT))
    }
    // 只访问已展开的目录表。未见过的子目录不做 stat，加载顺序始终是父级确认后再读子级。
    fn append(&mut self, path: &Path, key: &Path, depth: usize, jobs: &mut Vec<Load>) {
        let Some(branch) = self.branches.get_mut(key) else {
            return;
        };
        if matches!(branch.read, Read::Wanted) {
            let token = ticket();
            branch.read = Read::Loading(token);
            jobs.push(Load {
                depth,
                path: path.to_owned(),
                token,
            });
        }
        let entries = branch.entries.clone();
        let ready = matches!(branch.read, Read::Ready);
        for entry in entries.iter() {
            if allows(entry, self.show_all, &self.formats) {
                self.rows.push(Row {
                    entry: entry.clone(),
                    depth,
                });
                if ready && entry.dir {
                    self.append(&entry.path, &entry.key, depth + 1, jobs);
                }
            }
        }
    }
    fn rebuild(&mut self) -> Vec<Load> {
        let mut jobs = vec![];
        self.rows.clear();
        let root = self.root.clone();
        self.append(&root, &file_key(&root), 0, &mut jobs);
        if let Some((key, delta)) = &self.restore_top {
            if let Some(i) = self.rows.iter().position(|row| row.entry.key == *key) {
                self.scroll
                    .0
                    .borrow()
                    .base_handle
                    .set_offset(point(px(0.), px(-(i as f32 * ROW_HEIGHT + delta))));
                self.restore_top = None;
            } else if !self.loading() {
                self.restore_top = None;
            }
        }
        self.reveal_selection();
        jobs
    }
    fn loading(&self) -> bool {
        self.branches
            .values()
            .any(|b| matches!(b.read, Read::Loading(_)))
    }
    fn apply_load(
        &mut self,
        job: Load,
        result: std::io::Result<(Vec<Entry>, Option<std::io::Error>)>,
    ) -> bool {
        let key = file_key(&job.path);
        let Some(branch) = self.branches.get_mut(&key) else {
            return false;
        };
        if !matches!(branch.read, Read::Loading(token) if token == job.token) {
            return false;
        }
        branch.read = Read::Ready;
        match result {
            Ok((entries, warning)) => {
                branch.entries = entries.into_iter().map(Rc::new).collect();
                if let Some(e) = warning {
                    self.message = Some(trf!("部分条目无法读取：{e}", [e]));
                } else if key == file_key(&self.root) {
                    self.message = branch.entries.is_empty().then(|| tr("文件夹为空").into());
                }
            }
            Err(e) => self.message = Some(trf!("无法读取：{e}", [e])),
        }
        true
    }
    fn publish(
        &mut self,
        batch: impl IntoIterator<Item = (Load, std::io::Result<(Vec<Entry>, Option<std::io::Error>)>)>,
    ) -> Vec<Load> {
        let mut changed = false;
        for (job, entries) in batch {
            changed |= self.apply_load(job, entries);
        }
        if !changed {
            return vec![];
        }
        // 其他分支加载完时，插入点可能在视口上方。保住首行，不把人拉回选中行。
        self.restore_top = self.top();
        self.rebuild()
    }
    fn toggle(&mut self, key: &Path) -> Vec<Load> {
        self.message = None;
        self.restore_top = self.top();
        if self.branches.contains_key(key) {
            // 折叠连同后代票据一起作废；不因当前文件恰好在里面就自动展开回来。
            self.branches.retain(|k, _| !k.starts_with(key));
            if self.selected.as_ref().is_some_and(|p| p.starts_with(key)) {
                self.reveal = false;
            }
        } else {
            self.branches.insert(key.to_owned(), Branch::default());
        }
        self.rebuild()
    }
    fn refresh(&mut self) -> Vec<Load> {
        self.search.invalidate();
        self.serial = ticket();
        self.message = None;
        self.restore_top = self.top();
        for branch in self.branches.values_mut() {
            branch.read = Read::Wanted;
        }
        self.rebuild()
    }
    fn needs_root(&self, key: &Path) -> bool {
        self.anchor.is_none() && !key.starts_with(file_key(&self.root))
    }
    // 逐级登记意图而非递归扫描：中途遇到链接或缺失目录，append 就不会往下走。
    fn expand_to(&mut self, key: &Path) {
        let root = file_key(&self.root);
        for dir in key.ancestors().take_while(|p| p.starts_with(&root)) {
            self.branches.entry(dir.to_owned()).or_default();
        }
    }
    fn navigate(&mut self, root: PathBuf) -> Vec<Load> {
        self.search.invalidate();
        self.ancestors_open = false;
        let old = file_key(&self.root);
        let next = file_key(&root);
        self.anchor.get_or_insert_with(|| root.clone());
        self.root = root;
        self.message = None;
        self.reveal = false;
        self.serial = ticket();
        for branch in self.branches.values_mut() {
            if matches!(branch.read, Read::Loading(_)) {
                branch.read = Read::Wanted;
            }
        }
        // 上移时复用刚离开的整棵子树，向上补齐缺的几层。首行按路径和行内偏移恢复；
        // 若之前为空，至少让刚离开的目录可见。
        if old.starts_with(&next) {
            self.restore_top = self.top().or(Some((old.clone(), 0.)));
            self.expand_to(&old);
        } else {
            self.restore_top = self.top().filter(|(key, _)| key.starts_with(&next));
            self.scroll
                .0
                .borrow()
                .base_handle
                .set_offset(point(px(0.), px(0.)));
            self.branches.entry(next).or_default();
        }
        self.rebuild()
    }
    fn reveal_selection(&mut self) {
        if !self.reveal {
            return;
        }
        if let Some(i) = self
            .rows
            .iter()
            .position(|row| self.selected.as_ref() == Some(&row.entry.key))
        {
            // GPUI 的非严格 Nearest 在布局后判断视口，整行可见时完全不改偏移。
            self.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
            self.reveal = false;
            self.restore_top = None;
        }
    }
    fn remap_focus(&mut self, old: &Path, new: &Path) {
        if self
            .focused_file
            .as_deref()
            .is_some_and(|p| file_key(p) == old)
        {
            self.focused_file = Some(new.into());
            // 让 OpenAt::Replace 拒收改名前已启动的结果，避免异步创建仍指向旧名的新标签。
            self.request = ticket();
        }
    }
    fn select(&mut self, key: PathBuf, force: bool) -> Vec<Load> {
        if !force && self.selected.as_ref() == Some(&key) {
            return vec![];
        }
        self.reveal = key.starts_with(file_key(&self.root));
        self.selected = Some(key.clone());
        self.reveal_selection();
        if !self.reveal && !self.rows.is_empty() {
            return vec![];
        }
        if self.reveal {
            // 另存或外部打开可能刚在已展开目录里新建了文件。只给缺少下一段的缓存
            // 补读一次；过滤隐藏的文件仍在 entries 中，不触发额外磁盘读取。
            let root = file_key(&self.root);
            let mut child = key.as_path();
            while let Some(parent) = child.parent().filter(|p| p.starts_with(&root)) {
                let branch = self.branches.entry(parent.to_owned()).or_default();
                if matches!(branch.read, Read::Ready)
                    && !branch.entries.iter().any(|entry| entry.key == child)
                {
                    branch.read = Read::Wanted;
                }
                child = parent;
            }
        }
        self.rebuild()
    }
    fn locate(&mut self, path: &Path) -> Vec<Load> {
        let key = file_key(path);
        let mut jobs = vec![];
        if !key.starts_with(file_key(&self.root)) {
            let root = self
                .anchor
                .clone()
                .filter(|p| key.starts_with(file_key(p)))
                .or_else(|| path.parent().map(Path::to_owned));
            if let Some(root) = root {
                jobs = self.navigate(root);
            }
        }
        // 只有用户明确要求定位被筛掉的文件，才为它打开“显示所有文件”。
        if DocumentKind::from_path(path).is_none() {
            self.show_all = true;
        }
        jobs.extend(self.select(key, true));
        jobs
    }
}

/// 只重读已展开的父目录。用新令牌拒绝旧读取结果；锚点若恰好是被改名行也一并迁移。
pub(crate) fn renamed(old: &Path, new: &Path, cx: &mut App) {
    let Some(parent) = old.parent() else { return };
    let key = file_key(new);
    let mut jobs = Vec::new();
    for (&id, e) in &mut state(cx).sessions {
        let Some(t) = e.tree.as_mut() else { continue };
        t.remap_focus(old, new);
        if old.starts_with(file_key(&t.root)) {
            t.search.invalidate();
        }
        if !t.branches.contains_key(parent) {
            continue;
        }
        t.restore_top = t
            .top()
            .map(|(p, d)| (if p == old { key.clone() } else { p }, d));
        if t.selected.as_deref() == Some(old) {
            t.selected = Some(key.clone());
            if DocumentKind::from_path(new).is_none() {
                t.show_all = true;
            }
            t.reveal = true;
        }
        t.branches.get_mut(parent).unwrap().read = Read::Wanted;
        jobs.push((id, t.rebuild()));
    }
    for (id, list) in jobs {
        request(id, list, cx);
    }
}

// 读目录跟随树代次，而不是发起读取时的文档。原位换文档会换 TabId；拆窗只换 owner。
// 通常直接命中，只有标签被替换才查找接手者。分叉、刷新和换根均分配新代次。
fn recipient(
    sessions: &mut HashMap<TabId, TabEntry>,
    original: TabId,
    serial: u64,
) -> Option<(TabId, gpui::EntityId, &mut Tree)> {
    let owns = |entry: &TabEntry| {
        entry
            .tree
            .as_ref()
            .is_some_and(|tree| tree.serial == serial)
    };
    let id = if sessions.get(&original).is_some_and(owns) {
        original
    } else {
        sessions
            .iter()
            .find_map(|(&id, entry)| owns(entry).then_some(id))?
    };
    let entry = sessions.get_mut(&id)?;
    Some((id, entry.owner, entry.tree.as_deref_mut()?))
}

fn request(id: TabId, jobs: Vec<Load>, cx: &mut App) {
    if jobs.is_empty() {
        return;
    }
    let formats = registered_formats(cx);
    let tree = tab_mut(cx, id).tree.as_mut().unwrap();
    tree.formats = formats;
    let serial = tree.serial;
    // 并发读取不等最慢的盘。每次唤醒只重建一次，顺带接收同一轮已到达的结果。
    let (tx, rx) = async_channel::unbounded();
    for job in jobs {
        let tx = tx.clone();
        cx.background_spawn(async move {
            let entries = job.read();
            let _ = tx.send((job, entries)).await;
        })
        .detach();
    }
    drop(tx);
    cx.spawn(async move |cx| {
        while let Ok(first) = rx.recv().await {
            cx.update(|cx| {
                let Some((id, owner, tree)) = recipient(&mut state(cx).sessions, id, serial) else {
                    return;
                };
                let more = tree.publish(
                    std::iter::once(first).chain(std::iter::from_fn(|| rx.try_recv().ok())),
                );
                request(id, more, cx);
                cx.notify(owner);
            });
        }
    })
    .detach();
}
fn registered_formats(cx: &App) -> Vec<String> {
    app(cx)
        .mods
        .catalog
        .views()
        .flat_map(|(_, _, v)| v.extensions.iter().cloned())
        .collect()
}
impl WorkspaceWindow {
    /// 目录已在内存中，注册表变化只重新筛选，不必重新遍历磁盘。
    pub fn refresh_tree_formats(&self, cx: &mut App) {
        let formats = registered_formats(cx);
        for &id in &self.nav.tabs {
            if let Some(tree) = tab_mut(cx, id).tree.as_mut()
                && tree.formats != formats
            {
                tree.formats.clone_from(&formats);
                tree.search.invalidate();
                let jobs = tree.rebuild();
                request(id, jobs, cx);
            }
        }
    }
    pub(crate) fn refresh_tree_item(&self, id: TabId, cx: &mut Cx) {
        if let Some(tree) = tab_mut(cx, id).tree.as_mut() {
            let jobs = tree.refresh();
            request(id, jobs, cx);
            cx.notify();
        }
    }
    pub fn tree_visible(&self, cx: &App) -> bool {
        self.drawer == DRAWER
            || self
                .nav
                .reading()
                .is_some_and(|id| tab(cx, id).picture().is_some())
    }
    pub fn toggle_tree(&mut self, cx: &App) {
        self.side = !self.side || !self.tree_visible(cx) || self.clean;
        self.drawer = DRAWER;
        self.clean = false;
    }
    pub fn choose_directory(&mut self, w: &mut Window, cx: &mut Cx) {
        if app(cx).isolated() {
            return;
        }
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr("打开文件夹").into()),
        });
        cx.spawn_in(w, async move |this, cx| {
            let result = picker.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update_in(cx, |this, w, cx| match result {
                Ok(Some(paths)) => {
                    if let Some(root) = paths.into_iter().next() {
                        this.show_directory(root, false, w, cx);
                    }
                }
                Err(e) => this.notify(trf!("无法打开文件夹：{e}", [e]), cx),
                _ => {}
            });
        })
        .detach();
    }
    pub fn show_directory(&mut self, root: PathBuf, new: bool, w: &mut Window, cx: &mut Cx) {
        if self.closing.is_some() || app(cx).blocked() {
            return;
        }
        if new || self.current_home(cx).is_none() || self.folder_home(cx).is_some() {
            self.act(Cmd::NewHome, w, cx);
        }
        let Some(id) = self.current_home(cx) else {
            return;
        };
        self.clean = false;
        self.side = true;
        self.drawer = DRAWER;
        let mut tree = Tree::explicit(root);
        w.set_window_title(&format!("{}  —  AsakoView", tree.title()));
        let jobs = tree.rebuild();
        tab_mut(cx, id).tree = Some(Box::new(tree));
        request(id, jobs, cx);
        cx.notify();
    }
    // 与普通打开共用树的异步加载；恢复两个相同目录时仍是两个独立视图。
    pub(crate) fn restore_directory(
        &mut self,
        root: PathBuf,
        activate: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) -> TabId {
        let mut tree = Tree::explicit(root);
        let jobs = tree.rebuild();
        // 文件夹也是可原位打开文档的主页，必须登记到当前栏。
        let id = self.append_home(cx);
        tab_mut(cx, id).tree = Some(Box::new(tree));
        if activate {
            self.drawer = DRAWER;
            self.side = true;
            self.activate(id, w, cx);
        }
        request(id, jobs, cx);
        id
    }
    pub fn folder_home(&self, cx: &App) -> Option<TabId> {
        self.current_home(cx)
            .filter(|&id| tab(cx, id).tree.is_some())
    }
    pub(crate) fn focused_tree_file(&self, cx: &App) -> Option<PathBuf> {
        let id = self.tree_focus.filter(|&id| Some(id) == self.nav.active)?;
        app(cx)
            .sessions
            .get(&id)?
            .tree
            .as_ref()?
            .focused_file
            .clone()
    }
    // 每帧只同步当前标签的选中项。显式目录永远不跟随正文；自动根也只在文件离开时更换。
    pub fn sync_tree(&self, cx: &mut Cx) {
        let Some(id) = self.nav.reading() else { return };
        if !self.side || self.clean || !self.tree_visible(cx) {
            return;
        }
        let Some(path) = self.focused_tree_file(cx).or_else(|| tab(cx, id).path()) else {
            return;
        };
        let key = file_key(&path);
        let slot = &mut tab_mut(cx, id).tree;
        if slot.as_ref().is_none_or(|tree| tree.needs_root(&key)) {
            let path = std::path::absolute(&path).unwrap_or(path);
            let Some(parent) = path.parent() else { return };
            let mut tree = Tree::new(parent.to_owned());
            tree.show_all = slot.as_ref().is_some_and(|t| t.show_all);
            *slot = Some(Box::new(tree));
        }
        let jobs = slot.as_mut().unwrap().select(key, false);
        request(id, jobs, cx);
    }
    pub(crate) fn change_root(&self, id: TabId, root: PathBuf, w: &mut Window, cx: &mut Cx) {
        let tree = tab_mut(cx, id).tree.as_mut().unwrap();
        let jobs = tree.navigate(root);
        request(id, jobs, cx);
        if self.folder_home(cx) == Some(id) {
            w.set_window_title(&tab(cx, id).window_title());
        }
        cx.notify();
    }
    pub(crate) fn pick_path(
        &mut self,
        id: TabId,
        path: &Path,
        new: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if let Some(tree) = app(cx).sessions.get(&id).and_then(|e| e.tree.as_ref())
            && !tree.search.query.is_empty()
        {
            if let Some(item) = tree.search.hits.iter().find(|it| it.path == path).cloned() {
                self.open_tree_item(id, item, new, true, w, cx);
            }
            return;
        }
        if let Some(index) = app(cx)
            .sessions
            .get(&id)
            .and_then(|e| e.tree.as_ref())
            .and_then(|tree| tree.rows.iter().position(|r| r.entry.path == path))
        {
            self.pick_entry(id, index, new, w, cx);
        }
    }
    pub(crate) fn pick_entry(
        &mut self,
        id: TabId,
        index: usize,
        new: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(item) = app(cx)
            .sessions
            .get(&id)
            .and_then(|e| e.tree.as_ref())
            .and_then(|t| t.rows.get(index))
            .map(|r| r.entry.clone())
        else {
            return;
        };
        self.open_tree_item(id, item, new, false, w, cx);
    }
    fn open_tree_item(
        &mut self,
        id: TabId,
        item: Rc<Entry>,
        new: bool,
        search: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if self.closing.is_some() || !self.nav.tabs.contains(&id) {
            return;
        }
        if self.nav.active != Some(id) && self.split.is_some() {
            self.focus_pane(id, w, cx);
        }
        if self.nav.active != Some(id) {
            return;
        }
        let Some(tree) = tab_mut(cx, id).tree.as_mut() else {
            return;
        };
        if search && item.dir && !new {
            let serial = tree.serial;
            self.clear_search(SearchTarget::Tree(serial), w, cx);
            self.change_root(id, item.path.clone(), w, cx);
            return;
        }
        if item.dir {
            if new {
                self.show_directory(item.path.clone(), true, w, cx);
            } else {
                let jobs = tree.toggle(&item.key);
                request(id, jobs, cx);
                cx.notify();
            }
            return;
        }
        let target = if new {
            OpenAt::New(id)
        } else {
            let serial = ticket();
            tree.request = serial;
            // 在异步打开期间（或打开失败时）F2 仍应作用于刚点击的文件，不能改掉上一签。
            self.tree_focus = Some(id);
            tree.focused_file = Some(item.path.clone());
            tree.selected = Some(item.key.clone());
            if tab(cx, id)
                .path()
                .as_ref()
                .is_some_and(|p| file_key(p) == item.key)
            {
                let jobs = tab_mut(cx, id)
                    .tree
                    .as_mut()
                    .unwrap()
                    .select(item.key.clone(), true);
                request(id, jobs, cx);
                cx.notify();
                return;
            }
            OpenAt::Replace(id, serial)
        };
        self.finish_block(cx);
        self.load_at(vec![item.path.clone()], None, target, w, cx)
    }
    fn tree_header(&self, id: TabId, tree: &Tree, width: f32, w: &Window, cx: &Cx) -> Div {
        let t = theme(cx);
        let tool = |key: &'static str, symbol, hint: &'static str| {
            row()
                .id(key)
                .size(px(26.))
                .flex_none()
                .rounded_md()
                .justify_center()
                .text_color(t.muted)
                .cursor_pointer()
                .hover(move |r| r.bg(t.chrome).text_color(t.accent))
                .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                .child(icon(symbol, 16.).text_color(t.muted))
                .tooltip(move |_, cx| cx.new(|_| Tip::text(hint.into())).into())
        };
        let path = tab(cx, id).path();
        let outside = path
            .as_ref()
            .is_some_and(|p| !file_key(p).starts_with(file_key(&tree.root)));
        let home = matches!(tab(cx, id).content, TabContent::Home);
        let origin = tree
            .anchor
            .as_ref()
            .filter(|a| file_key(a) != file_key(&tree.root));
        // 固定按钮优先，先让出标题，再把按钮换到下一行。右侧始终空出分隔条。
        let buttons = 2 + usize::from(path.is_some()) + usize::from(origin.is_some());
        let spare = width - 18. - 28. * buttons as f32 - if home { 0. } else { 32. };
        let mut heading = row()
            .px(px(9.))
            .min_h(px(38.))
            .gap(px(2.))
            .flex_none()
            .when(spare < 0., |r| r.flex_wrap().py(px(4.)));
        if !outside && spare >= 34. {
            heading = heading.child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .pl_1()
                    .when(spare >= 68., |r| {
                        r.child(icon("tree", 16.).text_color(t.accent))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("文件树")),
                    ),
            );
        }
        if let Some(path) = path {
            heading = heading.child(
                tool("tree-locate", "focus", tr("定位当前文件"))
                    .map(smoke_ui!(app(cx).isolated(), |r| {
                        r.relative().child(self.probe_exact(smoke::TREE_LOCATE))
                    }))
                    .when(outside && spare >= 34., |r| {
                        r.flex_1()
                            .min_w_0()
                            .justify_start()
                            .pl_1()
                            .gap_1()
                            .text_size(ui_size(12.))
                            .text_color(t.accent)
                            .child(div().min_w_0().truncate().child(tr("定位当前文件")))
                    })
                    .on_click(cx.listener(move |this, _, w, cx| {
                        let serial = tab(cx, id).tree.as_ref().unwrap().serial;
                        this.clear_search(SearchTarget::Tree(serial), w, cx);
                        let jobs = tab_mut(cx, id).tree.as_mut().unwrap().locate(&path);
                        request(id, jobs, cx);
                        cx.notify();
                    })),
            );
        }
        if let Some(anchor) = origin.cloned() {
            heading = heading.child(tool("tree-origin", "home", tr("返回初始目录")).on_click(
                cx.listener(move |this, _, w, cx| this.change_root(id, anchor.clone(), w, cx)),
            ));
        }
        heading = heading
            .child(
                tool("tree-all", "eye", tr("显示所有文件"))
                    .when(tree.show_all, |r| r.bg(t.soft).text_color(t.accent))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let tree = tab_mut(cx, id).tree.as_mut().unwrap();
                        tree.restore_top = tree.top();
                        tree.show_all = !tree.show_all;
                        tree.search.invalidate();
                        let jobs = tree.rebuild();
                        request(id, jobs, cx);
                        cx.notify();
                    })),
            )
            .child(
                tool("tree-refresh", "refresh", tr("刷新文件树")).on_click(cx.listener(
                    move |_, _, _, cx| {
                        let jobs = tab_mut(cx, id).tree.as_mut().unwrap().refresh();
                        request(id, jobs, cx);
                        cx.notify();
                    },
                )),
            );
        if !home {
            heading = heading.child(self.button_in(
                anim::IconId("tree-close", "close", 0),
                tr("收起文件树"),
                Cmd::Tree,
                false,
                cx,
            ));
        }

        // 当正文和垂直标签挤得连两枚按钮都放不下时，仍保留可换行的定位与关闭键。
        if width < 92. {
            return col().flex_none().child(heading);
        }
        let parent = parent_dir(&tree.root).map(Path::to_owned);
        let up = row()
            .id("tree-up")
            .map(smoke_ui!(app(cx).isolated(), |r| {
                r.relative().child(self.probe_exact(smoke::TREE_UP))
            }))
            .size(px(26.))
            .flex_none()
            .justify_center()
            .rounded_md()
            .child(icon("parent", 17.).text_color(if parent.is_some() {
                t.accent
            } else {
                t.muted
            }))
            .tooltip(|_, cx| cx.new(|_| Tip::text(tr("返回上级").into())).into())
            .when(parent.is_none(), |r| r.opacity(0.35))
            .when_some(parent, |r, parent| {
                r.cursor_pointer()
                    .text_color(t.accent)
                    .hover(move |s| s.bg(t.soft))
                    .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.change_root(id, parent.clone(), w, cx)
                    }))
            });
        let mut crumbs = row()
            .px(px(9.))
            .pb(px(6.))
            .flex_none()
            .text_size(ui_size(12.))
            .text_color(t.muted)
            .child(up);
        let mut paths: Vec<_> = tree.root.ancestors().filter(|p| p.is_absolute()).collect();
        paths.reverse();
        // 以当前 UI 字体整段测量；按钮的最大宽也参与装箱，长卷名不能独占整行。
        let last = paths.len().saturating_sub(1);
        let room = (width - 18. - 26.).max(0.);
        let scale = prefs(cx).ui_font_scale;
        let font = gpui::font(ui_family(cx));
        let labels: Vec<_> = paths.iter().map(|p| name(p)).collect();
        let widths: Vec<_> = labels
            .iter()
            .enumerate()
            .map(|(i, label)| {
                let mut font = font.clone();
                if i == last {
                    font.weight = FontWeight::SEMIBOLD;
                }
                let run = gpui::TextRun {
                    len: label.len(),
                    font,
                    color: t.ink.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line =
                    w.text_system()
                        .shape_line(label.clone().into(), px(12. * scale), &[run], None);
                let limit = if i == last {
                    120.
                } else {
                    (room * 0.28).min(100.)
                };
                (f32::from(line.width).ceil() + 8. * scale).min(limit)
            })
            .collect();
        // 极窄时把卷名一起收入菜单，让末级目录仍有空间，卷根自身不用折叠。
        let fold_root = room < 110. && last > 0;
        let start = if fold_root {
            last
        } else {
            crumb_start(room, &widths)
        };
        let folded = fold_root || start > 1;
        let mut menu = col()
            .id("tree-ancestors")
            .mx_2()
            .mb_1()
            .py_1()
            .max_h(px(160.))
            .rounded_md()
            .bg(t.chrome)
            .overflow_y_scroll();
        for (i, &path) in paths.iter().enumerate() {
            let hidden = (fold_root || i != 0) && i < start;
            if i == usize::from(!fold_root) && folded {
                crumbs = crumbs
                    .when(!fold_root, |r| r.child(icon("next", 11.)))
                    .child(
                        row()
                            .id("tree-more")
                            .size(px(24.))
                            .flex_none()
                            .justify_center()
                            .rounded_md()
                            .cursor_pointer()
                            .child("…")
                            .when(tree.ancestors_open, |r| r.bg(t.soft).text_color(t.accent))
                            .hover(move |r| r.bg(t.chrome))
                            .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                            .tooltip(|_, cx| {
                                cx.new(|_| Tip::text(tr("显示上层目录").into())).into()
                            })
                            .on_click(cx.listener(move |_, _, _, cx| {
                                let tree = tab_mut(cx, id).tree.as_mut().unwrap();
                                tree.ancestors_open = !tree.ancestors_open;
                                cx.notify();
                            })),
                    );
            }
            if hidden && !tree.ancestors_open {
                continue;
            }
            let label = labels[i].clone();
            let full = path.display().to_string();
            let target = path.to_owned();
            let crumb = row()
                .id(("tree-path", i))
                .min_w_0()
                .h(px(25.))
                .rounded_md()
                .px_1()
                .when(i == last, |r| {
                    r.flex_1()
                        .text_color(t.ink)
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .when(i != last, |r| {
                    r.cursor_pointer()
                        .hover(move |s| s.bg(t.soft).text_color(t.accent))
                        .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.change_root(id, target.clone(), w, cx)
                        }))
                })
                .tooltip(move |_, cx| cx.new(|_| Tip::text(full.clone())).into())
                .child(div().min_w_0().truncate().child(label));
            if hidden {
                menu = menu.child(crumb.flex_none().px_2());
            } else {
                if i > 0 {
                    crumbs = crumbs.child(icon("next", 11.));
                }
                crumbs =
                    crumbs.child(crumb.when(i != last, |r| r.max_w(px(widths[i])).flex_none()));
            }
        }
        col()
            .flex_none()
            .child(heading)
            .child(crumbs)
            .when(folded && tree.ancestors_open, |r| r.child(menu))
    }
    pub(crate) fn search_tree_id(&self, serial: u64, cx: &App) -> Option<TabId> {
        self.nav.tabs.iter().copied().find(|id| {
            app(cx)
                .sessions
                .get(id)
                .and_then(|e| e.tree.as_ref())
                .is_some_and(|t| t.serial == serial)
        })
    }
    pub(crate) fn sync_tree_searches(&self, cx: &mut Cx) -> Vec<(u64, String)> {
        let mut views = Vec::new();
        for &id in &self.nav.tabs {
            let Some(e) = app(cx).sessions.get(&id) else {
                continue;
            };
            let Some(tree) = e.tree.as_ref() else {
                continue;
            };
            let visible = self
                .split
                .as_ref()
                .map_or(self.nav.active == Some(id), |s| {
                    s.visible_ids().any(|n| n == id)
                });
            let panel = matches!(e.content, TabContent::Home)
                || self.side && !self.clean && self.tree_visible(cx);
            if !visible || !panel {
                if tree.search.task.is_some() && tree.search.summary.is_none() {
                    tab_mut(cx, id).tree.as_mut().unwrap().search.invalidate();
                }
                continue;
            }
            views.push((tree.serial, tree.search.query.clone()));
            if tree.search.dirty {
                start_search(id, cx);
            }
        }
        views
    }
    pub(crate) fn query_tree(&self, serial: u64, q: String, cx: &mut Cx) {
        if let Some(id) = self.search_tree_id(serial, cx) {
            let s = &mut tab_mut(cx, id).tree.as_mut().unwrap().search;
            s.query = q;
            s.invalidate();
            if s.dirty {
                start_search(id, cx);
            }
        }
    }
    pub(crate) fn tree_result_key(
        &mut self,
        serial: u64,
        key: &str,
        new: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(id) = self.search_tree_id(serial, cx) else {
            return;
        };
        let s = &mut tab_mut(cx, id).tree.as_mut().unwrap().search;
        let n = s.hits.len();
        if n == 0 {
            return;
        }
        if matches!(key, "up" | "down") {
            s.cursor = (s.cursor + if key == "up" { n - 1 } else { 1 }) % n;
            s.scroll.scroll_to_item(s.cursor, ScrollStrategy::Nearest);
        } else {
            let item = s.hits[s.cursor].clone();
            if key == "f2" && item.dir {
                return;
            }
            self.blur_search(w, cx);
            if key == "f2" {
                self.start_rename(item.path.clone(), None, w, cx);
            } else {
                self.open_tree_item(id, item, new, true, w, cx);
            }
        }
    }
    #[cfg(all(test, windows))]
    pub(crate) fn test_tree_hit(&self, id: TabId, path: &Path, cx: &App) -> bool {
        tab(cx, id)
            .tree
            .as_ref()
            .is_some_and(|t| t.search.hits.iter().any(|h| h.path == path))
    }
    fn tree_tips_enabled(&self, cx: &App) -> bool {
        self.drag.is_none()
            && self.modal == Modal::None
            && self.closing.is_none()
            && self.brush.is_none()
            && !self.frame.moving()
            && !app(cx).blocked()
    }

    fn tree_results(&self, mut body: Div, id: TabId, tree: &Tree, width: f32, cx: &Cx) -> Div {
        let t = theme(cx);
        let s = &tree.search;
        let mut messages = Vec::new();
        match &s.summary {
            None => messages.push(tr("正在查找…").to_owned()),
            Some(status) => {
                if status.failed {
                    messages.push(tr("无法读取搜索目录").into());
                }
                if status.truncated {
                    messages.push(trf!("已显示前 {} 项，请缩小搜索范围", s.hits.len()));
                }
                if status.skipped > 0 {
                    messages.push(trf!("已跳过 {} 个无法读取的项目", status.skipped));
                }
                if status.deep {
                    messages.push(tr("部分目录过深，已跳过").into());
                }
                if messages.is_empty() && s.hits.is_empty() {
                    messages.push(tr("未找到匹配内容").into());
                }
            }
        }
        for msg in messages {
            body = body.child(
                div()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .text_size(ui_size(12.))
                    .text_color(t.muted)
                    .child(msg),
            );
        }
        let serial = tree.serial;
        let generation = s.generation;
        // 140% 字号时也给两行完整行高，所有结果仍共享统一的虚拟列表项高。
        let height = (36. * prefs(cx).ui_font_scale).ceil().max(46.);
        let list = uniform_list(
            ("tree-search", id),
            s.hits.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let tree = tab(cx, id).tree.as_ref().unwrap();
                let s = &tree.search;
                let q = relative_query(&tree.root, &s.query);
                let enabled = this.tree_tips_enabled(cx);
                let name_key = LabelTip::key("hit-name", generation, width, &s.scroll);
                let parent_key = LabelTip::key("hit-parent", generation, width, &s.scroll);
                range
                    .filter_map(|i| {
                        let item = s.hits.get(i)?;
                        let path = item.path.clone();
                        let plus = path.clone();
                        let right = path.clone();
                        let dir = item.dir;
                        let parent = path
                            .parent()?
                            .strip_prefix(&tree.root)
                            .ok()?
                            .to_string_lossy()
                            .replace('\\', "/");
                        let parent = if parent.is_empty() {
                            tr("当前文件夹").into()
                        } else {
                            parent
                        };
                        let active = s.cursor == i || this.popup_at_tree(&path);
                        // 两行保留各自的匹配色，延迟提示共用未经省略的原文及排版结果。
                        let name = search_input::highlighted(
                            item.label.clone(),
                            q.rsplit('/').next().unwrap_or(""),
                            t,
                        );
                        let folder = search_input::highlighted(
                            parent.clone(),
                            q.rsplit_once('/').map_or(&q, |v| v.0),
                            t,
                        );
                        let tip = LabelTip {
                            entry: item.clone(),
                            name: name.layout().clone(),
                            parent: Some((parent.into(), folder.layout().clone())),
                        };
                        let valid = move |cx: &App| {
                            app(cx)
                                .sessions
                                .get(&id)
                                .and_then(|e| e.tree.as_ref())
                                .is_some_and(|t| {
                                    t.serial == serial && t.search.generation == generation
                                })
                        };
                        Some(
                            row()
                                .id(("tree-hit", i))
                                .w_full()
                                .h(px(height))
                                .gap(px(4.))
                                .px(px(8.))
                                .cursor_pointer()
                                .rounded_md()
                                .when(active, |r| r.bg(t.soft))
                                .hover(move |r| r.bg(t.chrome))
                                .when(width >= 112., |r| {
                                    r.child(
                                        icon(
                                            if dir { "open" } else { icons::path_icon(&path) },
                                            15.,
                                        )
                                        .text_color(t.muted),
                                    )
                                })
                                .child(
                                    col()
                                        .id(Arc::<Path>::from(path.as_path()))
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_size(ui_size(12.))
                                                .truncate()
                                                .text_ellipsis_middle()
                                                .child(tip.clone().attach(
                                                    name,
                                                    name_key.clone(),
                                                    enabled,
                                                )),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_ellipsis_start()
                                                .text_size(ui_size(11.))
                                                .text_color(t.muted)
                                                .child(tip.attach(
                                                    folder,
                                                    parent_key.clone(),
                                                    enabled,
                                                )),
                                        ),
                                )
                                .child(
                                    row()
                                        .id(("tree-hit-plus", i))
                                        .flex_none()
                                        .size(px(23.))
                                        .justify_center()
                                        .rounded_md()
                                        .hover(move |r| r.bg(t.elevated))
                                        .tooltip(|_, cx| {
                                            cx.new(|_| Tip::action(tr("在新标签页打开|Ctrl+单击")))
                                                .into()
                                        })
                                        .child(icon("plus", 14.))
                                        .on_click(cx.listener(move |v, _, w, cx| {
                                            cx.stop_propagation();
                                            if valid(cx) {
                                                v.pick_path(id, &plus, true, w, cx);
                                            }
                                        })),
                                )
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |v, e: &gpui::MouseDownEvent, w, cx| {
                                        if valid(cx) {
                                            if v.nav.active != Some(id) {
                                                v.focus_pane(id, w, cx);
                                            }
                                            v.show_popup(
                                                overlays::context::Source::Tree(id, dir, false),
                                                e.position,
                                                Some(right.clone()),
                                                None,
                                                cx,
                                            );
                                        }
                                    }),
                                )
                                .on_click(cx.listener(move |v, e: &gpui::ClickEvent, w, cx| {
                                    if valid(cx) {
                                        v.pick_path(id, &path, e.modifiers().control, w, cx)
                                    }
                                })),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&s.scroll)
        .flex_1()
        .min_h_0()
        .w_full();
        body.child(list)
    }
    pub fn tree_panel(&self, id: TabId, w: &Window, cx: &Cx) -> Div {
        let t = theme(cx);
        let expanded = self.tree_width(id, cx).expanded;
        let visible = if matches!(tab(cx, id).content, TabContent::Home) {
            expanded as f32
        } else {
            self.chrome.drawer_width()
        };
        let panel = col()
            .relative()
            .w(px(visible))
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .flex_none()
            .bg(t.surface);
        let Some(tree) = tab(cx, id).tree.as_ref() else {
            return panel;
        };
        // 外壳裁剪 V，内层用 D 减去边线，抽屉过渡中不反复重排文字、面包屑和虚拟列表。
        let width = (expanded as f32 - 1.).max(0.);
        // 剩余空间不足一枚按钮时不画半个图标；宽度恢复后仍使用原树和搜索状态。
        if width < 48. {
            return panel.child(self.tree_grip(id, expanded, cx));
        }
        let body = col()
            .w(px(width))
            .h_full()
            .min_h_0()
            .flex_none()
            .child(self.tree_header(id, tree, width, w, cx))
            .when(width >= 92., |r| {
                r.child(
                    row()
                        .flex_none()
                        .h(px(36.))
                        .px(px(9.))
                        .child(self.search_box(SearchTarget::Tree(tree.serial), cx)),
                )
            });
        let body = if tree.search.query.is_empty() {
            self.tree_rows(body, id, tree, width, cx)
        } else {
            self.tree_results(body, id, tree, width, cx)
        };
        panel.child(body).child(self.tree_grip(id, expanded, cx))
    }

    fn tree_rows(&self, mut body: Div, id: TabId, tree: &Tree, width: f32, cx: &Cx) -> Div {
        let t = theme(cx);
        if let Some(message) = tree
            .message
            .clone()
            .or_else(|| (tree.rows.is_empty() && tree.loading()).then(|| tr("正在读取…").into()))
        {
            body = body.child(
                div()
                    .px_3()
                    .py_2()
                    .text_color(t.muted)
                    .text_size(ui_size(12.))
                    .child(message),
            );
        }
        let list = uniform_list(
            ("file-tree", id),
            tree.rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let tree = tab(cx, id).tree.as_ref().unwrap();
                let enabled = this.tree_tips_enabled(cx);
                let name_key = LabelTip::key("file-name", tree.serial, width, &tree.scroll);
                range
                    .filter_map(|i| {
                        let visible = tree.rows.get(i)?;
                        let item = &visible.entry;
                        let active = tree.selected_at(i) || this.popup_at_tree(&item.path);
                        let expanded = item.dir && tree.branches.contains_key(&item.key);
                        let label = StyledText::new(item.label.clone());
                        let tip = LabelTip {
                            entry: item.clone(),
                            name: label.layout().clone(),
                            parent: None,
                        };
                        let (gap, indent) = row_spacing(width, visible.depth);
                        let symbol = if item.dir {
                            "open"
                        } else {
                            icons::path_icon(&item.path)
                        };
                        let supported =
                            item.supported || extensions::renderer(&item.path, cx).is_some();
                        Some(
                            div().w_full().h(px(ROW_HEIGHT)).px(px(6.)).child(
                                row()
                                    .id(("file-row", i))
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        Self::popup_row(
                                            overlays::context::Source::Tree(id, item.dir, false),
                                            item.path.clone(),
                                            None,
                                            cx,
                                        ),
                                    )
                                    .group("tree-row")
                                    .h(px(30.))
                                    .rounded_md()
                                    .pr(px(4.))
                                    .pl(px(5. + indent))
                                    .gap(px(gap))
                                    .text_size(ui_size(12.))
                                    .text_color(if active { t.accent } else { t.ink })
                                    .when(active, |r| {
                                        r.bg(t.soft).font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .when(!supported, |r| r.text_color(t.muted).opacity(0.65))
                                    .hover(move |s| s.bg(if active { t.soft } else { t.chrome }))
                                    .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                                    .when(width >= 112., |r| {
                                        r.child(if item.dir {
                                            div().w(px(12.)).flex_none().child(
                                                icon(if expanded { "down" } else { "next" }, 12.)
                                                    .text_color(t.muted),
                                            )
                                        } else {
                                            div().w(px(12.)).flex_none()
                                        })
                                    })
                                    .when(width >= 132., |r| {
                                        r.child(icon(symbol, 16.).text_color(
                                            if active || item.dir {
                                                t.accent
                                            } else {
                                                t.muted
                                            },
                                        ))
                                    })
                                    .child(
                                        div()
                                            .id(Arc::<Path>::from(item.path.as_path()))
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .when(!item.dir, |r| r.text_ellipsis_middle())
                                            .child(tip.attach(label, name_key.clone(), enabled)),
                                    )
                                    .cursor_pointer()
                                    .on_click(cx.listener(
                                        move |this, e: &gpui::ClickEvent, w, cx| {
                                            this.pick_entry(id, i, e.modifiers().control, w, cx)
                                        },
                                    ))
                                    .when(item.dir && width >= 92., |r| {
                                        let path = item.path.clone();
                                        r.child(
                                            row()
                                                .id(("file-root", i))
                                                .map(smoke_ui!(i == 0 && app(cx).isolated(), |r| {
                                                    r.relative()
                                                        .child(this.probe_exact(smoke::TREE_ROOT))
                                                }))
                                                .flex_none()
                                                .size(px(23.))
                                                .rounded_md()
                                                .justify_center()
                                                .text_color(t.muted)
                                                .opacity(0.)
                                                .group_hover("tree-row", |r| r.opacity(1.))
                                                .hover(move |s| {
                                                    s.text_color(t.accent).bg(t.elevated)
                                                })
                                                .active(move |s| s.bg(t.line))
                                                .tooltip(|_, cx| {
                                                    cx.new(|_| Tip::text(tr("设为根目录").into()))
                                                        .into()
                                                })
                                                .child(icon("tree", 15.).text_color(t.accent))
                                                .on_click(cx.listener(move |this, _, w, cx| {
                                                    cx.stop_propagation();
                                                    this.change_root(id, path.clone(), w, cx);
                                                })),
                                        )
                                    })
                                    .child(
                                        row()
                                            .id(("file-new", i))
                                            .flex_none()
                                            .size(px(23.))
                                            .rounded_md()
                                            .justify_center()
                                            .text_color(t.muted)
                                            .hover(move |s| s.text_color(t.accent).bg(t.elevated))
                                            .active(move |s| s.bg(t.line))
                                            .tooltip(|_, cx| {
                                                cx.new(|_| {
                                                    Tip::action(tr("在新标签页打开|Ctrl+单击"))
                                                })
                                                .into()
                                            })
                                            .child(icon("plus", 14.).text_color(t.muted))
                                            .on_click(cx.listener(move |this, _, w, cx| {
                                                cx.stop_propagation();
                                                this.pick_entry(id, i, true, w, cx);
                                            })),
                                    ),
                            ),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&tree.scroll)
        .flex_1()
        .min_h_0()
        .w_full();
        body.child(list).child(
            div()
                .px_3()
                .py_2()
                .text_size(ui_size(12.))
                .text_color(t.muted)
                .truncate()
                .child(tr("Ctrl + 单击或 ＋  在新标签打开")),
        )
    }
    pub fn folder_body(&self, id: TabId, w: &Window, cx: &Cx) -> Div {
        let t = theme(cx);
        let title = tab(cx, id).title();
        row()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(self.tree_panel(id, w, cx))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .px_5()
                    .gap_3()
                    .items_center()
                    .justify_center()
                    .child(icon("open", 36.).text_color(t.accent))
                    .child(
                        div()
                            .text_size(ui_size(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .max_w_full()
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .text_color(t.muted)
                            .child(tr("在左侧选一个文件开始阅读")),
                    )
                    .child(
                        row()
                            .id("more-folders")
                            .rounded_md()
                            .cursor_pointer()
                            .px_3()
                            .py_2()
                            .text_color(t.accent)
                            .hover(move |s| s.bg(t.soft))
                            .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                            .child(tr("打开其他文件夹…"))
                            .on_click(
                                cx.listener(|this, _, w, cx| this.act(Cmd::OpenDirectory, w, cx)),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_rows_keep_the_label_and_recover_full_indentation() {
        for width in [199., 225., 267., 291., 479.] {
            let (gap, indent) = row_spacing(width, 8);
            assert!(width - 95. - 4. * gap - indent >= 60.);
            assert_eq!(row_spacing(width, 4).1, indent * 0.5);
            assert_eq!(row_spacing(width, 20).1, indent);
        }
        assert_eq!(row_spacing(479., 1).1, 14.);
        let crumbs = [32., 52., 58., 74., 66.];
        assert_eq!(crumb_start(155., &crumbs), 4);
        assert_eq!(crumb_start(245., &crumbs), 3);
        assert_eq!(crumb_start(435., &crumbs), 1);
    }

    #[test]
    fn tips_use_the_rendered_text_of_both_lines() {
        let file = "电源…管理_v2.pdf";
        let dir = "项目/资料/存档";
        assert_eq!(clipped_tip(file, file, None), None);
        assert_eq!(clipped_tip(file, "电…2.pdf", None).as_deref(), Some(file));
        assert_eq!(clipped_tip(file, file, Some((dir, dir))), None);
        for (label, parent) in [(file, "…/存档"), ("电…2.pdf", dir)] {
            assert_eq!(
                clipped_tip(file, label, Some((dir, parent))),
                Some(format!("{file}\n{dir}"))
            );
        }
    }

    // 以真实目录喂给同一条回填路径，测试可以精确控制完成顺序，不靠 sleep 模拟慢盘。
    fn finish(tree: &mut Tree, mut jobs: Vec<Load>) -> Vec<PathBuf> {
        let mut read = vec![];
        while let Some(job) = jobs.pop() {
            read.push(job.path.clone());
            let result = job.read();
            jobs.extend(tree.publish([(job, result)]));
        }
        read
    }

    #[test]
    fn folders_are_lazy_and_late_children_are_ignored() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("章节");
        std::fs::create_dir(&dir)?;
        for name in ["图10.png", "图2.png", "文件.zzz", "章节/正文.md"] {
            std::fs::write(tmp.path().join(name), "")?;
        }
        let mut t = Tree::new(tmp.path().to_owned());
        let jobs = t.rebuild();
        assert_eq!(finish(&mut t, jobs), [tmp.path()]);
        assert_eq!(
            t.rows
                .iter()
                .map(|r| r.entry.label.as_str())
                .collect::<Vec<_>>(),
            ["章节", "图2.png", "图10.png"]
        );
        t.show_all = true;
        assert!(t.rebuild().is_empty());
        assert_eq!(t.rows.len(), 4);
        assert!(!t.rows[3].entry.supported);
        let stale = t.toggle(&file_key(&dir));
        t.toggle(&file_key(&dir));
        let current = t.toggle(&file_key(&dir));
        finish(&mut t, stale);
        assert_eq!(t.rows.len(), 4);
        finish(&mut t, current);
        assert_eq!(t.rows[1].depth, 1);
        t.toggle(&file_key(&dir));
        assert_eq!(t.rows.len(), 4);
        Ok(())
    }

    #[test]
    fn late_expansion_follows_the_moved_tree_not_its_fork() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("旁支");
        let file = dir.join("三.txt");
        std::fs::create_dir(&dir)?;
        std::fs::write(&file, "")?;
        let mut tree = Tree::explicit(tmp.path().into());
        let jobs = tree.rebuild();
        finish(&mut tree, jobs);
        let jobs = tree.toggle(&file_key(&dir));
        let serial = tree.serial;
        let entry = |owner: u64, tree| TabEntry {
            owner: gpui::EntityId::from(owner),
            tree: Some(tree),
            content: TabContent::Home,
        };
        // 发起请求的 1 号签已退役；2 号签是同路径副本，3 号签才接手了活树。
        let mut sessions =
            HashMap::from([(2, entry(20, tree.fork())), (3, entry(30, Box::new(tree)))]);
        let (id, owner, moved) = recipient(&mut sessions, 1, serial).unwrap();
        assert_eq!((id, owner), (3, gpui::EntityId::from(30)));
        finish(moved, jobs);
        assert!(moved.index_of(&file).is_some());
        moved.refresh();
        assert!(recipient(&mut sessions, 3, serial).is_none());
        Ok(())
    }

    #[test]
    fn new_file_is_backfilled_once_and_hidden_selection_waits_for_locate() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut tree = Tree::explicit(tmp.path().into());
        let jobs = tree.rebuild();
        finish(&mut tree, jobs);
        let file = tmp.path().join("新建.zzz");
        std::fs::write(&file, "")?;
        let jobs = tree.select(file_key(&file), false);
        assert_eq!(finish(&mut tree, jobs), [tmp.path()]);
        assert!(tree.message.is_none() && tree.rows.is_empty() && !tree.show_all);
        assert!(tree.select(file_key(&file), false).is_empty());
        assert!(tree.locate(&file).is_empty());
        assert!(tree.show_all && tree.selected_at(0));
        Ok(())
    }

    #[test]
    fn only_strict_directory_components_can_supply_a_root() {
        let paths = ["Books", "Books/A", "Books/A/one.txt"].map(PathBuf::from);
        assert_eq!(deepest(&file_key(&paths[2]), &paths), Some(&paths[1]));
        assert_eq!(
            deepest(&file_key(Path::new("Bookshelf/one.txt")), &paths),
            None
        );
        assert_eq!(
            deepest(&file_key(Path::new("Books/B/one.txt")), &paths),
            Some(&paths[0])
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_roots_case_and_extended_prefixes() {
        for (plain, extended) in [
            (r"C:\", r"\\?\C:\"),
            (r"\\Server\Share", r"\\?\UNC\Server\Share"),
        ] {
            for root in [plain, extended].map(Path::new) {
                assert_eq!(parent_dir(root), None);
                let child = root.join("Books");
                // verbatim UNC 的 parent 会保留共享名后的反斜杠。按导航使用的组件键比较。
                let parent = parent_dir(&child).unwrap();
                assert_eq!(file_key(parent), file_key(root));
                assert!(parent_dir(parent).is_none());
                let key = file_key(&child);
                assert!(key.is_absolute());
                assert_eq!(key, file_key(&Path::new(plain).join("BOOKS")));
                assert!(file_key(&root.join(r"books\one.txt")).starts_with(&key));
                assert!(!file_key(&root.join(r"Bookshelf\one.txt")).starts_with(&key));
            }
        }
        assert!(
            !file_key(Path::new(r"\\?\UNC\s\share2\a"))
                .starts_with(file_key(Path::new(r"\\s\share")))
        );
    }

    #[test]
    fn explicit_navigation_and_locating_do_not_follow_the_document() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("Books");
        let a = root.join("A");
        let b = a.join("B");
        let sibling = root.join("C");
        let file = b.join("一.txt");
        let other = sibling.join("一.txt");
        std::fs::create_dir_all(&b)?;
        std::fs::create_dir(&sibling)?;
        std::fs::write(&file, "")?;
        std::fs::write(&other, "")?;
        let mut t = Tree::explicit(root.clone());
        let jobs = t.select(file_key(&file), false);
        assert!(!t.expanded(&sibling));
        assert_eq!(
            finish(&mut t, jobs),
            [root.as_path(), a.as_path(), b.as_path()]
        );
        assert!(t.selected_at(t.index_of(&file).unwrap()));
        assert!(
            t.scroll
                .0
                .borrow_mut()
                .deferred_scroll_to_item
                .take()
                .is_some()
        );
        let jobs = t.toggle(&file_key(&sibling));
        finish(&mut t, jobs);
        assert!(t.scroll.0.borrow().deferred_scroll_to_item.is_none());
        assert!(!t.selected_at(t.index_of(&other).unwrap()));
        assert!(t.navigate(sibling.clone()).is_empty());
        assert!(!t.needs_root(&file_key(&file)));
        assert!(t.select(file_key(&file), false).is_empty());
        assert_eq!(t.root, sibling);
        assert!(!t.selected_at(0));
        assert!(t.locate(&file).is_empty());
        assert_eq!(t.root, root);
        assert!(t.selected_at(t.index_of(&file).unwrap()));
        t.toggle(&file_key(&a));
        assert!(t.select(file_key(&file), false).is_empty());
        assert!(!t.expanded(&a));
        let jobs = t.locate(&file);
        assert_eq!(finish(&mut t, jobs), [a, b]);
        let outside = tmp.path().join("另存.txt");
        std::fs::write(&outside, "")?;
        t.select(file_key(&outside), false);
        assert_eq!(t.root, root);
        let jobs = t.locate(&outside);
        finish(&mut t, jobs);
        assert_eq!(t.root, tmp.path());
        assert_eq!(t.anchor, Some(root));
        assert!(t.selected_at(t.index_of(&outside).unwrap()));
        Ok(())
    }

    #[test]
    fn going_up_preserves_branches_and_pixel_anchor_on_refresh() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("Books");
        let child = root.join("A");
        let file = child.join("1.txt");
        std::fs::create_dir_all(&child)?;
        std::fs::write(&file, "")?;
        let mut t = Tree::new(root.clone());
        assert!(!t.needs_root(&file_key(&file)));
        assert!(t.needs_root(&file_key(&tmp.path().join("Bookshelf/2.txt"))));
        let jobs = t.select(file_key(&file), false);
        finish(&mut t, jobs);
        t.scroll
            .0
            .borrow()
            .base_handle
            .set_offset(point(px(0.), px(-39.)));
        let top = t.top();
        let jobs = t.navigate(parent_dir(&root).unwrap().into());
        assert_eq!(finish(&mut t, jobs), [tmp.path()]);
        assert!(t.expanded(&root) && t.expanded(&child));
        assert_eq!(t.rows[t.index_of(&file).unwrap()].depth, 2);
        assert_eq!(t.top(), top);
        assert!(t.anchor.is_some());
        let jobs = t.refresh();
        finish(&mut t, jobs);
        assert_eq!(t.top(), top);
        t.navigate(child.clone());
        assert!(!t.needs_root(&file_key(&tmp.path().join("other.txt"))));
        Ok(())
    }

    #[test]
    fn rename_invalidates_only_the_pending_row_and_keeps_case() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let mut t = Tree::explicit(root.path().into());
        let old = root.path().join("Draft.md");
        let new = root.path().join("DRAFT.md");
        t.focused_file = Some(old.clone());
        t.request = ticket();
        let active = t.request;
        t.remap_focus(&file_key(&root.path().join("Other.md")), &new);
        assert_eq!(active, t.request);
        t.remap_focus(&file_key(&old), &new);
        assert_ne!(active, t.request);
        assert_eq!(t.focused_file, Some(new));
        Ok(())
    }

    #[test]
    fn fork_shares_ready_entries_but_not_scroll_or_pending_reads() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("A");
        let file = dir.join("1.zzz");
        std::fs::create_dir(&dir)?;
        std::fs::write(&file, "")?;
        let mut t = Tree::explicit(tmp.path().into());
        t.show_all = true;
        let jobs = t.rebuild();
        finish(&mut t, jobs);
        t.scroll
            .0
            .borrow()
            .base_handle
            .set_offset(point(px(0.), px(-5.)));
        let original = t.toggle(&file_key(&dir));
        let mut fork = t.fork();
        assert_ne!(t.serial, fork.serial);
        assert_eq!(t.anchor, fork.anchor);
        assert!(fork.show_all);
        let copy = fork.select(file_key(&file), false);
        assert!(Rc::ptr_eq(&t.rows[0].entry, &fork.rows[0].entry));
        assert_ne!(original[0].token, copy[0].token);
        assert_eq!(fork.top(), t.top());
        t.toggle(&file_key(&dir));
        finish(&mut t, original);
        finish(&mut fork, copy);
        assert!(t.index_of(&file).is_none());
        assert!(fork.selected_at(fork.index_of(&file).unwrap()));
        fork.scroll
            .0
            .borrow()
            .base_handle
            .set_offset(point(px(0.), px(0.)));
        assert_ne!(fork.top(), t.top());
        Ok(())
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;
    #[test]
    fn tree_search_nested_cancel_budget_and_links() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        std::fs::create_dir(root.join("目录"))?;
        std::fs::write(root.join("目录/İς.txt"), "")?;
        std::fs::write(root.join("目录/隐藏.plugin"), "")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(root, root.join("目录/loop"))?;
        #[cfg(windows)]
        let _ = std::os::windows::fs::symlink_dir(root, root.join("目录/loop"));
        let (tx, rx) = async_channel::bounded(4);
        scan(root.into(), "σ.txt".into(), false, vec![], tx);
        let Batch::Items(hits) = rx.recv_blocking()? else {
            panic!()
        };
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, root.join("目录/İς.txt"));
        let Batch::Done(s) = rx.recv_blocking()? else {
            panic!()
        };
        assert!(!s.deep);
        let (tx, rx) = async_channel::bounded(1);
        drop(rx);
        scan(root.into(), "目录".into(), true, vec![], tx);
        let mut s = TreeSearch::default();
        s.query = "词".into();
        s.invalidate();
        let first = s.generation;
        s.query.clear();
        s.invalidate();
        assert_ne!(s.generation, first);
        assert!(!s.dirty);
        assert_eq!(
            relative_query(root, &root.join("目录/İς.txt").to_string_lossy()),
            "目录/İς.txt"
        );
        for i in 0..505 {
            std::fs::write(root.join(format!("n{i}.txt")), "")?;
        }
        let (tx, rx) = async_channel::unbounded();
        scan(root.into(), ".txt".into(), false, vec![], tx);
        let mut count = 0;
        while let Ok(b) = rx.recv_blocking() {
            match b {
                Batch::Items(items) => count += items.len(),
                Batch::Done(s) => assert!(s.truncated),
            }
        }
        assert_eq!(count, HIT_LIMIT);
        Ok(())
    }
}
