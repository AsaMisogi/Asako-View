//! 一个插件占一个目录，清单文件为 plugin.toml。声明能力不等于已授权执行。
//! 例：id = "quote"、name = "引用"、version = "1.0"、entry = "main.rhai"（每项一行）。
use anyhow::{Context, Result};
use serde::Deserialize;
use std::{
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
#[derive(Debug, Deserialize)]
pub struct Command {
    /// v1 默认读取全文并要求文档；v2 显式选择所需上下文，独立命令无需伪造文档。
    pub context: Option<Snapshot>,
    pub requires_document: Option<bool>,
    pub id: String,
    pub title: String,
    pub entry: String,
    pub placement: Vec<Placement>,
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
#[derive(Debug, Deserialize)]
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
#[derive(Default, Debug, Deserialize)]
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
#[derive(Debug, Deserialize)]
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
    #[serde(default)]
    pub hooks: Hooks,
}
impl Manifest {
    pub fn scripted(&self) -> bool {
        self.entry.is_some()
            || !self.commands.is_empty()
            || self.hooks.entries().next().is_some()
            || self.views.iter().any(|v| v.handler.is_some())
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
    pub directory: PathBuf,
    pub manifest: Manifest,
    pub enabled: bool,
}

pub const PENDING: &str = ".asakoview-pending";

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
