//! 开机启动只有一个系统真值：HKCU Run 下的 AsakoView。加载时只读，
//! 只在用户点击开关后写；先提交系统，再更新内存，失败不需要反向写第二次。
use super::*;
use std::{
    io,
    os::windows::ffi::OsStrExt,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::*,
    },
    w,
};
const RUN: *const u16 = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: *const u16 = w!("AsakoView");

fn command(exe: &Path, minimized: bool) -> Vec<u16> {
    // 始终为 exe 单独加引号；不用有损 UTF-8 转换，REG_SZ 的长度包含末尾宽 NUL。
    let suffix = if minimized {
        "\" --minimized\0"
    } else {
        "\"\0"
    };
    std::iter::once(b'"' as u16)
        .chain(exe.as_os_str().encode_wide())
        .chain(suffix.encode_utf16())
        .collect()
}

fn status(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}
pub fn read(c: &mut AppConfig) -> io::Result<()> {
    let mut bytes = 0;
    // SAFETY: 两次调用分别查询大小、填入对齐的 UTF-16 缓冲区。两次之间若值变大，
    // 系统返回 ERROR_MORE_DATA，保持原设置并报告，不能拿截断命令推断启动参数。
    unsafe {
        let rc = RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            NAME,
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &mut bytes,
        );
        if rc == ERROR_FILE_NOT_FOUND {
            c.autostart = false;
            return Ok(());
        }
        status(rc)?;
        let mut data = vec![0u16; (bytes as usize).div_ceil(2)];
        status(RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            NAME,
            RRF_RT_REG_SZ,
            null_mut(),
            data.as_mut_ptr().cast(),
            &mut bytes,
        ))?;
        let value = String::from_utf16_lossy(&data[..bytes as usize / 2]);
        let value = value.trim_end_matches('\0').trim();
        c.autostart = !value.is_empty();
        if c.autostart {
            c.autostart_minimized = value.split_whitespace().next_back() == Some("--minimized");
        }
    }
    Ok(())
}

pub fn remove() -> io::Result<()> {
    write(None)
}

fn write(value: Option<&[u16]>) -> io::Result<()> {
    let mut key = null_mut();
    // SAFETY: 只申请当前用户本键的 KEY_SET_VALUE；关掉开关只删自己的值，绝不删键。
    unsafe {
        let rc = if value.is_some() {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                RUN,
                0,
                null(),
                0,
                KEY_SET_VALUE,
                null(),
                &mut key,
                null_mut(),
            )
        } else {
            RegOpenKeyExW(HKEY_CURRENT_USER, RUN, 0, KEY_SET_VALUE, &mut key)
        };
        if value.is_none() && rc == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        status(rc)?;
        let rc = if let Some(data) = value {
            RegSetValueExW(
                key,
                NAME,
                0,
                REG_SZ,
                data.as_ptr().cast(),
                size_of_val(data) as u32,
            )
        } else {
            RegDeleteValueW(key, NAME)
        };
        RegCloseKey(key);
        if value.is_none() && rc == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        status(rc)
    }
}

fn commit(
    c: &mut AppConfig,
    enabled: bool,
    minimized: bool,
    store: impl FnOnce(Option<&[u16]>) -> io::Result<()>,
) -> io::Result<()> {
    let value = if enabled {
        Some(command(&std::env::current_exe()?, minimized))
    } else {
        None
    };
    store(value.as_deref())?;
    c.autostart = enabled;
    c.autostart_minimized = minimized;
    Ok(())
}
pub fn change(a: &mut AppState, enabled: bool, minimized: bool) -> io::Result<()> {
    if a.test || cfg!(test) {
        return Err(io::Error::other(tr("隔离模式禁止修改开机启动项")));
    }
    commit(&mut a.config, enabled, minimized, write)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_path_and_switch_are_separate() {
        let p = Path::new(r"E:\读 书\AsakoView\asako-view.exe");
        for (mini, suffix) in [(false, ""), (true, " --minimized")] {
            assert_eq!(
                String::from_utf16(&command(p, mini)).unwrap(),
                format!("\"{}\"{suffix}\0", p.display())
            );
        }
    }
    #[test]
    fn injected_store_and_rollback() -> io::Result<()> {
        let mut c = AppConfig::default();
        commit(&mut c, true, true, |data| {
            assert!(
                String::from_utf16(data.unwrap())
                    .unwrap()
                    .ends_with(" --minimized\0")
            );
            Ok(())
        })?;
        for (enabled, mini) in [(true, false), (false, true)] {
            assert!(
                commit(&mut c, enabled, mini, |_| Err(
                    io::ErrorKind::PermissionDenied.into()
                ))
                .is_err()
            );
            assert!(c.autostart && c.autostart_minimized);
        }
        commit(&mut c, false, true, |data| {
            assert!(data.is_none());
            Ok(())
        })?;
        assert!(!c.autostart);
        assert!(change(&mut AppState::new(true), true, true).is_err());
        Ok(())
    }
}
