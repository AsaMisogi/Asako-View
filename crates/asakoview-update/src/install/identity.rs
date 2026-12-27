//! 身份由实际运行位置与 Inno 卸载项共同决定。助手是可用能力，缺 DLL 或助手不抹掉安装身份。
use super::*;
use crate::v2::{HelperKind, InstallKind};
#[cfg(windows)]
pub(super) fn registration(machine: bool) -> io::Result<Option<PathBuf>> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, ptr::null_mut};
    use windows_sys::{
        Win32::{
            Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND},
            System::Registry::*,
        },
        w,
    };
    // 仅 QA 专用构建把“已注册目录”固定为编译时随机沙箱，绝不改写真实卸载项。
    #[cfg(feature = "update-fixture")]
    if let Some(path) = option_env!("ASAKOVIEW_QA_ROOT") {
        return Ok(machine.then(|| PathBuf::from(path)));
    }
    let mut data = vec![0u16; 32768];
    let mut bytes = (data.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            if machine {
                HKEY_LOCAL_MACHINE
            } else {
                HKEY_CURRENT_USER
            },
            w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\AsakoView_is1"),
            w!("InstallLocation"),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            null_mut(),
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    match status {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
        0 => {
            let path = PathBuf::from(OsString::from_wide(
                &data[..data.iter().position(|n| *n == 0).unwrap_or(data.len())],
            ));
            if !path.is_absolute() {
                return Err(io::Error::other("安装登记无效"));
            }
            Ok(Some(path))
        }
        _ => Err(io::Error::from_raw_os_error(status as i32)),
    }
}
#[cfg(not(windows))]
fn registration(_: bool) -> io::Result<Option<PathBuf>> {
    Ok(None)
}

fn same_root(dir: &Path, registered: Option<&Path>) -> bool {
    let Some(path) = registered else {
        return false;
    };
    plain_dir(path)
        && fs::canonicalize(path)
            .ok()
            .zip(fs::canonicalize(dir).ok())
            .is_some_and(|(a, b)| a == b)
}
pub(super) fn installed(dir: &Path) -> bool {
    SIGNED && plain_dir(dir) && registration(true).is_ok_and(|r| same_root(dir, r.as_deref()))
}
fn identify(
    dir: &Path,
    exe: &Path,
    signed: bool,
    system: Option<&Path>,
    user: Option<&Path>,
    writable: impl FnOnce() -> bool,
) -> InstallKind {
    use InstallKind::*;
    if !signed
        || exe != dir.join(EXE)
        || !plain_dir(dir)
        || !plain_file(exe)
        || dir.join("Cargo.toml").exists()
        || dir.parent().is_some_and(|p| {
            p.ends_with("target") && p.parent().is_some_and(|x| x.join("Cargo.toml").exists())
        })
    {
        return ManualOnly;
    }
    #[cfg(windows)]
    if !matches!(dir.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)))
    {
        return ManualOnly;
    }
    if same_root(dir, user) {
        return ManualOnly;
    }
    if same_root(dir, system) {
        return Installed;
    }
    if dir.join("unins000.exe").exists() || !writable() {
        return ManualOnly;
    }
    PortableWritable
}
pub fn install_kind() -> InstallKind {
    let (Ok(dir), Ok(exe), Ok(system), Ok(user)) = (
        root(),
        env::current_exe(),
        registration(true),
        registration(false),
    ) else {
        return InstallKind::ManualOnly;
    };
    identify(
        &dir,
        &exe,
        SIGNED && cfg!(all(windows, target_arch = "x86_64")),
        system.as_deref(),
        user.as_deref(),
        || {
            // 不能拿只读属性代替 ACL；实际创建同卷临时项，再确认能删除。
            tempfile::NamedTempFile::new_in(&dir)
                .and_then(|f| f.close())
                .is_ok()
        },
    )
}
pub(crate) fn helper(dir: &Path) -> HelperKind {
    #[cfg(windows)]
    {
        let file = dir.join(MAINTENANCE);
        if plain_file(&file)
            && let Ok(v) = machine::installed_version(&file)
        {
            #[cfg(feature = "update-fixture")]
            if option_env!("ASAKOVIEW_QA_ROOT").is_some() {
                return HelperKind::V2;
            }
            return if v >= semver::Version::new(1, 4, 0) {
                HelperKind::V2
            } else {
                HelperKind::Legacy
            };
        }
    }
    HelperKind::Unavailable
}
#[cfg(test)]
mod tests {
    use super::*;
    use InstallKind::*;
    #[test]
    fn real_installation_and_writability_are_independent() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let exe = root.join(EXE);
        fs::write(&exe, "app")?;
        let detect = |system: Option<&Path>, user: Option<&Path>, write| {
            identify(root, &exe, true, system, user, || write)
        };
        assert_eq!(detect(Some(root), None, false), Installed);
        assert_eq!(detect(None, Some(root), true), ManualOnly);
        assert_eq!(detect(None, None, false), ManualOnly);
        fs::write(root.join(MAINTENANCE), "copied helper")?;
        assert_eq!(detect(None, None, true), PortableWritable);
        assert_eq!(
            identify(root, &exe, false, Some(root), None, || true),
            ManualOnly
        );
        Ok(())
    }
}
