//! 进程只有一枚托盘图标。独立的、从不显示的顶层 HWND 接收 Shell 消息，
//! 不依附第一扇阅读窗口（该窗口随时可能被拆走或关闭）。
use super::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ptr::{null, null_mut};
use windows_sys::{
    Win32::{
        Foundation::{HWND, POINT},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Input::Ime::ImmAssociateContext, Shell::*, WindowsAndMessaging::*},
    },
    w,
};

// 安装向导只向目标目录的托盘发消息。0 探测能力（旧版不响应），1 仅请求
// 正常退出，绝不绕过未保存内容检查；是否已退出由向导重新检查实际文件。
const SETUP_EXIT: u32 = WM_APP + 42;
const CALLBACK: u32 = WM_APP + 41;
#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Show,
    Open,
    New,
    Batch,
    Settings,
    Exit,
}

fn action(event: u32, item: i32) -> Option<Action> {
    match (event, item) {
        (WM_LBUTTONUP | WM_LBUTTONDBLCLK, _) | (WM_RBUTTONUP, 1) => Some(Action::Show),
        (WM_RBUTTONUP, 2) => Some(Action::Open),
        (WM_RBUTTONUP, 3) => Some(Action::New),
        (WM_RBUTTONUP, 4) => Some(Action::Exit),
        (WM_RBUTTONUP, 5) => Some(Action::Batch),
        (WM_RBUTTONUP, 6) => Some(Action::Settings),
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
    // 同一份朝子图标供桌面、窗口和托盘使用；加载失败时 install 会拒绝驻留，
    // 避免窗口隐藏后没有可用的恢复入口。
    let size = unsafe { GetSystemMetrics(SM_CXSMICON).max(16) };
    embedded_icon(size, size, false)
}

fn menu(hwnd: HWND) -> i32 {
    // 原生右键菜单跑嵌套消息泵；此处不能持有 GPUI 的可变借用。
    unsafe {
        let m = CreatePopupMenu();
        if m.is_null() {
            return 0;
        }
        let wide = |label: &'static str| tr(label).encode_utf16().chain([0]).collect::<Vec<_>>();
        AppendMenuW(m, MF_STRING, 1, wide("显示 AsakoView").as_ptr());
        AppendMenuW(m, MF_STRING, 2, wide("打开文档...").as_ptr());
        AppendMenuW(m, MF_STRING, 3, wide("新建独立窗口").as_ptr());
        AppendMenuW(m, MF_STRING, 5, wide("批量编辑图片…").as_ptr());
        AppendMenuW(m, MF_STRING, 6, wide("设置").as_ptr());
        AppendMenuW(m, MF_SEPARATOR, 0, null());
        AppendMenuW(m, MF_STRING, 4, wide("退出 AsakoView").as_ptr());
        let mut p = POINT::default();
        GetCursorPos(&mut p);
        SetForegroundWindow(hwnd);
        let item = TrackPopupMenu(
            m,
            // 仅此菜单禁用系统滑出/渐隐，不改用户的全局菜单动画设置。
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_NOANIMATION,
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
        if msg == SETUP_EXIT {
            return match wp {
                0 => 1,
                1 => receiver.tx.try_send(Action::Exit).is_ok() as isize,
                _ => 0,
            };
        }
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

/// 返回值只决定是否需要展示确认框，保存、取消与正常退出仍由统一关闭流程处理。
pub fn request_exit(
    this: &mut WorkspaceWindow,
    w: &mut Window,
    cx: &mut Context<WorkspaceWindow>,
) -> bool {
    this.close_plan(save::Target::Quit, w, cx);
    this.closing.is_some()
        || app(cx).blocked()
        || app(cx).notes.busy()
        || app(cx).flow_writer.error.is_some()
        || app(cx).sessions.values().any(TabEntry::flow_dirty)
}

pub fn install(cx: &mut App) -> anyhow::Result<Tray> {
    anyhow::ensure!(!app(cx).isolated() && !cfg!(test), "测试模式禁用托盘");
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
        // 弹菜单时必须先把宿主设为前台，否则点菜单外不能正常收起。宿主没有
        // 输入框，只解除它与输入法的关联，避免首次右键为隐藏窗口启动候选框。
        // 不能禁用整个线程的输入法：阅读窗口在同一线程，仍需中文输入。
        ImmAssociateContext(hwnd, null_mut());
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
            tr("无法注册系统托盘图标")
        );
        tray
    };
    cx.spawn(async move |cx| {
        while let Ok(action) = rx.recv().await {
            if cx.update(|cx| {
                crate::theme::sample_system_theme(cx);
                app(cx).updates.restarting
            }) {
                continue;
            }
            match action {
                Action::New => {
                    let parked = cx.update(|cx| {
                        cx.windows()
                            .into_iter()
                            .filter_map(|h| h.downcast::<WorkspaceWindow>())
                            .find(|h| h.read(cx).is_ok_and(|v| v.parked))
                    });
                    if let Some(h) = parked {
                        let _ = h.update(cx, |v, w, _| {
                            v.parked = false;
                            reveal(w);
                        });
                        continue;
                    }
                    if let Err(e) = cx.update(|cx| open_window(None, None, false, cx)).await {
                        eprintln!("无法新建独立窗口：{e}");
                    }
                }
                Action::Show | Action::Open | Action::Exit | Action::Batch | Action::Settings => {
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
                    if action == Action::Settings {
                        // 不恢复最后的阅读窗口，也不改变其中的菜单、编辑状态或焦点。
                        let _ = active.update(cx, |_, w, cx| {
                            let r = &app(cx).routing;
                            r.open_settings(r.name(w).map(str::to_owned), SettingsPage::Reading);
                        });
                        continue;
                    }
                    if action == Action::Batch {
                        // 只借用消息循环弹出原生选择器，不恢复或清空用户收在托盘的阅读窗口。
                        let _ = active.update(cx, |this, w, cx| this.prompt_batch(w, cx));
                        continue;
                    }
                    if action == Action::Show
                        && active
                            .update(cx, |v, _, cx| {
                                if v.parked {
                                    app(cx).routing.request(vec![], None);
                                }
                                v.parked
                            })
                            .unwrap_or(false)
                    {
                        continue;
                    }
                    if action == Action::Open {
                        windows.clear();
                    }
                    // 退出不等于「先恢复全部，再退出」。无修改时不要唤醒任何
                    // 隐藏窗口的交换链。只有关闭计划确实需要交互时才显示承载询问的窗口。
                    if action == Action::Exit {
                        let prompt = active.update(cx, request_exit);
                        if !matches!(prompt, Ok(true)) {
                            continue;
                        }
                        windows.clear();
                    }
                    // 先找回其余藏到托盘的窗口，最后激活离开前那扇。ShowWindow 会同步
                    // 派发 WM_SIZE/WM_ACTIVATE，务必在 GPUI update 作用域外调用。
                    for h in windows.into_iter().chain([active]) {
                        if let Ok(Some(hwnd)) = h.update(cx, |_, w, _| native(w)) {
                            present(hwnd, h == active);
                        }
                    }
                    if action == Action::Open {
                        let _ = active.update(cx, |this, w, cx| {
                            this.parked = false;
                            this.act(Cmd::Open, w, cx);
                        });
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

/// Windows 可能用启动器的 SW_HIDE 覆盖进程第一次 ShowWindow 的参数，导致内容已更新
/// 但窗口仍然隐藏。先恢复最小化，再核对原生可见性；不使用永久置顶或模拟按键抢焦点。
pub fn present(hwnd: HWND, activate: bool) {
    unsafe {
        if !activate && IsWindowVisible(hwnd) != 0 {
            return;
        }
        ShowWindow(
            hwnd,
            if IsIconic(hwnd) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        if activate && SetForegroundWindow(hwnd) == 0 {
            // 系统可能拒绝后台进程拿到键盘焦点。仍把请求的窗口显示在普通窗口前，
            // 保留原输入焦点，避免用户在别的应用打字时把按键送到编辑器。
            SetWindowPos(
                hwnd,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }
}

/// 最小化到托盘的窗口不可见，单独激活不会重新显示。
pub fn reveal(w: &Window) {
    if let Some(hwnd) = native(w) {
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                ShowWindowAsync(
                    hwnd,
                    if IsIconic(hwnd) != 0 {
                        SW_RESTORE
                    } else {
                        SW_SHOW
                    },
                );
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    // 真窗用隔离 AppState，不向 Explorer 注册图标；只替换“图标已注册”这一项输入。
    pub(crate) static TEST_READY: std::cell::Cell<bool> = const {std::cell::Cell::new(false)};
}
pub fn will_hide(cx: &App, closing: bool) -> bool {
    let a = app(cx);
    let ready = a.tray.is_some();
    #[cfg(test)]
    let ready = ready || (a.isolated() && TEST_READY.get());
    should_hide(&a.config, closing, reader_count(cx), ready)
}

pub fn hide(w: &Window, cx: &App, closing: bool) -> bool {
    if !will_hide(cx, closing) {
        return false;
    }
    native(w).is_some_and(|h| unsafe { ShowWindowAsync(h, SW_HIDE) != 0 })
}
/// 并排窗口失焦不是隐藏；只看原生最小化和托盘隐藏状态。
pub fn hidden(w: &Window) -> bool {
    native(w).map_or_else(
        || !w.is_visible(),
        |h| unsafe { IsIconic(h) != 0 || IsWindowVisible(h) == 0 },
    )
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
        for (id, cmd) in [
            Action::Show,
            Action::Open,
            Action::New,
            Action::Exit,
            Action::Batch,
            Action::Settings,
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(action(WM_RBUTTONUP, id as i32 + 1), Some(cmd));
        }
        assert_eq!(action(WM_RBUTTONUP, 0), None);
    }
    #[test]
    fn embedded_tray_icon_is_loadable() {
        let handle = icon();
        assert!(!handle.is_null());
        unsafe {
            DestroyIcon(handle);
        }
    }
}
