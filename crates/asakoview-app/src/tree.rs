//! 文件树属于标签，而不是全局文件管理器。只读一层，展开某一行才异步枚举下一级。
//! 异步结果跟随 TabEntry 的 owner，绝不能写回另一个标签或刷新后同名的文件夹。
use super::*;
use gpui::{ScrollStrategy, uniform_list};
use std::{
    ops::Range,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

pub const DRAWER: usize = 3;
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
}

impl OpenAt {
    // 连续点了几行，先前较慢的 PDF / 电子书不能替换新的文档。
    pub fn valid(&self, view: &WorkspaceWindow, cx: &App) -> bool {
        match *self {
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
            Self::Normal | Self::Native | Self::ExplicitText | Self::Folders(_) => view
                .current_home(cx)
                .filter(|&id| tab(cx, id).tree.is_none()),
            Self::New(_) => None,
            Self::Replace(id, _) | Self::As(id, _) | Self::Block(id, _) => Some(id),
        }
    }
    fn source(&self) -> Option<TabId> {
        match *self {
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
    link: bool,
    supported: bool,
}

// 目录表中有这一项就表示展开。只有父级枚举确实返回了非链接目录才会发起下一级读取。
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
    path: PathBuf,
    token: u64,
}

const ROW_HEIGHT: f32 = 32.;
type Top = (PathBuf, f32);

pub struct Tree {
    pub(crate) root: PathBuf,
    // None 仅用于没有目录来源的单文件；首次主动导航后，正文不再拥有改根的权力。
    pub(crate) anchor: Option<PathBuf>,
    pub(crate) serial: u64,
    request: u64,
    show_all: bool,
    formats: Vec<String>,
    branches: HashMap<PathBuf, Branch>,
    // 虚拟列表只保留筛选后的索引和层级，目录内容是可供多签共享的只读数据。
    rows: Vec<Row>,
    message: Option<String>,
    scroll: gpui::UniformListScrollHandle,
    restore_top: Option<Top>,
    selected: Option<PathBuf>,
    reveal: bool,
    ancestors_open: bool,
}
fn name(p: &Path) -> String {
    p.file_name()
        .unwrap_or(p.as_os_str())
        .to_string_lossy()
        .into_owned()
}
/// Windows 下精确区分真正的符号链接/目录联接与 OneDrive/云盘等良性重解析点，
/// 避免把带 `FILE_ATTRIBUTE_REPARSE_POINT (0x400)` 的同步文件夹误判为链接而禁用。
#[cfg(windows)]
fn is_windows_link(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
    const INVALID_HANDLE: isize = -1;
    #[repr(C)]
    struct FindData {
        attrs: u32,
        _creation: [u32; 2],
        _access: [u32; 2],
        _write: [u32; 2],
        _size_hi: u32,
        _size_lo: u32,
        reparse_tag: u32,
        _reserved1: u32,
        _name: [u16; 260],
        _alt: [u16; 14],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn FindFirstFileW(name: *const u16, data: *mut FindData) -> isize;
        fn FindClose(handle: isize) -> i32;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut data: FindData = unsafe { std::mem::zeroed() };
    let handle = unsafe { FindFirstFileW(wide.as_ptr(), &mut data) };
    if handle == INVALID_HANDLE {
        return false;
    }
    unsafe {
        FindClose(handle);
    }
    data.attrs & 0x400 != 0
        && matches!(
            data.reparse_tag,
            IO_REPARSE_TAG_SYMLINK | IO_REPARSE_TAG_MOUNT_POINT
        )
}

fn children(root: &Path) -> std::io::Result<Vec<Entry>> {
    let mut rows = vec![];
    for entry in std::fs::read_dir(root)?.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let dir = kind.is_dir();
        // 仅拦截真正的符号链接和目录联接，放行 OneDrive/网盘等云同步重解析点目录。
        #[cfg(windows)]
        let link = {
            use std::os::windows::fs::MetadataExt;
            kind.is_symlink()
                || (dir
                    && entry
                        .metadata()
                        .is_ok_and(|m| m.file_attributes() & 0x400 != 0)
                    && is_windows_link(&path))
        };
        #[cfg(not(windows))]
        let link = kind.is_symlink();
        let supported = !link && (dir || DocumentKind::from_path(&path).is_some());
        let label = name(&path);
        rows.push((
            label.to_lowercase(),
            Entry {
                key: file_key(&path),
                path,
                label,
                dir,
                link,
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
    Ok(rows.into_iter().map(|(_, e)| e).collect())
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
            show_all: false,
            formats: Vec::new(),
            rows: vec![],
            message: None,
            scroll: Default::default(),
            restore_top: None,
            selected: None,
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
    pub(crate) fn index_of(&self, path: &Path) -> Option<usize> {
        let key = file_key(path);
        self.rows.iter().position(|row| row.entry.key == key)
    }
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
                path: path.to_owned(),
                token,
            });
        }
        let entries = branch.entries.clone();
        let ready = matches!(branch.read, Read::Ready);
        for entry in entries.iter() {
            if self.show_all
                || entry.supported
                || (!entry.link
                    && entry
                        .path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|ext| {
                            self.formats.iter().any(|e| e.eq_ignore_ascii_case(ext))
                        }))
            {
                self.rows.push(Row {
                    entry: entry.clone(),
                    depth,
                });
                if ready && entry.dir && !entry.link {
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
    fn apply_load(&mut self, job: Load, result: std::io::Result<Vec<Entry>>) -> bool {
        let key = file_key(&job.path);
        let Some(branch) = self.branches.get_mut(&key) else {
            return false;
        };
        if !matches!(branch.read, Read::Loading(token) if token == job.token) {
            return false;
        }
        branch.read = Read::Ready;
        match result {
            Ok(entries) => {
                branch.entries = entries.into_iter().map(Rc::new).collect();
                if key == file_key(&self.root) {
                    self.message = branch.entries.is_empty().then(|| tr("文件夹为空").into());
                }
            }
            Err(e) => self.message = Some(trf!("无法读取：{e}", [e])),
        }
        true
    }
    fn publish(
        &mut self,
        batch: impl IntoIterator<Item = (Load, std::io::Result<Vec<Entry>>)>,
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
            let entries = children(&job.path);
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
        if app(cx).test {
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
        let owner = cx.entity_id();
        let a = state(cx);
        a.next_id += 1;
        let id = a.next_id;
        a.sessions.insert(
            id,
            TabEntry {
                owner,
                content: TabContent::Home,
                tree: Some(Box::new(tree)),
            },
        );
        self.nav.append_tab(id);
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
    // 每帧只同步当前标签的选中项。显式目录永远不跟随正文；自动根也只在文件离开时更换。
    pub fn sync_tree(&self, cx: &mut Cx) {
        let Some(id) = self.nav.reading() else { return };
        if !self.side || self.clean || !self.tree_visible(cx) {
            return;
        }
        let Some(path) = tab(cx, id).path() else {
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
        if self.nav.active != Some(id) || self.closing.is_some() {
            return;
        }
        let Some(tree) = tab_mut(cx, id).tree.as_mut() else {
            return;
        };
        let Some(row) = tree.rows.get(index) else {
            return;
        };
        let item = row.entry.clone();
        if item.link {
            self.notify(tr("暂不支持此文件类型或链接"), cx);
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
    fn tree_header(&self, id: TabId, tree: &Tree, cx: &Cx) -> Div {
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
        let mut heading = row().px(px(9.)).h(px(38.)).gap(px(2.)).flex_none();
        if !outside {
            heading = heading.child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .pl_1()
                    .child(icon("tree", 16.).text_color(t.accent))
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
                    .when(app(cx).test, |r| {
                        r.relative().child(self.probe_exact(smoke::TREE_LOCATE))
                    })
                    .when(outside, |r| {
                        r.flex_1()
                            .min_w_0()
                            .justify_start()
                            .pl_1()
                            .gap_1()
                            .text_size(ui_size(12.))
                            .text_color(t.accent)
                            .child(div().min_w_0().truncate().child(tr("定位当前文件")))
                    })
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let jobs = tab_mut(cx, id).tree.as_mut().unwrap().locate(&path);
                        request(id, jobs, cx);
                        cx.notify();
                    })),
            );
        }
        if let Some(anchor) = tree
            .anchor
            .as_ref()
            .filter(|a| file_key(a) != file_key(&tree.root))
            .cloned()
        {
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
        if !self.nav.home {
            heading = heading.child(self.button_in(
                anim::IconId("tree-close", "close", 0),
                tr("收起文件树"),
                Cmd::Tree,
                false,
                cx,
            ));
        }

        let parent = parent_dir(&tree.root).map(Path::to_owned);
        let up = row()
            .id("tree-up")
            .when(app(cx).test, |r| {
                r.relative().child(self.probe_exact(smoke::TREE_UP))
            })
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
        // 侧栏固定 268px。短路径尽量完整，长路径固定卷名和末级，省略号收纳所有中间级。
        let last = paths.len().saturating_sub(1);
        let folded = last > 2
            || (last == 2
                && paths
                    .iter()
                    .map(|p| {
                        name(p)
                            .chars()
                            .map(|c| if c.is_ascii() { 7 } else { 13 })
                            .sum::<usize>()
                    })
                    .sum::<usize>()
                    > 160);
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
            let hidden = folded && i != 0 && i != last;
            if i == 1 && folded {
                crumbs = crumbs.child(icon("next", 11.)).child(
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
                        .tooltip(|_, cx| cx.new(|_| Tip::text(tr("显示上层目录").into())).into())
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
            let label = name(path);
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
                crumbs = crumbs.child(crumb.when(i != last, |r| r.max_w(px(72.)).flex_none()));
            }
        }
        col()
            .flex_none()
            .child(heading)
            .child(crumbs)
            .when(folded && tree.ancestors_open, |r| r.child(menu))
    }
    pub fn tree_panel(&self, id: TabId, cx: &Cx) -> Div {
        let t = theme(cx);
        let width = if self.nav.home {
            anim::SIDE
        } else {
            self.chrome.drawer_width()
        };
        let mut panel = col()
            .w(px(width))
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .flex_none()
            .bg(t.surface)
            .border_r_1()
            .border_color(t.line);
        let Some(tree) = tab(cx, id).tree.as_ref() else {
            return panel;
        };
        let mut body = col()
            .w(px(anim::SIDE))
            .h_full()
            .min_h_0()
            .flex_none()
            .child(self.tree_header(id, tree, cx));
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
                range
                    .filter_map(|i| {
                        let visible = tree.rows.get(i)?;
                        let item = &visible.entry;
                        let active = tree.selected_at(i) || this.popup_at_tree(&item.path);
                        let expanded = item.dir && tree.branches.contains_key(&item.key);
                        let label = item.label.clone();
                        let symbol = if item.dir {
                            "open"
                        } else {
                            icons::path_icon(&item.path)
                        };
                        let supported = item.supported
                            || (!item.link && extensions::renderer(&item.path, cx).is_some());
                        Some(
                            div().h(px(ROW_HEIGHT)).px(px(6.)).child(
                                row()
                                    .id(("file-row", i))
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        Self::popup_row(
                                            overlays::context::Source::Tree(
                                                id, item.dir, item.link,
                                            ),
                                            item.path.clone(),
                                            None,
                                            cx,
                                        ),
                                    )
                                    .group("tree-row")
                                    .h(px(30.))
                                    .rounded_md()
                                    .pr_1()
                                    .pl(px(5. + 14. * visible.depth.min(8) as f32))
                                    .gap(px(6.))
                                    .text_size(ui_size(12.))
                                    .text_color(if active { t.accent } else { t.ink })
                                    .when(active, |r| {
                                        r.bg(t.soft).font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .when(!supported, |r| r.text_color(t.muted).opacity(0.65))
                                    .hover(move |s| s.bg(if active { t.soft } else { t.chrome }))
                                    .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                                    .child(if item.dir {
                                        div().child(
                                            icon(if expanded { "down" } else { "next" }, 12.)
                                                .text_color(t.muted),
                                        )
                                    } else {
                                        div().w(px(12.)).flex_none()
                                    })
                                    .child(icon(symbol, 16.).text_color(if active || item.dir {
                                        t.accent
                                    } else {
                                        t.muted
                                    }))
                                    .child(div().flex_1().min_w_0().truncate().child(label))
                                    .when(!item.link, |r| {
                                        r.cursor_pointer()
                                            .on_click(cx.listener(
                                                move |this, e: &gpui::ClickEvent, w, cx| {
                                                    this.pick_entry(
                                                        id,
                                                        i,
                                                        e.modifiers().control,
                                                        w,
                                                        cx,
                                                    )
                                                },
                                            ))
                                            .when(item.dir, |r| {
                                                let path = item.path.clone();
                                                r.child(
                                                    row()
                                                        .id(("file-root", i))
                                                        .when(i == 0 && app(cx).test, |r| {
                                                            r.relative().child(
                                                                this.probe_exact(smoke::TREE_ROOT),
                                                            )
                                                        })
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
                                                            cx.new(|_| {
                                                                Tip::text(tr("设为根目录").into())
                                                            })
                                                            .into()
                                                        })
                                                        .child(
                                                            icon("tree", 15.).text_color(t.accent),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, w, cx| {
                                                                cx.stop_propagation();
                                                                this.change_root(
                                                                    id,
                                                                    path.clone(),
                                                                    w,
                                                                    cx,
                                                                );
                                                            },
                                                        )),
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
                                                    .hover(move |s| {
                                                        s.text_color(t.accent).bg(t.elevated)
                                                    })
                                                    .active(move |s| s.bg(t.line))
                                                    .tooltip(|_, cx| {
                                                        cx.new(|_| {
                                                            Tip::action(tr(
                                                                "在新标签页打开|Ctrl+单击",
                                                            ))
                                                        })
                                                        .into()
                                                    })
                                                    .child(icon("plus", 14.).text_color(t.muted))
                                                    .on_click(cx.listener(
                                                        move |this, _, w, cx| {
                                                            cx.stop_propagation();
                                                            this.pick_entry(id, i, true, w, cx);
                                                        },
                                                    )),
                                            )
                                    }),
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
        body = body.child(list).child(
            div()
                .px_3()
                .py_2()
                .text_size(ui_size(12.))
                .text_color(t.muted)
                .child(tr("Ctrl + 单击或 ＋  在新标签打开")),
        );
        panel = panel.child(body);
        panel
    }
    pub fn folder_body(&self, id: TabId, cx: &Cx) -> Div {
        let t = theme(cx);
        let title = tab(cx, id).title();
        row()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(self.tree_panel(id, cx))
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

    // 以真实目录喂给同一条回填路径，测试可以精确控制完成顺序，不靠 sleep 模拟慢盘。
    fn finish(tree: &mut Tree, mut jobs: Vec<Load>) -> Vec<PathBuf> {
        let mut read = vec![];
        while let Some(job) = jobs.pop() {
            read.push(job.path.clone());
            let result = children(&job.path);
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
