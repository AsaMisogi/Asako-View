//! 仅由系统安装程序部署。不依赖 GPUI、用户配置或插件运行时。
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> anyhow::Result<()> {
    #[cfg(windows)]
    return asakoview_update::maintenance();
    #[cfg(not(windows))]
    anyhow::bail!("仅支持 Windows 安装版")
}
