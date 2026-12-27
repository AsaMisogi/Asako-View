//! 完整安装包的协调者是当前阅读器在下载区的副本，不是安装目录中的维护助手。
//! Setup 提权、锁定安装根、核对 PE 后才发送 Ready；旧进程完成正常退出后再放行。
//! 因而无需托盘二次退出，UAC 拒绝时也不会丢失仍在运行的旧进程。
use super::*;
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    ffi::{OsStr, OsString},
    os::windows::{
        ffi::OsStringExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr::null_mut,
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError, LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Security::{
            Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE},
        System::Threading::*,
    },
    w,
};

pub(super) fn request(stage: &Path) -> Result<()> {
    start_watcher(stage, "--asakoview-setup-watch")
}

fn event(nonce: &str, suffix: &str) -> Result<OwnedHandle> {
    let name = machine::wide(OsStr::new(&format!(
        "Local\\AsakoView.Update.{nonce}.{suffix}"
    )));
    // 使用其他管理员凭据提权时，默认 DACL 不一定允许该账号打开事件。
    // 只赋予创建者与管理员；随机名被抢占时拒绝复用已存在的对象。
    unsafe {
        let mut sd = null_mut();
        ensure!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w!("D:P(A;;GA;;;OW)(A;;GA;;;BA)"),
                1,
                &mut sd,
                null_mut()
            ) != 0,
            "无法创建升级事件权限"
        );
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let h = CreateEventW(&security, 1, 0, name.as_ptr());
        let status = GetLastError();
        LocalFree(sd);
        ensure!(!h.is_null(), "无法创建升级事件：{status}");
        let h = OwnedHandle::from_raw_handle(h);
        ensure!(status != ERROR_ALREADY_EXISTS, "升级事件已存在");
        Ok(h)
    }
}

fn parent(pid: u32, root: &Path) -> Result<OwnedHandle> {
    unsafe {
        let h = OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        );
        ensure!(!h.is_null(), "无法确认原进程");
        let parent = OwnedHandle::from_raw_handle(h);
        let mut path = vec![0u16; 32768];
        let mut n = path.len() as u32;
        ensure!(
            QueryFullProcessImageNameW(h, 0, path.as_mut_ptr(), &mut n) != 0,
            "无法确认原程序路径"
        );
        let path = PathBuf::from(OsString::from_wide(&path[..n as usize]));
        ensure!(
            path.canonicalize()? == root.join(EXE).canonicalize()?,
            "原程序与登记位置不符"
        );
        Ok(parent)
    }
}

fn code(child: &OwnedHandle) -> Result<u32> {
    let mut code = 0;
    ensure!(
        unsafe { GetExitCodeProcess(child.as_raw_handle(), &mut code) } != 0,
        "无法确认安装器退出状态"
    );
    Ok(code)
}
fn snapshot(root: &Path, m: &ManifestV2) -> Result<Vec<Option<Blob>>> {
    m.targets
        .iter()
        .map(|t| {
            let file = root.join(&t.role);
            if file.try_exists()? {
                Ok(Some(Blob::file(&file)?))
            } else {
                Ok(None)
            }
        })
        .collect()
}
pub(super) fn watch(stage: &Path, pid: u32) -> Result<()> {
    ensure!(
        stage.parent() == Some(downloads()?.as_path()) && plain_dir(stage),
        "更新目录不合法"
    );
    let dir = identity::registration(true)?.context("找不到安装记录")?;
    ensure!(
        installed(&dir) && plain_file(&dir.join(EXE)),
        "安装身份不符"
    );
    let parent = parent(pid, &dir)?;
    let m = staged_v2(stage)?;
    let target = version(&m.version)?;
    ensure!(
        machine::installed_version(&dir.join(EXE))? < target,
        "拒绝覆盖较新版本"
    );
    let old = snapshot(&dir, &m)?;
    let setup = m.full.setup.as_ref().context("缺少安装器")?;
    let folder = stage.join("setup");
    let file = folder.join(&setup.filename);
    ensure!(plain_dir(&folder) && plain_file(&file), "安装器路径异常");
    // UAC 等待期间保持同一只读句柄，拒绝覆盖、删除或重命名安装包及其交付目录。
    let _folder = fs::File::options()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&folder)?;
    let installer = fs::File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&file)?;
    ensure!(Blob::stream(&installer)? == setup.blob, InvalidPackage);
    let mut random = [0u8; 16];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| anyhow::anyhow!("无法创建一次性更新标识"))?;
    let nonce = hex::encode(random);
    let ready = event(&nonce, "Ready")?;
    let go = event(&nonce, "Go")?;
    let mut args = OsString::from(format!(
        "/ASVUPDATE={nonce} /SILENT /SUPPRESSMSGBOXES /NORESTART /RESTARTEXITCODE=23 /DIR=\""
    ));
    args.push(&dir);
    args.push("\"");
    let child = machine::elevate(&file, &dir, &args)?;
    let events = [child.as_raw_handle(), ready.as_raw_handle()];
    match unsafe { WaitForMultipleObjects(2, events.as_ptr(), 0, 120000) } {
        WAIT_OBJECT_0 => match code(&child)? {
            2 | 5 => return Err(ApprovalFailed.into()),
            n => bail!("安装器预检未通过（{n}）"),
        },
        WAIT_TIMEOUT => bail!("安装器未按时就绪"),
        v => ensure!(v == WAIT_OBJECT_0 + 1, "未收到授权回执"),
    }
    signal(1)?;
    ensure!(
        unsafe { WaitForSingleObject(parent.as_raw_handle(), 120000) } == WAIT_OBJECT_0,
        "等待旧程序退出超时"
    );
    ensure!(
        unsafe { SetEvent(go.as_raw_handle()) } != 0,
        "无法通知安装器"
    );
    ensure!(
        unsafe { WaitForSingleObject(child.as_raw_handle(), INFINITE) } == WAIT_OBJECT_0,
        "安装器等待失败"
    );
    let exit = code(&child)?;
    let current = snapshot(&dir, &m)?;
    let mut app = Command::new(dir.join(EXE));
    app.current_dir(&dir);
    if exit != 0 {
        // 取消或 Inno 自身回滚后，仅在旧文件整组一致时恢复启动，不能拉起混合版本。
        if current == old {
            app.spawn()?;
        }
        bail!("安装未完成，退出码 {exit}");
    }
    ensure!(
        installed(&dir)
            && machine::installed_version(&dir.join(EXE))? == target
            && current
                .iter()
                .zip(&m.targets)
                .all(|(got, t)| got.as_ref() == Some(&t.blob)),
        "安装结果与签名清单不符"
    );
    app.env(ACK, stage.file_name().unwrap()).spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn setup_events_are_exclusive() -> Result<()> {
        let nonce = format!("test-{}", std::process::id());
        let ready = event(&nonce, "Ready")?;
        assert!(event(&nonce, "Ready").is_err());
        assert_eq!(
            unsafe { WaitForSingleObject(ready.as_raw_handle(), 0) },
            WAIT_TIMEOUT
        );
        Ok(())
    }
}
