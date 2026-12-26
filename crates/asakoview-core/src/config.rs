//! 部分配置从旧版本升级时按字段补默认值；格式错误要反馈给用户，而不是覆盖原文件。
use crate::viewport::{ContinuousLayout, Rotation, ViewportState};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

/// 每行的页数。开启首页独立时，双页模式会将第 1 页单独成行（封面），从第 2 页起两两配对。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageLayoutMode {
    #[default]
    Single,
    Double,
}

/// 只交换物理槽位；页码、搜索结果和标注仍使用原书顺序。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpreadOrder {
    #[default]
    LeftToRight,
    RightToLeft,
}

/// 传统切页限制在一行内平移；连续模式使用整本书的行程。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollMode {
    #[default]
    Continuous,
    Paged,
}

fn yes() -> bool {
    true
}

/// 两条工具栏分别记录策略，而非把一次 F11 临时隐藏存成下次启动的状态。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BarPolicy {
    #[default]
    Default,
    Hidden,
    Shown,
}
impl BarPolicy {
    pub fn visible(self, immersive: bool) -> bool {
        match self {
            Self::Default => !immersive,
            Self::Hidden => false,
            Self::Shown => true,
        }
    }
    /// 右键切换第二次即恢复跟随 F11，固定显示/隐藏可在设置中独立选择。
    pub fn toggle(self, immersive: bool) -> Self {
        if self.visible(immersive) == immersive {
            Self::Default
        } else if immersive {
            Self::Shown
        } else {
            Self::Hidden
        }
    }
}

/// 与 recent_files 分开保存，旧版仅含路径的历史记录仍能直接打开。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    pub path: PathBuf,
    /// 与后端一致，从零计数；只在 HUD 和欢迎页显示时加一。
    pub page: usize,
    /// 捕获时的总页数。旧记录为 0；主页不为补齐进度去后台打开整座书架。
    #[serde(default)]
    pub page_count: usize,
    pub zoom: f64,
    #[serde(default)]
    pub rotation: Rotation,
    /// 已旋转、已缩放的逻辑像素；允许负数（页边留白、同屏多页）。
    /// 旧书签缺少两项时，沿用原来的居中跳页。
    #[serde(default)]
    pub page_offset_x: Option<f64>,
    #[serde(default)]
    pub page_offset_y: Option<f64>,
}
impl Bookmark {
    pub fn capture(
        path: &Path,
        page: usize,
        layout: &ContinuousLayout,
        view: &ViewportState,
    ) -> Self {
        let zoom = view.zoom();
        let rect = layout.page_rect(page, zoom);
        Self {
            path: path.to_owned(),
            page,
            page_count: layout.len(),
            zoom,
            rotation: layout.rotation(page),
            page_offset_x: Some(view.scroll_x - rect.x),
            page_offset_y: Some(view.scroll_y - rect.y),
        }
    }
    /// 先恢复版面，再定位。页间距或前面各页的尺寸可能变化，不能直接存全书绝对坐标。
    pub fn restore(&self, layout: &mut ContinuousLayout, view: &mut ViewportState) -> bool {
        if layout.len() > 0 && self.rotation != layout.rotation(0) {
            layout.rotate_all(self.rotation);
        }
        view.zoom_at(layout, (0., 0.), self.zoom);
        if let (Some(x), Some(y)) = (self.page_offset_x, self.page_offset_y)
            && x.is_finite()
            && y.is_finite()
            && self.page < layout.len()
        {
            let rect = layout.page_rect(self.page, view.zoom());
            view.scroll_x = rect.x + x;
            view.scroll_y = rect.y + y;
            return true;
        }
        false
    }
}

/// 文件夹内以修改时间从早到晚为默认顺序；并列项按自然文件名决胜。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PictureSort {
    #[default]
    Modified,
    Name,
    Size,
    Type,
}

/// 棋盘格用于辨认透明像素；只改变画布，不参与图片合成和导出。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PictureGround {
    White,
    Black,
    Theme,
    #[default]
    Transparent,
    DarkTransparent,
}

/// 普通看图窗口的拖动分工。右键始终保留菜单，避免设置后丢失入口。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowGrip {
    #[default]
    Middle,
    Left,
    Off,
}

/// 仅控制看图显示，不写进图片、不参与导出。自定义 ICC 在后台读取。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorTarget {
    #[default]
    Original,
    Srgb,
    DisplayP3,
    AdobeRgb,
    Profile(PathBuf),
}

/// 看图的按键和排版独立于书籍。四个键依次是前一张、后一张及它们的备用键。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PicturePrefs {
    pub ground: PictureGround,
    pub confined: bool,
    pub classic_bar: bool,
    pub window_grip: WindowGrip,
    pub keep_rotation_zoom: bool,
    pub keep_file_zoom: bool,
    pub color_target: ColorTarget,
    pub pinned_bar: bool,
    pub sort: PictureSort,
    pub descending: bool,
    pub layout: PageLayoutMode,
    pub order: SpreadOrder,
    pub minimap: bool,
    pub keys: [String; 4],
    pub wheel: String,
    pub zoom_wheel: String,
}
impl Default for PicturePrefs {
    fn default() -> Self {
        Self {
            ground: PictureGround::default(),
            confined: false,
            classic_bar: true,
            window_grip: WindowGrip::default(),
            keep_rotation_zoom: true,
            keep_file_zoom: false,
            color_target: ColorTarget::default(),
            pinned_bar: false,
            sort: PictureSort::Modified,
            descending: false,
            layout: PageLayoutMode::Single,
            order: SpreadOrder::LeftToRight,
            minimap: true,
            keys: ["left", "right", "up", "down"].map(String::from),
            wheel: "ctrl+wheel".into(),
            zoom_wheel: "wheel".into(),
        }
    }
}

/// 按标签顺序保存，活动项用下标而非路径，同一本书可在多窗重复打开。
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LastSession {
    pub files: Vec<PathBuf>,
    pub active: usize,
}

/// 空字体名跟随应用默认字体，避免换电脑后强行依赖原机的字体。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontConfig {
    pub ui_font: String,
    pub reading_font: String,
    pub heading_font: String,
    pub mono_font: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    pub name: String,
    pub paths: Vec<PathBuf>,
    #[serde(default = "WindowPrefs::workspace")]
    pub prefs: WindowPrefs,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FavoriteId {
    Builtin,
    User,
    #[default]
    Legacy,
}

// 旧版总把初始组放在第一位，之后只允许追加。仅迁移旧首组的默认名，
// 不在后续同名组、曾转为工作区的组或已显式标为 User 的组上猜测。
fn favorite_groups<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<FavoriteGroup>, D::Error> {
    let mut groups = Vec::<FavoriteGroup>::deserialize(d)?;
    for (i, group) in groups.iter_mut().enumerate() {
        if group.id == FavoriteId::Legacy {
            group.id = if i == 0 && !group.workspace && group.name == "我的收藏" {
                FavoriteId::Builtin
            } else {
                FavoriteId::User
            };
        }
    }
    Ok(groups)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FavoriteGroup {
    /// 只决定标题是否使用内置译文。用户重命名后永久改为 User，即使改回同名也不再翻译。
    #[serde(default)]
    pub id: FavoriteId,
    /// 旧收藏不会因升级自动接管外部打开请求。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workspace: bool,
    pub name: String,
    pub paths: Vec<PathBuf>,
}

/// 程序路径是本机选择，不随工作区文件分发。清除程序时也一并撤回快捷键委托。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalImageEditor {
    pub executable: PathBuf,
    #[serde(default)]
    pub ctrl_e: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionBar {
    Always,
    Hidden,
    Hover,
    #[default]
    WhenAvailable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    // 保留普通窗口原来的顶层 TOML 键，升级不改用户已经明确保存的偏好。
    #[serde(flatten)]
    pub ordinary: WindowPrefs,
    #[serde(deserialize_with = "favorite_groups")]
    pub favorites: Vec<FavoriteGroup>,
    pub workspaces: Vec<Workspace>,
    pub focused_workspace: Option<String>,
    pub route_workspaces: bool,
    pub external_image_editor: Option<ExternalImageEditor>,
    pub language: Language,
    pub check_updates: bool,
    pub update_source: UpdateSource,
    pub text_bookmarks: Vec<crate::TextBookmark>,
    pub minimize_to_tray: bool,
    pub close_to_tray: bool,
    pub autostart: bool,
    pub autostart_minimized: bool,
    pub cache_limit_mb: usize,
    pub recent_files: Vec<PathBuf>,
    pub bookmarks: Vec<Bookmark>,
    pub disabled_plugins: Vec<String>,
    /// v2 需要显式启用。许可绑定清单版本与权限，不能靠覆盖清单静默新增本机能力。
    pub extension_grants: Vec<String>,
    /// 仅保存用户亲自选定的插件/视图，不改变原生首页的任何偏好。
    pub extension_home: Option<String>,
    /// 只有用户主动设置时，扩展才优先于 PDF/图片等内置格式或另一个同后缀扩展。
    pub extension_overrides: std::collections::BTreeMap<String, String>,
    pub extension_bar: ExtensionBar,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowPrefs {
    pub double_click_close: bool,
    pub resume_on_start: bool,
    pub pictures: PicturePrefs,
    pub fonts: FontConfig,
    pub ui_font_scale: f32,
    pub content_font_size: f32,
    /// 按主题保存八类语法色，0 表示沿用主题，非零值为 RGB + 1（纯黑也是合法自选色）。
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub syntax_colors: std::collections::BTreeMap<String, [u32; 8]>,
    pub source_word_wrap: bool,
    pub reading_line_numbers: bool,
    /// 每侧占流式视口的百分比；实际排版还要保护最小正文宽度。
    #[serde(deserialize_with = "read_margin")]
    pub reading_margin_pct: u8,
    pub bars_collapsed: bool,
    pub open_in_new_window: bool,
    /// 只控制看图器里编辑当前图片的入口。资源管理器编辑与批量编辑总是另开窗口。
    pub edit_image_in_new_window: bool,
    pub show_recent_on_home: bool,
    pub keep_open_files: bool,
    pub restore_last_session: bool,
    pub restore_reading_position: bool,
    pub last_session: LastSession,
    pub swap_wheel_zoom: bool,
    pub free_zoom_anchor: bool,
    pub minimap_rail: bool,
    pub show_selection_bar: bool,
    /// 仅控制翻页唤醒，不改变常显/隐藏策略与手动呼出。
    #[serde(default = "yes")]
    pub show_hud_on_page_change: bool,
    #[serde(default)]
    pub page_layout: PageLayoutMode,
    /// 双页模式下是否将首页（封面）单独作为第一行显示，使后续跨页左右对齐。
    #[serde(default)]
    pub double_cover_page: bool,
    #[serde(default)]
    pub spread_order: SpreadOrder,
    #[serde(default)]
    pub scroll_mode: ScrollMode,
    pub page_gap: f64,
    /// 只保存手动选择。系统变色时不改这里，关掉跟随后还能恢复原来的主题。
    pub theme_id: String,
    /// 选用扩展主题前的内置主题与跟随开关。连续切换多个 Mod 也只记一个回退点，
    /// 随普通窗口或对应工作区持久化；停用、卸载后不把其它窗口强制改成浅色。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme_before_mod: Option<(String, bool)>,
    /// 全新配置用 Default 的 true；旧 TOML 缺少此字段时按 bool::default() 读取，
    /// 保留升级前普通窗口、各工作区分别选定的内置或扩展主题。
    #[serde(default)]
    pub follow_system_theme: bool,
    pub dark_invert: bool,
    /// 仅控制界面过渡；不改变纸面滚动、捏合的输入语义。
    pub reduce_motion: bool,
    pub window_shadow: bool,
    pub toolbar: BarPolicy,
    pub hud: BarPolicy,
}
fn read_margin<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    Ok(i64::deserialize(d)?.clamp(0, 35) as u8)
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            ordinary: WindowPrefs::default(),
            focused_workspace: None,
            check_updates: true,
            route_workspaces: true,
            external_image_editor: None,
            language: Language::System,
            update_source: UpdateSource::Auto,
            text_bookmarks: vec![],
            minimize_to_tray: false,
            close_to_tray: false,
            autostart: false,
            autostart_minimized: false,
            workspaces: vec![],
            favorites: vec![FavoriteGroup {
                id: FavoriteId::Builtin,
                workspace: false,
                name: "我的收藏".into(),
                paths: vec![],
            }],
            cache_limit_mb: 256,
            recent_files: vec![],
            bookmarks: vec![],
            disabled_plugins: vec![],
            extension_grants: vec![],
            extension_home: None,
            extension_overrides: Default::default(),
            extension_bar: Default::default(),
        }
    }
}

impl std::ops::Deref for AppConfig {
    type Target = WindowPrefs;
    fn deref(&self) -> &WindowPrefs {
        &self.ordinary
    }
}
impl std::ops::DerefMut for AppConfig {
    fn deref_mut(&mut self) -> &mut WindowPrefs {
        &mut self.ordinary
    }
}

impl Default for WindowPrefs {
    fn default() -> Self {
        Self {
            double_click_close: true,
            resume_on_start: true,
            fonts: FontConfig::default(),
            pictures: Default::default(),
            ui_font_scale: 1.,
            content_font_size: 16.,
            syntax_colors: Default::default(),
            source_word_wrap: true,
            reading_line_numbers: false,
            reading_margin_pct: 14,
            bars_collapsed: false,
            open_in_new_window: false,
            edit_image_in_new_window: false,
            show_recent_on_home: true,
            keep_open_files: false,
            restore_last_session: true,
            restore_reading_position: true,
            last_session: LastSession::default(),
            swap_wheel_zoom: false,
            free_zoom_anchor: false,
            minimap_rail: false,
            show_selection_bar: true,
            show_hud_on_page_change: true,
            page_layout: Default::default(),
            double_cover_page: false,
            spread_order: Default::default(),
            scroll_mode: Default::default(),
            page_gap: 0.,
            theme_id: "paper".into(),
            theme_before_mod: None,
            follow_system_theme: true,
            dark_invert: false,
            reduce_motion: false,
            window_shadow: true,
            toolbar: BarPolicy::Default,
            hud: BarPolicy::Default,
        }
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    System,
    ZhHans,
    ZhHant,
    En,
    Ja,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateSource {
    #[default]
    Auto,
    Mirror,
    GitHub,
}

#[derive(Serialize, Deserialize)]
struct WorkspaceFile {
    asakoview_workspace: u32,
    workspace: Workspace,
}
impl Workspace {
    pub fn save_as(&self, path: &Path) -> Result<()> {
        anyhow::ensure!(
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("asakoworkspace")),
            crate::FileIssue::WorkspaceExtension
        );
        let mut workspace = self.clone();
        workspace.prefs.resume_on_start = false;
        atomic_toml(
            &WorkspaceFile {
                asakoview_workspace: 1,
                workspace,
            },
            path,
        )
    }
    pub fn load(path: &Path) -> Result<Self> {
        anyhow::ensure!(
            fs::metadata(path)?.len() <= 8 * 1024 * 1024,
            crate::FileIssue::WorkspaceSize
        );
        let raw = fs::read(path)?;
        let text = std::str::from_utf8(&raw).context(crate::FileIssue::WorkspaceFormat)?;
        let mut file: WorkspaceFile =
            toml::from_str(text).context(crate::FileIssue::WorkspaceFormat)?;
        let g = &mut file.workspace;
        g.name = g.name.trim().to_owned();
        anyhow::ensure!(
            file.asakoview_workspace == 1
                && !g.name.is_empty()
                && g.name.chars().count() <= 40
                && !g.name.chars().any(char::is_control)
                && g.paths
                    .iter()
                    .chain(&g.prefs.last_session.files)
                    .all(|p| p.is_absolute()),
            crate::FileIssue::WorkspaceFormat
        );
        g.prefs.resume_on_start = false;
        Ok(file.workspace)
    }
}
impl WindowPrefs {
    pub fn workspace() -> Self {
        Self {
            keep_open_files: true,
            resume_on_start: false,
            ..Self::default()
        }
    }
    pub fn reset(&mut self, workspace: bool) {
        let mut defaults = if workspace {
            Self::workspace()
        } else {
            Self::default()
        };
        if defaults.keep_open_files {
            defaults.last_session = std::mem::take(&mut self.last_session);
            defaults.resume_on_start = self.resume_on_start;
        }
        *self = defaults;
    }
    pub fn store_session(&mut self, files: Vec<PathBuf>, active: usize) {
        self.last_session = if self.keep_open_files {
            LastSession {
                active: active.min(files.len().saturating_sub(1)),
                files,
            }
        } else {
            LastSession::default()
        };
    }
    /// 显式传入的文档优先。路径有效性在后台逐份检查，不阻塞首帧。
    pub fn startup(&self, files: Vec<PathBuf>) -> LastSession {
        if files.is_empty() && self.keep_open_files && self.restore_last_session {
            return self.last_session.clone();
        }
        LastSession {
            active: files.len().saturating_sub(1),
            files,
        }
    }
}
impl AppConfig {
    /// 只重放本进程实际动过的字段。serde 表示与持久化字段一致，包括
    /// flatten 下的窗口偏好；新增偏好无需再维护一张手写合并清单。
    pub fn merge_save(&self, base: &Self, path: &Path) -> Result<()> {
        let _guard = crate::storage::lock_data(path.parent().unwrap_or(Path::new(".")))?;
        let disk = Self::load(path)?;
        if self == base && path.try_exists()? {
            return Ok(());
        }
        if disk == *base {
            return self.save(path);
        }
        let mut merged = serde_json::to_value(disk)?;
        merge_settings(
            "",
            &serde_json::to_value(base)?,
            &serde_json::to_value(self)?,
            &mut merged,
        );
        let mut result: Self = serde_json::from_value(merged)?;
        result.recent_files.truncate(100);
        result.save(path)
    }

    pub fn prefs(&self, name: Option<&str>) -> &WindowPrefs {
        name.and_then(|n| self.workspaces.iter().find(|g| g.name == n))
            .map(|g| &g.prefs)
            .unwrap_or(&self.ordinary)
    }
    pub fn prefs_mut(&mut self, name: Option<&str>) -> &mut WindowPrefs {
        name.and_then(|n| self.workspaces.iter_mut().find(|g| g.name == n))
            .map(|g| &mut g.prefs)
            .unwrap_or(&mut self.ordinary)
    }
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(s) => toml::from_str(&s).with_context(|| format!("无法解析 {}", path.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        atomic_toml(self, path)
    }
}
/// 会话的 active 下标与文件列表必须成组替换。书签按路径，工作区和
/// 收藏夹按名称对齐；集合先应用本地删除，再保留外部新增项。
fn merge_settings(
    field: &str,
    base: &serde_json::Value,
    local: &serde_json::Value,
    disk: &mut serde_json::Value,
) {
    use serde_json::Value;
    if base == local {
        return;
    }
    if !matches!(field, "last_session" | "external_image_editor")
        && let (Value::Object(b), Value::Object(l), Value::Object(d)) = (base, local, &mut *disk)
    {
        for key in b.keys().filter(|k| !l.contains_key(*k)) {
            d.remove(key);
        }
        for (key, value) in l {
            let old = b.get(key).unwrap_or(&Value::Null);
            if value != old {
                merge_settings(key, old, value, d.entry(key).or_insert(Value::Null));
            }
        }
        return;
    }
    if let (Value::Array(b), Value::Array(l), Value::Array(d)) = (base, local, &mut *disk) {
        if field == "recent_files" {
            // 只把本地这次前移的前缀放到最前，保留磁盘的相对新旧次序。
            // 否则在已满 100 条的列表末尾追加另一副本的新记录，会立即截掉新记录。
            let mut start = l.len();
            let mut old = b.len();
            while start > 0 {
                let Some(index) = b[..old].iter().rposition(|item| item == &l[start - 1]) else {
                    break;
                };
                old = index;
                start -= 1;
            }
            let mut recent = l[..start].to_vec();
            recent.extend(
                d.drain(..)
                    .filter(|v| !l[..start].contains(v) && (!b.contains(v) || l.contains(v))),
            );
            *d = recent;
            return;
        }
        let key = match field {
            "bookmarks" | "text_bookmarks" => Some("path"),
            "workspaces" | "favorites" => Some("name"),
            "paths" | "disabled_plugins" | "extension_grants" => None,
            _ => {
                *d = l.clone();
                return;
            }
        };
        let same = |a: &Value, b: &Value| key.map_or(a == b, |k| a[k] == b[k]);
        let mut out = Vec::new();
        for item in l {
            let old = b.iter().find(|i| same(i, item));
            let mut now = d
                .iter()
                .find(|i| same(i, item))
                .cloned()
                .unwrap_or(Value::Null);
            if old != Some(item) {
                merge_settings("", old.unwrap_or(&Value::Null), item, &mut now);
            }
            if !now.is_null() {
                out.push(now);
            }
        }
        out.extend(
            d.drain(..)
                .filter(|i| !l.iter().chain(b).any(|x| same(i, x))),
        );
        *d = out;
        return;
    }
    disk.clone_from(local);
}

pub(crate) fn atomic_toml(value: &impl Serialize, path: &Path) -> Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    // 同目录暂存后再替换，避免写到一半退出造成下次启动无法读取。
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(toml::to_string_pretty(value)?.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    #[test]
    fn system_theme_defaults_only_for_new_profiles() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.toml");
        assert!(AppConfig::load(&path)?.follow_system_theme);
        assert!(WindowPrefs::workspace().follow_system_theme);
        std::fs::write(
            &path,
            "theme_id='paper'\n[[workspaces]]\nname='W'\npaths=[]\n[workspaces.prefs]\ntheme_id='matcha-paper'",
        )?;
        let mut c = AppConfig::load(&path)?;
        assert!(!c.follow_system_theme);
        assert!(!c.prefs(Some("W")).follow_system_theme);
        c.follow_system_theme = true;
        c.save(&path)?;
        let restored = AppConfig::load(&path)?;
        assert!(restored.follow_system_theme);
        let other = restored.prefs(Some("W"));
        assert!(!other.follow_system_theme);
        assert_eq!(other.theme_id, "matcha-paper");
        Ok(())
    }

    #[test]
    fn workspace_export_roundtrip_keeps_only_one_profile() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut c = AppConfig::default();
        let mut g = Workspace {
            name: "读书".to_owned(),
            paths: vec![dir.path().join("a.pdf")],
            prefs: WindowPrefs::workspace(),
        };
        assert!(!c.keep_open_files && g.prefs.keep_open_files && c.double_click_close);
        g.prefs.store_session(g.paths.clone(), 0);
        g.prefs.theme_id = "night".into();
        g.prefs.resume_on_start = true;
        c.workspaces.push(g.clone());
        let file = dir.path().join("读书.asakoworkspace");
        g.save_as(&file)?;
        let stored = Workspace::load(&file)?;
        assert!(!stored.prefs.resume_on_start);
        g.prefs.resume_on_start = false;
        assert_eq!(stored, g);
        let text = fs::read_to_string(&file)?;
        assert!(!text.contains("favorites") && !text.contains("autostart"));
        fs::write(
            &file,
            text.replace("asakoview_workspace = 1", "asakoview_workspace = 2"),
        )?;
        assert!(Workspace::load(&file).is_err());
        c.content_font_size = 22.;
        c.prefs_mut(Some("读书")).reset(true);
        assert_eq!(c.content_font_size, 22.);
        assert_eq!(c.workspaces[0].prefs.theme_id, "paper");
        assert_eq!(c.workspaces[0].prefs.last_session.files, g.paths);
        c.ordinary.reset(false);
        assert!(!c.keep_open_files);
        assert!(c.workspaces[0].prefs.keep_open_files);
        Ok(())
    }
    #[test]
    fn old_settings_and_motion_roundtrip() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, "dark_invert = true")?;
        let mut config = AppConfig::load(&path)?;
        assert!(config.dark_invert && !config.reduce_motion);
        assert!(config.source_word_wrap && !config.bars_collapsed);
        assert_eq!((config.ui_font_scale, config.content_font_size), (1., 16.));
        assert!(!config.reading_line_numbers);
        assert_eq!(config.reading_margin_pct, 14);
        assert_eq!(
            toml::from_str::<AppConfig>("reading_margin_pct = 99")?.reading_margin_pct,
            35
        );
        assert_eq!(
            toml::from_str::<AppConfig>("reading_margin_pct = -1")?.reading_margin_pct,
            0
        );
        config.reading_line_numbers = true;
        config.reading_margin_pct = 8;
        assert_eq!(config.fonts, FontConfig::default());
        config.fonts.reading_font = "宋体".into();
        config.text_bookmarks.push(crate::TextBookmark {
            path: "笔记.md".into(),
            byte_offset: 42,
            scroll_ratio: 0.35,
            view_mode: crate::ViewMode::Source,
        });
        assert!(config.show_hud_on_page_change);
        assert_eq!(config.page_layout, PageLayoutMode::Single);
        assert_eq!(config.spread_order, SpreadOrder::LeftToRight);
        assert_eq!(config.scroll_mode, ScrollMode::Continuous);
        config.show_hud_on_page_change = false;
        config.page_layout = PageLayoutMode::Double;
        config.spread_order = SpreadOrder::RightToLeft;
        config.scroll_mode = ScrollMode::Paged;
        config.reduce_motion = true;
        config.save(&path)?;
        assert_eq!(config, AppConfig::load(&path)?);
        Ok(())
    }

    use super::*;
    #[test]
    fn legacy_settings_and_restore_policy() -> Result<()> {
        let mut c: AppConfig = toml::from_str("[[bookmarks]]\npath='旧书.pdf'\npage=3\nzoom=2.25")?;
        assert!(
            c.show_recent_on_home
                && !c.keep_open_files
                && c.restore_last_session
                && c.restore_reading_position
        );
        assert!(
            !c.open_in_new_window
                && !c.autostart
                && !c.autostart_minimized
                && !c.minimize_to_tray
                && !c.close_to_tray
        );
        let b = &c.bookmarks[0];
        assert_eq!(b.page_count, 0);
        assert_eq!(
            (b.rotation, b.page_offset_x, b.page_offset_y),
            (Rotation::R0, None, None)
        );
        c.keep_open_files = true;
        let files = vec!["乙".into(), "甲".into(), "乙".into()];
        c.store_session(files.clone(), 1);
        assert_eq!(
            c.startup(vec![]),
            LastSession {
                files: files.clone(),
                active: 1
            }
        );
        assert_eq!(
            c.startup(vec!["新".into()]).files,
            vec![PathBuf::from("新")]
        );
        c.restore_last_session = false;
        assert!(c.startup(vec![]).files.is_empty());
        assert_eq!(c.last_session.files, files);
        c.restore_last_session = true;
        c.keep_open_files = false;
        assert!(c.startup(vec![]).files.is_empty());
        c.store_session(files, 2);
        assert_eq!(c.last_session, LastSession::default());
        Ok(())
    }
    #[test]
    fn exact_logical_offsets_survive_rotation_and_gap_change() {
        use crate::PageMetrics;
        let pages = [
            PageMetrics {
                width: 612.,
                height: 800.,
            },
            PageMetrics {
                width: 590.,
                height: 680.,
            },
        ];
        for rotation in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
            let mut l = ContinuousLayout::new(&pages, 14.);
            l.rotate_all(rotation);
            let mut v = ViewportState::default();
            v.zoom_at(&l, (0., 0.), 5.375);
            v.scroll_x = -4.625;
            v.scroll_y = l.page_rect(1, v.zoom()).y + 811.125;
            let b = Bookmark::capture(Path::new("书"), 1, &l, &v);
            v.scroll_y += 0.125;
            assert_ne!(b, Bookmark::capture(Path::new("书"), 1, &l, &v));
            let mut layout = ContinuousLayout::new(&pages, 0.);
            let mut view = ViewportState::default();
            assert!(b.restore(&mut layout, &mut view));
            assert_eq!(layout.rotation(1), rotation);
            assert_eq!(view.scroll_y, v.scroll_y - 14.125);
            assert_eq!(b, Bookmark::capture(Path::new("书"), 1, &layout, &view));
            assert!(!b.restore(&mut ContinuousLayout::new(&pages[..1], 0.), &mut view));
        }
    }
    #[test]
    fn bar_policies_and_context_menu() {
        use BarPolicy::*;
        for immersive in [true, false] {
            assert_eq!(BarPolicy::Default.visible(immersive), !immersive);
            assert!(Shown.visible(immersive));
            assert!(!Hidden.visible(immersive));
            for mode in [BarPolicy::Default, Shown, Hidden] {
                assert_ne!(
                    mode.visible(immersive),
                    mode.toggle(immersive).visible(immersive)
                );
            }
            assert_eq!(
                BarPolicy::Default.toggle(immersive).toggle(immersive),
                BarPolicy::Default
            );
        }
    }
    #[test]
    fn defaults_and_disk_round_trip() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("配置/settings.toml");
        assert_eq!(AppConfig::load(&path)?, AppConfig::default());
        let mut c: AppConfig = toml::from_str("swap_wheel_zoom = true")?;
        assert_eq!(c.cache_limit_mb, 256);
        assert!(!c.free_zoom_anchor && !c.minimap_rail && c.show_selection_bar);
        c.free_zoom_anchor = true;
        c.minimap_rail = true;
        c.show_selection_bar = false;
        assert_eq!(c.toolbar, BarPolicy::Default);
        c.toolbar = BarPolicy::Hidden;
        c.hud = BarPolicy::Shown;
        c.recent_files.push("书架/戏剧.pdf".into());
        c.bookmarks.push(Bookmark {
            path: c.recent_files[0].clone(),
            page: 379,
            page_count: 521,
            zoom: 64.,
            rotation: Rotation::R270,
            page_offset_x: Some(-13.75),
            page_offset_y: Some(512.125),
        });
        c.minimize_to_tray = true;
        c.close_to_tray = true;
        c.autostart = true;
        c.autostart_minimized = true;
        c.open_in_new_window = true;
        c.show_recent_on_home = false;
        c.restore_reading_position = false;
        c.keep_open_files = true;
        c.ordinary.store_session(c.recent_files.clone(), 0);
        c.disabled_plugins.push("quote".into());
        c.save(&path)?;
        c.page_gap = 9.5;
        c.save(&path)?;
        assert_eq!(AppConfig::load(&path)?, c);
        fs::write(&path, "page_gap = ???")?;
        assert!(AppConfig::load(&path).is_err());
        Ok(())
    }
}

#[test]
fn stale_recent_list_preserves_newest_from_both_instances() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("settings.toml");
    let base = AppConfig {
        recent_files: (0..100).map(|i| PathBuf::from(i.to_string())).collect(),
        ..Default::default()
    };
    base.save(&path)?;
    for file in ["A", "B"] {
        let mut config = base.clone();
        config.recent_files.insert(0, file.into());
        config.recent_files.truncate(100);
        config.favorites[0].paths.push(file.into());
        config.merge_save(&base, &path)?;
    }
    let saved = AppConfig::load(&path)?;
    assert_eq!(saved.recent_files.len(), 100);
    assert_eq!(
        saved.recent_files[..2],
        [PathBuf::from("B"), PathBuf::from("A")]
    );
    assert_eq!(saved.favorites[0].paths.len(), 2);
    Ok(())
}

#[test]
fn favorite_identity_survives_legacy_import_and_rename() -> Result<()> {
    let group = "[[favorites]]\nname='我的收藏'\npaths=['书.pdf']\n";
    let old: AppConfig = toml::from_str(group)?;
    assert_eq!(old.favorites[0].id, FavoriteId::Builtin);
    let mut edited: AppConfig =
        toml::from_str(&format!("[[favorites]]\nname='自选'\npaths=[]\n{group}"))?;
    assert!(edited.favorites.iter().all(|g| g.id == FavoriteId::User));
    edited.favorites.remove(0);
    let again: AppConfig = toml::from_str(&toml::to_string(&edited)?)?;
    assert_eq!(again.favorites, edited.favorites);
    assert_eq!(again.favorites[0].name, "我的收藏");
    Ok(())
}
