//! 网络请求与下载策略。这里不读取配置、令牌或 Cookie，也不接受清单指定的任意 URL。
use crate::{
    RELEASES, REPO, SIGNED, VERSION,
    install::{self, InvalidPackage, Ready},
    package::*,
    v2::*,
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
                Err(e) if e.is::<FetchIssue>() || e.is::<InvalidPackage>() => task(""),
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
    catalog: Catalog,
    routes: Option<(UpdatePlan, UpdatePlan)>,
    pub kind: InstallKind,
    signed: Vec<u8>,
}

#[derive(Debug, Clone)]
enum Catalog {
    V1(Manifest),
    V2(ManifestV2),
}
impl Catalog {
    fn version(&self) -> &str {
        match self {
            Self::V1(m) => &m.version,
            Self::V2(m) => &m.version,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadChoice {
    Recommended,
    Full,
}
impl Offer {
    /// v1 没有文件级目标和安装器信息，仍使用 patch_size / full_size 与旧的签名链。
    pub fn plan(&self, choice: DownloadChoice) -> Option<&UpdatePlan> {
        let (recommended, full) = self.routes.as_ref()?;
        Some(if choice == DownloadChoice::Full {
            full
        } else {
            recommended
        })
    }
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
fn agent(api: bool, small: bool) -> ureq::Agent {
    ureq::Agent::config_builder()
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
        .new_agent()
}
fn get(agent: &ureq::Agent, url: &str, small: bool) -> Result<ureq::Body> {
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

fn public_release() -> Result<(String, Blob, bool)> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let raw = get(&agent(true, true), &url, true)?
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
        .find(|a| a.name == MANIFEST_V2)
        .or_else(|| release.assets.iter().find(|a| a.name == MANIFEST))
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
        asset.name == MANIFEST_V2,
    ))
}

/// 只有目标资产确实不存在时才回退。损坏的 v2、超时和限流不能解释成“旧发行版”。
fn prefer_v2<T>(mut read: impl FnMut(bool) -> Result<T>) -> Result<T> {
    match read(true) {
        Err(e) if e.downcast_ref::<FetchIssue>() == Some(&FetchIssue::NoRelease) => read(false),
        other => other,
    }
}

pub fn check(source: Source) -> Result<Option<Offer>> {
    let key = option_env!("ASAKOVIEW_UPDATE_KEY");
    let trusted = if SIGNED {
        None
    } else {
        Some(public_release()?)
    };
    let path = match &trusted {
        Some((tag, ..)) => format!("download/v{tag}"),
        None => "latest/download".into(),
    };
    let client = agent(false, true);
    let read = |v2: bool| {
        let (name, limit) = if v2 {
            (MANIFEST_V2, MAX_MANIFEST)
        } else {
            (MANIFEST, 65536)
        };
        let mut invalid = false;
        source.try_routes(|prefix| {
            let url = format!("{prefix}{RELEASES}/{path}/{name}");
            let response = get(&client, &url, true);
            if invalid && response.is_err() {
                anyhow::bail!("更新清单校验失败，无法从官方源确认");
            }
            let raw = response?
                .with_config()
                .limit(limit)
                .read_to_vec()
                .context(FetchIssue::Network)?;
            let validate = || -> Result<_> {
                if let Some((_, blob, _)) = &trusted {
                    blob.verify(&raw)?;
                }
                let m = if v2 {
                    Catalog::V2(ManifestV2::parse(&raw, key)?)
                } else {
                    Catalog::V1(manifest(&raw, key)?)
                };
                if let Some((tag, ..)) = &trusted {
                    ensure!(tag == m.version(), "清单与正式发布版本不一致");
                }
                Ok(m)
            };
            let result = validate()
                .inspect_err(|_| invalid = true)
                .context(InvalidPackage)?;
            Ok((result, raw))
        })
    };
    let (catalog, signed) = match &trusted {
        Some((_, _, v2)) => read(*v2)?,
        None => prefer_v2(read)?,
    };
    // 没有新版时不做磁盘写权限探测、不扫描文件，也不读取助手资源。
    if version(catalog.version())? <= version(VERSION)? {
        return Ok(None);
    }
    let root = install::root()?;
    let kind = install::install_kind();
    match catalog {
        Catalog::V2(m) => offer_v2(m, signed, source, &root, kind, install::helper(&root)),
        Catalog::V1(m) => offer(m, signed, source, &root, VERSION, kind),
    }
}

fn offer_v2(
    m: ManifestV2,
    signed: Vec<u8>,
    source: Source,
    root: &Path,
    kind: InstallKind,
    helper: HelperKind,
) -> Result<Option<Offer>> {
    if version(&m.version)? <= version(VERSION)? {
        return Ok(None);
    }
    let full = full_plan(&m, kind);
    let recommended = if kind == InstallKind::ManualOnly {
        full.clone()
    } else {
        plan(&m, kind, helper, &inventory(root, &m))
    };
    Ok(Some(Offer {
        version: m.version.clone(),
        full_size: full.bytes(),
        patch_size: matches!(recommended, UpdatePlan::Incremental { .. })
            .then(|| recommended.bytes()),
        kind,
        source,
        signed,
        catalog: Catalog::V2(m),
        routes: Some((recommended, full)),
    }))
}

fn offer(
    m: Manifest,
    signed: Vec<u8>,
    source: Source,
    root: &Path,
    current: &str,
    kind: InstallKind,
) -> Result<Option<Offer>> {
    if version(&m.version)? <= version(current)? {
        return Ok(None);
    }
    // 同版本重新构建也可能得到不同字节。先检查基线，避免花时间下载无法使用的补丁。
    let patch_size = m
        .delta
        .as_ref()
        .filter(|d| {
            kind != InstallKind::ManualOnly
                && (kind != InstallKind::Installed
                    || install::helper(root) != HelperKind::Unavailable)
                && d.from == current
                && d.archive.size < m.full.size
        })
        .filter(|d| {
            FILES
                .iter()
                .zip(&d.base)
                .all(|(name, blob)| blob.check(&root.join(name)).is_ok())
        })
        .map(|d| d.archive.size);
    Ok(Some(Offer {
        version: m.version.clone(),
        full_size: m.full.size,
        patch_size,
        source,
        catalog: Catalog::V1(m),
        routes: None,
        kind,
        signed,
    }))
}

#[derive(Debug)]
pub struct Cancelled;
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
    progress: &mut Progress<'_>,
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
        ensure!(size <= blob.size, InvalidPackage);
        output.write_all(&buf[..n])?;
        digest.update(&buf[..n]);
        if !progress(size, blob.size) {
            return Err(Cancelled.into());
        }
    }
    ensure!(
        size == blob.size && hex::encode(digest.finish()) == blob.sha256,
        InvalidPackage
    );
    output.sync_all()?;
    Ok(())
}

pub fn download(
    offer: &Offer,
    full: bool,
    progress: impl FnMut(u64, u64) -> bool,
) -> Result<Ready> {
    download_with_source(
        offer,
        if full {
            DownloadChoice::Full
        } else {
            DownloadChoice::Recommended
        },
        offer.source,
        progress,
    )
}

/// 在任务开始时读取当前线路，不把检查更新时的设置锁死到旧 Offer。
pub fn download_with_source(
    offer: &Offer,
    choice: DownloadChoice,
    source: Source,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> Result<Ready> {
    let root = install::root()?;
    ensure!(
        offer.kind == install::install_kind(),
        "安装目录状态已变化，请重新检查更新"
    );
    // 多个独立件共用一个连接池，不逐文件重建 TLS 会话。
    let client = agent(false, false);
    prepare(
        offer,
        choice,
        &root,
        &mut progress,
        |name, blob, path, progress| {
            let url = format!("{RELEASES}/download/v{}/{name}", offer.catalog.version());
            source.try_routes(|prefix| {
                poll(&mut || progress(0, blob.size))?;
                let mut body = get(&client, &format!("{prefix}{url}"), false)?;
                receive(body.as_reader(), path, blob, &mut *progress)
            })
        },
    )
}

type Progress<'a> = dyn FnMut(u64, u64) -> bool + 'a;
/// 下载和重建共用同一取消令牌。重建时进度停留在实际收到的字节数，不虚增传输量。
struct Transfer<'a, F> {
    got: u64,
    total: u64,
    progress: &'a mut Progress<'a>,
    fetch: F,
}
impl<F: FnMut(&str, &Blob, &Path, &mut Progress<'_>) -> Result<()>> Transfer<'_, F> {
    fn active(&mut self) -> bool {
        (self.progress)(self.got, self.total)
    }
    fn get(&mut self, dir: &Path, asset: &Asset) -> Result<std::path::PathBuf> {
        poll(&mut || self.active())?;
        let path = dir.join(&asset.filename);
        (self.fetch)(&asset.filename, &asset.blob, &path, &mut |n, _| {
            (self.progress)(self.got + n, self.total)
        })?;
        self.got += asset.blob.size;
        poll(&mut || self.active())?;
        Ok(path)
    }
}

fn prepare(
    offer: &Offer,
    choice: DownloadChoice,
    root: &Path,
    progress: &mut Progress<'_>,
    fetch: impl FnMut(&str, &Blob, &Path, &mut Progress<'_>) -> Result<()>,
) -> Result<Ready> {
    let total = if choice == DownloadChoice::Full {
        offer.full_size
    } else {
        offer.patch_size.unwrap_or(offer.full_size)
    };
    let mut tx = Transfer {
        got: 0,
        total,
        progress,
        fetch,
    };

    let base = if offer.kind == InstallKind::PortableWritable {
        root.to_path_buf()
    } else {
        let path = install::downloads()?;
        fs::create_dir_all(&path)?;
        path
    };
    let dir = tempfile::Builder::new()
        .prefix(".asakoview-update-")
        .tempdir_in(&base)
        .context("无法创建临时更新目录，请检查可用空间与写入权限")?;
    let stage_dir = dir.path();
    // 旧 App 把 path 当作文件夹打开，因此只把交付件放到这个子目录。
    // 重建结果永远位于另一个内部目录，v2 使用无可执行后缀的编号文件。
    let create = |name: &str| -> Result<_> {
        let path = stage_dir.join(name);
        fs::create_dir(&path)?;
        Ok(path)
    };
    let (path, can_install) = match &offer.catalog {
        Catalog::V1(m) => {
            fs::write(stage_dir.join(MANIFEST), &offer.signed)?;
            let delta = m
                .delta
                .as_ref()
                .filter(|_| choice == DownloadChoice::Recommended && offer.patch_size.is_some());
            // v1 只能证明便携 ZIP 的来源，不能将它当作安装器或在安装版展示临时阅读器。
            let can_install = offer.kind == InstallKind::PortableWritable
                || (offer.kind == InstallKind::Installed
                    && delta.is_some()
                    && install::helper(root) != HelperKind::Unavailable);
            ensure!(
                can_install || delta.is_none(),
                "维护助手状态已改变，请重新检查更新"
            );
            let path = create(if can_install { "v1" } else { "manual" })?;
            let asset = match delta {
                Some(d) => Asset {
                    filename: patch_name(&d.from, &m.version),
                    blob: d.archive.clone(),
                },
                None => Asset {
                    filename: full_name(&m.version),
                    blob: m.full.clone(),
                },
            };
            let archive = tx.get(&path, &asset)?;
            if can_install {
                stage(
                    &archive,
                    m,
                    delta,
                    root,
                    &create(install::NEW)?,
                    &mut || tx.active(),
                )?;
            }
            (path, can_install)
        }
        Catalog::V2(m) => {
            fs::write(stage_dir.join(MANIFEST_V2), &offer.signed)?;
            match offer.plan(choice).unwrap() {
                UpdatePlan::ManualDownload(asset) => {
                    let path = create("manual")?;
                    tx.get(&path, asset)?;
                    (path, false)
                }
                UpdatePlan::FullSetup(asset) => {
                    let path = create("setup")?;
                    tx.get(&path, asset)?;
                    (path, true)
                }
                UpdatePlan::FullPortable(asset) => {
                    let path = create("portable")?;
                    let archive = tx.get(&path, asset)?;
                    let mut zip = zip::ZipArchive::new(File::open(archive)?)?;
                    let output = create(install::PAYLOAD)?;
                    for (i, t) in m.targets.iter().enumerate() {
                        extract(
                            &mut zip,
                            &t.role,
                            &output.join(format!("{i}.bin")),
                            &t.blob,
                            &mut || tx.active(),
                        )?;
                    }
                    (path, true)
                }
                UpdatePlan::Incremental {
                    files,
                    legacy_manifest,
                } => {
                    let legacy = legacy_manifest.is_some();
                    let path = create(if legacy { "legacy" } else { "incremental" })?;
                    let output = create(if legacy {
                        install::NEW
                    } else {
                        install::PAYLOAD
                    })?;
                    if let Some(a) = legacy_manifest {
                        let raw = fs::read(tx.get(stage_dir, a)?)?;
                        ensure!(
                            m.compatible(&manifest(&raw, option_env!("ASAKOVIEW_UPDATE_KEY"))?),
                            "旧助手清单不兼容"
                        );
                    }
                    for (i, (t, f)) in m.targets.iter().zip(files).enumerate() {
                        let src = root.join(&t.role);
                        let dest = if legacy {
                            output.join(&t.role)
                        } else {
                            output.join(format!("{i}.bin"))
                        };
                        match &f.action {
                            FileAction::Keep => {
                                // 旧助手要求两份完整输入；新助手锁内复验 Keep，不复制未变化文件。
                                if legacy && FILES.contains(&t.role.as_str()) {
                                    rebuild(&dest, &t.blob, &mut || tx.active(), |w| {
                                        std::io::copy(&mut File::open(&src)?, w)
                                    })?;
                                } else {
                                    ensure!(
                                        Blob::hash_stream(File::open(&src)?, &mut || tx.active())?
                                            == t.blob,
                                        "本地文件已变更，请重新检查更新"
                                    );
                                }
                            }
                            FileAction::Patch(d) => {
                                let file = tx.get(&path, &d.archive)?;
                                let base = baseline(&src, &d.source(), &mut || tx.active())?;
                                patch(
                                    &mut zip::ZipArchive::new(File::open(file)?)?,
                                    &t.role,
                                    &base,
                                    &dest,
                                    &t.blob,
                                    &mut || tx.active(),
                                )?;
                            }
                            FileAction::DownloadFile(a) => {
                                let file = tx.get(&path, a)?;
                                extract(
                                    &mut zip::ZipArchive::new(File::open(file)?)?,
                                    &t.role,
                                    &dest,
                                    &t.blob,
                                    &mut || tx.active(),
                                )?;
                            }
                        }
                    }
                    (path, true)
                }
            }
        }
    };
    ensure!(tx.got == total, "下载计划与实际附件长度不一致");
    poll(&mut || tx.active())?;
    let _ = dir.keep();
    Ok(Ready { path, can_install })
}

#[cfg(feature = "publisher")]
pub fn offline_patch(release: &Path) -> Result<Ready> {
    offline(release, DownloadChoice::Recommended)
}
#[cfg(feature = "publisher")]
pub fn offline_offer(release: &Path) -> Result<Offer> {
    let root = install::root()?;
    ensure!(install::replaceable(&root), "未在可更新的隔离目录");
    let key = option_env!("ASAKOVIEW_UPDATE_KEY").context("缺少测试公钥")?;
    let kind = install::install_kind();
    if release.join(MANIFEST_V2).is_file() {
        let raw = fs::read(release.join(MANIFEST_V2))?;
        offer_v2(
            ManifestV2::verify(&raw, key)?,
            raw,
            Source::Auto,
            &root,
            kind,
            install::helper(&root),
        )?
    } else {
        let raw = fs::read(release.join(MANIFEST))?;
        offer(
            manifest(&raw, Some(key))?,
            raw,
            Source::Auto,
            &root,
            VERSION,
            kind,
        )?
    }
    .context("目标并非新版")
}
#[cfg(feature = "publisher")]
pub fn offline(release: &Path, choice: DownloadChoice) -> Result<Ready> {
    let root = install::root()?;
    let offer = offline_offer(release)?;
    ensure!(
        choice == DownloadChoice::Full || offer.patch_size.is_some(),
        "差分补丁不可用"
    );
    prepare(
        &offer,
        choice,
        &root,
        &mut |_, _| true,
        |name, blob, dest, progress| receive(File::open(release.join(name))?, dest, blob, progress),
    )
}

#[cfg(test)]
mod tests;
