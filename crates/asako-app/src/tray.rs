//! 进程只有一枚托盘图标。独立的、从不显示的顶层 HWND 接收 Shell 消息，
//! 不依附第一扇阅读窗口（该窗口随时可能被拆走或关闭）。
use super::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ptr::{null, null_mut};
use windows_sys::{
    Win32::{
        Foundation::{HWND, POINT},
        Graphics::Gdi::{CreateBitmap, DeleteObject},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    w,
};

const CALLBACK: u32 = WM_APP + 41;
#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Show,
    Open,
    New,
    Exit,
}

fn action(event: u32, item: i32) -> Option<Action> {
    match (event, item) {
        (WM_LBUTTONUP | WM_LBUTTONDBLCLK, _) | (WM_RBUTTONUP, 1) => Some(Action::Show),
        (WM_RBUTTONUP, 2) => Some(Action::Open),
        (WM_RBUTTONUP, 3) => Some(Action::New),
        (WM_RBUTTONUP, 4) => Some(Action::Exit),
        _ => None,
    }
}
fn should_hide(c: &AppConfig, closing: bool, windows: usize, ready: bool) -> bool {
    ready
        && if closing {
            c.close_to_tray && windows == 1
        } else {
            c.minimize_to_tray
        }
}

/// 与标题栏同一枚折角双页。4×4 子采样输出预乘 BGRA，深浅任务栏均保留轮廓。
fn pixel(x: usize, y: usize) -> u32 {
    let mut sum = [0u32; 4];
    for i in 0..16 {
        let x = x as f32 + (i % 4) as f32 * 0.25 + 0.125;
        let y = y as f32 + (i / 4) as f32 * 0.25 + 0.125;
        let corner = (x - x.clamp(12., 27.)).powi(2) + (y - y.clamp(5., 21.)).powi(2);
        let bgra = if corner <= 9. && (x <= 20. || y >= 12.) {
            if (12.0..26.).contains(&x) && (14.0..16.).contains(&y)
                || (12.0..22.).contains(&x) && (18.0..20.).contains(&y)
            {
                [242, 255, 252, 255]
            } else {
                [147, 143, 28, 255]
            }
        } else if x >= 22. && y <= 10. && x - y <= 20. {
            [164, 193, 88, 255]
        } else if (x - x.clamp(5., 22.)).powi(2) + (y - y.clamp(9., 27.)).powi(2) <= 9.
            && (x < 6.5 || y > 26.)
        {
            [209, 224, 156, 255]
        } else {
            [0; 4]
        };
        for j in 0..4 {
            sum[j] += bgra[j];
        }
    }
    u32::from_le_bytes(sum.map(|c| (c / 16) as u8))
}

/// 从可执行文件内嵌资源（ID=1）按目标像素加载高清多分辨率图标。
/// `shared == true` 时由系统共享句柄（适用于 `WM_SETICON`），否则返回可安全 `DestroyIcon` 的独立句柄。
fn embedded_icon(cx: i32, cy: i32, shared: bool) -> HICON {
    let flags = if shared {
        LR_DEFAULTCOLOR | LR_SHARED
    } else {
        LR_DEFAULTCOLOR
    };
    // SAFETY: 资源 ID 1 由 build.rs 嵌入，GetModuleHandleW(null) 返回当前模块句柄。
    unsafe {
        let module = GetModuleHandleW(null());
        LoadImageW(
            module,
            std::ptr::without_provenance::<u16>(1),
            IMAGE_ICON,
            cx,
            cy,
            flags,
        ) as HICON
    }
}

/// 为原生窗口设置大/小图标，确保任务栏、Alt-Tab 与系统菜单均展示清晰的 AsakoView 图标。
pub fn apply_window_icon(w: &Window) {
    let Some(hwnd) = native(w) else {
        return;
    };
    unsafe {
        let big = embedded_icon(
            GetSystemMetrics(SM_CXICON),
            GetSystemMetrics(SM_CYICON),
            true,
        );
        if !big.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, big as isize);
        }
        let small = embedded_icon(
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            true,
        );
        if !small.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, small as isize);
        }
    }
}

fn icon() -> HICON {
    // 优先使用 build.rs 嵌入的多分辨率 assets/icon.ico（按当前系统小图标 DPI 取最锐利帧），
    // 单元测试或无资源壳环境下自动回退到内存生成的 32×32 折页图标。
    let size = unsafe { GetSystemMetrics(SM_CXSMICON).max(16) };
    let loaded = embedded_icon(size, size, false);
    if !loaded.is_null() {
        return loaded;
    }
    let pixels: [u32; 1024] = std::array::from_fn(|i| pixel(i % 32, i / 32));
    let mask = [0u8; 128];
    // SAFETY: CreateBitmap 复制输入；CreateIconIndirect 也复制位图，成功失败都归还两张 GDI 对象。
    unsafe {
        let color = CreateBitmap(32, 32, 1, 32, pixels.as_ptr().cast());
        let mono = CreateBitmap(32, 32, 1, 1, mask.as_ptr().cast());
        let result = if color.is_null() || mono.is_null() {
            null_mut()
        } else {
            CreateIconIndirect(&ICONINFO {
                fIcon: 1,
                hbmMask: mono,
                hbmColor: color,
                ..Default::default()
            })
        };
        if !color.is_null() {
            DeleteObject(color);
        }
        if !mono.is_null() {
            DeleteObject(mono);
        }
        result
    }
}

fn menu(hwnd: HWND) -> i32 {
    // 原生右键菜单跑嵌套消息泵；此处不能持有 GPUI 的可变借用。
    unsafe {
        let m = CreatePopupMenu();
        if m.is_null() {
            return 0;
        }
        AppendMenuW(m, MF_STRING, 1, w!("显示 AsakoView"));
        AppendMenuW(m, MF_STRING, 2, w!("打开文档..."));
        AppendMenuW(m, MF_STRING, 3, w!("新建独立窗口"));
        AppendMenuW(m, MF_SEPARATOR, 0, null());
        AppendMenuW(m, MF_STRING, 4, w!("退出 AsakoView"));
        let mut p = POINT::default();
        GetCursorPos(&mut p);
        SetForegroundWindow(hwnd);
        let item = TrackPopupMenu(
            m,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
            p.x,
            p.y,
            0,
            hwnd,
            null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(m);
        item
    }
}

struct Receiver {
    data: NOTIFYICONDATAW,
    restart: u32,
    tx: async_channel::Sender<Action>,
}
pub struct Tray(Box<Receiver>);

unsafe extern "system" fn dispatch(
    hwnd: HWND,
    msg: u32,
    wp: usize,
    lp: isize,
    _: usize,
    data: usize,
) -> isize {
    // SAFETY: 子类只在 UI 线程运行。Box 地址固定，在销毁 HWND 之后释放。
    unsafe {
        let receiver = &*(data as *const Receiver);
        if msg == CALLBACK {
            let tx = receiver.tx.clone();
            let event = lp as u32;
            let item = if event == WM_RBUTTONUP { menu(hwnd) } else { 0 };
            if let Some(a) = action(event, item) {
                let _ = tx.try_send(a);
            }
            return 0;
        }
        if msg != 0 && msg == receiver.restart {
            Shell_NotifyIconW(NIM_ADD, &receiver.data);
            return 0;
        }
        if msg == WM_CLOSE {
            return 0;
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // 先从 Shell 注销，再拆消息桥和窗口，最后释放 HICON。安装中途失败也走同一路径。
        let data = &self.0.data;
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, data);
            RemoveWindowSubclass(data.hWnd, Some(dispatch), 1);
            DestroyWindow(data.hWnd);
            DestroyIcon(data.hIcon);
        }
    }
}

pub fn install(cx: &mut App) -> anyhow::Result<Tray> {
    anyhow::ensure!(!app(cx).test && !cfg!(test), "测试模式禁用托盘");
    let (tx, rx) = async_channel::unbounded();
    // 隐藏顶层窗口可收到 Explorer 重启后的 TaskbarCreated，HWND_MESSAGE 则收不到。
    let tray = unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("AsakoView.Tray"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        anyhow::ensure!(
            !hwnd.is_null(),
            "托盘消息窗口创建失败：{}",
            std::io::Error::last_os_error()
        );
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: CALLBACK,
            hIcon: icon(),
            ..Default::default()
        };
        for (dst, ch) in data.szTip.iter_mut().zip("AsakoView".encode_utf16()) {
            *dst = ch;
        }
        let tray = Tray(Box::new(Receiver {
            data,
            restart: RegisterWindowMessageW(w!("TaskbarCreated")),
            tx,
        }));
        let ptr = std::ptr::from_ref(tray.0.as_ref()) as usize;
        anyhow::ensure!(
            !tray.0.data.hIcon.is_null()
                && SetWindowSubclass(hwnd, Some(dispatch), 1, ptr) != 0
                && Shell_NotifyIconW(NIM_ADD, &tray.0.data) != 0,
            "无法注册系统托盘图标"
        );
        tray
    };
    cx.spawn(async move |cx| {
        while let Ok(action) = rx.recv().await {
            match action {
                Action::New => {
                    if let Err(e) = cx.update(|cx| open_window(None, None, false, cx)).await {
                        eprintln!("无法新建独立窗口：{e}");
                    }
                }
                Action::Show | Action::Open | Action::Exit => {
                    let mut windows = cx.update(|cx| {
                        let mut windows: Vec<_> = cx
                            .windows()
                            .into_iter()
                            .filter_map(|h| h.downcast::<WorkspaceWindow>())
                            .collect();
                        windows.sort_by_key(|h| {
                            Some(gpui::AnyWindowHandle::from(*h).window_id()) == app(cx).focused
                        });
                        windows
                    });
                    let Some(active) = windows.pop() else {
                        continue;
                    };
                    // 先找回其余藏到托盘的窗口，最后激活离开前那扇。ShowWindow 会同步
                    // 派发 WM_SIZE/WM_ACTIVATE，务必在 GPUI update 作用域外调用。
                    for h in windows.into_iter().chain([active]) {
                        if let Ok(Some(hwnd)) = h.update(cx, |_, w, _| native(w)) {
                            unsafe {
                                if h == active || IsWindowVisible(hwnd) == 0 {
                                    ShowWindow(
                                        hwnd,
                                        if IsIconic(hwnd) != 0 {
                                            SW_RESTORE
                                        } else {
                                            SW_SHOW
                                        },
                                    );
                                }
                                if h == active {
                                    SetForegroundWindow(hwnd);
                                }
                            }
                        }
                    }
                    if action == Action::Exit {
                        let _ = active
                            .update(cx, |this, w, cx| this.close_plan(save::Target::Quit, w, cx));
                    } else if action == Action::Open {
                        let _ = active.update(cx, |this, w, cx| this.act(Cmd::Open, w, cx));
                    }
                }
            }
        }
    })
    .detach();
    Ok(tray)
}

pub fn native(w: &Window) -> Option<HWND> {
    match HasWindowHandle::window_handle(w).ok()?.as_raw() {
        RawWindowHandle::Win32(win) => Some(win.hwnd.get() as HWND),
        _ => None,
    }
}

pub fn hide(w: &Window, cx: &App, closing: bool) -> bool {
    let a = app(cx);
    if !should_hide(&a.config, closing, cx.windows().len(), a.tray.is_some()) {
        return false;
    }
    native(w).is_some_and(|h| unsafe { ShowWindowAsync(h, SW_HIDE) != 0 })
}
pub fn minimized(w: &Window) -> bool {
    native(w).is_some_and(|h| unsafe { IsIconic(h) != 0 && IsWindowVisible(h) != 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn last_window_and_tray_availability() {
        let mut c = AppConfig::default();
        assert!(!should_hide(&c, false, 1, true) && !should_hide(&c, true, 1, true));
        c.close_to_tray = true;
        assert!(!should_hide(&c, false, 1, true) && should_hide(&c, true, 1, true));
        assert!(!should_hide(&c, true, 2, true));
        c.minimize_to_tray = true;
        assert!(should_hide(&c, false, 2, true));
        assert!(!should_hide(&c, false, 1, false) && !should_hide(&c, true, 1, false));
    }
    #[test]
    fn menu_and_pointer_routes() {
        for event in [WM_LBUTTONUP, WM_LBUTTONDBLCLK] {
            assert_eq!(action(event, 0), Some(Action::Show));
        }
        for (id, cmd) in [Action::Show, Action::Open, Action::New, Action::Exit]
            .into_iter()
            .enumerate()
        {
            assert_eq!(action(WM_RBUTTONUP, id as i32 + 1), Some(cmd));
        }
        assert_eq!(action(WM_RBUTTONUP, 0), None);
        assert_eq!(pixel(0, 0), 0);
        assert_eq!(pixel(13, 10) >> 24, 255);
    }
}
