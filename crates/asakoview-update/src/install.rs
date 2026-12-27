//! 便携版从当前客户端复制更新助手；系统安装版调用预装助手。两者都不执行镜像脚本。
//! 所有路径从助手自己的位置推导，不接受命令行指定目标目录或文件名。
use crate::{SIGNED, VERSION, package::*};
use anyhow::{Context, Result, bail, ensure};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

mod batch;
use batch::*;
#[cfg(windows)]
mod setup;
pub(crate) const PAYLOAD: &str = "payload";
pub const NEW: &str = "new";
const BACKUP: &str = "previous";
const HELPER: &str = "apply.exe";
const ARG: &str = "--asakoview-update-helper";
const ACK: &str = "ASAKOVIEW_UPDATE_RECEIPT";
#[cfg(windows)]
pub(crate) mod machine;
pub(crate) const MAINTENANCE: &str = "asakoview-maintenance.exe";

mod identity;
use crate::v2::*;
pub(crate) use identity::helper;
pub use identity::install_kind;
use identity::installed;
pub(crate) fn downloads() -> Result<PathBuf> {
    let data = PathBuf::from(env::var_os("LOCALAPPDATA").context("找不到本地下载目录")?);
    ensure!(data.is_absolute(), "本地应用目录无效");
    Ok(data.join("AsakoView").join("updates"))
}

pub fn root() -> Result<PathBuf> {
    Ok(env::current_exe()?
        .parent()
        .context("程序没有所在目录")?
        .to_owned())
}

pub fn replaceable(dir: &Path) -> bool {
    root().is_ok_and(|r| r == dir) && install_kind() != InstallKind::ManualOnly
}

/// 只表示用户取消 UAC 或安装向导。清单、权限和磁盘错误保留各自的原因。
#[derive(Debug)]
pub struct ApprovalFailed;
impl std::fmt::Display for ApprovalFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("已取消安装授权，阅读器保持打开")
    }
}
impl std::error::Error for ApprovalFailed {}

#[derive(Debug, Clone)]
pub struct Ready {
    pub path: PathBuf,
    pub can_install: bool,
}

/// Phase 4 仅对 Setup 和手动下载提供「在资源管理器中显示」；不要直接执行交付件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadyKind {
    Incremental,
    FullSetup,
    FullPortable,
    ManualDownload,
    Legacy,
}

#[derive(Debug)]
pub struct InvalidPackage;
impl std::fmt::Display for InvalidPackage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("更新文件已移走或不完整，请重新下载")
    }
}
impl std::error::Error for InvalidPackage {}

impl Ready {
    pub fn kind(&self) -> ReadyKind {
        match self.path.file_name().and_then(|s| s.to_str()) {
            Some("setup") => ReadyKind::FullSetup,
            Some("portable") => ReadyKind::FullPortable,
            Some("incremental" | "legacy") => ReadyKind::Incremental,
            _ if !self.can_install => ReadyKind::ManualDownload,
            _ => ReadyKind::Legacy,
        }
    }
    /// 返回可在资源管理器中选中的真实交付文件；便携原位更新没有可供启动的副本。
    pub fn artifact_path(&self) -> Result<Option<PathBuf>> {
        if !matches!(
            self.kind(),
            ReadyKind::FullSetup | ReadyKind::ManualDownload
        ) {
            return Ok(None);
        }
        self.validate(&root()?).context(InvalidPackage)
    }
    pub fn is_present(&self) -> bool {
        // 兼容旧 App 已构造的 Ready；新版下载从不以 new 作为公开目录。
        if self.path.ends_with(NEW) && !SIGNED {
            return self.path.parent().is_some_and(|stage| {
                plain_dir(stage)
                    && plain_dir(&self.path)
                    && FILES.iter().all(|f| plain_file(&self.path.join(f)))
                    && (!self.can_install || plain_file(&stage.join(MANIFEST)))
            });
        }
        root().and_then(|root| self.validate(&root)).is_ok()
    }
    fn validate(&self, root: &Path) -> Result<Option<PathBuf>> {
        let stage = self.path.parent().context("缺少更新目录")?;
        ensure!(
            plain_dir(stage)
                && plain_dir(&self.path)
                && !stage.join("started").try_exists()?
                && !stage.join("launch-failed").try_exists()?,
            "更新任务已失效"
        );
        let artifact = |a: &Asset| -> Result<_> {
            let path = self.path.join(&a.filename);
            a.blob.check(&path)?;
            Ok(Some(path))
        };
        if self.path.ends_with("manual") && !stage.join(MANIFEST_V2).try_exists()? {
            let m = manifest(
                &read_manifest(&stage.join(MANIFEST), 65536)?,
                option_env!("ASAKOVIEW_UPDATE_KEY"),
            )?;
            return artifact(&Asset {
                filename: full_name(&m.version),
                blob: m.full,
            });
        }
        if self.path.ends_with("v1") || self.path.ends_with(NEW) {
            Batch::read(stage, false)?.verify(root)?;
            return Ok(None);
        }
        let m = staged_v2(stage)?;
        match self.kind() {
            ReadyKind::FullSetup => artifact(m.full.setup.as_ref().context("缺少安装包")?),
            ReadyKind::ManualDownload => artifact(&m.full.portable),
            ReadyKind::Incremental if self.path.ends_with("legacy") => {
                let a = m.legacy_manifest.as_ref().context("缺少旧助手清单")?;
                a.blob.check(&stage.join(MANIFEST))?;
                let old = staged_manifest(stage)?;
                ensure!(m.compatible(&old), "旧助手清单不匹配");
                Batch::legacy(old, stage).verify(root)?;
                for t in &m.targets {
                    if !FILES.contains(&t.role.as_str()) {
                        t.blob.check(&root.join(&t.role))?;
                    }
                }
                Ok(None)
            }
            ReadyKind::FullPortable | ReadyKind::Incremental => {
                Batch::from_v2(m, stage)?.verify(root)?;
                Ok(None)
            }
            ReadyKind::Legacy => bail!("未知更新交付类型"),
        }
    }

    /// 后台调用，保留原 App 的保存与退出闸门，只有收到安装端的准备回执才返回成功。
    pub fn restart(&self) -> Result<()> {
        let root = root()?;
        let stage = self.path.parent().context("缺少更新目录")?;
        ensure!(
            self.can_install
                && replaceable(&root)
                && stage
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(stage_name),
            "仅正式版支持原位更新"
        );
        self.validate(&root).context(InvalidPackage)?;
        #[cfg(windows)]
        if installed(&root) {
            ensure!(
                stage.parent() == Some(downloads()?.as_path()),
                "安装来源目录错误"
            );
            return match self.kind() {
                ReadyKind::FullSetup => setup::request(stage),
                ReadyKind::Incremental | ReadyKind::Legacy => {
                    machine::request(&root, stage, self.path.ends_with("incremental"))
                }
                _ => bail!("不能把便携包用于安装版"),
            };
        }
        ensure!(
            stage.parent() == Some(&root)
                && install_kind() == InstallKind::PortableWritable
                && !matches!(
                    self.kind(),
                    ReadyKind::ManualDownload | ReadyKind::FullSetup
                ),
            "无效便携更新目录"
        );
        start_watcher(stage, ARG)
    }
}

fn start_watcher(stage: &Path, arg: &str) -> Result<()> {
    let helper = stage.join(HELPER);
    let mut temp = tempfile::NamedTempFile::new_in(stage)?;
    io::copy(&mut fs::File::open(env::current_exe()?)?, &mut temp)?;
    temp.persist_noclobber(&helper)
        .context("无法准备本地更新助手")?;
    let result = (|| {
        let watcher = Command::new(&helper)
            .arg(arg)
            .arg(std::process::id().to_string())
            .current_dir(stage)
            .stdout(std::process::Stdio::piped())
            .spawn()?;
        receipt(watcher)
    })();
    if result.is_err() {
        let _ = fs::remove_file(helper);
    }
    result
}
/// 单字节管道沿用老助手的 1，新增 2 专指用户取消。未获回执不得退出或继续切换。
fn receipt(mut child: std::process::Child) -> Result<()> {
    use std::io::Read;
    let mut status = [0];
    let mut pipe = child.stdout.take().context("缺少更新管道")?;
    if pipe.read_exact(&mut status).is_ok() && status == [1] {
        return Ok(());
    }
    let _ = child.wait();
    if status == [2] {
        return Err(ApprovalFailed.into());
    }
    bail!("安装预检未通过，阅读器保持打开")
}
fn signal(status: u8) -> Result<()> {
    io::stdout().write_all(&[status])?;
    io::stdout().flush()?;
    Ok(())
}

/// 不能跟随目录联接或其他重解析点，尤其不能让管理员助手越过安装目录。
fn plain_metadata(path: &Path) -> Option<fs::Metadata> {
    let meta = fs::symlink_metadata(path).ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
    }
    Some(meta)
}
pub(crate) fn plain_dir(path: &Path) -> bool {
    plain_metadata(path).is_some_and(|m| m.is_dir())
}
pub(crate) fn plain_file(path: &Path) -> bool {
    plain_metadata(path).is_some_and(|m| m.is_file())
}

fn stage_name(s: &str) -> bool {
    s.strip_prefix(".asakoview-update-").is_some_and(|id| {
        (4..=32).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

/// 新进程在首窗创建成功后回执，不把打开的文档路径交给助手。
pub fn started() {
    if let Ok(name) = env::var(ACK)
        && stage_name(&name)
        && let Ok(root) = root()
    {
        // 安装版由原用户回执，不能为此给 Program Files 增加普通用户写权限。
        let base = if installed(&root) {
            downloads().ok()
        } else {
            Some(root)
        };
        if let Some(base) = base {
            let _ = fs::File::create_new(base.join(name).join("started"));
        }
    }
}

/// 后台清理已完成的历史 `.asakoview-update-*` 暂存目录，避免每次升级永久残留 50–120 MiB。
/// 保留带 `update-error.txt` 的故障目录和当前未结束的本次更新目录；被旧助手短暂占用时静默跳过，下次启动再清。
pub fn cleanup_old_stages() {
    let current = env::var(ACK).ok();
    let mut bases = Vec::new();
    // 即使阅读器碰巧正以管理员身份运行，也不得按“超过一天”删除系统安装区。
    // 只有维护助手能确认私有备份是否已完成；用户侧只管理下载区与便携版。
    if let Ok(dir) = root()
        && matches!(dir.join(MAINTENANCE).try_exists(), Ok(false))
    {
        bases.push(dir);
    }
    if let Ok(dl) = downloads()
        && !bases.contains(&dl)
    {
        bases.push(dl);
    }
    for base in bases {
        if !plain_dir(&base) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&base) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !stage_name(&name) || current.as_deref() == Some(name.as_str()) {
                continue;
            }
            let path = entry.path();
            let Some(meta) = plain_metadata(&path) else {
                continue;
            };
            if !meta.is_dir()
                || ["update-error.txt", "launch-failed", "ready", "launch"]
                    .iter()
                    .any(|file| path.join(file).try_exists().unwrap_or(true))
            {
                continue;
            }
            let finished = plain_file(&path.join("started"));
            // 未回执且已开始替换的便携版也可能需要恢复；过期只淘汰未使用的下载。
            if !finished
                && [BACKUP, HELPER]
                    .iter()
                    .any(|file| path.join(file).try_exists().unwrap_or(true))
            {
                continue;
            }
            let stale = meta
                .modified()
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > Duration::from_secs(24 * 3600));
            if finished || stale {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
}

#[cfg(windows)]
fn wait_parent(pid: u32) -> Result<()> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    // 只申请等待句柄，不请求终止进程权限；助手刚启动时，父进程可能已退出。
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
                return Ok(());
            }
            return Err(err.into());
        }
        let status = WaitForSingleObject(handle, 120_000);
        CloseHandle(handle);
        ensure!(status == WAIT_OBJECT_0, "等候旧版退出超时，未安装");
    }
    Ok(())
}
#[cfg(not(windows))]
fn wait_parent(_: u32) -> Result<()> {
    bail!("仅支持 Windows x64 便携版")
}

pub fn run_helper() -> Result<bool> {
    let mut args = env::args_os().skip(1);
    let arg = args.next();
    let mode = arg.as_deref().and_then(|s| s.to_str());
    if !matches!(mode, Some(ARG | "--asakoview-setup-watch")) {
        // 内部协调副本不能被双击后当作第二个阅读器实例启动。
        return Ok(env::current_exe()?.ends_with(HELPER)
            && root()?
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(stage_name));
    }
    let stage = root()?;
    ensure!(
        SIGNED && env::current_exe()? == stage.join(HELPER),
        "不能直接调用更新助手"
    );
    ensure!(
        stage
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(stage_name),
        "更新目录异常"
    );
    let pid = args
        .next()
        .and_then(|s| s.to_str()?.parse::<u32>().ok())
        .filter(|n| *n != 0)
        .context("更新助手缺少进程号")?;
    #[cfg(windows)]
    if mode == Some("--asakoview-setup-watch") {
        if let Err(e) = setup::watch(&stage, pid) {
            if e.is::<ApprovalFailed>() {
                let _ = signal(2);
            } else {
                let _ = fs::write(stage.join("update-error.txt"), format!("{e:#}"));
            }
            return Err(e);
        }
        return Ok(true);
    }
    if let Err(e) = apply(&stage, pid) {
        if let Ok(mut file) = fs::File::create_new(stage.join("update-error.txt")) {
            let _ = writeln!(file, "{e:#}");
        }
        return Err(e);
    }
    Ok(true)
}

fn staged_manifest(stage: &Path) -> Result<Manifest> {
    let key = option_env!("ASAKOVIEW_UPDATE_KEY").context("仅支持正式版更新")?;
    let bytes = read_manifest(&stage.join(MANIFEST), 65536)?;
    let m = manifest(&bytes, Some(key))?;
    ensure!(version(&m.version)? > version(VERSION)?, "目标版本过旧");
    ensure!(plain_dir(&stage.join(NEW)), "待更新目录已变化");
    Ok(m)
}

fn apply(stage: &Path, pid: u32) -> Result<()> {
    let dir = stage.parent().context("更新目录不可用")?;
    let _lock = lock(dir)?;
    let old = Blob::file(&stage.join(HELPER))?;
    old.check(&dir.join(EXE))?;
    let batch = Batch::read(stage, stage.join(MANIFEST_V2).try_exists()?)?;
    batch.verify(dir)?;
    signal(1)?;
    wait_parent(pid)?;
    old.check(&dir.join(EXE)).context("当前客户端已变化")?;
    let mut timed_out = false;
    let result = replace(dir, stage, &batch, || {
        let mut next = Command::new(dir.join(EXE))
            .env(ACK, stage.file_name().unwrap())
            .current_dir(dir)
            .spawn()
            .context("无法启动新版")?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(60) {
            if stage.join("started").is_file() {
                return Ok(());
            }
            if next.try_wait()?.is_some() && !stage.join("started").is_file() {
                bail!("新版创建首窗前退出");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // 不强行终止仍可能在恢复会话的进程，保留完整 previous 供用户恢复。
        timed_out = true;
        Ok(())
    });
    if timed_out {
        bail!("等待新版启动回执超时，未干预进程，已保留 previous");
    }
    if let Err(e) = result {
        if !stage.join("restore-failed").exists() && old.check(&dir.join(EXE)).is_ok() {
            let _ = Command::new(dir.join(EXE)).current_dir(dir).spawn();
        }
        return Err(e);
    }
    Ok(())
}

/// Windows 下父进程刚退出时，内核映像锁或杀软扫描可能短暂返回共享/拒绝访问错误，
/// 对覆盖与回滚的原子 rename 做短退避重试，避免偶发失败导致程序残缺。
fn rename_retry(from: &Path, to: &Path) -> io::Result<()> {
    for attempt in 0..20 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) if attempt < 19 && matches!(err.raw_os_error(), Some(5 | 32 | 33)) => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rollback_after_partial_switch_and_failed_launch() -> Result<()> {
        for missing in [true, false] {
            let temp = tempfile::tempdir()?;
            let root = temp.path();
            let stage = root.join(".asakoview-update-12345");
            fs::create_dir_all(stage.join(NEW))?;
            let files = FILES.map(|name| Blob::read(format!("new {name}").as_bytes()));
            for name in FILES {
                fs::write(root.join(name), format!("old {name}"))?;
                if !missing || name != EXE {
                    fs::write(stage.join(NEW).join(name), format!("new {name}"))?;
                }
            }
            let m = Manifest {
                repo: crate::REPO.into(),
                version: "1.1.0".into(),
                files,
                delta: None,
                full: Blob::read(b"full"),
            };
            let mut entered = false;
            let result = replace(root, &stage, &Batch::legacy(m, &stage), || {
                entered = true;
                bail!("模拟新版启动失败")
            });
            assert!(result.is_err());
            assert_eq!(entered, !missing);
            for name in FILES {
                assert_eq!(fs::read_to_string(root.join(name))?, format!("old {name}"));
                assert_eq!(
                    fs::read_to_string(stage.join(BACKUP).join(name))?,
                    format!("old {name}")
                );
            }
        }
        Ok(())
    }

    #[test]
    fn setup_ready_requires_actual_signed_bytes_not_folder() -> Result<()> {
        // 默认无钥测试用清单原文；隔离探针另用临时 RSA 走真实签名与重启。
        if SIGNED {
            return Ok(());
        }
        let tmp = tempfile::tempdir()?;
        let stage = tmp.path();
        let dir = stage.join("setup");
        fs::create_dir(&dir)?;
        let mut m = crate::v2::tests::fixture();
        let a = m.full.setup.as_mut().unwrap();
        a.blob = Blob::read(b"setup");
        let file = dir.join(&a.filename);
        let raw = serde_json::to_vec(
            &serde_json::json!({"payload":serde_json::to_string(&m)?,"signature":""}),
        )?;
        fs::write(stage.join(MANIFEST_V2), raw)?;
        fs::write(&file, b"setup")?;
        let ready = Ready {
            path: dir,
            can_install: true,
        };
        assert!(ready.is_present());
        assert_eq!(ready.artifact_path()?, Some(file.clone()));
        assert!(!stage.join(NEW).exists());
        fs::write(&file, b"setuP")?;
        assert!(!ready.is_present());
        let err = ready.artifact_path().unwrap_err();
        assert!(err.is::<InvalidPackage>() && !err.is::<ApprovalFailed>());
        fs::remove_file(&file)?;
        assert!(!ready.is_present());
        Ok(())
    }
    #[test]
    fn missing_dll_and_notices_rollback_to_absence() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        fs::write(root.join(EXE), "old")?;
        fs::write(root.join("settings.toml"), "keep")?;
        let stage = root.join("stage");
        let output = stage.join(PAYLOAD);
        fs::create_dir_all(&output)?;
        let m = crate::v2::tests::fixture();
        for (i, t) in m.targets.iter().enumerate() {
            fs::write(output.join(format!("{i}.bin")), &t.role)?;
        }
        let batch = Batch::from_v2(m, &stage)?;
        let mut launched = false;
        let result = replace(root, &stage, &batch, || {
            launched = true;
            assert!(root.join("PDFium/licenses/pdfium.txt").exists());
            assert!(root.join(FILES[1]).exists());
            bail!("首窗启动失败")
        });
        assert!(launched && result.is_err());
        assert!(!root.join(FILES[1]).exists() && !root.join("PDFium/LICENSE").exists());
        assert_eq!(fs::read_to_string(root.join(EXE))?, "old");
        assert_eq!(fs::read_to_string(root.join("settings.toml"))?, "keep");
        Ok(())
    }
}
