//! 窗口状态跟随 HWND，不跟随标签，也不把置顶或锁定写到下次启动。
//! GPUI 已经接管标题栏，切换时只改变内容布局和 DWM 非客户区，不销毁窗口或重建纹理。
use super::*;
#[derive(Default)]
pub struct Frame {
    pub bare: bool,
    pub locked: bool,
    pub top: bool,
    applied: Option<bool>,
}
#[cfg(windows)]
pub use crate::tray::native as hwnd;
#[cfg(windows)]
mod native {
    use super::*;
    use windows_sys::Win32::{
        Foundation::*,
        Graphics::Dwm::*,
        UI::{
            Input::KeyboardAndMouse::ReleaseCapture,
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    };
    // 拦截标题栏、边缘拉伸及 Alt+空格的移动/缩放，仍允许最小化、还原和关闭。
    // 不固定屏幕绝对坐标：显示器拔出、DPI 改变时 Windows 仍可将窗口移回可见区域。
    unsafe extern "system" fn locked(
        h: HWND,
        msg: u32,
        wp: usize,
        lp: isize,
        id: usize,
        _: usize,
    ) -> isize {
        unsafe {
            if msg == WM_NCDESTROY {
                RemoveWindowSubclass(h, Some(locked), id);
            }
            if msg == WM_SYSCOMMAND
                && matches!((wp as u32) & 0xfff0, SC_MOVE | SC_SIZE | SC_MAXIMIZE)
            {
                return 0;
            }
            let result = DefSubclassProc(h, msg, wp, lp);
            if msg == WM_NCHITTEST
                && (result == HTCAPTION as isize
                    || (HTLEFT as isize..=HTBOTTOMRIGHT as isize).contains(&result))
            {
                return HTCLIENT as isize;
            }
            result
        }
    }
    pub fn toggle(w: &Window, lock: bool, on: bool) -> bool {
        let Some(h) = hwnd(w) else { return false };
        // SAFETY: 操作在创建本窗口的 UI 线程执行。子类过程不保存指针，随 HWND 销毁。
        unsafe {
            (if lock {
                if on {
                    SetWindowSubclass(h, Some(locked), 2, 0)
                } else {
                    RemoveWindowSubclass(h, Some(locked), 2)
                }
            } else {
                SetWindowPos(
                    h,
                    if on { HWND_TOPMOST } else { HWND_NOTOPMOST },
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            }) != 0
        }
    }
    pub fn shadow(w: &Window, enabled: Option<bool>) {
        let Some(h) = hwnd(w) else { return };
        let policy = match enabled {
            None => DWMNCRP_USEWINDOWSTYLE,
            Some(true) => DWMNCRP_ENABLED,
            Some(false) => DWMNCRP_DISABLED,
        };
        // Windows 11 可独立隐藏 1px 系统描边；旧系统不支持该属性时仍使用原生阴影。
        let border: u32 = if enabled.is_some() {
            0xfffffffe
        } else {
            0xffffffff
        };
        unsafe {
            DwmSetWindowAttribute(
                h,
                DWMWA_NCRENDERING_POLICY as _,
                std::ptr::from_ref(&policy).cast(),
                4,
            );
            DwmSetWindowAttribute(
                h,
                DWMWA_BORDER_COLOR as _,
                std::ptr::from_ref(&border).cast(),
                4,
            );
        }
    }
    pub fn drag(w: &Window) {
        let Some(h) = hwnd(w) else { return };
        // 异步交给系统的标题栏拖动循环，避免在 GPUI 更新实体时重入消息泵。
        unsafe {
            ReleaseCapture();
            PostMessageW(
                h,
                WM_NCLBUTTONDOWN,
                HTCAPTION as usize,
                GetMessagePos() as isize,
            );
        }
    }
}
impl WorkspaceWindow {
    pub fn sync_frame(&mut self, w: &Window, cx: &App) {
        let desired = self.frame.bare.then_some(app(cx).config.window_shadow);
        if self.frame.applied != desired {
            self.frame.applied = desired;
            #[cfg(windows)]
            native::shadow(w, desired);
        }
    }
    pub fn toggle_window(&mut self, cmd: Cmd, w: &Window, cx: &mut Context<Self>) {
        if cmd == Cmd::Borderless {
            self.frame.bare = !self.frame.bare;
            self.drag = None;
            // 暂时收起浮层；查找结果留在原文档，退出无边框后自动恢复。
            self.toast = None;
            return;
        }
        let lock = cmd == Cmd::LockWindow;
        let flag = if lock {
            &mut self.frame.locked
        } else {
            &mut self.frame.top
        };
        #[cfg(windows)]
        if native::toggle(w, lock, !*flag) {
            *flag = !*flag;
            return;
        }
        self.notify("无法更改窗口状态", cx);
    }
    pub fn drag_window(&self, e: &gpui::MouseDownEvent, w: &Window) -> bool {
        if !self.frame.bare
            || self.frame.locked
            || e.button != MouseButton::Left
            || e.modifiers.alt
            || self.pen
            || self.space
            || self.modal != Modal::None
        {
            return false;
        }
        #[cfg(windows)]
        native::drag(w);
        true
    }
    pub fn bare_button(&self, cx: &Context<Self>) -> gpui::Stateful<Div> {
        self.button(
            "bare",
            "无边框 · 左键移动，Alt+左键操作内容|F10",
            Cmd::Borderless,
            false,
            cx,
        )
    }
}
