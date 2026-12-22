//! 仅供 scripts/test-update.ps1 使用的隔离便携版探针，无窗口、不读取用户配置。
use anyhow::{Context, Result, ensure};
use asakoview_update::{publish, run_helper, started};
use std::{env, fs, path::PathBuf};

fn main() -> Result<()> {
    if run_helper()? {
        return Ok(());
    }
    let root = env::current_exe()?.parent().unwrap().to_owned();
    ensure!(root.join("fixture").is_file(), "仅在测试目录运行");
    let next = option_env!("ASAKOVIEW_QA_NEXT").is_some();
    let release = root.join("package");
    let v = env!("CARGO_PKG_VERSION");
    match env::args().nth(1).as_deref() {
        Some("pack") => {
            let old = env::args_os().nth(2).map(PathBuf::from);
            let target = if next { "9999.0.0" } else { v };
            publish::build(&root, &release, target, old.as_deref())?;
        }
        Some("upgrade") => {
            let next = env::args_os().nth(2).context("需要已签名更新包目录")?;
            publish::offline_patch(&PathBuf::from(next))?.restart()?;
        }
        _ if next => {
            fs::write(root.join("new-started"), "ok")?;
            started();
        }
        _ => anyhow::bail!("未切换至新程序"),
    }
    Ok(())
}
