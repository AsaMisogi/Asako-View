//! 一个插件占一个目录，清单文件为 plugin.toml。声明能力不等于已授权执行。
//! 例：id = "quote"、name = "引用"、version = "1.0"、entry = "main.rhai"（每项一行）。
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Debug, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Placement {
    Palette,
    Selection,
    Toolbar,
}
#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct Command {
    /// v1 默认读取全文并要求文档；v2 显式选择所需上下文，独立命令无需伪造文档。
    pub context: Option<Snapshot>,
    pub requires_document: Option<bool>,
    pub id: String,
    pub title: String,
    pub entry: String,
    #[serde(default)]
    pub placement: Vec<Placement>,
}

/// 动态图集只能回调清单指定的单一函数，网页和动作本身都不能选择脚本入口。
#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GalleryProvider {
    pub resolve: String,
}

#[derive(Debug, Deserialize, PartialEq, Eq, Clone, Copy, Hash)]
pub enum Anchor {
    #[serde(rename = "reader.toolbar.more")]
    ReaderToolbarMore,
    #[serde(rename = "file.context")]
    FileContext,
    #[serde(rename = "selection.context")]
    SelectionContext,
    #[serde(rename = "status.trailing")]
    StatusTrailing,
    #[serde(rename = "palette")]
    Palette,
}

/// 与 launcher 沿用相同的 command:id / view:id 写法，引用只在当前包内解析。
#[derive(Debug, Deserialize, PartialEq, Eq, Clone, Hash)]
#[serde(try_from = "String")]
pub enum ContributionTarget {
    Command(String),
    View(String),
}

impl TryFrom<String> for ContributionTarget {
    type Error = &'static str;
    fn try_from(value: String) -> std::result::Result<Self, Self::Error> {
        match value.split_once(':') {
            Some(("command", id)) if !id.is_empty() => Ok(Self::Command(id.into())),
            Some(("view", id)) if !id.is_empty() => Ok(Self::View(id.into())),
            _ => Err("target 应为 command:id 或 view:id"),
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ContributionContext<'a> {
    /// 由真实点击对象提供；没有文档或不是文件时不用虚构类型和后缀。
    pub kind: Option<&'a str>,
    pub extension: Option<&'a str>,
    pub has_selection: bool,
    pub editable: bool,
    pub is_local: bool,
}

/// 声明式插槽。过滤只读宿主快照，不为菜单、状态栏启动脚本或常驻 WebView。
/// 拒绝过滤条件拼写错误，防止本应隐藏的入口无条件出现。
#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Contribution {
    pub anchor: Anchor,
    pub target: ContributionTarget,
    pub title: String,
    #[serde(default)]
    pub title_i18n: BTreeMap<String, String>,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub order: i32,
    #[serde(default)]
    pub kinds: Vec<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
    pub has_selection: Option<bool>,
    pub editable: Option<bool>,
    pub is_local: Option<bool>,
}

impl Contribution {
    pub fn title_for(&self, locale: &str) -> &str {
        self.title_i18n.get(locale).unwrap_or(&self.title)
    }

    pub fn matches(&self, ctx: &ContributionContext<'_>) -> bool {
        let accepts = |list: &[String], value: Option<&str>| {
            list.is_empty() || value.is_some_and(|v| list.iter().any(|s| s.eq_ignore_ascii_case(v)))
        };
        accepts(&self.kinds, ctx.kind)
            && accepts(&self.extensions, ctx.extension)
            && self.has_selection.is_none_or(|b| b == ctx.has_selection)
            && self.editable.is_none_or(|b| b == ctx.editable)
            && self.is_local.is_none_or(|b| b == ctx.is_local)
    }

    pub(crate) fn validate(&self, manifest: &Manifest) -> Result<()> {
        let label = |s: &str| !s.trim().is_empty() && !s.chars().any(char::is_control);
        ensure!(
            label(&self.title)
                && (self.group.is_empty() || label(&self.group))
                && self
                    .title_i18n
                    .iter()
                    .all(
                        |(k, v)| matches!(k.as_str(), "zh-CN" | "zh-TW" | "en" | "ja") && label(v)
                    ),
            "无效的插槽标题、语言或分组"
        );
        ensure!(
            self.kinds.iter().all(|s| label(s) && s.trim() == s)
                && self.extensions.iter().all(|s| super::valid_extension(s)),
            "无效的插槽过滤条件"
        );
        ensure!(
            match &self.target {
                ContributionTarget::Command(id) => manifest.commands.iter().any(|c| c.id == *id),
                ContributionTarget::View(id) => manifest.views.iter().any(|v| v.id == *id),
            },
            "插槽引用的本包命令或视图不存在"
        );
        Ok(())
    }
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Snapshot {
    Metadata,
    Selection,
    Document,
}

#[derive(Debug, Deserialize, Default, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Location {
    #[default]
    Tab,
    Sidebar,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Dock {
    Left,
    Right,
}

/// 视图只登记一个本地入口。宿主决定何时创建画面，只有用户能选择默认主页。
#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct View {
    pub id: String,
    pub title: String,
    pub page: PathBuf,
    #[serde(default)]
    pub location: Location,
    /// 侧栏的建议位置和逻辑像素宽度；实际宽度仍以窗口可用空间为准。
    pub dock: Option<Dock>,
    pub width: Option<u16>,
    #[serde(default)]
    pub extensions: Vec<String>,
    /// 可选的可信 Rhai 后端。网页不能指定任意脚本函数名。
    pub handler: Option<String>,
}

fn legacy() -> u8 {
    1
}

/// 值是插件入口脚本中的函数名；不声明即不订阅。一次事件按插件发现顺序分发。
#[derive(Default, Debug, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Hooks {
    pub on_load: Option<String>,
    pub on_open_document: Option<String>,
    pub on_save_document: Option<String>,
    pub on_selection: Option<String>,
    pub on_mode_change: Option<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hook {
    Load,
    OpenDocument,
    SaveDocument,
    Selection,
    ModeChange,
}
impl Hooks {
    pub fn entry(&self, hook: Hook) -> Option<&str> {
        match hook {
            Hook::Load => &self.on_load,
            Hook::OpenDocument => &self.on_open_document,
            Hook::SaveDocument => &self.on_save_document,
            Hook::Selection => &self.on_selection,
            Hook::ModeChange => &self.on_mode_change,
        }
        .as_deref()
    }
    pub(crate) fn entries(&self) -> impl Iterator<Item = &str> {
        use Hook::*;
        [Load, OpenDocument, SaveDocument, Selection, ModeChange]
            .into_iter()
            .filter_map(|h| self.entry(h))
    }
}
#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    #[serde(default = "legacy")]
    pub api: u8,
    /// 扩展栏每包装一个主按钮。图标只接受 24 × 24 坐标系的 SVG 路径，不接受外部资源。
    pub icon: Option<String>,
    pub launcher: Option<String>,
    #[serde(default)]
    pub views: Vec<View>,
    pub context: Option<Snapshot>,
    pub id: String,
    pub name: String,
    pub version: String,
    pub entry: Option<PathBuf>,
    pub theme: Option<PathBuf>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub commands: Vec<Command>,
    pub gallery_provider: Option<GalleryProvider>,
    #[serde(default)]
    pub contributions: Vec<Contribution>,
    #[serde(default)]
    pub hooks: Hooks,
}
impl Manifest {
    pub fn scripted(&self) -> bool {
        self.entry.is_some()
            || self.gallery_provider.is_some()
            || !self.commands.is_empty()
            || self.hooks.entries().next().is_some()
            || self.views.iter().any(|v| v.handler.is_some())
    }
    /// 供宿主 grant 的能力数组使用。旧包保持数组原样，新能力不混入页面权限白名单。
    pub fn grant_capabilities(&self) -> Cow<'_, [String]> {
        let mut summary = Cow::Borrowed(self.capabilities.as_slice());
        if self.gallery_provider.is_some() {
            summary.to_mut().push("gallery_provider".into());
        }
        if !self.contributions.is_empty() {
            summary.to_mut().push("contributions".into());
        }
        summary
    }
    pub fn snapshot(&self) -> Snapshot {
        self.context.unwrap_or(if self.api == 1 {
            Snapshot::Document
        } else {
            Snapshot::Metadata
        })
    }
    pub fn requires_document(&self, command: &Command) -> bool {
        command.requires_document.unwrap_or(self.api == 1)
    }
}

#[derive(Debug)]
pub struct Plugin {
    /// 市场安装后必须明确启用，即使设置尚未落盘也不能自动执行。
    pub pending: bool,
    /// 仅作检查更新的线索，并不是脚本授权或可信凭据。本地包没有市场来源。
    pub origin: Option<String>,
    pub directory: PathBuf,
    pub manifest: Manifest,
    pub enabled: bool,
}

pub const PENDING: &str = ".asakoview-pending";
pub const SOURCE: &str = ".asakoview-source";

/// 市场安装地址由宿主写入，不能取自插件自己声明的字段。1.3.2 及更早版本
/// 只把地址放在待启用标记中；旧版已启用的包没有这份记录，按本地包处理。
/// 限制读取长度且不跟随链接，损坏的标记不应影响插件本身的加载与停用。
pub fn installation_origin(directory: &Path, pending: bool) -> Option<String> {
    use std::io::Read;
    const LIMIT: u64 = 512;
    let mut path = directory.join(SOURCE);
    let metadata = match path.symlink_metadata() {
        Err(e) if pending && e.kind() == io::ErrorKind::NotFound => {
            path = directory.join(PENDING);
            path.symlink_metadata().ok()?
        }
        result => result.ok()?,
    };
    if !metadata.is_file() || metadata.len() > LIMIT {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return None;
        }
    }
    let mut url = String::new();
    fs::File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_string(&mut url)
        .ok()?;
    (url.starts_with("https://github.com/")
        && url.len() as u64 <= LIMIT
        && !url.chars().any(char::is_control))
    .then_some(url)
}

impl Plugin {
    /// 只在明确启用时迁移旧版来源。扫描和检查更新保持只读，迁移失败则继续停用。
    pub fn clear_pending(&self) -> io::Result<()> {
        let pending = self.directory.join(PENDING);
        let source = self.directory.join(SOURCE);
        if self.origin.is_some() && !source.try_exists()? {
            fs::rename(pending, source)
        } else {
            fs::remove_file(pending)
        }
    }
}

/// 启动时只需要清单和主题的小段文本。手工放入的包沿用较宽松的限制，
/// 但不能让误命名的模型或视频把整个大文件读进内存。
pub(crate) fn read_metadata(path: &Path) -> io::Result<String> {
    use std::io::Read;
    const LIMIT: u64 = 1 << 20;
    let mut text = String::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "扩展元数据超过 1 MiB",
        ));
    }
    Ok(text)
}

/// 扫描一个根目录。不存在代表尚未安装；单个坏清单独立返回错误，不遮住其它插件。
pub fn scan(root: &Path, disabled: &[String]) -> Result<Vec<Result<Plugin>>> {
    let entries = match fs::read_dir(root) {
        Ok(it) => it,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    let mut result = vec![];
    let mut dirs = vec![];
    for entry in entries {
        match entry {
            Ok(e) => dirs.push(e.path()),
            Err(e) => result.push(Err(e.into())),
        }
    }
    dirs.sort();
    for directory in dirs {
        if !directory.is_dir() {
            continue;
        }
        let file = directory.join("plugin.toml");
        let source = match read_metadata(&file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            other => other,
        };
        result.push(
            (|| -> Result<Plugin> {
                let manifest: Manifest = toml::from_str(&source?)?;
                let pending = directory.join(PENDING).try_exists()?;
                let enabled = manifest.api == 1 && !pending && !disabled.contains(&manifest.id);
                Ok(Plugin {
                    pending,
                    origin: installation_origin(&directory, pending),
                    directory,
                    manifest,
                    enabled,
                })
            })()
            .with_context(|| file.display().to_string()),
        );
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activation_preserves_market_url_including_legacy_pending() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("example");
        fs::create_dir(&dir)?;
        fs::write(
            dir.join("plugin.toml"),
            "id='example'\nname='示例'\nversion='1.0'\nentry='main.rhai'",
        )?;
        let scan_one = || -> Result<Plugin> { scan(root.path(), &[])?.pop().unwrap() };
        let url = "https://github.com/example/plugin";
        for legacy in [true, false] {
            fs::write(dir.join(PENDING), if legacy { url } else { "" })?;
            if !legacy {
                fs::write(dir.join(SOURCE), url)?;
            }
            let pending = scan_one()?;
            assert!(pending.pending && !pending.enabled);
            assert_eq!(pending.origin.as_deref(), Some(url));
            assert_eq!(dir.join(SOURCE).exists(), !legacy);
            pending.clear_pending()?;
            let enabled = scan_one()?;
            assert!(!enabled.pending && enabled.enabled);
            assert_eq!(enabled.origin.as_deref(), Some(url));
            fs::remove_file(dir.join(SOURCE))?;
        }
        fs::write(dir.join(PENDING), "local")?;
        let local = scan_one()?;
        assert!(local.origin.is_none());
        local.clear_pending()?;
        assert!(!dir.join(SOURCE).exists());
        for invalid in [
            "https://github.com.evil.invalid/abc/def".into(),
            format!("{url}\n"),
            format!("{url}{}", "a".repeat(512)),
        ] {
            fs::write(dir.join(SOURCE), invalid)?;
            let plugin = scan_one()?;
            assert!(plugin.enabled && plugin.origin.is_none());
        }
        Ok(())
    }

    #[test]
    fn broken_plugin_does_not_mask_disabled_neighbor() -> Result<()> {
        let dir = tempfile::tempdir()?;
        for (id, source) in [
            ("bad", "id = ?"),
            (
                "quote",
                "id='quote'\nname='引用'\nversion='1.0'\nentry='main.rhai'",
            ),
        ] {
            let path = dir.path().join(id);
            fs::create_dir(&path)?;
            fs::write(path.join("plugin.toml"), source)?;
        }
        let results = scan(dir.path(), &["quote".into()])?;
        assert_eq!(results.len(), 2);
        assert!(results[0].is_err());
        assert!(!results[1].as_ref().unwrap().enabled);
        Ok(())
    }
}
