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

pub const NEW: &str = "new";
const BACKUP: &str = "previous";
const HELPER: &str = "apply.exe";
const ARG: &str = "--asakoview-update-helper";
const ACK: &str = "ASAKOVIEW_UPDATE_RECEIPT";
#[cfg(windows)]
pub(crate) mod machine;
pub(crate) const MAINTENANCE: &str = "asakoview-maintenance.exe";

/// 只有安装包部署此文件。便携版仍在自身目录内更新，不需要管理员权限。
pub(crate) fn installed(dir: &Path) -> bool {
    cfg!(windows)
        && SIGNED
        && fs::symlink_metadata(dir.join(MAINTENANCE)).is_ok_and(|m| m.is_file())
}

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
    SIGNED
        && cfg!(all(windows, target_arch = "x86_64"))
        && env::current_exe().is_ok_and(|p| p == dir.join(EXE))
        && !dir.join("Cargo.toml").exists()
        && !dir.parent().is_some_and(|p| p.ends_with("target"))
        && FILES
            .iter()
            .all(|f| fs::symlink_metadata(dir.join(f)).is_ok_and(|m| m.is_file()))
}

/// 预检或 Windows 授权被拒绝时，错误由前端按界面语言展示，不能退出旧进程。
#[derive(Debug)]
pub struct ApprovalFailed;
impl std::fmt::Display for ApprovalFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("未获更新授权或安装文件验证失败，阅读器保持打开")
    }
}
impl std::error::Error for ApprovalFailed {}

#[derive(Debug, Clone)]
pub struct Ready {
    pub path: PathBuf,
    pub can_install: bool,
}

impl Ready {
    /// 目录可能仍在，但用户已经移走其中一个文件。这里只检查重试所需文件；
    /// 真正安装仍须重新验签和核对清单，不能用存在性检查替代。
    pub fn is_present(&self) -> bool {
        let Some(stage) = self.path.parent() else {
            return false;
        };
        plain_dir(stage)
            && plain_dir(&self.path)
            && FILES.iter().all(|file| plain_file(&self.path.join(file)))
            && (!self.can_install || plain_file(&stage.join(MANIFEST)))
    }

    /// 在所有未保存检查通过后调用。返回成功才允许旧进程退出。
    pub fn restart(&self) -> Result<()> {
        let root = root()?;
        let stage = self.path.parent().context("缺少更新目录")?;
        ensure!(
            self.can_install && replaceable(&root),
            "仅正式版支持原位更新"
        );
        #[cfg(windows)]
        if installed(&root) {
            return machine::request(&root, stage);
        }
        ensure!(
            stage.parent() == Some(&root)
                && stage.join(NEW) == self.path
                && fs::symlink_metadata(stage)?.is_dir()
                && stage
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(stage_name),
            "无效更新目录"
        );
        // 用户可以先打开目录查看文件。若其间清单、文件或目录被移动，旧进程仍可继续使用。
        let m = staged_manifest(stage)?;
        for (name, blob) in FILES.iter().zip(m.files) {
            let file = fs::symlink_metadata(self.path.join(name))?;
            ensure!(
                file.is_file() && file.len() == blob.size,
                "下载文件已变化，请重新下载"
            );
        }
        let helper = stage.join(HELPER);
        let mut temp = tempfile::NamedTempFile::new_in(stage)?;
        io::copy(&mut fs::File::open(env::current_exe()?)?, &mut temp)?;
        temp.persist_noclobber(&helper)
            .context("无法准备本地更新助手")?;
        Command::new(&helper)
            .arg(ARG)
            .arg(std::process::id().to_string())
            .current_dir(stage)
            .spawn()
            .inspect_err(|_| {
                let _ = fs::remove_file(&helper);
            })
            .context("无法启动更新助手")?;
        Ok(())
    }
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
fn plain_dir(path: &Path) -> bool {
    plain_metadata(path).is_some_and(|m| m.is_dir())
}
fn plain_file(path: &Path) -> bool {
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
    if args.next().as_deref() != Some(std::ffi::OsStr::new(ARG)) {
        return Ok(false);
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
    use std::io::Read;
    let file = fs::File::open(stage.join(MANIFEST))?;
    let mut bytes = Vec::new();
    file.take(64 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 64 * 1024, "更新清单异常");
    let m = manifest(&bytes, Some(key))?;
    ensure!(version(&m.version)? > version(VERSION)?, "目标版本过旧");
    ensure!(
        fs::symlink_metadata(stage.join(NEW))?.is_dir(),
        "待更新目录已变化"
    );
    Ok(m)
}

fn apply(stage: &Path, pid: u32) -> Result<()> {
    let dir = stage.parent().context("更新目录不可用")?;
    wait_parent(pid)?;
    // 同时下载多份更新时，后执行的旧版助手不能覆盖刚装好的版本。
    let old = Blob::read(&fs::read(stage.join(HELPER))?);
    read_file(dir, EXE, &old).context("当前的客户端已变化，请重新检查更新")?;
    let m = staged_manifest(stage).and_then(|m| {
        for (name, blob) in FILES.iter().zip(&m.files) {
            read_file(&stage.join(NEW), name, blob)?;
        }
        Ok(m)
    });
    let mut timed_out = false;
    let result = m.and_then(|m| {
        replace(dir, stage, &m, || {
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
        })
    });
    if timed_out {
        bail!("等待新版启动回执超时，未干预进程，已保留 previous");
    }
    if let Err(e) = result {
        if dir.join(EXE).is_file() && read_file(dir, EXE, &old).is_ok() {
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

/// 每个文件通过同盘 rename 原子替换。两文件不是一次文件系统事务：先备齐两份，
/// DLL 成功后再换入口，失败只恢复已经替换过的文件，断电时仍有独立备份可用。
fn replace(
    dir: &Path,
    stage: &Path,
    m: &Manifest,
    launch: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let backup = stage.join(BACKUP);
    fs::create_dir(&backup)?;
    let mut changed = Vec::new();
    for (name, target) in FILES.iter().zip(&m.files).rev() {
        let old = dir.join(name);
        ensure!(
            fs::symlink_metadata(&old)?.is_file(),
            "旧程序文件类型不正确"
        );
        let copy = backup.join(name);
        fs::copy(&old, &copy)?;
        if read_file(&backup, name, target).is_err() {
            changed.push(name);
        }
    }
    let mut done = Vec::new();
    let result = (|| {
        for name in changed {
            rename_retry(&stage.join(NEW).join(name), &dir.join(name))?;
            done.push(name);
        }
        launch()
    })();
    if result.is_err() {
        for name in done.into_iter().rev() {
            let recovery = stage.join(name);
            fs::copy(backup.join(name), &recovery)?;
            rename_retry(&recovery, &dir.join(name)).context("请用 previous 中的文件恢复旧版")?;
        }
    }
    result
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
            let result = replace(root, &stage, &m, || {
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
}
