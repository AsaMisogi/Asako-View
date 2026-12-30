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
    #[cfg(windows)]
    paper_page: Option<(TabId, usize)>,
    #[cfg(all(windows, feature = "smoke"))]
    pub paper_settled: usize,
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

/// 物理像素只在投影的最后一步取整。滚轮消息可以远快于显示器刷新，
/// 下一格必须叠到连续目标上，不能把上一次 SetWindowPos 的整数结果再乘一遍。
#[derive(Clone, Copy)]
struct PaperZoom {
    height: f64,
    target: f64,
    ratio: f64,
    point: (f64, f64),
    anchor: (f64, f64),
    at: Instant,
    direct: bool,
    generation: usize,
    pending: Option<BoxPx>,
}
impl PaperZoom {
    fn begin(s: Screen, ratio: f64, now: Instant, generation: usize) -> Self {
        let height = s.client.h() as f64;
        Self {
            height,
            target: height,
            ratio,
            point: (0., 0.),
            anchor: (0., 0.),
            at: now,
            direct: false,
            generation,
            pending: None,
        }
    }
    fn aim(&mut self, s: Screen, point: (f64, f64), factor: f64, fixed: bool, direct: bool) {
        let c = s.client;
        let p = if fixed {
            (c.l as f64, c.t as f64)
        } else {
            point
        };
        if p != self.point || self.height == self.target {
            self.point = p;
            self.anchor = (
                (p.0 - c.l as f64) / c.w() as f64,
                (p.1 - c.t as f64) / c.h() as f64,
            );
        }
        let mw = (s.work.w() - s.outer.w() + c.w()).max(1) as f64;
        let mh = (s.work.h() - s.outer.h() + c.h()).max(1) as f64;
        self.target = limit_height(self.target * factor, self.ratio, mw, mh);
        self.direct = direct;
    }
    fn sample(&mut self, s: Screen, now: Instant, reduced: bool) -> BoxPx {
        let dt = now.saturating_duration_since(self.at).as_secs_f64();
        self.at = now;
        self.height += (self.target - self.height) * (1. - (-dt / 0.055).exp());
        if self.direct || reduced || (self.target - self.height).abs() * self.ratio.max(1.) < 0.25 {
            self.height = self.target;
        }
        let w = (self.height * self.ratio).round().max(1.) as i32;
        let h = self.height.round().max(1.) as i32;
        let l = (self.point.0 - self.anchor.0 * w as f64).round() as i32;
        let t = (self.point.1 - self.anchor.1 * h as f64).round() as i32;
        s.clamp_client(BoxPx {
            l,
            t,
            r: l + w,
            b: t + h,
        })
    }
    fn reverse(self, f: f64) -> bool {
        (self.target - self.height) * (f - 1.) < 0.
    }
}
fn limit_height(h: f64, ratio: f64, mw: f64, mh: f64) -> f64 {
    let limit = mh.min(mw / ratio);
    h.clamp(108f64.max(108. / ratio).min(limit), limit)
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

    pub(crate) fn ready_for_fullscreen(&self, w: &Window) -> bool {
        if !self.normal_geometry() {
            return false;
        }
        // 从最大化进入贴图时，最后一次 REFIT 还要在消息泵里归还 WINDOWPLACEMENT。
        #[cfg(windows)]
        if native::restoring(w) {
            return false;
        }
        true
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
pub(crate) use native::{install, reset_title_buttons, title_buttons};

pub(crate) fn tracking(w: &Window) -> bool {
    #[cfg(windows)]
    {
        native::tracking(w)
    }
    #[cfg(not(windows))]
    {
        let _ = w;
        false
    }
}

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
    const PAPER: u32 = WM_APP + 44;
    #[derive(Default)]
    struct Host {
        aspect: Cell<Option<f64>>,
        zoom: Cell<Option<PaperZoom>>,
        generation: Cell<usize>,
        settled: Cell<usize>,
        wake: std::cell::OnceCell<async_channel::Sender<()>>,
        // 只记录该 HWND 最后画出的系统按钮区，不共用其他窗口的 DPI 或按钮宽度。
        buttons: [Cell<Option<BoxPx>>; 4],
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

    pub(crate) fn reset_title_buttons(w: &Window) {
        if let Some(h) = hwnd(w) {
            with_host(h, |host| {
                for b in &host.buttons {
                    b.set(None);
                }
            });
        }
    }

    /// 从最终布局取得物理客户区矩形，适应独立设置窗、窄窗双按钮及不同缩放比例。
    /// 在 paint 中只更新 Cell，不向 GPUI 反向派发鼠标消息。
    pub(crate) fn title_buttons(slot: usize, b: Bounds<Pixels>, w: &Window) {
        let Some(h) = hwnd(w) else { return };
        let physical = |p: Pixels| (f32::from(p) * w.scale_factor()).round() as i32;
        with_host(h, |host| {
            host.buttons[slot].set(Some(BoxPx {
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
                host.cancel();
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

    impl Host {
        fn cancel(&self) {
            self.zoom.set(None);
            self.generation.set(self.generation.get().wrapping_add(1));
        }
        fn notify(&self) {
            if let Some(tx) = self.wake.get() {
                let _ = tx.try_send(());
            }
        }
        fn aim(&self, h: HWND, ratio: f64, point: Option<(f64, f64)>, factor: f64, direct: bool) {
            if !self.wheel.get()
                || self.grip.get().is_some()
                || self.moving.get()
                || !factor.is_finite()
                || factor <= 0.
                || factor == 1.
                || !ratio.is_finite()
                || ratio <= 0.
                || unsafe { IsIconic(h) != 0 }
            {
                return;
            }
            let Some(s) = measure(h) else { return };
            let c = s.client;
            let point = point.unwrap_or((
                c.l as f64 + c.w() as f64 / 2.,
                c.t as f64 + c.h() as f64 / 2.,
            ));
            // 掉头从已显示的尺寸起跳，同时作废尚未送达的旧方向消息。
            let mut z = match self.zoom.get() {
                Some(z) if z.ratio == ratio && !z.reverse(factor) => z,
                _ => {
                    self.cancel();
                    PaperZoom::begin(s, ratio, Instant::now(), self.generation.get())
                }
            };
            z.aim(s, point, factor, self.fixed.get(), direct);
            self.zoom.set(Some(z));
            self.notify();
        }
    }

    // 容量一只合并唤醒，不合并/丢弃滚轮行程。HWND 销毁时发送端随 Host 释放。
    pub(crate) fn install(w: &Window, cx: &Context<WorkspaceWindow>) {
        let Some(h) = hwnd(w) else { return };
        let (tx, rx) = async_channel::bounded(1);
        with_host(h, |host| {
            let _ = host.wake.set(tx);
        });
        cx.spawn_in(w, async move |view, cx| {
            while rx.recv().await.is_ok() {
                if view.update_in(cx, |_, _, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
    }
    pub(super) fn restoring(w: &Window) -> bool {
        let mut restoring = false;
        if let Some(h) = hwnd(w) {
            with_host(h, |host| {
                restoring = host.zoomed.get().is_some() && host.posted.get()
            });
        }
        restoring
    }
    pub(super) fn tracking(w: &Window) -> bool {
        let Some(h) = hwnd(w) else { return false };
        let mut data = 0;
        unsafe {
            GetWindowSubclass(h, Some(surface), 3, &mut data) != 0
                && (*(data as *const Host)).zoom.get().is_some()
        }
    }
    pub(super) fn relative(w: &Window, factor: f64, point: Option<Point<Pixels>>) {
        let Some(h) = hwnd(w) else { return };
        with_host(h, |host| {
            let Some(ratio) = host.aspect.get() else {
                return;
            };
            let anchor = point.and_then(|p| {
                let c = measure(h)?.client;
                Some((
                    c.l as f64 + (f32::from(p.x) * w.scale_factor()) as f64,
                    c.t as f64 + (f32::from(p.y) * w.scale_factor()) as f64,
                ))
            });
            host.aim(h, ratio, anchor, factor, point.is_some());
        });
    }
    pub(super) fn tick(w: &Window, frame: &anim::Frame, changed: bool) -> usize {
        let Some(h) = hwnd(w) else { return 0 };
        let mut settled = 0;
        with_host(h, |host| {
            settled = host.settled.get();
            if changed || unsafe { IsIconic(h) != 0 } {
                host.cancel();
                return;
            }
            let Some(mut z) = host.zoom.get() else { return };
            let Some(s) = measure(h) else {
                host.cancel();
                return;
            };
            let rect = z.sample(s, frame.now, frame.reduced);
            if rect == s.client && z.pending.is_none() && z.height == z.target {
                let edge = s.client.h().max(s.client.w()) as f64;
                host.envelope.set(Some((edge, edge)));
                host.zoom.set(None);
                settled = z.generation;
                host.settled.set(settled);
                return;
            }
            // 最新值单槽。未达到半像素时即便本轮无需移动也要继续采样。
            let post = z.pending.is_none() && rect != s.client;
            if post || z.pending.is_some() {
                z.pending = Some(rect);
            }
            host.zoom.set(Some(z));
            if post && unsafe { PostMessageW(h, PAPER, z.generation, 0) == 0 } {
                host.cancel();
                return;
            }
            w.request_animation_frame();
        });
        settled
    }

    // REFIT 只负责换比例。与滚轮共用不对称边框和工作区约束。
    fn fit(h: HWND, aspect: f64, host: &Host) {
        let Some(s) = measure(h) else { return };
        host.cancel();
        let c = s.client;
        let (cw, ch) = (c.w() as f64, c.h() as f64);
        let base = host.envelope.get().unwrap_or((cw, ch));
        host.envelope.set(Some(base));
        let mw = (s.work.w() - s.outer.w() + c.w()).max(1) as f64;
        let mh = (s.work.h() - s.outer.h() + c.h()).max(1) as f64;
        let (width, height) = size_for(aspect, base.0, base.1, mw, mh, 1.);
        let a = if host.fixed.get() { 0. } else { 0.5 };
        let l = c.l + ((cw - width as f64) * a).round() as i32;
        let t = c.t + ((ch - height as f64) * a).round() as i32;
        let o = s.outer_for(s.clamp_client(BoxPx {
            l,
            t,
            r: l + width,
            b: t + height,
        }));
        if o != s.outer {
            unsafe {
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
                WM_ERASEBKGND if aspect.is_some() && !host.moving.get() => return 1,
                WM_DPICHANGED | WM_ENTERSIZEMOVE | WM_DISPLAYCHANGE => host.cancel(),
                WM_SIZE if wp == SIZE_MINIMIZED as usize => host.cancel(),
                PAPER => {
                    let Some(mut z) = host.zoom.get().filter(|z| z.generation == wp) else {
                        return 0;
                    };
                    let Some(client) = z.pending.take() else {
                        return 0;
                    };
                    if !host.wheel.get()
                        || aspect != Some(z.ratio)
                        || host.moving.get()
                        || IsIconic(h) != 0
                    {
                        host.cancel();
                        return 0;
                    }
                    host.zoom.set(Some(z));
                    let Some(s) = measure(h) else {
                        host.cancel();
                        return 0;
                    };
                    let o = s.outer_for(client);
                    if o != s.outer {
                        // WM_SIZE 会同步进入平台代码。返回后必须重新取得 Host，不能跨重入
                        // 持有可变借用，或覆盖 DPI 消息/新手势已经更新的代次。
                        let ok = SetWindowPos(
                            h,
                            std::ptr::null_mut(),
                            o.l,
                            o.t,
                            o.w(),
                            o.h(),
                            SWP_NOACTIVATE | SWP_NOZORDER,
                        );
                        let mut current = 0;
                        if GetWindowSubclass(h, Some(surface), id, &mut current) == 0
                            || current != data
                        {
                            return 0;
                        }
                        if host.generation.get() == wp
                            && (ok == 0 || measure(h).is_none_or(|s| s.client != client))
                        {
                            host.cancel();
                        }
                    }
                    // tick 已请求下一帧；不要在 WM_SIZE 之外又主动制造一次绘制。
                    return 0;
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
                        fit(h, ratio, host);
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
                // 非客户区的右击不会到达 GPUI。只转发标题留白的右键，左键拖窗和双击仍交给系统。
                WM_NCRBUTTONDOWN | WM_NCRBUTTONUP
                    if wp == HTCAPTION as usize && host.buttons[1].get().is_some() =>
                {
                    let mut p = POINT {
                        x: lp as i16 as i32,
                        y: (lp >> 16) as i16 as i32,
                    };
                    if ScreenToClient(h, &mut p) != 0 {
                        let point = p.x as u16 as isize | ((p.y as u16 as isize) << 16);
                        let down = msg == WM_NCRBUTTONDOWN;
                        return SendMessageW(
                            h,
                            if down { WM_RBUTTONDOWN } else { WM_RBUTTONUP },
                            if down { 2 } else { 0 },
                            point,
                        );
                    }
                }
                WM_NCHITTEST if aspect.is_some() || host.moving.get() => return HTCLIENT as isize,
                WM_NCHITTEST => {
                    // Windows 先问命中再发 MouseMove。GPUI 0.3 按上一次悬停判定拖带，
                    // 快速从空白区移到按钮时首击会落在 HTCAPTION，被系统拿去拖窗。
                    // 仅纠正实际按钮内错误的拖带结果，顶边缩放、标题双击和贴边仍走原路。
                    let buttons = host.buttons.each_ref().map(Cell::get);
                    let hit = DefSubclassProc(h, msg, wp, lp);
                    if hit == HTCAPTION as isize {
                        // lParam 的两个分量都是有符号屏幕坐标，左侧副屏可能为负。
                        let mut p = POINT {
                            x: lp as i16 as i32,
                            y: (lp >> 16) as i16 as i32,
                        };
                        if ScreenToClient(h, &mut p) != 0
                            && buttons
                                .iter()
                                .flatten()
                                .any(|b| (b.l..b.r).contains(&p.x) && (b.t..b.b).contains(&p.y))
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
                        host.aim(
                            h,
                            ratio,
                            Some((p.x as f64, p.y as f64)),
                            2f64.powf(steps / 4.6),
                            false,
                        );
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
            host.cancel();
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
            host.cancel();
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
    let height = limit_height((w / ratio).min(h) * factor, ratio, mw, mh);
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
                let rail = s.rail_inset(
                    spec.solve().pane_host,
                    self.preferences(cx).minimap_rail,
                    cx,
                );
                if s.stacked {
                    (rail, gap + n * spec.split_head)
                } else {
                    (gap + rail, spec.split_head)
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
        #[cfg(windows)]
        {
            let page = self.nav.reading().filter(|_| self.frame.bare).map(|id| {
                let entry = tab(cx, id);
                (
                    id,
                    entry
                        .picture()
                        .map_or_else(|| entry.pdf().map_or(0, |s| s.current()), |p| p.index),
                )
            });
            let changed = page != self.frame.paper_page;
            self.frame.paper_page = page;
            if page.is_some() {
                let _settled = native::tick(w, frame, changed);
                #[cfg(feature = "smoke")]
                {
                    self.frame.paper_settled = _settled;
                }
            }
        }
        if self.frame.applied != desired {
            self.frame.applied = desired;
            #[cfg(windows)]
            native::shadow(w, desired);
        }
    }
    pub(crate) fn paper_scale(
        &self,
        w: &Window,
        factor: f64,
        point: Option<Point<Pixels>>,
    ) -> bool {
        #[cfg(windows)]
        if self.frame.bare && self.nav.reading().is_some() {
            if !self.frame.moving() && self.modal == Modal::None && self.closing.is_none() {
                native::relative(w, factor, point);
            }
            return true;
        }
        false
    }
    pub fn toggle_window(&mut self, cmd: Cmd, w: &Window, cx: &mut Context<Self>) {
        if cmd == Cmd::Borderless {
            self.frame.bare = !self.frame.bare;
            self.canvas_clicks = Default::default();
            if self.frame.bare {
                for id in self.nav.tabs.iter().copied() {
                    if self.nav.reading() == Some(id)
                        || self
                            .split
                            .as_ref()
                            .is_some_and(|s| s.visible_ids().any(|i| i == id))
                    {
                        tab_mut(cx, id).end_inspection();
                    }
                }
            }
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

#[test]
fn paper_zoom_tracks_fractional_wheels_anchor_reverse_and_dpi() {
    let now = Instant::now();
    for dpi in [1., 1.25, 1.5] {
        let client = BoxPx {
            l: -1700,
            t: 200,
            r: -1700 + (800. * dpi) as i32,
            b: 200 + (600. * dpi) as i32,
        };
        let s = Screen {
            client,
            outer: BoxPx {
                l: client.l - 3,
                t: client.t - 10,
                r: client.r + 9,
                b: client.b + 2,
            },
            work: BoxPx {
                l: -2560,
                t: 0,
                r: 0,
                b: 1600,
            },
        };
        let point = (client.l as f64 + 200. * dpi, client.t as f64 + 300. * dpi);
        let mut whole = PaperZoom::begin(s, 4. / 3., now, 1);
        let mut fine = whole;
        let f = 2f64.powf(1. / 4.6);
        whole.aim(s, point, f, false, false);
        for _ in 0..8 {
            fine.aim(s, point, 2f64.powf(0.125 / 4.6), false, false);
        }
        assert!((whole.target - fine.target).abs() < 1e-8);
        let mut displayed = s;
        for ms in [16, 32, 48, 64] {
            let rect = fine.sample(displayed, now + Duration::from_millis(ms), false);
            assert!(rect.h() > displayed.client.h() && (rect.h() as f64) < fine.target);
            assert!((rect.l as f64 + 0.25 * rect.w() as f64 - point.0).abs() <= 1.);
            assert!((rect.t as f64 + 0.5 * rect.h() as f64 - point.1).abs() <= 1.);
            displayed.outer = displayed.outer_for(rect);
            displayed.client = rect;
        }
        assert!(fine.reverse(1. / f));
        let mut reverse = PaperZoom::begin(displayed, 4. / 3., now, 2);
        reverse.aim(displayed, point, 1. / f, false, false);
        assert!(
            reverse
                .sample(displayed, now + Duration::from_millis(16), false)
                .h()
                < displayed.client.h()
        );
        assert_eq!(
            whole.sample(s, now, true),
            fine.sample(displayed, now + Duration::from_secs(1), false)
        );
        let mut fixed = PaperZoom::begin(s, 4. / 3., now, 3);
        fixed.aim(s, point, 0.8, true, true);
        let rect = fixed.sample(s, now, false);
        assert_eq!(
            (rect.l, rect.t, rect.h()),
            (client.l, client.t, (480. * dpi) as i32)
        );
    }
}

/// 独立真窗测试：从桌面最终合成结果取本测试纯色图片的中心点。隐藏窗口和
/// render_to_image 都不会经过 Present，不能用于判断缩放时是否整帧露底。
#[cfg(all(test, windows))]
#[test]
#[ignore = "需独立 Windows 桌面及 GPUI 消息循环"]
fn visible_paper_zoom_roundtrip() -> anyhow::Result<()> {
    run_visible_paper_zoom(false)
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "需独立 Windows 桌面及 GPUI 消息循环"]
fn visible_paper_zoom_reduced() -> anyhow::Result<()> {
    run_visible_paper_zoom(true)
}

#[cfg(all(test, windows))]
fn run_visible_paper_zoom(reduced: bool) -> anyhow::Result<()> {
    use anyhow::ensure;
    use windows_sys::Win32::{
        Foundation::POINT,
        Graphics::Gdi::{GetDC, GetPixel, ReleaseDC},
        UI::WindowsAndMessaging::*,
    };
    crate::window::native_tests::run(async move |reader, cx| {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("solid.png");
        image::RgbaImage::from_pixel(1200, 900, image::Rgba([35, 182, 100, 255])).save(&file)?;
        let h = reader.update(cx, |v, w, cx| {
            state(cx).config.reduce_motion = reduced;
            w.resize(size(px(850.), px(700.)));
            v.add_picture(file, true, false, None, w, cx);
            let h = hwnd(w).unwrap();
            unsafe {
                ShowWindow(h, SW_SHOWNOACTIVATE);
                SetWindowPos(
                    h,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            h
        })?;
        let begin = Instant::now();
        let wait = async |cx: &mut gpui::AsyncApp| {
            cx.background_executor()
                .timer(Duration::from_millis(12))
                .await;
            ensure!(begin.elapsed() < Duration::from_secs(12), "真窗缩放超时");
            Ok::<(), anyhow::Error>(())
        };
        while !reader.update(cx, |v, _, cx| {
            v.nav
                .reading()
                .and_then(|id| tab(cx, id).picture()?.aspect())
                .is_some()
        })? {
            wait(cx).await?;
        }
        reader.update(cx, |v, w, cx| v.act(Cmd::Borderless, w, cx))?;
        while reader.update(cx, |v, _, _| v.frame.moving())? {
            wait(cx).await?;
        }
        let sample = |cx: &mut gpui::AsyncApp| -> anyhow::Result<_> {
            let (rect, busy) = reader.update(cx, |_, w, _| {
                (native::snapshot(w).unwrap().client, tracking(w))
            })?;
            let p = POINT {
                x: rect.l + rect.w() / 2,
                y: rect.t + rect.h() / 2,
            };
            unsafe {
                let owns_center = WindowFromPoint(p) == h;
                let dc = GetDC(std::ptr::null_mut());
                let color = GetPixel(dc, p.x, p.y);
                ReleaseDC(std::ptr::null_mut(), dc);
                let green = (color >> 8) & 255;
                let visible = green > 130 && (color & 255) < 90 && (color >> 16) < 150;
                if busy && (!owns_center || !visible) {
                    eprintln!("客户区 {rect:?}，采样点归属本窗口={owns_center}，BGR={color:08x}");
                }
                Ok((rect, busy, owns_center && visible))
            }
        };
        while !sample(cx)?.2 {
            wait(cx).await?;
        }
        let (initial, _, _) = sample(cx)?;
        let mut unique = vec![initial.h()];
        let mut frames = 0;
        let lp = ((initial.l + initial.w() / 2) as u16 as isize)
            | (((initial.t + initial.h() / 2) as u16 as isize) << 16);
        for _ in 0..8 {
            unsafe {
                PostMessageW(h, WM_MOUSEWHEEL, (-15i16 as u16 as usize) << 16, lp);
            }
        }
        loop {
            wait(cx).await?;
            let (r, busy, ok) = sample(cx)?;
            ensure!(ok, "缩放期间中心像素露底，尺寸 {r:?}");
            frames += 1;
            if r.h() != *unique.last().unwrap() {
                unique.push(r.h());
            }
            if !busy && r.h() < initial.h() {
                break;
            }
        }
        eprintln!("可见桌面采样 {frames} 次，客户区高度：{unique:?}");
        ensure!(unique.windows(2).all(|a| a[1] < a[0]));
        if reduced || cx.update(|cx| cx.reduce_motion()) {
            ensure!(unique.len() == 2, "减少动态效果应直达目标");
        } else {
            ensure!(unique.len() > 2, "正常缩放应有可见的中间帧");
        }
        let end = *unique.last().unwrap();
        ensure!((end as f64 - initial.h() as f64 * 2f64.powf(-1. / 4.6)).abs() <= 1.);
        reader.update(cx, |v, w, cx| v.act(Cmd::Scale(1.5), w, cx))?;
        loop {
            wait(cx).await?;
            let (rect, busy, visible) = sample(cx)?;
            ensure!(visible, "反向放大期间中心像素露底：{rect:?}");
            if !busy && rect.h() > end {
                eprintln!("反向放大完成，高度 {}", rect.h());
                break;
            }
        }
        Ok(())
    })
}
