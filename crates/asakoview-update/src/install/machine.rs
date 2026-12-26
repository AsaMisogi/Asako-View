//! 系统安装版的两个角色：watch 以阅读器原权限协调退出、拉起新版；apply 经
//! Windows 授权，只在自己所在的安装目录写入两份验签文件。高权限进程从不启动
//! 阅读器，也不加载插件、运行下载的脚本或接受命令行指定的安装目标。
use super::*;
use std::{
    io::Read,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    process::Stdio,
    ptr::null_mut,
};
use windows_sys::{
    Win32::{
        Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
        Storage::FileSystem::*,
        System::Threading::{GetExitCodeProcess, WaitForSingleObject},
        UI::Shell::*,
    },
    w,
};

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

fn name(stage: &Path) -> Result<&str> {
    stage
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| stage_name(s))
        .context("无效的更新任务标识")
}

pub(super) fn request(dir: &Path, stage: &Path) -> Result<()> {
    ensure!(
        stage.parent() == Some(downloads()?.as_path()),
        "更新来源目录错误"
    );
    name(stage)?;
    staged_manifest(stage)?;
    ensure!(
        !stage.join("started").try_exists()? && !stage.join("launch-failed").try_exists()?,
        "此更新任务已执行"
    );
    let mut watcher = Command::new(dir.join(MAINTENANCE))
        .args(["--watch", &std::process::id().to_string()])
        .arg(stage)
        .current_dir(dir)
        .stdout(Stdio::piped())
        .spawn()?;
    // 此处不能提前退出：用户可能在 UAC 选择「否」，或安装目录被另一个更新占用。
    let mut allowed = [0u8; 1];
    let mut pipe = watcher.stdout.take().context("无法接收更新回执")?;
    if pipe.read_exact(&mut allowed).is_err() || allowed != [1] {
        let _ = watcher.wait();
        return Err(super::ApprovalFailed.into());
    }
    Ok(())
}

pub fn maintenance() -> Result<()> {
    let dir = root()?;
    ensure!(
        installed(&dir) && env::current_exe()? == dir.join(MAINTENANCE),
        "非正式更新助手"
    );
    let mut args = env::args_os().skip(1);
    let mode = args.next().context("缺少更新操作")?;
    let pid = args
        .next()
        .and_then(|s| s.to_str()?.parse::<u32>().ok())
        .filter(|n| *n != 0)
        .context("缺少阅读器进程号")?;
    let source = PathBuf::from(args.next().context("缺少更新文件")?);
    ensure!(
        args.next().is_none()
            && source.is_absolute()
            && matches!(source.components().next(), Some(std::path::Component::Prefix(p))
            if matches!(p.kind(), std::path::Prefix::Disk(_)))
            && source
                .parent()
                .is_some_and(|p| p.ends_with("AsakoView/updates"))
            && !source.as_os_str().encode_wide().any(|c| c == b'"' as u16),
        "无效的本地更新路径"
    );
    let private = dir.join(name(&source)?);
    if mode == "--watch" {
        ensure!(
            source.parent() == Some(downloads()?.as_path()),
            "更新用户不匹配"
        );
        watch(&dir, &source, &private, pid)
    } else if mode == "--apply" {
        apply_verified(&dir, &source, &private, pid)
    } else {
        bail!("未知更新操作")
    }
}

fn authorize(dir: &Path, source: &Path, pid: u32) -> Result<OwnedHandle> {
    let file = wide(dir.join(MAINTENANCE).as_os_str());
    let cwd = wide(dir.as_os_str());
    let mut args = std::ffi::OsString::from(format!("--apply {pid} \""));
    args.push(source);
    args.push("\"");
    let params = wide(&args);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: file.as_ptr(),
        lpParameters: params.as_ptr(),
        lpDirectory: cwd.as_ptr(),
        ..Default::default()
    };
    // 仅启动已安装的固定助手。使用进程句柄判断授权、预检、回滚是否结束。
    unsafe {
        if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        Ok(OwnedHandle::from_raw_handle(info.hProcess))
    }
}

fn watch(dir: &Path, source: &Path, private: &Path, pid: u32) -> Result<()> {
    ensure!(!private.try_exists()?, "此更新任务已执行");
    let child = authorize(dir, source, pid)?;
    let mut ready = false;
    let mut next = None;
    let mut failed = false;
    let started = source.join("started");
    let launch = || {
        Command::new(dir.join(EXE))
            .current_dir(dir)
            .env(ACK, source.file_name().unwrap())
            .spawn()
    };
    loop {
        // 管理员只写受保护目录；原用户只写自己的下载目录。即使用户目录被篡改，
        // 其中的回执也只能影响是否回滚，不能指定管理员写入的路径或内容。
        let status = unsafe { WaitForSingleObject(child.as_raw_handle(), 100) };
        if status == WAIT_OBJECT_0 {
            let mut exit = 1;
            unsafe {
                GetExitCodeProcess(child.as_raw_handle(), &mut exit);
            }
            if exit != 0 && ready && (next.is_none() || failed) {
                Command::new(dir.join(EXE)).current_dir(dir).spawn()?;
            }
            ensure!(exit == 0, "系统更新未完成");
            return Ok(());
        }
        ensure!(status == WAIT_TIMEOUT, "无法等待安装助手");
        if !ready && private.join("ready").is_file() {
            io::stdout().write_all(&[1])?;
            io::stdout().flush()?;
            ready = true;
        }
        if ready && !failed && !started.is_file() && private.join("launch").is_file() {
            if next.is_none() {
                next = launch().ok();
            }
            failed = match &mut next {
                None => true,
                Some(p) => p.try_wait()?.is_some() && !started.is_file(),
            };
            if failed {
                fs::File::create_new(source.join("launch-failed"))?;
            }
        }
    }
}

/// 助手在系统安装时写入，后续增量只替换主程序及 PDFium。因此还需比较已安装
/// 主程序的真实版本，不能只拿助手编译时的版本号防止旧包回放。
fn installed_version(path: &Path) -> Result<semver::Version> {
    let path = wide(path.as_os_str());
    unsafe {
        let n = GetFileVersionInfoSizeW(path.as_ptr(), null_mut());
        ensure!(n > 0, "缺少已安装版本信息");
        let mut data = vec![0u32; (n as usize).div_ceil(4)];
        ensure!(
            GetFileVersionInfoW(path.as_ptr(), 0, n, data.as_mut_ptr().cast()) != 0,
            "无法读取版本"
        );
        let mut value = null_mut();
        let mut len = 0;
        ensure!(
            VerQueryValueW(data.as_ptr().cast(), w!("\\"), &mut value, &mut len) != 0
                && !value.is_null()
                && len as usize >= size_of::<VS_FIXEDFILEINFO>(),
            "版本资源不完整"
        );
        let v = value.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        ensure!(v.dwSignature == 0xfeef04bd, "错误的版本资源");
        Ok(semver::Version::new(
            (v.dwFileVersionMS >> 16).into(),
            (v.dwFileVersionMS & 0xffff).into(),
            (v.dwFileVersionLS >> 16).into(),
        ))
    }
}

fn apply_verified(dir: &Path, source: &Path, private: &Path, pid: u32) -> Result<()> {
    let m = staged_manifest(source)?;
    let current = installed_version(&dir.join(EXE))?;
    ensure!(version(&m.version)? > current, "目标版本过旧");
    // 预检完成后才占用本次任务名。只允许新建，避免使用旧目录中的文件或链接。
    let files = FILES
        .iter()
        .zip(&m.files)
        .map(|(name, blob)| read_file(&source.join(NEW), name, blob))
        .collect::<Result<Vec<_>>>()?;
    fs::create_dir(private)?;
    let result = (|| -> Result<()> {
        let target = private.join(NEW);
        fs::create_dir(&target)?;
        for (name, data) in FILES.iter().zip(files) {
            fs::File::create_new(target.join(name))?.write_all(&data)?;
        }
        fs::File::create_new(private.join("ready"))?;
        wait_parent(pid)?;
        // 不允许两个用户同时安装。锁文件的所有权只在切换这一步持有，进程
        // 异常结束后系统会释放锁；再次检查版本，避免覆盖先完成的另一个更新。
        let lock = fs::File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(dir.join(".asakoview-install.lock"))?;
        lock.try_lock()?;
        ensure!(
            installed_version(&dir.join(EXE))? == current,
            "当前版本已改变"
        );
        let mut timed_out = false;
        replace(dir, private, &m, || {
            // 不接受启动前已存在的回执。原用户只写下载区，完成标记由助手自己写入私有目录。
            ensure!(!source.join("started").try_exists()?, "更新回执已过期");
            fs::File::create_new(private.join("launch"))?;
            let start = Instant::now();
            loop {
                ensure!(!source.join("launch-failed").try_exists()?, "新版启动失败");
                if plain_file(&source.join("started")) {
                    return Ok(());
                }
                if start.elapsed() > Duration::from_secs(60) {
                    // 没有回执不代表程序没有运行，沿用便携版的恢复策略。
                    timed_out = true;
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        })?;
        ensure!(!timed_out, "等待新版启动回执超时，已保留 previous");
        // 仍在独占安装锁内。清理失败不能把已经成功启动的新版误报为更新失败。
        if let Err(e) = finish_install(dir, private) {
            eprintln!("无法清理已完成的维护目录：{e:#}");
        }
        Ok(())
    })();
    if let Err(err) = &result
        && let Ok(mut f) = fs::File::create_new(private.join("update-error.txt"))
    {
        let _ = writeln!(f, "{err:#}");
    }
    result
}

const COMPLETE: &str = "maintenance-complete";

/// 只保留本轮 previous。旧助手没有写过完成标记的任务无法证明成功，宁可保留，
/// 不能根据年龄、用户下载区的 started 或目录名前缀推断可以删除。
fn finish_install(dir: &Path, current: &Path) -> Result<()> {
    ensure!(plain_dir(dir) && current.parent() == Some(dir) && plain_dir(current));
    let task = name(current)?;
    let mut marker = fs::File::create_new(current.join(COMPLETE))?;
    marker.write_all(task.as_bytes())?;
    marker.sync_all()?;
    for entry in fs::read_dir(dir)?.flatten() {
        let stage = entry.path();
        if stage != current && name(&stage).is_ok() && plain_dir(&stage) {
            // 一个历史目录被锁住或不属于我们，不妨碍其他已完成任务收尾。
            let _ = remove_finished(&stage);
        }
    }
    Ok(())
}

/// 高权限清理只碰助手写出的固定结构。先核对整棵两层目录，再逐个删除白名单文件；
/// 任意未知项（含失败标记、临时锁）、目录联接或符号链接都让整个任务原样保留。
fn remove_finished(stage: &Path) -> Result<()> {
    let task = name(stage)?;
    let marker = stage.join(COMPLETE);
    ensure!(plain_file(&marker));
    let mut guard = fs::File::options().read(true).write(true).open(&marker)?;
    guard.try_lock()?;
    ensure!(guard.metadata()?.len() == task.len() as u64);
    let mut owner = String::new();
    guard.read_to_string(&mut owner)?;
    ensure!(owner == task);
    for entry in fs::read_dir(stage)? {
        let entry = entry?;
        let file = entry.file_name();
        match file.to_str() {
            Some("ready" | "launch" | COMPLETE) => ensure!(plain_file(&entry.path())),
            Some(NEW | BACKUP) => ensure!(plain_dir(&entry.path())),
            _ => bail!("非维护助手文件"),
        }
    }
    for file in ["ready", "launch"] {
        ensure!(plain_file(&stage.join(file)));
    }
    let mut files = Vec::new();
    for folder in [NEW, BACKUP] {
        let path = stage.join(folder);
        ensure!(plain_dir(&path));
        for entry in fs::read_dir(&path)? {
            let entry = entry?;
            ensure!(
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|n| FILES.contains(&n))
                    && plain_file(&entry.path())
            );
            files.push(entry.path());
        }
    }
    ensure!(
        FILES
            .iter()
            .all(|n| plain_file(&stage.join(BACKUP).join(n)))
    );
    for path in files {
        fs::remove_file(path)?;
    }
    for folder in [NEW, BACKUP] {
        fs::remove_dir(stage.join(folder))?;
    }
    for file in ["ready", "launch"] {
        fs::remove_file(stage.join(file))?;
    }
    fs::remove_file(marker)?;
    drop(guard);
    fs::remove_dir(stage)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(root: &Path, id: &str) -> Result<PathBuf> {
        let path = root.join(format!(".asakoview-update-{id}"));
        fs::create_dir_all(path.join(NEW))?;
        fs::create_dir(path.join(BACKUP))?;
        for n in FILES {
            fs::write(path.join(BACKUP).join(n), "old")?;
        }
        for n in ["ready", "launch"] {
            fs::File::create_new(path.join(n))?;
        }
        Ok(path)
    }

    #[test]
    fn consecutive_receipts_clean_only_owned_inactive_history() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let first = stage(root, "first")?;
        finish_install(root, &first)?;
        assert!(first.join(BACKUP).is_dir());
        let waiting = stage(root, "waiting")?;
        let failed = stage(root, "failed")?;
        let busy = stage(root, "busy")?;
        let foreign = stage(root, "foreign")?;
        let extra = stage(root, "extra")?;
        for path in [&failed, &busy, &extra] {
            fs::write(path.join(COMPLETE), name(path)?)?;
        }
        fs::write(foreign.join(COMPLETE), name(&first)?)?;
        fs::write(failed.join("update-error.txt"), "rollback")?;
        fs::write(extra.join(NEW).join("user.txt"), "keep")?;
        let locked = fs::File::options().write(true).open(busy.join(COMPLETE))?;
        locked.try_lock()?;
        let second = stage(root, "second")?;
        finish_install(root, &second)?;
        assert!(!first.exists());
        for path in [&waiting, &failed, &busy, &foreign, &extra, &second] {
            assert!(path.join(BACKUP).join(EXE).is_file(), "{}", path.display());
        }
        drop(locked);
        remove_finished(&busy)?;
        assert!(!busy.exists());
        Ok(())
    }

    #[test]
    fn maintenance_rejects_wrong_types_and_links() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let bad = stage(root, "wrongtype")?;
        fs::write(bad.join(COMPLETE), name(&bad)?)?;
        fs::remove_dir(bad.join(NEW))?;
        fs::write(bad.join(NEW), "not a directory")?;
        let unrelated = root.join(".asakoview-update-notfolder");
        fs::write(&unrelated, "keep")?;
        let link = root.join(".asakoview-update-symlink");
        let target = stage(root, "outside")?;
        fs::write(target.join(COMPLETE), name(&link)?)?;
        // 普通 Windows 账户不一定有创建符号链接的权限；有权限时还验证不会跟随链接。
        if std::os::windows::fs::symlink_dir(&target, &link).is_ok() {
            assert!(!plain_dir(&link));
        }
        let current = stage(root, "current")?;
        finish_install(root, &current)?;
        assert!(bad.join(BACKUP).join(EXE).is_file());
        assert!(target.join(BACKUP).join(EXE).is_file());
        assert_eq!(fs::read_to_string(unrelated)?, "keep");
        Ok(())
    }
}
