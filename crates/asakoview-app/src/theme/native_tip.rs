//! WebView2 是子 HWND，父窗口的 GPUI 图层无法盖住它。只给有可见子窗的
//! 工作区按需配一个系统跟踪提示；不摘载网页、不截屏，也不改变焦点。
use super::{Pixels, Point, Theme, Window, tray};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::ClientToScreen,
    UI::{Controls::*, WindowsAndMessaging::*},
};

pub(super) fn owner(w: &Window) -> Option<HWND> {
    tray::native(w).filter(|&parent| has_child(parent))
}

// 只看直接子窗，不依赖 WebView2 不同版本的内部窗口类名。
fn has_child(parent: HWND) -> bool {
    // EnumChildWindows 也枚举孙窗口，必须核对直接父窗。同步调用期间上下文
    // 始终在当前栈帧，回调不保存指针；首个命中即停止，避免手动沿句柄链遍历。
    struct Search {
        parent: HWND,
        found: bool,
    }
    unsafe extern "system" fn visit(child: HWND, data: isize) -> i32 {
        let search = unsafe { &mut *(data as *mut Search) };
        if unsafe { GetParent(child) == search.parent && IsWindowVisible(child) != 0 } {
            search.found = true;
            return 0;
        }
        1
    }
    let mut search = Search {
        parent,
        found: false,
    };
    unsafe {
        EnumChildWindows(parent, Some(visit), &raw mut search as isize);
    }
    search.found
}

pub(super) struct Popup {
    owner: HWND,
    hwnd: HWND,
    text: Vec<u16>,
    scale: f32,
    colors: [u32; 2],
    key: Option<Box<str>>,
}

impl Popup {
    // label 在 Tip 的生命周期内固定，快捷键和主题却可在持续悬停时改变。
    // 比较实际颜色而非主题名，定制同一主题时也会重建，普通帧不分配。
    pub(super) fn matches(&self, owner: HWND, scale: f32, theme: Theme, key: Option<&str>) -> bool {
        self.owner == owner
            && self.scale == scale
            && self.key.as_deref() == key
            && self.colors == [u32::from(theme.ink), u32::from(theme.surface)]
            && unsafe { GetWindow(self.hwnd, GW_OWNER) == owner }
    }

    pub(super) fn new(
        owner: HWND,
        scale: f32,
        theme: Theme,
        label: &str,
        key: Option<&str>,
    ) -> Option<Self> {
        // SAFETY: 所有 HWND 均在 GPUI 所在线程创建和释放，SendMessageW
        // 同步读取描述符。字符串与提示同寿命，不借用站点或调用方的缓冲区。
        unsafe {
            InitCommonControlsEx(&INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_BAR_CLASSES,
            });
            // 系统提示本身使用分层窗口。仅用 TTF_TRANSPARENT 转发鼠标，
            // 不能再加 WS_EX_TRANSPARENT，否则提示可能保持完全透明。
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                TOOLTIPS_CLASSW,
                null(),
                WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX | TTS_NOANIMATE | TTS_NOFADE,
                0,
                0,
                0,
                0,
                owner,
                null_mut(),
                null_mut(),
                null(),
            );
            if hwnd.is_null() {
                return None;
            }
            let mut text = label.encode_utf16().collect::<Vec<_>>();
            if let Some(key) = key {
                text.extend("    ".encode_utf16());
                text.extend(key.encode_utf16());
            }
            text.push(0);
            let popup = Self {
                owner,
                hwnd,
                text,
                scale,
                colors: [theme.ink.into(), theme.surface.into()],
                key: key.map(Into::into),
            };
            // Windows 主题启用时会忽略自定义前背景色。仅对这个提示控件
            // 关闭系统皮肤，将 GPUI 的 RRGGBBAA 转为 COLORREF 的 00BBGGRR。
            SetWindowTheme(hwnd, windows_sys::w!(""), windows_sys::w!(""));
            let color = |c| (u32::from(c).swap_bytes() & 0xff_ffff) as usize;
            SendMessageW(hwnd, TTM_SETTIPBKCOLOR, color(theme.ink), 0);
            SendMessageW(hwnd, TTM_SETTIPTEXTCOLOR, color(theme.surface), 0);
            let x = (7. * scale).round() as i32;
            let y = (3. * scale).round() as i32;
            let margin = RECT {
                left: x,
                top: y,
                right: x,
                bottom: y,
            };
            SendMessageW(hwnd, TTM_SETMARGIN, 0, &raw const margin as isize);
            SendMessageW(hwnd, TTM_SETMAXTIPWIDTH, 0, (360. * scale).round() as isize);
            let tool = popup.tool();
            (SendMessageW(hwnd, TTM_ADDTOOLW, 0, &raw const tool as isize) != 0).then_some(popup)
        }
    }

    fn tool(&self) -> TTTOOLINFOW {
        TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            uFlags: TTF_TRACK | TTF_TRANSPARENT,
            hwnd: self.owner,
            uId: 1,
            lpszText: self.text.as_ptr().cast_mut(),
            ..Default::default()
        }
    }

    pub(super) fn show(&self, at: Point<Pixels>, scale: f32) {
        unsafe {
            if IsWindowVisible(self.hwnd) != 0 {
                return;
            }
            let mut pos = POINT {
                x: (f32::from(at.x) * scale).round() as i32,
                y: ((f32::from(at.y) + 16.) * scale).round() as i32,
            };
            if ClientToScreen(self.owner, &mut pos) == 0 {
                return;
            }
            // 保留副屏的负坐标。非 ABSOLUTE 跟踪模式由系统避让屏幕边缘。
            let xy = pos.x as u16 as isize | (pos.y as u16 as isize) << 16;
            SendMessageW(self.hwnd, TTM_TRACKPOSITION, 0, xy);
            let tool = self.tool();
            SendMessageW(self.hwnd, TTM_TRACKACTIVATE, 1, &raw const tool as isize);
        }
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        // 所有者若先关闭，Windows 也会自动销毁其附属窗口。
        unsafe {
            if GetWindow(self.hwnd, GW_OWNER) == self.owner {
                DestroyWindow(self.hwnd);
            }
        }
    }
}

/// 只用当前测试线程自己的两个窗口模拟宿主与 WebView，既不移动鼠标也不抢焦点。
#[test]
fn tracking_tip_above_child_preserves_focus_and_theme() {
    use gpui::{point, px};
    use windows_sys::Win32::{Foundation::RECT, UI::Input::KeyboardAndMouse::GetFocus};
    unsafe {
        let create = |style, parent| {
            let h = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                windows_sys::w!("STATIC"),
                null(),
                style,
                0,
                0,
                500,
                320,
                parent,
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!h.is_null());
            h
        };
        let window = create(WS_POPUP, null_mut());
        ShowWindow(window, SW_SHOWNOACTIVATE);
        let child = create(WS_CHILD, window);
        assert!(!has_child(window));
        ShowWindow(child, SW_SHOWNOACTIVATE);
        assert!(has_child(window));
        let focus = GetFocus();
        let mut theme = Theme::from_palette([0xfafafa; 9], false);
        theme.ink = gpui::rgb(0x142334);
        for scale in [1., 1.5] {
            let tip = Popup::new(window, scale, theme, "测试 | A&B", Some("Ctrl+F")).unwrap();
            assert!(tip.matches(window, scale, theme, Some("Ctrl+F")));
            assert!(!tip.matches(window, scale + 0.25, theme, Some("Ctrl+F")));
            assert!(!tip.matches(window, scale, theme, Some("Ctrl+G")));
            let mut next = theme;
            next.ink = gpui::rgb(0xff2244);
            assert!(!tip.matches(window, scale, next, Some("Ctrl+F")));
            let h = tip.hwnd;
            assert_eq!(IsWindowVisible(h), 0);
            tip.show(point(px(40.), px(20.)), scale);
            assert_ne!(IsWindowVisible(h), 0);
            assert_eq!(GetWindow(h, GW_OWNER), window);
            assert_eq!(GetWindowLongW(h, GWL_STYLE) as u32 & WS_CHILD, 0);
            assert_ne!(GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE, 0);
            assert_eq!(GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT, 0);
            assert_eq!(GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST, 0);
            assert_eq!(SendMessageW(h, TTM_GETTIPBKCOLOR, 0, 0), 0x342314);
            assert_eq!(SendMessageW(h, TTM_GETTIPTEXTCOLOR, 0, 0), 0xfafafa);
            assert_eq!(
                SendMessageW(h, TTM_GETMAXTIPWIDTH, 0, 0),
                (360. * scale) as isize
            );
            let mut r = RECT::default();
            assert_ne!(GetWindowRect(h, &mut r), 0);
            // 跟踪提示受显示器工作区约束，不要求完全落在 500×320 的父窗里。
            assert!(r.right > r.left && r.bottom > r.top);
            assert_ne!(IsWindowVisible(child), 0);
            assert_eq!(GetFocus(), focus);
            drop(tip);
            assert_eq!(IsWindow(h), 0);
        }
        let tip = Popup::new(window, 1., theme, "测试", None).unwrap();
        DestroyWindow(window);
        assert_eq!(IsWindow(tip.hwnd), 0);
        drop(tip);
    }
}
