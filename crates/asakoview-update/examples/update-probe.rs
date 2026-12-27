//! 仅供隔离测试。真实签名、PE 版本、进程交接和回执均走发布实现，不读取阅读器偏好。
use anyhow::{Context, Result, ensure};
use asakoview_update::{DownloadChoice, ReadyKind, publish, run_helper, started};
use std::{env, fs, path::PathBuf};

fn main() -> Result<()> {
    if run_helper()? {
        return Ok(());
    }
    let root = env::current_exe()?.parent().unwrap().to_owned();
    ensure!(root.join("fixture").is_file(), "仅在测试目录运行");
    let v = option_env!("ASAKOVIEW_QA_NEXT").unwrap_or(env!("CARGO_PKG_VERSION"));
    let mut args = env::args_os().skip(1);
    let command = args.next();
    let mut path = || args.next().map(PathBuf::from).context("缺少测试路径");
    match command.as_deref().and_then(|s| s.to_str()) {
        Some("pack") => {
            let bases = args.map(PathBuf::from).collect::<Vec<_>>();
            publish::build_many(&root, &root.join("package"), v, None, &bases, None)?;
        }
        Some("finalize") => publish::finalize(&root.join("package"), &path()?)?,
        Some("verify") => {
            let bases = args.map(PathBuf::from).collect::<Vec<_>>();
            publish::verify_many(&root.join("package"), None, &bases, None)?;
        }
        Some(mode @ ("upgrade" | "full" | "check-setup")) => {
            let choice = if mode == "upgrade" {
                DownloadChoice::Recommended
            } else {
                DownloadChoice::Full
            };
            let ready = publish::offline(&path()?, choice)?;
            ensure!(
                ready.is_present() && !ready.path.join("asako-view.exe").exists(),
                "暂存交付不正确"
            );
            if mode == "check-setup" {
                ensure!(ready.kind() == ReadyKind::FullSetup, "安装版选错完整包");
                let path = ready.artifact_path()?.context("缺少安装包")?;
                ensure!(
                    !ready.path.parent().unwrap().join("new").exists(),
                    "不应解压安装器"
                );
                fs::write(path, "damaged")?;
                ensure!(!ready.is_present(), "损坏的安装器仍可用");
            } else {
                ready.restart()?;
            }
        }
        _ if option_env!("ASAKOVIEW_QA_NEXT").is_some() => {
            fs::write(root.join("new-started"), v)?;
            started();
        }
        _ => anyhow::bail!("未切换至新程序"),
    }
    Ok(())
}
