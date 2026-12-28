//! 命令行只收发行材料和路径。RSA 私钥始终由调用方的证书提供程序持有。
use anyhow::{Context, Result, bail};
use asakoview_update::publish;
use std::path::PathBuf;
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next().unwrap_or_default();
    let mut path = || args.next().map(PathBuf::from).context("缺少发行目录");
    let (root, out) = match command.to_str() {
        Some("pack") => (Some(path()?), path()?),
        Some("finalize") => return publish::finalize(&path()?, &path()?),
        Some("verify") => (None, path()?),
        _ => bail!(
            "release pack 源目录 发行目录 [上一版] [--scan 目录] [--base 目录]… / finalize 发行目录 签名目录 / verify 发行目录 [--compact] [同 pack 基线参数]"
        ),
    };
    let mut compact = false;
    let mut previous = None;
    let mut scan = None;
    let mut extra = vec![];
    while let Some(arg) = args.next() {
        let mut dir = || args.next().map(PathBuf::from).context("基线参数缺少路径");
        match arg.to_str() {
            Some("--compact") if root.is_none() => compact = true,
            Some("--scan") => scan = Some(dir()?),
            Some("--base") => extra.push(dir()?),
            _ if previous.is_none() => previous = Some(PathBuf::from(arg)),
            _ => bail!("未知基线参数"),
        }
    }
    if let Some(root) = root {
        publish::build_many(
            &root,
            &out,
            env!("CARGO_PKG_VERSION"),
            previous.as_deref(),
            &extra,
            scan.as_deref(),
        )
    } else if compact {
        if scan.is_some() {
            bail!("常规发布不能扫描历史目录");
        }
        publish::verify_release(&out, previous.as_deref(), &extra)
    } else if previous.is_none() && scan.is_none() && extra.is_empty() {
        publish::verify(&out)
    } else {
        publish::verify_many(&out, previous.as_deref(), &extra, scan.as_deref())
    }
}
