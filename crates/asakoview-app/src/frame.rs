//! 窗口状态跟随 HWND，不跟随标签，也不把置顶或锁定写到下次启动。
//! GPUI 已经接管标题栏，切换时只改变内容布局和 DWM 非客户区，不销毁窗口或重建纹理。
use super::*;
#[derive(Default)]
pub struct Frame {
    pub bare: bool,
    pub locked: bool,
    pub top: bool,
    applied: Option<bool>,
    pub transparent: bool,
    paper: std::collections::HashMap<TabId, Paper>,
    // 流式文本没有固定纸张大小，记录进入时的逻辑宽高，滚轮缩放时按比例缩放字号。
    reference: (f32, f32),
    geometry: Option<(f64, bool, bool)>,
}
// 无边框纸面临时看整页。还原时仍尊重进入前的自由缩放和精确页内位置。
struct Paper {
    page: usize,
    view: ViewportState,
    dims: (f64, f64, f64),
    fitted: Option<bool>,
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

    // 原生消息只管窗口，不回调 GPUI。Box 的所有权交给 HWND；每次消息只读写
    // Cell，不跨 SetWindowPos 持有可变借用（Windows 会同步送回 WM_SIZE）。
    use std::cell::Cell;
    use windows_sys::Win32::{
        Graphics::Gdi::{
            ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO,
            MonitorFromWindow,
        },
        UI::{
            Input::KeyboardAndMouse::{GetKeyState, VK_MENU},
            Shell::GetWindowSubclass,
        },
    };
    const REFIT: u32 = WM_APP + 42;
    #[derive(Default)]
    struct Host {
        saved: Cell<Option<WINDOWPLACEMENT>>,
        aspect: Cell<Option<f64>>,
        // 以进入时的可用空间或上次滚轮调整后的边长为基准。若每次都
        // 在上一张的实际外框内取内接矩形，横竖图交替几次就会越翻越小。
        envelope: Cell<Option<(f64, f64)>>,
        wheel: Cell<bool>,
        fixed: Cell<bool>,
        grip: Cell<Option<POINT>>,
        grip_mask: Cell<usize>,
        posted: Cell<bool>,
    }

    // 由客户区反算外框，避开 Windows 的透明缩放边和不同 DPI 下的边框厚度。
    // 首次居中收紧，滚轮时保留光标所在点；尺寸受当前显示器工作区约束。
    fn fit(h: HWND, aspect: f64, wheel: Option<(POINT, f64)>, host: &Host) {
        unsafe {
            let mut outer = RECT::default();
            let mut client = RECT::default();
            let mut origin = POINT::default();
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetWindowRect(h, &mut outer) == 0
                || GetClientRect(h, &mut client) == 0
                || ClientToScreen(h, &mut origin) == 0
                || GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut info) == 0
                || client.right <= 0
                || client.bottom <= 0
            {
                return;
            }
            let border = (
                outer.right - outer.left - client.right,
                outer.bottom - outer.top - client.bottom,
            );
            let area = info.rcWork;
            let (cw, ch) = (client.right as f64, client.bottom as f64);
            let (maxw, maxh) = (
                (area.right - area.left - border.0).max(1) as f64,
                (area.bottom - area.top - border.1).max(1) as f64,
            );
            let (anchor, factor) = wheel.map_or(((0.5, 0.5), 1.), |(p, f)| {
                (
                    ((p.x - origin.x) as f64 / cw, (p.y - origin.y) as f64 / ch),
                    f,
                )
            });
            let anchor = if host.fixed.get() { (0., 0.) } else { anchor };
            let (base_width, base_height) = if wheel.is_some() {
                (cw, ch)
            } else {
                host.envelope.get().unwrap_or((cw, ch))
            };
            let (width, height) = size_for(aspect, base_width, base_height, maxw, maxh, factor);
            if wheel.is_some() {
                let longest = width.max(height) as f64;
                host.envelope.set(Some((longest, longest)));
            } else if host.envelope.get().is_none() {
                host.envelope.set(Some((cw, ch)));
            }
            if (width, height) == (client.right, client.bottom) {
                return;
            }
            let x = origin.x + ((cw - width as f64) * anchor.0).round() as i32;
            let y = origin.y + ((ch - height as f64) * anchor.1).round() as i32;
            let x = x.clamp(area.left, (area.right - width).max(area.left));
            let y = y.clamp(area.top, (area.bottom - height).max(area.top));
            SetWindowPos(
                h,
                std::ptr::null_mut(),
                outer.left + x - origin.x,
                outer.top + y - origin.y,
                width + border.0,
                height + border.1,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }

    unsafe extern "system" fn surface(
        h: HWND,
        msg: u32,
        wp: usize,
        lp: isize,
        id: usize,
        data: usize,
    ) -> isize {
        unsafe {
            let host = &*(data as *const Host);
            let aspect = host.aspect.get();
            match msg {
                WM_NCDESTROY => {
                    RemoveWindowSubclass(h, Some(surface), id);
                    drop(Box::from_raw(data as *mut Host));
                }
                REFIT => {
                    host.posted.set(false);
                    if let Some(ratio) = aspect {
                        if IsIconic(h) != 0 {
                            return 0;
                        }
                        if host.saved.get().is_none() {
                            let mut placement = WINDOWPLACEMENT {
                                length: size_of::<WINDOWPLACEMENT>() as u32,
                                ..Default::default()
                            };
                            if GetWindowPlacement(h, &mut placement) == 0 {
                                return 0;
                            }
                            host.saved.set(Some(placement));
                            if IsZoomed(h) != 0 {
                                ShowWindow(h, SW_RESTORE);
                            }
                        }
                        fit(h, ratio, None, host);
                    } else if let Some(saved) = host.saved.take() {
                        host.envelope.set(None);
                        SetWindowPlacement(h, &saved);
                    }
                    return 0;
                }
                WM_GETMINMAXINFO if aspect.is_some() => {
                    // 660×470 只是带工具栏时的下限；窄长图不能被强制撑出空侧边。
                    let result = DefSubclassProc(h, msg, wp, lp);
                    (*(lp as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: 1, y: 1 };
                    return result;
                }
                WM_NCHITTEST if aspect.is_some() => return HTCLIENT as isize,
                WM_SYSCOMMAND
                    if aspect.is_some() && matches!(wp as u32 & 0xfff0, SC_SIZE | SC_MAXIMIZE) =>
                {
                    return 0;
                }
                WM_MOUSEWHEEL
                    if host.wheel.get()
                        && wp & (4 | 8) == 0
                        && GetKeyState(VK_MENU as i32) >= 0 =>
                {
                    if let Some(ratio) = aspect {
                        let steps = (wp >> 16) as i16 as f64 / 120.;
                        let p = POINT {
                            x: lp as i16 as i32,
                            y: (lp >> 16) as i16 as i32,
                        };
                        fit(h, ratio, Some((p, 2f64.powf(steps / 4.6))), host);
                        return 0;
                    }
                }
                WM_MOUSEMOVE if host.grip.get().is_some() && wp & host.grip_mask.get() != 0 => {
                    let p = host.grip.get().unwrap();
                    let dx = lp as i16 as i32 - p.x;
                    let dy = (lp >> 16) as i16 as i32 - p.y;
                    // WM_MOUSEMOVE 的位置相对当前客户区。移动后 Windows 补送的
                    // 同位置事件差量为零。只动 HWND，既不重建交换链也不二次派发按下。
                    if dx != 0 || dy != 0 {
                        let mut rect = RECT::default();
                        if GetWindowRect(h, &mut rect) != 0 {
                            SetWindowPos(
                                h,
                                std::ptr::null_mut(),
                                rect.left + dx,
                                rect.top + dy,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                    }
                    return 0;
                }
                WM_LBUTTONUP | WM_MBUTTONUP | WM_CAPTURECHANGED | WM_CANCELMODE | WM_KILLFOCUS => {
                    host.grip.set(None)
                }
                _ => {}
            }
            DefSubclassProc(h, msg, wp, lp)
        }
    }

    // 不向平台窗口保存任何实体、App 或 Window 引用。回调生命周期与 HWND 相同。
    fn with_host(h: HWND, f: impl FnOnce(&Host)) {
        unsafe {
            let mut data = 0;
            if GetWindowSubclass(h, Some(surface), 3, &mut data) == 0 {
                data = Box::into_raw(Box::<Host>::default()) as usize;
                if SetWindowSubclass(h, Some(surface), 3, data) == 0 {
                    drop(Box::from_raw(data as *mut Host));
                    return;
                }
            }
            f(&*(data as *const Host));
        }
    }
    pub fn sync(w: &Window, ratio: Option<f64>, wheel: bool, fixed: bool) {
        let Some(h) = hwnd(w) else { return };
        with_host(h, |host| {
            host.wheel.set(wheel);
            host.fixed.set(fixed);
            if fixed || ratio.is_none() {
                host.grip.set(None)
            }
            // 只在模式/宽高比改变时收紧。不要在 GPUI 正在绘制时同步重入 WM_SIZE。
            if host.aspect.replace(ratio) != ratio && !host.posted.replace(true) {
                unsafe {
                    PostMessageW(h, REFIT, 0, 0);
                }
            }
        });
    }
    pub fn drag(w: &Window, p: Point<Pixels>, button: MouseButton) {
        let Some(h) = hwnd(w) else { return };
        // GPUI 按下时已捕获鼠标，只跟随发起拖动的键（MK_MBUTTON / MK_LBUTTON）。
        with_host(h, |host| {
            host.grip_mask.set(if button == MouseButton::Middle {
                0x10
            } else {
                1
            });
            host.grip.set(Some(POINT {
                x: (f32::from(p.x) * w.scale_factor()).round() as i32,
                y: (f32::from(p.y) * w.scale_factor()).round() as i32,
            }))
        });
    }
}
/// 用一个自由度决定宽高，避免多次滚轮后逐像素积累长宽比误差。
fn size_for(ratio: f64, w: f64, h: f64, mw: f64, mh: f64, factor: f64) -> (i32, i32) {
    let limit = mh.min(mw / ratio);
    let smallest = (108f64.max(108. / ratio)).min(limit);
    let height = ((w / ratio).min(h) * factor).clamp(smallest, limit);
    (
        (height * ratio).round().max(1.) as i32,
        height.round().max(1.) as i32,
    )
}
impl WorkspaceWindow {
    pub fn flow_scale(&self, w: &Window) -> f32 {
        if self.frame.bare && self.frame.reference.0 > 0. {
            f32::from(w.viewport_size().width) / self.frame.reference.0
        } else {
            1.
        }
    }
    pub fn content_ratio(&self, id: TabId, cx: &App) -> f64 {
        let e = tab(cx, id);
        if let Some(p) = e.picture()
            && let Some(r) = p.aspect()
        {
            return r;
        }
        if e.flow().is_none()
            && let Some(s) = e.pdf()
        {
            let r = s.layout.row_bounds(s.layout.row_of(s.current()), 1.);
            return r.width / r.height;
        }
        let (w, h) = self.frame.reference;
        let n = self.split.as_ref().map_or(1, |s| s.ids.len());
        (w as f64 / h.max(1.) as f64)
            * if self.split.as_ref().is_some_and(|s| s.stacked) {
                n as f64
            } else {
                1. / n as f64
            }
    }

    pub fn paper_frame(
        &mut self,
        id: TabId,
        dims: (f64, f64, f64),
        now: Instant,
        cx: &mut App,
    ) -> ViewportState {
        let s = edit(cx, id);
        if !self.frame.bare {
            s.resize_view(dims);
            return s.frame(now);
        }
        let page = s.current();
        self.frame.paper.entry(id).or_insert_with(|| Paper {
            page,
            view: s.view.clone(),
            dims: s.dimensions,
            fitted: s.fitted,
        });
        s.stop_input();
        s.dimensions = dims;
        s.focus_page(page);
        let row = s.layout.row_of(page);
        // 双页装订缝是固定逻辑像素；用实际行宽计算倍率，取整时宁可多覆盖半像素。
        let z = s
            .layout
            .fit_zoom(page, dims.0, dims.1, true)
            .max(dims.1 / s.layout.row_bounds(row, 1.).height);
        s.view.zoom_at(&s.layout, (0., 0.), z);
        let r = s.layout.row_bounds(row, s.view.zoom());
        s.view.scroll_x = r.x + (r.width - dims.0) * 0.5;
        s.view.scroll_y = r.y + (r.height - dims.1) * 0.5;
        s.view.clone()
    }
    pub fn sync_frame(&mut self, w: &Window, cx: &mut App) {
        if !self.frame.bare {
            for (id, old) in self.frame.paper.drain() {
                if let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::pdf_mut) {
                    let page = s.current();
                    s.dimensions = old.dims;
                    s.view = old.view;
                    s.fitted = old.fitted;
                    if page != old.page {
                        s.jump(page);
                    }
                }
            }
        }
        // 普通模式始终不透明。仅在进入/退出图片贴图时切换系统合成方式，
        // 不逐帧修改 DWM，也不把棋盘或主题底色烘进图片。
        let transparent = self.frame.bare
            && self
                .nav
                .reading()
                .is_some_and(|id| tab(cx, id).picture().is_some());
        if self.frame.transparent != transparent {
            self.frame.transparent = transparent;
            use gpui::WindowBackgroundAppearance as Background;
            w.set_background_appearance(if transparent {
                Background::Transparent
            } else {
                Background::Opaque
            });
        }
        let desired = self.frame.bare.then_some(window_prefs(w, cx).window_shadow);
        if self.frame.bare && self.frame.applied.is_none() {
            let screen = w.viewport_size();
            self.frame.reference = (screen.width.into(), screen.height.into());
        }
        let geom = self.nav.reading().filter(|_| self.frame.bare).map(|id| {
            let ratio = self.split.as_ref().map_or_else(
                || self.content_ratio(id, cx),
                |s| {
                    if s.stacked {
                        s.ids
                            .iter()
                            .map(|&i| self.content_ratio(i, cx).recip())
                            .sum::<f64>()
                            .recip()
                    } else {
                        s.ids.iter().map(|&i| self.content_ratio(i, cx)).sum()
                    }
                },
            );
            (
                ratio,
                matches!(self.modal, Modal::None) && self.closing.is_none(),
                self.frame.locked,
            )
        });
        if geom != self.frame.geometry {
            self.frame.geometry = geom;
            #[cfg(windows)]
            native::sync(
                w,
                geom.map(|g| g.0),
                geom.is_some_and(|g| g.1),
                self.frame.locked,
            );
        }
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
        self.notify(tr("无法更改窗口状态"), cx);
    }
    pub fn drag_picture_window(&self, e: &gpui::MouseDownEvent, w: &Window) -> bool {
        if self.frame.locked || self.modal != Modal::None || w.is_fullscreen() {
            return false;
        }
        #[cfg(windows)]
        native::drag(w, e.position, e.button);
        true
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
        native::drag(w, e.position, e.button);
        true
    }
    pub fn bare_button(&self, cx: &Context<Self>) -> gpui::Stateful<Div> {
        self.button(
            "bare",
            tr("无边框 · 左键移动窗口，滚轮整体缩放|F10"),
            Cmd::Borderless,
            false,
            cx,
        )
    }
}

#[test]
fn fit_portrait_and_landscape_inside_work_area() {
    assert_eq!(size_for(2., 1200., 900., 1920., 1080., 1.), (1200, 600));
    assert_eq!(size_for(0.5, 1200., 900., 1920., 1080., 1.), (450, 900));
    assert_eq!(size_for(0.5, 450., 900., 1920., 1080., 2.), (540, 1080));
    assert_eq!(size_for(1., 450., 450., 1920., 1080., 0.1), (108, 108));
}
