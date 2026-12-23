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
    pub id: String,
    pub title: String,
    pub entry: String,
    pub placement: Vec<Placement>,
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
#[derive(Debug)]
pub struct Plugin {
    /// 市场安装后必须明确启用，即使设置尚未落盘也不能自动执行。
    pub pending: bool,
    pub directory: PathBuf,
    pub manifest: Manifest,
    pub enabled: bool,
}

pub const PENDING: &str = ".asakoview-pending";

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
        let source = match fs::read_to_string(&file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            other => other,
        };
        result.push(
            (|| -> Result<Plugin> {
                let manifest: Manifest = toml::from_str(&source?)?;
                let pending = directory.join(PENDING).try_exists()?;
                let enabled = !pending && !disabled.contains(&manifest.id);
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
