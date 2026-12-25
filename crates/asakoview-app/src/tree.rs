//! 文件树属于标签，而不是全局文件管理器。只读一层，展开某一行才异步枚举下一级。
//! 异步结果跟随 TabEntry 的 owner，绝不能写回另一个标签或刷新后同名的文件夹。
use super::*;
use gpui::{ScrollStrategy, Stateful, uniform_list};
use std::{
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
};

pub const DRAWER: usize = 3;
type Cx<'a> = Context<'a, WorkspaceWindow>;
static NEXT: AtomicU64 = AtomicU64::new(1);
fn ticket() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Default)]
pub enum OpenAt {
    #[default]
    Normal,
    New,
    Replace(TabId, u64),
    TryText,
    Block(TabId, u64),
    As(TabId, DocumentKind),
}
impl OpenAt {
    // 连续点了几行，先前较慢的 PDF / 电子书不能抢回焦点，也不能替换新的文档。
    pub fn valid(self, view: &WorkspaceWindow, cx: &App) -> bool {
        match self {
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
    pub fn slot(self, view: &WorkspaceWindow, cx: &App) -> Option<TabId> {
        match self {
            Self::Normal | Self::TryText => view.current_home(cx),
            Self::New => None,
            Self::Replace(id, _) | Self::As(id, _) | Self::Block(id, _) => Some(id),
        }
    }
}

#[derive(Debug)]
struct Entry {
    path: PathBuf,
    label: String,
    depth: usize,
    dir: bool,
    link: bool,
    supported: bool,
    // None 表示折叠，Some 是展开时的请求编号；收起会使在途结果失效。
    expanded: Option<u64>,
}
pub struct Tree {
    pub(crate) root: PathBuf,
    serial: u64,
    request: u64,
    // 虚拟列表只遍历可见下标；筛选不丢弃展开状态，也不在滚动时重扫目录。
    show_all: bool,
    visible: Vec<usize>,
    rows: Vec<Entry>,
    message: Option<String>,
    scroll: gpui::UniformListScrollHandle,
    located: Option<PathBuf>,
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

fn children(root: &Path, depth: usize) -> std::io::Result<Vec<Entry>> {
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
                path,
                label,
                depth,
                dir,
                link,
                supported,
                expanded: None,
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
impl Tree {
    pub fn title(&self) -> String {
        name(&self.root)
    }
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            serial: ticket(),
            request: 0,
            visible: vec![],
            show_all: false,
            rows: vec![],
            message: Some(tr("正在读取…").into()),
            scroll: Default::default(),
            located: None,
        }
    }
    pub(crate) fn index_of(&self, path: &Path) -> Option<usize> {
        let key = file_key(path);
        self.rows
            .iter()
            .position(|entry| file_key(&entry.path) == key)
    }
    fn filter_rows(&mut self) {
        self.visible = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, e)| (self.show_all || e.supported).then_some(i))
            .collect();
        self.located = None;
    }
    fn locate(&mut self, path: &Path) {
        if self.located.as_deref() == Some(path) || self.rows.is_empty() {
            return;
        }
        if let Some(index) = self
            .index_of(path)
            .and_then(|i| self.visible.binary_search(&i).ok())
        {
            self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        }
        self.located = Some(path.to_owned());
    }
    fn collapse(&mut self, at: usize) {
        self.rows[at].expanded = None;
        let depth = self.rows[at].depth;
        let len = self.rows[at + 1..]
            .iter()
            .take_while(|e| e.depth > depth)
            .count();
        self.rows.drain(at + 1..at + 1 + len);
        self.filter_rows();
    }
    fn publish(&mut self, token: u64, result: std::io::Result<Vec<Entry>>) {
        let at = if token == self.serial {
            0
        } else if let Some(i) = self.rows.iter().position(|e| e.expanded == Some(token)) {
            i + 1
        } else {
            return;
        };
        self.message = None;
        let rows = match result {
            Ok(rows) if !rows.is_empty() => rows,
            Ok(_) => {
                self.message = Some(tr("文件夹为空").into());
                return;
            }
            Err(e) => {
                self.message = Some(trf!("无法读取：{e}", [e]));
                return;
            }
        };
        self.rows.splice(at..at, rows);
        self.filter_rows();
    }
}
fn request(id: TabId, path: PathBuf, depth: usize, token: u64, cx: &mut Cx) {
    let work = cx.background_spawn(async move { children(&path, depth) });
    cx.spawn(async move |_, cx| {
        let entries = work.await;
        cx.update(|cx| {
            let Some(entry) = state(cx).sessions.get_mut(&id) else {
                return;
            };
            let Some(tree) = entry.tree.as_mut() else {
                return;
            };
            tree.publish(token, entries);
            let owner = entry.owner;
            cx.notify(owner);
        });
    })
    .detach();
}
fn reset(id: TabId, root: PathBuf, cx: &mut Cx) {
    let mut tree = Tree::new(root.clone());
    tree.show_all = tab(cx, id).tree.as_ref().is_some_and(|t| t.show_all);
    let token = tree.serial;
    tab_mut(cx, id).tree = Some(Box::new(tree));
    request(id, root, 0, token, cx);
}
impl WorkspaceWindow {
    pub fn tree_button(&self, cx: &Cx) -> Stateful<Div> {
        self.button(
            "tree",
            tr("文件树|Ctrl+Shift+E"),
            Cmd::Tree,
            self.side && !self.clean && self.tree_visible(cx),
            cx,
        )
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
        if self.closing.is_some() || app(cx).backup_busy {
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
        let root = std::path::absolute(&root).unwrap_or(root);
        w.set_window_title(&format!("{}  —  AsakoView", name(&root)));
        reset(id, root, cx);
        cx.notify();
    }
    pub fn folder_home(&self, cx: &App) -> Option<TabId> {
        self.current_home(cx)
            .filter(|&id| tab(cx, id).tree.is_some())
    }
    // 仅在打开侧栏时准备当前目录。图片用方向键切换时只更新高亮，不重新枚举。
    pub fn sync_tree(&self, cx: &mut Cx) {
        let Some(id) = self.nav.reading() else { return };
        if !self.side || self.clean || !self.tree_visible(cx) {
            return;
        }
        let Some(path) = tab(cx, id).path() else {
            return;
        };
        let path = if path.is_absolute() {
            path
        } else {
            std::path::absolute(&path).unwrap_or(path)
        };
        let Some(parent) = path.parent() else { return };
        if tab(cx, id).tree.as_ref().is_none_or(|t| t.root != parent) {
            reset(id, parent.to_owned(), cx);
        }
        if let Some(t) = tab_mut(cx, id).tree.as_mut() {
            t.locate(&path);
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
        let Some(item) = tree.rows.get_mut(index) else {
            return;
        };
        if item.link {
            self.notify(tr("暂不支持此文件类型或链接"), cx);
            return;
        }
        let path = item.path.clone();
        if item.dir {
            if new {
                self.show_directory(path, true, w, cx);
                return;
            }
            tree.message = None;
            if item.expanded.is_some() {
                tree.collapse(index);
            } else {
                let depth = item.depth + 1;
                let token = ticket();
                item.expanded = Some(token);
                request(id, path, depth, token, cx);
            }
            cx.notify();
            return;
        }
        self.finish_block(cx);
        let target = if new {
            OpenAt::New
        } else {
            let serial = ticket();
            tab_mut(cx, id).tree.as_mut().unwrap().request = serial;
            if tab(cx, id)
                .path()
                .as_ref()
                .is_some_and(|p| file_key(p) == file_key(&path))
            {
                return;
            }
            OpenAt::Replace(id, serial)
        };
        self.load_at(vec![path], None, target, w, cx)
    }
    pub fn tree_panel(&self, id: TabId, cx: &Cx) -> Div {
        let t = theme(cx);
        let width = if self.nav.home {
            anim::SIDE
        } else {
            self.sidebar_width()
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
        let root = tree.root.clone();
        let mut heading = row()
            .px_3()
            .h(px(46.))
            .gap_2()
            .flex_none()
            .child(icon("tree", 16.).text_color(t.accent))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tree.title()),
            )
            .child(
                row()
                    .id("tree-all")
                    .size(px(24.))
                    .rounded_md()
                    .justify_center()
                    .cursor_pointer()
                    .when(tree.show_all, |r| r.bg(t.soft).text_color(t.accent))
                    .hover(move |s| s.bg(t.chrome))
                    .child(icon("eye", 16.))
                    .tooltip(|_, cx| cx.new(|_| Tip::text(tr("显示所有文件").into())).into())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if let Some(tree) = tab_mut(cx, id).tree.as_mut() {
                            tree.show_all = !tree.show_all;
                            tree.filter_rows();
                            cx.notify();
                        }
                    })),
            )
            .child(
                row()
                    .id("tree-refresh")
                    .size(px(24.))
                    .rounded_md()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(t.chrome))
                    .child(icon("refresh", 15.))
                    .tooltip(|_, cx| cx.new(|_| Tip::text(tr("刷新文件树").into())).into())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        reset(id, root.clone(), cx);
                        cx.notify();
                    })),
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
        let mut body = col()
            .w(px(anim::SIDE))
            .h_full()
            .min_h_0()
            .flex_none()
            .child(heading);
        if let Some(message) = tree.message.clone() {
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
            tree.visible.len(),
            cx.processor(move |_, range: Range<usize>, _, cx| {
                let tree = tab(cx, id).tree.as_ref().unwrap();
                range
                    .filter_map(|i| {
                        let i = *tree.visible.get(i)?;
                        let item = tree.rows.get(i)?;
                        let active = tree.located.as_ref() == Some(&item.path);
                        let label = item.label.clone();
                        let symbol = if item.dir {
                            "open"
                        } else {
                            icons::path_icon(&item.path)
                        };
                        let supported = item.supported;
                        Some(
                            div().h(px(32.)).px(px(6.)).child(
                                row()
                                    .id(("file-row", i))
                                    .h(px(30.))
                                    .rounded_md()
                                    .pr_1()
                                    .pl(px(5. + 14. * item.depth.min(8) as f32))
                                    .gap(px(6.))
                                    .text_size(ui_size(12.))
                                    .text_color(if active { t.accent } else { t.ink })
                                    .when(active, |r| {
                                        r.bg(t.soft).font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .when(!supported, |r| r.text_color(t.muted).opacity(0.65))
                                    .hover(move |s| s.bg(if active { t.soft } else { t.chrome }))
                                    .child(if item.dir {
                                        div().child(
                                            icon(
                                                if item.expanded.is_some() {
                                                    "down"
                                                } else {
                                                    "next"
                                                },
                                                12.,
                                            )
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
                                                    .tooltip(|_, cx| {
                                                        cx.new(|_| {
                                                            Tip::action(tr(
                                                                "在新标签页打开|Ctrl+单击",
                                                            ))
                                                        })
                                                        .into()
                                                    })
                                                    .child(icon("plus", 14.))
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
    fn folders_are_lazy_and_late_children_are_ignored() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("章节");
        std::fs::create_dir(&dir)?;
        for name in ["图10.png", "图2.png", "文件.zzz", "章节/正文.md"] {
            std::fs::write(tmp.path().join(name), "")?;
        }
        let mut t = Tree::new(tmp.path().to_owned());
        t.publish(t.serial, children(tmp.path(), 0));
        assert_eq!(
            t.rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(),
            ["章节", "图2.png", "图10.png", "文件.zzz"]
        );
        assert_eq!(t.visible, [0, 1, 2]);
        t.show_all = true;
        t.filter_rows();
        assert_eq!(t.visible, [0, 1, 2, 3]);
        assert!(!t.rows[3].supported);
        let token = ticket();
        t.rows[0].expanded = Some(token);
        t.publish(token, children(&dir, 1));
        assert_eq!(t.rows[1].depth, 1);
        t.collapse(0);
        t.publish(token, children(&dir, 1));
        assert_eq!(t.rows.len(), 4);
        Ok(())
    }
}
