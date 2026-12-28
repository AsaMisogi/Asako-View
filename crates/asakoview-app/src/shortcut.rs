//! gpui_platform_windows 0.3.0 在 translate_accelerator 中先用 MapVirtualKeyW
//! 为 WM_KEYDOWN 求键名；普通 VK_OEM_COMMA 是 ","，但输入法代处理的
//! VK_PROCESSKEY 可能根本没有可映射字符。不能只在字符串表里增加别名。
//! 只在阅读窗口前台监听原始键盘消息，不注册系统热键、不设全局钩子、不屏蔽 IME。
use super::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{
        Input::{Ime::ImmGetVirtualKey, KeyboardAndMouse::*, *},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};
// GPUI、原始输入、IME_KEYDOWN 共用一次物理按下的闩锁。同步认领再异步派发，
// 不是按毫秒防抖：松手后立即再按仍应响应，长按重复包则不会反复翻转。
thread_local! {static AXIS_DOWN:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};}
pub fn claim_axis() -> bool {
    !AXIS_DOWN.replace(true)
}
pub fn release_axis() {
    AXIS_DOWN.set(false);
}
enum Event {
    Comma(bool),
    CaptureLost,
}
type Signal = async_channel::Sender<Event>;
fn comma(vk: u16, ime: u16, scan: u16, ctrl: bool, other: bool) -> bool {
    ctrl && !other
        && (vk == VK_OEM_COMMA
            || (vk == VK_PROCESSKEY
                && (ime == VK_OEM_COMMA || ((ime == 0 || ime == VK_PROCESSKEY) && scan == 0x33))))
}
fn pressed(vk: u16) -> bool {
    unsafe { GetKeyState(vk as i32) < 0 }
}
fn shortcut(hwnd: HWND, vk: u16, scan: u16) -> bool {
    let ime = if vk == VK_PROCESSKEY {
        unsafe { ImmGetVirtualKey(hwnd) as u16 }
    } else {
        0
    };
    comma(
        vk,
        ime,
        scan,
        pressed(VK_CONTROL),
        [VK_MENU, VK_LWIN, VK_RWIN].into_iter().any(pressed),
    )
}
unsafe extern "system" fn dispatch(
    hwnd: HWND,
    msg: u32,
    wp: usize,
    lp: isize,
    id: usize,
    data: usize,
) -> isize {
    // SAFETY: SetWindowSubclass 在创建 HWND 的线程安装，只有 WM_NCDESTROY 释放其通道。
    unsafe {
        if msg == WM_NCDESTROY {
            RemoveWindowSubclass(hwnd, Some(dispatch), id);
            drop(Box::from_raw(data as *mut Signal));
        } else if msg == WM_CANCELMODE || (msg == WM_CAPTURECHANGED && pressed(VK_LBUTTON)) {
            // 正常抬键也会 ReleaseCapture；只转发按住左键时被其他窗口抢走的捕获。
            let _ = (&*(data as *const Signal)).try_send(Event::CaptureLost);
        } else if msg == WM_KILLFOCUS
            || matches!(msg, WM_KEYUP | WM_IME_KEYUP)
                && ((wp as u16) == VK_OEM_COMMA || ((lp >> 16) & 255) == 0x33)
        {
            release_axis();
        } else if GetFocus() == hwnd {
            let matched = match msg {
                WM_INPUT if wp == RIM_INPUT as usize => {
                    let mut raw = RAWINPUT::default();
                    let mut n = size_of::<RAWINPUT>() as u32;
                    let got = GetRawInputData(
                        lp as _,
                        RID_INPUT,
                        std::ptr::from_mut(&mut raw).cast(),
                        &mut n,
                        size_of::<RAWINPUTHEADER>() as u32,
                    );
                    if got != u32::MAX && raw.header.dwType == RIM_TYPEKEYBOARD {
                        let key = raw.data.keyboard;
                        if key.Message == WM_KEYUP && key.MakeCode == 0x33 {
                            release_axis();
                        }
                        key.Message == WM_KEYDOWN && shortcut(hwnd, key.VKey, key.MakeCode)
                    } else {
                        false
                    }
                }
                // Unicode 注入可能只有 VK_PACKET → WM_CHAR，GPUI 对 VK_PACKET 不生成 KeyDown。
                WM_CHAR if matches!(wp, 0x2c | 0xff0c) => shortcut(hwnd, VK_OEM_COMMA, 0),
                WM_KEYDOWN | WM_IME_KEYDOWN if lp & (1 << 30) == 0 => {
                    shortcut(hwnd, wp as u16, ((lp >> 16) & 255) as u16)
                }
                _ => false,
            };
            if matched {
                let tx = &*(data as *const Signal);
                if claim_axis() {
                    let _ = tx.try_send(Event::Comma(pressed(VK_SHIFT)));
                }
                if msg == WM_CHAR {
                    return 0;
                }
            }
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}
pub fn install(w: &Window, cx: &Context<WorkspaceWindow>) {
    let Ok(handle) = HasWindowHandle::window_handle(w) else {
        return;
    };
    let RawWindowHandle::Win32(win) = handle.as_raw() else {
        return;
    };
    let hwnd = win.hwnd.get() as HWND;
    let (tx, rx) = async_channel::bounded::<Event>(2);
    let data = Box::into_raw(Box::new(tx));
    // hwndTarget 为空且没有 INPUTSINK：系统只投递给拥有焦点的本进程窗口。
    let device = RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: 6,
        ..Default::default()
    };
    unsafe {
        if SetWindowSubclass(hwnd, Some(dispatch), 1, data as usize) == 0 {
            drop(Box::from_raw(data));
            eprintln!("无法安装窗口快捷键桥：{}", std::io::Error::last_os_error());
            return;
        }
        if RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32) == 0 {
            eprintln!("无法接收前台键盘消息：{}", std::io::Error::last_os_error());
        }
    }
    // 避免在 WndProc 重入 GPUI；同一按键从 GPUI 和 WM_INPUT 同时到达也只能打开，不能再关一次。
    cx.spawn_in(w, async move |this, cx| {
        while let Ok(event) = rx.recv().await {
            if this
                .update_in(cx, |this, w, cx| match event {
                    Event::Comma(shift) if w.is_window_active() => {
                        // 原始桥只上报物理组合，不能凭旧默认键绕过用户改键或录制态。
                        let mut keystroke = gpui::Keystroke {
                            key: ",".into(),
                            ..Default::default()
                        };
                        keystroke.modifiers.control = true;
                        keystroke.modifiers.shift = shift;
                        this.physical_key(
                            &gpui::KeyDownEvent {
                                keystroke,
                                is_held: false,
                                prefer_character_input: false,
                            },
                            w,
                            cx,
                        );
                    }
                    Event::CaptureLost => {
                        // 没收到 MouseUp 的笔迹仍要能保存、撤销；不能只处理标签拖动。
                        this.finish_ink(cx);
                        if this.cancel_tab_drag(cx) {
                            cx.notify();
                        }
                    }
                    _ => {}
                })
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn axis_down_is_shared_until_keyup() {
        release_axis();
        assert!(claim_axis());
        assert!(!claim_axis());
        release_axis();
        assert!(claim_axis());
        release_axis();
    }
    #[test]
    fn windows_comma_and_ime() {
        assert!(comma(VK_OEM_COMMA, 0, 0, true, false));
        assert!(comma(VK_PROCESSKEY, VK_OEM_COMMA, 0, true, false));
        assert!(comma(VK_PROCESSKEY, 0, 0x33, true, false));
        assert!(!comma(VK_OEM_COMMA, 0, 0, false, false));
        assert!(!comma(VK_OEM_COMMA, 0, 0, true, true));
        assert!(!comma(VK_PROCESSKEY, VK_OEM_PERIOD, 0x34, true, false));
    }
}
