//! 右键只在按下时捕获对象。目录刷新、翻页、切换标签不能把操作重定向到同一行号的新文件。
//! 菜单在一个面板中翻页，鼠标和键盘共用同一组已过滤的动作，不另维护快捷键序号表。
use super::*;
use asakoview_plugin::Anchor;
use extensions::slots::{Entry, Target};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Source {
    #[default]
    Canvas,
    Toolbar,
    Home,
    Tab(TabId),
    Recent,
    Tree(TabId, bool, bool),
    Favorite,
    Workspace,
    Batch,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Page {
    #[default]
    Root,
    File,
    Marks,
    Colors,
    Selection,
    Display,
    Window,
    More,
    Transform,
    Zoom,
    Open,
    Move,
    Close,
    Body,
    FileActions,
    Status,
}

#[derive(Default)]
pub(crate) struct Popup {
    source: Source,
    target: Target,
    pub(crate) path: Option<PathBuf>,
    output: Option<PathBuf>,
    document: Option<TabId>,
    page: Page,
    stack: Vec<(Page, usize)>,
    selected: Option<usize>,
    pub(super) scroll: gpui::ScrollHandle,
}
impl Popup {
    pub(crate) fn status(&mut self) {
        self.page = Page::Status;
    }
    pub(super) fn parent(&self) -> Modal {
        match self.source {
            Source::Favorite => Modal::Favorites,
            Source::Workspace => Modal::Workspaces,
            _ => Modal::None,
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Action {
    Command(Cmd),
    Group(Page),
    Slot(Anchor, usize),
    Back,
    Reveal,
    CopyPath,
    Output,
    Open(bool),
    Directory,
    Root,
    Forget,
    Tear,
    Merge,
    Close,
    CloseOthers(bool),
    Notes,
    Colors,
}
struct Row {
    label: String,
    glyph: &'static str,
    key: &'static str,
    action: Action,
    divider: bool,
}
struct Rows<'a> {
    view: &'a WorkspaceWindow,
    app: &'a App,
    items: Vec<Row>,
    divider: bool,
}
impl Rows<'_> {
    fn separate(&mut self) {
        self.divider = !self.items.is_empty();
    }
    fn add(
        &mut self,
        label: impl Into<String>,
        glyph: &'static str,
        action: Action,
        key: &'static str,
    ) {
        if let Action::Command(cmd) = action
            && !self.view.supports(cmd, self.app)
        {
            return;
        }
        self.items.push(Row {
            label: label.into(),
            glyph,
            key,
            action,
            divider: std::mem::take(&mut self.divider),
        });
    }
    fn cmd(&mut self, label: impl Into<String>, glyph: &'static str, cmd: Cmd, key: &'static str) {
        self.add(label, glyph, Action::Command(cmd), key);
    }
    fn group(&mut self, label: &'static str, glyph: &'static str, page: Page) {
        self.add(label, glyph, Action::Group(page), "›");
    }
    fn reveal(&mut self, copy: bool) {
        if let Some(path) = &self.view.popup.path {
            // 驱动器 / UNC 共享根没有可定位的父目录。
            if tree::parent_dir(path).is_some() {
                self.add(tr("打开所在目录"), "open", Action::Reveal, "");
            }
            if copy {
                self.add(tr("复制文件路径"), "copy", Action::CopyPath, "");
            }
        }
    }
    fn window(&mut self) {
        let v = self.view;
        self.cmd(
            if v.frame.locked {
                tr("解除固定")
            } else {
                tr("固定窗口位置")
            },
            "pin",
            Cmd::LockWindow,
            "",
        );
        self.cmd(
            if v.frame.top {
                tr("取消置顶")
            } else {
                tr("窗口置顶")
            },
            "top",
            Cmd::Topmost,
            "",
        );
    }
    fn controls(&mut self, c: &WindowPrefs, picture: bool) {
        use Cmd::*;
        let v = self.view;
        if c.bars_collapsed {
            self.cmd(tr("展开工具栏与底栏"), "keys", BarsToggle, "Ctrl+Shift+B");
        } else {
            self.cmd(
                if c.toolbar.visible(v.clean) {
                    tr("隐藏顶部工具栏")
                } else {
                    tr("显示顶部工具栏")
                },
                "keys",
                Toolbar(c.toolbar.toggle(v.clean)),
                "",
            );
            if v.split.is_none() {
                self.cmd(
                    if c.hud.visible(v.clean) {
                        tr("隐藏底部阅读栏")
                    } else {
                        tr("显示底部阅读栏")
                    },
                    "seam",
                    Hud(c.hud.toggle(v.clean)),
                    "",
                );
            }
        }
        if v.split.is_none() {
            self.cmd(
                if picture {
                    if c.pictures.minimap {
                        tr("隐藏定位小窗")
                    } else {
                        tr("显示定位小窗")
                    }
                } else if c.minimap_rail {
                    tr("切回常规滚动条")
                } else {
                    tr("显示右侧缩略图条")
                },
                "minimap",
                Minimap,
                "",
            );
        }
        self.cmd(
            if c.show_selection_bar {
                tr("关闭划词悬浮工具条")
            } else {
                tr("开启划词悬浮工具条")
            },
            "selbar",
            SelectionBar,
            "",
        );
        self.separate();
        self.cmd(
            if v.clean {
                tr("退出纯净模式")
            } else {
                tr("纯净阅读")
            },
            "focus",
            Clean,
            "F11",
        );
        self.cmd(
            if v.frame.bare {
                tr("退出无边框")
            } else {
                tr("无边框")
            },
            "bare",
            Borderless,
            "F10",
        );
        self.group(tr("窗口"), "tear", Page::Window);
    }
    fn slots(&mut self, anchor: Anchor) {
        let entries = self.view.popup.target.entries(anchor, self.app);
        for (n, Entry { title, .. }) in entries.into_iter().enumerate() {
            self.add(title, "puzzle", Action::Slot(anchor, n), "Mod");
        }
    }
    fn file_actions(&mut self) {
        if self.view.popup.path.is_some()
            && !self
                .view
                .popup
                .target
                .entries(Anchor::FileContext, self.app)
                .is_empty()
        {
            self.group(tr("扩展操作"), "puzzle", Page::FileActions);
        }
    }
    fn objects(&mut self, w: &Window) -> bool {
        use Source::*;
        let v = self.view;
        match v.popup.source {
            Canvas | Toolbar => return false,
            Home => {
                self.cmd(tr("打开文件…"), "open", Cmd::Open, "Ctrl+O");
                self.cmd(tr("打开文件夹…"), "tree", Cmd::OpenDirectory, "");
                self.cmd(
                    tr("新建 Markdown"),
                    "markdown",
                    Cmd::NewDraft("md"),
                    "Ctrl+N",
                );
                self.cmd(tr("阅读设置"), "settings", Cmd::Settings, "Ctrl+,");
            }
            Tab(id) => {
                let dest = v.merge_destination(id, w, self.app);
                match v.popup.page {
                    Page::Move => {
                        self.add(tr("移到独立窗口"), "tear", Action::Tear, "");
                        if dest.is_some() {
                            self.add(tr("合并到其他窗口"), "pair", Action::Merge, "");
                        }
                    }
                    Page::Close => {
                        self.add(
                            tr("关闭其他标签页"),
                            "close",
                            Action::CloseOthers(false),
                            "",
                        );
                        if v.nav.tabs.last() != Some(&id) {
                            self.add(tr("关闭右侧标签页"), "close", Action::CloseOthers(true), "");
                        }
                    }
                    _ => {
                        self.reveal(true);
                        self.separate();
                        if v.can_pair(id, self.app) {
                            let label = if v.split.as_ref().is_some_and(|s| s.ids.contains(&id)) {
                                tr("退出分栏")
                            } else if v.nav.reading() == Some(id) {
                                tr("与相邻标签并排")
                            } else {
                                tr("与当前标签并排")
                            };
                            self.cmd(label, "pair", Cmd::Split(Some(id)), "");
                        }
                        self.group(tr("移动或合并"), "tear", Page::Move);
                        self.separate();
                        self.add(tr("关闭"), "close", Action::Close, "");
                        if v.nav.tabs.len() > 1 {
                            self.group(tr("关闭其他标签页"), "close", Page::Close);
                        }
                    }
                }
            }
            Tree(_, dir, link) => {
                if dir {
                    if !link {
                        self.add(tr("打开该目录"), "tree", Action::Directory, "");
                    }
                } else if !link {
                    self.add(tr("打开文件"), "file", Action::Open(false), "");
                    self.add(tr("在新标签页打开"), "plus", Action::Open(true), "");
                }
                self.reveal(true);
                if dir && !link {
                    self.separate();
                    self.add(tr("设为根目录"), "tree", Action::Root, "");
                }
            }
            Batch => {
                self.reveal(true);
                if v.popup.output.is_some() {
                    self.separate();
                    self.add(tr("定位已保存的输出"), "save", Action::Output, "");
                }
            }
            Favorite | Workspace | Recent => {
                self.add(tr("打开"), "file", Action::Open(false), "");
                if v.popup.source == Recent {
                    self.add(tr("在新窗口打开"), "tear", Action::Open(true), "");
                }
                self.reveal(true);
                if v.popup.source == Recent {
                    self.separate();
                    self.add(tr("从最近列表移除"), "close", Action::Forget, "");
                }
            }
        }
        if v.popup.page == Page::Root
            && !matches!(v.popup.source, Home | Tree(_, true, _) | Tree(_, _, true))
        {
            self.file_actions();
        }
        true
    }
    fn document(&mut self, id: TabId, cx: &Cx) {
        use Cmd::*;
        use annotations::Annotate::*;
        use picture::Tool;
        let v = self.view;
        let e = tab(cx, id);
        let c = prefs(cx);
        let pic = e.picture();
        let pdf = e.pdf();
        let flow = e.flow();
        let selected = flow.map_or_else(
            || pdf.is_some_and(|s| !s.selection.lines.is_empty()),
            |f| !f.range().is_empty(),
        );
        let page = v.popup.page;
        match page {
            Page::Root if v.popup.source == Source::Toolbar => self.controls(c, pic.is_some()),
            Page::Root if v.frame.bare => {
                self.cmd(tr("退出无边框"), "bare", Borderless, "Esc");
                if pic.is_some() {
                    self.cmd(tr("复制图片"), "copy", Copy, "Ctrl+C");
                } else if selected {
                    self.cmd(tr("复制"), "copy", Copy, "Ctrl+C");
                }
                self.reveal(false);
                self.separate();
                self.window();
                self.group(tr("更多"), "more", Page::Body);
            }
            Page::Root | Page::Body => {
                if let Some(p) = pic {
                    self.cmd(tr("复制图片"), "copy", Copy, "Ctrl+C");
                    if p.online() {
                        self.cmd(tr("重新加载当前页"), "refresh", PictureReload, "F5");
                        self.cmd(tr("快速跳页"), "book", Go, "Ctrl+G");
                    } else {
                        self.reveal(false);
                        self.separate();
                        let (builtin, external) = picture::edit_keys(cx);
                        self.cmd(tr("图片编辑"), "ink", PictureEdit, builtin);
                        self.cmd(
                            tr("用外部编辑器打开原图"),
                            "tear",
                            PictureExternal,
                            external,
                        );
                    }
                    self.group(tr("变换与适配"), "mirror-x", Page::Transform);
                    self.separate();
                    if !p.online() {
                        self.group(tr("文件"), "file", Page::File);
                    }
                    self.group(tr("显示"), "minimap", Page::Display);
                } else if let Some(f) = flow {
                    let writable = e.text().is_some_and(|s| {
                        let file = s.file.borrow();
                        if file.kind != DocumentKind::Workbook {
                            return true;
                        }
                        let r = f.range();
                        file.office
                            .as_ref()
                            .and_then(|book| book.sheet(file.buf.line_of(r.start)))
                            .is_some_and(|sheet| {
                                !sheet.protected()
                                    && file.buf.line_of(r.end) < sheet.start + sheet.rows.len()
                            })
                    });
                    if selected {
                        self.cmd(tr("复制"), "copy", Copy, "Ctrl+C");
                        if writable {
                            self.cmd(tr("剪切"), "select", Cut, "Ctrl+X");
                        }
                    }
                    if writable {
                        self.cmd(tr("粘贴"), "note", Paste, "Ctrl+V");
                    }
                    self.cmd(tr("全选"), "select", All, "Ctrl+A");
                    if selected {
                        self.cmd(tr("在文档中查找所选文字"), "search", FindSelection, "");
                    } else {
                        self.cmd(tr("查找…"), "search", Search, "Ctrl+F");
                    }
                    self.separate();
                    self.reveal(false);
                    self.group(tr("文件"), "file", Page::File);
                    if selected {
                        self.group(tr("选区操作"), "select", Page::Selection);
                    }
                } else if selected {
                    self.cmd(tr("复制"), "copy", Copy, "Ctrl+C");
                    self.cmd(tr("在文档中查找所选文字"), "search", FindSelection, "");
                    self.separate();
                    if v.supports(Mark(Underline), cx) {
                        self.add(tr("荧光高亮"), "highlight", Action::Colors, "");
                        self.group(tr("标注"), "note", Page::Marks);
                    }
                    self.group(tr("搜索与扩展"), "web", Page::Selection);
                    self.separate();
                    self.reveal(false);
                    self.cmd(tr("取消选择"), "close", Deselect, "");
                } else if let Some(s) = pdf {
                    if app(cx).notes.can_history(s.meta.id, false) {
                        self.cmd(
                            tr("撤销标注"),
                            "turn-left",
                            Mark(annotations::Annotate::Undo),
                            "Ctrl+Z",
                        );
                    }
                    if app(cx).notes.can_history(s.meta.id, true) {
                        self.cmd(tr("重做标注"), "rotate", Mark(Redo), "Ctrl+Y");
                    }
                    self.separate();
                    self.reveal(true);
                    self.separate();
                    self.cmd(tr("查找…"), "search", Search, "Ctrl+F");
                    self.cmd(tr("快速跳页"), "book", Go, "Ctrl+G");
                    self.cmd(tr("视图与缩放"), "book", ViewMenu, "");
                    self.separate();
                    if s.deck.is_some() {
                        if !v.clean && !v.frame.bare {
                            self.add(tr("演讲者备注"), "note", Action::Notes, "");
                        }
                        self.cmd(tr("另存为 PDF 副本"), "save", SavePdf(true), "Ctrl+Shift+S");
                    } else if s.capabilities().canvas_annotations || s.capabilities().save_back {
                        self.group(tr("标注与保存"), "ink", Page::Marks);
                    }
                    self.group(tr("更多"), "more", Page::More);
                }
            }
            Page::File => {
                if v.popup.path.is_some() {
                    self.add(tr("复制文件路径"), "copy", Action::CopyPath, "");
                }
                if pic.is_some() {
                    self.cmd(tr("批量处理…"), "save", PictureBatch, "");
                    self.cmd(tr("图片信息"), "details", PictureTool(Tool::Details), "");
                    self.cmd(tr("重新加载当前页"), "refresh", PictureReload, "F5");
                } else {
                    self.cmd(tr("保存"), "save", SaveText(false), "Ctrl+S");
                    self.cmd(tr("另存为…"), "save", SaveText(true), "Ctrl+Shift+S");
                    self.cmd(tr("导出纯文本…"), "save", ExportText, "");
                    self.cmd(e.mode_command(), "book", Mode, "Ctrl+E");
                    self.cmd(tr("预览 SVG 图片"), "picture", SvgPreview, "");
                    self.cmd(tr("编码"), "keys", Encoding(EncodingMode::Convert), "");
                    self.cmd(tr("自动换行"), "keys", Wrap, "Alt+Z");
                }
            }
            Page::Colors if selected => {
                for (color, name) in annotations::highlight_colors() {
                    self.cmd(name, "highlight", Mark(Highlight(color)), "");
                }
            }
            Page::Marks => {
                if selected {
                    self.cmd(tr("添加下划线"), "underline", Mark(Underline), "");
                    self.cmd(tr("添加删除线"), "strike", Mark(Strike), "");
                    self.cmd(tr("添加便签批注…"), "note", Mark(Note(None)), "");
                } else {
                    self.cmd(tr("手绘墨迹"), "ink", Pen, "P");
                    self.cmd(tr("标注"), "note", Drawer(2), "");
                    self.cmd(tr("保存"), "save", SavePdf(false), "Ctrl+S");
                    self.cmd(tr("另存为 PDF 副本"), "copy", SavePdf(true), "Ctrl+Shift+S");
                    self.cmd(tr("导出纯文本…"), "file", ExportText, "");
                }
            }
            Page::Selection if selected => {
                self.cmd(tr("用 Bing 搜索所选文字 ↗"), "web", WebSearch, "");
                self.slots(Anchor::SelectionContext);
                if flow.is_some() {
                    self.cmd(tr("取消选择"), "close", Deselect, "");
                }
            }
            Page::Transform => {
                self.cmd(tr("适应宽度"), "width", Fit(true), "Ctrl+1");
                self.cmd(tr("适应整页"), "fit", Fit(false), "Ctrl+2");
                self.cmd(tr("实际大小 · 100%"), "actual", Zoom(1.), "Ctrl+0");
                self.separate();
                self.cmd(tr("顺时针旋转"), "rotate", Rotate, "");
                self.cmd(tr("逆时针旋转"), "turn-left", PictureTool(Tool::Left), "");
                self.cmd(tr("水平翻转"), "mirror-x", PictureTool(Tool::FlipX), "");
                self.cmd(tr("垂直翻转"), "mirror-y", PictureTool(Tool::FlipY), "");
                self.cmd(
                    tr("限制移动范围"),
                    "pan-lock",
                    PictureTool(Tool::Confine),
                    if c.pictures.confined { "✓" } else { "" },
                );
            }
            Page::Zoom => {
                if pic.is_some() {
                    let double = c.pictures.layout == PageLayoutMode::Double;
                    self.cmd(
                        tr("单页视图"),
                        "book",
                        Layout(PageLayoutMode::Single),
                        if double { "" } else { "✓" },
                    );
                    self.cmd(
                        tr("双页对开"),
                        "pair",
                        Layout(PageLayoutMode::Double),
                        if double { "✓" } else { "" },
                    );
                    if double {
                        if c.pictures.order == SpreadOrder::RightToLeft {
                            self.cmd(
                                tr("双页顺序 · 左 1 右 2"),
                                "book",
                                Order(SpreadOrder::LeftToRight),
                                "",
                            );
                        } else {
                            self.cmd(
                                tr("双页顺序 · 左 2 右 1"),
                                "book",
                                Order(SpreadOrder::RightToLeft),
                                "",
                            );
                        }
                    }
                    self.separate();
                    self.cmd(tr("适应宽度"), "width", Fit(true), "Ctrl+1");
                    self.cmd(tr("适应整页"), "fit", Fit(false), "Ctrl+2");
                }
                let step = if pic.is_some() { 1.25 } else { 1.1 };
                self.cmd(tr("放大"), "plus", Scale(step), "Ctrl+=");
                self.cmd(tr("实际大小 · 100%"), "actual", Zoom(1.), "Ctrl+0");
                self.cmd(tr("缩小"), "minus", Scale(1. / step), "Ctrl+-");
            }
            Page::Display => {
                if pic.is_some() || flow.is_some() {
                    self.group(tr("视图与缩放"), "fit", Page::Zoom);
                }
                if pic.is_some() {
                    self.cmd(tr("快速跳页"), "book", Go, "Ctrl+G");
                    self.cmd(tr("图片背景"), "ground", PictureTool(Tool::Ground), "");
                } else {
                    self.cmd(tr("自动换行"), "keys", Wrap, "Alt+Z");
                    self.cmd(tr("阅读设置"), "settings", Reading, "");
                }
                self.controls(c, pic.is_some());
            }
            Page::Window => {
                self.window();
                self.cmd(
                    if v.split.is_some() {
                        tr("退出分栏")
                    } else {
                        tr("左右分栏对照")
                    },
                    "pair",
                    Split(None),
                    "Ctrl+\\",
                );
            }
            Page::More => {
                self.cmd(tr("命令面板"), "keys", Palette, "Ctrl+K");
                if pic.is_some() {
                    self.cmd(tr("图片信息"), "details", PictureTool(Tool::Details), "");
                    self.cmd(tr("批量处理…"), "save", PictureBatch, "");
                    self.cmd(tr("重新加载当前页"), "refresh", PictureReload, "F5");
                } else {
                    self.cmd(e.mode_command(), "book", Mode, "Ctrl+E");
                    self.cmd(tr("导出纯文本…"), "save", ExportText, "");
                    self.cmd(tr("阅读设置"), "settings", Reading, "Ctrl+,");
                }
                self.separate();
                self.slots(Anchor::ReaderToolbarMore);
                self.group(tr("显示"), "minimap", Page::Display);
            }
            Page::Open => {
                self.cmd(tr("打开文件…"), "open", Open, "Ctrl+O");
                self.cmd(tr("打开文件夹…"), "tree", OpenDirectory, "");
                self.cmd(tr("在新窗口打开…"), "tear", OpenSeparate, "Ctrl+Shift+O");
            }
            _ => {}
        }
        if page == Page::Root && v.popup.source == Source::Canvas {
            self.file_actions();
        }
    }
}

impl WorkspaceWindow {
    pub(crate) fn show_popup(
        &mut self,
        source: Source,
        pos: Point<Pixels>,
        path: Option<PathBuf>,
        output: Option<PathBuf>,
        cx: &mut Cx,
    ) {
        let id = match source {
            Source::Canvas | Source::Toolbar => self.nav.reading(),
            Source::Tab(id) => Some(id),
            _ => None,
        };
        self.popup = Popup {
            target: Target::capture(id, path.clone(), cx),
            source,
            path,
            output,
            document: self.nav.reading(),
            ..Default::default()
        };
        self.modal = match source {
            Source::Recent => Modal::Recent(pos),
            Source::Tab(id) => Modal::Tab(id, f32::from(pos.x), f32::from(pos.y)),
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
            && matches!(self.popup.source, Source::Tree(..))
            && self.popup.path.as_deref() == Some(path)
    }
    pub(crate) fn tools_popup(&mut self, page: Page, w: &Window, cx: &mut Cx) {
        let p = point(w.mouse_position().x - px(18.), px(self.header(cx) + 4.));
        self.show_popup(Source::Toolbar, p, None, None, cx);
        self.popup.page = page;
    }
    pub(crate) fn short_popup(&self, w: &Window, cx: &Cx) -> bool {
        let rows = self.rows(w, cx);
        rows.len() <= 9
            && rows.iter().any(|r| r.action == Action::Reveal)
            && rows.iter().any(|r| r.action == Action::Output) == self.popup.output.is_some()
            && rows.first().is_some_and(|r| !r.divider)
    }
    fn rows(&self, w: &Window, cx: &Cx) -> Vec<Row> {
        let mut rows = Rows {
            view: self,
            app: cx,
            items: vec![],
            divider: false,
        };
        if !self.popup.stack.is_empty() {
            rows.add(tr("返回"), "prev", Action::Back, "←");
            rows.separate();
        }
        if self.popup.page == Page::FileActions {
            rows.slots(Anchor::FileContext);
        } else if self.popup.page == Page::Status {
            rows.slots(Anchor::StatusTrailing);
        } else if !rows.objects(w)
            && let Some(id) = self.nav.reading()
        {
            rows.document(id, cx);
        }
        rows.items
    }
    pub(crate) fn close_popup(&mut self, cx: &mut Cx) {
        self.modal = self.popup.parent();
        self.popup = Default::default();
        cx.notify();
    }
    fn invoke_popup(&mut self, action: Action, w: &mut Window, cx: &mut Cx) {
        if app(cx).blocked() || self.closing.is_some() {
            return;
        }
        let source = self.popup.source;
        if matches!(source, Source::Canvas | Source::Toolbar)
            && self.popup.document != self.nav.reading()
        {
            return self.close_popup(cx);
        }
        match action {
            Action::Slot(anchor, n) => {
                let target = self.popup.target.clone();
                let entries = target.entries(anchor, cx);
                self.close_popup(cx);
                if let Some(entry) = entries.get(n) {
                    target.execute(entry, self, w, cx);
                }
                return;
            }
            Action::Group(page) => {
                self.popup
                    .stack
                    .push((self.popup.page, self.popup.selected.unwrap_or(0)));
                self.popup.page = page;
                // 首行是返回；键盘进入后直接选中首个实际动作。
                self.popup.selected = Some(1);
                self.popup.scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
                return;
            }
            Action::Back => {
                if let Some((page, index)) = self.popup.stack.pop() {
                    self.popup.page = page;
                    self.popup.selected = Some(index);
                    self.popup.scroll.set_offset(point(px(0.), px(0.)));
                    self.popup.scroll.scroll_to_item(index);
                    cx.notify();
                } else {
                    self.close_popup(cx);
                }
                return;
            }
            Action::Command(cmd) => {
                if cmd == Cmd::ViewMenu
                    && let Modal::Bars(p) = self.modal
                {
                    self.view_anchor.set(Bounds::new(p, size(px(1.), px(1.))));
                }
                self.act(cmd, w, cx);
                return;
            }
            _ => {}
        }
        let path = self.popup.path.take();
        let output = self.popup.output.take();
        let old = self.modal;
        self.close_popup(cx);
        match (action, source) {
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
                Action::CloseOthers(right) => {
                    let tabs = self
                        .nav
                        .tabs
                        .iter()
                        .copied()
                        .skip_while(|&t| right && t != id)
                        .filter(|&t| t != id)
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
        let items = self.rows(w, cx);
        let n = items.len();
        let current = self.popup.selected.filter(|&i| i < n);
        match key {
            "escape" => self.close_popup(cx),
            "left" => self.invoke_popup(Action::Back, w, cx),
            "up" | "down" if n > 0 => {
                let next = match (current, key) {
                    (Some(i), "up") => (i + n - 1) % n,
                    (Some(i), _) => (i + 1) % n,
                    (None, "up") => n - 1,
                    _ => 0,
                };
                self.popup.selected = Some(next);
                self.popup.scroll.scroll_to_item(next);
                cx.notify();
            }
            "enter" | "right" if n > 0 => {
                let action = match items[current.unwrap_or(0)].action {
                    // 鼠标直接点色样；键盘进入同一组按名称排列的颜色。
                    Action::Colors => Action::Group(Page::Colors),
                    other => other,
                };
                if key == "enter" || matches!(action, Action::Group(_)) {
                    self.invoke_popup(action, w, cx);
                }
            }
            _ => return false,
        }
        true
    }
    pub(super) fn context_menu(&self, p: Point<Pixels>, w: &Window, cx: &Cx) -> Div {
        let t = theme(cx);
        let mut m = Menu::new(self, t);
        let generation = app(cx).mods.generation;
        let items = self.rows(w, cx);
        let height = 30. * prefs(cx).ui_font_scale.max(1.);
        for (index, r) in items.into_iter().enumerate() {
            let action = r.action;
            let mut entry = m
                .entry(r.label, r.glyph, cx)
                .h(px(height))
                .cursor_pointer()
                .when(self.popup.selected == Some(index), |d| {
                    d.bg(t.soft).text_color(t.accent)
                })
                .hover(move |d| d.bg(t.soft).text_color(t.accent))
                .active(move |d| d.bg(t.line))
                .when(app(cx).test, |d| {
                    let probe = match action {
                        Action::Command(Cmd::Hud(_)) => Some(smoke::MENU_HUD),
                        Action::Command(Cmd::FindSelection) => Some(smoke::MENU_FIND),
                        Action::Merge => Some(smoke::MERGE_TAB),
                        Action::Group(Page::Move) => Some(smoke::MOVE_TAB),
                        Action::Group(Page::More) => Some(smoke::MORE),
                        Action::Group(Page::Display) => Some(smoke::DISPLAY),
                        Action::Forget => Some(smoke::REMOVE_RECENT),
                        Action::Reveal => Some(smoke::MENU_REVEAL),
                        _ => None,
                    };
                    d.when_some(probe, |d, i| d.relative().child(self.probe_exact(i)))
                });
            if action == Action::Colors {
                entry = entry.child(annotations::swatches(self, cx));
            } else {
                entry = entry.child(
                    mono(cx)
                        .text_color(t.muted)
                        .text_size(ui_size(12.))
                        .child(r.key),
                );
            }
            if action != Action::Colors {
                entry = entry.on_click(cx.listener(move |v, _, w, cx| {
                    if matches!(action, Action::Command(Cmd::Run(..)) | Action::Slot(..))
                        && (app(cx).mods.loading || app(cx).mods.generation != generation)
                    {
                        return;
                    }
                    v.popup.selected = Some(index);
                    v.invoke_popup(action, w, cx);
                }));
            }
            // 分隔线属于下一项，不占可选行号；首尾与连续空组不会画线。
            let item = col()
                .flex_none()
                .when(r.divider, |d| d.child(divider(t)))
                .child(entry);
            m.height += height - 29. + if r.divider { 9. } else { 0. };
            m.items.push(item.into_any_element());
        }
        // 同名标签保留路径提示。提示不是命令，不占键盘选择序号。
        if let Source::Tab(id) = self.popup.source
            && self.popup.page == Page::Root
            && let Some(path) = &self.popup.path
            && self.nav.tabs.iter().any(|&other| {
                other != id
                    && tab(cx, other)
                        .path()
                        .is_some_and(|p| p != *path && p.file_name() == path.file_name())
            })
            && let Some(parent) = path.parent()
        {
            m.items.push(
                div()
                    .px_2()
                    .py_1()
                    .truncate()
                    .text_color(t.muted)
                    .text_size(ui_size(12.))
                    .child(parent.display().to_string())
                    .into_any_element(),
            );
            m.height += 32.;
        }
        if self.popup.source == Source::Recent {
            m.items.push(
                div()
                    .px_2()
                    .py_1()
                    .text_color(t.muted)
                    .text_size(ui_size(12.))
                    .child(tr("仅移除记录，不删除原文件"))
                    .into_any_element(),
            );
            m.height += 32.;
        }
        m.panel(p, w).when(app(cx).test, |d| {
            d.child(self.probe_exact(smoke::MENU_PANEL))
        })
    }
}
