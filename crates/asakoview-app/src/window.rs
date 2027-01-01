//! 原生窗口协调器。按钮、快捷键和命令面板都走 act，避免出现仅按钮看似可用的设置。
use super::*;
use gpui::{
    ExternalPaths, FocusHandle, KeyDownEvent, TitlebarOptions, UniformListScrollHandle,
    WindowBounds, WindowHandle, WindowOptions,
};
use input::Field;
pub(crate) mod fullscreen;
mod placement;
mod reading_bars;
// GPUI 消息循环在同一进程只能启动一次；独立真窗场景通过 --ignored 单独运行。
#[cfg(all(test, windows))]
pub(crate) mod native_tests;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPage {
    Appearance,
    Reading,
    System,
    Mods,
    Associations,
    Components,
    About,
    Workbench,
    Shortcuts,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Preference {
    OpenWindow(bool),
    EditImageWindow,
    ExternalImageShortcut(bool),
    RouteWorkspaces,
    Language(asakoview_core::config::Language),
    Recent,
    KeepFiles,
    DoubleClickClose,
    Restore,
    Position,
    RememberWindowBounds,
    Minimize,
    Close,
    Autostart,
    StartHidden,
    ReduceMotion,
    WindowShadow,
    PictureCover,
    RotationZoom,
    FileZoom,
    FullscreenHover,
    ToolbarCollapseButton,
    HudCollapseButton,
    FitMargin,
    HoverThumbnail,
    RememberZoom,
    BoundaryHint,
    OutlineTicks,
    OnlineMap,
}
impl AppState {
    /// 普通切换、还原默认值和导入备份共用此入口。更新状态保留语义，在绘制时翻译。
    pub(crate) fn refresh_language(&mut self) -> anyhow::Result<()> {
        i18n::apply(self.config.language);
        self.refresh_themes();
        for entry in self.sessions.values_mut() {
            if let Some(p) = entry.picture_mut() {
                p.clear_details();
            }
        }
        #[cfg(windows)]
        if !self.isolated() && !cfg!(test) {
            associations::refresh_menu_titles().map_err(|e| {
                anyhow::anyhow!(trf!(
                    "语言已切换，右键菜单标题未刷新。请重选语言重试：{e}",
                    [e]
                ))
            })?;
        }
        Ok(())
    }
}
impl Preference {
    pub(crate) fn apply(self, a: &mut AppState, name: Option<&str>) -> anyhow::Result<()> {
        let c = a.config.prefs(name);
        match self {
            Self::Language(value) => {
                a.config.language = value;
                // 菜单写入失败也不能撤销已选语言；下次可重试同一个选项。
                a.save();
                return a.refresh_language();
            }
            Self::RouteWorkspaces => a.config.route_workspaces = !a.config.route_workspaces,
            Self::OpenWindow(value) => a.config.set_leaf(name, "open_in_new_window", value)?,
            Self::EditImageWindow => a.config.set_leaf(
                name,
                "edit_image_in_new_window",
                !c.edit_image_in_new_window,
            )?,
            Self::ExternalImageShortcut(enabled) => {
                if let Some(editor) = &mut a.config.external_image_editor {
                    editor.ctrl_e = enabled;
                }
            }
            Self::PictureCover => {
                a.config
                    .set_leaf(name, "pictures.cover_page", !c.pictures.cover_page)?
            }
            Self::RotationZoom => a.config.set_leaf(
                name,
                "pictures.keep_rotation_zoom",
                !c.pictures.keep_rotation_zoom,
            )?,
            Self::FileZoom => {
                a.config
                    .set_leaf(name, "pictures.keep_file_zoom", !c.pictures.keep_file_zoom)?
            }
            Self::OnlineMap => a.config.set_leaf(
                name,
                "pictures.map_online_enabled",
                !c.pictures.map_online_enabled,
            )?,
            Self::RememberZoom => {
                let enabled = !c.pictures.remember_file_zoom;
                a.config
                    .set_leaf(name, "pictures.remember_file_zoom", enabled)?;
                a.sync_document_zoom();
            }
            Self::BoundaryHint => a.config.set_leaf(
                name,
                "pictures.show_boundary_hint",
                !c.pictures.show_boundary_hint,
            )?,
            Self::OutlineTicks => a.config.set_leaf(
                name,
                "show_scrollbar_outline_ticks",
                !c.show_scrollbar_outline_ticks,
            )?,
            Self::HoverThumbnail => a.config.set_leaf(
                name,
                "pictures.hover_thumbnail",
                !c.pictures.hover_thumbnail,
            )?,
            Self::ToolbarCollapseButton => a.config.set_leaf(
                name,
                "show_toolbar_collapse_button",
                !c.show_toolbar_collapse_button,
            )?,
            Self::HudCollapseButton => a.config.set_leaf(
                name,
                "show_hud_collapse_button",
                !c.show_hud_collapse_button,
            )?,
            Self::FullscreenHover => a.config.set_leaf(
                name,
                "fullscreen_bottom_bar_hover",
                !c.fullscreen_bottom_bar_hover,
            )?,
            Self::FitMargin => {
                // 只覆盖留白这一项；母版上的变更由 set_leaf 同步给仍跟随它的所有窗口。
                let value = !c.pictures.fit_margin;
                a.config.set_leaf(name, "pictures.fit_margin", value)?;
            }
            Self::WindowShadow => a.config.set_leaf(name, "window_shadow", !c.window_shadow)?,
            Self::ReduceMotion => a.config.set_leaf(name, "reduce_motion", !c.reduce_motion)?,
            Self::DoubleClickClose => {
                a.config
                    .set_leaf(name, "double_click_close", !c.double_click_close)?
            }
            Self::Recent => {
                a.config
                    .set_leaf(name, "show_recent_on_home", !c.show_recent_on_home)?
            }
            Self::KeepFiles => {
                let enabled = !c.keep_open_files;
                a.config.set_leaf(name, "keep_open_files", enabled)?;
                if !enabled {
                    a.config.prefs_mut(name).last_session = Default::default();
                }
            }
            Self::Restore => {
                a.config
                    .set_leaf(name, "restore_last_session", !c.restore_last_session)?
            }
            Self::Position => a.config.set_leaf(
                name,
                "restore_reading_position",
                !c.restore_reading_position,
            )?,
            Self::Minimize => a.config.minimize_to_tray = !a.config.minimize_to_tray,
            Self::RememberWindowBounds => {
                a.config.remember_window_bounds = !a.config.remember_window_bounds
            }
            Self::Close => a.config.close_to_tray = !a.config.close_to_tray,
            Self::Autostart | Self::StartHidden => {
                #[cfg(windows)]
                {
                    let enabled = a.config.autostart ^ (self == Self::Autostart);
                    let hidden = a.config.autostart_minimized ^ (self == Self::StartHidden);
                    autostart::change(a, enabled, hidden)?;
                }
                #[cfg(not(windows))]
                anyhow::bail!(tr("仅在 Windows 上支持开机启动"));
            }
        }
        a.save();
        Ok(())
    }
}
fn separate(c: &AppConfig, explicit: bool) -> bool {
    explicit || c.open_in_new_window
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hidden_document_tools_have_no_keyboard_back_door() {
        use Cmd::*;
        let text = DocumentKind::PlainText.capabilities();
        let comic = DocumentKind::Comic.capabilities();
        let image = DocumentKind::Image.capabilities();
        for cmd in [
            Go,
            Rotate,
            Pen,
            Drawer(1),
            Layout(PageLayoutMode::Double),
            Scroll(ScrollMode::Paged),
        ] {
            assert!(cmd.supported(comic) && !cmd.supported(text));
        }
        assert!(
            Fit(true).supported(text) && Fit(false).supported(text) && Zoom(1.).supported(text)
        );
        // 右侧文本导航与 PDF 共用按钮，但左侧缩略页仍要求真正的页图。
        assert!(Minimap.supported(text) && Minimap.supported(comic) && Minimap.supported(image));
        assert!(Encoding(EncodingMode::Convert).supported(text));
        assert!(!Encoding(EncodingMode::Copy).supported(DocumentKind::Pdf.capabilities()));
        for cmd in [SelectionBar, Copy, Search, Hand(false)] {
            assert!(cmd.supported(text) && !cmd.supported(comic));
        }
        assert!(
            PaperMenu.supported(comic) && PaperMenu.supported(text) && !PaperMenu.supported(image)
        );
        assert!(Go.supported(image) && Zoom(1.).supported(image) && !Pen.supported(image));
        assert!(Drawer(0).supported(DocumentKind::Markdown.capabilities()));
        for cmd in [
            SavePdf(false),
            SavePdf(true),
            Mark(annotations::Annotate::Underline),
        ] {
            assert!(cmd.supported(DocumentKind::Pdf.capabilities()));
            assert!(!cmd.supported(comic) && !cmd.supported(text) && !cmd.supported(image));
        }
    }
    #[test]
    fn split_focus_close_and_collapse_keep_window_inventory() {
        let mut nav = Navigation::new(Some(1));
        nav.tabs.extend([2, 3, 4]);
        let mut s = split::Split::from_nav(&nav);
        s.insert_column(1, 1, false);
        let mut panes = Some(s);
        // 左栏已有 2，换焦点时右栏 1 仍可见，切签才让左栏 2 休眠。
        assert_eq!(nav.focus_tab(panes.as_mut(), 2), None);
        assert_eq!(nav.focus_tab(panes.as_mut(), 3), Some(2));
        assert_eq!(nav.active, Some(3));
        assert_eq!(nav.tabs, [1, 2, 3, 4]);
        assert!(panes.as_ref().unwrap().visible_ids().eq([3, 1]));
        assert!(!nav.merge_single(&mut panes));
        panes.as_mut().unwrap().remove(1);
        nav.remove_tab(0);
        assert!(nav.merge_single(&mut panes));
        assert!(panes.is_none());
        assert_eq!(nav.tabs, [2, 3, 4]);
        assert_eq!(nav.active, Some(3));
    }
    #[test]
    fn desk_retains_tabs_and_returns_to_same_session() {
        let mut nav = Navigation::new(None);
        nav.toggle_home();
        assert!(nav.home);
        nav.tabs.extend([2, 9]);
        nav.select(9);
        nav.toggle_home();
        assert_eq!(nav.reading(), None);
        assert_eq!(nav.tabs, [2, 9]);
        nav.toggle_home();
        assert_eq!(nav.reading(), Some(9));
        nav.toggle_home();
        nav.select(2);
        assert_eq!(nav.reading(), Some(2));
        assert_eq!(nav.tabs, [2, 9]);
    }
    #[test]
    fn repeat_only_navigation_and_edits() {
        for cmd in [
            Cmd::BarsToggle,
            Cmd::Pen,
            Cmd::Reading,
            Cmd::Settings,
            Cmd::Palette,
            Cmd::Cancel,
        ] {
            assert!(!repeatable(cmd));
        }
        for cmd in [Cmd::Prev, Cmd::Next, Cmd::Mark(annotations::Annotate::Undo)] {
            assert!(repeatable(cmd));
        }
    }
    #[test]
    fn alt_home_routes_only_exact_chord() {
        for key in ["alt-home", "home", "ctrl-home", "alt-shift-home", "alt-end"] {
            assert_eq!(
                desk_shortcut(&gpui::Keystroke::parse(key).unwrap()),
                key == "alt-home"
            );
        }
    }
    #[test]
    fn open_routes_and_clear_session_immediately() -> anyhow::Result<()> {
        let mut a = AppState::new(true);
        assert!(!a.config.edit_image_in_new_window);
        Preference::EditImageWindow.apply(&mut a, None)?;
        assert!(a.config.edit_image_in_new_window);
        for mode in [false, true] {
            Preference::OpenWindow(mode).apply(&mut a, None)?;
            assert_eq!(separate(&a.config, false), mode);
            assert!(separate(&a.config, true));
            assert!(a.config.edit_image_in_new_window);
        }
        a.config.keep_open_files = true;
        a.config.store_session(vec!["文档.pdf".into()], 0);
        Preference::Recent.apply(&mut a, None)?;
        Preference::Position.apply(&mut a, None)?;
        assert!(!a.config.show_recent_on_home && !a.config.restore_reading_position);
        assert_eq!(a.config.startup(vec![]).files.len(), 1);
        Preference::KeepFiles.apply(&mut a, None)?;
        assert!(a.config.last_session.files.is_empty());
        Preference::KeepFiles.apply(&mut a, None)?;
        assert!(a.config.startup(vec![]).files.is_empty());
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmd {
    Flow(flow_notes::Action),
    ToggleVerticalTabs,
    Print,
    Shortcuts,
    AllTabs,
    TabPin,
    TabHover,
    TabWidth(u16),
    SmartTabs,
    Workbench(config::workbench::Surface),
    BarSide(config::DockSide),
    StackPanes,
    LinkPanes,
    Split(Option<TabId>),
    // 右键冻结目标标签；命令面板使用调用时的活动标签。
    SplitLeft(TabId),
    SplitDown(TabId),
    MovePane(TabId),
    Favorites,
    Workspaces,
    WorkspaceMenu,
    Borderless,
    ImmersiveFullscreen,
    LockWindow,
    Topmost,
    WebSearch,
    SvgPreview,
    RenameFile,
    PictureEdit,
    PictureExternal,
    PickImageEditor,
    ClearImageEditor,
    PictureBatch,
    Tree,
    OpenDirectory,
    PictureTool(picture::Tool),
    PictureReload,
    NewDraft(&'static str),
    NewHome,
    Mode,
    SwitchBook,
    Wrap,
    Font(i8),
    UiFont(i8),
    DefaultSize(i8),
    PickFont(font_index::Role),
    ResetFont(font_index::Role),
    DataFolder,
    SaveAs,
    ExportDocument,
    SaveText(bool),
    Encoding(EncodingMode),
    LineNumbers,
    MarkdownLimitImages,
    Margin(u8),
    ExportText,
    Cut,
    Paste,
    All,
    Undo(bool),
    Desk,
    Open,
    OpenSeparate,
    System,
    Prefer(Preference),
    ResetPrefs(bool),
    Close,
    NextTab(bool),
    Tear,
    Side,
    Drawer(usize),
    Hand(bool),
    Pen,
    PdfEdit,
    SavePdf(bool),
    Mods,
    Appearance,
    Reading,
    Reload,
    Folder,
    Toggle(usize),
    Extensions(asakoview_plugin::Placement),
    Run(usize, usize),
    OpenView(usize, usize),
    ViewHome(usize, usize),
    ViewDefault(usize, usize),
    UseNative,
    ExtensionBar(config::ExtensionBar),
    FoldExtensions,
    Settings,
    Palette,
    Search,
    Go,
    BookStep(isize),
    NextHit(bool),
    Jump(usize),
    Prev,
    Next,
    Home,
    End,
    Zoom(f64),
    Scale(f64),
    Fit(bool),
    Rotate,
    Seam,
    Gap(f64),
    Budget(usize),
    Toolbar(BarPolicy),
    Hud(BarPolicy),
    AutoHud,
    PinReaderHud,
    ToolbarCounter,
    ToolbarGo,
    DismissHud,
    ViewMenu,
    Layout(PageLayoutMode),
    CoverPage,
    Order(SpreadOrder),
    Scroll(ScrollMode),
    /// 两轴都按屏幕方向传入，只有横向翻页时才按阅读顺序反转。
    Arrow {
        horizontal: bool,
        positive: bool,
    },
    PaperMenu,
    SetPaper(PaperChoice),
    ManagePaper(bool),
    Swap,
    Theme(usize),
    FollowSystemTheme,
    ThemeMode(Option<bool>),
    ThemeMenu,
    FileMenu,
    BarsToggle,
    Quit,
    Reveal(TabId),
    CopyPath(TabId),
    Components,
    About,
    Associations,
    Update(updates::Action),
    Backup(bool),
    Presets,
    Cancel,
    DiscardNote,
    Copy,
    FindSelection,
    FindList,
    Deselect,
    FreeAnchor,
    Minimap,
    SelectionBar,
    Mark(annotations::Annotate),
}
impl Cmd {
    /// 工具、菜单、命令面板以及快捷键共用这一道门。隐藏控件不能留下可执行的快捷键。
    pub fn supported(self, c: DocumentCapabilities) -> bool {
        use Cmd::*;
        use annotations::Annotate::*;
        match self {
            // 文本也能原地保存，但不能走 PDF 写回管线。
            Mode => c.dual_mode,
            Font(_) => c.font_scale,
            Encoding(_) => c.editable && c.text_encoding,
            Flow(_) => false, // 只由原生标签判定，不继承画布能力。
            SaveText(_) | Cut | Paste => c.editable,
            SaveAs | ExportDocument => true, // 只读文件同样可以输出副本。
            Cmd::Undo(_) => c.editable || c.canvas_annotations,
            ExportText => c.paginated && !c.editable && c.dual_mode,
            SavePdf(_) => c.save_back && c.paginated,
            Search | NextHit(_) | FindList => c.text_search,
            WebSearch | FindSelection => c.text_search && c.text_selection,
            Hand(false) | SelectionBar | Copy | Deselect => c.text_selection,
            Mark(Highlight(_) | HighlightNote(_) | Underline | Strike | Note(None)) => {
                c.text_selection && c.canvas_annotations
            }
            Pen | Mark(_) => c.canvas_annotations,
            Minimap => c.thumbnails || c.font_scale,
            Drawer(1) => c.thumbnails,
            Drawer(0) => c.outline,
            Drawer(2) => c.canvas_annotations,
            Drawer(_) => false,
            Side => c.outline || c.thumbnails || c.canvas_annotations,
            ViewMenu => c.canvas_zoom || c.spread_layout || c.paginated || c.rotate,
            Scale(_) | Zoom(_) | Fit(_) => c.canvas_zoom || c.font_scale,
            Presets => c.canvas_zoom || c.font_scale,
            FreeAnchor | Swap => c.canvas_zoom,
            Go | Prev | Next | Jump(_) | Home | End | Scroll(_) | Seam | Gap(_) | AutoHud => {
                c.paginated
            }
            Arrow { .. } => c.canvas_zoom || c.paginated,
            Layout(_) | Order(_) | CoverPage => c.spread_layout,
            Rotate => c.rotate,
            PaperMenu | SetPaper(_) => c.paper_colors,
            _ => true,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Modal {
    FlowNote(TabId),
    Export,
    Rename,
    AllTabs,
    Group(tabbar::model::GroupId),
    Favorites,
    Workspaces,
    WorkspaceMenu,
    Syntax(Option<usize>),
    Trial,
    PictureMenu(picture::Tool, Pixels),
    PdfPanel(pdf_edit::Menu),
    PictureParam,
    BatchName(picture::NameField),
    EncodingMenu(EncodingMode),
    FileMenu,
    ThemeMenu,
    None,
    Settings,
    Palette,
    Page,
    Search,
    Presets,
    ViewMenu,
    Tab(TabId, f32, f32),
    Bars(Point<Pixels>),
    Recent(Point<Pixels>),
    Note(Option<u64>),
}
impl Modal {
    // 同一命令的锚点位置会随鼠标和窗口宽度变化，切换时只比较触发动作。
    fn triggered_by(self, cmd: Cmd) -> bool {
        match (self, cmd) {
            (Self::PictureMenu(a, _), Cmd::PictureTool(b)) => a == b,
            (Self::EncodingMenu(a), Cmd::Encoding(b)) => a == b,
            (Self::AllTabs, Cmd::AllTabs)
            | (Self::FileMenu, Cmd::FileMenu)
            | (Self::WorkspaceMenu, Cmd::WorkspaceMenu)
            | (Self::ThemeMenu, Cmd::ThemeMenu)
            | (Self::ViewMenu, Cmd::ViewMenu)
            | (Self::Presets, Cmd::Presets)
            | (Self::Page, Cmd::Go) => true,
            _ => false,
        }
    }
}

#[test]
fn same_popup_trigger_closes_independent_of_pointer_position() {
    use picture::Tool;
    for (modal, trigger) in [
        (Modal::AllTabs, Cmd::AllTabs),
        (Modal::FileMenu, Cmd::FileMenu),
        (Modal::WorkspaceMenu, Cmd::WorkspaceMenu),
        (Modal::ThemeMenu, Cmd::ThemeMenu),
        (Modal::ViewMenu, Cmd::ViewMenu),
        (Modal::Presets, Cmd::Presets),
        (Modal::Page, Cmd::Go),
    ] {
        assert!(modal.triggered_by(trigger));
        assert!(!Modal::None.triggered_by(trigger));
    }
    for tool in [Tool::Slides, Tool::Sort, Tool::Details] {
        let modal = Modal::PictureMenu(tool, px(97.));
        assert!(modal.triggered_by(Cmd::PictureTool(tool)));
        assert!(!modal.triggered_by(Cmd::PictureTool(Tool::Reverse)));
    }
}
#[derive(Clone, Copy)]
pub enum Drag {
    TabWidth,
    /// 捕获属于按下时的标签；取消只丢弃预览，绝不提交宽度。
    TreeWidth(tree::Resize),
    Split(usize),
    Pdf(pdf_edit::Grab),
    Field(usize),
    FindScroll(TabId, f32),
    SideScroll(TabId, usize, f32),
    ThumbZoom(TabId, Bounds<Pixels>),
    ThumbPage(sidebar::PageGrab),
    Picture(picture::Grab),
    Text(TabId, Point<Pixels>, bool),
    FlowPan(TabId, Point<Pixels>),
    MarkdownMedia(text_view::media::Grab),
    FlowRail(flow_rail::Grab),
    Grid(text_view::grid::Grab),
    Margin(Bounds<Pixels>),
    Pan(Point<Pixels>),
    Rail(rail::Grab),
    Scroll(scroll::Grab),
    Select(Point<Pixels>),
    Ink(TabId),
    Tab(tabbar::TabDrag),
}
/// 调整的是加载次序，票据和插入位置始终用原下标。丢失、被用户关闭的项不占位。
fn load_queue(paths: Vec<PathBuf>, active: Option<usize>) -> Vec<(usize, PathBuf)> {
    let mut queue: Vec<_> = paths.into_iter().enumerate().collect();
    if let Some(index) = active.filter(|&i| i < queue.len()) {
        queue[..=index].rotate_right(1);
    }
    queue
}

#[test]
fn active_first_preserves_slots_and_skips_missing() {
    let paths = ["slow.epub", "missing", "read.pdf", "last.txt"]
        .map(PathBuf::from)
        .to_vec();
    let queue = load_queue(paths.clone(), Some(2));
    assert_eq!(queue.iter().map(|p| p.0).collect::<Vec<_>>(), [2, 0, 1, 3]);
    let mut nav = Navigation::new(Some(8));
    let mut anchor = tabbar::model::Restore::default();
    for (i, _) in queue {
        if i == 1 {
            continue;
        }
        nav.append_tab(i);
        anchor.loaded(&mut nav, Some(2), i, i);
    }
    assert_eq!(nav.tabs, [8, 0, 2, 3]);
    for active in [None, Some(99)] {
        assert_eq!(load_queue(paths.clone(), active)[0].0, 0);
    }
}

/// active 是会话快照和返回操作需要的“上次阅读”；只有 reading() 能接收文档命令。
/// 主页不是一个虚构的 PDF 标签，切入时不要 retire，更不能清理它的纹理。
#[derive(Clone)]
pub struct Navigation {
    pub groups: tabbar::model::GroupState,
    pub tabs: Vec<TabId>,
    pub active: Option<TabId>,
    pub home: bool,
}
impl Navigation {
    pub(crate) fn new(active: Option<TabId>) -> Self {
        Self {
            groups: Default::default(),
            tabs: active.into_iter().collect(),
            active,
            home: active.is_none(),
        }
    }
    pub fn reading(&self) -> Option<TabId> {
        self.active.filter(|_| !self.home)
    }
    // 主页签和插件签也会置 home；只有盖在文档上的临时书桌可以返回原文档。
    pub(crate) fn home_overlay(&self, cx: &App) -> bool {
        self.home && self.active.is_some_and(|id| !tab(cx, id).is_surface())
    }
    /// 在同一步提交两份焦点状态。返回真正被覆盖的文档，跨栏聚焦时不回收另一栏。
    fn focus_tab(&mut self, split: Option<&mut split::Split>, id: TabId) -> Option<TabId> {
        let hidden = match split {
            Some(s) => s.select(id),
            None => self.active.filter(|&old| old != id),
        };
        self.select(id);
        hidden
    }
    /// 关闭与跨栏转移共享退栏逻辑，只回收布局，不触发任何关闭请求。
    pub fn merge_single(&mut self, split: &mut Option<split::Split>) -> bool {
        if split.as_ref().is_some_and(|s| s.panes.len() == 1) {
            self.merge_panes(split.take().unwrap());
            true
        } else {
            false
        }
    }
    fn toggle_home(&mut self) {
        self.home = !self.home || self.active.is_none();
    }
    fn select(&mut self, id: TabId) {
        self.active = Some(id);
        self.home = false;
    }
}

/// Home 本身仍跳到首页。持键重复只吞掉，不在两种视图间反复切换。
fn desk_shortcut(k: &gpui::Keystroke) -> bool {
    k.key == "home"
        && k.modifiers.alt
        && !k.modifiers.control
        && !k.modifiers.shift
        && !k.modifiers.platform
}
// 文本编辑、光标移动在解析命令之前处理，不应把正常的连发也吃掉。
fn repeatable(cmd: Cmd) -> bool {
    matches!(
        cmd,
        Cmd::Arrow { .. }
            | Cmd::Margin(_)
            | Cmd::Scale(_)
            | Cmd::Prev
            | Cmd::Next
            | Cmd::Home
            | Cmd::End
            | Cmd::NextTab(_)
            | Cmd::Mark(annotations::Annotate::Undo | annotations::Annotate::Redo)
    )
}
pub struct WorkspaceWindow {
    pub templates: std::cell::RefCell<
        std::collections::BTreeMap<
            config::Surface,
            (
                Option<config::SurfacePatch>,
                Arc<[config::workbench::LayoutNode]>,
            ),
        >,
    >,
    pub chrome: chrome_layout::ChromeLayout,
    pub settings_only: bool,
    window_placement: placement::Placement,
    pub(crate) fullscreen: fullscreen::Fullscreen,
    pub(crate) toolbar_folded: bool,
    pub(crate) reading_bars: reading_bars::ReadingBars,
    pub entity_id: gpui::EntityId,
    pub load_epoch: u64,
    pub parked: bool,
    /// 展开结果列表时为正文预留的右侧空间；窄窗浮层不挤压正文。
    pub find_width: f32,
    pub copying: bool,
    pub picture_binding: Option<usize>,
    pub shortcut_ui: keymap::ShortcutUi,
    pub closing: Option<ClosePlan>,
    /// 保存确认期间只允许安装发起确认时的那份更新。
    pub pending_update: Option<PathBuf>,
    pub text_input: gpui::Entity<text_editor::EditorInput>,
    pub nav: Navigation,
    pub ui: anim::Ui,
    #[cfg(feature = "smoke")]
    pub probes: smoke::Probes,
    pub focus: FocusHandle,
    pub side: bool,
    pub drawer: usize,
    pub shelf: favorites::Shelf,
    pub spaces: workspaces::Manager,
    pub(crate) bench: overlays::workbench::Editor,
    missing_paper: bool,
    pub(crate) paper_manager: Option<bool>,
    pub(crate) paper_draft: Option<overlays::papers::Draft>,
    pub(crate) studio: Option<overlays::studio::Draft>,
    pub(crate) brush: Option<Box<overlays::brush::Draft>>,
    pub(crate) title_metrics: tabbar::TitleMetrics,
    pub recent_target: PathBuf,
    pub(crate) popup: overlays::context::MenuSession,
    // 遮罩按下即消失，配对的抬键可能落在下一帧已露出的按钮上。
    pub(crate) dismissed_press: std::rc::Rc<std::cell::Cell<Option<MouseButton>>>,
    pub split: Option<split::Split>,
    pub frame: frame::Frame,
    pub clean: bool,
    pub hand: bool,
    pub pen: bool,
    pub pen_style: ink::Pen,
    pub settings_page: SettingsPage,
    pub market: market::Panel,
    pub extensions: extensions::Surfaces,
    pub retry_books: Vec<(PathBuf, Option<TabId>)>,
    pub settings_scroll: [gpui::ScrollHandle; 9],
    pub associations: associations::Page,
    pub books_scroll: gpui::ScrollHandle,
    pub fonts_scroll: gpui::ScrollHandle,
    pub scroll_motion: Option<scroll::Motion>,
    pub font_picker: Option<font_index::Role>,
    pub console: Option<String>,
    pub pdf_drag: usize,
    pub palette_exit: Option<overlays::PaletteSnapshot>,
    pub placement: Option<asakoview_plugin::Placement>,
    pub toast: Option<mods::Toast>,
    pub space: bool,
    pub space_tap: Option<TabId>,
    pub modal: Modal,
    pub(crate) output: crate::export::State,
    pub(crate) header_draft: Option<pdf_edit::HeaderDraft>,
    pub pdf_menu_x: Option<f32>,
    pub note_owner: Option<(TabId, DocumentId)>,
    pub field: Field,
    pub(crate) page_editor: Option<book_position::Editor>,
    pub(crate) searches: search_input::Searches,
    pub(crate) rename: Option<rename::Draft>,
    pub(crate) tree_focus: Option<TabId>,
    pub(crate) photo_map: Option<picture::map::View>,
    pub choice: usize,
    pub drag: Option<Drag>,
    pub drag_button: MouseButton,
    pub margin_dirty: bool,
    pub margin_refresh: bool,
    pub(crate) canvas_clicks: picture::CanvasClicks,
    pub(crate) paper_links: canvas::links::Pointer,
    pub pan_samples: motion::PanSamples,
    pub list: UniformListScrollHandle,
    pub thumb_zoom: f32,
    pub list_page: Option<(TabId, usize, usize)>,
    pub loading: usize,
    pub pending: HashMap<PathBuf, usize>,
    pub opening: ebook::Opening,
    pub message: Option<String>,
    pub failed_deck: Option<(PathBuf, &'static str)>,
    pub strip: tabbar::StripLayout,
    pub tab_ui: tabbar::TabUi,
    pub reveal: bool,
    pub transferring: Option<TabId>,
    pub hud_state: overlays::HudState,
    pub tracks: picture::Tracks,
    pub dial: std::rc::Rc<picture::rotate_dial::FloatingDial>,
    pub encoding_anchor: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    pub theme_anchor: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    pub view_anchor: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
}

pub(crate) fn default_window_bounds(cx: &App) -> Bounds<Pixels> {
    let mut screen = size(px(1160.), px(850.));
    if let Some(d) = cx.primary_display() {
        let s = d.visible_bounds().size;
        screen.width = screen.width.min(s.width * 0.92);
        screen.height = screen.height.min(s.height * 0.92);
    }
    Bounds::centered(None, screen, cx)
}

pub fn open_window(
    bounds: Option<Bounds<Pixels>>,
    incoming: Option<TabId>,
    minimized: bool,
    cx: &mut App,
) -> gpui::Task<anyhow::Result<WindowHandle<WorkspaceWindow>>> {
    // 拆窗的位置由拖放端决定，编辑专窗也显式传入默认矩形，均不消费阅读窗记忆。
    let (display_id, bounds) = match bounds {
        Some(b) => (None, WindowBounds::Windowed(b)),
        None => match placement::restore(cx) {
            Some((id, bounds)) => (Some(id), bounds),
            None => (None, WindowBounds::Windowed(default_window_bounds(cx))),
        },
    };
    let mut min = size(px(660.), px(470.));
    if display_id.is_some() {
        let s = bounds.get_bounds().size;
        min.width = min.width.min(s.width);
        min.height = min.height.min(s.height);
    }
    let options = WindowOptions {
        // GPUI 默认在失焦、节能、过热时分别加帧间隔。本应用仅在有动效时请求
        // 下一帧，全部交给系统合成节拍，不另设软件帧率上限。
        inactive_frame_interval: None,
        low_power_frame_interval: None,
        thermal_frame_interval: None,
        // 冒烟的主窗和拆窗都不能展示或激活；测试只走内部事件派发。
        show: !app(cx).isolated() && !minimized,
        focus: !app(cx).isolated() && !minimized,
        display_id,
        window_bounds: Some(bounds),
        window_min_size: Some(min),
        titlebar: Some(TitlebarOptions {
            title: Some("AsakoView".into()),
            appears_transparent: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    cx.open_window(options, move |w, cx| {
        let view = build_view(w, cx, incoming, false);
        view.update(cx, |v, _| {
            v.window_placement.pending_show = minimized && display_id.is_some();
            v.sample_bounds(w);
        });
        view
    })
}

/// 根类型隔离比在所有文件路由、标签拆分、会话恢复路径中逐一排除设置更可靠。
pub struct SettingsHost {
    pub panel: gpui::Entity<WorkspaceWindow>,
}
impl Render for SettingsHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.panel.clone()
    }
}

/// 隐藏真窗：dispatch_keystroke 只有在 KeyDown 未被消费且绘制时注册了
/// input_handler 才会提交文字，直接调用 Field::insert 不能发现吞键回归。
#[cfg(all(test, windows))]
#[test]
fn input_settings_market_keyboard() -> anyhow::Result<()> {
    use anyhow::{Context as _, ensure};
    use gpui::{EntityInputHandler, Keystroke};

    fn exercise(_: gpui::AnyView, w: &mut Window, cx: &mut App) -> anyhow::Result<()> {
        let panel = w
            .root::<SettingsHost>()
            .flatten()
            .unwrap()
            .read(cx)
            .panel
            .clone();
        let key = |w: &mut Window, cx: &mut App, name: &'static str| {
            w.dispatch_keystroke(Keystroke::parse(name).unwrap(), cx);
        };
        // 复用真窗键盘环境，避免同一进程启动第二个 GPUI 消息循环。
        overlays::studio::exercise(&panel, w, cx)?;
        overlays::papers::exercise(&panel, w, cx)?;
        overlays::brush::exercise(&panel, w, cx)?;
        keymap::exercise(&panel, w, cx)?;
        for standalone in [true, false] {
            panel.update(cx, |v, cx| {
                v.settings_only = standalone;
                v.act(Cmd::Mods, w, cx);
                v.market.ui.query.clear();
                v.switch_market(true, w, cx);
            });
            test_input::draw(w, cx);
            w.blur(cx);
            test_input::draw(w, cx);
            let start = panel
                .read(cx)
                .field
                .field_point(0)
                .context("市场未绘制搜索框")?;
            let edge = start - point(px(12.), px(0.));
            test_input::hover(w, cx, edge);
            test_input::click(w, cx, edge);
            test_input::draw(w, cx);
            ensure!(
                panel.read(cx).focus.is_focused(w),
                "点击搜索框边缘未聚焦: {standalone} {edge:?} {:?}",
                w.viewport_size()
            );
            ensure!(!panel.read(cx).market.busy, "测试模式不应自动联网");
            for k in ["a", "shift-b", "7", ".", "space"] {
                key(w, cx, k);
            }
            ensure!(panel.read(cx).field.value == "aB7. ", "字符键没有提交");
            panel.update(cx, |v, cx| {
                v.replace_and_mark_text_in_range(None, "zhong", Some(5..5), w, cx);
            });
            test_input::shortcut(w, cx, "enter");
            test_input::shortcut(w, cx, "escape");
            ensure!(panel.read(cx).field.is_composing());
            panel.update(cx, |v, cx| {
                v.replace_text_in_range(None, "中", w, cx);
            });
            for k in ["ctrl-v", "left", "delete", "backspace", "enter"] {
                key(w, cx, k);
            }
            ensure!(panel.read(cx).field.value == "aB7. 中文");
            panel.update(cx, |v, _| v.market.confirm = Some(0));
            key(w, cx, "enter");
            ensure!(panel.read(cx).market.confirm.is_none() && panel.read(cx).market_visible());
            panel.update(cx, |v, cx| {
                v.act(Cmd::System, w, cx);
            });
            ensure!(!panel.read(cx).market_visible() && panel.read(cx).field.value.is_empty());
            panel.update(cx, |v, cx| v.act(Cmd::Mods, w, cx));
            ensure!(panel.read(cx).market_visible(), "切回插件设置应恢复市场");
            ensure!(!panel.read(cx).market.busy, "测试模式重入不应联网");
            test_input::draw(w, cx);
            ensure!(panel.read(cx).field.value == "aB7. 中文");
            key(w, cx, "z");
            ensure!(panel.read(cx).field.value == "z");
            panel.update(cx, |v, cx| v.act(Cmd::Mods, w, cx));
            key(w, cx, "y");
            ensure!(
                panel.read(cx).field.value == "zy",
                "当前标签重复点击不能覆盖输入"
            );
            panel.update(cx, |v, cx| v.switch_market(false, w, cx));
            if standalone {
                panel.update(cx, |v, cx| {
                    v.act(Cmd::Appearance, w, cx);
                    v.font_picker = Some(font_index::Role::Ui);
                });
                test_input::draw(w, cx);
                key(w, cx, "f");
                ensure!(panel.read(cx).field.value == "f");
                key(w, cx, "escape");
                panel.update(cx, |v, cx| {
                    v.act(Cmd::Workbench(v.bench.surface), w, cx);
                    v.bench.naming = Some(String::new());
                });
                test_input::draw(w, cx);
                key(w, cx, "m");
                ensure!(panel.read(cx).field.value == "m");
                key(w, cx, "escape");
            }
        }
        Ok(())
    }

    let result = std::rc::Rc::new(std::cell::RefCell::new(None));
    let done = result.clone();
    gpui_platform::application()
        .with_assets(icons::Assets)
        .run(move |cx| {
            cx.set_global(AppState::new(true));
            cx.set_global(input::TestClipboard("文\r\nXY".into()));
            state(cx).config.reduce_motion = true;
            let open = cx.open_window(
                WindowOptions {
                    show: false,
                    focus: false,
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(900.), px(720.)),
                        cx,
                    ))),
                    ..Default::default()
                },
                |w, cx| {
                    let panel = build_view(w, cx, None, true);
                    cx.new(|_| SettingsHost { panel })
                },
            );
            cx.spawn(async move |cx| {
                let result = async {
                    let h = open.await?;
                    // 隐藏窗口可能停在 CW_USEDEFAULT，显式请求布局，等 WM_SIZE 后再命中测试。
                    h.update(cx, |_, w, _| w.resize(size(px(880.), px(700.))))?;
                    let start = Instant::now();
                    while h.update(cx, |_, w, _| w.viewport_size().width <= px(0.))? {
                        ensure!(start.elapsed() < Duration::from_secs(3), "窗口布局超时");
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                    }

                    cx.update_window(h.into(), exercise)?
                }
                .await;
                *done.borrow_mut() = Some(result);
                // 真窗内连续派发了大量输入。先让 Windows UIA 读完最后一帧的控件位置，
                // 再像 native_tests 一样在 STA 消息泵仍工作时释放窗口；直接 quit 会让
                // AccessKit 对已销毁的 HWND 调用 ClientToScreen（ERROR_INVALID_WINDOW_HANDLE）。
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                cx.update(AppState::shutdown);
                for window in cx.update(|cx| cx.windows()) {
                    let _ = window.update(cx, |_, w, _| w.remove_window());
                }
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    result.take().context("隐藏设置窗口未完成输入测试")?
}

pub fn reader_count(cx: &App) -> usize {
    cx.windows()
        .into_iter()
        .filter(|h| h.downcast::<WorkspaceWindow>().is_some())
        .count()
}

/// 在文件请求的同一队列上串行建窗，双击或连续按快捷键只会激活同一工作区的设置。
pub async fn show_settings(
    group: Option<String>,
    page: SettingsPage,
    surface: Option<config::workbench::Surface>,
    cx: &mut gpui::AsyncApp,
) {
    let cmd = match page {
        SettingsPage::Shortcuts => Cmd::Shortcuts,
        SettingsPage::Reading => Cmd::Reading,
        SettingsPage::Appearance => Cmd::Appearance,
        SettingsPage::System => Cmd::System,
        SettingsPage::Mods => Cmd::Mods,
        SettingsPage::Associations => Cmd::Associations,
        SettingsPage::Components => Cmd::Components,
        SettingsPage::About => Cmd::About,
        SettingsPage::Workbench => {
            Cmd::Workbench(surface.unwrap_or(config::workbench::Surface::PictureToolbar))
        }
    };
    show_settings_command(group, cmd, cx).await
}
async fn show_settings_command(group: Option<String>, cmd: Cmd, cx: &mut gpui::AsyncApp) {
    let existing = cx.update(|cx| {
        let r = &app(cx).routing;
        cx.windows()
            .into_iter()
            .filter_map(|h| h.downcast::<SettingsHost>())
            .find(|h| r.panels.get(&h.window_id()).map(|(n, _)| n) == group.as_ref())
    });
    if let Some(h) = existing {
        let _ = h.update(cx, |host, w, cx| {
            host.panel.update(cx, |v, cx| {
                // 从阅读器重新唤起已停留在市场的独立窗口，不等于在窗口内重复点当前页签。
                let resume = cmd == Cmd::Mods && v.market_visible() && !w.is_window_active();
                v.act(cmd, w, cx);
                if resume && !v.market.awaiting_confirmation() {
                    v.auto_refresh_market(cx);
                }
            });
            #[cfg(not(windows))]
            w.activate_window();
        });
        #[cfg(windows)]
        if let Ok(Some(hwnd)) = h.update(cx, |_, w, _| tray::native(w)) {
            tray::present(hwnd, true);
        }
        return;
    }
    let result = cx
        .update(|cx| {
            let mut dims = size(px(760.), px(750.));
            if let Some(d) = cx.primary_display() {
                let screen = d.visible_bounds().size;
                dims.width = dims.width.min(screen.width * 0.92);
                dims.height = dims.height.min(screen.height * 0.88);
            }
            let title = match &group {
                Some(name) => format!("{} · {name}  —  AsakoView", tr("设置")),
                None => format!("{}  —  AsakoView", tr("设置")),
            };
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, dims, cx))),
                window_min_size: Some(size(px(620.), px(420.))),
                titlebar: Some(TitlebarOptions {
                    title: Some(title.into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            cx.open_window(options, move |w, cx| {
                let panel = build_view(w, cx, None, true);
                if let Some(name) = group {
                    state(cx)
                        .routing
                        .panels
                        .insert(w.window_handle().window_id(), (name, panel.entity_id()));
                }
                panel.update(cx, |v, cx| v.act(cmd, w, cx));
                cx.new(|_| SettingsHost { panel })
            })
        })
        .await;
    // 由开机自启或快捷方式隐藏启动时，Windows 可能吞掉首次 ShowWindow。
    // 等待 GPUI 完成建窗再单独呈现设置，不能把阅读器也从托盘带回来。
    #[cfg(windows)]
    if let Ok(h) = &result
        && let Ok(Some(hwnd)) = h.update(cx, |_, w, _| tray::native(w))
    {
        tray::present(hwnd, true);
    }
    if let Err(e) = result {
        #[cfg(windows)]
        instance::alert(&e);
        #[cfg(not(windows))]
        eprintln!("无法打开设置：{e}");
    }
}

fn build_view(
    w: &mut Window,
    cx: &mut App,
    incoming: Option<TabId>,
    settings_only: bool,
) -> gpui::Entity<WorkspaceWindow> {
    cx.new(|cx| {
        observe_system_theme(w, cx);
        // 三种窗口都用这一个构造器。WM_SIZE 会触发 GPUI 的 bounds_changed；
        // 即使前后客户区尺寸相同，最大化状态改变也要让根实体重画图标和提示。
        {
            let mut zoomed = frame::maximized(w);
            cx.observe_window_bounds(w, move |this: &mut WorkspaceWindow, w, cx| {
                this.sample_bounds(w);
                let current = frame::maximized(w);
                if zoomed != current {
                    zoomed = current;
                    cx.notify();
                }
            })
            .detach();
        }
        #[cfg(windows)]
        if !app(cx).isolated() {
            tray::apply_window_icon(w);
        }
        #[cfg(windows)]
        if !settings_only {
            frame::install(w, cx);
        }
        #[cfg(windows)]
        if !settings_only && !app(cx).isolated() {
            shortcut::install(w, cx);
            // Alt+F4 / 系统菜单也与自绘标题栏走相同策略。真退出不发 WM_CLOSE。
            let weak = cx.weak_entity();
            w.on_window_should_close(cx, move |w, cx| {
                let _ = weak.update(cx, |this: &mut WorkspaceWindow, cx| {
                    this.close_plan(save::Target::Window, w, cx)
                });
                false
            });
        }
        if !settings_only && !app(cx).isolated() {
            cx.observe_window_visibility(w, |this: &mut WorkspaceWindow, _, w, cx| {
                #[cfg(windows)]
                let hidden = tray::hidden(w);
                #[cfg(not(windows))]
                let hidden = !w.is_visible();
                // 静默启动时 GPUI 暂存了初始位置。托盘用原生 ShowWindow 唤醒，
                // 首次真正可见后才消费这份放置信息，不能在启动时抢先激活。
                if !hidden && std::mem::take(&mut this.window_placement.pending_show) {
                    w.activate_window();
                }
                if !hidden {
                    this.restore_view_window(w);
                }
                this.sample_bounds(w);
                let owner = cx.entity_id();
                for id in &this.nav.tabs {
                    if let Some(e) = state(cx).sessions.get_mut(id).filter(|e| e.owner == owner) {
                        if let Some(p) = e.picture_mut() {
                            p.set_window_hidden(hidden);
                        } else if let Some(s) = e.pdf_mut() {
                            let visible = !hidden
                                && (this.nav.reading() == Some(*id)
                                    || this.split.as_ref().is_some_and(|split| {
                                        split.visible_ids().any(|t| t == *id)
                                    }));
                            if visible {
                                s.show();
                            } else if s.visible {
                                s.park();
                            } else {
                                s.clear_demand();
                            }
                        }
                    }
                }
                #[cfg(windows)]
                if hidden {
                    this.hide_extensions(w);
                    this.hide_documents(w, cx);
                }
                #[cfg(windows)]
                if tray::minimized(w) {
                    tray::hide(w, cx, false);
                }
                state(cx).cache.dirty = true;
                dispatch(cx);
                if !hidden {
                    cx.notify();
                }
            })
            .detach();
        }
        let window_id = w.window_handle().window_id();
        if !settings_only {
            state(cx).focused = Some(window_id);
        }
        cx.observe_window_activation(w, move |this: &mut WorkspaceWindow, w, cx| {
            if w.is_window_active() {
                sample_system_theme(cx);
                if !this.settings_only {
                    state(cx).focused = Some(window_id);
                }
                if this.modal == Modal::Settings && this.settings_page == SettingsPage::Associations
                {
                    this.refresh_associations(cx);
                }
            } else {
                if let Some(d) = &mut this.paper_draft {
                    d.dragging = None;
                }
                if let Some(d) = &mut this.studio {
                    d.end_drag();
                }
                if let Some(d) = &mut this.brush {
                    d.dragging = None;
                }
                if let Some(id) = this.nav.reading()
                    && let Some(p) = tab_mut(cx, id).picture_mut()
                {
                    p.editor.lose_pointer(w);
                }
                this.canvas_clicks = Default::default();
                this.paper_links = Default::default();
                this.end_typing(cx);
                this.cancel_interaction(cx);
                this.finish_block(cx);
                this.space = false;
                this.space_tap = None;
                this.shortcut_ui.cancel();
                this.picture_binding = None;
                this.brake_flow(cx);
                this.ui.icons.get_mut().leave();
                this.tracks.reset();
                cx.notify();
            }
        })
        .detach();
        if settings_only {
            w.on_window_should_close(cx, |_, cx| !app(cx).blocked());
        }
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        let entity = cx.entity_id();
        cx.on_release(move |this: &mut WorkspaceWindow, cx| {
            this.stop_studio(cx);
            crate::markdown_media::forget(cx, entity);
            this.commit_margin(cx);
            // 恢复窗口在中途关闭时，不能让其它窗口的退出快照永久被拦住。
            state(cx).restoring.remove(&entity);
            for id in std::mem::replace(&mut this.nav, Navigation::new(None)).tabs {
                if app(cx).sessions.get(&id).is_some_and(|s| s.owner == entity) {
                    this.gallery_event(id, asakoview_plugin::GalleryEventKind::GalleryClosed, cx);
                    AppState::retire(id, true, None, cx);
                }
            }
        })
        .detach();
        let active = incoming.filter(|id| app(cx).sessions.contains_key(id));
        if let Some(id) = active {
            let owner = cx.entity_id();
            let a = state(cx);
            let e = a.sessions.get_mut(&id).unwrap();
            e.transfer_to(owner, &a.config.ordinary);
            if let Some(s) = e.pdf_mut() {
                s.show();
            }
            w.set_window_title(&e.window_title());
        }
        let weak = cx.weak_entity();
        let text_input = cx.new(|_| text_editor::EditorInput::new(weak, focus.clone()));
        let mut nav = Navigation::new(active);
        if active.is_some_and(|id| tab(cx, id).is_surface()) {
            nav.home = true;
        }
        let mut view = WorkspaceWindow {
            settings_only,
            window_placement: Default::default(),
            fullscreen: Default::default(),
            toolbar_folded: false,
            reading_bars: Default::default(),
            entity_id: entity,
            load_epoch: 0,
            parked: false,
            nav,
            closing: None,
            pending_update: None,
            text_input,
            searches: Default::default(),

            ui: anim::Ui::new(prefs(cx)),
            #[cfg(feature = "smoke")]
            probes: std::rc::Rc::new(std::array::from_fn(|_| Default::default())),
            focus,
            side: false,
            drawer: 0,
            shelf: Default::default(),
            spaces: Default::default(),
            bench: Default::default(),
            missing_paper: false,
            paper_manager: None,
            paper_draft: None,
            studio: None,
            brush: None,
            title_metrics: Default::default(),
            split: None,
            frame: Default::default(),
            clean: false,
            hand: false,
            pen: false,
            pen_style: Default::default(),
            settings_page: SettingsPage::Reading,
            associations: Default::default(),
            books_scroll: Default::default(),
            fonts_scroll: Default::default(),
            scroll_motion: None,
            font_picker: None,
            console: None,
            market: Default::default(),
            extensions: Default::default(),
            retry_books: vec![],
            settings_scroll: std::array::from_fn(|_| gpui::ScrollHandle::new()),
            pdf_drag: 0,
            palette_exit: None,
            find_width: 0.,
            copying: false,
            picture_binding: None,
            shortcut_ui: Default::default(),
            recent_target: PathBuf::new(),
            chrome: Default::default(),
            popup: Default::default(),
            dismissed_press: Default::default(),
            placement: None,
            toast: None,
            space: false,
            space_tap: None,
            modal: Modal::None,
            output: Default::default(),
            templates: Default::default(),
            header_draft: None,
            pdf_menu_x: None,
            note_owner: None,
            field: Default::default(),
            page_editor: None,
            rename: None,
            tree_focus: None,
            photo_map: None,
            choice: 0,
            drag: None,
            drag_button: MouseButton::Left,
            margin_dirty: false,
            margin_refresh: false,
            canvas_clicks: Default::default(),
            paper_links: Default::default(),
            pan_samples: Default::default(),
            list: UniformListScrollHandle::new(),
            thumb_zoom: sidebar::DEFAULT,
            list_page: None,
            loading: 0,
            pending: Default::default(),
            opening: Default::default(),
            failed_deck: None,
            message: if settings_only {
                None
            } else {
                state(cx).warning.take()
            },
            strip: Default::default(),
            tab_ui: Default::default(),
            reveal: true,
            transferring: None,
            hud_state: Default::default(),
            tracks: Default::default(),
            dial: Default::default(),
            encoding_anchor: Default::default(),
            theme_anchor: Default::default(),
            view_anchor: Default::default(),
        };
        view.init_window_panels(cx);
        if let Some(id) = active {
            view.init_reader_fold(id, cx);
        }
        view
    })
}
impl TabEntry {
    /// 标签继续显示原文件名；系统任务栏和 Alt+Tab 需能区分同一张图的阅读、编辑和批量窗口。
    pub(crate) fn window_title(&self) -> String {
        let title = self.title();
        match self.picture().and_then(|p| p.editor.mode_label()) {
            Some(mode) if mode == title => format!("{title}  —  AsakoView"),
            Some(mode) => format!("{mode} · {title}  —  AsakoView"),
            None => format!("{title}  —  AsakoView"),
        }
    }
}

pub fn filename(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

impl WorkspaceWindow {
    pub fn preferences<'a>(&self, cx: &'a App) -> &'a WindowPrefs {
        let a = app(cx);
        a.config.prefs(a.routing.scope(self.entity_id))
    }
    pub fn hud_visible(&self, cx: &App) -> bool {
        let c = self.preferences(cx);
        !self.app_fullscreen()
            && !self.frame.bare
            && !self.frame.tiny
            && !c.bars_collapsed
            && c.hud.visible(self.clean)
    }
    pub fn header(&self, _cx: &App) -> f32 {
        self.chrome.below.y
    }
    pub(crate) fn toolbar_allowed(&self, cx: &App) -> bool {
        if self.app_fullscreen() || self.immersive_view(cx) {
            return false;
        }
        // 独立扩展首页保留自己的导航；接管文件的视图提供宿主工具栏。
        // 主动编排过扩展栏位的用户在独立视图中也能看到该栏。
        let custom_home = self.main_surface(cx).is_none()
            && self.nav.home
            && self
                .preferences(cx)
                .workbench
                .surfaces
                .contains_key(&config::Surface::HomeToolbar);
        let extension = self.main_surface(cx).is_some()
            && (self.nav.active.is_some_and(
                |i| matches!(&tab(cx,i).content,TabContent::Extension(page) if page.path.is_some()),
            ) || self
                .preferences(cx)
                .workbench
                .surfaces
                .contains_key(&config::workbench::Surface::ExtensionToolbar));
        // 分栏中的主页使用主页工具栏，切换焦点时保持两侧正文的起点不动。
        if self.split.is_none()
            && !extension
            && !custom_home
            && (self.nav.reading().is_none()
                || self
                    .nav
                    .reading()
                    .is_some_and(|i| tab(cx, i).picture().is_some_and(|p| p.editor.active())))
        {
            return false;
        }
        self.editing_pdf(cx).is_some()
            || self
                .preferences(cx)
                .toolbar
                .visible(self.clean && !self.nav.home)
    }
    pub(crate) fn bars_live(&self, cx: &App) -> bool {
        !self.app_fullscreen()
            && !self.frame.bare
            && (self.editing_pdf(cx).is_some() || !self.bars_collapsed(cx))
    }
    pub fn toolbar_menu(
        &mut self,
        e: &gpui::MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_popup(
            overlays::context::Source::Toolbar,
            e.position,
            self.toolbar_path(cx),
            None,
            cx,
        );
    }
    pub fn bar_menu(&mut self, e: &gpui::MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        // 左键仍在抓轨道时不弹出右键菜单，否则弹层会间接终止尚未松开的拖动。
        if matches!(
            self.drag,
            Some(Drag::Picture(
                picture::Grab::Strip(..) | picture::Grab::Timeline(..)
            ))
        ) {
            cx.stop_propagation();
            return;
        }
        if let Some(id) = self.nav.reading()
            && tab(cx, id).pdf().is_some_and(|s| !s.source.active)
        {
            edit(cx, id).freeze();
            state(cx).remember(id);
        }
        if let Some(id) = self.nav.reading()
            && let Some(p) = tab_mut(cx, id).picture_mut()
        {
            if !p.editor.active() && !p.capture_picture_hit(e.position) {
                cx.stop_propagation();
                return;
            }
        }
        let id = self.nav.reading();
        let path = id.and_then(|id| {
            let e = tab(cx, id);
            if let Some(p) = e.picture() {
                p.context_path()
            } else {
                e.path()
            }
        });
        self.show_popup(
            if id.is_some() {
                overlays::context::Source::Canvas
            } else {
                overlays::context::Source::Home
            },
            e.position,
            path,
            None,
            cx,
        );
    }
    fn choose(&mut self, explicit: bool, w: &mut Window, cx: &mut Context<Self>) {
        if app(cx).isolated() {
            return;
        }
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(tr("打开文档").into()),
        });
        cx.spawn_in(w, async move |this, cx| {
            let result = picker.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update_in(cx, |this, w, cx| match result {
                Ok(Some(files)) => this.open_files(files, explicit, w, cx),
                Ok(None) => {}
                Err(e) => {
                    this.message = Some(e.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }
    /// 选择器、欢迎页、最近文件、外部拖放共用分流入口。新窗口直接接收标签，
    /// 不再次经过分流；启动恢复和拆窗也不受“新打开文档”偏好影响。
    pub fn open_files(
        &mut self,
        paths: Vec<PathBuf>,
        explicit: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let a = app(cx);
        if !explicit
            && !a.isolated()
            && (self.has_image_editor(cx)
                || a.routing.name(w).is_some()
                || paths.iter().any(|p| routing::owner(&a.config, p).is_some()))
        {
            a.routing.request(paths, None);
            self.modal = Modal::None;
            cx.notify();
            return;
        }
        if !separate(&app(cx).config, explicit) {
            self.load_tabs(paths, None, w, cx);
            return;
        }
        self.modal = Modal::None;
        for path in paths {
            let task = open_window(None, None, false, cx);
            cx.spawn(async move |this, cx| match task.await {
                Ok(h) => {
                    let _ = h.update(cx, |this, w, cx| this.load_tabs(vec![path], None, w, cx));
                }
                Err(e) => {
                    let _ = this.update(cx, |this, cx| {
                        this.notify(trf!("无法新建独立窗口：{e}", [e]), cx)
                    });
                }
            })
            .detach();
        }
        cx.notify();
    }
    pub fn load_tabs(
        &mut self,
        paths: Vec<PathBuf>,
        restore: Option<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.load_at(paths, restore, tree::OpenAt::Normal, w, cx);
    }
    pub fn load_at(
        &mut self,
        paths: Vec<PathBuf>,
        restore: Option<usize>,
        target: tree::OpenAt,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.load_batch(paths, restore, target, Default::default(), w, cx)
    }
    pub(crate) fn load_batch(
        &mut self,
        paths: Vec<PathBuf>,
        restore: Option<usize>,
        target: tree::OpenAt,
        slots: tabbar::model::Restore,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.load_anchored(paths, restore, target, slots, None, w, cx)
    }
    // 锚点跟着本次异步打开任务，不能挂在窗口上等“下一个”完成的标签来取。
    pub(crate) fn load_anchored(
        &mut self,
        paths: Vec<PathBuf>,
        restore: Option<usize>,
        target: tree::OpenAt,
        mut slots: tabbar::model::Restore,
        fragment: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if app(cx).blocked() {
            return;
        }
        let mut paths = paths;
        let count = paths.len();
        let mut ordinal = 0;
        let mut indices = vec![];
        paths.retain(|p| {
            let keep = !app(cx).writing.contains(&file_key(p));
            if keep {
                indices.push(ordinal);
            }
            ordinal += 1;
            keep
        });
        let restore = restore.map(|i| indices.iter().position(|&j| j == i).unwrap_or(0));
        if count != paths.len() {
            self.notify(tr("另一个文档正在使用这个路径"), cx);
        }
        if paths.is_empty() {
            return;
        }
        if restore.is_none() {
            self.failed_deck = None;
            self.message = None;
        } else {
            let owner = cx.entity_id();
            state(cx).restoring.insert(owner);
        }
        self.modal = Modal::None;
        self.font_picker = None;
        // 文件读取可能耗时；只消耗启动这次打开时所在的主页，不占用用户随后新建的主页。
        let mut home = target.slot(self, cx);
        // 只有该批次自己激活标签时才推进焦点预期。用户改看别签或回到书桌后，
        // 慢结果仍可交付，但不能跳回原签、抢占后来打开的目录主页或弹出试读。
        let mut expected = (self.nav.active, self.nav.home, self.folder_home(cx));
        let mut inherited: Vec<_> = paths.iter().map(|p| target.inherit(p, self, cx)).collect();
        let (switch, book_pref) = match target {
            tree::OpenAt::Book(id, pref) => (id, pref),
            _ => (None, self.preferences(cx).ebook_engine),
        };
        if let tree::OpenAt::Replace(id, _) | tree::OpenAt::Book(Some(id), _) = target {
            self.opening.cancel_slot(id);
        }
        let batch = self.opening.new_batch(w, cx);
        let epoch = self.load_epoch;
        self.loading += paths.len();
        let keys: Vec<_> = paths.iter().map(|p| file_key(p)).collect();
        for k in &keys {
            *self.pending.entry(k.clone()).or_default() += 1;
        }
        cx.notify();
        // 同批按选择顺序建标签。DLL 绑定、文件读取都不在 UI 线程，首帧可以先画出来。
        cx.spawn_in(w, async move |this, cx| {
            let mut paths = load_queue(paths, restore).into_iter();
            // PDF/电子书失败改试文本时沿用原队列项。不另建批次，因而不丢槽位、树快照、
            // 过期检查或“留在后台”的意图，也不打断用户后来发起的试读。
            let mut retry = None;
            loop {
                let try_text = retry.is_some();
                let Some((index, path, background, fallback)) = retry.take()
                    .or_else(|| paths.next().map(|(i, p)| (i, p, false, None)))
                else { break };
                let front = expected;
                let foreground = |v: &Self, cx: &App| switch.map_or_else(
                    || front == (v.nav.active, v.nav.home, v.folder_home(cx)),
                    |id| v.nav.reading() == Some(id),
                );
                let load_slot = home;
                let mut destination = |id, activate, occupy, surface| {
                    if activate {
                        expected = (Some(id), surface, None);
                    }
                    let replace = switch.is_some() || matches!(target, tree::OpenAt::Replace(..));
                    Some(tree::Destination {
                        slot: home.take().filter(|_| occupy && (activate || replace)),
                        tree: inherited[index].take(),
                        switch_book: switch.is_some(),
                    })
                };
                if this.read_with(cx, |v,_| v.load_epoch!=epoch).unwrap_or(true) {break;}
                // 目录也占原始序号。后台目录签直接建树，不复用活动主页、不抢焦点。
                if slots.directories.contains(&indices[index]) {
                    let _=this.update_in(cx,|this,w,cx|{
                        if epoch!=this.load_epoch{return;}
                        this.loading-=1;
                        let activate=foreground(this,cx)&&(restore==Some(index)||this.nav.active.is_none());
                        let id=this.restore_directory(path,activate,w,cx);
                        if activate {expected=(Some(id),true,Some(id));}
                        slots.loaded(&mut this.nav,restore,indices[index],id);
                        cx.notify();
                    });
                    continue;
                }
                let forced = match target {
                    tree::OpenAt::Book(..) => Some(DocumentKind::Epub),
                    tree::OpenAt::As(_, module) => Some(module),
                    tree::OpenAt::ExplicitText | tree::OpenAt::Block(..) => Some(DocumentKind::PlainText),
                    _ => try_text.then_some(DocumentKind::PlainText),
                };
                let kind=if forced.is_some(){forced}else{
                    let probe=path.clone();
                    cx.background_spawn(async move {compat::detect(&probe)}).await
                };
                // 只有陌生格式、用户显式交给扩展的格式需等冷启动目录。
                // 原生文件及一次性的“用内置阅读器打开”绝不因插件阻塞。
                let custom = kind.is_none() || cx.update(|_,cx|extensions::preferred(&path,cx).is_some()).unwrap_or(false);
                if custom && forced.is_none() && !matches!(target,tree::OpenAt::Native) {
                    if let Ok(Some(wait)) = cx.update(|_,cx| app(cx).mods.discovery.clone()) {
                        let _ = wait.recv().await;
                    }
                    let key = cx.update(|_,cx| {
                        let key = if kind.is_none() {extensions::renderer(&path,cx)}
                        else {extensions::preferred(&path,cx).map(str::to_owned)}?;
                        Some((app(cx).mods.view_activation(&key)?, key))
                    }).ok().flatten();
                    if let Some((activation,key)) = key {
                        let candidate = path.clone();
                        let file = cx.background_spawn(async move {
                            let p = std::path::absolute(&candidate).unwrap_or(candidate);
                            p.is_file().then_some(p)
                        }).await;
                        let opened = this.update_in(cx, |this,w,cx| {
                            if epoch != this.load_epoch { return true; }
                            // 探测文件期间用户可能撤销接管，或同名插件已换源重装。
                            if app(cx).mods.view_activation(&key)!=Some(activation)
                                || if kind.is_none(){extensions::renderer(&path,cx).as_ref()!=Some(&key)}
                                    else {extensions::preferred(&path,cx)!=Some(&key)}
                            { return false; }
                            this.loading -= 1;
                            if !target.valid(this,cx) {return true;}
                            if let Some(path) = file {
                                let activate = foreground(this,cx)
                                    && (restore.is_none_or(|i| i == index) || this.nav.active.is_none());
                                let id = app(cx).next_id + 1;
                                if restore.is_none() {state(cx).recent(path.clone());}
                                this.add_view(key, Some(path), activate, destination(id, activate, true, true), w,cx);
                                slots.loaded(&mut this.nav,restore,indices[index],id);
                            } else if restore.is_none() {
                                this.message = Some(tr("文件不存在或无法读取").into());
                            }
                            cx.notify();
                            true
                        }).unwrap_or(true);
                        if opened {continue;}
                    }
                }
                if kind == Some(DocumentKind::Image) {
                    let path = cx
                        .background_spawn(async move {
                            let path = std::path::absolute(&path).unwrap_or(path);
                            path.is_file().then_some(path)
                        })
                        .await;
                    let _ = this.update_in(cx, |this, w, cx| {
                        if epoch!=this.load_epoch {return;}
                    this.loading -= 1;
                        if !target.valid(this, cx) {
                            return;
                        }
                        if let Some(path) = path {
                            let activate = foreground(this, cx)
                                && (restore.is_none_or(|i| i == index) || this.nav.active.is_none());
                            let id = app(cx).next_id + 1;
                            this.add_picture(path, activate, restore.is_none(), destination(id, activate, true, false), w, cx);
                            slots.loaded(&mut this.nav,restore,indices[index],id);
                        } else if restore.is_none() {
                            this.message = Some(tr("图片不存在或无法读取").into());
                        }
                        cx.notify();
                    });
                    continue;
                }
                let book = kind == Some(DocumentKind::Epub);
                // Auto 先保护旁注和已写入历史 PDF 的标记；新流式书不探测、不唤起 Calibre。
                let mut annotated = false;
                if book && book_pref == config::EbookEngine::Auto && ebook::native::supports(&path) {
                    let Ok((notes, cache)) = cx.update(|_, cx| {
                        let a = app(cx);
                        let key = a.notes.book_key(&file_key(&path)).unwrap_or_else(|| path.clone());
                        let marked = a.notes.dirty(&key)
                            || a.notes.layer(&key).is_some_and(|l| !l.pages.is_empty());
                        (marked, a.data_dir.clone())
                    }) else { break };
                    annotated = notes;
                    if !notes && let Some(cache) = cache {
                        let probe = path.clone();
                        annotated = cx.background_spawn(async move {
                            ebook::annotated_copy(&probe, &cache.join("books")).unwrap_or(false)
                        }).await;
                    }
                }
                let native = book && ebook::use_native(&path, book_pref, annotated);
                if native || !matches!(kind, Some(DocumentKind::Pdf | DocumentKind::Epub | DocumentKind::Presentation)) {
                    let key = file_key(&path);
                    let block=if let tree::OpenAt::Block(_,page)=target {Some(page)}else{None};
                    let share=|cx:&App|app(cx).sessions.values().filter_map(TabEntry::text).map(|s|s.file.clone()).find(|s|{
                        let f = s.borrow();
                        // 同一路径可能已经以常规富视图打开。强制试读不能借用它越过
                        // 纯文本边界，常规打开也不能继承试读实例的受限路由。
                        f.path.is_some() && f.key==key && f.native_ebook() == native && f.block.is_none() && block.is_none()
                            && (kind.is_none() || forced.is_some())==f.forced_text
                    });
                    let Ok((shared, fallback, cache)) = cx.update(|_, cx| {
                        // 分段切换继续携带第一次失败的诊断；显式“以文本打开”不制造失败提示。
                        let fallback = if let tree::OpenAt::Block(id, _) = target {
                            app(cx).sessions.get(&id).and_then(TabEntry::text)
                                .and_then(|s| s.file.borrow().fallback.clone())
                        } else { fallback };
                        (share(cx), fallback, app(cx).data_dir.clone())
                    }) else {
                        break;
                    };
                    let file = if shared.is_none() {
                        cx.background_spawn(async move {
                            if restore.is_some() && !path.is_file() {
                                return Ok(None);
                            }
                            if native {
                                let dir = cache.ok_or_else(|| anyhow::anyhow!(tr("无法创建电子书阅读副本")))?;
                                TextFile::book_at(path, &dir.join("books"),&dir).map(Some)
                            } else if kind.is_none() || forced.is_some(){
                                if let Some(mode)=block {TextFile::open_block(path,mode).map(Some)}else{TextFile::try_text(path,None).map(Some)}
                            }else{
                                // 错误扩展名的 Office/漫画容器也允许检查原始内容。
                                TextFile::load(Some(path.clone())).or_else(|err| {
                                    if err.is::<asakoview_office::MissingConverter>() || restore.is_some() || !path.is_file(){Err(err)}
                                    else {
                                        let mut file = TextFile::try_text(path,None)?;
                                        file.fallback = Some(compat::Fallback::new(kind.unwrap(), err));
                                        Ok(file)
                                    }
                                }).map(Some)
                            }
                        })
                        .await
                    } else {
                        Ok(None)
                    };
                    let _ = this.update_in(cx, |this, w, cx| {
                        if epoch!=this.load_epoch {return;}
                    this.loading -= 1;
                        if !target.valid(this, cx) {
                            return;
                        }
                        if app(cx).writing.contains(&key) {
                            return this.notify(tr("另一个文档正在使用这个路径"),cx);
                        }
                        let file = share(cx).or(shared).or_else(|| match file {
                            Ok(f) => f.map(|f| std::rc::Rc::new(std::cell::RefCell::new(f))),
                            Err(e) if e.is::<asakoview_office::MissingConverter>() => {
                                if foreground(this, cx) && this.modal == Modal::None && this.closing.is_none() {
                                    this.act(Cmd::Components,w,cx);
                                    this.settings_scroll[SettingsPage::Components as usize].set_offset(point(px(0.),px(-1000.)));
                                }
                                this.notify(tr("仅旧格式需要本机 Office 转换器，也可先另存为 .docx 或 .xlsx。"),cx);
                                None
                            }
                            Err(e) => {
                                this.message = Some(trf!("无法打开文档：{e:#}", [e]));
                                None
                            }
                        });
                        if let Some(file) = file {
                            if fallback.is_some() {
                                file.borrow_mut().fallback = fallback;
                            }
                            let activate = !background && foreground(this, cx)
                                && (restore.is_none_or(|i| i == index) || this.nav.active.is_none());
                            let id = app(cx).next_id + 1;
                            this.add_text(file, activate, restore.is_none(), destination(id, activate, !background, false), w, cx);
                            if let Some(slug)=&fragment && let Some(session)=tab_mut(cx,id).text_mut(){
                                session.follow_anchor(slug);
                            }
                            slots.loaded(&mut this.nav,restore,indices[index],id);
                        }
                        cx.notify();
                    });
                    continue;
                }
                let existing = cx.update(|_, cx| {
                    app(cx)
                        .sessions
                        .values()
                        .filter_map(TabEntry::pdf)
                        .find(|s| kind!=Some(DocumentKind::Presentation) && s.meta.kind==kind.unwrap() && s.meta.path == path && !app(cx).notes.reopen.contains(&s.meta.id))
                        .map(|s| s.meta.clone())
                });
                let Ok(existing) = existing else {
                    break;
                };
                let preview = existing.is_none()
                    && book && switch.is_none()
                    && restore.is_none_or(|i| i == index);
                let ticket = (batch, index);
                let original = path.clone();
                let mut subscribed = false;
                let result = if let Some(meta) = existing {
                    Ok(Some((None, meta,None)))
                } else {
                    let Ok((layer, cache)) =
                        cx.update(|_, cx| (app(cx).notes.layer(&path), app(cx).data_dir.clone()))
                    else {
                        break;
                    };
                    if preview {
                        // 不等试读完成才开始排版，两个任务并行；缓存命中不会闪出试读层。
                        let _ = this.update_in(cx, |this, w, cx| {
                            if this.load_epoch == epoch && target.valid(this, cx) && foreground(this, cx) {
                                this.peek_book(ticket, path.clone(), w, cx);
                            }
                        });
                    }
                    // 排版只为当前已受理的请求服务；不在路由、复用判断之前预排下一本。
                    let request = if book {
                        let Ok(request) = this.update(cx, |this, cx| {
                            if this.load_epoch != epoch || !target.valid(this, cx) {
                                return None;
                            }
                            let slot = load_slot.filter(|id| this.nav.tabs.contains(id));
                            Some(this.opening.subscribe(ticket, slot))
                        }) else { break };
                        subscribed = true;
                        request
                    } else { None };
                    cx.background_spawn(async move {
                        if restore.is_some() && !path.is_file() {
                            return Ok(None);
                        }
                        let engine = PdfEngine::new().map_err(|e| e.context(compat::PdfUnavailable))?;
                        let open=|path,layer| if restore.is_some_and(|front|front!=index) {
                            engine.open_layer_background(path,layer)
                        }else{engine.open_layer(path,layer)};
                        let mut deck=None;
                        let meta = if kind==Some(DocumentKind::Presentation){
                            let (meta,copy)=presentation::open(&engine,&path,cache.as_deref())?;
                            deck=Some(copy); meta
                        }else if kind == Some(DocumentKind::Epub) {
                            let dir = cache
                                .ok_or_else(|| anyhow::anyhow!(tr("无法创建电子书阅读副本")))?
                                .join("books");
                            let Some(request) = request else { return Ok(None) };
                            let pages = request.submit(&path, &dir)?.recv().await??;
                            let mut meta = open(pages, layer).recv().await??;
                            meta.path = path;
                            meta.kind = DocumentKind::Epub;
                            meta
                        } else {
                            open(path, layer).recv().await??
                        };
                        Ok::<_, anyhow::Error>(Some((Some(engine), Arc::new(meta),deck)))
                    })
                    .await
                };
                let mut orphan = result
                    .as_ref()
                    .ok()
                    .and_then(Option::as_ref)
                    .and_then(|(e, m,_)| e.clone().map(|e| (e, m.id)));
                let _ = this.update_in(cx, |this, w, cx| {
                    if epoch!=this.load_epoch {return;}
                    this.loading -= 1;
                    if (subscribed && !this.opening.complete(ticket)) || !target.valid(this, cx) {
                        if preview {
                            this.opening.finish(ticket, None, w, cx);
                        }
                        cx.notify();
                        return;
                    }
                    let background_retry = preview && !matches!(result, Ok(Some(_)))
                        && !this.opening.finish(ticket, None, w, cx);
                    match result {
                        // 明确的演示文稿失败不得转入自动试读；OpenAt::As(PlainText) 仍可主动查看原始字节。
                        Err(e) if kind==Some(DocumentKind::Presentation)=>{
                            let message=presentation::error(&e);
                            this.message=Some(message.into());
                            this.failed_deck=Some((original,message));
                        }
                        Err(e) if e.is::<ebook::MissingConverter>() => {
                            if !this.retry_books.iter().any(|(path, tab)| *path == original && *tab == switch) {
                                this.retry_books.push((original, switch));
                            }
                            if foreground(this, cx) && this.closing.is_none() && this.modal == Modal::None && !app(cx).isolated()
                            {
                                this.act(Cmd::Components, w, cx);
                            } else {
                                this.message = Some(tr("请在设置 → 组件中安装电子书排版器").into());
                            }
                        }
                        Err(e) if book && ebook::native::supports(&original) => {
                            this.message = Some(trf!("排版失败，可在阅读设置中改用原生引擎：{e:#}", [e]));
                        }
                        Err(e) => {
                            if forced.is_none() && restore.is_none(){
                                this.loading += 1;
                                retry = Some((index, original, background_retry, Some(compat::Fallback::new(kind.unwrap(), e))));
                            } else {this.message = Some(format!("{e:#}"));}
                        }
                        Ok(None) => {}
                        Ok(Some((engine, meta,deck))) => {
                            let owner = cx.entity_id();
                            let id = app(cx).next_id + 1;
                            let focus = !preview || this.finish_book_preview(ticket, id, w, cx);
                            let foreground = foreground(this, cx);
                            let a = state(cx);
                            let meta = if let Some(known) = a
                                .sessions
                                .values()
                                .filter_map(TabEntry::pdf)
                                .find(|s| s.meta.path == meta.path && s.meta.kind==meta.kind && presentation::same(&deck,s))
                            {
                                known.meta.clone()
                            } else {
                                if let Some(engine) = engine {
                                    a.engine = Some(engine);
                                    a.opens += 1;
                                }
                                orphan = None;
                                meta
                            };
                            if restore.is_none() {
                                a.recent(meta.path.clone());
                            }
                            a.next_id = id;
                            // 用原始下标选择活动项，丢失文件不会把后面的标签错位。
                            // 恢复其余书只建会话，不反复切换/重建 GPU 图集。
                            let activate = focus && foreground
                                && (restore.is_none_or(|i| i == index)
                                    || this.nav.active.is_none());
                            let prefs = a.config.prefs(a.routing.scope(owner));
                            let mut session = DocumentSession::new(meta, owner, prefs);
                            if prefs.restore_reading_position && session.capabilities().spread_layout
                                && let Some(spread) = Spread::saved(&a.config, &session.meta.path)
                            {
                                session.spread = spread;
                                session.local_spread = true;
                                session.rearrange(prefs.scroll_mode);
                            }
                            session.deck = deck.map(|copy| presentation::Reader::new(copy, prefs.presentation_notes_open));
                            session.visible = activate;
                            a.sessions.insert(
                                id,
                                TabEntry {
                                    owner,
                                    tree: None,
                                    content: TabContent::Pdf(session),
                                },
                            );
                            // 主动转入后台，或者已在另一标签阅读：只加入标签栏，不占用主页。
                            this.attach(id, activate, destination(id, activate, focus, false), w, cx);
                            slots.loaded(&mut this.nav,restore,indices[index],id);
                        }
                    }
                    cx.notify();
                });
                // 打开期间窗口可能被关闭，或两个窗口同时读了同一路径，只保留一个后端句柄。
                if let Some((engine, id)) = orphan {
                    drop(engine.close(id));
                }
            }
            let _ = this.update_in(cx, |this, _, cx| {
                if epoch!=this.load_epoch {return;}
                for k in keys {
                    if let Some(n) = this.pending.get_mut(&k) {
                        *n -= 1;
                        if *n == 0 {
                            this.pending.remove(&k);
                        }
                    }
                }
                if restore.is_some() {
                    let owner = cx.entity_id();
                    state(cx).restoring.remove(&owner);
                }
            });
        })
        .detach();
    }
    fn end_typing(&self, cx: &App) {
        if let Some(s) = self
            .nav
            .reading()
            .and_then(|i| app(cx).sessions.get(&i))
            .and_then(TabEntry::text)
        {
            s.file.borrow_mut().last_typing = None;
        }
    }
    /// 降级只改本窗口的显示。打开目录、切换模式和 PDF 编辑跳转都不经过记忆入口。
    fn adapt_drawer(&mut self, id: TabId, cx: &App) {
        let caps = tab(cx, id).capabilities();
        if tab(cx, id).picture().is_none()
            && !(self.drawer == tree::DRAWER
                && (tab(cx, id).path().is_some() || self.folder_home(cx).is_some()))
            && !(self.drawer == 2 && tab(cx, id).flow_annotations())
            && !Cmd::Drawer(self.drawer).supported(caps)
        {
            if let Some(i) = (0..3).find(|&i| Cmd::Drawer(i).supported(caps)) {
                self.drawer = i;
            } else {
                self.side = false;
            }
        }
    }
    fn remember_drawer(&self, selected: bool, cx: &mut Context<Self>) {
        if self.app_fullscreen() || self.frame.bare || self.editing_pdf(cx).is_some() {
            return;
        }
        // 仅手动选中面板时更新类型。关闭自动显示的文件树不应改掉之前的批注偏好。
        if selected && self.side {
            let panel = match self.drawer {
                0 => config::SidebarPanel::Outline,
                1 => config::SidebarPanel::Thumbnails,
                2 => config::SidebarPanel::Annotations,
                tree::DRAWER => config::SidebarPanel::Files,
                _ => return,
            };
            set_pref_leaf(cx, "sidebar_panel", panel);
        }
        self.remember_panel("sidebar_open", self.side, cx);
    }
    pub fn activate(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        // 默认主页可能共用同一个 WebView，切换前必须先按旧标签归还整窗。
        if self.nav.active != Some(id) {
            self.leave_view_fullscreen(w);
        }
        self.blur_search(w, cx);
        if self.nav.reading() != Some(id) {
            self.cancel_flow_brush();
            self.cancel_previous_reader();
            self.paper_links = Default::default();
            self.canvas_clicks = Default::default();
        }
        self.extensions.immersive = None;
        self.tree_focus = None;
        if let Some(s) = tab_mut(cx, id).text_mut() {
            s.structured.cell_focus = false;
        }
        // 切签前先唤醒目标，避免休眠旧签时恰好挤掉目标纹理。
        picture::resume(id, cx);
        self.opening.activate(id, w, cx);
        self.cancel_tab_drag(cx);
        if self.nav.active != Some(id) {
            self.end_typing(cx);
            self.brake_flow(cx);
            self.space_tap = None;
            self.finish_block(cx);
        }
        self.finish_ink(cx);
        if self.nav.reading() != Some(id) {
            self.hud_state = Default::default();
            self.tracks.reset();
        }
        self.drag = None;
        self.drag_button = MouseButton::Left;
        self.font_picker = None;
        if let Some(old) = self.nav.focus_tab(self.split.as_mut(), id) {
            AppState::retire(old, false, Some(w), cx);
        }
        self.nav.home = tab(cx, id).is_surface();
        if self.nav.home || tab(cx, id).picture().is_some_and(|p| p.editor.active()) {
            self.frame.bare = false;
        }
        let caps = tab(cx, id).capabilities();
        if !caps.canvas_annotations {
            self.pen = false;
        }
        self.adapt_drawer(id, cx);
        self.prepare_visible(id, w, cx);
        if self.modal != Modal::Settings {
            self.modal = Modal::None;
        }
        if self.modal == Modal::None {
            self.restore_note(id, cx);
            self.restore_flow_draft(id, cx);
        }
        self.reveal = true;
        self.list = Default::default();
        self.list_page = None;
        w.set_window_title(&tab(cx, id).window_title());
        cx.notify();
    }
    /// 后台栏首次露出也要恢复书签，但不能改窗口标题、工具栏或键盘焦点。
    pub fn prepare_visible(&self, id: TabId, w: &Window, cx: &mut App) {
        // 激活时即建立初始视口。不要等到 paint 才恢复书签，否则首帧之前到达的
        // Ctrl+G、End 或滚轮事件会被覆盖（拆窗后切回未曾绘制的标签尤其容易发生）。
        let dims = (
            self.content_width(id, w, cx),
            (self.pane_height(id, w, cx) - self.deck_height(id, cx)).max(1.),
        );
        let a = state(cx);
        a.ensure_zoom(id);
        if let Some(s) = a.sessions.get_mut(&id).and_then(TabEntry::pdf_mut) {
            s.show();
            if s.dimensions.0 == 0. && s.pending_open.is_none() {
                let restore = !a.notes.edits.contains_key(&s.meta.id)
                    && a.config
                        .prefs(a.routing.scope(s.owner))
                        .restore_reading_position;
                let bookmark = restore
                    .then(|| {
                        a.config
                            .bookmarks
                            .iter()
                            .find(|b| b.path == s.meta.path)
                            .cloned()
                    })
                    .flatten();
                s.pending_open = Some(bookmark);
                s.resize_view((dims.0.into(), dims.1.into(), w.scale_factor().into()));
            }
        }
    }
    /// 主页和实际文件遵循同一套标签归属规则。
    pub fn append_home(&mut self, cx: &mut Context<Self>) -> TabId {
        let owner = cx.entity_id();
        let a = state(cx);
        a.next_id += 1;
        let id = a.next_id;
        a.sessions.insert(
            id,
            TabEntry {
                owner,
                tree: None,
                content: TabContent::Home,
            },
        );
        self.nav.append_tab(id);
        if let Some(s) = &mut self.split {
            s.attach(id, None);
        }
        id
    }
    pub fn remove(&mut self, id: TabId, moving: bool, w: &mut Window, cx: &mut Context<Self>) {
        if !moving {
            return self.close_plan(save::Target::Tabs(vec![id]), w, cx);
        }
        self.remove_confirmed(id, moving, w, cx)
    }
    pub fn remove_confirmed(
        &mut self,
        id: TabId,
        moving: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_tab_drag(cx);
        let Some(i) = self.nav.tabs.iter().position(|&t| t == id) else {
            return;
        };
        if !moving && self.transferring == Some(id) {
            return;
        }
        if self.nav.active == Some(id) {
            self.leave_view_fullscreen(w);
        }
        self.finish_ink(cx);
        self.retry_books.retain(|(_, slot)| *slot != Some(id));
        self.opening.cancel_slot(id);
        // 在书桌上按下标签不立即激活；确实拆走后，原窗应露出剩余文档，才能拖回并排。
        let desk = !moving && self.nav.home_overlay(cx);
        let peer = self.split.as_mut().map(|s| {
            s.remove(id);
            s.active_id()
        });
        self.nav.remove_tab(i);
        if (self.app_fullscreen() || self.fullscreen.after_paper)
            && self
                .nav
                .tabs
                .iter()
                .all(|&id| matches!(tab(cx, id).content, TabContent::Home))
        {
            self.leave_app_fullscreen(w);
        }
        self.collapse_single();
        self.prepare_panes(w, cx);
        // 关闭或拆窗须先断开原生子窗口，不能等下一帧：排队中的 Ready、快捷键
        // 和脚本结果可能在两帧之间抵达，此时旧的 TabId 已不再属于本窗口。
        self.extensions.detach(id);
        if self.nav.active == Some(id) {
            self.opening.dismiss(w, cx);
        }
        if !moving {
            self.gallery_event(id, asakoview_plugin::GalleryEventKind::GalleryClosed, cx);
            AppState::retire(id, true, Some(w), cx);
        }
        self.modal = Modal::None;
        self.drag = None;
        self.drag_button = MouseButton::Left;
        if self.nav.active == Some(id) {
            self.nav.active = None;
            if let Some(next) =
                peer.or_else(|| self.nav.tabs.get(i).or(self.nav.tabs.last()).copied())
            {
                let home = desk;
                self.activate(next, w, cx);
                if home && !self.nav.home {
                    self.toggle_home(w, cx);
                }
            } else if reader_count(cx) > 1 || moving {
                // 最后一个标签关闭或拆走时会直接移除窗口，不经过 Target::Window。
                if app(cx).config.remember_window_bounds {
                    self.sample_bounds(w);
                    if let Some(bounds) = self.closing_bounds() {
                        state(cx).config.remember_bounds(bounds);
                        app(cx).save();
                    }
                }
                w.remove_window();
            } else {
                self.clean = false;
                self.frame.bare = false;
                self.nav.home = true;
                w.set_window_title("AsakoView");
            }
        }
        cx.notify();
    }
    fn toggle_home(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        // 分栏内主页是普通标签，不能用全窗书桌盖住另一栏。
        if let Some(s) = &self.split {
            let pane = &s.panes[s.active];
            let home = self.nav.home;
            if let Some(&id) = pane
                .tabs
                .iter()
                .rev()
                .find(|&&i| tab(cx, i).is_surface() != home)
            {
                self.activate(id, w, cx);
            } else if !home {
                self.act(Cmd::NewHome, w, cx);
            }
            return;
        }
        self.finish_block(cx);
        if self
            .nav
            .active
            .is_some_and(|id| matches!(tab(cx, id).content, TabContent::Extension(_)))
        {
            self.act(Cmd::NewHome, w, cx);
            return;
        }
        if self.nav.active.is_some_and(|id| tab(cx, id).is_surface()) {
            if let Some(&id) = self
                .nav
                .tabs
                .iter()
                .rev()
                .find(|&&i| !tab(cx, i).is_surface())
            {
                self.activate(id, w, cx);
            }
            return;
        }
        self.frame.bare = false;
        self.nav.toggle_home();
        if self.nav.home {
            self.cancel_interaction(cx);
            self.space = false;
            self.hud_state = Default::default();
            self.tracks.reset();
            if let Some(id) = self.nav.active
                && tab(cx, id).picture().is_some()
            {
                // 书桌盖住画布后不应在后台继续逐帧播放动画。
                picture::retire(id, false, Some(w), cx);
            }
            if let Some(id) = self.nav.active
                && tab(cx, id).pdf().is_some()
            {
                let book = edit(cx, id);
                book.freeze();
                book.park();
                // 晚到的搜索结果原本会自动跳转，不能在书桌背后悄悄换页。
                if book.search.pending {
                    book.reset_search();
                }
                state(cx).cache.dirty = true;
                state(cx).remember(id);
                dispatch(cx);
            }
            w.set_window_title("AsakoView");
        } else if let Some(id) = self.nav.active {
            self.activate(id, w, cx);
        }
    }
    /// 主页可以调整全局阅读偏好；正在阅读时按当前文件能力筛选。
    pub fn supports(&self, cmd: Cmd, cx: &App) -> bool {
        if matches!(cmd, Cmd::Flow(_) | Cmd::Undo(_) | Cmd::Drawer(2))
            && self
                .nav
                .reading()
                .is_some_and(|id| tab(cx, id).flow_annotations())
        {
            return true;
        }
        if matches!(cmd, Cmd::Flow(_)) {
            return false;
        }
        if matches!(cmd, Cmd::BookStep(_) | Cmd::Go) {
            if self.opening.visible() {
                return false;
            }
            let native = self.nav.reading().is_some_and(|id| {
                tab(cx, id)
                    .text()
                    .is_some_and(|s| s.file.borrow().book_index.is_some())
            });
            if native || matches!(cmd, Cmd::BookStep(_)) {
                return native;
            }
        }
        if matches!(cmd, Cmd::PaperMenu | Cmd::SetPaper(_))
            && self.nav.reading().is_none()
            && self.modal != Modal::Settings
        {
            return false;
        }
        if matches!(cmd, Cmd::Fit(_) | Cmd::Zoom(_) | Cmd::Scale(_)) && self.nav.home {
            return self.nav.active.is_some_and(|id| tab(cx, id).file_plugin());
        }
        if matches!(cmd, Cmd::SaveAs | Cmd::ExportDocument) {
            return self
                .nav
                .reading()
                .is_some_and(|id| !tab(cx, id).is_surface());
        }
        if cmd == Cmd::Print {
            return self.can_print(cx);
        }
        if matches!(
            cmd,
            Cmd::PdfEdit
                | Cmd::SavePdf(_)
                | Cmd::Mode
                | Cmd::Mark(_)
                | Cmd::Pen
                | Cmd::Search
                | Cmd::ExportText
        ) && self
            .nav
            .reading()
            .and_then(|i| tab(cx, i).pdf())
            .is_some_and(|s| app(cx).notes.reopen.contains(&s.meta.id))
        {
            return false;
        }
        if self.editing_pdf(cx).is_some()
            && matches!(
                cmd,
                Cmd::Mode
                    | Cmd::Mark(_)
                    | Cmd::Pen
                    | Cmd::Hand(_)
                    | Cmd::Search
                    | Cmd::FindList
                    | Cmd::NextHit(_)
                    | Cmd::ExportText
                    | Cmd::Rotate
                    | Cmd::ViewMenu
                    | Cmd::PdfEdit
            )
        {
            return false;
        }
        if cmd == Cmd::PdfEdit {
            return self
                .nav
                .reading()
                .and_then(|i| tab(cx, i).pdf())
                .is_some_and(|s| s.meta.kind == DocumentKind::Pdf && !s.source.active);
        }
        if self.nav.reading().is_some_and(|id| {
            tab(cx, id).text().is_some_and(|s| {
                s.mode == ViewMode::Reading && s.file.borrow().rich == RichViewKind::Svg
            })
        }) && matches!(
            cmd,
            Cmd::Fit(_)
                | Cmd::Rotate
                | Cmd::PictureEdit
                | Cmd::Minimap
                | Cmd::PictureTool(
                    picture::Tool::Left
                        | picture::Tool::FlipX
                        | picture::Tool::FlipY
                        | picture::Tool::FreeRotate
                        | picture::Tool::Sampling
                )
        ) {
            return true;
        }
        let picture = self.nav.reading().and_then(|id| tab(cx, id).picture());
        // 菜单、命令面板与快捷键共用此处。混排也按整组只读处理，避免双页时
        // 由本地页打开的命令对另一侧的网络图片执行文件操作。
        let viewing = picture.filter(|p| !p.editor.active());
        match cmd {
            Cmd::RenameFile => {
                return self
                    .nav
                    .reading()
                    .is_some_and(|id| tab(cx, id).path().is_some());
            }
            Cmd::PictureExternal => {
                return viewing.is_some_and(|p| !p.online())
                    && app(cx).config.external_image_editor.is_some();
            }
            Cmd::PictureTool(picture::Tool::Sort | picture::Tool::Reverse) => {
                return viewing.is_some_and(|p| p.sortable());
            }
            Cmd::PictureEdit | Cmd::PictureBatch | Cmd::PictureTool(picture::Tool::Details) => {
                return viewing.is_some_and(|p| !p.online());
            }
            Cmd::PictureTool(picture::Tool::Layers) => {
                return viewing.is_some_and(|p| p.has_layers());
            }
            Cmd::PictureReload | Cmd::PictureTool(_) => return viewing.is_some(),
            _ => {}
        }
        if cmd == Cmd::Minimap
            && self.modal != Modal::Settings
            && let Some(id) = self.nav.reading()
        {
            let entry = tab(cx, id);
            if entry.picture().is_none() {
                return chrome_layout::RailKind::of(entry).is_some();
            }
        }
        if cmd == Cmd::SvgPreview {
            return self.nav.reading().is_some_and(|id| {
                tab(cx, id).text().is_some_and(|s| {
                    s.mode == ViewMode::Source && s.file.borrow().rich == RichViewKind::Svg
                })
            });
        }
        match cmd {
            Cmd::Split(id) => {
                return self.split.is_some()
                    || id.or(self.nav.active).is_some_and(|i| self.can_pair(i, cx));
            }
            Cmd::SplitLeft(id) | Cmd::SplitDown(id) => {
                return self.split.is_none() && self.can_pair(id, cx);
            }
            Cmd::MovePane(id) => {
                return self.split.as_ref().is_some_and(|s| s.pane_of(id).is_some());
            }
            Cmd::LinkPanes | Cmd::StackPanes => return self.split.is_some(),
            _ => {}
        }
        if cmd == Cmd::ImmersiveFullscreen {
            return !self.settings_only;
        }
        if cmd == Cmd::Borderless {
            return self.frame.bare
                || self.main_surface(cx).is_some()
                || self.nav.reading().is_some() && picture.is_none_or(|p| !p.editor.active());
        }
        if cmd == Cmd::Copy
            && let Some(p) = picture
        {
            return !p.editor.active();
        }
        // 树形阅览没有可写选区；保留保存、撤销和源码编辑，菜单与快捷键能力一致。
        if matches!(cmd, Cmd::Cut | Cmd::Paste | Cmd::All)
            && self.modal != Modal::Settings
            && self
                .nav
                .reading()
                .and_then(|id| tab(cx, id).text())
                .is_some_and(|s| s.structured() && !s.grid())
        {
            return false;
        }
        if cmd == Cmd::Wrap && self.modal != Modal::Settings {
            return self.nav.reading().is_some_and(|id| tab(cx, id).can_wrap());
        }
        if cmd == Cmd::Tree {
            return self
                .nav
                .reading()
                .is_some_and(|i| tab(cx, i).path().is_some())
                && picture.is_none_or(|s| !s.editor.active());
        }
        if picture.is_some()
            && self.modal != Modal::Settings
            && matches!(
                cmd,
                Cmd::Side
                    | Cmd::Drawer(_)
                    | Cmd::Scroll(_)
                    | Cmd::Gap(_)
                    | Cmd::Seam
                    | Cmd::ViewMenu
                    | Cmd::Presets
                    | Cmd::Hand(_)
                    | Cmd::FreeAnchor
                    | Cmd::Swap
                    | Cmd::AutoHud
                    | Cmd::Arrow { .. }
                    | Cmd::Wrap
                    | Cmd::LineNumbers
                    | Cmd::MarkdownLimitImages
            )
        {
            return false;
        }
        if self.modal == Modal::Settings
            && matches!(
                cmd,
                Cmd::Layout(_)
                    | Cmd::CoverPage
                    | Cmd::Order(_)
                    | Cmd::Scroll(_)
                    | Cmd::AutoHud
                    | Cmd::SetPaper(_)
                    | Cmd::FreeAnchor
                    | Cmd::Swap
                    | Cmd::Gap(_)
                    | Cmd::Seam
            )
        {
            return true;
        }
        self.nav.reading().is_none_or(|id| {
            let e = tab(cx, id);
            if e.pdf()
                .is_some_and(|s| s.meta.kind == DocumentKind::Presentation)
            {
                match cmd {
                    Cmd::SavePdf(copy) => return copy,
                    Cmd::Scroll(_) => return false,
                    _ => {}
                }
            }
            if e.flow().is_some()
                && matches!(
                    cmd,
                    Cmd::Hand(_)
                        | Cmd::ViewMenu
                        | Cmd::Scroll(_)
                        | Cmd::Gap(_)
                        | Cmd::Seam
                        | Cmd::AutoHud
                )
            {
                return false;
            }
            cmd.supported(e.capabilities())
        })
    }
    // 弹层、查找和窗口模式已消费各自的 Esc。暂态每次只退一层；
    // 无论哪一类标签，最终都由同一关闭计划检查未保存内容和托盘设置。
    fn exit_active_tab(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.drag.is_some() {
            self.cancel_ink(cx);
            self.cancel_interaction(cx);
            return;
        }
        if self.transferring.is_some() || self.editing_pdf(cx).is_some() {
            return;
        }
        if let Some(id) = self.nav.reading() {
            if tab(cx, id).picture().is_some_and(|p| p.editor.active()) {
                return;
            }
            if self.pen {
                self.pen = false;
                self.pen_style.erasing = false;
                return;
            }
            if self.flow_command(Cmd::Cancel, w, cx) {
                return;
            }
            if let Some(s) = tab_mut(cx, id).pdf_mut().filter(|s| !s.source.active) {
                if !s.selection.range.is_empty() || !s.selection.lines.is_empty() {
                    s.selection.clear();
                    return;
                }
                let page = s.current();
                if let Some(deck) = &mut s.deck
                    && deck.selected(page).is_some()
                {
                    deck.clear_selection();
                    return;
                }
                if s.error.take().is_some() {
                    return;
                }
            }
        }
        if self.clean {
            self.clean = false;
        } else if self.extensions.side.take().is_some() {
            w.focus(&self.focus, cx);
        } else if self.nav.home_overlay(cx) {
            self.toggle_home(w, cx);
        } else if self.nav.tabs.len() <= 1
            || self.preferences(cx).escape_action == config::EscapeAction::CloseWindow
        {
            self.close_plan(save::Target::Window, w, cx);
        } else if let Some(id) = self.nav.active {
            self.remove(id, false, w, cx);
        }
    }
    pub fn act(&mut self, cmd: Cmd, w: &mut Window, cx: &mut Context<Self>) {
        use Cmd::*;
        // 顶栏沿用 Go 的能力、焦点和模态清理；仅在挂载时选择不同的输入框宿主。
        let toolbar_go = cmd == ToolbarGo;
        let cmd = if toolbar_go { Go } else { cmd };
        // 命令可以直接换抽屉或进入 F10，不要把未提交的预览带到新端点。
        if matches!(self.drag, Some(Drag::TreeWidth(_))) {
            self.cancel_interaction(cx);
            if cmd == Cancel {
                return;
            }
        }
        if self.cancel_tab_drag(cx) {
            cx.notify();
            if cmd == Cancel {
                return;
            }
        }
        if app(cx).blocked() {
            return;
        }
        if self.closing.is_some() {
            return;
        }
        if self.paper_manager.is_some()
            && matches!(
                cmd,
                Cancel
                    | Appearance
                    | Shortcuts
                    | Reading
                    | Settings
                    | System
                    | Components
                    | Associations
                    | Mods
                    | About
                    | Workbench(_)
                    | ManagePaper(_)
            )
        {
            let editing = self.paper_draft.take().is_some();
            self.field = Default::default();
            self.scroll_motion = None;
            if !editing || cmd != Cancel {
                self.paper_manager = None;
            }
            if cmd == Cancel {
                cx.notify();
                return;
            }
        }
        if self.studio.is_some()
            && matches!(
                cmd,
                Cancel
                    | ManagePaper(_)
                    | Shortcuts
                    | Reading
                    | Settings
                    | System
                    | Components
                    | Associations
                    | Mods
                    | About
                    | Workbench(_)
            )
        {
            self.stop_studio(cx);
            if cmd == Cancel {
                cx.notify();
                return;
            }
        }
        if self.modal == Modal::Export {
            if cmd == Cancel {
                self.close_export(w, cx);
            }
            return;
        }
        if self.modal == Modal::Rename {
            if cmd == Cancel {
                self.cancel_rename(cx);
            }
            return;
        }
        if cmd == RenameFile {
            if matches!(self.modal, Modal::FileMenu | Modal::Palette) {
                self.modal = Modal::None;
                if let Some(path) = self.nav.reading().and_then(|id| tab(cx, id).path()) {
                    self.start_rename(path, None, w, cx);
                }
                return;
            }
            self.quick_rename(w, cx);
            return;
        }
        if self.modal.triggered_by(cmd) {
            self.modal = Modal::None;
            cx.notify();
            return;
        }
        if self.modal == Modal::Settings
            && self.settings_page == SettingsPage::Mods
            && self.plugin_page_command(cmd, w, cx)
        {
            return;
        }
        if self.font_picker.take().is_some() {
            self.field = Default::default();
            self.scroll_motion = None;
            self.drag = None;
            self.drag_button = MouseButton::Left;
            if cmd == Cancel {
                cx.notify();
                return;
            }
        }
        if self.settings_only && cmd == Cancel {
            w.remove_window();
            return;
        }
        if matches!(
            cmd,
            Cmd::Palette
                | Cmd::Search
                | Cmd::Desk
                | Cmd::Settings
                | Cmd::Go
                | Cmd::Favorites
                | Cmd::Workspaces
        ) {
            self.end_typing(cx);
        }
        // 贴图模式的倍率就是窗口尺寸，不改画布的全局/单图缩放偏好。
        if let Scale(k) = cmd
            && self.paper_scale(w, k, None)
        {
            return;
        }
        if self
            .nav
            .reading()
            .is_some_and(|id| tab(cx, id).flow_annotations())
        {
            if matches!(cmd, Flow(_) | Undo(_)) {
                return self.flow_action(cmd, w, cx);
            }
            if cmd == SwitchBook {
                let id = self.nav.reading().unwrap();
                if tab(cx, id).flow_dirty() {
                    return self.protect_flow(id, w, cx);
                }
                if !self.flush_flow(cx) {
                    return;
                }
            }
        }
        if self.pdf_command(cmd, w, cx) {
            return;
        }
        if !self.supports(cmd, cx) {
            if cmd == Print && self.nav.reading().is_some() {
                self.notify(tr("当前文档不支持打印。"), cx);
            }
            return;
        }
        if self.nav.home
            && matches!(cmd, Fit(_) | Zoom(_) | Scale(_))
            && let Some(id) = self.nav.active
            && tab(cx, id).file_plugin()
        {
            self.modal = Modal::None;
            if matches!(cmd, Fit(_) | Zoom(1.)) {
                self.choose_document_zoom(id, cmd, None, cx);
            } else {
                let z = match cmd {
                    Zoom(z) => z,
                    Scale(k) => tab(cx, id).zoom_factor() * k,
                    _ => unreachable!(),
                };
                if let TabContent::Extension(p) = &mut tab_mut(cx, id).content {
                    p.zoom_state.factor = Some(z.clamp(0.25, 5.));
                    p.zoom_state.manual = true;
                }
            }
            cx.notify();
            return;
        }
        // 插件也走同一个文档命令入口。只读的“提取文字”和演示文稿已由
        // supports 排除，不能误入可编辑文本的撤销通道或背后纸面的标注栈。
        let cmd = match cmd {
            Undo(redo)
                if self
                    .nav
                    .reading()
                    .is_some_and(|id| tab(cx, id).pdf().is_some()) =>
            {
                Mark(if redo {
                    annotations::Annotate::Redo
                } else {
                    annotations::Annotate::Undo
                })
            }
            _ => cmd,
        };
        self.picture_binding = None;
        self.shortcut_ui.cancel();
        // 保留当前会话并不意味着可在主页用 Ctrl+W、Ctrl+S 等修改它。
        if self.nav.home
            && matches!(
                cmd,
                Mode | Font(_)
                    | Encoding(_)
                    | SaveText(_)
                    | ExportText
                    | Cut
                    | Paste
                    | All
                    | Undo(_)
                    | ViewMenu
                    | DismissHud
                    | Arrow { .. }
                    | Drawer(_)
                    | Tear
                    | Hand(_)
                    | Pen
                    | SavePdf(_)
                    | Mark(_)
                    | Search
                    | Go
                    | Side
                    | Copy
                    | NextHit(_)
                    | Presets
                    | FindSelection
                    | FindList
                    | Prev
                    | Next
                    | Home
                    | End
                    | Zoom(_)
                    | Fit(_)
                    | Scale(_)
                    | Rotate
                    | Jump(_)
            )
        {
            return;
        }
        // 命令可能先于抬笔发生。Esc 明确放弃预览，其余命令应看到刚画出的那一笔，
        // 尤其不能让 Ctrl+Z 撤掉上一笔，或让 Ctrl+S 漏写最后一笔。
        if cmd != Cancel {
            self.finish_ink(cx);
        }
        if matches!(
            cmd,
            SaveAs | ExportDocument | SavePdf(_) | Mark(annotations::Annotate::Save)
        ) && let Modal::Note(key) = self.modal
        {
            // 备注框的回车和直接保存走同一条提交路径。空值、输入法组词或提交失败时
            // 留在输入框，不能关框后用旧数据写回并提示成功。
            if !self.commit_note(key, cx) || !matches!(cmd, SaveAs | ExportDocument | SavePdf(_)) {
                return;
            }
        }
        // 在任意标签上都可修改全局滚轮偏好；只有正在显示的 PDF 纸面需要刹车。
        if matches!(cmd, Hand(_) | Pen | Swap)
            && let Some(id) = self.nav.reading()
            && tab(cx, id).pdf().is_some_and(|s| !s.source.active)
        {
            edit(cx, id).freeze();
            state(cx).remember(id);
        }
        if matches!(
            cmd,
            FileMenu
                | Favorites
                | Workspaces
                | ThemeMenu
                | Components
                | About
                | Associations
                | Shortcuts
                | Settings
                | Reading
                | Mods
                | System
                | Palette
                | Search
                | Desk
        ) {
            self.finish_block(cx);
        }
        if !self.settings_only {
            if matches!(cmd, ManagePaper(_)) {
                let group = app(cx).routing.scope(self.entity_id).map(str::to_owned);
                self.modal = Modal::None;
                cx.spawn(async move |_, cx| show_settings_command(group, cmd, cx).await)
                    .detach();
                cx.notify();
                return;
            }
            if let Workbench(surface) = cmd {
                let group = app(cx).routing.scope(self.entity_id).map(str::to_owned);
                self.modal = Modal::None;
                cx.spawn(async move |_, cx| {
                    show_settings(group, SettingsPage::Workbench, Some(surface), cx).await
                })
                .detach();
                cx.notify();
                return;
            }
            let page = match cmd {
                Shortcuts => Some(SettingsPage::Shortcuts),
                Reading | Settings => Some(SettingsPage::Reading),
                Appearance => Some(SettingsPage::Appearance),
                System => Some(SettingsPage::System),
                Components => Some(SettingsPage::Components),
                About => Some(SettingsPage::About),
                Associations => Some(SettingsPage::Associations),
                Mods => Some(SettingsPage::Mods),
                _ => None,
            };
            if let Some(page) = page {
                let r = &app(cx).routing;
                if r.open_settings(r.name(w).map(str::to_owned), page) {
                    self.modal = Modal::None;
                    w.focus(&self.focus, cx);
                    cx.notify();
                    return;
                }
            }
        }
        let old = self.modal;
        if matches!(old, Modal::Settings | Modal::Palette) {
            w.focus(&self.focus, cx);
        }
        self.modal = Modal::None;
        self.failed_deck = None;
        self.message = None;
        // 完整设置、对话框与保存流程需要普通窗口的可用面积，贴图小窗不硬塞。
        if matches!(
            cmd,
            Settings
                | Shortcuts
                | Reading
                | System
                | Components
                | About
                | Associations
                | Mods
                | Favorites
                | Workspaces
                | Palette
                | Presets
                | ThemeMenu
                | FileMenu
        ) {
            self.frame.bare = false;
        }
        if matches!(cmd, Tree | Side | Drawer(_))
            || (cmd == PictureEdit && !self.preferences(cx).edit_image_in_new_window)
        {
            self.leave_split(w, cx);
            self.frame.bare = false;
        }
        match cmd {
            ToggleVerticalTabs | TabPin | TabHover | TabWidth(_) => {
                self.tab_preference(cmd, cx);
                if old == Modal::Settings {
                    self.modal = old;
                }
            }
            SmartTabs => self.organize_tabs(true, false, cx),
            AllTabs => self.all_tabs(w, cx),
            WorkspaceMenu => self.modal = Modal::WorkspaceMenu,
            Workspaces => {
                if old != Modal::Workspaces {
                    self.show_workspaces(w, cx);
                }
            }
            Favorites => {
                if old != Modal::Favorites {
                    self.show_shelf(w, cx);
                }
            }
            Split(id) => self.pair(id, w, cx),
            SplitLeft(id) => self.insert_column(id, 0, false, w, cx),
            SplitDown(id) => self.insert_column(id, 1, true, w, cx),
            MovePane(id) => {
                if let Some(s) = &self.split
                    && let Some(i) = s.pane_of(id)
                {
                    let target = (i + 1) % s.panes.len();
                    self.move_to_pane(id, target, s.panes[target].tabs.len(), w, cx);
                }
            }
            ImmersiveFullscreen => self.toggle_app_fullscreen(w, cx),
            Cancel if matches!(old, Modal::Search | Modal::None) && self.find_open(cx) => {
                self.close_find(cx);
            }
            Cancel
                if old == Modal::None && (self.app_fullscreen() || self.fullscreen.after_paper) =>
            {
                self.leave_app_fullscreen(w);
            }
            Cancel if old == Modal::None && self.fullscreen.paper_after.take().is_some() => {}
            Borderless if self.app_fullscreen() || self.fullscreen.after_paper => {
                self.switch_to_paper(w, cx)
            }
            Borderless if self.fullscreen.paper_after.take().is_some() => {}
            Cancel | Borderless if self.fullscreen.exit_command(cmd, old) => {
                self.leave_view_fullscreen(w);
            }
            Borderless if self.main_surface(cx).is_some() => {
                self.extensions.immersive = if self.immersive_view(cx) {
                    None
                } else {
                    self.main_surface(cx).map(|(slot, _)| slot)
                };
            }
            Cancel if old == Modal::None && self.extensions.immersive.is_some() => {
                self.extensions.immersive = None;
            }
            Borderless | LockWindow | Topmost => self.toggle_window(cmd, w, cx),
            SvgPreview => self.toggle_mode(w, cx),
            WebSearch => {
                if let Some(id) = self.nav.reading() {
                    let selection = tab(cx, id).selection();
                    if let Some(url) = search_url(&selection) {
                        cx.open_url(&url);
                    } else {
                        self.notify(tr("请先选中文字"), cx);
                    }
                }
            }
            Cancel if old == Modal::None && self.frame.bare => {
                self.toggle_window(Borderless, w, cx)
            }
            Quit => self.close_plan(save::Target::Quit, w, cx),
            ThemeMenu => self.modal = Modal::ThemeMenu,
            FileMenu => self.modal = Modal::FileMenu,
            Components => {
                self.modal = Modal::Settings;
                self.settings_page = SettingsPage::Components;
                components::detect(cx);
            }
            About => {
                self.modal = Modal::Settings;
                self.settings_page = SettingsPage::About;
                // 复用已有设置窗口时，更新提醒也应回到页首，而不是停在上次的赞赏码。
                self.scroll_motion = None;
                self.settings_scroll[SettingsPage::About as usize].set_offset(Default::default());
            }
            Associations => {
                self.modal = Modal::Settings;
                self.settings_page = SettingsPage::Associations;
                self.refresh_associations(cx);
            }
            Update(op) => {
                self.modal = Modal::Settings;
                self.update_command(op, w, cx);
            }
            Backup(import) => {
                if old == Modal::Settings {
                    self.modal = old;
                }
                self.choose_backup(import, w, cx);
            }
            CopyPath(id) | Reveal(id) => {
                if let Some(path) = app(cx).sessions.get(&id).and_then(TabEntry::path) {
                    if matches!(cmd, Reveal(_)) {
                        cx.reveal_path(&path);
                    } else {
                        state(cx).next_copy();
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                            path.display().to_string(),
                        ));
                        self.notify(tr("已复制文件路径"), cx);
                    }
                }
            }
            BarsToggle if self.toggle_view_bars(cx) => {
                if !self.bars_collapsed(cx) {
                    self.toolbar_folded = false;
                }
            }
            BarsToggle => {
                if self.bars_collapsed(cx) {
                    self.toolbar_folded = false;
                }
                set_pref_leaf(cx, "bars_collapsed", !prefs(cx).bars_collapsed);
                app(cx).save();
                if self.hud_visible(cx) {
                    self.pulse_hud(cx);
                }
                self.reveal = true;
                cx.refresh_windows();
            }
            NewHome => {
                let id = self.append_home(cx);
                self.activate(id, w, cx);
            }
            NewDraft(ext) => {
                // 跨窗口按实际占用的草稿名去重，关掉中间一份也不会有两个同名标签。
                let used: HashSet<_> = app(cx)
                    .sessions
                    .values()
                    .filter_map(TabEntry::text)
                    .filter(|s| s.file.borrow().path.is_none())
                    .map(|s| s.file.borrow().title())
                    .collect();
                let name = (1..)
                    .map(|i| TextFile::draft_name(ext, i))
                    .find(|title| !used.contains(title))
                    .unwrap();
                match TextFile::draft(name) {
                    Ok(file) => self.add_text(
                        std::rc::Rc::new(std::cell::RefCell::new(file)),
                        true,
                        false,
                        self.current_home(cx).map(|home| tree::Destination {
                            slot: Some(home),
                            tree: None,
                            switch_book: false,
                        }),
                        w,
                        cx,
                    ),
                    Err(e) => self.notify(trf!("无法创建文档：{e:#}", [e]), cx),
                }
            }
            Mode => self.toggle_mode(w, cx),
            SwitchBook => {
                if let Some(id) = self.nav.reading()
                    && let Some(engine) = tab(cx, id).other_book_engine()
                    && let Some(path) = tab(cx, id).path()
                {
                    if tab(cx, id).dirty(&app(cx).notes) {
                        return self.notify(tr("请先保存标注，再切换阅读引擎。"), cx);
                    }
                    self.load_at(
                        vec![path],
                        None,
                        tree::OpenAt::Book(Some(id), engine),
                        w,
                        cx,
                    );
                }
            }
            Encoding(mode) => self.modal = Modal::EncodingMenu(mode),
            LineNumbers | Margin(_) | Wrap | MarkdownLimitImages => {
                match cmd {
                    Margin(n) => set_pref_leaf(cx, "reading_margin_pct", n.min(35)),
                    MarkdownLimitImages => set_pref_leaf(
                        cx,
                        "markdown_limit_images",
                        !prefs(cx).markdown_limit_images,
                    ),
                    LineNumbers => {
                        set_pref_leaf(cx, "reading_line_numbers", !prefs(cx).reading_line_numbers)
                    }
                    _ => {
                        let mut enabled = prefs(cx).source_word_wrap;
                        if old != Modal::Settings
                            && let Some(id) = self.nav.reading()
                        {
                            enabled = tab(cx, id).effective_wrap(enabled);
                            if let Some(f) = tab_mut(cx, id).flow_mut()
                                && f.zoom_mode == Some(config::PictureZoomMode::FitWidth)
                            {
                                f.zoom_mode = None;
                            }
                        }
                        set_pref_leaf(cx, "source_word_wrap", !enabled)
                    }
                }
                app(cx).save();
                if let Margin(n) = cmd
                    && old != Modal::Settings
                {
                    self.notify(trf!("左右留白 {}%", n.min(35)), cx);
                }
                if old == Modal::Settings {
                    self.modal = old;
                }
                cx.refresh_windows();
            }
            Workbench(surface) => {
                self.modal = Modal::Settings;
                self.settings_page = SettingsPage::Workbench;
                self.switch_surface(surface, cx);
            }
            BarSide(side) => {
                self.modal = Modal::Settings;
                set_pref_leaf(cx, "extension_bar_side", side);
                app(cx).save();
                cx.refresh_windows();
            }
            PaperMenu => self.show_paper_menu(false, w, cx),
            ManagePaper(picture) => {
                self.modal = Modal::Settings;
                self.settings_page = SettingsPage::Appearance;
                self.paper_manager = Some(picture);
                self.settings_scroll[SettingsPage::Appearance as usize]
                    .set_offset(Default::default());
            }
            Appearance => {
                self.modal = Modal::Settings;
                self.settings_page = SettingsPage::Appearance;
            }
            DataFolder => {
                self.modal = Modal::Settings;
                if let Some(dir) = &app(cx).data_dir
                    && std::fs::create_dir_all(dir).is_ok()
                {
                    cx.open_with_system(dir);
                } else {
                    self.notify(tr("无法打开用户数据目录"), cx);
                }
            }
            PickImageEditor | ClearImageEditor => {
                self.modal = Modal::Settings;
                if cmd == ClearImageEditor {
                    state(cx).config.external_image_editor = None;
                    app(cx).save();
                    cx.refresh_windows();
                } else {
                    self.pick_image_editor(None, w, cx);
                }
            }
            PickFont(role) => {
                self.modal = Modal::Settings;
                self.font_picker = Some(role);
                self.field = Default::default();
                self.fonts_scroll.set_offset(Default::default());
                font_index::load(cx);
                w.focus(&self.focus, cx);
            }
            ResetFont(role) => {
                self.modal = Modal::Settings;
                self.set_font(role, String::new(), cx);
            }
            DefaultSize(delta) => {
                self.modal = Modal::Settings;
                set_pref_leaf(
                    cx,
                    "content_font_size",
                    reading_size(prefs(cx).content_font_size, delta),
                );
                app(cx).save();
                cx.refresh_windows();
            }
            UiFont(delta) => {
                if old == Modal::Settings {
                    self.modal = old;
                }
                let c = prefs(cx);
                let scale = if delta == 0 {
                    1.
                } else {
                    ((c.ui_font_scale * 100.).round() + delta as f32 * 5.).clamp(85., 140.) / 100.
                };
                set_pref_leaf(cx, "ui_font_scale", scale);
                app(cx).save();
                cx.refresh_windows();
            }
            Font(delta) => self.font_step(delta, w, cx),
            SaveAs | ExportDocument => self.begin_output(cmd == SaveAs, w, cx),
            SaveText(copy) => {
                if let Some(id) = self.nav.reading() {
                    self.save_text(id, copy, w, cx)
                }
            }
            ExportText => {
                if let Some(id) = self.nav.reading() {
                    self.export_pdf_text(id, w, cx)
                }
            }
            Cancel => {
                if old == Modal::None {
                    self.exit_active_tab(w, cx);
                }
            }
            PictureTool(picture::Tool::FreeRotate) => self.open_rotation(w, cx),
            PictureTool(picture::Tool::Sampling) => {
                self.modal = Modal::PictureMenu(picture::Tool::Sampling, w.mouse_position().x)
            }
            Fit(_) | Zoom(1.)
                if self
                    .nav
                    .reading()
                    .is_some_and(|id| tab(cx, id).picture().is_none()) =>
            {
                let id = self.nav.reading().unwrap();
                self.choose_document_zoom(id, cmd, None, cx);
                state(cx).remember(id);
            }
            _ if self.picture_command(cmd, old, w, cx) => {}
            _ if self.flow_command(cmd, w, cx) => {}
            Desk => self.toggle_home(w, cx),
            Deselect => {
                if let Some(id) = self.nav.reading() {
                    edit(cx, id).selection.clear();
                }
            }
            FindSelection => {
                if let Some(id) = self.nav.active {
                    let sel = &doc(cx, id).selection;
                    if let Some((_, text)) = &sel.text
                        && let Some(query) = text.selection(sel.range.clone())
                    {
                        self.focus_find(id, w, cx);
                        self.field.set(query.trim());
                        self.search(false, cx);
                    }
                }
            }
            Mark(action) => self.annotate(action, w, cx),
            // Esc、切换标签及点空白处只收起备注。唯有原备注框上的放弃按钮可丢弃该稿。
            DiscardNote => {
                if let (Modal::Note(key), Some((id, book))) = (old, self.note_owner)
                    && self.nav.reading() == Some(id)
                    && let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::pdf_mut)
                    && s.meta.id == book
                    && s.note_draft
                        .as_ref()
                        .is_some_and(|d| d.key == key && d.book == book)
                {
                    s.note_draft = None;
                }
            }
            Shortcuts => {
                self.settings_page = SettingsPage::Shortcuts;
                self.modal = Modal::Settings;
            }
            Print => self.print_document(w, cx),
            Open | OpenSeparate => self.choose(cmd == OpenSeparate, w, cx),
            OpenDirectory => self.choose_directory(w, cx),
            Tree => {
                self.toggle_tree(cx);
                self.remember_drawer(true, cx);
            }
            Close => {
                if let Some(id) = self.nav.active
                    && (!self.nav.home || tab(cx, id).is_surface())
                {
                    self.remove(id, false, w, cx);
                }
            }
            NextTab(back) => {
                // 快捷键和栏内点击使用相同顺序，不越过隔条改变另一栏。
                if let Some(id) = self.nav.active {
                    let tabs = self.tabs_for(id);
                    if let Some(i) = tabs.iter().position(|&t| t == id) {
                        let n = tabs.len();
                        self.activate(tabs[(i + if back { n - 1 } else { 1 }) % n], w, cx);
                    }
                }
            }
            Tear => {
                if let Some(id) = self.nav.active {
                    self.tear(id, point(px(84.), px(76.)), w, cx);
                }
            }
            Hand(hand) => {
                self.hand = hand;
                self.pen = false;
            }
            Pen => {
                self.hand = false;
                self.pen = !self.pen;
                self.pen_style.erasing = false;
                if let Some(id) = self.nav.reading() {
                    edit(cx, id).selection.clear();
                }
            }
            PdfEdit => self.start_pdf_edit(w, cx),
            SavePdf(copy) => self.save_pdf(copy, w, cx),
            Mods | System => {
                // show_settings 新建和复用都经此入口；同一页再次被唤起也给出定位反馈。
                let entering = cmd == Mods
                    && self.market.open
                    && (old != Modal::Settings || self.settings_page != SettingsPage::Mods);
                if cmd == Mods {
                    self.ui.mods_entry = Default::default();
                    w.focus(&self.focus, cx);
                }
                self.modal = Modal::Settings;
                self.settings_page = if cmd == Mods {
                    SettingsPage::Mods
                } else {
                    SettingsPage::System
                };
                if entering {
                    self.enter_market(w, cx);
                }
            }
            ResetPrefs(global) => {
                self.modal = Modal::Settings;
                self.confirm_reset(global, w, cx);
            }
            Prefer(pref) => {
                self.modal = Modal::Settings;
                let name = app(cx).routing.name(w).map(str::to_string);
                if let Err(e) = pref.apply(state(cx), name.as_deref()) {
                    let msg = if matches!(
                        pref,
                        Preference::Language(_)
                            | Preference::FullscreenHover
                            | Preference::ToolbarCollapseButton
                            | Preference::HudCollapseButton
                            | Preference::FitMargin
                            | Preference::RememberZoom
                            | Preference::BoundaryHint
                            | Preference::OutlineTicks
                    ) {
                        e.to_string()
                    } else {
                        trf!("无法更新开机启动项：{e}", [e])
                    };
                    self.notify(msg, cx);
                }
                cx.refresh_windows();
            }
            Toggle(i) => {
                self.modal = Modal::Settings;
                mods::toggle(i, cx);
            }
            Reload => {
                self.modal = Modal::Settings;
                mods::reload(cx);
            }
            Folder => {
                self.modal = Modal::Settings;
                self.open_folder(cx);
            }
            Run(i, j) => self.run_plugin(i, j, w, cx),
            OpenView(i, j) => self.open_view(i, j, w, cx),
            ViewDefault(i, j) => {
                self.modal = Modal::Settings;
                extensions::choose_default(i, j, cx);
            }
            UseNative => {
                if let Some(id) = self.nav.active
                    && let TabContent::Extension(page) = &tab(cx, id).content
                    && let Some(path) = page.path.clone()
                {
                    self.load_at(vec![path], None, tree::OpenAt::Native, w, cx);
                }
            }
            ExtensionBar(policy) => {
                self.modal = Modal::Settings;
                set_pref_leaf(cx, "extension_bar", policy);
                app(cx).save();
                cx.refresh_windows();
            }
            FoldExtensions => self
                .extensions
                .bar
                .toggle(prefs(cx).extension_bar, app(cx).mods.launchers.len()),
            ViewHome(i, j) => {
                self.modal = Modal::Settings;
                extensions::choose_home(i, j, cx);
            }
            Side => {
                let switch = self.drawer == tree::DRAWER;
                if switch {
                    self.drawer = 0;
                    self.side = true;
                } else {
                    self.side = !self.side;
                }
                if let Some(id) = self.nav.reading() {
                    self.adapt_drawer(id, cx);
                }
                self.remember_drawer(switch, cx);
                self.list_page = None;
            }
            Drawer(i) => {
                // 旧入口只存在于抽屉内；根层按钮也要能唤起尚未展开的抽屉。
                self.clean = false;
                self.side = true;
                if self.drawer != i {
                    self.list = Default::default();
                }
                self.drawer = i;
                self.remember_drawer(true, cx);
                self.list_page = None;
            }
            Settings | Reading => {
                if old != Modal::Settings
                    || self.settings_page != SettingsPage::Reading
                    || cmd == Reading
                {
                    self.settings_page = SettingsPage::Reading;
                    self.modal = Modal::Settings;
                }
            }
            BookStep(n) => {
                if let Some(id) = self.nav.reading() {
                    self.step_book(id, n, cx)
                }
            }
            Palette | Extensions(_) | Search | Go => {
                self.placement = if let Extensions(place) = cmd {
                    Some(place)
                } else {
                    None
                };
                if matches!(cmd, Search | Go) && self.nav.active.is_none() {
                    return;
                }
                if cmd == Search
                    && let Some(id) = self.nav.reading()
                {
                    if tab(cx, id).text().is_some_and(|s| {
                        s.mode == ViewMode::Reading
                            && matches!(
                                s.file.borrow().rich,
                                RichViewKind::Svg | RichViewKind::Html
                            )
                    }) {
                        self.toggle_mode(w, cx);
                    }
                    self.focus_find(id, w, cx);
                } else if cmd == Go {
                    self.start_page(toolbar_go, w, cx);
                } else {
                    self.modal = Modal::Palette;
                    self.field = Field::default();
                }
                self.choice = 0;
                w.focus(&self.focus, cx);
            }
            ViewMenu => self.modal = Modal::ViewMenu,
            StackPanes | LinkPanes => {
                if let Some(s) = self.split.as_mut() {
                    s.toggle(cmd == StackPanes);
                }
            }
            DismissHud if self.app_fullscreen() => self.hide_reading_tools(cx),
            DismissHud
                if self
                    .nav
                    .reading()
                    .is_some_and(|i| tab(cx, i).reader_pin(self.preferences(cx)).is_some()) =>
            {
                self.fold_reader(cx)
            }
            DismissHud => self.dismiss_hud(),
            Presets => self.modal = Modal::Presets,
            NextHit(back) => {
                if old != Modal::Search
                    && let Some(id) = self.nav.reading()
                {
                    self.finish_block(cx);
                    self.focus_find(id, w, cx);
                } else {
                    self.modal = Modal::Search;
                }
                self.search(back, cx);
            }
            FindList => {
                self.modal = old;
                self.toggle_find(cx);
            }
            Layout(_) | CoverPage | Order(_) if old != Modal::Settings => {
                if let Some(id) = self.nav.reading() {
                    let prefs = self.preferences(cx);
                    let (scroll, remember) = (prefs.scroll_mode, prefs.restore_reading_position);
                    if let Some(s) = tab_mut(cx, id).pdf_mut() {
                        s.change_spread(cmd, scroll);
                        if remember {
                            let path = s.meta.path.clone();
                            s.spread.remember(path, &mut state(cx).config);
                            app(cx).save();
                        }
                        self.reset_hud_page();
                        if old == Modal::ViewMenu {
                            self.modal = old;
                        }
                    }
                }
            }
            // 菜单传回原策略表示只展开工具栏，不能把继承的策略保存成工作区覆盖。
            Toolbar(v)
                if old != Modal::Settings
                    && self.toolbar_folded
                    && v == prefs(cx).toolbar
                    && v.visible(self.clean && !self.nav.home) =>
            {
                self.set_toolbar_folded(false, cx);
            }
            Layout(_) | CoverPage | Order(_) | Scroll(_) | AutoHud | PinReaderHud
            | ToolbarCounter | Minimap | SelectionBar | FreeAnchor | Seam | Gap(_) | Swap
            | Budget(_) | Theme(_) | FollowSystemTheme | ThemeMode(_) | SetPaper(_)
            | Toolbar(_) | Hud(_) => {
                let a = state(cx);
                let scope = a.routing.name(w);
                let previous = a.config.clone();
                let c = previous.prefs(scope);
                let result = match cmd {
                    Toolbar(v) => a.config.set_leaf(scope, "toolbar", v),
                    Hud(v) => a.config.set_leaf(scope, "hud", v),
                    PinReaderHud => {
                        // 直接写当前作用域的一片叶子，不走 Prefer 的设置弹窗。
                        let Some((key, pinned)) = self
                            .nav
                            .reading()
                            .and_then(|id| a.sessions.get(&id)?.reader_pin(c))
                        else {
                            return;
                        };
                        a.config.set_leaf(scope, key, !pinned)
                    }
                    ToolbarCounter => a.config.set_leaf(
                        scope,
                        "show_toolbar_page_counter",
                        !c.show_toolbar_page_counter,
                    ),
                    AutoHud => a.config.set_leaf(
                        scope,
                        "show_hud_on_page_change",
                        !c.show_hud_on_page_change,
                    ),
                    Layout(v) => a.config.set_leaf(scope, "page_layout", v),
                    CoverPage => {
                        a.config
                            .set_leaf(scope, "double_cover_page", !c.double_cover_page)
                    }
                    Order(v) => a.config.set_leaf(scope, "spread_order", v),
                    Scroll(v) => a.config.set_leaf(scope, "scroll_mode", v),
                    Gap(v) => a.config.set_leaf(scope, "page_gap", v),
                    Seam => {
                        a.config
                            .set_leaf(scope, "page_gap", if c.page_gap > 0. { 0. } else { 12. })
                    }
                    FreeAnchor => a
                        .config
                        .set_leaf(scope, "free_zoom_anchor", !c.free_zoom_anchor),
                    Minimap => a.config.set_leaf(scope, "minimap_rail", !c.minimap_rail),
                    SelectionBar => {
                        a.config
                            .set_leaf(scope, "show_selection_bar", !c.show_selection_bar)
                    }
                    Swap => a
                        .config
                        .set_leaf(scope, "swap_wheel_zoom", !c.swap_wheel_zoom),
                    Budget(mb) => {
                        a.config.cache_limit_mb = mb;
                        Ok(())
                    }
                    SetPaper(choice) => {
                        if let PaperChoice::Preset(id) = choice
                            && a.config.paper(id).is_none()
                        {
                            return self.notify(tr("找不到此纸面预设，暂用默认显示。"), cx);
                        }
                        a.config.set_leaf(scope, "paper_preset", choice)
                    }
                    ThemeMode(mode) => choose_mode(&mut a.config, scope, mode),
                    FollowSystemTheme => {
                        a.config
                            .set_leaf(scope, "follow_system_theme", !c.follow_system_theme)
                    }
                    Theme(key) => {
                        let Some(id) = a
                            .mods
                            .theme_ids
                            .get(key)
                            .filter(|id| a.mods.themes.iter().any(|t| t.id == **id))
                        else {
                            return;
                        };
                        choose_theme(&mut a.config, scope, id)
                    }
                    _ => unreachable!(),
                };
                if let Err(e) = result {
                    return self.notify(e.to_string(), cx);
                }
                a.sync_preferences(&previous);
                if matches!(cmd, Layout(_) | CoverPage | Order(_) | Scroll(_)) {
                    self.reset_hud_page();
                }
                if let Budget(mb) = cmd {
                    TextureCache::resize(mb, w, cx);
                }
                if old == Modal::Settings
                    || (old == Modal::ThemeMenu && matches!(cmd, ThemeMode(_)))
                    || (old == Modal::ViewMenu
                        && matches!(
                            cmd,
                            Layout(_) | CoverPage | Order(_) | Scroll(_) | Seam | Gap(_)
                        ))
                {
                    self.modal = old;
                }
                app(cx).save();
                cx.refresh_windows();
            }
            _ => {
                let Some(id) = self.nav.active else {
                    cx.notify();
                    return;
                };
                if tab(cx, id).pdf().is_none() {
                    return;
                }
                let in_draft = self.editing_pdf(cx).is_some();
                let s = edit(cx, id);
                let start = s.displayed();
                match cmd {
                    Copy => {
                        if !self.frame.bare
                            && !self.clean
                            && let Some(text) =
                                s.deck.as_ref().and_then(|d| d.selected(s.current()))
                        {
                            state(cx).next_copy();
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                            return self.notify(tr("已复制选中文字"), cx);
                        }
                        let sel = &s.selection;
                        if let Some((_, text)) = &sel.text
                            && let Some(str) = text.selection(sel.range.clone())
                            && !str.is_empty()
                        {
                            input::copy_text(cx, str);
                            // 复制只读选区，保留文字范围和行框，供紧接着的划线或备注使用。
                            self.notify(tr("已复制选中文字"), cx);
                        }
                        return;
                    }
                    Prev | Next => {
                        s.step_page(cmd == Next);
                    }
                    Arrow {
                        horizontal,
                        positive,
                    } => {
                        let delta = if positive { 1. } else { -1. };
                        let b = s.extent(start.zoom());
                        if horizontal && b.width <= s.dimensions.0 {
                            if s.capabilities().paginated {
                                s.step_page(positive != s.layout.rtl());
                            }
                        } else {
                            s.roll(
                                if horizontal { (delta, 0.) } else { (0., delta) },
                                Instant::now(),
                            );
                            AppState::remember_soon(id, cx);
                            cx.notify();
                            return;
                        }
                    }
                    Home => s.jump(0),
                    End => s.jump(s.meta.pages.len() - 1),
                    Jump(i) => {
                        if !in_draft {
                            s.remember_jump();
                        }
                        s.jump(i)
                    }
                    Rotate => s.rotate(),
                    Fit(width) => s.fit(width),
                    Zoom(z) => s.zoom(z),
                    Scale(k) => s.zoom(s.view.zoom() * k),
                    _ => unreachable!(),
                }
                if cmd == Rotate {
                    s.stop_input();
                } else {
                    s.animate_to(start);
                }
                s.advance();
                state(cx).remember(id);
            }
        }
        // 跳页只按实际显示页变化唤醒，不能在命令发出时绕过关闭开关。
        if matches!(cmd, Fit(_) | Scale(_) | Zoom(_))
            && let Some(id) = self.nav.reading()
        {
            if matches!(cmd, Scale(_) | Zoom(_)) && cmd != Zoom(1.) {
                self.manual_zoom(id, cx);
            }
            self.zoom_feedback(id, cx);
        } else if matches!(cmd, Hud(_))
            || (cmd == Go
                && !toolbar_go
                && self
                    .nav
                    .reading()
                    .is_some_and(|id| tab(cx, id).reader_pin(self.preferences(cx)).is_none()))
        {
            // 阅读栏输入框自身就是常显条件；关闭时按指针位置退场，不能残留 Go 的计时器。
            self.pulse_hud(cx);
        }
        cx.notify();
    }

    fn key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        self.cancel_reading_click();
        if app(cx).blocked() {
            return;
        }
        #[cfg(windows)]
        {
            let k = &e.keystroke;
            if !self.settings_only
                && !app(cx).isolated()
                && k.modifiers.control
                && !k.modifiers.alt
                && !k.modifiers.platform
                && matches!(k.key.as_str(), "," | "，" | "comma" | "<" | "＜")
                && (e.is_held || !shortcut::claim_axis())
            {
                cx.stop_propagation();
                return;
            }
        }
        self.physical_key(e, w, cx);
    }

    pub(crate) fn physical_key(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 搜索框仍有焦点时，第一次 Esc 只撤销调宽，不清空查询或放弃输入法组词。
        if e.keystroke.key == "escape" && matches!(self.drag, Some(Drag::TreeWidth(_))) {
            self.cancel_interaction(cx);
            w.prevent_default();
            cx.stop_propagation();
            return;
        }
        if app(cx).blocked() {
            return;
        }
        if self.closing.is_none() && self.modal == Modal::Export {
            let k = &e.keystroke;
            if !self.field.is_composing() {
                if k.key == "escape" && !e.is_held {
                    self.close_export(w, cx);
                } else if k.key == "enter" && !e.is_held {
                    self.submit_output(w, cx);
                } else if self.typing() {
                    self.edit_key(&k.key, k.modifiers.control && !k.modifiers.alt, w, cx);
                    return;
                }
            }
            cx.stop_propagation();
            return;
        }
        if self.closing.is_none() && self.search_key(e, w, cx) {
            return;
        }
        // 色盘的 HEX 输入优先于任何改键和下面的图片、PDF 文字编辑器。
        if self.brush.is_some() && self.closing.is_none() {
            return self.brush_key(e, w, cx);
        }
        // 用户即使重绑了普通“取消”，物理 Esc 仍是沉浸模式的安全出口。
        if self.app_fullscreen() && e.keystroke.key == "escape" {
            if !e.is_held {
                self.dispatch_key(e, w, cx);
            }
            cx.stop_propagation();
            return;
        }
        // 录制和看图翻页都读取物理键。先于改键映射，避免把刚换掉的旧键再解释一次。
        if self.closing.is_none()
            && (self.capture_shortcut(e, cx) || self.picture_physical_key(e, w, cx))
        {
            w.prevent_default();
            cx.stop_propagation();
            return;
        }
        let Some(logical) = self.logical_key(e, cx) else {
            cx.stop_propagation();
            return;
        };
        let mapped = matches!(logical, std::borrow::Cow::Owned(_));
        if mapped {
            // 自定义字母键只在非输入态接管，不得再次作为 WM_CHAR 写入文档。
            w.prevent_default();
        }
        self.dispatch_key(&logical, w, cx);
    }

    fn dispatch_key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        use Cmd::*;
        let k = &e.keystroke;
        let key = k.key.as_str();
        let shift = k.modifiers.shift;
        if app(cx).blocked() {
            return;
        }
        // 自动重复不能穿透刚退出的层，也不能取消刚弹出的保存确认。
        if key == "escape" && e.is_held {
            cx.stop_propagation();
            return;
        }
        if self.closing.is_some() {
            if key == "escape" {
                self.cancel_close(cx);
            } else if key == "enter" && !e.is_held {
                self.confirm_close(true, w, cx);
            }
            cx.stop_propagation();
            return;
        }
        if (matches!(self.modal, Modal::FlowNote(_)) || key == "escape" && self.typing())
            && self.field.is_composing()
        {
            return;
        }
        if key == "s"
            && !shift
            && k.modifiers.control
            && !k.modifiers.alt
            && self.brush.is_none()
            && matches!(self.modal, Modal::None | Modal::FlowNote(_))
            && self.nav.reading().is_some_and(|id| {
                tab(cx, id).flow_annotations()
                    && (self.modal == Modal::FlowNote(id) || tab(cx, id).flow_dirty())
            })
        {
            if !e.is_held {
                self.act(Flow(flow_notes::Action::Save), w, cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.modal == Modal::Rename {
            if !self.field.is_composing() {
                match key {
                    "escape" if !e.is_held => self.cancel_rename(cx),
                    "enter" if !e.is_held => self.confirm_rename(w, cx),
                    _ => {
                        self.edit_key(key, k.modifiers.control && !k.modifiers.alt, w, cx);
                        return;
                    }
                }
                cx.stop_propagation();
            }
            return;
        }
        if key == "f2" && k.modifiers == gpui::Modifiers::default() && !self.cell_focused(cx) {
            if !e.is_held {
                self.quick_rename(w, cx);
            }
            cx.stop_propagation();
            return;
        }
        if key == "f11"
            && k.modifiers.control
            && shift
            && !k.modifiers.alt
            && !k.modifiers.platform
            && self.modal == Modal::None
            && !self.settings_only
        {
            if !e.is_held {
                self.act(ImmersiveFullscreen, w, cx);
            }
            cx.stop_propagation();
            return;
        }
        // 原位文字独占输入端点，普通字符必须继续交给系统，不能再落到阅读快捷键。
        if self.modal == Modal::None
            && self.brush.is_none()
            && let Some(id) = self.nav.reading()
            && tab(cx, id).picture().is_some_and(|p| p.editor.typing())
            && !(k.modifiers.control && matches!(key, "w" | "q" | "tab"))
        {
            if self.picture_editor_key(id, e, w, cx) {
                w.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        // 输入法组词期间由系统处理候选、回车与 Esc；不能顺手关掉设置或执行搜索。
        if self.modal == Modal::Settings && self.typing() && self.field.is_composing() {
            return;
        }
        if self.paper_key(k, w, cx) || self.studio_key(k, w, cx) {
            cx.stop_propagation();
            return;
        }
        // 内嵌工作室没有独立 HWND。即使刚拖完色盘、输入框已失焦，也不能让
        // Ctrl+E 等阅读器命令穿透、切换底层文件并清掉正在预览的主题。
        if self.studio.is_some() || self.paper_draft.is_some() {
            let ctrl = k.modifiers.control && !k.modifiers.alt;
            if ctrl && key == "w" {
                self.act(Cancel, w, cx);
                cx.stop_propagation();
            } else if self.studio_typing() || self.paper_typing() {
                self.edit_key(key, ctrl, w, cx);
            }
            return;
        }
        if self.jump_key(k, cx) {
            cx.stop_propagation();
            return;
        }
        if key == "escape" && self.side_interaction() {
            self.cancel_interaction(cx);
            cx.stop_propagation();
            return;
        }
        match self.pdf_key(k, w, cx) {
            pdf_edit::KeyOutcome::Consumed => {
                cx.stop_propagation();
                return;
            }
            // 放行字符键给 EntityInputHandler，避免被下方阅读单键快捷键截断。
            pdf_edit::KeyOutcome::PassToIme => return,
            pdf_edit::KeyOutcome::Ignored => {}
        }
        // 只在阅读态且没有更高层窗口菜单时消费 Esc，避免误关设置或吞掉源码输入。
        if self.modal == Modal::None
            && key == "escape"
            && let Some(id) = self.nav.reading()
            && let Some(s) = tab_mut(cx, id).text_mut()
            && s.mode == ViewMode::Reading
            && s.dismiss_css_layer()
        {
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.modal == Modal::None && self.markdown_key(key, k.modifiers.control, w, cx) {
            w.prevent_default();
            cx.stop_propagation();
            return;
        }
        if key == "escape"
            && self.modal == Modal::None
            && self
                .nav
                .reading()
                .and_then(|id| tab(cx, id).text())
                .is_some_and(|s| s.input_flow().marked.is_some())
        {
            return;
        }
        if !self.settings_only
            && k.modifiers.control
            && (shift || matches!(key, "<" | "＜"))
            && !k.modifiers.alt
            && !k.modifiers.platform
            && matches!(key, "," | "，" | "comma" | "<" | "＜")
        {
            if !e.is_held {
                self.act(ToggleVerticalTabs, w, cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.popup_key(key, w, cx) {
            cx.stop_propagation();
            return;
        }
        if key == "escape" && self.cancel_tab_drag(cx) {
            cx.notify();
            cx.stop_propagation();
            return;
        }
        // 内嵌设置与独立设置共用撤销栈。优先于下层图片 / 文本编辑器处理。
        if self.modal == Modal::Settings
            && self.settings_page == SettingsPage::Workbench
            && self.bench_key(k, cx)
        {
            cx.stop_propagation();
            return;
        }
        if self.preview_key(k, w, cx) || self.picture_key(e, w, cx) {
            cx.stop_propagation();
            return;
        }
        // 安装、更新与卸载只接受明确点击；选择本地包或确认期间的回车不能穿透到市场搜索框。
        if key == "enter"
            && self.modal == Modal::Settings
            && self.settings_page == SettingsPage::Mods
            && !self.field.is_composing()
            && (e.is_held || self.market.import_open || self.market.awaiting_confirmation())
        {
            if !e.is_held {
                self.act(Cancel, w, cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.settings_only || (self.modal == Modal::Settings && self.typing()) {
            // 只截断已处理的按键。普通字符（含 Shift 和 AltGr）须继续交给
            // GPUI/WM_CHAR；同时不让 Ctrl+O、Ctrl+T 落到阅读器快捷键。
            let ctrl = k.modifiers.control && !k.modifiers.alt;
            if key == "escape" || (key == "w" && ctrl) {
                self.act(Cancel, w, cx);
                cx.stop_propagation();
            } else if self.typing() {
                self.edit_key(key, ctrl, w, cx);
            }
            return;
        }
        self.brake_flow(cx);
        if key == "f3"
            && matches!(self.modal, Modal::None | Modal::Search)
            && self.find_open(cx)
            && !self.field.is_composing()
            // 正文的合成区不属于搜索框；F3 与 Shift+F3 都应先交给输入法。
            && !self.nav.reading()
                .and_then(|id| tab(cx, id).flow())
                .is_some_and(|flow| flow.marked.is_some())
        {
            self.act(NextHit(shift), w, cx);
            cx.stop_propagation();
            return;
        }
        if self.modal == Modal::None
            && key == "space"
            && !k.modifiers.control
            && !k.modifiers.alt
            && let Some(id) = self.nav.reading()
            && tab(cx, id).flow().is_some_and(|f| f.marked.is_none())
            && !tab(cx, id).text().is_some_and(TextSession::grid)
        {
            // 按下先预备抓手，松开且未拖动才执行原来的翻屏或空格输入。
            if !self.space {
                self.space = true;
                self.space_tap = Some(id);
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        if self.space_tap.is_some() {
            self.finish_space(w, cx);
        }
        if self.modal == Modal::None && self.text_key(k, w, cx) {
            cx.stop_propagation();
            return;
        }
        let cmd = if k.modifiers.control && k.modifiers.alt {
            match key {
                "+" | "=" | "plus" | "add" => Font(1),
                "-" | "minus" | "subtract" => Font(-1),
                "0" => Font(0),
                "[" | "bracketleft" | "【" => {
                    Margin(prefs(cx).reading_margin_pct.saturating_sub(1))
                }
                "]" | "bracketright" | "】" => Margin((prefs(cx).reading_margin_pct + 1).min(35)),
                _ => return,
            }
        } else if k.modifiers.alt && key == "z" {
            Wrap
        } else if desk_shortcut(k) {
            if e.is_held {
                cx.stop_propagation();
                return;
            }
            Desk
        } else if key == "escape" {
            Cancel
        } else if k.modifiers.control {
            match key {
                "\\" | "backslash" => Split(None),
                "d" => Favorites,
                "b" if shift => BarsToggle,
                "o" if shift => OpenSeparate,
                "o" => Open,
                "p" if !shift && self.modal == Modal::None => Print,
                "q" => {
                    cx.stop_propagation();
                    self.close_plan(save::Target::Quit, w, cx);
                    return;
                }
                "e" if shift => Tree,
                "e" => Mode,
                "n" => NewDraft("md"),
                "t" => NewHome,
                "s" if shift => SaveAs,
                "s" if self
                    .nav
                    .reading()
                    .is_some_and(|id| tab(cx, id).text().is_some()) =>
                {
                    SaveText(shift)
                }
                "s" => SavePdf(shift),
                "w" => Close,
                "tab" => NextTab(shift),
                "k" => Palette,
                "g" => Go,
                "," | "，" | "comma" if !shift && !k.modifiers.alt && !k.modifiers.platform => {
                    Reading
                }
                "f" if shift => BarsToggle,
                "f" => Search,
                "+" | "=" | "plus" | "add" => Scale(1.25),
                "-" | "minus" | "subtract" => Scale(0.8),
                "0" => Zoom(1.),
                "1" => Fit(true),
                "2" => Fit(false),
                "v" | "a" | "c" | "x" if self.typing() => {
                    self.edit_key(key, true, w, cx);
                    return;
                }
                "c" => Copy,
                "z" if !shift && !self.typing() => Mark(annotations::Annotate::Undo),
                "y" | "z" if !self.typing() => Mark(annotations::Annotate::Redo),
                _ => return,
            }
        } else if self.typing() {
            self.edit_key(key, false, w, cx);
            return;
        } else if self.modal == Modal::Settings {
            return;
        } else {
            match key {
                "v" => Hand(false),
                "p" => Pen,
                "h" => Hand(true),
                "f10" => Borderless,
                "f11" => BarsToggle,
                "up" | "down" | "left" | "right" => Arrow {
                    horizontal: matches!(key, "left" | "right"),
                    positive: matches!(key, "down" | "right"),
                },
                "pageup" => Prev,
                "pagedown" => Next,
                "home" => Home,
                "end" => End,
                "space" => {
                    if !self.space
                        && let Some(id) = self.nav.reading()
                        && tab(cx, id).pdf().is_some_and(|s| !s.source.active)
                    {
                        edit(cx, id).freeze();
                        state(cx).remember(id);
                    }
                    self.space = true;
                    cx.notify();
                    return;
                }
                _ => return,
            }
        };
        if !e.is_held || repeatable(cmd) {
            self.act(cmd, w, cx);
        }
        cx.stop_propagation();
    }
}

/// 搜索只由用户明确触发。选区作为单个 UTF-8 参数传给系统浏览器，不拼 shell 命令。
fn search_url(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| {
        format!(
            "https://www.bing.com/search?q={}",
            percent_encoding::utf8_percent_encode(text, percent_encoding::NON_ALPHANUMERIC)
        )
    })
}
#[test]
fn search_terms_stay_one_parameter() {
    assert_eq!(
        search_url(" 中 &+#\n").unwrap(),
        "https://www.bing.com/search?q=%E4%B8%AD%20%26%2B%23"
    );
    assert!(search_url(" ").is_none());
}
impl Render for WorkspaceWindow {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.validate_rail_drag(cx);
        self.thumb_frame(w, cx);
        self.sync_header(cx);
        self.validate_tree_resize(cx);
        if self
            .nav
            .reading()
            .into_iter()
            .chain(self.split.iter().flat_map(|s| s.visible_ids()))
            .any(|id| {
                app(cx)
                    .sessions
                    .get(&id)
                    .and_then(TabEntry::picture)
                    .is_some_and(|p| !p.gallery_current(&app(cx).mods))
            })
        {
            self.reconcile_views(false, w, cx);
        }
        if let Some(warning) = app(cx).notes.memory_warning
            && w.is_window_active()
        {
            state(cx).notes.memory_warning = None;
            self.notify(warning, cx);
        }
        // 保留外来配置里的引用，预设补回后自动恢复；同一缺失期只提示一次。
        let missing = app(cx).config.missing_paper(prefs(cx));
        if missing && !self.missing_paper && self.message.is_none() {
            self.notify(tr("找不到此纸面预设，暂用默认显示。"), cx);
            self.missing_paper = true;
        } else if !missing {
            self.missing_paper = false;
        }
        // 设置也可以从托盘、插件和快捷键退出；不让销毁前的一帧继续占用全局预览。
        if self.studio.is_some()
            && (self.modal != Modal::Settings || self.settings_page != SettingsPage::Appearance)
        {
            self.stop_studio(cx);
        }
        if self.paper_manager.is_some()
            && (self.modal != Modal::Settings || self.settings_page != SettingsPage::Appearance)
        {
            self.paper_draft = None;
            self.paper_manager = None;
        }
        w.set_rem_size(px(16. * prefs(cx).ui_font_scale));
        let t = theme(cx);
        let now = Instant::now();
        let mut frame = anim::Frame::new(now, cx.reduce_motion() || prefs(cx).reduce_motion);
        let media_owner = cx.entity_id();
        let media_active = w.is_window_active()
            && w.is_visible()
            && !cx.reduce_motion()
            && !prefs(cx).reduce_motion;
        #[cfg(windows)]
        let media_active = media_active && !tray::hidden(w);
        crate::markdown_media::begin(cx, media_owner, now, media_active);
        self.scroll_frame(now, cx.reduce_motion() || prefs(cx).reduce_motion, w);
        if !self.settings_only {
            self.sync_frame(w, cx, &mut frame);
            self.sync_tree(cx);
            self.sync_searches(w, cx);
            if let Some(id) = self.nav.active {
                state(cx).ensure_zoom(id);
            }
            if let Some(split) = &self.split {
                for id in split.visible_ids() {
                    state(cx).ensure_zoom(id);
                }
            }
            self.prepare_find(cx);
            self.bind_pdf_input(w, cx);
            if w.is_window_active() || app(cx).isolated() {
                self.probe_pdf(cx);
            }
        }
        self.reconcile_view_modes(w, cx);
        self.animate_ui(&mut frame, cx);
        if !self.settings_only {
            if !app(cx)
                .tab_dock
                .is_some_and(|d| d.target_window == w.window_handle().window_id())
            {
                self.tab_ui.preview = None;
                self.tab_ui.hovered = None;
            }
            self.sample_picture_bar(&mut frame, cx);
            self.sync_fullscreen(w, cx);
            self.sample_reading_bars(&mut frame, cx);
            self.sample_format_bars(&mut frame, cx);
            self.arrange_chrome(w, cx);
            #[cfg(windows)]
            frame::reset_title_buttons(w);
            if self.chrome.title.h == 0. {
                self.tab_ui.badge.set(Default::default());
            }
            if let Some(split) = &mut self.split {
                split.sample_rails(&mut frame, cx);
            }
        }
        self.validate_page(w, cx);
        // 先采样浮条，再让 HTML 和扩展子窗使用本帧的同一顶边。
        let fullscreen_overlay = self.fullscreen_overlay(&mut frame, cx);
        self.sync_photo_map(cx);
        self.prepare_tracks(&mut frame, w, cx);
        if self.modal == Modal::Settings && self.settings_page == SettingsPage::Mods {
            self.animate_market(&mut frame, w, cx);
        }
        // GPUI 的 Exited/Ended 会撤销 active_drag 并触发一次刷新，没有额外定时器。
        if !cx.has_active_drag() {
            self.pdf_drag = 0;
        }
        let mut root = col()
            .relative()
            .size_full()
            .font_family(ui_family(cx))
            .text_size(ui_size(13.))
            .text_color(t.ink)
            .when(!self.frame.transparent, |r| r.bg(t.canvas))
            .track_focus(&self.focus)
            .on_mouse_exit(cx.listener(|this, _, w, cx| {
                this.ui.icons.get_mut().leave();
                this.tracks.leave();
                this.fullscreen_pointer(None, cx);
                this.reading_pointer(None, w, cx);
                this.hud_exit(cx);
                cx.notify();
            }))
            // 捕获先清空表格焦点，只有真正命中的单元格会在冒泡阶段重新取得它。
            // 树分隔条用 occlude 隔开根命中框；此处须沿用按命中捕获，不能改成全窗裸监听。
            .capture_any_mouse_down(cx.listener(|this, e: &gpui::MouseDownEvent, w, cx| {
                this.capture_reading_press(e, cx);
                this.outside_search(e.position, w, cx);
                if this.modal == Modal::None {
                    this.tree_focus = None;
                }
                if let Some(id) = this.nav.reading()
                    && let Some(s) = tab_mut(cx, id).text_mut()
                {
                    s.structured.cell_focus = false;
                }
            }))
            .capture_pinch(cx.listener(|this, e: &gpui::PinchEvent, w, cx| {
                this.cancel_reading_click();
                if cfg!(windows) && this.frame.bare && this.modal == Modal::None {
                    if e.phase == gpui::TouchPhase::Moved {
                        this.paper_scale(w, 1. + f64::from(e.delta), Some(e.position));
                    }
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(Self::key))
            .on_key_up(cx.listener(|this, e: &gpui::KeyUpEvent, w, cx| {
                #[cfg(windows)]
                if matches!(e.keystroke.key.as_str(), "," | "，" | "comma" | "<" | "＜") {
                    shortcut::release_axis();
                }
                if this.space && this.pan_key_up(&e.keystroke) {
                    this.editor_space_up(w, cx);
                    this.finish_space(w, cx);
                    this.space = false;
                    cx.notify();
                }
            }));
        if !self.settings_only {
            root = root
                .on_drag_move(
                    cx.listener(|this, e: &gpui::DragMoveEvent<ExternalPaths>, _, cx| {
                        let n = e.drag(cx).paths().len();
                        if this.pdf_drag != n {
                            this.pdf_drag = n;
                            cx.notify();
                        }
                    }),
                )
                .on_drop(cx.listener(|this, p: &ExternalPaths, w, cx| {
                    this.pdf_drag = 0;
                    if this.closing.is_none() && !app(cx).blocked() {
                        let paths = p.paths().to_vec();
                        // 拖过窗口时不做磁盘探测；松手后在后台识别带扩展名的文件夹和网络路径。
                        let batch = this.nav.reading().filter(|&id| {
                            tab(cx, id).picture().is_some_and(|p| p.editor.is_batch())
                        });
                        cx.spawn_in(w, async move |this, cx| {
                            let (dirs, mut files, images) = cx
                                .background_spawn(async move {
                                    let (dirs, files): (Vec<_>, Vec<_>) =
                                        paths.into_iter().partition(|p| p.is_dir());
                                    // 批量窗口只消费图片。混合拖入的文档仍交给普通阅读窗口，
                                    // 包括误改后缀的图片在内，识别全部在后台完成。
                                    let (images, rest): (Vec<_>, Vec<_>) = if batch.is_some() {
                                        files.into_iter().partition(|p| {
                                            picture::candidate(p)
                                                || compat::detect(p) == Some(DocumentKind::Image)
                                        })
                                    } else {
                                        (vec![], files)
                                    };
                                    (dirs, rest, images)
                                })
                                .await;

                            let _ = this.update_in(cx, |this, w, cx| {
                                if this.closing.is_some() || app(cx).blocked() {
                                    return;
                                }
                                if let Some(id) = batch
                                    && this.nav.reading() == Some(id)
                                    && tab(cx, id).picture().is_some_and(|p| p.editor.is_batch())
                                {
                                    this.append_batch(id, images, cx);
                                } else {
                                    files.extend(images);
                                }
                                if files.is_empty() && dirs.is_empty() {
                                    return;
                                }
                                // 拖放包含目录时也要先分流，不能在编辑窗口插入文件树或普通标签。
                                if this.has_image_editor(cx)
                                    && !app(cx).isolated()
                                    && !dirs.is_empty()
                                {
                                    files.extend(dirs);
                                    app(cx).routing.request(files, None);
                                    return;
                                }
                                for dir in &dirs {
                                    this.show_directory(dir.clone(), false, w, cx);
                                }
                                if !files.is_empty() {
                                    if !dirs.is_empty() {
                                        this.load_at(
                                            files,
                                            None,
                                            tree::OpenAt::Folders(dirs),
                                            w,
                                            cx,
                                        )
                                    } else {
                                        this.open_files(files, false, w, cx)
                                    }
                                }
                            });
                        })
                        .detach();
                    }
                }))
                .when(self.chrome.title.h > 0., |r| {
                    r.child(
                        self.chrome
                            .title
                            .host()
                            .child(self.tabbar(w, cx).absolute().bottom_0()),
                    )
                });
            self.sync_documents(w, cx);
            let (main_view, side_view) = self.render_extensions(w, cx);
            let host = self.chrome.pane_host;
            if let Some(preview) = self.book_preview(cx) {
                root = root.child(host.host().child(preview));
            } else if self.split.is_some() {
                let (body, tools) = self.split_body(w, cx, &mut frame, main_view);
                root = root.child(host.host().child(body)).children(tools);
            } else if let Some(view) = main_view {
                root = root.child(host.host().child(view));
            } else if let Some(id) = self.nav.reading() {
                if let Some(p) = tab(cx, id).picture() {
                    if p.editor.active() {
                        root = root
                            .child(host.host().child(self.picture_editor(id, w, cx)))
                            .children(self.editor_dial(id, w, cx));
                    } else {
                        root =
                            root.child(host.host().child(self.picture_body(id, w, cx, &mut frame)));
                        if self.split.is_none()
                            && (self.app_fullscreen() || !prefs(cx).pictures.classic_bar)
                        {
                            let p = tab(cx, id).picture().unwrap();
                            let first = self.hud_state.page.is_none();
                            if !p.slides.playing {
                                self.track_hud_page(id, p.index, cx);
                                if first {
                                    self.pulse_hud(cx);
                                }
                            }
                            let alpha = self.hud_opacity(id, &mut frame, cx);
                            if alpha > 0. {
                                let width = self.chrome.content.w;
                                root = root.child(
                                    self.floating_picture_hud(id, width, cx)
                                        .opacity(alpha)
                                        .when(!self.hud_interactive(id, cx), |r| {
                                            r.child(div().absolute().inset_0().occlude())
                                        })
                                        .bottom(px(10. + 10. * alpha)),
                                );
                            }
                        }
                        root = root.children(self.track_hint(id, cx));
                    }
                } else if tab(cx, id).flow().is_some() {
                    root = root.child(host.host().child(self.flow_body(id, w, cx, &mut frame)));
                    if let Some(bar) = self.floating_book_hud(id, w, &mut frame, cx) {
                        root = root.child(bar.when(!self.hud_interactive(id, cx), |r| {
                            r.child(div().absolute().inset_0().occlude())
                        }));
                    }
                } else {
                    let mut body = row().flex_1().min_h_0().w_full();
                    let width = self.chrome.drawer_width();
                    // 先落实本帧两侧栏与工具栏尺寸，再且仅采样一次。paint 阶段不得重新
                    // 读时间或修改视口，否则选区、页码与纸面会在同一帧看到不同的位置。
                    let dims = (
                        self.chrome.content.w.max(1.) as f64,
                        self.chrome.reader.actual.h as f64,
                        w.scale_factor() as f64,
                    );
                    let mut v = self.paper_frame(id, dims, now, cx);
                    if matches!(self.drag, Some(Drag::Pan(_)))
                        && !frame.reduced
                        && let Some((x, y)) = self.pan_samples.at(now)
                    {
                        v.scroll_x = x;
                        v.scroll_y = y;
                        // 指针若停在这里仍需一帧精确落到原位，之后不再唤醒。
                        w.request_animation_frame();
                    }
                    let s = doc(cx, id);
                    if s.motion.is_some() {
                        w.request_animation_frame();
                    }
                    // 用正在画的页而非滚轮的远端目标，避免大步滚动时提前跳号。
                    let page = s.layout.spread_range(s.current_at(&v)).start;
                    self.track_hud_page(id, page, cx);
                    if width > 0. {
                        // 内层固定排版，从左侧裁出已展开的区域，窄至 1px 也不会触发文字换行。
                        body = body.child(
                            div()
                                .relative()
                                .flex_none()
                                .w(px(width))
                                .h_full()
                                .overflow_hidden()
                                .child(
                                    (if self.modal == Modal::PdfPanel(pdf_edit::Menu::Header) {
                                        div()
                                    } else if self.drawer == tree::DRAWER {
                                        self.tree_panel(id, w, cx)
                                    } else {
                                        self.sidebar(id, &v, w, cx)
                                    })
                                    .absolute()
                                    .right_0()
                                    .top_0()
                                    .opacity(self.ui.drawer.value()),
                                ),
                        );
                    }
                    let spec = self.pane_rail(id, w, cx);
                    let rail = self.rail(
                        id,
                        &v,
                        spec,
                        width > 0.
                            && self.drawer == 1
                            && self.modal != Modal::PdfPanel(pdf_edit::Menu::Header),
                        cx,
                    );
                    root = root.child(
                        host.host().child(
                            body.child(self.deck_reader(id, &v, w, cx))
                                .children(rail)
                                .child(self.find_space()),
                        ),
                    );
                    let tools = self.selection_tools(id, &v, w, cx);
                    let alpha = self.ui.selection.enter(tools.is_some(), 140, &mut frame);
                    if let Some(tools) = tools {
                        let progress = if matches!(self.modal, Modal::Note(_)) {
                            self.ui.overlay.value()
                        } else {
                            alpha
                        };
                        root = root.child(tools.opacity(progress).mt(px(5. * (1. - progress))));
                    }
                    let opacity = self.hud_opacity(id, &mut frame, cx);
                    if opacity > 0. && self.supports(Cmd::ViewMenu, cx) {
                        root = root.child(
                            self.hud(id, &v, w, cx)
                                .opacity(opacity)
                                .when(!self.hud_interactive(id, cx), |r| {
                                    r.child(div().absolute().inset_0().occlude())
                                })
                                .bottom(px(10. + 10. * opacity + self.deck_bottom(id, cx))),
                        );
                    }
                    if let Some(badge) = self.zoom_badge(id, &v, &mut frame, cx) {
                        root = root.child(badge);
                    }
                }
            } else {
                self.ui.selection = Default::default();
                root = root.child(
                    host.host().child(
                        (if let Some(id) = self.folder_home(cx) {
                            self.folder_body(id, w, cx)
                        } else {
                            self.welcome(w, cx)
                        })
                        .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu)),
                    ),
                );
            }
            // 纸面（包括拖动插值）和流式书先写入本帧页码，顶部尾槽再取值；不额外推进视口。
            if let Some(b) = self.chrome.toolbar {
                root = root.child(
                    b.host()
                        .child(
                            self.toolbar(w, cx)
                                .absolute()
                                .bottom_0()
                                .opacity((b.h / 42.).min(1.)),
                        )
                        .when(
                            !self.bars_live(cx) || self.toolbar_progress(true, cx) == 0.,
                            |d| d.child(div().absolute().inset_0().occlude()),
                        ),
                );
            }
            // 单栏、左右或上下分栏共用一条手绘工具栏。只跟随活动文档，窄栏也保留全部色格。
            if self.pen
                && !self.app_fullscreen()
                && !self.frame.bare
                && self.modal == Modal::None
                && self.nav.reading().is_some()
                && self.supports(Cmd::Pen, cx)
            {
                let alpha = self.ui.tool_pop.value();
                let x = if self.split.is_some() {
                    (self.active_left() + 12.).min((host.x + host.w - 370.).max(0.))
                } else {
                    self.chrome.content.x + 12.
                };
                root = root.child(
                    self.ink_tools(cx)
                        .absolute()
                        .top(px(self.active_top(cx) + 12. + 5. * (1. - alpha)))
                        .left(px(x))
                        .opacity(alpha)
                        .rounded(px(12.))
                        .border_1()
                        .border_color(t.line)
                        .bg(t.elevated)
                        .shadow_md(),
                );
            }
            root = root.children(side_view).children(self.extension_bar(cx));
            root = root.children(self.reading_overlays(w, cx));
            if let Some(panel) = self.find_panel(w, cx) {
                root = root.child(panel);
            }
            if self.chrome.tab_visual.is_some() {
                root = root.child(self.vertical_bar(w, cx));
            }
            root = root.children(self.pdf_notice(cx));
            root = root.children(self.tab_feedback(cx));
            root = root.children(self.drop_preview(w, cx));
            root = root.children(self.tree_preview_line(cx));
        }
        if self.modal == Modal::None
            && let Some(bar) = self.output_bar(cx)
        {
            root = root.child(bar);
        }
        let mut root = self.decorate(root.children(fullscreen_overlay), w, cx, &mut frame);
        if self.brush.is_some() {
            root = root.child(self.brush_dialog(w, cx));
        }
        if self.pdf_drag > 0 {
            root = root.child(
                row()
                    .absolute()
                    .inset(px(10.))
                    .rounded(px(17.))
                    .border_2()
                    .border_dashed()
                    .border_color(t.accent)
                    .bg(gpui::Rgba {
                        a: 0.08,
                        ..t.accent
                    })
                    .justify_center()
                    .child(
                        row()
                            .rounded_full()
                            .bg(t.elevated)
                            .shadow_lg()
                            .px_5()
                            .py_3()
                            .gap_2()
                            .text_color(t.accent)
                            .child(icon("open", 20.).text_color(t.accent))
                            .child(trf!("松开以打开 {} 个项目", self.pdf_drag)),
                    ),
            );
        }
        let toast_was_visible = self.toast.is_some();
        let root = self
            .paint_toast(root, &mut frame, cx)
            .child(self.capture(cx));
        // 消息消退的最后一帧仍按遮挡处理，再排一帧恢复 HWND，减少动态效果时也不留白。
        if toast_was_visible && self.toast.is_none() {
            w.request_animation_frame();
        }
        let root = self.confirm_layer(root, cx);
        let root = root.when(app(cx).blocked(), |r| {
            r.child(
                row()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .justify_center()
                    .bg(rgba(0x10141a59))
                    .child(panel(t).px_5().py_3().child(if app(cx).updates.restarting {
                        app(cx).updates.restart_message()
                    } else if app(cx).draining_notes {
                        tr("正在保存…")
                    } else {
                        tr("正在处理用户数据备份…")
                    })),
            )
        });
        self.ui.icons.get_mut().end(&mut frame);
        frame.finish(w);
        // 放在全部分栏之后：滚动裁剪、折叠和大图遮挡都已反映在本帧的可见键集合中。
        root.child(
            gpui::canvas(
                |_, _, _| (),
                move |_, _, _, cx| crate::markdown_media::finish(cx, media_owner, media_active),
            )
            .absolute()
            .inset_0(),
        )
        // 唯一的键盘焦点仍在根；活动阅读栏通过 aria_active_descendant 代报。
        .id("workspace")
        .role(gpui::Role::Group)
    }
}
