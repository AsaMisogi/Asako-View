//! 部分配置从旧版本升级时按字段补默认值；格式错误要反馈给用户，而不是覆盖原文件。
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub swap_wheel_zoom: bool,
    pub page_gap: f64,
    pub theme_id: String,
    pub dark_invert: bool,
    pub cache_limit_mb: usize,
    pub recent_files: Vec<PathBuf>,
    pub disabled_plugins: Vec<String>,
}
impl Default for AppConfig {
    fn default() -> Self {
        Self {
            swap_wheel_zoom: false,
            page_gap: 0.,
            theme_id: "paper".into(),
            dark_invert: false,
            cache_limit_mb: 256,
            recent_files: vec![],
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
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        // 同目录暂存后再替换，避免写到一半退出造成下次启动无法读取。
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(toml::to_string_pretty(self)?.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_and_disk_round_trip() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("配置/settings.toml");
        assert_eq!(AppConfig::load(&path)?, AppConfig::default());
        let mut c: AppConfig = toml::from_str("swap_wheel_zoom = true")?;
        assert_eq!(c.cache_limit_mb, 256);
        c.recent_files.push("书架/戏剧.pdf".into());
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
