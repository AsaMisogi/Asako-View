//! 网络请求与下载策略。这里不读取配置、令牌或 Cookie，也不接受清单指定的任意 URL。
use crate::{
    RELEASES, REPO, SIGNED, VERSION,
    install::{self, Ready},
    package::*,
};
use anyhow::{Context, Result, ensure};
use ring::digest::{Context as Hash, SHA256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Source {
    #[default]
    Auto,
    Mirror,
    GitHub,
}

impl Source {
    fn try_routes<T>(self, mut task: impl FnMut(&str) -> Result<T>) -> Result<T> {
        const MIRROR: &str = "https://gh-proxy.org/";
        match self {
            Self::GitHub => task(""),
            Self::Mirror => task(MIRROR),
            Self::Auto => match task(MIRROR) {
                Err(e) if !e.is::<Cancelled>() => task(""),
                result => result,
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct Offer {
    pub version: String,
    pub full_size: u64,
    pub patch_size: Option<u64>,
    source: Source,
    manifest: Manifest,
    signed: Vec<u8>,
}

impl Offer {
    /// 下载源只影响传输路线，不改变已经验证的清单。失效后可沿新路线重新下载同一版本。
    pub fn set_source(&mut self, source: Source) {
        self.source = source;
    }
}

/// 按响应状态分类；保留 ureq 的原始错误作为 cause，不靠某种语言的文案决定分支。
#[derive(Debug, PartialEq, Eq)]
pub enum FetchIssue {
    NoRelease,
    RateLimited,
    Network,
}
impl std::fmt::Display for FetchIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for FetchIssue {}

fn fetch_issue(error: ureq::Error, small: bool) -> anyhow::Error {
    let issue = match &error {
        ureq::Error::StatusCode(404) if small => FetchIssue::NoRelease,
        ureq::Error::StatusCode(403 | 429) => FetchIssue::RateLimited,
        _ => FetchIssue::Network,
    };
    anyhow::Error::new(error).context(issue)
}

/// 只通过 HTTPS 请求公开资产。API 元数据作为未签名开发构建的信任根，禁止重定向。
fn get(url: &str, api: bool, small: bool) -> Result<ureq::Body> {
    let agent = ureq::Agent::config_builder()
        .user_agent(concat!("AsakoView/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .max_redirects(if api { 0 } else { 5 })
        .timeout_global(Some(Duration::from_secs(if small { 12 } else { 900 })))
        .timeout_connect(Some(Duration::from_secs(6)))
        .timeout_per_read(Some(Duration::from_secs(15)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .new_agent();
    let res = agent.get(url).call().map_err(|e| fetch_issue(e, small))?;
    ensure!(res.status().as_u16() == 200, FetchIssue::Network);
    Ok(res.into_body())
}

#[derive(serde::Deserialize)]
struct PublicRelease {
    tag_name: String,
    assets: Vec<PublicAsset>,
}

#[derive(serde::Deserialize)]
struct PublicAsset {
    name: String,
    size: u64,
    digest: Option<String>,
}

fn public_release() -> Result<(String, Blob)> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let raw = get(&url, true, true)?
        .with_config()
        .limit(512 * 1024)
        .read_to_vec()
        .context(FetchIssue::Network)?;
    let release: PublicRelease = serde_json::from_slice(&raw)?;
    let tag = release
        .tag_name
        .strip_prefix('v')
        .context("正式版本标签缺失")?;
    version(tag)?;
    let asset = release
        .assets
        .iter()
        .find(|a| a.name == MANIFEST)
        .context(FetchIssue::NoRelease)?;
    let digest = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .context("GitHub 未提供更新清单摘要，已停止")?;
    Ok((
        tag.to_string(),
        Blob {
            size: asset.size,
            sha256: digest.into(),
        },
    ))
}

pub fn check(source: Source) -> Result<Option<Offer>> {
    let key = option_env!("ASAKOVIEW_UPDATE_KEY");
    // 开发构建必须由官方 API 确认仓库和摘要后才能把公开链接交给镜像。
    let (path, trusted) = if SIGNED {
        ("latest/download".into(), None)
    } else {
        let (tag, archive) = public_release()?;
        (format!("download/v{tag}"), Some((tag, archive)))
    };
    let (m, signed) = source.try_routes(|prefix| {
        let url = format!("{prefix}{RELEASES}/{path}/{MANIFEST}");
        let raw = get(&url, false, true)?
            .with_config()
            .limit(64 * 1024)
            .read_to_vec()
            .context(FetchIssue::Network)?;
        if let Some((_, blob)) = &trusted {
            blob.verify(&raw)?;
        }
        let m = manifest(&raw, key)?;
        if let Some((version, _)) = &trusted {
            ensure!(version == &m.version, "清单与正式发布版本不一致");
        }
        Ok((m, raw))
    })?;
    offer(m, signed, source, &install::root()?, VERSION)
}

fn offer(
    m: Manifest,
    signed: Vec<u8>,
    source: Source,
    root: &Path,
    current: &str,
) -> Result<Option<Offer>> {
    if version(&m.version)? <= version(current)? {
        return Ok(None);
    }
    // 同版本重新构建也可能得到不同字节。先检查基线，避免花时间下载无法使用的补丁。
    let patch_size = m
        .delta
        .as_ref()
        .filter(|d| d.from == current && d.archive.size < m.full.size)
        .filter(|d| {
            FILES
                .iter()
                .zip(&d.base)
                .all(|(name, blob)| read_file(root, name, blob).is_ok())
        })
        .map(|d| d.archive.size);
    Ok(Some(Offer {
        version: m.version.clone(),
        full_size: m.full.size,
        patch_size,
        source,
        manifest: m,
        signed,
    }))
}

#[derive(Debug)]
struct Cancelled;
impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "下载已取消")
    }
}
impl std::error::Error for Cancelled {}

/// 边落盘边校验，提前中止超出清单大小的响应；取消和校验失败都不会发布半个安装包。
fn receive(
    mut input: impl Read,
    dest: &Path,
    blob: &Blob,
    progress: &mut impl FnMut(u64, u64) -> bool,
) -> Result<()> {
    let mut output = File::create(dest)?;
    let mut digest = Hash::new(&SHA256);
    let mut buf = [0u8; 64 * 1024];
    let mut size = 0;
    loop {
        let n = input.read(&mut buf).context(FetchIssue::Network)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        ensure!(size <= blob.size, "更新包超过清单大小");
        output.write_all(&buf[..n])?;
        digest.update(&buf[..n]);
        if !progress(size, blob.size) {
            return Err(Cancelled.into());
        }
    }
    ensure!(
        size == blob.size && hex::encode(digest.finish()) == blob.sha256,
        "更新包校验失败"
    );
    output.sync_all()?;
    Ok(())
}

pub fn download(
    offer: &Offer,
    full: bool,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> Result<Ready> {
    let root = install::root()?;
    let can_install = install::replaceable(&root);
    let base = staging_base(&root, can_install)?;
    prepare(
        offer,
        full,
        &root,
        &base,
        can_install,
        |name, blob, dest| {
            let url = format!("{RELEASES}/download/v{}/{name}", offer.manifest.version);
            offer.source.try_routes(|prefix| {
                if !progress(0, blob.size) {
                    return Err(Cancelled.into());
                }
                let mut body = get(&format!("{prefix}{url}"), false, false)?;
                receive(body.as_reader(), dest, blob, &mut progress)
            })?;
            if !progress(blob.size, blob.size) {
                return Err(Cancelled.into());
            }
            Ok(())
        },
    )
}

/// 受保护的安装版先在个人目录重建完整文件，下载和差分计算都不需要提权。
fn staging_base(root: &Path, can_install: bool) -> Result<std::path::PathBuf> {
    if can_install && !install::installed(root) {
        return Ok(root.to_owned());
    }
    let dir = install::downloads()?;
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn prepare(
    offer: &Offer,
    full: bool,
    root: &Path,
    base: &Path,
    can_install: bool,
    fetch: impl FnOnce(&str, &Blob, &Path) -> Result<()>,
) -> Result<Ready> {
    let m = &offer.manifest;
    let use_patch = !full && offer.patch_size.is_some();
    let delta = m.delta.as_ref().filter(|_| use_patch);
    let (name, blob) = match delta {
        Some(d) => (patch_name(&d.from, &m.version), &d.archive),
        None => (full_name(&m.version), &m.full),
    };
    let dir = tempfile::Builder::new()
        .prefix(".asakoview-update-")
        .tempdir_in(base)
        .context("无法创建临时更新目录，请检查可用空间与写入权限")?;
    let path = dir.path().join(install::NEW);
    fs::create_dir(&path)?;
    let archive = dir.path().join(name.clone());
    fetch(&name, blob, &archive)?;
    stage(&archive, m, delta, root, &path)?;
    if can_install {
        fs::write(dir.path().join(MANIFEST), &offer.signed)?;
        fs::remove_file(archive)?;
    } else if !use_patch {
        fs::rename(archive, path.join(name))?;
    }
    let _ = dir.keep();
    Ok(Ready { path, can_install })
}

/// 离线验收只把网络输入换为本地发行附件；公钥、签名、差分、文件校验与重启走正式路径。
#[cfg(feature = "publisher")]
pub fn offline_patch(release: &Path) -> Result<Ready> {
    let root = install::root()?;
    ensure!(install::replaceable(&root), "未在可更新的隔离目录");
    let signed = fs::read(release.join(MANIFEST))?;
    let key = option_env!("ASAKOVIEW_UPDATE_KEY").context("缺少测试公钥")?;
    let m = manifest(&signed, Some(key))?;
    let offer = offer(m, signed, Source::Auto, &root, VERSION)?.context("目标并非新版")?;
    ensure!(offer.patch_size.is_some(), "差分补丁不可用");
    prepare(
        &offer,
        false,
        &root,
        &staging_base(&root, true)?,
        true,
        |name, blob, dest| {
            receive(File::open(release.join(name))?, dest, blob, &mut |_, _| {
                true
            })
        },
    )
}

#[cfg(test)]
mod tests;
