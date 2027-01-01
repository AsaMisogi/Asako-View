//! 工具栏、右键与设置编辑器共用稳定的命令名。模板只管位置，
//! 这里负责文档能力、动态标题与触发时的目标。未知 ID 永远不当成命令。
use super::*;
use config::workbench::LayoutNode;
pub(crate) fn describe(id: &str) -> (&'static str, &'static str, u8, &'static str) {
    match id {
        "rename_file" => (tr("重命名文件"), "ink", 1, "F2"),
        "copy_path" => (tr("复制文件路径"), "copy", 1, ""),
        "reveal" => (tr("打开所在目录"), "open", 1, ""),
        "filmstrip" => (tr("胶片条"), "filmstrip", 4, ""),
        "layers" => (tr("图层"), "layers", 2, ""),
        "sampling" => (tr("缩放采样"), "sampling", 2, ""),
        "free_rotate" => (tr("自由旋转"), "free-rotate", 2, ""),
        "rotate_left" => (tr("逆时针旋转"), "turn-left", 2, ""),
        "rotate_right" => (tr("顺时针旋转"), "rotate", 2, ""),
        "flip_x" => (tr("水平翻转"), "mirror-x", 2, ""),
        "flip_y" => (tr("垂直翻转"), "mirror-y", 2, ""),
        "image_info" => (tr("图片信息"), "details", 2, ""),
        "fit_window" => (tr("适应整页"), "fit", 3, "Ctrl+2"),
        "fit_width" => (tr("适应宽度"), "width", 3, "Ctrl+1"),
        "actual_size" => (tr("实际大小 · 100%"), "actual", 3, "Ctrl+0"),
        "zoom_out" => (tr("缩小"), "minus", 3, "Ctrl+-"),
        "zoom_in" => (tr("放大"), "plus", 3, "Ctrl+="),
        "single" => (tr("单页视图"), "book", 4, ""),
        "double" => (tr("双页对开"), "pair", 4, ""),
        "prev" => (tr("上一页"), "prev", 4, ""),
        "next" => (tr("下一页"), "next", 4, ""),
        "go" => (tr("快速跳页"), "book", 4, "Ctrl+G"),
        "thumbnails" => (tr("缩略图"), "picture", 5, ""),
        "minimap" => (tr("右侧缩略图条"), "minimap", 5, ""),
        "immersive_fullscreen" => (tr("沉浸全屏"), "fullscreen", 6, "Ctrl+Shift+F11"),
        "borderless" => (tr("无边框模式"), "bare", 6, "F10"),
        "lock_window" => (tr("锁定窗口位置"), "padlock", 6, ""),
        "topmost" => (tr("窗口置顶"), "top", 6, ""),
        "split" => (tr("分栏阅读"), "pair", 6, ""),
        "edit" => (tr("图片编辑"), "ink", 7, ""),
        "slides" => (tr("连续播放"), "slides", 7, ""),
        "sort" => (tr("文件夹排序"), "sort-asc", 8, ""),
        "reverse" => (tr("降序 ↓"), "sort-desc", 8, ""),
        "ground" => (tr("图片背景"), "ground", 8, ""),
        "reload" => (tr("重新加载当前页"), "refresh", 8, "F5"),
        "external_edit" => (tr("用外部编辑器打开原图"), "tear", 8, ""),
        "batch" => (tr("批量处理…"), "workspace", 8, ""),
        "open" => (tr("打开文件…"), "open", 9, ""),
        "open_directory" => (tr("打开文件夹…"), "tree", 9, ""),
        "open_separate" => (tr("在新标签页打开"), "plus", 9, ""),
        "new_draft" => (tr("新建 Markdown"), "markdown", 9, "Ctrl+N"),
        "recent" => (tr("最近文件"), "file", 9, ""),
        "favorites" => (tr("收藏夹"), "star", 9, "Ctrl+D"),
        "left" => (tr("标签栏左侧"), "prev", 0, ""),
        "right" => (tr("标签栏右侧"), "next", 0, ""),
        "desk" => (tr("主页"), "home", 0, "Alt+Home"),
        "workspace" => (tr("工作区"), "workspace", 0, ""),
        "vertical_tabs" => (tr("垂直标签页"), "pair", 0, "Ctrl+Shift+,"),
        "all_tabs" => (tr("全部标签与整理"), "down", 0, ""),
        "fold_extensions" => (tr("插件"), "puzzle", 0, ""),
        "bars_toggle" => (tr("收起或展开工具栏"), "bars", 0, "Ctrl+Shift+B"),
        "workspaces" => (tr("管理工作区"), "workspace", 9, ""),
        "settings" => (tr("阅读设置"), "settings", 9, "Ctrl+,"),
        "extensions" => (tr("插件与 Mod"), "puzzle", 9, ""),
        "about" => (tr("关于"), "details", 9, ""),
        "pdf_edit" => (tr("编辑 PDF"), "ink", 9, ""),
        "print" => (tr("打印…"), "print", 9, "Ctrl+P"),
        "save_pdf" => (tr("保存到 PDF"), "save", 9, "Ctrl+S"),
        "save_text" => (tr("保存文档"), "save", 9, "Ctrl+S"),
        "save_as" => (tr("另存为…"), "save", 9, ""),
        "export_text" => (tr("导出纯文本…"), "file", 9, ""),
        "copy" => (tr("复制"), "copy", 10, "Ctrl+C"),
        "cut" => (tr("剪切"), "select", 10, "Ctrl+X"),
        "paste" => (tr("粘贴"), "note", 10, "Ctrl+V"),
        "undo" => (tr("撤销"), "turn-left", 10, "Ctrl+Z"),
        "redo" => (tr("重做"), "rotate", 10, "Ctrl+Y"),
        "pen" => (tr("手绘墨迹"), "ink", 11, "P"),
        "highlight" => (tr("荧光高亮"), "highlight", 11, ""),
        "underline" => (tr("添加下划线"), "underline", 11, ""),
        "strike" => (tr("添加删除线"), "strike", 11, ""),
        "note" => (tr("添加便签批注…"), "note", 11, ""),
        "hand" => (tr("抓手平移"), "hand", 11, "H"),
        "select" => (tr("划词选择"), "select", 11, "V"),
        "search" => (tr("查找…"), "search", 12, "Ctrl+F"),
        "outline" => (tr("大纲"), "side", 12, ""),
        "cover_page" => (tr("双页首页独立成页"), "book", 8, ""),
        "spread_order" => (tr("双页顺序"), "pair", 8, ""),
        "gap" => (tr("页间距"), "seam", 8, ""),
        "paper" => (tr("纸面"), "ground", 6, ""),
        "mode" => (tr("切换阅读模式"), "book", 13, "Ctrl+E"),
        "book_engine" => (tr("切换阅读引擎"), "book", 13, ""),
        "wrap" => (tr("自动换行"), "rows", 13, "Alt+Z"),
        "line_numbers" => (tr("显示行号"), "keys", 13, ""),
        "font_smaller" => (tr("缩小字号"), "minus", 13, ""),
        "font_larger" => (tr("放大字号"), "plus", 13, ""),
        "encoding" => (tr("编码与换行符…"), "keys", 8, ""),
        "margin" => (tr("左右留白"), "seam", 8, ""),
        "select_all" => (tr("全选"), "select", 10, "Ctrl+A"),
        "find_selection" => (tr("在文档中查找所选文字"), "search", 12, ""),
        "web_search" => (tr("用 Bing 搜索所选文字 ↗"), "web", 12, ""),
        "present" => (tr("演讲者备注"), "presentation", 12, ""),
        "first" => (tr("首页"), "prev", 8, ""),
        "last" => (tr("末页"), "next", 8, ""),
        "new_tab" => (tr("新建主页"), "plus", 14, "Ctrl+T"),
        "tear" => (tr("移到独立窗口"), "tear", 14, ""),
        "merge" => (tr("合并到其他窗口"), "pair", 14, ""),
        "close" => (tr("关闭"), "close", 15, ""),
        "close_others" => (tr("关闭其他标签页"), "close", 15, ""),
        "close_right" => (tr("关闭右侧标签页"), "next", 15, ""),
        "close_left" => (tr("关闭左侧标签页"), "prev", 15, ""),
        "remove" => (tr("移除"), "delete", 15, ""),
        "set_root" => (tr("设为根目录"), "tree", 8, ""),
        "favorite" => (tr("收藏夹"), "star", 8, ""),
        "refresh" => (tr("刷新"), "refresh", 8, ""),
        "toolbar" => (tr("显示顶部工具栏"), "bars", 5, ""),
        "hud" => (tr("显示底部阅读栏"), "seam", 5, ""),
        "customize" => (tr("自定义此工具栏…"), "settings", 0, ""),
        "more" => (tr("更多"), "more", 0, ""),
        "export" => (tr("导出副本…"), "copy", 9, ""),
        "crop" => (tr("裁剪"), "fit", 11, ""),
        "draw" => (tr("手绘墨迹"), "ink", 11, ""),
        "add" => (tr("添加图片"), "plus", 11, ""),
        "output" => (tr("输出设置"), "settings", 11, ""),
        "run" => (tr("开始批量导出"), "save", 11, ""),
        "clear" => (tr("清空"), "delete", 8, ""),
        "use_native" => (tr("使用内置阅读器"), "book", 8, ""),
        "tree" => (tr("文件树"), "tree", 16, "Ctrl+Shift+E"),
        "side" => (tr("文档侧边栏"), "side", 16, ""),
        "theme" => (tr("主题"), "theme", 8, ""),
        "sync" => (tr("同步滚动与移动"), "sync-scroll", 16, ""),
        "stack" => (tr("上下分栏"), "rows", 16, ""),
        "confine" => (tr("限制移动范围"), "pan-lock", 8, ""),
        "svg" => (tr("预览 SVG 图片"), "picture", 13, ""),
        "syntax" => (tr("代码语言与配色"), "code", 13, ""),
        "palette" => (tr("命令面板"), "keys", 8, "Ctrl+K"),
        "selection_bar" => (tr("划词悬浮工具条"), "selbar", 8, ""),
        "notes" => (tr("标注"), "note", 11, ""),
        "view" => (tr("视图与缩放"), "book", 8, ""),
        "deselect" => (tr("取消选择"), "close", 8, ""),
        "reading" => (tr("阅读设置"), "settings", 8, "Ctrl+,"),
        "group_tab" => (tr("标签分组"), "workspace", 14, ""),
        _ => (tr("子菜单"), "more", 0, ""),
    }
}
/// 只移动五种文档栏的默认右轨。有效补丁包含母版和当前工作区；
/// 改名或显隐不等于拖动，显式移回根层（空父组）也算用户指定位置。
pub(super) fn default_rail(c: &WindowPrefs, surface: Surface) -> bool {
    use Surface::*;
    matches!(
        surface,
        PdfToolbar | EbookToolbar | OfficeToolbar | PresentationToolbar | TextToolbar
    ) && c
        .workbench
        .surfaces
        .get(&surface)
        .and_then(|s| s.nodes.get("minimap"))
        .is_none_or(|d| d.order.is_none() && d.parent.is_none())
}

/// 模板未列出的原有宿主专属入口也允许单独调整；与内置节点共享稀疏差量。
pub(crate) fn nodes(a: &AppState, scope: Option<&str>, surface: Surface) -> Vec<LayoutNode> {
    use Surface::*;
    let mut items = a.config.resolve_surface(scope, surface);
    let patch = a.config.prefs(scope).workbench.surfaces.get(&surface);
    // 将三种模式作为相邻的一组。旧模板中的其它顺序值和用户显式的隐藏/父组均不变。
    if matches!(
        surface,
        TextToolbar
            | TextMenu
            | ExtensionToolbar
            | ExtensionMenu
            | OfficeToolbar
            | OfficeMenu
            | EbookToolbar
            | EbookMenu
            | PresentationToolbar
            | PresentationMenu
            | PdfToolbar
            | PdfMenu
            | PageMenu
    ) {
        for node in &mut items {
            let i = match node.id.as_str() {
                "fit_width" => 0,
                "fit_window" => 1,
                "actual_size" => 2,
                _ => continue,
            };
            let delta = patch.and_then(|p| p.nodes.get(&node.id));
            if delta.and_then(|d| d.visible).is_none() {
                node.visible = true;
            }
            if delta.and_then(|d| d.parent.as_ref()).is_none() {
                node.parent = if matches!(
                    surface,
                    TextToolbar | TextMenu | ExtensionToolbar | ExtensionMenu
                ) {
                    String::new()
                } else {
                    "more".into()
                };
            }
            if delta.and_then(|d| d.order).is_none() {
                node.order = 7700 + i * 100;
            }
        }
    }
    let mut extras = Vec::new();
    match surface {
        HomeToolbar | HomeMenu => extras.push("palette"),
        TabMenu => extras.extend(["sync", "stack"]),
        BatchToolbar | BatchMenu => extras.extend(["undo", "redo"]),
        OfficeMenu | OfficeToolbar | EbookMenu | EbookToolbar | PresentationMenu
        | PresentationToolbar | PdfMenu | PageMenu | PdfToolbar => {
            extras.extend(["select", "notes", "save_as", "view", "undo", "redo"]);
        }
        SelectionMenu => extras.extend(["deselect", "copy_path", "reveal", "undo", "redo"]),
        _ => {}
    }
    let doc = matches!(
        surface,
        PictureToolbar
            | GalleryToolbar
            | PictureMenu
            | GalleryMenu
            | TextToolbar
            | TextMenu
            | OfficeMenu
            | OfficeToolbar
            | EbookMenu
            | EbookToolbar
            | PresentationMenu
            | PresentationToolbar
            | PdfMenu
            | PageMenu
            | PdfToolbar
    );
    if doc {
        if matches!(
            surface,
            PictureToolbar | GalleryToolbar | PictureMenu | GalleryMenu
        ) {
            extras.extend([
                "tree", "sync", "stack", "toolbar", "theme", "palette", "reading",
            ]);
        } else {
            extras.extend([
                "side",
                "tree",
                "sync",
                "stack",
                "toolbar",
                "hud",
                "theme",
                "palette",
                "selection_bar",
                "reading",
                "open_separate",
            ]);
        }
    }
    if matches!(surface, TextToolbar | TextMenu | EbookToolbar | EbookMenu) {
        extras.push("book_engine");
    }
    // 放在已有项之后，新增节点不改变旧菜单的排序基数和用户的稀疏自定义位置。
    if doc && !matches!(surface, GalleryToolbar | GalleryMenu) {
        extras.push("print");
    }
    // 追加到“更多”末尾，原有节点和工具栏默认顺序不变。
    if surface == EbookToolbar {
        extras.extend(["highlight", "underline", "note"]);
    }
    for (n, &id) in extras.iter().enumerate() {
        if items.iter().any(|item| item.id == id) {
            continue;
        }
        let d = patch
            .and_then(|p| p.nodes.get(id))
            .cloned()
            .unwrap_or_default();
        let (parent, order) = match id {
            "print"
                if matches!(
                    surface,
                    PictureMenu
                        | TextMenu
                        | PdfMenu
                        | PageMenu
                        | OfficeMenu
                        | EbookMenu
                        | PresentationMenu
                ) =>
            {
                ("", 46080)
            }
            "book_engine" => ("", 3584),
            "undo" | "redo" if matches!(surface, BatchToolbar | BatchMenu) => {
                ("", -2048 + n as i64 * 512)
            }
            "sync" | "stack"
                if matches!(
                    surface,
                    TabMenu
                        | PdfMenu
                        | PageMenu
                        | TextMenu
                        | PictureMenu
                        | GalleryMenu
                        | OfficeMenu
                        | EbookMenu
                        | PresentationMenu
                ) =>
            {
                ("", 48000 + n as i64 * 512)
            }
            "palette" if matches!(surface, HomeToolbar | HomeMenu) => ("", -1024),
            _ => ("more", 50000 + n as i64 * 1024),
        };
        let parent = d.parent.unwrap_or_else(|| parent.into());
        let parent = if items.iter().any(|i| i.id == parent && i.group) {
            parent
        } else {
            String::new()
        };
        items.push(LayoutNode {
            id: id.into(),
            parent,
            visible: d.visible.unwrap_or(true),
            title: d.title,
            order: d.order.unwrap_or(order),
            collapsed: false,
            group: false,
        });
    }

    // 工作台预览和实际构建共用排序。仅改变本次解析的右轨，不移动模板中任何旧编号。
    if default_rail(a.config.prefs(scope), surface) {
        let end = items
            .iter()
            .filter(|n| n.parent.is_empty() && n.id != "minimap")
            .map(|n| n.order)
            .max()
            .unwrap_or_default();
        if let Some(rail) = items.iter_mut().find(|n| n.id == "minimap") {
            rail.order = end.saturating_add(1024);
        }
    }
    if surface != EditorToolbar {
        items.sort_by_key(|n| n.order);
    }
    items
}

impl TabEntry {
    pub(crate) fn picture_minimap(&self) -> bool {
        self.picture().is_some() || self.visual_route() == Some(RichViewKind::Svg)
    }
}

impl WorkspaceWindow {
    // 所有渲染入口按当前有效补丁缓存，切换工作区、导入或撤销后同时失效。
    pub(crate) fn surface_nodes(&self, surface: Surface, cx: &App) -> Arc<[LayoutNode]> {
        let a = app(cx);
        let scope = a.routing.scope(self.entity_id);
        let patch = a.config.prefs(scope).workbench.surfaces.get(&surface);
        let mut cache = self.templates.borrow_mut();
        if !cache
            .get(&surface)
            .is_some_and(|(last, _)| last.as_ref() == patch)
        {
            cache.insert(surface, (patch.cloned(), nodes(a, scope, surface).into()));
        }
        cache[&surface].1.clone()
    }
    pub(crate) fn doc_surface(&self, toolbar: bool, cx: &App) -> Surface {
        use Surface::*;
        let choose = |a, b| if toolbar { a } else { b };
        if self.main_surface(cx).is_some() {
            return choose(ExtensionToolbar, ExtensionMenu);
        }
        let Some(e) = self.nav.reading().and_then(|i| app(cx).sessions.get(&i)) else {
            return choose(HomeToolbar, HomeMenu);
        };
        if let Some(p) = e.picture() {
            if p.editor.is_batch() {
                return choose(BatchToolbar, BatchMenu);
            }
            if p.editor.active() {
                return choose(EditorToolbar, EditorMenu);
            }
            return if p.is_gallery() {
                choose(GalleryToolbar, GalleryMenu)
            } else {
                choose(PictureToolbar, PictureMenu)
            };
        }
        if !toolbar
            && (e.flow().is_some_and(|f| !f.range().is_empty())
                || e.pdf()
                    .is_some_and(|s| !s.source.active && !s.selection.lines.is_empty()))
        {
            return SelectionMenu;
        }
        if let Some(f) = e.text() {
            return if f.file.borrow().office.is_some() {
                choose(OfficeToolbar, OfficeMenu)
            } else {
                choose(TextToolbar, TextMenu)
            };
        }
        match e.pdf().map(|s| s.meta.kind) {
            Some(DocumentKind::Presentation) => choose(PresentationToolbar, PresentationMenu),
            Some(DocumentKind::Epub) => choose(EbookToolbar, EbookMenu),
            Some(DocumentKind::Word | DocumentKind::Workbook) => choose(OfficeToolbar, OfficeMenu),
            Some(DocumentKind::Pdf) => choose(PdfToolbar, PdfMenu),
            _ => choose(PdfToolbar, PageMenu),
        }
    }
    pub(super) fn surface_for(&self, source: Source, cx: &App) -> Surface {
        use Surface::*;
        match source {
            Source::Canvas => self.doc_surface(false, cx),
            Source::Toolbar => ToolbarMenu,
            Source::WindowBar => WindowBar,
            Source::Home => HomeMenu,
            Source::Tab(_) => TabMenu,
            Source::Recent => RecentMenu,
            Source::Tree(..) => TreeMenu,
            Source::Favorite => FavoriteMenu,
            Source::Workspace => WorkspaceMenu,
            Source::Batch => BatchMenu,
        }
    }
}
pub(super) struct Build<'a> {
    pub view: &'a WorkspaceWindow,
    pub surface: Surface,
    pub target: &'a CapturedTarget,
    pub w: Option<&'a Window>,
    pub cx: &'a Cx<'a>,
}
impl Build<'_> {
    fn item(&self, id: &str) -> Option<Row> {
        use Cmd::*;
        use annotations::Annotate::{Highlight, Note, Strike, Underline};
        let native = self
            .target
            .document
            .filter(|_| self.surface == Surface::SelectionMenu)
            .and_then(|id| flow_notes::Target::capture(id, self.cx));
        use picture::Tool;
        let v = self.view;
        let cx = self.cx;
        let c = v.preferences(cx);
        let e = v
            .nav
            .reading()
            .or_else(|| v.nav.active.filter(|&id| tab(cx, id).file_plugin()))
            .and_then(|id| app(cx).sessions.get(&id));
        let pic = e.and_then(TabEntry::picture);
        let spread = pic.map(|p| p.spread).or_else(|| e?.pdf().map(|s| s.spread));
        let step = if pic.is_some() { 1.25 } else { 1.1 };
        let src = self.target.source;
        let (title, mut glyph, mut bucket, key) = describe(id);
        let mut label = title.to_owned();
        let mut children = vec![];
        let mut on = false;
        let mut key = key;
        let file = self.target.path.as_deref();
        let tab = if let Source::Tab(i) = src {
            Some(i)
        } else {
            None
        };
        let editor = matches!(
            self.surface,
            Surface::EditorToolbar
                | Surface::EditorMenu
                | Surface::BatchMenu
                | Surface::BatchToolbar
        );
        let action = match id {
            "rename_file"
                if file.is_some()
                    && !matches!(
                        src,
                        Source::Tree(_, true, _) | Source::Favorite | Source::Workspace
                    ) =>
            {
                Action::Rename
            }
            "copy_path" if file.is_some() => Action::CopyPath,
            "reveal" if file.and_then(tree::parent_dir).is_some() => Action::Reveal,
            "customize" => {
                label = tr("自定义此工具栏…").into();
                Action::Customize(v.doc_surface(true, cx))
            }
            "split" => Action::Command(Split(tab)),
            "tear" => Action::Tear,
            "merge" if v.merge_destination(tab?, self.w?, cx).is_some() => Action::Merge,
            "close" => Action::Close,
            "close_others" if v.tabs_for(tab?).len() > 1 => Action::CloseOthers(0),
            "close_left" if v.tabs_for(tab?).first() != tab.as_ref() => Action::CloseOthers(-1),
            "close_right" if v.tabs_for(tab?).last() != tab.as_ref() => Action::CloseOthers(1),
            "open"
                if matches!(
                    src,
                    Source::Tree(_, false, false)
                        | Source::Recent
                        | Source::Favorite
                        | Source::Workspace
                ) =>
            {
                label = tr("打开").into();
                Action::Open(false)
            }
            "open_separate" if matches!(src, Source::Tree(_, false, false) | Source::Recent) => {
                if src == Source::Recent {
                    label = tr("在新窗口打开").into();
                }
                Action::Open(true)
            }
            "open_directory" if matches!(src, Source::Tree(_, true, false)) => Action::Directory,
            "set_root" if matches!(src, Source::Tree(_, true, false)) => Action::Root,
            "refresh" if matches!(src, Source::Tree(..)) => Action::RefreshTree,
            "remove" if src == Source::Recent => {
                label = tr("从最近列表移除").into();
                Action::Forget
            }
            "remove" if matches!(src, Source::Favorite | Source::Workspace) => Action::RemoveMember,
            "favorite" if matches!(src, Source::Tree(..) | Source::Recent) => Action::Favorite,
            "run" if editor => {
                label = pic?.editor.batch_export_label()?.into();
                Action::Editor("run")
            }
            "output" if self.target.output.is_some() => {
                label = tr("定位已保存的输出").into();
                Action::Output
            }
            _ if editor
                && pic.is_some_and(|p| p.editor.active())
                && matches!(
                    id,
                    "undo"
                        | "redo"
                        | "save_as"
                        | "export"
                        | "crop"
                        | "draw"
                        | "fit_window"
                        | "rotate_left"
                        | "rotate_right"
                        | "flip_x"
                        | "flip_y"
                        | "add"
                        | "remove"
                        | "output"
                        | "run"
                        | "clear"
                ) =>
            {
                Action::Editor(editor_key(id)?)
            }
            _ if editor
                && matches!(
                    id,
                    "fit_width" | "actual_size" | "zoom_in" | "zoom_out" | "remove" | "image_info"
                ) =>
            {
                return None;
            }
            "open_separate" if matches!(src, Source::Canvas | Source::Toolbar) => {
                key = "Ctrl+Shift+O";
                label = tr("在新窗口打开…").into();
                Action::Command(OpenSeparate)
            }
            "open" if !matches!(src, Source::Tree(..)) => {
                key = "Ctrl+O";
                Action::Command(Open)
            }
            "open_directory" if matches!(src, Source::Canvas | Source::Toolbar | Source::Home) => {
                Action::Command(OpenDirectory)
            }
            "present" if !v.frame.bare && !v.clean && e?.flow().is_none() => Action::Notes,
            "view" | "single" | "double" | "spread_order" | "rotate_right"
                if e?.flow().is_some() =>
            {
                return None;
            }
            "export_text" if e?.flow().is_none() => return None,
            "save_text" if e?.text().is_none() => return None,
            "save_pdf" if e?.pdf().is_none() => return None,
            "save_as" => {
                key = "Ctrl+Shift+S";
                Action::Command(SaveAs)
            }
            "thumbnails" if pic.is_some() && c.bars_collapsed => return None,
            "hud" if c.bars_collapsed => return None,
            "thumbnails" if pic.is_some() && v.split.is_none() => {
                Action::Command(Hud(c.hud.toggle(v.clean)))
            }
            "thumbnails" if v.split.is_none() => Action::Command(Drawer(1)),
            // 扩展可能自管 F11。只要整组还开着，先解除当前窗口的手动折叠。
            "toolbar"
                if v.document_toolbar_folded(cx)
                    && !v.bars_collapsed(cx)
                    && c.toolbar.visible(v.clean && !v.nav.home) =>
            {
                Action::Command(Toolbar(c.toolbar))
            }
            "toolbar" if self.target.bars_owner.is_some() || c.bars_collapsed => {
                Action::Command(BarsToggle)
            }
            "toolbar" => Action::Command(Toolbar(c.toolbar.toggle(v.clean))),
            "hud" if v.split.is_none() => Action::Command(Hud(c.hud.toggle(v.clean))),
            "spread_order" | "cover_page" if spread?.mode != PageLayoutMode::Double => return None,
            "spread_order" => {
                let rtl = spread?.order == SpreadOrder::RightToLeft;
                if self.w.is_some() {
                    label = if rtl {
                        tr("双页顺序 · 左 1 右 2")
                    } else {
                        tr("双页顺序 · 左 2 右 1")
                    }
                    .into();
                }
                Action::Command(Order(if rtl {
                    SpreadOrder::LeftToRight
                } else {
                    SpreadOrder::RightToLeft
                }))
            }
            "highlight"
                if native.is_some()
                    || v.supports(Mark(Underline), cx)
                        && e?.pdf().is_some_and(|s| !s.selection.lines.is_empty()) =>
            {
                bucket = 12;
                for (i, value) in app(cx)
                    .config
                    .brushes
                    .annotation_colors
                    .into_iter()
                    .enumerate()
                {
                    children.push(Row::simple(
                        annotations::color_name(i, value),
                        "highlight",
                        Action::Command(if let Some(target) = native {
                            Flow(if i == 4 {
                                flow_notes::Action::Custom(target)
                            } else {
                                flow_notes::Action::Add(target, flow::Kind::Highlight, value)
                            })
                        } else {
                            Mark(Highlight(annotation::Color::from_rgb(value)))
                        }),
                    ));
                }
                Action::Colors
            }
            "book_engine" => {
                label = if e?.other_book_engine()? == config::EbookEngine::Native {
                    tr("切换至原生阅读")
                } else {
                    tr("切换至 Calibre 排版")
                }
                .into();
                Action::Command(SwitchBook)
            }
            "syntax" if e?.text().is_some() && e?.capabilities().text_encoding => Action::Syntax,
            "reload"
                if matches!(
                    self.surface,
                    Surface::ExtensionToolbar | Surface::ExtensionMenu
                ) =>
            {
                Action::ReloadView
            }
            "use_native" if file.is_none() => return None,
            "sync" | "stack" if v.split.is_none() => return None,
            // 位图定位小窗仍只支持单栏；文档导航轨随栏独立绘制。
            "minimap" if pic.is_some() && v.split.is_some() => return None,
            "cut" | "paste" if !writable(e?) => return None,
            "copy" | "cut"
                if pic.is_none()
                    && self.surface != Surface::SelectionMenu
                    && !e?.flow().is_some_and(|f| !f.range().is_empty())
                    && !e?.pdf().is_some_and(|p| !p.selection.lines.is_empty()) =>
            {
                return None;
            }
            "select_all" if e?.flow().is_none() => return None,
            "line_numbers" if e?.flow().is_none() => return None,
            "font_larger" | "font_smaller" if e?.flow().is_none() => {
                let larger = id == "font_larger";
                let hint = if larger {
                    tr("纸面等比放大 · 提取文字后可单独调字号|Ctrl+Alt+=")
                } else {
                    tr("纸面等比缩小 · 提取文字后可单独调字号|Ctrl+Alt+-")
                };
                let (name, shortcut) = hint.split_once('|')?;
                label = name.into();
                key = shortcut;
                Action::Command(Font(if larger { 1 } else { -1 }))
            }
            "cover_page" if e?.flow().is_some() => return None,
            "notes" if v.split.is_some() => return None,
            "rotate_left" => Action::Command(PictureTool(Tool::Left)),
            "rotate_right" => Action::Command(Rotate),
            "flip_x" => Action::Command(PictureTool(Tool::FlipX)),
            "flip_y" => Action::Command(PictureTool(Tool::FlipY)),
            "image_info" => Action::Command(PictureTool(Tool::Details)),
            "fit_window" => Action::Command(Fit(false)),
            "fit_width" => Action::Command(Fit(true)),
            "actual_size" => Action::Command(Zoom(1.)),
            "zoom_out" => Action::Command(Scale(1. / step)),
            "zoom_in" => Action::Command(Scale(step)),
            "single" => Action::Command(Layout(PageLayoutMode::Single)),
            "double" => Action::Command(Layout(PageLayoutMode::Double)),
            "prev" => Action::Command(Prev),
            "next" => Action::Command(Next),
            "go" => Action::Command(Go),
            "minimap" => Action::Command(Minimap),
            "immersive_fullscreen" => Action::Command(ImmersiveFullscreen),
            "borderless" => Action::Command(Borderless),
            "lock_window" => Action::Command(LockWindow),
            "topmost" => Action::Command(Topmost),
            "edit" => Action::Command(PictureEdit),
            "slides" => Action::Command(PictureTool(Tool::Slides)),
            "filmstrip" => Action::Command(PictureTool(Tool::Filmstrip)),
            "layers" if pic?.has_layers() => Action::Command(PictureTool(Tool::Layers)),
            "sampling" => Action::Command(PictureTool(Tool::Sampling)),
            "free_rotate" => Action::Command(PictureTool(Tool::FreeRotate)),
            "sort" => Action::Command(PictureTool(Tool::Sort)),
            "reverse" => Action::Command(PictureTool(Tool::Reverse)),
            "ground" => Action::Command(PictureTool(Tool::Ground)),
            "reload" => Action::Command(PictureReload),
            "external_edit" => Action::Command(PictureExternal),
            "batch" => Action::Command(PictureBatch),
            "new_draft" => Action::Command(NewDraft("md")),
            "recent" if c.show_recent_on_home => {
                if app(cx).config.recent_files.is_empty() {
                    return None;
                }
                Action::RecentGroup
            }
            "favorites" => Action::Command(Favorites),
            "workspaces" => Action::Command(Workspaces),
            "settings" => Action::Command(Settings),
            "extensions" => Action::Command(Mods),
            "about" => Action::Command(About),
            "pdf_edit" => Action::Command(PdfEdit),
            "print" => Action::Command(Print),
            "save_pdf" => Action::Command(SavePdf(false)),
            "save_text" => Action::Command(SaveText(false)),
            "export_text" => Action::Command(ExportText),
            "copy" => Action::Command(Copy),
            "cut" => Action::Command(Cut),
            "paste" => Action::Command(Paste),
            "undo" => Action::Command(Undo(false)),
            "redo" => Action::Command(Undo(true)),
            "pen" => Action::Command(Pen),
            "underline" | "strike" | "note" if native.is_some() => {
                let (kind, index) = match id {
                    "underline" => (flow::Kind::Underline, 2),
                    "strike" => (flow::Kind::Strikeout, 3),
                    _ => (flow::Kind::Note, 0),
                };
                Action::Command(Flow(flow_notes::Action::Add(
                    native?,
                    kind,
                    app(cx).config.brushes.annotation_colors[index],
                )))
            }
            "underline" => Action::Command(Mark(Underline)),
            "strike" => Action::Command(Mark(Strike)),
            "note" => Action::Command(Mark(Note(None))),
            "hand" => Action::Command(Hand(true)),
            "select" => Action::Command(Hand(false)),
            "search" => Action::Command(Search),
            "outline" => Action::Command(Drawer(0)),
            "cover_page" => Action::Command(CoverPage),
            "gap" => Action::Command(Seam),
            "paper" => Action::Command(PaperMenu),
            "mode" => Action::Command(Mode),
            "wrap" => Action::Command(Wrap),
            "line_numbers" => Action::Command(LineNumbers),
            "font_smaller" => Action::Command(Font(-1)),
            "font_larger" => Action::Command(Font(1)),
            "encoding" => Action::Command(Encoding(EncodingMode::Convert)),
            "margin" => Action::Command(Reading),
            "select_all" => Action::Command(All),
            "find_selection" => Action::Command(FindSelection),
            "web_search" => Action::Command(WebSearch),
            "first" => Action::Command(Home),
            "last" => Action::Command(End),
            "new_tab" => Action::Command(NewHome),
            "use_native" => Action::Command(UseNative),
            "tree" => Action::Command(Tree),
            "side" => Action::Command(Side),
            "theme" => Action::Command(ThemeMenu),
            "sync" => Action::Command(LinkPanes),
            "stack" => Action::Command(StackPanes),
            "confine" => Action::Command(PictureTool(Tool::Confine)),
            "svg" => Action::Command(SvgPreview),
            "palette" => Action::Command(Palette),
            "selection_bar" => Action::Command(SelectionBar),
            "notes" => Action::Command(Drawer(2)),
            "view" => Action::Command(ViewMenu),
            "deselect" => Action::Command(Deselect),
            "reading" => Action::Command(Reading),
            _ => return None,
        };
        // 工具栏与菜单均按同一语义组排版。缩略条与阅读切换放在一起。
        if matches!(id, "thumbnails" | "minimap" | "spread_order") {
            bucket = 4;
        }
        if let Action::Command(cmd) = action {
            if !v.supports(cmd, cx) {
                return None;
            }
            on = match cmd {
                Mode => {
                    label = e?.mode_command();
                    false
                }
                SavePdf(false) => {
                    label = if e?.pdf()?.meta.kind == DocumentKind::Pdf {
                        tr("写回保存到 PDF|Ctrl+S")
                    } else {
                        tr("保存标注到阅读副本|Ctrl+S")
                    }
                    .split('|')
                    .next()?
                    .into();
                    false
                }
                SavePdf(true) if e?.pdf()?.deck.is_some() => {
                    label = tr("另存为 PDF 副本").into();
                    false
                }
                Copy if pic.is_some() => {
                    label = tr("复制图片").into();
                    false
                }
                // 菜单只描述被勾选的状态。按钮的下一步动作由 Row::toolbar_hint 单独生成。
                LockWindow => v.frame.locked,
                Topmost => v.frame.top,
                ImmersiveFullscreen => {
                    if v.app_fullscreen() {
                        glyph = "exit-fullscreen";
                    }
                    v.app_fullscreen()
                }
                Borderless => v.frame.bare || v.immersive_view(cx),
                Split(_) => v.split.is_some(),
                Minimap if e?.picture_minimap() => {
                    label = tr("定位小窗").into();
                    c.pictures.minimap
                }
                Minimap => c.minimap_rail,
                SelectionBar => c.show_selection_bar,
                Hud(_) => {
                    label = tr("显示底部阅读栏").into();
                    v.hud_visible(cx) && v.folded_hud(cx).is_none()
                }
                Toolbar(_) => {
                    !v.document_toolbar_folded(cx) && c.toolbar.visible(v.clean && !v.nav.home)
                }
                BarsToggle => {
                    label = if v.bars_collapsed(cx) {
                        tr("展开工具栏与底栏")
                    } else {
                        tr("收起工具栏与底栏")
                    }
                    .into();
                    false
                }
                Zoom(_) => e.is_some_and(|entry| entry.zoom_active(cmd)),
                Hand(h) => !v.pen && (v.hand == h || h && !v.supports(Hand(false), cx)),
                Pen => v.pen,
                PaperMenu => {
                    children = paper_rows(None, c, cx);
                    c.paper_preset != PaperChoice::Original
                }
                PictureTool(Tool::Ground) => {
                    children = ground_rows(c, cx);
                    matches!(c.pictures.ground, config::PictureGround::Paper(_))
                }
                Wrap => e.map_or(c.source_word_wrap, |e| e.effective_wrap(c.source_word_wrap)),
                LineNumbers => c.reading_line_numbers,
                CoverPage => spread?.cover,
                Layout(mode) => mode == spread?.mode,
                Drawer(i) => v.side && v.drawer == i && !v.clean,
                Tree => v.side && v.tree_visible(cx) && !v.clean,
                Side => v.side && !v.tree_visible(cx) && !v.clean,
                LinkPanes => v.split.as_ref()?.linked,
                StackPanes => v.split.as_ref()?.stacked,
                PictureTool(Tool::Filmstrip) => pic?.filmstrip_open(),
                PictureTool(Tool::Layers) => pic?.layers_open(),
                PictureTool(tool @ (Tool::FreeRotate | Tool::Sampling)) => {
                    matches!(v.modal,Modal::PictureMenu(open,_) if open==tool)
                }
                PictureTool(Tool::Sort) => {
                    if self.w.is_none() {
                        label = picture::Picture::sort_label(c.pictures.sort).into();
                    }
                    matches!(v.modal, Modal::PictureMenu(Tool::Sort, _))
                }
                PictureTool(Tool::Slides) => {
                    let playing = pic?.slides.playing;
                    if playing {
                        glyph = "pause";
                    }
                    playing
                }
                PictureTool(Tool::FlipX) => pic?.flipped(true),
                PictureTool(Tool::FlipY) => pic?.flipped(false),
                PictureTool(Tool::Confine) => c.pictures.confined,
                PictureTool(Tool::Reverse) => {
                    // 图标显示当前排序，菜单和悬停提示说明点击后的方向。
                    label = if c.pictures.descending {
                        tr("改为升序 ↑")
                    } else {
                        glyph = "sort-asc";
                        tr("改为降序 ↓")
                    }
                    .into();
                    false
                }
                PictureReload if !pic?.online() => {
                    label = tr("重新读取文件夹与原图|F5").split('|').next()?.into();
                    false
                }
                PictureEdit => {
                    key = picture::edit_keys(cx).0;
                    false
                }
                PictureExternal => {
                    key = picture::edit_keys(cx).1;
                    false
                }
                Fit(width) => {
                    if !width && e.is_some_and(|e| e.pdf().is_none() || e.flow().is_some()) {
                        label = tr("适应窗口").into();
                    }
                    e.is_some_and(|entry| entry.zoom_active(cmd))
                }
                _ => false,
            };
        }
        if pic.is_some() {
            bucket = match id {
                "copy" => 1,
                "image_info" | "edit" | "batch" => 7,
                _ => bucket,
            };
        }
        // 复用 v1.3.3 的分隔线，不对用户排序做二次重排。右键另用原有快捷行分组。
        if self.w.is_none() {
            bucket = match id {
                "side" | "tree" | "open" | "save_text" | "save_pdf" | "pdf_edit" | "syntax"
                | "svg" => 16,
                "sort" | "reverse" | "reload" => 8,
                "single" | "double" | "spread_order" | "cover_page" => 4,
                "slides" | "flip_x" | "flip_y" | "ground" | "confine" | "image_info" => 2,
                "minimap" if e?.picture_minimap() => 2,
                "copy" | "batch" | "edit" if pic.is_some() => 7,
                "save_as" | "export" if editor => 9,
                "view" | "minimap" | "search" => 12,
                "theme" | "sync" | "stack" => 6,
                "select" | "hand" | "pen" | "highlight" | "underline" | "note" | "present" => 11,
                _ => bucket,
            };
        }
        Some(Row {
            picture: pic.is_some() || (id == "minimap" && e?.picture_minimap()),
            custom: false,
            label,
            glyph,
            key,
            bucket,
            action,
            on,
            children,
        })
    }
    pub(super) fn slots(&self, anchor: Anchor) -> Vec<Row> {
        self.target
            .plugin
            .entries(anchor, self.cx)
            .into_iter()
            .map(|entry| Row::simple(entry.title, "puzzle", Action::Slot(anchor, entry.cmd)))
            .collect()
    }
    fn level(&self, nodes: &[LayoutNode], parent: &str) -> Vec<Row> {
        let mut rows = Vec::new();
        for n in nodes.iter().filter(|n| n.visible && n.parent == parent) {
            // group_tab 是一个可由自定义菜单移动、收纳或隐藏的动作簇。
            // 依据右键冻结的目标生成，不从 nav.active 猜测。
            if n.id == "group_tab"
                && let Source::Tab(id) = self.target.source
            {
                let nav = &self.view.nav;
                let current = nav.groups.of(id);
                rows.push(Row::simple(
                    n.title
                        .clone()
                        .unwrap_or_else(|| tr("添加到新分组…").into()),
                    "plus",
                    Action::NewGroup,
                ));
                if current.is_some() {
                    rows.push(Row::simple(
                        tr("移出分组"),
                        "workspace",
                        Action::Assign(None),
                    ));
                }
                let mut more = Row::simple(
                    if current.is_some() {
                        tr("移到其他分组")
                    } else {
                        tr("添加到已有分组")
                    },
                    "workspace",
                    Action::Group,
                );
                let mut seen = HashSet::new();
                for &t in &nav.tabs {
                    if let Some(g) = nav.groups.of(t)
                        && Some(g) != current
                        && seen.insert(g)
                    {
                        more.children.push(Row::simple(
                            nav.groups.live.groups[&g].title.clone(),
                            "workspace",
                            Action::Assign(Some(g)),
                        ));
                    }
                }
                if !more.children.is_empty() {
                    rows.push(more);
                }
                continue;
            }
            let mut row = if n.group {
                let mut children = self.level(nodes, &n.id);
                if n.id == "more"
                    && self.target.document.is_some()
                    && (self.w.is_none() || self.target.source == Source::Canvas)
                {
                    children.extend(self.slots(Anchor::ReaderToolbarMore));
                }
                if children.is_empty() {
                    continue;
                }
                let mut r = Row::simple(describe(&n.id).0, "more", Action::Group);
                r.children = children;
                r
            } else if let Some(row) = self.item(&n.id) {
                row
            } else {
                continue;
            };
            if let Some(title) = &n.title {
                row.label.clone_from(title);
                row.custom = true;
            }
            // 跟随用户自定义的分栏入口位置；右键使用冻结目标，不依赖当前焦点。
            if n.id == "split"
                && self.w.is_some()
                && let Some(id) = (match self.target.source {
                    Source::Tab(id) => Some(id),
                    Source::Canvas => self.target.document,
                    _ => None,
                })
            {
                if self.view.split.is_some() {
                    rows.push(Row::simple(
                        tr("移至另一栏"),
                        "pair",
                        Action::Command(Cmd::MovePane(id)),
                    ));
                } else {
                    if !row.custom {
                        row.label = tr("向右分栏").into();
                    }
                    rows.push(Row::simple(
                        tr("向左分栏"),
                        "pair",
                        Action::Command(Cmd::SplitLeft(id)),
                    ));
                    rows.push(Row::simple(
                        tr("向下分栏"),
                        "rows",
                        Action::Command(Cmd::SplitDown(id)),
                    ));
                }
            }
            rows.push(row);
        }
        rows
    }
    pub(super) fn rows(&self) -> Vec<Row> {
        let nodes = self.view.surface_nodes(self.surface, self.cx);
        let mut rows = self.level(&nodes, "");
        if self.w.is_some() {
            // 不抢 WebView 内的网页右键；扩展操作从当前扩展标签或它的工具栏进入。
            if (self.surface == Surface::ToolbarMenu
                || self.surface == Surface::TabMenu
                    && matches!(self.target.source,Source::Tab(id) if self.view.nav.active==Some(id)))
                && self.view.main_surface(self.cx).is_some()
            {
                let extension = Build {
                    surface: Surface::ExtensionMenu,
                    ..*self
                };
                let mut group = Row::simple(tr("扩展视图"), "puzzle", Action::Group);
                group.children = extension.rows();
                rows.insert(0, group);
            }
            // 沿用自定义菜单的弹层、悬停链与冻结目标，不改变非 Markdown 的菜单。
            if self.target.source == Source::Canvas
                && let Some(target) = self
                    .target
                    .document
                    .and_then(|id| text_view::formatting::Target::capture(id, self.cx))
            {
                use text_view::formatting::{Choice, items};
                let mut group = Row::simple(tr("格式"), "markdown", Action::Group);
                for (_, label, choice) in items() {
                    let mut child = Row::simple(label, "code", Action::Format(target, choice));
                    if choice == Choice::Headings {
                        child.action = Action::Group;
                        child.children = (1..=6)
                            .map(|n| {
                                Row::simple(
                                    format!("H{n}"),
                                    "markdown",
                                    Action::Format(
                                        target,
                                        Choice::Apply(asakoview_text::format::Format::Heading(n)),
                                    ),
                                )
                            })
                            .collect();
                    }
                    group.children.push(child);
                }
                rows.insert(0, group);
            }
            if self.surface == Surface::SelectionMenu {
                rows.extend(self.slots(Anchor::SelectionContext));
            }
            if !matches!(
                self.target.source,
                Source::Home
                    | Source::Toolbar
                    | Source::Tree(_, true, _)
                    | Source::Tree(_, _, true)
            ) {
                let children = self.slots(Anchor::FileContext);
                if !children.is_empty() {
                    let mut group = Row::simple(tr("扩展操作"), "puzzle", Action::Group);
                    group.children = children;
                    rows.push(group);
                }
            }
            let (title, s) = if self.surface == Surface::ToolbarMenu {
                (tr("自定义此工具栏…"), self.view.doc_surface(true, self.cx))
            } else {
                (tr("自定义此菜单…"), self.surface)
            };
            if !rows
                .iter()
                .any(|r| matches!(r.action, Action::Customize(_)))
            {
                let customize = Row::simple(title, "settings", Action::Customize(s));
                if self.target.source == Source::Canvas
                    && let Some(more) = rows.iter_mut().find(|r| r.is_more())
                {
                    more.children.push(customize);
                } else {
                    rows.push(customize);
                }
            }
        }
        rows
    }
}
fn editor_key(id: &str) -> Option<&'static str> {
    [
        "undo",
        "redo",
        "save_as",
        "export",
        "crop",
        "draw",
        "fit_window",
        "rotate_left",
        "rotate_right",
        "flip_x",
        "flip_y",
        "add",
        "remove",
        "output",
        "run",
        "clear",
    ]
    .into_iter()
    .find(|&k| k == id)
}
/// 选区不得跨出可编辑工作表，也不能修改受保护页。
fn writable(e: &TabEntry) -> bool {
    let Some(f) = e.flow() else { return false };
    e.text().is_some_and(|s| {
        let file = s.file.borrow();
        if file.kind != DocumentKind::Workbook {
            return true;
        }
        let r = f.range();
        file.office
            .as_ref()
            .and_then(|book| book.sheet(file.buf.line_of(r.start)))
            .is_some_and(|sheet| {
                !sheet.protected() && file.buf.line_of(r.end) < sheet.start + sheet.rows.len()
            })
    })
}

#[test]
fn reader_defaults_separate_toolbar_and_context_without_losing_overrides() -> anyhow::Result<()> {
    use Surface::*;
    use config::workbench::NodeDelta;
    let mut a = AppState::new(true);
    a.config.add_workspace("A", vec![]);
    let surface = PictureToolbar;
    let direct = |s, a: &AppState| {
        nodes(a, Some("A"), s)
            .into_iter()
            .filter(|n| n.visible && n.parent.is_empty())
            .map(|n| n.id)
            .collect::<Vec<_>>()
    };
    let root = direct(surface, &a);
    for id in ["highlight", "underline", "note"] {
        assert!(
            nodes(&a, None, EbookToolbar)
                .iter()
                .any(|n| n.id == id && n.parent == "more" && n.visible)
        );
    }
    for s in [
        HomeToolbar,
        ExtensionToolbar,
        PictureToolbar,
        GalleryToolbar,
        PdfToolbar,
        TextToolbar,
        OfficeToolbar,
        EbookToolbar,
        PresentationToolbar,
        EditorToolbar,
        BatchToolbar,
    ] {
        assert_eq!(
            direct(s, &a)
                .iter()
                .filter(|id| *id == "immersive_fullscreen")
                .count(),
            1,
            "{s:?}"
        );
    }
    for s in [PictureToolbar, GalleryToolbar] {
        assert_eq!(
            direct(s, &a).join(" "),
            "tree open sort reverse reload single double spread_order cover_page filmstrip layers slides free_rotate flip_x flip_y sampling ground confine image_info minimap copy batch edit theme borderless immersive_fullscreen more"
        );
    }
    for s in [
        PictureToolbar,
        GalleryToolbar,
        PdfToolbar,
        TextToolbar,
        OfficeToolbar,
        EbookToolbar,
        PresentationToolbar,
    ] {
        for id in direct(s, &a) {
            if id == "actual_size" {
                assert_eq!(s, TextToolbar);
            }
            assert!(
                !matches!(
                    id.as_str(),
                    "split"
                        | "sync"
                        | "stack"
                        | "topmost"
                        | "lock_window"
                        | "copy_path"
                        | "reveal"
                        | "prev"
                        | "next"
                        | "go"
                        | "zoom_in"
                        | "zoom_out"
                ),
                "{s:?} {id}"
            );
        }
    }
    for id in [
        "copy",
        "copy_path",
        "reveal",
        "lock_window",
        "split",
        "topmost",
        "rotate_left",
        "rotate_right",
        "reading",
        "print",
        "batch",
    ] {
        assert!(direct(PictureMenu, &a).iter().any(|n| n == id));
    }
    // 隐藏的仓库项仍可由母版开启并插到最前，工作区自动跟随。
    a.config.set_node_delta(
        None,
        surface,
        "reveal",
        NodeDelta {
            visible: Some(true),
            order: Some(0),
            ..Default::default()
        },
    )?;
    assert_eq!(direct(surface, &a)[0], "reveal");
    a.config.revert_surface(None, surface)?;
    assert_eq!(direct(surface, &a), root);
    Ok(())
}

#[test]
fn document_rail_follows_more_unless_explicitly_placed() -> anyhow::Result<()> {
    use Surface::*;
    use config::workbench::NodeDelta;
    let mut a = AppState::new(true);
    a.config.add_workspace("A", vec![]);
    let scope = Some("A");
    for surface in [
        PdfToolbar,
        EbookToolbar,
        OfficeToolbar,
        PresentationToolbar,
        TextToolbar,
    ] {
        let root = |a: &AppState| {
            nodes(a, scope, surface)
                .into_iter()
                .filter(|n| n.parent.is_empty() && n.visible)
                .map(|n| n.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(root(&a).last().unwrap(), "minimap");
        a.config.set_node_delta(
            scope,
            surface,
            "minimap",
            NodeDelta {
                title: Some("导航".into()),
                visible: Some(true),
                ..Default::default()
            },
        )?;
        assert_eq!(root(&a).last().unwrap(), "minimap");
        // 母版显式拖动，工作区只改标题也应继承顺序。
        a.config.set_node_delta(
            None,
            surface,
            "minimap",
            NodeDelta {
                order: Some(0),
                ..Default::default()
            },
        )?;
        assert_eq!(root(&a)[0], "minimap");
        a.config.revert_surface(None, surface)?;
        a.config.set_node_delta(
            scope,
            surface,
            "minimap",
            NodeDelta {
                parent: Some("more".into()),
                ..Default::default()
            },
        )?;
        assert!(!root(&a).iter().any(|n| n == "minimap"));
        assert_eq!(
            nodes(&a, scope, surface)
                .iter()
                .filter(|n| n.id == "minimap" && n.parent == "more")
                .count(),
            1
        );
        a.config.revert_surface(scope, surface)?;
        a.config.set_node_delta(
            scope,
            surface,
            "minimap",
            NodeDelta {
                visible: Some(false),
                ..Default::default()
            },
        )?;
        assert!(!root(&a).iter().any(|n| n == "minimap"));
    }
    Ok(())
}
