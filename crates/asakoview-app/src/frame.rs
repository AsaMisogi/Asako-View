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
    // 小图外扩后仍可能小于工作台最小尺寸，按实测客户区决定紧凑布局。
    pub tiny: bool,
    // 流式文本没有固定纸张大小，记录进入时的逻辑宽高，滚轮缩放时按比例缩放字号。
    reference: (f32, f32),
    geometry: Option<(f64, bool, bool)>,
    transition: Option<Transition>,
}
use chrome_layout::{ChromeSpec, Rect};

/// 只在原生窗口边界使用物理像素。x/y 是客户区屏幕原点，不是可能带有
/// 不对称透明边框的 HWND 原点。插值四条边，避免对原点和宽度独立取整的漂移。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BoxPx {
    l: i32,
    t: i32,
    r: i32,
    b: i32,
}
impl BoxPx {
    fn w(self) -> i32 {
        self.r - self.l
    }
    fn h(self) -> i32 {
        self.b - self.t
    }
    fn within(self, work: Self) -> Self {
        let w = self.w().min(work.w());
        let h = self.h().min(work.h());
        let x = self.l.clamp(work.l, work.r - w);
        let y = self.t.clamp(work.t, work.b - h);
        Self {
            l: x,
            t: y,
            r: x + w,
            b: y + h,
        }
    }
    fn lerp(self, to: Self, t: f32) -> Self {
        let side = |a: i32, b: i32| a + ((b - a) as f32 * t).round() as i32;
        Self {
            l: side(self.l, to.l),
            t: side(self.t, to.t),
            r: side(self.r, to.r),
            b: side(self.b, to.b),
        }
    }
    fn expand(self, spec: ChromeSpec, dpi: f32, extra: (f32, f32)) -> Self {
        let p = spec.solve().reader.actual;
        let px = |v: f32| (v * dpi).round() as i32;
        Self {
            l: self.l - px(p.x),
            t: self.t - px(p.y + extra.1),
            r: self.r + px(spec.width - p.x - p.w + extra.0),
            b: self.b + px(spec.height - p.y - p.h),
        }
    }
}
#[derive(Clone, Copy)]
struct Screen {
    client: BoxPx,
    outer: BoxPx,
    work: BoxPx,
}
impl Screen {
    fn outer_for(self, p: BoxPx) -> BoxPx {
        let (o, c) = (self.outer, self.client);
        BoxPx {
            l: p.l + o.l - c.l,
            t: p.t + o.t - c.t,
            r: p.r + o.r - c.r,
            b: p.b + o.b - c.b,
        }
    }
    fn clamp_client(self, p: BoxPx) -> BoxPx {
        let o = self.outer_for(p);
        let q = o.within(self.work);
        BoxPx {
            l: p.l + q.l - o.l,
            t: p.t + q.t - o.t,
            r: p.r + q.r - o.r,
            b: p.b + q.b - o.b,
        }
    }
}

/// 单栏或分栏内，记录两个确定的投影端点。切忌把正在收缩的视口尺寸
/// 当作另一端再插值一次：例如 800×400 横图处于 800×800 视口时会先膨胀到 500 高。
struct Projection {
    id: TabId,
    page: usize,
    normal: Rect,
    paper_height: f64,
}
impl Projection {
    fn sample(&self, open: f32) -> (f64, f64, f64) {
        let r = self.normal;
        let t = f64::from(open);
        (
            r.x as f64 * t,
            r.y as f64 * t,
            r.h as f64 * t + self.paper_height * (1. - t),
        )
    }
}

struct Transition {
    spec: ChromeSpec,
    normal: BoxPx,
    paper: BoxPx,
    from: BoxPx,
    start: f32,
    open: f32,
    entering: bool,
    // 进入时记录各栏的真实投影（相对各自画布），而非目标页或适页倍率。
    projections: Vec<Projection>,
}
impl Frame {
    /// 保存确认可能先取消 bare、下一帧才撤掉贴图样式与约束。这个间隙也不是普通窗口。
    pub(crate) fn normal_geometry(&self) -> bool {
        !self.bare
            && !self.moving()
            && !self.transparent
            && self.geometry.is_none()
            && self.applied.is_none()
    }

    pub(crate) fn sampled_spec(&self, normal: ChromeSpec) -> ChromeSpec {
        if let Some(m) = &self.transition {
            m.spec.sampled(normal.width, normal.height, m.open)
        } else if self.bare {
            normal.sampled(normal.width, normal.height, 0.)
        } else {
            normal
        }
    }
    pub fn moving(&self) -> bool {
        self.transition.is_some()
    }
    pub fn open(&self) -> f32 {
        self.transition
            .as_ref()
            .map_or(f32::from(!self.bare), |m| m.open)
    }
    pub fn projection(&self, id: TabId) -> Option<(usize, (f64, f64, f64))> {
        let m = self.transition.as_ref()?;
        let p = m.projections.iter().find(|p| p.id == id)?;
        Some((p.page, p.sample(m.open)))
    }
}

#[cfg(windows)]
pub use crate::tray::native as hwnd;
#[cfg(windows)]
pub(crate) use native::title_buttons;

/// 标题栏和点击都查询当前 HWND，不以是否铺满工作区来推断状态：
/// 贴边窗口、手工拉满的普通窗都不是最大化窗口，下一步应当是最大化。
pub(crate) fn maximized(w: &Window) -> bool {
    #[cfg(windows)]
    if let Some(h) = hwnd(w) {
        // HWND 只借用到本次 UI 线程查询结束；完整屏幕模式另由 GPUI 管理。
        return !w.is_fullscreen()
            && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsZoomed(h) != 0 };
    }
    w.is_maximized()
}

/// GPUI 0.3.0 的 WindowsWindow::zoom 对可见窗只发 SW_MAXIMIZE。这里保留
/// 自绘按钮的客户区点击路径，不再叠加 HTMAXBUTTON，避免一次抬手切换两次。
pub(crate) fn toggle_maximized(w: &Window) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SW_MAXIMIZE, SW_RESTORE, ShowWindowAsync,
        };
        if let Some(h) = hwnd(w) {
            // 不能在 GPUI 的 on_click 借用窗口期间同步触发 WM_SIZE。异步版本把
            // 显示请求交回窗口消息队列，由系统维护贴边和最大化前的正常位置。
            let command = if maximized(w) {
                SW_RESTORE
            } else {
                SW_MAXIMIZE
            };
            unsafe {
                ShowWindowAsync(h, command);
            }
        }
    }
    #[cfg(not(windows))]
    w.zoom_window();
}

/// 原生冒烟用当前工作区验证外扩后允许的最小平移。
#[cfg(windows)]
#[cfg(feature = "smoke")]
pub(crate) fn unclipped_origin(
    w: &Window,
    before: (i32, i32),
    actual: (i32, i32),
) -> Option<(i32, i32)> {
    let s = native::snapshot(w)?;
    let dx = before.0 - actual.0;
    let dy = before.1 - actual.1;
    let b = s.outer;
    let expected = BoxPx {
        l: b.l + dx,
        t: b.t + dy,
        r: b.r + dx,
        b: b.b + dy,
    }
    .within(s.work);
    Some((actual.0 + expected.l - b.l, actual.1 + expected.t - b.t))
}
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
            MonitorFromWindow, ScreenToClient,
        },
        UI::{
            Input::KeyboardAndMouse::{GetKeyState, VK_MENU},
            Shell::GetWindowSubclass,
        },
    };
    const REFIT: u32 = WM_APP + 42;
    const MORPH: u32 = WM_APP + 43;
    #[derive(Default)]
    struct Host {
        aspect: Cell<Option<f64>>,
        // 只记录该 HWND 最后画出的系统按钮区，不共用其他窗口的 DPI 或按钮宽度。
        buttons: Cell<Option<BoxPx>>,
        // 只有从最大化进入贴图时才保存；普通窗退出贴图仍按用户调整后的纸面外扩。
        // WINDOWPLACEMENT 的正常矩形是工作区坐标，必须原样交还系统，不能当屏幕坐标。
        zoomed: Cell<Option<WINDOWPLACEMENT>>,
        // 只保留下一次边界提交。绘制中直接 SetWindowPos 会同步重入 GPUI 的 WM_SIZE。
        moving: Cell<bool>,
        pending: Cell<Option<(BoxPx, f32)>>,
        applied: Cell<f32>,
        // 以进入时的可用空间或上次滚轮调整后的边长为基准。若每次都
        // 在上一张的实际外框内取内接矩形，横竖图交替几次就会越翻越小。
        envelope: Cell<Option<(f64, f64)>>,
        wheel: Cell<bool>,
        fixed: Cell<bool>,
        grip: Cell<Option<POINT>>,
        grip_mask: Cell<usize>,
        posted: Cell<bool>,
    }

    /// 从最终布局取得物理客户区矩形，适应独立设置窗、窄窗双按钮及不同缩放比例。
    /// 在 paint 中只更新 Cell，不向 GPUI 反向派发鼠标消息。
    pub(crate) fn title_buttons(b: Bounds<Pixels>, w: &Window) {
        let Some(h) = hwnd(w) else { return };
        let physical = |p: Pixels| (f32::from(p) * w.scale_factor()).round() as i32;
        with_host(h, |host| {
            host.buttons.set(Some(BoxPx {
                l: physical(b.left()),
                t: physical(b.top()),
                r: physical(b.right()),
                b: physical(b.bottom()),
            }))
        });
    }

    fn measure(h: HWND) -> Option<Screen> {
        unsafe {
            let (mut outer, mut client, mut origin) =
                (RECT::default(), RECT::default(), POINT::default());
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetWindowRect(h, &mut outer) == 0
                || GetClientRect(h, &mut client) == 0
                || ClientToScreen(h, &mut origin) == 0
                || client.right <= 0
                || client.bottom <= 0
                || GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut info) == 0
            {
                return None;
            }
            let rect = |r: RECT| BoxPx {
                l: r.left,
                t: r.top,
                r: r.right,
                b: r.bottom,
            };
            Some(Screen {
                outer: rect(outer),
                work: rect(info.rcWork),
                client: BoxPx {
                    l: origin.x,
                    t: origin.y,
                    r: origin.x + client.right,
                    b: origin.y + client.bottom,
                },
            })
        }
    }
    pub(super) fn snapshot(w: &Window) -> Option<Screen> {
        measure(hwnd(w)?)
    }

    pub(super) fn applied(w: &Window, mut open: f32) -> f32 {
        if let Some(h) = hwnd(w) {
            with_host(h, |host| open = host.applied.get());
        }
        open
    }
    pub(super) fn begin(w: &Window, open: f32) {
        if let Some(h) = hwnd(w) {
            with_host(h, |host| {
                host.moving.set(true);
                host.pending.set(None);
                host.applied.set(open);
                host.wheel.set(false);
                host.grip.set(None);
            });
        }
    }
    pub(super) fn advance(w: &Window, rect: BoxPx, open: f32) -> f32 {
        let Some(h) = hwnd(w) else { return open };
        let mut applied = open;
        with_host(h, |host| {
            applied = host.applied.get();
            if applied != open && host.pending.replace(Some((rect, open))).is_none() {
                unsafe {
                    PostMessageW(h, MORPH, 0, 0);
                }
            }
        });
        applied
    }
    pub(super) fn finish(w: &Window, ratio: Option<f64>) {
        if let Some(h) = hwnd(w) {
            with_host(h, |host| {
                host.moving.set(false);
                host.pending.set(None);
                host.aspect.set(ratio);
                // 动画末帧仍在 render 内，和普通 REFIT 一样延后恢复；若立即反向进入
                // 无边框，消息处理时会重查 moving 和 aspect，不中断新动画。
                if ratio.is_none() && host.zoomed.get().is_some() && !host.posted.replace(true) {
                    unsafe {
                        PostMessageW(h, REFIT, 0, 0);
                    }
                }
                host.envelope.set(
                    ratio
                        .and_then(|_| measure(h))
                        .map(|s| (s.client.w() as f64, s.client.h() as f64)),
                );
            });
        }
    }

    // 滚轮仍以鼠标为锚点，翻页仍按原包络适应。与动画共用同一套客户区采样。
    fn fit(h: HWND, aspect: f64, wheel: Option<(POINT, f64)>, host: &Host) {
        unsafe {
            let Some(screen) = measure(h) else { return };
            let rect = |b: BoxPx| RECT {
                left: b.l,
                top: b.t,
                right: b.r,
                bottom: b.b,
            };
            let outer = rect(screen.outer);
            let client = RECT {
                right: screen.client.w(),
                bottom: screen.client.h(),
                ..Default::default()
            };
            let origin = POINT {
                x: screen.client.l,
                y: screen.client.t,
            };
            let border = (
                outer.right - outer.left - client.right,
                outer.bottom - outer.top - client.bottom,
            );
            let area = rect(screen.work);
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

    /// 第一次 SetWindowPos 就会覆盖 Windows 记住的正常矩形。先保存最大化时的
    /// 整份放置信息（含原窗口位置、尺寸及显示状态），快速反转动画时只保存一次。
    fn unzoom_for_paper(h: HWND, host: &Host) {
        unsafe {
            if IsZoomed(h) == 0 {
                return;
            }
            let mut placement = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if host.zoomed.get().is_none() && GetWindowPlacement(h, &mut placement) != 0 {
                host.zoomed.set(Some(placement));
            }
            ShowWindow(h, SW_RESTORE);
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
                MORPH => {
                    if let Some((client, open)) = host.pending.take() {
                        unzoom_for_paper(h, host);
                        if let Some(s) = measure(h) {
                            let o = s.outer_for(client);
                            host.applied.set(open);
                            if o != s.outer {
                                SetWindowPos(
                                    h,
                                    std::ptr::null_mut(),
                                    o.l,
                                    o.t,
                                    o.w(),
                                    o.h(),
                                    SWP_NOACTIVATE | SWP_NOZORDER,
                                );
                            }
                        }
                    }
                    return 0;
                }
                REFIT => {
                    host.posted.set(false);
                    if host.moving.get() {
                        return 0;
                    }
                    if let Some(ratio) = aspect {
                        if IsIconic(h) != 0 {
                            return 0;
                        }
                        if host.envelope.get().is_none() {
                            unzoom_for_paper(h, host);
                        }
                        fit(h, ratio, None, host);
                    } else {
                        // 普通窗口不再使用贴图翻页包络。
                        host.envelope.set(None);
                        // 不用“外扩至整个工作区”冒充最大化，否则 IsZoomed 仍为假，
                        // 按钮显示单框，而且下一次还原只能回到同样大的矩形。
                        if let Some(placement) = host.zoomed.take() {
                            SetWindowPlacement(h, &placement);
                        }
                    }
                    return 0;
                }
                WM_GETMINMAXINFO if aspect.is_some() || host.moving.get() => {
                    // 660×470 只是带工具栏时的下限；窄长图不能被强制撑出空侧边。
                    let result = DefSubclassProc(h, msg, wp, lp);
                    (*(lp as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: 1, y: 1 };
                    return result;
                }
                WM_NCHITTEST if aspect.is_some() || host.moving.get() => return HTCLIENT as isize,
                WM_NCHITTEST => {
                    // Windows 先问命中再发 MouseMove。GPUI 0.3 按上一次悬停判定拖带，
                    // 快速从空白区移到按钮时首击会落在 HTCAPTION，被系统拿去拖窗。
                    // 仅纠正实际按钮内错误的拖带结果，顶边缩放、标题双击和贴边仍走原路。
                    let buttons = host.buttons.get();
                    let hit = DefSubclassProc(h, msg, wp, lp);
                    if hit == HTCAPTION as isize
                        && let Some(b) = buttons
                    {
                        // lParam 的两个分量都是有符号屏幕坐标，左侧副屏可能为负。
                        let mut p = POINT {
                            x: lp as i16 as i32,
                            y: (lp >> 16) as i16 as i32,
                        };
                        if ScreenToClient(h, &mut p) != 0
                            && (b.l..b.r).contains(&p.x)
                            && (b.t..b.b).contains(&p.y)
                        {
                            return HTCLIENT as isize;
                        }
                    }
                    return hit;
                }
                WM_SYSCOMMAND
                    if (aspect.is_some() || host.moving.get())
                        && matches!(wp as u32 & 0xfff0, SC_SIZE | SC_MAXIMIZE) =>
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
    fn surface_ratio(&self, id: TabId, cx: &App) -> f64 {
        self.split.as_ref().map_or_else(
            || self.content_ratio(id, cx),
            |s| {
                if s.stacked {
                    s.visible_ids()
                        .map(|i| self.content_ratio(i, cx).recip())
                        .sum::<f64>()
                        .recip()
                } else {
                    s.visible_ids().map(|i| self.content_ratio(i, cx)).sum()
                }
            },
        )
    }

    /// 反求普通客户区：扩展面板按窗口宽度取比例、查找栏有窄窗阈值。
    /// 只在 F10 事件求固定点，动画帧直接裁剪解出的端点，不反复测量控件。
    fn outer_target(&self, screen: Screen, dpi: f32, cx: &App) -> (BoxPx, ChromeSpec) {
        let p = screen.client;
        let mut k = p;
        let measure = |b: BoxPx| self.chrome_spec(b.w() as f32 / dpi, b.h() as f32 / dpi, true, cx);
        for _ in 0..16 {
            let spec = measure(k);
            let extra = self.split.as_ref().map_or((0., 0.), |s| {
                let n = s.panes.len() as f32;
                let gap = split::GAP * (n - 1.);
                if s.stacked {
                    (0., gap + n * spec.split_head)
                } else {
                    (gap, spec.split_head)
                }
            });
            let next = screen.clamp_client(p.expand(spec, dpi, extra));
            if next == k {
                break;
            }
            k = next;
        }
        (k, measure(k))
    }

    #[cfg(windows)]
    fn start_transition(&mut self, w: &Window, cx: &App) {
        let Some(screen) = native::snapshot(w) else {
            return;
        };
        let Some(id) = self.nav.reading() else { return };
        let entering = self.frame.bare;
        let dpi = w.scale_factor();
        let live = screen.client;
        let m = if let Some(mut m) = self.frame.transition.take() {
            // 快速连按不回滚到旧端点；以本次实测的屏幕坐标和最后已呈现的裁剪量掉头。
            // 两帧之间也可能已收到 MORPH；取原生提交的进度，而不是上次 render 的值。
            m.open = native::applied(w, m.open);
            m.start = m.open;
            m.from = live;
            m.entering = entering;
            m
        } else if entering {
            let viewport = self.chrome.reader.actual;
            self.frame.reference = (viewport.w, viewport.h);
            let ids = self
                .split
                .as_ref()
                .map_or_else(|| vec![id], |s| s.visible_ids().collect());
            let projections: Vec<_> = ids
                .into_iter()
                .filter_map(|id| {
                    let e = tab(cx, id);
                    if let Some(p) = e.picture() {
                        Some((id, p.index, p.projection()?))
                    } else if e.flow().is_none() {
                        let (page, rect) = e.pdf()?.paper_projection();
                        Some((id, page, rect))
                    } else {
                        None
                    }
                })
                .collect();
            let projection = projections
                .first()
                .filter(|_| self.split.is_none())
                .map(|p| p.2);
            let aspect = self.surface_ratio(id, cx);
            // 整图已在屏幕内时直接取实画边界。局部放大或分栏时从当前画布
            // 平滑收至等比内接矩形，不能拿包含工具栏的整个窗口做适页基准。
            let fits = projection.filter(|r| {
                r.x >= -0.5
                    && r.y >= -0.5
                    && r.x + r.w <= viewport.w + 0.5
                    && r.y + r.h <= viewport.h + 0.5
            });
            let (x, y, width, height) = if let Some(r) = fits {
                (r.x, r.y, r.w, r.h)
            } else {
                let h = viewport.h.min(viewport.w / aspect as f32);
                let width = h * aspect as f32;
                ((viewport.w - width) * 0.5, (viewport.h - h) * 0.5, width, h)
            };
            let l = live.l + ((viewport.x + x) * dpi).round() as i32;
            let t = live.t + ((viewport.y + y) * dpi).round() as i32;
            let paper = screen.clamp_client(BoxPx {
                l,
                t,
                r: l + (width * dpi).round().max(1.) as i32,
                b: t + (height * dpi).round().max(1.) as i32,
            });
            let stacked = self.split.as_ref().is_some_and(|s| s.stacked);
            let projections = projections
                .into_iter()
                .map(|(id, page, normal)| {
                    let paper_height = if stacked {
                        paper.w() as f64 / self.content_ratio(id, cx)
                    } else {
                        paper.h() as f64
                    } / dpi as f64;
                    Projection {
                        id,
                        page,
                        normal,
                        paper_height,
                    }
                })
                .collect();
            let spec = self.chrome.spec;
            Transition {
                spec,
                normal: live,
                paper,
                from: live,
                start: 1.,
                open: 1.,
                entering,
                projections,
            }
        } else {
            let (normal, spec) = self.outer_target(screen, dpi, cx);
            Transition {
                spec,
                normal,
                paper: live,
                from: live,
                start: 0.,
                open: 0.,
                entering,
                projections: Vec::new(),
            }
        };
        // 不让前一次待发的原生消息在反转后覆盖新的起点。
        native::begin(w, m.start);
        self.ui.chrome_open = anim::Tween::at(m.start);
        self.frame.transition = Some(m);
    }

    fn advance_transition(&mut self, w: &Window, cx: &App, frame: &mut anim::Frame) {
        let bare = self.frame.bare;
        let target = f32::from(!bare);
        let Some(m) = &mut self.frame.transition else {
            self.ui.chrome_open = anim::Tween::at(target);
            return;
        };
        if m.entering == bare {
            let open = self
                .ui
                .chrome_open
                .to(target, if bare { 185 } else { 200 }, frame);
            let progress = if m.start == target {
                1.
            } else {
                (open - m.start) / (target - m.start)
            };
            let client = m.from.lerp(if bare { m.paper } else { m.normal }, progress);
            #[cfg(windows)]
            {
                m.open = native::advance(w, client, open);
            }
            #[cfg(not(windows))]
            {
                m.open = open;
            }
            if m.open != target {
                // 末帧也要等待原生边界提交；不能让布局比 WM_SIZE 提前一帧。
                w.request_animation_frame();
                return;
            }
        }
        self.frame.transition = None;
        self.frame.geometry = None;
        #[cfg(windows)]
        native::finish(
            w,
            self.nav
                .reading()
                .filter(|_| bare)
                .map(|i| self.surface_ratio(i, cx)),
        );
    }

    pub fn flow_scale(&self, w: &Window) -> f32 {
        if self.frame.bare && !self.frame.moving() && self.frame.reference.0 > 0. {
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
        let n = self.split.as_ref().map_or(1, |s| s.panes.len());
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
        if let Some((page, (x, y, height))) = self.frame.projection(id) {
            // 原行的屏幕投影逐步贴向新窗口，不能逐帧把拟合结果再当作输入。
            s.freeze();
            s.fitted = None;
            s.dimensions = dims;
            s.focus_page(page);
            let row = s.layout.row_of(page);
            let z = height / s.layout.row_bounds(row, 1.).height;
            s.view.zoom_at(&s.layout, (0., 0.), z);
            let r = s.layout.row_bounds(row, s.view.zoom());
            s.view.scroll_x = r.x - x;
            s.view.scroll_y = r.y - y;
            return s.view.clone();
        }
        if !self.frame.bare || self.frame.moving() {
            s.resize_view(dims);
            return s.frame(now);
        }
        let page = s.current();
        // 无边框里已经按纸面实时重算了比例，退出后作为手动缩放继续使用。
        s.fitted = None;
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
    pub fn sync_frame(&mut self, w: &Window, cx: &mut App, frame: &mut anim::Frame) {
        self.advance_transition(w, cx, frame);
        let size = w.viewport_size();
        self.frame.tiny = size.width < px(260.) || size.height < px(180.);
        // 普通模式始终不透明。仅在进入/退出图片贴图时切换系统合成方式，
        // 不逐帧修改 DWM，也不把棋盘或主题底色烘进图片。
        let transparent = (self.frame.bare || self.frame.moving())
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
        if self.frame.moving() {
            return;
        }
        let desired = self.frame.bare.then_some(window_prefs(w, cx).window_shadow);
        let geom = self.nav.reading().filter(|_| self.frame.bare).map(|id| {
            let ratio = self.surface_ratio(id, cx);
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
            #[cfg(windows)]
            self.start_transition(w, cx);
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
            || self.frame.moving()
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
}

#[test]
fn fit_portrait_and_landscape_inside_work_area() {
    assert_eq!(size_for(2., 1200., 900., 1920., 1080., 1.), (1200, 600));
    assert_eq!(size_for(0.5, 1200., 900., 1920., 1080., 1.), (450, 900));
    assert_eq!(size_for(0.5, 450., 900., 1920., 1080., 2.), (540, 1080));
    assert_eq!(size_for(1., 450., 450., 1920., 1080., 0.1), (108, 108));
}

#[test]
fn screen_clamp_translates_before_clipping_and_preserves_native_border() {
    let screen = Screen {
        outer: BoxPx {
            l: -802,
            t: 87,
            r: -190,
            b: 605,
        },
        client: BoxPx {
            l: -800,
            t: 100,
            r: -200,
            b: 600,
        },
        work: BoxPx {
            l: -1920,
            t: 0,
            r: 0,
            b: 1040,
        },
    };
    let p = BoxPx {
        l: -850,
        t: -10,
        r: -140,
        b: 700,
    };
    let shifted = screen.clamp_client(p);
    assert_eq!(
        shifted,
        BoxPx {
            l: -850,
            t: 13,
            r: -140,
            b: 723
        }
    );
    assert_eq!(screen.outer_for(shifted).t, 0);
    let oversized = screen.clamp_client(BoxPx {
        l: -2200,
        t: -500,
        r: 10,
        b: 1200,
    });
    assert_eq!(screen.outer_for(oversized), screen.work);
    let mid = screen.client.lerp(shifted, 0.5);
    assert_eq!(mid.lerp(screen.client, 0.), mid);
}

#[test]
fn letterboxed_picture_keeps_screen_anchor_during_all_frames() {
    let p = Projection {
        id: 1,
        page: 0,
        normal: Rect {
            x: 0.,
            y: 200.,
            w: 800.,
            h: 400.,
        },
        paper_height: 400.,
    };
    for open in [0., 0.25, 0.5, 0.75, 1.] {
        let (_, y, h) = p.sample(open);
        // HWND 顶边同时收进工具栏和留白；画布起点随剩余 chrome 下移。
        let client_y = (78. + 200.) * (1. - open);
        assert_eq!(client_y + 78. * open + y as f32, 278.);
        assert_eq!(h, 400.);
    }
}
