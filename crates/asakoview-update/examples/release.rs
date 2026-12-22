//! 由 scripts/build-release.ps1 调用；内部不读取任何签名凭据。
use anyhow::{Result, bail};
use std::path::PathBuf;

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next().unwrap_or_default();
    let args = args.map(PathBuf::from).collect::<Vec<_>>();
    match (command.to_str(), &args[..]) {
        (Some("pack"), [root, output, ..]) if args.len() <= 3 => asakoview_update::publish::build(
            root,
            output,
            env!("CARGO_PKG_VERSION"),
            args.get(2).map(|p| p.as_path()),
        ),
        (Some("verify"), [output]) => asakoview_update::publish::verify(output),
        _ => {
            bail!("release pack 原始文件夹 输出文件夹 [上一版发行目录]，或 release verify 发行目录")
        }
    }
}
