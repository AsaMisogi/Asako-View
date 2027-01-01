//! 所有面板都是同一遮罩上的兄弟节点。弹出时冻结命令树与目标；
//! 各级只持当前选中项、滚动位置和父项锚点，父菜单不会被子菜单替换。
use super::*;
use asakoview_plugin::Anchor;
use config::workbench::Surface;
use extensions::slots::Target;
#[path = "catalog.rs"]
pub(crate) mod catalog;
use catalog::Build;
type Pos = Point<Pixels>;
type BoxPx = Bounds<Pixels>;
const HOVER: u64 = 120;
const LEAVE: u64 = 220;
const GUARD: u64 = 300;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Source {
    #[default]
    Canvas,
    Toolbar,
    WindowBar,
    Home,
    Tab(TabId),
    Recent,
    Tree(TabId, bool, bool),
    Favorite,
    Workspace,
    Batch,
}

#[derive(Default, Clone)]
struct CapturedTarget {
    source: Source,
    plugin: Target,
    path: Option<PathBuf>,
    output: Option<PathBuf>,
    document: Option<TabId>,
    // 本地收放只可命中打开菜单时的挂载；报错、重载、关签后不转为全局命令。
    bars_owner: Option<usize>,
}
impl CapturedTarget {
    fn capture(
        v: &WorkspaceWindow,
        source: Source,
        path: Option<PathBuf>,
        output: Option<PathBuf>,
        cx: &App,
    ) -> Self {
        let document = v.nav.reading();
        let id = match source {
            Source::Tab(id) => Some(id),
            Source::Canvas | Source::Toolbar => document,
            _ => None,
        };
        Self {
            source,
            plugin: Target::capture(id, path.clone(), cx),
            path,
            output,
            document,
            bars_owner: v.view_bars(cx).map(|(serial, _)| serial),
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Action {
    Ground(GroundTarget, config::PictureGround),
    Format(text_view::formatting::Target, text_view::formatting::Choice),
    NewGroup,
    Assign(Option<tabbar::model::GroupId>),
    Command(Cmd),
    Group,
    Slot(Anchor, Cmd),
    Reveal,
    CopyPath,
    Rename,
    Output,
    Open(bool),
    Directory,
    Root,
    Forget,
    Tear,
    Merge,
    Close,
    CloseOthers(i8),
    Notes,
    Colors,
    RecentGroup,
    RecentFile(usize),
    Customize(Surface),
    Syntax,
    RefreshTree,
    RemoveMember,
    Favorite,
    ReloadView,
    Editor(&'static str),
    Selection(&'static str, u64, u64),
}
#[derive(Clone)]
struct Row {
    // 弹出时冻结视图身份，短名不反查译文，也不随焦点切栏改变。
    picture: bool,
    custom: bool,
    label: String,
    glyph: &'static str,
    key: &'static str,
    action: Action,
    bucket: u8,
    on: bool,
    children: Vec<Row>,
}
impl Row {
    // 顶栏与右键快捷行共用短名；改过的标题优先，提示保留全名和快捷键。
    fn short(&self) -> Option<&str> {
        use picture::Tool;
        if self.custom {
            return Some(&self.label);
        }
        Some(match self.action {
            Action::Command(Cmd::ExportText) => tr("导出"),
            Action::Command(Cmd::Tree) => tr("文件树"),
            Action::Command(Cmd::Side) => tr("侧边栏"),
            Action::Command(Cmd::Open) => tr("打开"),
            Action::Command(Cmd::PictureTool(Tool::Sort)) => tr("排序"),
            Action::Command(Cmd::PictureTool(Tool::Ground)) => tr("背景"),
            Action::Command(Cmd::PictureTool(Tool::Slides)) => tr("幻灯"),
            Action::Command(Cmd::PictureTool(Tool::Details)) => tr("信息"),
            Action::Command(Cmd::PictureTool(Tool::Left)) => tr("左旋"),
            Action::Command(Cmd::Rotate) => tr("右旋"),
            Action::Command(Cmd::PictureTool(Tool::FlipX)) => tr("水平翻转"),
            Action::Command(Cmd::PictureTool(Tool::FlipY)) => tr("垂直翻转"),
            Action::Command(Cmd::PictureEdit) => tr("编辑"),
            Action::Command(Cmd::Fit(false)) => tr("适页"),
            Action::Command(Cmd::Fit(true)) => tr("适宽"),
            Action::Command(Cmd::Minimap) if self.picture => tr("小地图"),
            Action::Command(Cmd::Minimap | Cmd::Drawer(1)) => tr("缩略图"),
            Action::Command(Cmd::Hud(_)) if self.picture => tr("缩略图条"),
            Action::Command(Cmd::Hud(_)) => tr("底栏"),
            Action::Command(Cmd::SaveText(false) | Cmd::SavePdf(false)) => tr("保存"),
            Action::Command(Cmd::Hand(true)) => tr("抓手"),
            Action::Command(Cmd::Hand(false)) => tr("选字"),
            Action::Command(Cmd::Pen) => tr("画笔"),
            Action::Command(Cmd::Search) => tr("查找"),
            Action::Command(Cmd::ThemeMenu) => tr("主题"),
            Action::Command(Cmd::ViewMenu) => tr("布局"),
            Action::Command(Cmd::PdfEdit) => tr("编辑"),
            Action::Command(Cmd::Wrap) => tr("换行"),
            Action::Command(Cmd::LineNumbers) => tr("行号"),
            Action::Command(Cmd::Font(-1)) => "A−",
            Action::Command(Cmd::Font(1)) => "A+",
            Action::Command(Cmd::Undo(false)) => tr("撤销"),
            Action::Command(Cmd::Undo(true)) => tr("重做"),
            Action::Command(Cmd::PaperMenu) => tr("纸面"),
            Action::Command(Cmd::StackPanes) => tr("上下"),
            Action::Command(Cmd::LinkPanes) => tr("同步"),
            Action::Command(Cmd::Mark(annotations::Annotate::Underline)) => tr("下划线"),
            Action::Command(Cmd::Mark(annotations::Annotate::Note(None))) | Action::Notes => {
                tr("备注")
            }
            Action::Command(Cmd::SvgPreview) => "SVG",
            Action::Colors => tr("高亮"),
            Action::Syntax => tr("语法"),
            Action::Command(Cmd::Borderless) => tr("无边框"),
            Action::Command(Cmd::Topmost) => tr("置顶"),
            Action::Command(Cmd::LockWindow) => tr("锁定"),
            Action::Command(Cmd::Split(_)) => tr("分栏"),
            Action::Command(Cmd::Go) => tr("跳页"),
            Action::Command(Cmd::Order(_)) => tr("页序"),
            Action::Command(Cmd::Layout(PageLayoutMode::Double)) => tr("双页"),
            Action::Command(Cmd::Layout(PageLayoutMode::Single)) => tr("单页"),
            _ => return None,
        })
    }
    /// 工具栏图标提示可说下一步动作；折叠到“更多”后仍用菜单的正向标签。
    fn toolbar_hint(&self) -> &str {
        if self.custom {
            return &self.label;
        }
        match self.action {
            Action::Command(Cmd::Toolbar(_)) if self.on => tr("隐藏顶部工具栏"),
            Action::Command(Cmd::Hud(_)) if self.on => tr("隐藏底部阅读栏"),
            Action::Command(Cmd::LockWindow) if self.on => tr("解除固定"),
            Action::Command(Cmd::Topmost) if self.on => tr("取消置顶"),
            Action::Command(Cmd::ImmersiveFullscreen) if self.on => tr("退出沉浸全屏"),
            Action::Command(Cmd::Borderless) if self.on => tr("退出无边框"),
            Action::Command(Cmd::Split(_)) if self.on => tr("退出分栏"),
            Action::Command(Cmd::StackPanes) if self.on => tr("左右分栏"),
            Action::Command(Cmd::Minimap) => match (self.picture, self.on) {
                (true, true) => tr("隐藏定位小窗"),
                (true, false) => tr("显示定位小窗"),
                (false, true) => tr("切回常规滚动条"),
                (false, false) => tr("显示右侧缩略图条"),
            },
            Action::Command(Cmd::SelectionBar) => {
                if self.on {
                    tr("关闭划词悬浮工具条")
                } else {
                    tr("开启划词悬浮工具条")
                }
            }
            _ => &self.label,
        }
    }
    fn group(&self) -> bool {
        self.action == Action::RecentGroup || !self.children.is_empty()
    }
    fn recent_rows(paths: &[PathBuf], q: &str) -> Vec<Row> {
        search_input::recent(paths, q, false)
            .into_iter()
            .map(|i| {
                Self::simple(
                    search_input::recent_label(&paths[i], q),
                    "file",
                    Action::RecentFile(i),
                )
            })
            .collect()
    }
    fn dropdown(&self) -> bool {
        self.group()
            || matches!(
                self.action,
                Action::Syntax
                    | Action::Command(
                        Cmd::ThemeMenu
                            | Cmd::ViewMenu
                            | Cmd::PictureTool(
                                picture::Tool::Sort
                                    | picture::Tool::Ground
                                    | picture::Tool::Slides
                                    | picture::Tool::Sampling
                            )
                    )
            )
    }
    fn is_more(&self) -> bool {
        self.action == Action::Group && !self.custom && self.label == tr("更多")
    }
    fn toolbar_text(&self, surface: Surface, compact: bool) -> Option<&str> {
        use Surface::*;
        if self.is_more() || self.mode_tool() {
            return None;
        }
        if self.custom
            || matches!(
                self.action,
                Action::Group | Action::RecentGroup | Action::Editor("save_as" | "export" | "run")
            )
        {
            return Some(&self.label);
        }
        // 与 1.3.3 一样，状态和模式用文字胶囊，紧邻的快捷动作保留图标和完整提示。
        match surface {
            PictureToolbar | GalleryToolbar => match self.action {
                Action::Command(Cmd::PictureTool(picture::Tool::Sort)) => Some(&self.label),
                Action::Command(Cmd::PictureTool(picture::Tool::Sampling)) if !compact => {
                    Some(&self.label)
                }
                Action::Command(Cmd::Layout(_)) => self.short(),
                Action::Command(Cmd::CoverPage) => Some(tr("首页独立成页")),
                // Order 携带的是下一次切换的方向，胶囊显示当前方向。
                Action::Command(Cmd::Order(SpreadOrder::RightToLeft)) => Some(tr("左 → 右")),
                Action::Command(Cmd::Order(SpreadOrder::LeftToRight)) => Some(tr("右 → 左")),
                Action::Command(Cmd::PictureEdit) => Some(if compact {
                    tr("编辑")
                } else {
                    tr("编辑与导出")
                }),
                _ => None,
            },
            PdfToolbar | TextToolbar | OfficeToolbar | EbookToolbar | PresentationToolbar => {
                match self.action {
                    Action::Command(Cmd::PaperMenu) => self.short(),
                    Action::Command(Cmd::SwitchBook) if !compact => Some(&self.label),
                    Action::Command(Cmd::ViewMenu) => Some(if compact {
                        tr("布局")
                    } else {
                        tr("页面布局")
                    }),
                    Action::Syntax
                    | Action::Notes
                    | Action::Command(
                        Cmd::PdfEdit
                        | Cmd::Font(_)
                        | Cmd::Search
                        | Cmd::SvgPreview
                        | Cmd::ExportText,
                    ) => self.short(),
                    Action::Command(Cmd::SavePdf(_) | Cmd::SaveText(_)) if !compact => self.short(),
                    _ => None,
                }
            }
            _ => self.short(),
        }
    }
    fn mode_tool(&self) -> bool {
        matches!(self.action, Action::Command(Cmd::Hand(_) | Cmd::Pen))
    }
    fn text_only(&self, surface: Surface) -> bool {
        matches!(self.action, Action::Command(Cmd::Font(_)))
            || matches!(surface, Surface::PictureToolbar | Surface::GalleryToolbar)
                && matches!(
                    self.action,
                    Action::Command(
                        Cmd::Order(_) | Cmd::CoverPage | Cmd::PictureTool(picture::Tool::Sort)
                    )
                )
    }
    fn toolbar_span(&self, surface: Surface, compact: bool, scale: f32) -> f32 {
        let Some(text) = self.toolbar_text(surface, compact) else {
            return if compact { 29. } else { 33. };
        };
        let label: f32 = text
            .chars()
            .map(|c| if c.is_ascii() { 7.5 } else { 13. })
            .sum();
        let padding = if self.text_only(surface) { 16. } else { 35. };
        padding + label.min(156.) * scale + if self.dropdown() { 14. } else { 0. }
    }
    fn simple(label: impl Into<String>, glyph: &'static str, action: Action) -> Self {
        Self {
            picture: false,
            custom: false,
            label: label.into(),
            glyph,
            key: "",
            bucket: 0,
            on: false,
            action,
            children: vec![],
        }
    }
}
#[derive(Default, Clone, Copy, PartialEq)]
enum LevelKind {
    #[default]
    Commands,
    Recent,
}
#[derive(Default)]
struct Level {
    kind: LevelKind,
    items: Vec<Row>,
    selected: Option<usize>,
    anchor: Option<usize>,
    scroll: gpui::ScrollHandle,
    bounds: BoxPx,
    lines: Vec<usize>,
    left: bool,
}
impl Level {
    fn new(items: Vec<Row>, anchor: Option<usize>, keyboard: bool) -> Self {
        Self {
            kind: if matches!(items.first().map(|r| r.action), Some(Action::RecentFile(_))) {
                LevelKind::Recent
            } else {
                LevelKind::Commands
            },
            items,
            anchor,
            selected: keyboard.then_some(0),
            ..Default::default()
        }
    }
    fn select(&mut self, key: &str) {
        let n = self.items.len();
        if n == 0 {
            return;
        }
        let i = match (self.selected, key) {
            (Some(i), "up") => (i + n - 1) % n,
            (None, "up") => n - 1,
            (Some(i), _) => (i + 1) % n,
            _ => 0,
        };
        self.selected = Some(i);
        if let Some(line) = self.lines.get(i) {
            self.scroll.scroll_to_item(*line);
        }
    }
}
#[derive(Default)]
pub(crate) struct MenuSession {
    epoch: u64,
    origin: Pos,
    target: CapturedTarget,
    chain: Vec<Level>,
    focus_depth: usize,
    pointer: Option<Pos>,
    keyboard: bool,
    intent: Option<(usize, Option<usize>)>,
    timer: Option<gpui::Task<()>>,
    status: bool,
    guard: Option<(Pos, Instant)>,
    recent: Vec<PathBuf>,
    trigger: Option<BoxPx>,
}
impl MenuSession {
    pub(crate) fn has_recent(&self) -> bool {
        self.chain
            .last()
            .is_some_and(|l| l.kind == LevelKind::Recent)
    }
    pub(crate) fn filter_recent(&mut self, q: &str) {
        if !self.has_recent() {
            return;
        }
        self.cancel();
        self.guard = None;
        self.epoch = self.epoch.wrapping_add(1);
        self.focus_depth = self.chain.len() - 1;
        let l = self.chain.last_mut().unwrap();
        l.items = Row::recent_rows(&self.recent, q);
        l.selected = (!l.items.is_empty()).then_some(0);
        l.lines.clear();
        l.scroll.set_offset(Default::default());
    }
    pub(crate) fn status(&mut self) {
        self.status = true;
    }
    pub(crate) fn path(&self) -> Option<&Path> {
        self.target.path.as_deref()
    }
    pub(super) fn parent(&self) -> Modal {
        match self.target.source {
            Source::Favorite => Modal::Favorites,
            Source::Workspace => Modal::Workspaces,
            _ => Modal::None,
        }
    }
    fn cancel(&mut self) {
        self.timer = None;
        self.intent = None;
    }
    fn enter(&mut self, depth: usize, index: usize, keyboard: bool) {
        self.cancel();
        let Some(level) = self.chain.get_mut(depth) else {
            return;
        };
        let Some(item) = level.items.get(index) else {
            return;
        };
        level.selected = Some(index);
        let children = if item.action == Action::RecentGroup {
            Row::recent_rows(&self.recent, "")
        } else {
            item.children.clone()
        };
        self.chain.truncate(depth + 1);
        self.focus_depth = depth;
        if !children.is_empty() {
            self.chain.push(Level::new(children, Some(index), keyboard));
            self.focus_depth += 1;
        }
    }
    fn back(&mut self) -> bool {
        self.cancel();
        if self.chain.len() < 2 {
            return false;
        }
        self.chain.pop();
        self.focus_depth = self.chain.len() - 1;
        true
    }
}
/// 用到子面板近边的插值判断三角形；同一顶点最长只保护 300ms，
// 签名方向随左右翻转自动镜像，不因每个 move 刷新期限。
fn corridor(start: Pos, p: Pos, child: BoxPx, left: bool, elapsed: Duration) -> bool {
    let edge = if left { child.right() } else { child.left() };
    if elapsed >= Duration::from_millis(GUARD) || (edge - start.x).abs() < px(1.) {
        return false;
    }
    let k = (p.x - start.x) / (edge - start.x);
    (0.0..=1.0).contains(&k)
        && p.y >= start.y + (child.top() - start.y) * k - px(10.)
        && p.y <= start.y + (child.bottom() - start.y) * k + px(10.)
}
fn place(
    origin: Pos,
    screen: gpui::Size<Pixels>,
    dims: gpui::Size<Pixels>,
    parent: Option<(BoxPx, bool)>,
) -> (BoxPx, bool) {
    let pad = px(6.);
    let width = dims.width.min((screen.width - pad * 2.).max(px(1.)));
    let height = dims.height.min((screen.height - pad * 2.).max(px(1.)));
    let (x, left) = if let Some((b, prefer_left)) = parent {
        let l = b.left() - width - px(3.);
        let r = b.right() + px(3.);
        let left = if l >= pad && prefer_left {
            true
        } else if r + width <= screen.width - pad {
            false
        } else {
            l >= pad || b.left() > screen.width - b.right()
        };
        (if left { l } else { r }, left)
    } else {
        (origin.x, false)
    };
    (
        Bounds::new(
            point(
                x.min(screen.width - width - pad).max(pad),
                origin.y.min(screen.height - height - pad).max(pad),
            ),
            size(width, height),
        ),
        left,
    )
}
impl WorkspaceWindow {
    pub(crate) fn show_popup(
        &mut self,
        source: Source,
        pos: Pos,
        path: Option<PathBuf>,
        output: Option<PathBuf>,
        cx: &mut Cx,
    ) {
        let target = CapturedTarget::capture(self, source, path, output, cx);
        let recent = if matches!(source, Source::Home | Source::Toolbar) && self.nav.home {
            app(cx).config.recent_files.clone()
        } else {
            vec![]
        };
        self.searches.reset(SearchTarget::Recent);
        self.popup = MenuSession {
            recent,
            origin: pos,
            epoch: self.popup.epoch.wrapping_add(1),
            target,
            ..Default::default()
        };
        self.modal = match source {
            Source::Recent => Modal::Recent(pos),
            Source::Tab(id) => Modal::Tab(id, pos.x.into(), pos.y.into()),
            _ => Modal::Bars(pos),
        };
        cx.stop_propagation();
        cx.notify();
    }
    pub(crate) fn popup_row(
        source: Source,
        path: PathBuf,
        output: Option<PathBuf>,
        cx: &Cx,
    ) -> impl Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + use<> {
        let view = cx.weak_entity();
        move |e, _, cx| {
            let _ = view.update(cx, |this, cx| {
                this.show_popup(source, e.position, Some(path.clone()), output.clone(), cx)
            });
        }
    }

    pub(crate) fn popup_at_tree(&self, path: &Path) -> bool {
        matches!(self.modal, Modal::Bars(_))
            && matches!(self.popup.target.source, Source::Tree(..))
            && self.popup.path() == Some(path)
    }
    #[cfg(all(test, windows))]
    pub(crate) fn test_popup_rail_count(&self) -> usize {
        self.popup
            .chain
            .iter()
            .flat_map(|level| &level.items)
            .filter(|r| r.action == Action::Command(Cmd::Minimap))
            .count()
    }
    #[cfg(all(test, windows))]
    pub(crate) fn test_reopen_hud(&mut self, w: &mut Window, cx: &mut Cx) {
        self.ensure_menu(w, cx);
        let row = self.popup.chain[0]
            .items
            .iter()
            .find(|r| matches!(r.action, Action::Command(Cmd::Hud(_))))
            .expect("菜单中的底部阅读栏");
        assert!(!row.on);
        self.invoke_popup(row.action, w, cx);
    }
    #[cfg(all(test, windows))]
    pub(crate) fn test_toolbar_menu(&mut self, w: &mut Window, cx: &mut Cx) {
        self.ensure_menu(w, cx);
        fn find(rows: &[Row]) -> Option<&Row> {
            rows.iter().find_map(|r| {
                if matches!(r.action, Action::Command(Cmd::Toolbar(_))) {
                    Some(r)
                } else {
                    find(&r.children)
                }
            })
        }
        let row = find(&self.popup.chain[0].items).expect("菜单中的顶部工具栏");
        assert!(!row.on);
        self.invoke_popup(row.action, w, cx);
    }
    #[cfg(feature = "smoke")]
    pub(crate) fn smoke_view_bars_menu(&mut self, w: &mut Window, cx: &mut Cx) {
        // 经过实际菜单模板和命令分发，而不是直接调用 BarsToggle 伪造一次右键。
        let target =
            CapturedTarget::capture(self, Source::Toolbar, self.toolbar_path(cx), None, cx);
        let rows = Build {
            view: self,
            surface: Surface::ToolbarMenu,
            target: &target,
            w: Some(w),
            cx,
        }
        .rows();
        let row = rows
            .iter()
            .find(|r| r.action == Action::Command(Cmd::BarsToggle))
            .expect("扩展工具栏未提供本地收放");
        assert_eq!(
            row.label,
            if self.bars_collapsed(cx) {
                tr("展开工具栏与底栏")
            } else {
                tr("收起工具栏与底栏")
            }
        );
        self.popup.target = target;
        self.invoke_popup(row.action, w, cx);
    }
    #[cfg(feature = "smoke")]
    pub(crate) fn menu_depth(&self) -> usize {
        self.popup.chain.len()
    }
    #[cfg(feature = "smoke")]
    pub(crate) fn popup_valid(&self) -> bool {
        let Some(root) = self.popup.chain.first() else {
            return false;
        };
        root.items.iter().any(|r| r.action == Action::Reveal)
            && (self.popup.target.output.is_none()
                || root.items.iter().any(|r| r.action == Action::Output))
    }
    pub(crate) fn close_popup(&mut self, cx: &mut Cx) {
        self.modal = self.popup.parent();
        self.popup = MenuSession {
            epoch: self.popup.epoch.wrapping_add(1),
            ..Default::default()
        };
        cx.notify();
    }
    fn invoke_popup(&mut self, action: Action, w: &mut Window, cx: &mut Cx) {
        if app(cx).blocked() || self.closing.is_some() {
            return;
        }
        let target = &self.popup.target;
        let source = target.source;
        if matches!(action, Action::Command(Cmd::BarsToggle | Cmd::Toolbar(_)))
            && target.bars_owner != self.view_bars(cx).map(|(serial, _)| serial)
        {
            return self.close_popup(cx);
        }
        if matches!(source, Source::Canvas | Source::Toolbar | Source::Batch)
            && target.document != self.nav.reading()
            || matches!(source,Source::Tab(id) if !self.nav.tabs.contains(&id))
            || matches!(source,Source::Tree(id,..) if self.nav.active!=Some(id))
        {
            return self.close_popup(cx);
        }
        self.popup.cancel();
        match action {
            Action::Ground(target, ground) => {
                let Some(id) = self.nav.reading() else {
                    return self.close_popup(cx);
                };
                self.close_popup(cx);
                if let config::PictureGround::Paper(key) = ground
                    && app(cx).config.paper(key).is_none()
                {
                    return self.notify(tr("找不到此纸面预设，暂用默认显示。"), cx);
                }
                match target {
                    GroundTarget::Picture
                        if self.supports(Cmd::PictureTool(picture::Tool::Ground), cx) =>
                    {
                        set_pref_leaf(cx, "pictures.ground", ground);
                        app(cx).save();
                        cx.refresh_windows();
                    }
                    GroundTarget::Vector => {
                        if let Some(s) = tab_mut(cx, id).text_mut()
                            && s.mode == ViewMode::Reading
                            && s.file.borrow().rich == RichViewKind::Svg
                        {
                            s.vector.ground = Some(ground);
                        }
                    }
                    GroundTarget::Viewer => text_view::media::set_viewer_ground(id, ground, cx),
                    _ => {}
                }
                return;
            }
            Action::Slot(anchor, cmd) => {
                let target = self.popup.target.plugin.clone();
                self.close_popup(cx);
                if let Some(entry) = target.entries(anchor, cx).iter().find(|e| e.cmd == cmd) {
                    target.execute(entry, self, w, cx);
                }
                return;
            }
            Action::Command(cmd) => {
                // 只有菜单的「显示」才代表手动展开。设置里的策略命令仍可单独隐藏栏，
                // 不得抹掉折叠记忆。两层都隐藏时一次解除；若策略已允许，则不写策略。
                if let Cmd::Hud(policy) = cmd
                    && let Some(id) = self.folded_hud(cx)
                {
                    self.close_popup(cx);
                    if !prefs(cx).hud.visible(self.clean) {
                        self.act(Cmd::Hud(policy), w, cx);
                    }
                    self.reopen_hud(id, cx);
                    return;
                }
                if let Cmd::Toolbar(policy) = cmd
                    && self.document_toolbar_folded(cx)
                    && !prefs(cx).toolbar.visible(self.clean && !self.nav.home)
                    && policy.visible(self.clean && !self.nav.home)
                {
                    self.set_toolbar_folded(false, cx);
                }
                // act 先取旧模态；提前 close 会使 action_hit 退回左图。
                if cmd == Cmd::ThemeMenu {
                    self.theme_anchor
                        .set(Bounds::new(self.popup.origin, size(px(1.), px(1.))));
                }
                if cmd == Cmd::ViewMenu {
                    self.view_anchor
                        .set(Bounds::new(self.popup.origin, size(px(1.), px(1.))));
                }
                // 工具栏下拉不沿用上一次右键留下的双页命中。
                if source == Source::WindowBar && cmd == Cmd::WorkspaceMenu {
                    self.tab_ui.workspace_fallback = self.popup.origin.x;
                }
                if matches!(source, Source::Toolbar | Source::WindowBar) {
                    self.close_popup(cx);
                }
                self.act(cmd, w, cx);
                return;
            }
            _ => {}
        }
        let path = self.popup.target.path.take();
        let output = self.popup.target.output.take();
        let old = self.modal;
        let recent = std::mem::take(&mut self.popup.recent);
        self.close_popup(cx);
        match (action, source) {
            (Action::Format(target, choice), Source::Canvas) => {
                self.format_markdown(target, choice, w, cx)
            }
            (Action::RecentFile(i), _) => {
                if let Some(path) = recent.get(i) {
                    self.open_files(vec![path.clone()], false, w, cx);
                }
            }
            (Action::Customize(surface), _) => self.act(Cmd::Workbench(surface), w, cx),
            (Action::Syntax, _) => {
                self.finish_block(cx);
                self.modal = Modal::Syntax(None);
                w.focus(&self.focus, cx);
            }
            (Action::RefreshTree, Source::Tree(id, ..)) => self.refresh_tree_item(id, cx),
            (Action::Favorite, _) => {
                if let Some(path) = path {
                    self.save_favorite_path(path, cx);
                }
            }
            (Action::RemoveMember, Source::Workspace) => {
                if let Some(path) = path {
                    self.remove_member(&path, cx);
                }
            }
            (Action::RemoveMember, Source::Favorite) => {
                if let Some(path) = path {
                    self.remove_saved_path(&path, cx);
                }
            }
            (Action::ReloadView, _) => self.reload_current_view(w, cx),
            (Action::Selection(key, rev, epoch), Source::Canvas) => {
                if let Some(id) = self.nav.reading()
                    && tab(cx, id)
                        .picture()
                        .is_some_and(|p| p.editor.selection_valid(rev, epoch))
                {
                    self.editor_command(id, key, None, w, cx);
                }
            }
            (Action::Editor(key), _) => {
                if let Some(id) = self.nav.reading() {
                    self.editor_command(
                        id,
                        key,
                        if source == Source::Batch {
                            path.as_deref()
                        } else {
                            None
                        },
                        w,
                        cx,
                    );
                }
            }
            (Action::Reveal, _) => {
                if let Some(path) = path {
                    cx.reveal_path(&path);
                }
            }
            (Action::Output, _) => {
                if let Some(path) = output {
                    cx.reveal_path(&path);
                }
            }
            (Action::Rename, _) => {
                if let Some(path) = path {
                    self.start_rename(path, None, w, cx);
                }
            }
            (Action::CopyPath, _) => {
                if let Some(path) = path {
                    state(cx).next_copy();
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                        path.display().to_string(),
                    ));
                    self.notify(tr("已复制文件路径"), cx);
                }
            }
            (Action::Directory, _) => {
                if let Some(dir) = path {
                    cx.open_with_system(&dir);
                }
            }
            (Action::Root, Source::Tree(id, ..)) => {
                if let Some(dir) = path
                    && self.nav.active == Some(id)
                {
                    self.change_root(id, dir, w, cx);
                }
            }
            (Action::Open(new), _) => {
                if let Some(path) = path {
                    match source {
                        Source::Favorite => self.open_favorite(path, w, cx),
                        Source::Workspace => self.open_member(path, cx),
                        Source::Tree(id, ..) => self.pick_path(id, &path, new, w, cx),
                        _ => self.open_files(vec![path], new, w, cx),
                    }
                }
            }
            (Action::Forget, _) => {
                if let Some(path) = path {
                    self.recent_target = path;
                    self.forget_recent(false, cx);
                }
            }
            (Action::Notes, _) => {
                if let Some(id) = self.nav.reading() {
                    self.toggle_notes(id, cx);
                }
            }
            (_, Source::Tab(id)) if self.nav.tabs.contains(&id) => match action {
                Action::NewGroup => {
                    let g = self.nav.new_group(id);
                    self.reveal = true;
                    self.edit_group(g, self.popup.origin, w, cx);
                }
                Action::Assign(group) => {
                    if group.is_none_or(|g| self.nav.groups.group(g).is_some()) {
                        self.nav.assign(id, group);
                        self.reveal = true;
                        cx.notify();
                    }
                }
                Action::Tear => {
                    if let Modal::Tab(_, x, y) = old {
                        self.tear(id, point(px(x), px(y + 55.)), w, cx);
                    }
                }
                Action::Merge => {
                    if let Some(dest) = self.merge_destination(id, w, cx) {
                        self.merge_tab(dest, w, cx);
                    }
                }
                Action::Close => self.remove(id, false, w, cx),
                Action::CloseOthers(direction) => {
                    // 右键可以作用于非焦点栏，不能误关另一栏的文件。
                    let local = self.tabs_for(id);
                    let current = local.iter().position(|&t| t == id).unwrap();
                    let tabs = local
                        .iter()
                        .enumerate()
                        .filter_map(|(i, &t)| {
                            (t != id
                                && match direction {
                                    -1 => i < current,
                                    1 => i > current,
                                    _ => true,
                                })
                            .then_some(t)
                        })
                        .collect();
                    self.close_plan(save::Target::Tabs(tabs), w, cx);
                }
                _ => {}
            },
            _ => {}
        }
    }

    pub(crate) fn popup_key(&mut self, key: &str, w: &mut Window, cx: &mut Cx) -> bool {
        if !matches!(
            self.modal,
            Modal::Bars(_) | Modal::Recent(_) | Modal::Tab(..)
        ) {
            return false;
        }
        if !matches!(key, "escape" | "left" | "right" | "enter" | "up" | "down") {
            return false;
        }
        self.ensure_menu(w, cx);
        let m = &mut self.popup;
        m.cancel();
        m.keyboard = true;
        m.pointer = Some(w.mouse_position());
        m.guard = None;
        let d = m.focus_depth;
        let level = &mut m.chain[d];
        match key {
            "escape" => self.close_popup(cx),
            "left" => {
                if !m.back() {
                    self.close_popup(cx);
                }
            }
            "down" | "up" => level.select(key),
            "enter" | "right" => {
                let index = level.selected.unwrap_or(0);
                if let Some(row) = level.items.get(index) {
                    if row.group() {
                        m.enter(d, index, true);
                    } else if key == "enter" {
                        let action = row.action;
                        self.invoke_popup(action, w, cx);
                    }
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }
    fn window_menu(&self, cx: &App) -> Vec<Row> {
        use Cmd::*;
        let mut rows = Vec::new();
        for &cmd in &self.title_metrics.overflow {
            let (label, glyph, key) = match cmd {
                Desk => (
                    if self.desk_returns(cx) {
                        tr("返回阅读|Alt+Home")
                    } else {
                        tr("回到主页|Alt+Home")
                    },
                    "home",
                    "Alt+Home",
                ),
                WorkspaceMenu => (tr("切换工作区"), "workspace", ""),
                ToggleVerticalTabs => (tr("垂直标签页"), "pair", "Ctrl+Shift+,"),
                NewHome => (tr("新建标签页"), "plus", "Ctrl+T"),
                AllTabs => (tr("全部标签与整理"), "down", ""),
                Favorites => (tr("收藏夹"), "star", "Ctrl+D"),
                FoldExtensions => (
                    if self.launcher_span(cx) > 0. {
                        tr("收起扩展栏 · 右键管理")
                    } else {
                        tr("展开扩展栏 · 右键管理")
                    },
                    "puzzle",
                    "",
                ),
                Settings => (tr("设置"), "settings", "Ctrl+,"),
                ImmersiveFullscreen => (tr("沉浸全屏"), "fullscreen", "Ctrl+Shift+F11"),
                BarsToggle => (
                    if self.bars_collapsed(cx) {
                        tr("展开工具栏与底栏")
                    } else {
                        tr("收起工具栏与底栏")
                    },
                    "bars",
                    "Ctrl+Shift+B",
                ),
                _ => continue,
            };
            let mut r = Row::simple(
                label.split('|').next().unwrap(),
                glyph,
                Action::Command(cmd),
            );
            r.key = key;
            rows.push(r);
        }
        if let Some(split) = &self.split
            && self.title_metrics.slots < tabbar::TitleMetrics::SPLIT_MIN
        {
            for (glyph, label, cmd) in split.title_commands() {
                let mut row = Row::simple(label, glyph, Action::Command(cmd));
                row.on = cmd == LinkPanes && split.linked;
                rows.push(row);
            }
        }
        rows.push(Row::simple(
            tr("自定义顶部窗口栏…"),
            "settings",
            Action::Customize(Surface::WindowBar),
        ));
        let mut more = Row::simple(tr("更多"), "more", Action::Group);
        let mut settings = Row::simple(tr("设置"), "settings", Action::Command(Settings));
        settings.key = "Ctrl+,";
        more.children.push(settings);
        more.children.push(Row::simple(
            tr("插件与 Mod"),
            "puzzle",
            Action::Command(Mods),
        ));
        rows.push(more);
        rows
    }
    fn ensure_menu(&mut self, w: &Window, cx: &Cx) {
        if !self.popup.chain.is_empty() {
            return;
        }
        let target = &self.popup.target;
        let surface = self.surface_for(target.source, cx);
        let build = Build {
            view: self,
            surface,
            target,
            w: Some(w),
            cx,
        };
        let items = if target.source == Source::WindowBar {
            self.window_menu(cx)
        } else if target.source == Source::Canvas
            && !self.popup.status
            && let Some(p) = target.document.and_then(|id| tab(cx, id).picture())
            && let Some((epoch, rows)) = p.editor.selection_menu(self.popup.origin)
        {
            let rev = p.editor.revision();
            rows.into_iter()
                .map(|(label, glyph, key)| {
                    Row::simple(label, glyph, Action::Selection(key, rev, epoch))
                })
                .collect()
        } else if self.popup.status {
            build.slots(Anchor::StatusTrailing)
        } else {
            build.rows()
        };
        self.popup.chain.push(Level::new(items, None, false));
    }
    /// 只有目标发生变化才排一个定时器。悬停、键盘和鼠标按下都能撤销旧意图。
    fn menu_intent(&mut self, depth: usize, index: Option<usize>, delay: u64, cx: &mut Cx) {
        let m = &mut self.popup;
        let intent = (depth, index);
        if m.intent == Some(intent) {
            return;
        }
        m.intent = Some(intent);
        let epoch = m.epoch;
        m.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
            let _ = this.update(cx, |v, cx| {
                let m = &mut v.popup;
                if m.epoch != epoch || m.intent != Some(intent) || m.keyboard {
                    return;
                }
                if let Some(i) = index {
                    m.enter(depth, i, false);
                } else {
                    m.chain.truncate(1);
                    m.focus_depth = 0;
                    m.chain[0].selected = None;
                    m.intent = None;
                }
                cx.notify();
            });
        }));
    }
    pub(super) fn menu_motion(&mut self, p: Pos, hit: Option<(usize, usize)>, cx: &mut Cx) {
        let m = &mut self.popup;
        if m.chain.is_empty() || m.pointer == Some(p) {
            return;
        }
        m.pointer = Some(p);
        m.keyboard = false;
        let Some((depth, i)) = hit else {
            if m.trigger.is_some_and(|b| b.contains(&p))
                || m.chain.iter().any(|l| l.bounds.contains(&p))
            {
                m.cancel();
                return;
            }
            self.menu_intent(0, None, LEAVE, cx);
            return;
        };
        let Some(level) = m.chain.get(depth) else {
            return;
        };
        let Some(item) = level.items.get(i) else {
            return;
        };
        let child = m.chain.get(depth + 1);
        let now = Instant::now();
        if child.is_some_and(|c| c.anchor == Some(i)) {
            m.cancel();
            m.guard = Some((p, now));
            return;
        }
        let group = item.group();
        if let Some(c) = child
            && let Some((start, at)) = m.guard
            && corridor(start, p, c.bounds, c.left, now - at)
        {
            let remaining = GUARD.saturating_sub((now - at).as_millis() as u64);
            self.menu_intent(depth, Some(i), remaining, cx);
            return;
        }
        if level.selected == Some(i) && m.intent == Some((depth, Some(i))) {
            return;
        }
        if child.is_none() && level.selected == Some(i) && m.intent.is_none() && !group {
            return;
        }
        m.cancel();
        m.guard = group.then_some((p, now));
        m.chain.truncate(depth + 1);
        m.focus_depth = depth;
        m.chain[depth].selected = Some(i);
        if group {
            self.menu_intent(depth, Some(i), HOVER, cx);
        }
        cx.notify();
    }

    pub(super) fn context_menu(&mut self, w: &Window, cx: &Cx) -> Div {
        self.ensure_menu(w, cx);
        let t = theme(cx);
        let mut root = div().absolute().inset_0();
        let scale = prefs(cx).ui_font_scale.max(1.);
        let height = 26. * scale;
        let mut origin = self.popup.origin;
        let mut parent = None;
        let epoch = self.popup.epoch;
        for depth in 0..self.popup.chain.len() {
            let l = &mut self.popup.chain[depth];
            let mut lines: Vec<Vec<usize>> = Vec::new();
            let mut last = None;
            let mut offsets = Vec::new();
            let recent = l.kind == LevelKind::Recent;
            let header = if recent { 36. } else { 0. };
            let mut total = if recent && l.items.is_empty() {
                height
            } else {
                0.
            };
            l.lines.clear();
            // 变换和窗口快捷行按四等分，能容下“水平翻转”而不拆行。
            let mut cells = 0;
            // 横排热区仍逐个占据键盘序号，ScrollHandle 则按真实行号滚动。
            for (i, r) in l.items.iter().enumerate() {
                let compact = matches!(r.bucket, 2..=4 | 6 | 10 | 11 | 13)
                    && !r.group()
                    && r.short().is_some();
                let cost = if compact { 1 } else { 5 };
                if last != Some(r.bucket) || cells + cost > 4 {
                    cells = 0;
                    let gap = if last.is_some() && last != Some(r.bucket) {
                        4.
                    } else {
                        0.
                    };
                    let h = if compact { 38. * scale } else { height };
                    total += gap;
                    offsets.push((total, gap, h));
                    lines.push(vec![]);
                    total += h;
                }
                cells += cost;
                last = Some(r.bucket);
                l.lines.push(lines.len() - 1);
                lines.last_mut().unwrap().push(i);
            }
            // 长菜单滚动显示，不能为了塞进窗口向上反盖自己的触发按钮。
            let max_height = if depth == 0 && self.popup.trigger.is_some() {
                (w.viewport_size().height - origin.y - px(6.)).max(px(1.))
            } else {
                w.viewport_size().height
            };
            let (b, left) = place(
                origin,
                w.viewport_size(),
                size(px(288. * scale), px(total + header + 14.).min(max_height)),
                parent,
            );
            l.bounds = b;
            l.left = left;
            parent = Some((b, left));
            let level = &self.popup.chain[depth];
            if let Some(i) = self.popup.chain.get(depth + 1).and_then(|c| c.anchor) {
                origin.y =
                    (b.top() + px(header + offsets[level.lines[i]].0) + level.scroll.offset().y)
                        .clamp(b.top(), (b.bottom() - px(height)).max(b.top()));
            }
            let mut content = col()
                .id(("context-options", depth))
                .w_full()
                .min_h_0()
                .flex_1()
                .overflow_y_scroll()
                .track_scroll(&level.scroll);
            if recent && lines.is_empty() {
                content = content.child(search_input::empty(t));
            }
            for (n, line) in lines.iter().enumerate() {
                let compact = line.len() > 1;
                let (_, gap, height) = offsets[n];
                let mut strip = row().flex_none().w_full().h(px(height)).gap(px(2.));
                for &i in line {
                    let r = &level.items[i];
                    let selected = level.selected == Some(i);
                    let group = r.group();
                    let label = r.label.clone();
                    let swatch = r.swatch(cx);
                    let hint = if let Some(p) = &swatch {
                        format!("{}   #{:06X}", label, paper::packed(p.paper_color))
                    } else if r.key.is_empty() {
                        label.clone()
                    } else {
                        format!("{}   {}", label, keymap::hint(r.key))
                    };
                    let mut entry = row()
                        .id(("menu-cell", i))
                        .flex_1()
                        .min_w_0()
                        .h(px(height))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(t.soft).text_color(t.accent))
                        .when(r.on && !selected, |d| {
                            d.text_color(t.accent)
                                .when(compact, |d| d.bg(mix(t.elevated, t.soft, 0.65)))
                        })
                        .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                        .when(compact, |d| d.justify_center())
                        .when(!compact, |d| d.px(px(9.)).gap(px(9.)))
                        .when(compact, |d| d.flex_col().gap(px(1.)))
                        .child(if let Some(p) = swatch {
                            paper::dot(&p, t)
                        } else {
                            icon(r.glyph, 16.).text_color(if selected || r.on {
                                t.accent
                            } else {
                                t.muted
                            })
                        })
                        .when(compact, |d| {
                            d.when_some(r.short(), |d, label| {
                                d.child(
                                    div()
                                        .max_w_full()
                                        .truncate()
                                        .text_size(ui_size(11.5))
                                        .child(label.to_owned()),
                                )
                            })
                        })
                        .when(r.action == Action::Command(Cmd::FoldExtensions), |d| {
                            d.on_mouse_down(
                                MouseButton::Right,
                                cx.listener(|v, _, w, cx| {
                                    cx.stop_propagation();
                                    v.invoke_popup(Action::Command(Cmd::Mods), w, cx);
                                }),
                            )
                        })
                        .tooltip(move |_, cx| cx.new(|_| Tip::text(hint.clone())).into())
                        .on_mouse_move(cx.listener(move |v, e: &gpui::MouseMoveEvent, _, cx| {
                            if v.popup.epoch == epoch {
                                v.menu_motion(e.position, Some((depth, i)), cx);
                            }
                        }))
                        .on_click(cx.listener(move |v, _, w, cx| {
                            if v.popup.epoch != epoch {
                                return;
                            }
                            if group {
                                v.popup.enter(depth, i, false);
                                cx.notify();
                            } else if let Some(r) =
                                v.popup.chain.get(depth).and_then(|l| l.items.get(i))
                            {
                                v.invoke_popup(r.action, w, cx);
                            }
                        }));
                    if !compact {
                        let q = if recent {
                            self.searches.query(SearchTarget::Recent)
                        } else {
                            ""
                        };
                        entry = entry.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(search_input::highlighted(label, q, t)),
                        );
                        if r.action == Action::Colors {
                            entry = entry.child(annotations::swatches(self, cx));
                        } else if group {
                            entry = entry.child(
                                icon(
                                    if self
                                        .popup
                                        .chain
                                        .get(depth + 1)
                                        .is_some_and(|c| c.left && c.anchor == Some(i))
                                    {
                                        "prev"
                                    } else {
                                        "next"
                                    },
                                    14.,
                                )
                                .text_color(t.muted),
                            );
                        } else if r.on {
                            entry = entry.child(icon("check", 14.).text_color(t.accent));
                        } else {
                            entry = entry.child(
                                mono(cx)
                                    .text_size(ui_size(12.))
                                    .text_color(t.muted)
                                    .child(keymap::hint(r.key)),
                            );
                        }
                    }
                    #[cfg(feature = "smoke")]
                    if app(cx).isolated() {
                        let probe = match r.action {
                            Action::Command(Cmd::Hud(_)) => Some(smoke::MENU_HUD),
                            Action::Command(Cmd::FindSelection) => Some(smoke::MENU_FIND),
                            Action::Merge => Some(smoke::MERGE_TAB),
                            Action::Group => Some(smoke::MORE),
                            Action::Forget => Some(smoke::REMOVE_RECENT),
                            Action::NewGroup => Some(smoke::NEW_GROUP),
                            Action::Reveal => Some(smoke::MENU_REVEAL),
                            _ => None,
                        };
                        entry =
                            entry.when_some(probe, |d, k| d.relative().child(self.probe_exact(k)));
                    }
                    #[cfg(feature = "smoke")]
                    if app(cx).isolated() {
                        entry = self.mark_tool_path(entry, r);
                    }
                    strip = strip.child(entry);
                }
                content = content.child(
                    col()
                        .flex_none()
                        .w_full()
                        .h(px(height + gap))
                        .when(gap > 0., |d| {
                            d.child(divider(t).mx_2().mt(px(1.)).mb(px(2.)))
                        })
                        .child(strip),
                );
            }
            root = root.child(
                panel(t)
                    .absolute()
                    .left(b.left())
                    .top(b.top())
                    .w(b.size.width)
                    .h(b.size.height)
                    .p(px(6.))
                    .occlude()
                    .when(recent, |r| {
                        r.child(
                            row()
                                .flex_none()
                                .h(px(header))
                                .child(self.search_box(SearchTarget::Recent, cx)),
                        )
                    })
                    .child(content)
                    .map(smoke_ui!(app(cx).isolated() && depth == 0, |d| {
                        d.child(self.probe_exact(smoke::MENU_PANEL))
                    })),
            );
        }
        root
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flip_clamp_and_protect_diagonals() {
        let p = point(px(769.), px(585.));
        let screen = size(px(800.), px(600.));
        let (root, _) = place(p, screen, size(px(288.), px(360.)), None);
        let (child, left) = place(p, screen, size(px(288.), px(940.)), Some((root, false)));
        assert!(
            left && child.right() < root.left()
                && child.bottom() <= screen.height
                && child.top() >= px(0.)
        );
        let a = root.center();
        let b = point(a.x - px(90.), a.y - px(60.));
        assert!(corridor(a, b, child, left, Duration::from_millis(201)));
        assert!(!corridor(a, b, child, left, Duration::from_millis(300)));
        assert!(!corridor(
            a,
            point(a.x + px(10.), a.y),
            child,
            left,
            Duration::ZERO
        ));
    }
    #[test]
    fn keyboard_retains_parent_and_target() {
        let mut m = MenuSession::default();
        let mut group = Row::simple("g", "more", Action::Group);
        group
            .children
            .push(Row::simple("copy", "copy", Action::CopyPath));
        m.target.source = Source::Tab(31);
        m.chain.push(Level::new(vec![group], None, false));
        m.chain[0].select("up");
        m.enter(0, 0, true);
        assert_eq!(m.focus_depth, 1);
        assert_eq!(m.chain[1].selected, Some(0));
        assert!(m.back() && !m.back());
        assert_eq!(m.chain[0].selected, Some(0));
        assert_eq!(m.target.source, Source::Tab(31));
    }
}

// 只在右侧动作前留一个弹性空白。原来的两块 flex 各分一半剩余宽度，
// 标注等上下文按钮消失时会把刚点过的胶囊推向窗口中央。
fn right_start(items: &[Row], surface: Surface) -> usize {
    let picture = matches!(surface, Surface::PictureToolbar | Surface::GalleryToolbar);
    items
        .iter()
        .rposition(|r| !(matches!(r.bucket, 0 | 6 | 12) || picture && r.bucket == 7))
        .map_or(0, |i| i + 1)
}

fn picture_pair(items: &[Row]) -> Option<usize> {
    items.windows(2).position(|pair| {
        matches!((pair[0].action, pair[1].action),
        (Action::Command(Cmd::Layout(a)), Action::Command(Cmd::Layout(b))) if a != b)
    })
}

struct ToolGroup {
    rows: Vec<Row>,
    span: f32,
    widths: Option<[f32; 2]>,
    divider: bool,
    right: bool,
}

impl ToolGroup {
    fn matches(&self, other: &Self) -> bool {
        self.rows
            .iter()
            .map(|r| r.action)
            .eq(other.rows.iter().map(|r| r.action))
    }
    // 外层只裁剪槽位，文字与图标一直按终态尺寸排版。退场副本无点击、菜单或快捷入口。
    fn wrap(&self, child: impl IntoElement, alpha: f32, live: bool, t: Theme) -> Div {
        let mut slot = row().relative().flex_none().h(px(40.));
        if self.divider {
            slot = slot.child(div().mx(px(5.)).w(px(1.)).h(px(18.)).flex_none().bg(t.line));
        }
        slot.child(child)
            .when(alpha < 1., |d| {
                d.w(px((self.span + if self.divider { 11. } else { 0. }) * alpha))
                    .overflow_hidden()
                    .opacity(alpha)
            })
            .when(!live, |d| d.child(div().absolute().inset_0().occlude()))
    }
}

/// 只保留同一标签最近两种模式的可见按钮描述，不缓存 GPUI 元素和事件闭包。
/// 共有按钮只绘制一次；反向连点沿同一条 segment 轨道折返，不重播首帧。
#[derive(Default)]
pub(crate) struct ToolbarTransition {
    sides: [Vec<ToolGroup>; 2],
}
impl ToolbarTransition {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    fn sample(
        &mut self,
        groups: Vec<ToolGroup>,
        second: bool,
        phase: f32,
    ) -> Vec<(&ToolGroup, f32, bool)> {
        let side = usize::from(second);
        let alpha = if second { phase } else { 1. - phase };
        // 每帧仅搬入新描述并借用两侧条目，不深拷贝“更多”里的菜单树。
        self.sides[side] = groups;
        let groups = &self.sides[side];
        let old = &self.sides[1 - side];
        let mut result = vec![];
        if alpha == 1. || old.is_empty() {
            result.extend(groups.iter().map(|g| (g, 1., true)));
        } else {
            // 菜单顺序在模式间保持不变。按下一个共有动作合并，保留退场组原来的位置。
            let mut i = 0;
            for group in groups {
                if let Some(next) = old[i..].iter().position(|g| g.matches(group)) {
                    result.extend(old[i..i + next].iter().map(|g| (g, 1. - alpha, false)));
                    result.push((group, 1., true));
                    i += next + 1;
                } else {
                    result.push((group, alpha, true));
                }
            }
            result.extend(old[i..].iter().map(|g| (g, 1. - alpha, false)));
        }
        result
    }
}

// 工具栏按实际像素做一次前缀装箱，只有尾项确实放不下时才为溢出按钮留位。
// 触发器记录最终绘制矩形，不从鼠标当前位置倒推菜单锚点。
fn fit_count(costs: &[f32], available: f32, pinned: std::ops::Range<usize>) -> usize {
    if costs.iter().sum::<f32>() <= available {
        return costs.len();
    }
    let mut room = available - 34. - costs[pinned.clone()].iter().sum::<f32>();
    costs[..pinned.start]
        .iter()
        .take_while(|&&cost| {
            room -= cost;
            room >= 0.
        })
        .count()
}
impl WorkspaceWindow {
    // 跟随自定义菜单布局验证真实可点击入口，含预算溢出后多出来的一级。
    #[cfg(feature = "smoke")]
    fn mark_tool_path(&self, mut button: gpui::Stateful<Div>, r: &Row) -> gpui::Stateful<Div> {
        fn leads(r: &Row, cmd: Cmd) -> bool {
            r.action == Action::Command(cmd) || r.children.iter().any(|c| leads(c, cmd))
        }
        for (cmd, k) in [
            (Cmd::ViewMenu, smoke::VIEW_PATH),
            (Cmd::ThemeMenu, smoke::THEME_PATH),
        ] {
            if leads(r, cmd) {
                button = button.relative().child(self.probe_exact(k));
            }
        }
        button
    }
    #[cfg(all(test, windows))]
    pub(crate) fn test_recent_tools(&mut self, cx: &mut Cx) {
        self.trigger_tools(
            Bounds::new(point(px(100.), px(100.)), size(px(80.), px(30.))),
            vec![],
            true,
            cx,
        );
    }
    #[cfg(all(test, windows))]
    pub(crate) fn test_zoom_tools(&self, mode: Cmd, cx: &Cx) {
        let target =
            CapturedTarget::capture(self, Source::Toolbar, self.toolbar_path(cx), None, cx);
        let rows = Build {
            view: self,
            target: &target,
            surface: self.doc_surface(true, cx),
            w: None,
            cx,
        }
        .rows();
        for cmd in [Cmd::Fit(true), Cmd::Fit(false), Cmd::Zoom(1.)] {
            let r = rows
                .iter()
                .find(|r| r.action == Action::Command(cmd))
                .expect("缺少文本缩放按钮");
            assert_eq!(r.on, mode == cmd);
        }
    }
    fn trigger_tools(&mut self, anchor: BoxPx, rows: Vec<Row>, recent: bool, cx: &mut Cx) {
        if matches!(self.modal, Modal::Bars(_)) && self.popup.trigger == Some(anchor) {
            return self.close_popup(cx);
        }
        if self.modal != Modal::None || self.drag.is_some() {
            return;
        }
        let path = self.toolbar_path(cx);
        self.show_popup(
            Source::Toolbar,
            point(anchor.left(), anchor.bottom() + px(3.)),
            path,
            None,
            cx,
        );
        let rows = if recent {
            Row::recent_rows(&self.popup.recent, "")
        } else {
            rows
        };
        self.popup.trigger = Some(anchor);
        self.popup.chain.push(Level::new(rows, None, false));
    }
    pub(crate) fn toolbar_path(&self, cx: &App) -> Option<PathBuf> {
        let id = self.nav.active?;
        if self.nav.reading().is_none() && !matches!(&tab(cx, id).content, TabContent::Extension(_))
        {
            return None;
        }
        tab(cx, id).path()
    }
    fn mode_tools(&self, start: usize, tools: &[Row], cx: &Cx) -> Div {
        let t = theme(cx);
        let mut pill = row()
            .relative()
            .flex_none()
            .p(px(2.))
            .bg(t.chrome)
            .rounded(px(11.));
        let mut slider = None;
        if let Some(active) = tools.iter().position(|r| r.on) {
            // 将语义轨道投到自定义菜单的真实槽序，反向排列也能自然滑动。
            let has_select = self.supports(Cmd::Hand(false), cx);
            let pos = |cmd| {
                tools
                    .iter()
                    .position(|r| r.action == Action::Command(cmd))
                    .unwrap_or(active) as f32
            };
            let phase = self.ui.mode.value();
            let (from, to, k) = if has_select && phase <= 1. {
                (pos(Cmd::Hand(false)), pos(Cmd::Hand(true)), phase)
            } else {
                (
                    pos(Cmd::Hand(true)),
                    pos(Cmd::Pen),
                    phase - f32::from(has_select),
                )
            };
            let offset = from + (to - from) * k;
            slider = Some(offset);
            pill = pill.child(
                div()
                    .absolute()
                    .top(px(2.))
                    .left(px(2. + 30. * offset))
                    .h(px(28.))
                    .w(px(30.))
                    .bg(t.elevated)
                    .border_1()
                    .border_color(t.line)
                    .rounded(px(9.))
                    .shadow_sm(),
            );
        }
        for (i, r) in tools.iter().enumerate() {
            let Action::Command(cmd) = r.action else {
                unreachable!()
            };
            let hint = r.label.clone();
            let key = r.key;
            pill = pill.child(
                row()
                    .id(("work-mode-tool", start * 3 + i))
                    .w(px(30.))
                    .h(px(28.))
                    .justify_center()
                    .rounded(px(9.))
                    .cursor_pointer()
                    .when(!r.on, |b| b.hover(move |d| d.bg(t.soft)))
                    .active(move |d| d.bg(mix(t.soft, t.accent, 0.08)))
                    .child(icon(r.glyph, 16.).text_color(mix(
                        t.ink,
                        t.accent,
                        slider.map_or(0., |x| (1. - (x - i as f32).abs()).max(0.)),
                    )))
                    .tooltip(move |_, cx| cx.new(|_| Tip::shortcut(hint.clone(), key)).into())
                    .on_click(cx.listener(move |v, _, w, cx| v.act(cmd, w, cx))),
            );
        }
        pill
    }
    pub(crate) fn workbench_tools(&self, width: f32, cx: &Cx) -> Div {
        self.build_tools(width, None, cx)
    }
    pub(crate) fn build_tools(&self, width: f32, window: Option<&Window>, cx: &Cx) -> Div {
        let surface = self.doc_surface(true, cx);
        let path = self.toolbar_path(cx);
        let target = CapturedTarget::capture(self, Source::Toolbar, path, None, cx);
        let build = Build {
            view: self,
            target: &target,
            surface,
            w: None,
            cx,
        };
        let mut items = build.rows();
        if surface == Surface::HomeToolbar && window.is_none()
            || window.is_some() && self.app_fullscreen()
        {
            // 单行主页的标题栏、沉浸工具栏的固定尾键已经提供全屏入口。只过滤本帧副本。
            items.retain(|r| r.action != Action::Command(Cmd::ImmersiveFullscreen));
        }
        let scale = prefs(cx).ui_font_scale.max(1.);
        // 尾键属于容器而非用户的节点树，先留位再排“更多”，不改变菜单序号。
        let tail = window.is_some()
            && !matches!(
                surface,
                Surface::HomeToolbar | Surface::EditorToolbar | Surface::BatchToolbar
            );
        // 先扣除固定键；收起键关闭后不留下占位，全屏退出和格式恢复仍各算各的。
        let mut page = tail.then(|| self.toolbar_page(width, cx)).flatten();
        let mut reopen = target
            .document
            .filter(|&id| tail && self.format_reopen(id, cx));
        let mut width = width
            - if tail {
                self.toolbar_tail_width(cx)
            } else {
                0.
            }
            - page.map_or(0., |p| p.width + 6.);
        let compact = width / scale < 820.;
        // 默认右轨放在「更多」后，但原有装箱器要求「更多」是最后一项。
        // 先取出这一个可编排按钮；放不下时只放回溢出菜单，不额外复制一份入口。
        let mut rail = if catalog::default_rail(prefs(cx), surface)
            && items
                .last()
                .is_some_and(|r| r.action == Action::Command(Cmd::Minimap))
        {
            items.pop()
        } else {
            None
        };
        if let Some(r) = &rail {
            let span = r.toolbar_span(surface, compact, scale);
            if width - span >= 156. * scale {
                width -= span;
            } else {
                if !items.last().is_some_and(Row::is_more) {
                    items.push(Row::simple(tr("更多"), "more", Action::Group));
                }
                items
                    .last_mut()
                    .unwrap()
                    .children
                    .push(rail.take().unwrap());
            }
        }
        let picture = matches!(surface, Surface::PictureToolbar | Surface::GalleryToolbar);
        let editor = surface == Surface::EditorToolbar;
        let read_only = picture
            && target
                .document
                .is_some_and(|id| tab(cx, id).picture().is_some_and(|p| p.online()));
        let badge = if read_only && width >= 520. * scale {
            if width >= 900. * scale {
                Some((tr("在线图集 · 只读"), 145. * scale))
            } else {
                Some((tr("只读"), 86. * scale))
            }
        } else {
            None
        };
        // 保存/编辑 PDF 在提取文字时不可用，默认放到胶囊之后，保持左端锚点不变。
        // 只移动默认前缀，用户手动重排、隐藏、分组的菜单不改写。
        if !prefs(cx).workbench.surfaces.contains_key(&surface)
            && let Some(mode) = items
                .iter()
                .position(|r| r.action == Action::Command(Cmd::Mode))
            && let Some(save) = items[..mode]
                .iter()
                .position(|r| matches!(r.action, Action::Command(Cmd::SavePdf(_) | Cmd::PdfEdit)))
        {
            items[save..=mode].rotate_right(1);
        }
        let right = right_start(&items, surface);
        // 仅配对相邻的单双页；被自定义分开、隐藏或移入下拉菜单的指令仍按原路径工作。
        let pair = picture.then(|| picture_pair(&items)).flatten();
        let mut widths = None;
        if let (Some(w), Some(id)) = (window, target.document) {
            if let Some(i) = pair {
                widths = Some(Self::mode_widths(
                    [items[i].short().unwrap(), items[i + 1].short().unwrap()],
                    w,
                    cx,
                ));
            } else if items.iter().any(|r| r.action == Action::Command(Cmd::Mode)) {
                widths = Some(Self::mode_widths(tab(cx, id).mode_labels(), w, cx));
            }
        }
        let mut last = None;
        let costs = items
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let gap = last.is_some() && last != Some(r.bucket);
                last = Some(r.bucket);
                let span = if let Some([a, b]) = widths
                    && (r.action == Action::Command(Cmd::Mode) || pair == Some(i))
                {
                    a + b + 6.
                } else if pair.is_some_and(|p| i == p + 1) {
                    0.
                } else if r.mode_tool() {
                    32.
                } else {
                    r.toolbar_span(surface, compact, scale)
                };
                span + if gap { 11. } else { 0. }
            })
            .collect::<Vec<_>>();
        // 为两区之间留一小段净空。窄窗优先保留编辑与导出，不让它最先掉进“更多”。
        let available = width - 16. - if picture { 20. } else { 0. } - badge.map_or(0., |(_, w)| w);
        let more = items.last().is_some_and(Row::is_more);
        let end = items.len() - usize::from(more);
        let pinned = if picture {
            right
        } else {
            items
                .iter()
                .position(|r| r.action == Action::Command(Cmd::ViewMenu))
                .unwrap_or(end)
        };
        // 两种模式都先预留到胶囊末端（含“更多”），否则切回页面时右边多出的
        // 固定按钮可能挤掉刚刚点过的胶囊。自定义顺序仍以实际可见前缀为准。
        let core = pair.map(|i| i + 1).or_else(|| {
            items
                .iter()
                .position(|r| r.action == Action::Command(Cmd::Mode))
        });
        let reserve = core
            .filter(|&i| i < pinned)
            .map_or(76., |i| costs[..=i].iter().sum::<f32>() + 34.);
        let boundary =
            if pinned < end && costs[pinned..end].iter().sum::<f32>() + reserve <= available {
                pinned
            } else if end > 0
                && items[end - 1].action == Action::Command(Cmd::ImmersiveFullscreen)
                && available >= reserve + costs[end - 1]
            {
                end - 1
            } else {
                end
            };
        let mut n = fit_count(&costs, available, boundary..end);
        if let Some(start) = pair
            && n == start + 1
        {
            n = start;
        }
        if editor {
            // 两个输出入口在最前，窄窗也不把它们移动到溢出菜单。
            n = n.max(
                items
                    .iter()
                    .take_while(|r| matches!(r.action, Action::Editor("save_as" | "export")))
                    .count(),
            );
        }
        if n < items.len() {
            let mut overflow = if more {
                items.pop().unwrap()
            } else {
                Row::simple(tr("更多"), "more", Action::Group)
            };
            overflow.children.splice(0..0, items.drain(n..boundary));
            items.push(overflow);
        }
        let t = theme(cx);
        let mut bar = row()
            .w_full()
            .h(px(42.))
            .flex_none()
            .px(px(8.))
            .whitespace_nowrap()
            .bg(t.surface)
            .border_b_1()
            .border_color(t.line)
            .on_mouse_down(MouseButton::Right, cx.listener(Self::toolbar_menu))
            .when_some(badge, |bar, (name, width)| {
                bar.child(
                    row()
                        .flex_none()
                        .max_w(px(width))
                        .mr_1()
                        .px_2()
                        .h(px(26.))
                        .rounded_full()
                        .bg(t.chrome)
                        .text_color(t.muted)
                        .text_size(ui_size(12.))
                        .child(div().min_w_0().truncate().child(name)),
                )
            });
        let right = right_start(&items, surface);
        let pair = picture.then(|| picture_pair(&items)).flatten();
        let mut last = None;
        let mut groups = vec![];
        let mut items = items.into_iter().enumerate().peekable();
        while let Some((i, r)) = items.next() {
            let divider = i != right && !r.is_more() && last.is_some_and(|prev| prev != r.bucket);
            last = Some(r.bucket);
            let mut span = r.toolbar_span(surface, compact, scale);
            let tools = r.mode_tool();
            let mode = r.action == Action::Command(Cmd::Mode) || pair == Some(i);
            let mut rows = vec![r];
            if pair == Some(i) {
                rows.push(items.next().unwrap().1);
            }
            if tools {
                while items.peek().is_some_and(|(_, next)| next.mode_tool()) {
                    rows.push(items.next().unwrap().1);
                }
                span = rows.len() as f32 * 30. + 4.;
            }
            let measured = widths.filter(|_| mode);
            if let Some([a, b]) = measured {
                span = a + b + 6.;
            }
            groups.push(ToolGroup {
                rows,
                span,
                widths: measured,
                divider,
                right: i >= right,
            });
        }
        let docked = rail.is_some();
        if let Some(r) = rail {
            groups.push(ToolGroup {
                span: r.toolbar_span(surface, compact, scale),
                rows: vec![r],
                widths: None,
                divider: false,
                right: true,
            });
        }
        let mut motion = self.ui.toolbar.borrow_mut();
        let groups = if window.is_some()
            && let Some(id) = target.document
        {
            let entry = tab(cx, id);
            let second = entry.picture().map_or_else(
                || entry.mode() == ViewMode::Source,
                |p| p.spread.mode == PageLayoutMode::Double,
            );
            motion.sample(groups, second, self.ui.segment.value())
        } else {
            groups.iter().map(|g| (g, 1., true)).collect()
        };
        // 左组结束时插入一次。过渡期有退场副本，用 take 保证即使没有右组，
        // 末尾补留白也不会重复挂载页码或 IME 端点。
        let mut before_space = |bar: Div| {
            bar.when_some(page.take(), |b, p| {
                b.child(self.toolbar_counter(p, cx).ml(px(6.)))
            })
            .child(div().flex_1())
        };
        let mut right = false;
        for (i, (group, alpha, live)) in groups.into_iter().enumerate() {
            if group.right && !right {
                bar = before_space(bar);
                right = true;
            }
            if alpha <= 0. {
                continue;
            }
            let span = group.span;
            let r = &group.rows[0];
            if docked
                && live
                && r.action == Action::Command(Cmd::Minimap)
                && let Some(id) = reopen.take()
            {
                bar = bar.child(self.format_handle(id, true, cx).ml(px(6.)));
            }
            if let Some(widths) = group.widths
                && let Some(id) = target.document
            {
                let pill = if group.rows.len() == 2 {
                    let b = &group.rows[1];
                    let [a_cmd, b_cmd] = [r, b].map(|row| match row.action {
                        Action::Command(cmd) => cmd,
                        _ => unreachable!(),
                    });
                    self.mode_pill(
                        [r.short().unwrap(), b.short().unwrap()],
                        widths,
                        [a_cmd, b_cmd],
                        b.on,
                        cx,
                    )
                } else {
                    let entry = tab(cx, id);
                    self.mode_pill(
                        entry.mode_labels(),
                        widths,
                        [Cmd::Mode; 2],
                        entry.mode() == ViewMode::Source,
                        cx,
                    )
                };
                bar = bar.child(group.wrap(pill, alpha, live, t));
                continue;
            }
            if r.mode_tool() {
                bar = bar.child(group.wrap(self.mode_tools(i, &group.rows, cx), alpha, live, t));
                continue;
            }
            let text = r.toolbar_text(surface, compact).map(str::to_owned);
            let label = if r.key.is_empty() {
                r.toolbar_hint().to_owned()
            } else {
                format!("{}   {}", r.toolbar_hint(), keymap::hint(r.key))
            };
            // 查找只把焦点移到搜索框，不是开关；只在工具栏突出当前焦点。
            let accent = r.on
                || r.action == Action::Command(Cmd::PictureEdit)
                || r.action == Action::Command(Cmd::Search) && self.find_open(cx);
            let mut button = row()
                .id(("work-tool", i))
                .flex_none()
                .w(px(span - 2.))
                .mr(px(2.))
                .h(px(29.))
                .rounded(px(7.))
                .cursor_pointer()
                .justify_center()
                .when(text.is_some(), |d| d.rounded(px(9.)))
                .when(accent, |d| {
                    d.bg(t.soft)
                        .text_color(t.accent)
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                })
                .hover(move |d| d.bg(t.soft).text_color(t.accent))
                .active(move |d| d.bg(mix(t.soft, t.accent, 0.08)))
                .tooltip(move |_, cx| cx.new(|_| Tip::text(label.clone())).into())
                .when(!r.text_only(surface) || text.is_none(), |d| {
                    d.child(if let Some(p) = r.swatch(cx) {
                        paper::dot(&p, t)
                    } else {
                        icon(r.glyph, 16.).text_color(if accent { t.accent } else { t.ink })
                    })
                })
                .when_some(text, |d, text| {
                    d.px(px(4.))
                        .gap(px(3.))
                        .text_size(ui_size(12.5))
                        .when(matches!(r.action, Action::Editor(_)), |d| {
                            d.bg(t.soft).text_color(t.accent)
                        })
                        .child(div().min_w_0().truncate().child(text))
                        .when(r.dropdown(), |d| {
                            d.child(icon("down", 11.).text_color(if accent {
                                t.accent
                            } else {
                                t.ink
                            }))
                        })
                });
            if !live {
                bar = bar.child(group.wrap(button, alpha, false, t));
                continue;
            }
            #[cfg(feature = "smoke")]
            if app(cx).isolated() {
                button = self.mark_tool_path(button, r);
            }
            #[cfg(all(windows, test))]
            if matches!(
                r.action,
                Action::Command(Cmd::PictureTool(picture::Tool::Ground) | Cmd::PaperMenu)
            ) {
                button = button.relative().child(
                    gpui::canvas(|_, _, _| (), |b, _, _, _| PAPER_BUTTON.set(b.center()))
                        .absolute()
                        .inset_0(),
                );
            }
            #[cfg(all(windows, test))]
            if r.action == Action::Command(Cmd::ImmersiveFullscreen) {
                button = crate::window::native_tests::immersive::probe(button, false);
            }
            #[cfg(all(windows, test))]
            if r.is_more() {
                button = book_position::probe(button, book_position::Probe::More);
            } else if let Action::Command(cmd) = r.action {
                use book_position::Probe;
                let index = match cmd {
                    Cmd::Minimap => Some(Probe::Rail),
                    Cmd::Search => Some(Probe::Search),
                    Cmd::Side => Some(Probe::Side),
                    _ => None,
                };
                if let Some(i) = index {
                    button = book_position::probe(button, i);
                }
            }
            if !r.group() {
                let action = r.action;
                let target = target.clone();
                // 主题和布局按最终按钮边界定位，点击上沿时面板也不会覆盖触发器。
                let anchor = match action {
                    Action::Command(Cmd::ThemeMenu) => Some(self.theme_anchor.clone()),
                    Action::Command(Cmd::ViewMenu) => Some(self.view_anchor.clone()),
                    _ => None,
                };
                if let Some(anchor) = anchor {
                    button = button.relative().child(
                        gpui::canvas(move |rect, _, _| anchor.set(rect), |_, _, _, _| {})
                            .absolute()
                            .inset_0(),
                    );
                }
                button = button.on_click(cx.listener(move |v, _, w, cx| {
                    if v.nav.reading() != target.document {
                        return;
                    }
                    if let Action::Command(cmd) = action {
                        v.act(cmd, w, cx);
                    } else {
                        v.popup.target = target.clone();
                        v.invoke_popup(action, w, cx);
                    }
                }));
            } else {
                let bounds = std::rc::Rc::new(std::cell::Cell::new(BoxPx::default()));
                let b = bounds.clone();
                let recent = r.action == Action::RecentGroup;
                let group = r.children.clone();
                button = button
                    .relative()
                    .child(
                        gpui::canvas(move |rect, _, _| b.set(rect), |_, _, _, _| {})
                            .absolute()
                            .inset_0(),
                    )
                    // 根按钮只接受点击。遮罩撤下会重新命中原按钮，不能把它当作
                    // 新的悬停意图；侧弹子菜单仍由 menu_motion 控制。
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.trigger_tools(bounds.get(), group.clone(), recent, cx)
                    }));
            }
            bar = bar.child(group.wrap(button, alpha, true, t));
        }
        if tail {
            let full = self.app_fullscreen();
            if !right {
                bar = before_space(bar);
            }
            if let Some(id) = reopen {
                bar = bar.child(self.format_handle(id, true, cx).ml(px(6.)));
            }
            if !full && !prefs(cx).show_toolbar_collapse_button {
                return bar;
            }
            bar = bar.child(
                row()
                    .id("fold-document-toolbar")
                    .map(|b| {
                        #[cfg(all(windows, test))]
                        let b = book_position::probe(b, book_position::Probe::Fold);
                        b
                    })
                    .flex_none()
                    .ml(px(6.))
                    .size(px(30.))
                    .justify_center()
                    .rounded_full()
                    .cursor_pointer()
                    .hover(move |s| s.bg(t.soft))
                    .active(move |s| s.bg(t.chrome))
                    .child(
                        icon(if full { "exit-fullscreen" } else { "up" }, 17.).text_color(t.muted),
                    )
                    .tooltip(move |_, cx| {
                        cx.new(|_| {
                            Tip::action(if full {
                                tr("退出沉浸全屏")
                            } else {
                                tr("收起顶部工具栏")
                            })
                        })
                        .into()
                    })
                    .on_click(cx.listener(|v, _, w, cx| {
                        if v.app_fullscreen() {
                            v.act(Cmd::ImmersiveFullscreen, w, cx)
                        } else {
                            v.set_toolbar_folded(true, cx);
                        }
                    })),
            );
        }
        bar
    }
}
#[test]
fn exact_fit_never_hides_the_tail() {
    assert_eq!(fit_count(&[33., 44., 33.], 110., 3..3), 3);
    assert_eq!(fit_count(&[33., 44., 33.], 109., 3..3), 1);
    assert_eq!(fit_count(&[33., 44., 33.], 30., 3..3), 0);
}

#[test]
fn reader_spacers_keep_the_editor_on_the_right() {
    let rows = |buckets: &[u8]| {
        buckets
            .iter()
            .map(|&bucket| {
                let mut row = Row::simple("", "open", Action::Command(Cmd::Open));
                row.bucket = bucket;
                row
            })
            .collect::<Vec<_>>()
    };
    let pictures = rows(&[16, 8, 4, 2, 7, 6, 0]);
    assert_eq!(right_start(&pictures, Surface::PictureToolbar), 4);
    let doc = rows(&[16, 16, 13, 11, 12, 6, 0]);
    assert_eq!(right_start(&doc, Surface::PdfToolbar), 4);
    // 右区预留 100 + 33，另给溢出按钮留 34；剩下 83 只够放前两项。
    assert_eq!(fit_count(&[33., 44., 33., 100., 33., 33.], 250., 3..5), 2);
}

#[test]
fn menu_state_and_toolbar_actions_are_independent_of_translation() {
    use config::BarPolicy;
    for (id, cmd, shown, hide) in [
        (
            "toolbar",
            Cmd::Toolbar(BarPolicy::Hidden),
            tr("显示顶部工具栏"),
            tr("隐藏顶部工具栏"),
        ),
        (
            "hud",
            Cmd::Hud(BarPolicy::Hidden),
            tr("显示底部阅读栏"),
            tr("隐藏底部阅读栏"),
        ),
        (
            "lock_window",
            Cmd::LockWindow,
            tr("锁定窗口位置"),
            tr("解除固定"),
        ),
        ("topmost", Cmd::Topmost, tr("窗口置顶"), tr("取消置顶")),
        (
            "immersive_fullscreen",
            Cmd::ImmersiveFullscreen,
            tr("沉浸全屏"),
            tr("退出沉浸全屏"),
        ),
        (
            "borderless",
            Cmd::Borderless,
            tr("无边框模式"),
            tr("退出无边框"),
        ),
        ("split", Cmd::Split(None), tr("分栏阅读"), tr("退出分栏")),
        ("stack", Cmd::StackPanes, tr("上下分栏"), tr("左右分栏")),
    ] {
        let mut row = Row::simple(catalog::describe(id).0, "", Action::Command(cmd));
        assert_eq!(row.toolbar_hint(), shown);
        row.on = true;
        assert_eq!(row.label, shown);
        assert_eq!(row.toolbar_hint(), hide);
        row.custom = true;
        row.label = "My title".into();
        assert_eq!(row.toolbar_hint(), "My title");
        assert_eq!(row.short(), Some("My title"));
    }

    let mut map = Row::simple("X", "minimap", Action::Command(Cmd::Minimap));
    assert_eq!(map.short(), Some(tr("缩略图")));
    map.picture = true;
    assert_eq!(map.short(), Some(tr("小地图")));
    map.on = true;
    assert_eq!(map.short(), Some(tr("小地图")));
    assert_eq!(map.toolbar_hint(), tr("隐藏定位小窗"));
}

#[test]
fn toolbar_uses_text_only_for_sort_and_direction_and_icons_for_modes() {
    let picture = Surface::PictureToolbar;
    let sort = Row::simple(
        "名称",
        "sort-asc",
        Action::Command(Cmd::PictureTool(picture::Tool::Sort)),
    );
    assert!(sort.text_only(picture) && sort.dropdown());
    let order = Row::simple(
        "",
        "pair",
        Action::Command(Cmd::Order(SpreadOrder::RightToLeft)),
    );
    let cover = Row::simple("", "book", Action::Command(Cmd::CoverPage));
    assert!(cover.text_only(picture) && !cover.dropdown());
    assert_eq!(cover.toolbar_text(picture, true), Some(tr("首页独立成页")));
    assert!(order.text_only(picture) && !order.dropdown());
    assert_eq!(order.toolbar_text(picture, false), Some(tr("左 → 右")));
    for cmd in [Cmd::Hand(false), Cmd::Hand(true), Cmd::Pen] {
        let row = Row::simple("", "", Action::Command(cmd));
        for s in [
            Surface::PdfToolbar,
            Surface::OfficeToolbar,
            Surface::EbookToolbar,
        ] {
            assert!(row.mode_tool() && row.toolbar_text(s, false).is_none());
        }
    }
}

#[test]
fn toolbar_transition_retains_only_inert_exits_and_reverses() {
    let make = |cmd| ToolGroup {
        rows: vec![Row::simple("", "", Action::Command(cmd))],
        span: 32.,
        widths: None,
        divider: false,
        right: false,
    };
    let reading = || vec![make(Cmd::Mode), make(Cmd::Pen), make(Cmd::Search)];
    let source = || vec![make(Cmd::Mode), make(Cmd::Wrap), make(Cmd::Search)];
    let mut motion = ToolbarTransition::default();
    motion.sample(reading(), false, 0.);
    let mids = motion.sample(source(), true, 0.25);
    assert_eq!(mids.len(), 4);
    assert!(mids[0].0.matches(&make(Cmd::Mode)) && mids[0].1 == 1.);
    assert!(
        mids.iter()
            .any(|(g, a, live)| g.matches(&make(Cmd::Pen)) && *a == 0.75 && !live)
    );
    let back = motion.sample(reading(), false, 0.25);
    assert!(
        back.iter()
            .any(|(g, a, live)| g.matches(&make(Cmd::Pen)) && *a == 0.75 && *live)
    );
    assert_eq!(motion.sample(reading(), false, 0.).len(), 3);
    let pair = [PageLayoutMode::Double, PageLayoutMode::Single]
        .map(|m| Row::simple("", "", Action::Command(Cmd::Layout(m))));
    assert_eq!(picture_pair(&pair), Some(0));
    assert_eq!(picture_pair(&pair[..1]), None);
}

#[test]
fn recent_level_uses_original_indices_and_drops_stale_selection() {
    let paths = (0..9)
        .map(|i| PathBuf::from(format!("f{i}.md")))
        .collect::<Vec<_>>();
    let mut m = MenuSession {
        chain: vec![Level::new(Row::recent_rows(&paths, ""), None, true)],
        recent: paths,
        ..Default::default()
    };
    m.filter_recent("F7");
    assert!(matches!(m.chain[0].items[0].action, Action::RecentFile(7)));
    m.filter_recent("none");
    m.chain[0].select("up");
    assert!(m.chain[0].selected.is_none());
    assert_eq!(m.epoch, 2);
}

// 子级的目标和预设均按稳定身份捕获，长列表、键盘、悬停与翻转由同一菜单会话处理。
#[derive(Clone, Copy, PartialEq)]
enum GroundTarget {
    Picture,
    Vector,
    Viewer,
}
impl Row {
    fn swatch(&self, cx: &Cx) -> Option<PaperPreset> {
        use config::PictureGround::Paper;
        let id = match self.action {
            Action::Command(Cmd::PaperMenu) => {
                let PaperChoice::Preset(id) = prefs(cx).paper_preset else {
                    return None;
                };
                id
            }
            Action::Command(Cmd::PictureTool(picture::Tool::Ground)) => {
                let Paper(id) = prefs(cx).pictures.ground else {
                    return None;
                };
                id
            }
            Action::Command(Cmd::SetPaper(PaperChoice::Preset(id)))
            | Action::Ground(_, Paper(id)) => id,
            _ => return None,
        };
        app(cx).config.paper(id)
    }
}
fn paper_rows(
    target: Option<(GroundTarget, config::PictureGround)>,
    c: &WindowPrefs,
    cx: &App,
) -> Vec<Row> {
    use config::PictureGround::Paper;
    let mut rows = vec![];
    if target.is_none() {
        let mut original = Row::simple(
            tr("原始显示"),
            "ground",
            Action::Command(Cmd::SetPaper(PaperChoice::Original)),
        );
        original.on = c.paper_preset == PaperChoice::Original;
        rows.push(original);
    }
    for p in app(cx).config.papers() {
        let (action, on) = match target {
            None => (
                Action::Command(Cmd::SetPaper(PaperChoice::Preset(p.id))),
                c.paper_preset == PaperChoice::Preset(p.id),
            ),
            Some((dest, v)) => (Action::Ground(dest, Paper(p.id)), v == Paper(p.id)),
        };
        let mut entry = Row::simple(paper::name(&p), "ground", action);
        entry.on = on;
        rows.push(entry);
    }
    let mut manage = Row::simple(
        tr("管理纸面预设…"),
        "settings",
        Action::Command(Cmd::ManagePaper(target.is_some())),
    );
    manage.bucket = 1;
    rows.push(manage);
    rows
}
fn ground_rows(c: &WindowPrefs, cx: &App) -> Vec<Row> {
    use config::PictureGround::*;
    let mut rows = vec![];
    for (ground, label) in [
        (White, tr("纯白")),
        (Black, tr("纯黑")),
        (Theme, tr("主题色")),
        (Transparent, tr("透明底")),
        (DarkTransparent, tr("暗色透明底")),
    ] {
        let mut r = Row::simple(
            label,
            "ground",
            Action::Ground(GroundTarget::Picture, ground),
        );
        r.on = c.pictures.ground == ground;
        rows.push(r);
    }
    let mut branch = Row::simple(tr("纸面颜色预设"), "ground", Action::Group);
    branch.bucket = 1;
    branch.children = paper_rows(Some((GroundTarget::Picture, c.pictures.ground)), c, cx);
    rows.push(branch);
    rows
}
impl WorkspaceWindow {
    pub(crate) fn show_paper_menu(&mut self, picture: bool, w: &Window, cx: &mut Cx) {
        let rows = if picture {
            ground_rows(prefs(cx), cx)
        } else {
            paper_rows(None, prefs(cx), cx)
        };
        self.show_popup(Source::Toolbar, w.mouse_position(), None, None, cx);
        self.popup.chain.push(Level::new(rows, None, false));
    }
    pub(crate) fn local_ground_menu(
        &mut self,
        viewer: bool,
        ground: config::PictureGround,
        w: &Window,
        cx: &mut Cx,
    ) {
        let target = if viewer {
            GroundTarget::Viewer
        } else {
            GroundTarget::Vector
        };
        let rows = paper_rows(Some((target, ground)), prefs(cx), cx);
        // 底部控件不用顶栏的限高，交给 place 向上贴边。
        self.show_popup(Source::Toolbar, w.mouse_position(), None, None, cx);
        self.popup.chain.push(Level::new(rows, None, false));
    }
}

#[cfg(all(windows, test))]
thread_local! {static PAPER_BUTTON:std::cell::Cell<Pos>=Default::default();}

#[cfg(all(windows, test))]
#[test]
#[ignore = "独立 GPUI 窗口验证工具栏、菜单级联和图片衬底"]
fn paper_menu_roundtrip() -> anyhow::Result<()> {
    use crate::test_input::{click, draw, hover, shortcut};
    use anyhow::ensure;
    use config::PictureGround;
    use std::{cell::RefCell, rc::Rc};
    crate::window::native_tests::run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("背景.png");
        image::RgbaImage::from_fn(420, 300, |x, y| {
            if x.abs_diff(210) + y.abs_diff(150) < 120 {
                image::Rgba([45, 92, 178, 255])
            } else {
                image::Rgba([0; 4])
            }
        })
        .save(&path)?;
        let md = tmp.path().join("读书.md");
        std::fs::write(
            &md,
            "# 山间手记\n\n春天来了，林间的小路上开满了花。\n\n纸上有风，书中有光。\n\n> 一片落叶停在了书页间。\n\n`let paper = true;`",
        )?;
        let file = Rc::new(RefCell::new(TextFile::load(Some(md))?));
        let (wh, hwnd) = reader.update(cx, |v, w, cx| {
            w.resize(size(px(1250.), px(760.)));
            v.add_text(file, true, false, None, w, cx);
            w.focus(&v.focus, cx);
            (w.window_handle(), frame::hwnd(w).unwrap())
        })?;
        tray::present(hwnd, true);
        let wait = async |cx: &mut gpui::AsyncApp, ms| {
            cx.background_executor()
                .timer(Duration::from_millis(ms))
                .await
        };
        wait(cx, 250).await;
        let open = |cx: &mut gpui::AsyncApp| {
            wh.update(cx, |_, w, cx| {
                draw(w, cx);
                let p = PAPER_BUTTON.get();
                hover(w, cx, p);
                draw(w, cx);
                click(w, cx, p);
                draw(w, cx);
            })
        };
        let keys = |keys: &[&'static str], cx: &mut gpui::AsyncApp| {
            wh.update(cx, |_, w, cx| {
                for &k in keys {
                    shortcut(w, cx, k);
                    draw(w, cx);
                }
            })
        };
        open(cx)?;
        ensure!(
            reader.update(cx, |v, _, _| v.popup.chain.len())? == 1,
            "纸面按钮未打开"
        );
        keys(&["up", "up", "enter"], cx)?;
        ensure!(cx.update(|cx| app(cx).config.paper_preset == PaperChoice::Preset(PaperId::Green)));
        if std::env::var_os("ASAKOVIEW_TEST_CAPTURE").is_some() {
            wait(cx, 3000).await;
        }
        reader.update(cx, |v, w, cx| v.add_picture(path, true, false, None, w, cx))?;
        wait(cx, 280).await;
        open(cx)?;
        let pos = reader.update(cx, |v, _, _| {
            let l = &v.popup.chain[0];
            assert_eq!(l.items.len(), 6);
            for (i, g) in [
                PictureGround::White,
                PictureGround::Black,
                PictureGround::Theme,
                PictureGround::Transparent,
                PictureGround::DarkTransparent,
            ]
            .into_iter()
            .enumerate()
            {
                assert!(l.items[i].action == Action::Ground(GroundTarget::Picture, g));
            }
            point(l.bounds.center().x, l.bounds.bottom() - px(18.))
        })?;
        wh.update(cx, |_, w, cx| {
            hover(w, cx, pos);
            draw(w, cx);
        })?;
        wait(cx, 200).await;
        wh.update(cx, |_, w, cx| draw(w, cx))?;
        ensure!(
            reader.update(cx, |v, _, _| v.popup.chain.len())? == 2,
            "悬停没有展开"
        );
        if std::env::var_os("ASAKOVIEW_TEST_CAPTURE").is_some() {
            wait(cx, 3000).await;
        }
        keys(&["left", "right", "down", "down", "enter"], cx)?;
        ensure!(
            cx.update(|cx| app(cx).config.pictures.ground == PictureGround::Paper(PaperId::Xuan))
        );
        ensure!(cx.update(|cx| app(cx).config.paper_preset == PaperChoice::Preset(PaperId::Green)));
        open(cx)?;
        keys(&["escape"], cx)?;
        ensure!(reader.update(cx, |v, _, _| v.modal == Modal::None)?);
        // 在同一测试窗口检查独立设置页，避免触及真实配置和用户窗口。
        reader.update(cx, |v, w, cx| {
            v.settings_only = true;
            w.resize(size(px(900.), px(710.)));
            v.act(Cmd::ManagePaper(false), w, cx);
        })?;
        wait(cx, 120).await;
        wh.update(cx, |_, w, cx| draw(w, cx))?;
        if std::env::var_os("ASAKOVIEW_TEST_CAPTURE").is_some() {
            wait(cx, 3000).await;
        }
        reader.update(cx, |v, w, cx| {
            v.begin_paper(Some(PaperId::Green), true, w, cx)
        })?;
        wh.update(cx, |_, w, cx| draw(w, cx))?;
        ensure!(reader.update(cx, |v, _, _| v.paper_typing())?);
        if std::env::var_os("ASAKOVIEW_TEST_CAPTURE").is_some() {
            wait(cx, 3000).await;
        }
        Ok(())
    })
}

#[cfg(all(windows, test))]
#[test]
#[ignore = "独立 GPUI 窗口验证标题按钮、原生留白和实测工作区位置"]
fn window_bar_roundtrip() -> anyhow::Result<()> {
    use crate::test_input::{click, draw, press, shortcut};
    use anyhow::ensure;
    use config::workbench::NodeDelta;
    crate::window::native_tests::run(async |reader, cx| {
        let (handle, h) = reader.update(cx, |v, w, cx| {
            w.resize(size(px(1130.), px(720.)));
            w.focus(&v.focus, cx);
            (w.window_handle(), frame::hwnd(w).unwrap())
        })?;
        tray::present(h, true);
        cx.background_executor()
            .timer(Duration::from_millis(180))
            .await;
        let redraw = |cx: &mut gpui::AsyncApp| handle.update(cx, |_, w, cx| draw(w, cx));
        redraw(cx)?;
        let first = reader.update(cx, |v, _, _| v.tab_ui.badge.get())?;
        ensure!(
            first.size.width > px(0.) && first.left() < px(150.),
            "默认工作区位置 {first:?}"
        );
        cx.update(|cx| {
            state(cx).config.set_node_delta(
                None,
                Surface::WindowBar,
                "workspace",
                NodeDelta {
                    parent: Some("right".into()),
                    order: Some(99000),
                    ..Default::default()
                },
            )
        })?;
        redraw(cx)?;
        let moved = reader.update(cx, |v, _, _| v.tab_ui.badge.get())?;
        ensure!(
            moved.left() > first.right() + px(300.),
            "移动后实测 {moved:?}"
        );
        handle.update(cx, |_, w, cx| {
            click(w, cx, moved.center());
            draw(w, cx);
        })?;
        ensure!(reader.update(cx, |v, _, _| v.modal == Modal::WorkspaceMenu)?);
        for id in ["workspace", "settings"] {
            cx.update(|cx| {
                state(cx).config.set_node_delta(
                    None,
                    Surface::WindowBar,
                    id,
                    NodeDelta {
                        visible: Some(false),
                        ..Default::default()
                    },
                )
            })?;
        }
        redraw(cx)?;
        let (blank, scale) = reader.update(cx, |v, w, _| {
            assert_eq!(v.tab_ui.badge.get(), Bounds::default());
            assert!(v.modal == Modal::None);
            (
                point(w.viewport_size().width * 0.5, px(18.)),
                w.scale_factor(),
            )
        })?;
        for native in [true, false] {
            if native {
                // 直接向自己的 HWND 送非客户区消息，避免用 GPUI 客户区事件替代真正的拖窗留白。
                use windows_sys::Win32::{
                    Foundation::POINT, Graphics::Gdi::ClientToScreen, UI::WindowsAndMessaging::*,
                };
                let mut p = POINT {
                    x: (f32::from(blank.x) * scale).round() as i32,
                    y: (f32::from(blank.y) * scale).round() as i32,
                };
                unsafe {
                    ensure!(ClientToScreen(h, &mut p) != 0);
                    let pos = p.x as u16 as isize | ((p.y as u16 as isize) << 16);
                    for msg in [WM_NCRBUTTONDOWN, WM_NCRBUTTONUP] {
                        SendMessageW(h, msg, HTCAPTION as usize, pos);
                    }
                }
            } else {
                handle.update(cx, |_, w, cx| {
                    press(w, cx, point(px(48.), px(18.)), MouseButton::Right, 1);
                })?;
            }
            redraw(cx)?;
            ensure!(
                reader.update(cx, |v, _, _| !v.popup.chain.is_empty())?,
                "未打开窗口栏菜单 native={native}"
            );
            reader.update(cx, |v, _, cx| {
                let items = &v.popup.chain[0].items;
                assert!(
                    items
                        .iter()
                        .any(|r| r.action == Action::Customize(Surface::WindowBar))
                );
                assert!(items.iter().any(|r| {
                    r.is_more()
                        && r.children
                            .iter()
                            .any(|i| i.action == Action::Command(Cmd::Settings))
                }));
                v.close_popup(cx);
            })?;
            redraw(cx)?;
        }
        // 设置已隐藏，插件的右边只剩下工具栏开关和三个原生按钮。
        let (plugin, was_open) = reader.update(cx, |v, w, cx| {
            let m = &v.title_metrics;
            (
                point(
                    w.viewport_size().width - px(3. * m.system + 1.5 * m.key),
                    px(18.),
                ),
                v.launcher_span(cx) > 0.,
            )
        })?;
        handle.update(cx, |_, w, cx| click(w, cx, plugin))?;
        redraw(cx)?;
        ensure!(
            reader.update(cx, |v, _, cx| (v.launcher_span(cx) > 0.) != was_open)?,
            "插件左键没有收放"
        );
        handle.update(cx, |_, w, cx| press(w, cx, plugin, MouseButton::Right, 1))?;
        redraw(cx)?;
        ensure!(
            reader.update(cx, |v, _, _| v.modal == Modal::Settings
                && v.settings_page == SettingsPage::Mods
                && v.popup.chain.is_empty())?,
            "插件右键冒泡或未进入扩展中心"
        );
        // 从窗口栏右键直接跳转，目标是独立设置窗口中的同一分区编辑器。
        handle.update(cx, |_, w, cx| {
            shortcut(w, cx, "escape");
            draw(w, cx);
            press(w, cx, blank, MouseButton::Right, 1);
            draw(w, cx);
            shortcut(w, cx, "enter");
        })?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(host) = cx.update(|cx| {
                cx.windows()
                    .into_iter()
                    .find_map(|h| h.downcast::<SettingsHost>())
            }) {
                ensure!(
                    host.update(cx, |host, _, cx| {
                        let panel = host.panel.read(cx);
                        panel.settings_page == SettingsPage::Workbench
                            && panel.bench.surface == Surface::WindowBar
                    })?,
                    "自定义菜单跳转到了其他页面"
                );
                break;
            }
            ensure!(Instant::now() < deadline, "未打开自定义菜单窗口");
            cx.background_executor()
                .timer(Duration::from_millis(25))
                .await;
        }
        Ok(())
    })
}
