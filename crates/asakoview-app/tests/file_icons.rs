#![cfg(windows)]
//! 从真正链接好的阅读器取图，而非只检查 ICO 原稿。ID 与已注册的 DefaultIcon 一致，
//! 即使将来重排了资源，已安装用户也应能找到对应图标。
use std::{ffi::OsStr, os::windows::ffi::OsStrExt, ptr::null_mut};
use windows_sys::Win32::UI::{Shell::ExtractIconExW, WindowsAndMessaging::DestroyIcon};

#[test]
fn shell_extracts_main_and_file_icons() {
    let path: Vec<_> = OsStr::new(env!("CARGO_BIN_EXE_asako-view"))
        .encode_wide()
        .chain(Some(0))
        .collect();
    for index in std::iter::once(0).chain(-109..=-101) {
        let mut large = null_mut();
        let mut small = null_mut();
        // SAFETY: 传入带终止符的 EXE 路径，每次只取一对系统大小图标，调用方负责销毁。
        unsafe {
            ExtractIconExW(path.as_ptr(), index, &mut large, &mut small, 1);
            for icon in [large, small] {
                assert!(!icon.is_null(), "无法提取图标 {index}");
                DestroyIcon(icon);
            }
        }
    }
}
