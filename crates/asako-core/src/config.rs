//! 部分配置从旧版本升级时按字段补默认值；格式错误要反馈给用户，而不是覆盖原文件。
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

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
    pub zoom: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub swap_wheel_zoom: bool,
    pub page_gap: f64,
    pub theme_id: String,
    pub dark_invert: bool,
    pub toolbar: BarPolicy,
    pub hud: BarPolicy,
    pub cache_limit_mb: usize,
    pub recent_files: Vec<PathBuf>,
    pub bookmarks: Vec<Bookmark>,
    pub disabled_plugins: Vec<String>,
}
impl Default for AppConfig {
    fn default() -> Self {
        Self {
            swap_wheel_zoom: false,
            page_gap: 0.,
            theme_id: "paper".into(),
            dark_invert: false,
            toolbar: BarPolicy::Default,
            hud: BarPolicy::Default,
            cache_limit_mb: 256,
            recent_files: vec![],
            bookmarks: vec![],
            disabled_plugins: vec![],
        }
    }
}
impl AppConfig {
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
    use super::*;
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
        assert_eq!(c.toolbar, BarPolicy::Default);
        c.toolbar = BarPolicy::Hidden;
        c.hud = BarPolicy::Shown;
        c.recent_files.push("书架/戏剧.pdf".into());
        c.bookmarks.push(Bookmark {
            path: c.recent_files[0].clone(),
            page: 379,
            zoom: 64.,
        });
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
