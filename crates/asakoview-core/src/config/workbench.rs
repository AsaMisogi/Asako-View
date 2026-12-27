//! 工作台只存相对内置模板的差量，绝不保存一整排按钮的副本。ID 是命令契约，
//! 不是译文；同一 ID 在不同 surface 可分别调整。宿主最后按文档能力过滤。
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    HomeToolbar,
    PdfToolbar,
    TextToolbar,
    OfficeToolbar,
    PresentationToolbar,
    PictureToolbar,
    GalleryToolbar,
    EbookToolbar,
    EditorToolbar,
    BatchToolbar,
    ExtensionToolbar,
    HomeMenu,
    TabMenu,
    PdfMenu,
    PageMenu,
    TextMenu,
    OfficeMenu,
    PresentationMenu,
    PictureMenu,
    GalleryMenu,
    EbookMenu,
    TreeMenu,
    SelectionMenu,
    RecentMenu,
    FavoriteMenu,
    WorkspaceMenu,
    BatchMenu,
    ToolbarMenu,
    ExtensionMenu,
    EditorMenu,
}

pub const SURFACES: &[Surface] = {
    use Surface::*;
    &[
        HomeToolbar,
        PdfToolbar,
        TextToolbar,
        OfficeToolbar,
        PresentationToolbar,
        PictureToolbar,
        GalleryToolbar,
        EbookToolbar,
        EditorToolbar,
        BatchToolbar,
        ExtensionToolbar,
        HomeMenu,
        TabMenu,
        PdfMenu,
        PageMenu,
        TextMenu,
        OfficeMenu,
        PresentationMenu,
        PictureMenu,
        GalleryMenu,
        EbookMenu,
        TreeMenu,
        SelectionMenu,
        RecentMenu,
        FavoriteMenu,
        WorkspaceMenu,
        BatchMenu,
        ToolbarMenu,
        ExtensionMenu,
        EditorMenu,
    ]
};

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeDelta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    /// None 跟随母版，空串明确移回根层；非空值须为同栏的分组 ID。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// 同层按值升序；内置项间隔 1024，只改一个值即可插入两项之间。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collapsed: Option<bool>,
    /// 只有创建用户分组时需要 true，未知命令不会因导入配置而变成可执行项。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<bool>,
}
impl NodeDelta {
    fn overlay(&mut self, delta: &Self) {
        macro_rules! apply {
            ($($key:ident),*) => {$(if delta.$key.is_some() { self.$key.clone_from(&delta.$key); })*}
        }
        apply!(visible, parent, order, title, collapsed, group);
    }
    pub(super) fn changed(&self, old: &Self) -> Self {
        let mut delta = self.clone();
        macro_rules! diff {
            ($($key:ident),*) => {$(if self.$key == old.$key {delta.$key = None;})*}
        }
        diff!(visible, parent, order, title, collapsed, group);
        delta
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SurfacePatch {
    pub nodes: BTreeMap<String, NodeDelta>,
}
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LayoutPatch {
    pub surfaces: BTreeMap<Surface, SurfacePatch>,
}
/// 普通窗口和变体使用同一套节点语义，第一层的基底是内置注册表。
pub type WorkbenchLayout = LayoutPatch;

impl LayoutPatch {
    pub fn is_empty(&self) -> bool {
        self.surfaces.is_empty()
    }
    pub fn len(&self) -> usize {
        self.surfaces.values().map(|s| s.nodes.len()).sum()
    }
    pub fn set_node_delta(&mut self, surface: Surface, id: &str, delta: NodeDelta) {
        if id.is_empty() || delta == NodeDelta::default() {
            return;
        }
        self.surfaces
            .entry(surface)
            .or_default()
            .nodes
            .entry(id.into())
            .or_default()
            .overlay(&delta);
    }
    pub fn revert_node(&mut self, surface: Surface, id: &str) {
        if let Some(s) = self.surfaces.get_mut(&surface) {
            s.nodes.remove(id);
            if s.nodes.is_empty() {
                self.revert_surface(surface);
            }
        }
    }
    pub fn revert_surface(&mut self, surface: Surface) {
        self.surfaces.remove(&surface);
    }
    pub fn revert_workbench(&mut self) {
        self.surfaces.clear();
    }
    pub(super) fn overlay(&mut self, patch: &Self) {
        for (&surface, s) in &patch.surfaces {
            for (id, d) in &s.nodes {
                self.set_node_delta(surface, id, d.clone());
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutNode {
    pub id: String,
    pub visible: bool,
    pub parent: String,
    pub order: i64,
    /// 无自定义标题时由宿主按 ID 本地化，避免配置绑定语言。
    pub title: Option<String>,
    pub collapsed: bool,
    pub group: bool,
}

// 一行是一组适合紧凑横排的命令。常用动作都在根层，只有低频项进 more。
// 同类文档共享命令集合，菜单优先文件/选区，工具栏优先阅读/变换。
const FILE: &str = "copy_path reveal";
const WINDOW: &str = "borderless topmost lock_window split clean";
const FIT: &str = "fit_window fit_width actual_size zoom_out zoom_in";
const BOOK: &str = "prev go next single double thumbnails minimap";
const IMAGE: &str = "rotate_left rotate_right flip_x flip_y image_info";
const TEXT: &str = "copy search mode wrap line_numbers font_smaller font_larger minimap";
const PAGE: &str = "search outline hand rotate_right";
fn template(surface: Surface) -> (&'static [&'static str], &'static str) {
    use Surface::*;
    match surface {
        HomeToolbar | HomeMenu => (
            &[
                "open open_directory new_draft recent favorites workspaces settings",
                WINDOW,
            ],
            "extensions about",
        ),
        PictureToolbar | GalleryToolbar => (
            &[IMAGE, FIT, BOOK, "edit slides", FILE, WINDOW],
            "sort reverse ground reload external_edit batch",
        ),
        PictureMenu | GalleryMenu => (
            &[FILE, IMAGE, FIT, BOOK, WINDOW, "edit slides"],
            "sort reverse ground reload external_edit batch",
        ),
        PdfToolbar | PageMenu | PdfMenu => (
            &[
                "open save_pdf copy pen highlight",
                PAGE,
                FIT,
                BOOK,
                FILE,
                WINDOW,
            ],
            "save_as cover_page spread_order gap invert",
        ),
        TextToolbar | TextMenu => (
            &["open save_text undo redo cut paste", TEXT, FILE, WINDOW],
            "save_as encoding margin select_all",
        ),
        OfficeToolbar | OfficeMenu | EbookToolbar | EbookMenu => (
            &[
                "copy mode font_smaller font_larger",
                PAGE,
                FIT,
                BOOK,
                FILE,
                WINDOW,
            ],
            "export_text cover_page spread_order gap invert",
        ),
        PresentationToolbar | PresentationMenu => (
            &["present copy", BOOK, FIT, PAGE, FILE, WINDOW],
            "first last invert",
        ),
        EditorToolbar | EditorMenu => (
            &["save undo redo crop draw", IMAGE, FIT, FILE, WINDOW],
            "save_as export",
        ),
        BatchToolbar | BatchMenu => (&["add remove output run", FILE, WINDOW], "clear"),
        ExtensionToolbar | ExtensionMenu => {
            (&["reload extensions settings", FILE, WINDOW], "use_native")
        }
        TabMenu => (
            &[
                "new_tab group_tab tear merge close close_others",
                FILE,
                WINDOW,
            ],
            "close_right close_left",
        ),
        TreeMenu | RecentMenu | FavoriteMenu | WorkspaceMenu => (
            &["open open_separate open_directory", FILE, "favorite remove"],
            "set_root refresh",
        ),
        SelectionMenu => (
            &["copy cut paste highlight underline strike note find_selection web_search"],
            "select_all",
        ),
        ToolbarMenu => (&["customize toolbar hud", WINDOW], "settings"),
    }
}

/// 返回含隐藏项的平面节点列表，同层已排序；编辑器和渲染器共用此结果。
/// 失效父组或循环引用回到根层，避免导入工作区后菜单递归或丢失入口。
pub fn resolve_surface(
    ordinary: &WorkbenchLayout,
    patch: &LayoutPatch,
    surface: Surface,
) -> Vec<LayoutNode> {
    let (root, more) = template(surface);
    let mut nodes = BTreeMap::new();
    let mut insert = |id: &str, parent: &str, group: bool| {
        let order = (nodes.len() as i64 + 1) * 1024;
        nodes.insert(
            id.to_owned(),
            LayoutNode {
                id: id.into(),
                visible: true,
                parent: parent.into(),
                order,
                title: None,
                collapsed: false,
                group,
            },
        );
    };
    for id in root.iter().flat_map(|s| s.split_ascii_whitespace()) {
        insert(id, "", false);
    }
    insert("more", "", true);
    for id in more.split_ascii_whitespace() {
        insert(id, "more", false);
    }
    for layout in [ordinary, patch] {
        let Some(s) = layout.surfaces.get(&surface) else {
            continue;
        };
        for (id, d) in &s.nodes {
            if d.group == Some(true) && !id.is_empty() {
                nodes.entry(id.clone()).or_insert_with(|| LayoutNode {
                    id: id.clone(),
                    visible: true,
                    parent: String::new(),
                    order: i64::MAX,
                    title: None,
                    collapsed: false,
                    group: true,
                });
            }
            if let Some(n) = nodes.get_mut(id) {
                n.visible = d.visible.unwrap_or(n.visible);
                n.order = d.order.unwrap_or(n.order);
                if let Some(p) = &d.parent {
                    n.parent.clone_from(p);
                }
                if d.title.is_some() {
                    n.title.clone_from(&d.title);
                }
                n.collapsed = d.collapsed.unwrap_or(n.collapsed);
            }
        }
    }
    let mut valid = BTreeSet::new();
    valid.insert(String::new());
    for id in nodes.keys().cloned().collect::<Vec<_>>() {
        let mut chain = BTreeSet::new();
        let mut current = &id;
        while !valid.contains(current) {
            chain.insert(current.clone());
            let parent = &nodes[current].parent;
            if parent.is_empty() {
                break;
            }
            if chain.contains(parent) || !nodes.get(parent).is_some_and(|n| n.group) {
                let orphan = current.clone();
                nodes.get_mut(&orphan).unwrap().parent.clear();
                break;
            }
            current = parent;
        }
        valid.extend(chain);
    }
    let mut result: Vec<_> = nodes.into_values().collect();
    result.sort_by_key(|n| n.order);
    result
}
