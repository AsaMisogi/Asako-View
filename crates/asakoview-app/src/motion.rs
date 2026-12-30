//! view 是完整输入的落点，Motion 只保存还在追赶它的显示态。
//! 滚轮事件和绘制共用一只单调时钟；没有分段时长或需要续接的速度。
use super::*;
use std::collections::VecDeque;

const SCROLL_TAU: f64 = 0.050;
const ZOOM_TAU: f64 = 0.055;
const FLING_TAU: f64 = 0.068;
const SNAP: f64 = 0.25;
type XY = (f64, f64);

/// 125Hz 鼠标约每 8ms 送一个点，60Hz 屏幕每帧会收到 2 或 3 个点。
/// 直接显示最后一点时，匀速拖动也会周期性多走半步。只对连续同向的抓手
/// 移动，在相邻的两个真实位置之间按帧时刻取样，最多回看 8ms，不预测未来。
/// 只影响画面；命中、松手、书签、甩动速度仍以原始输入为准。
#[derive(Default)]
pub struct PanSamples {
    last: Option<(Instant, XY)>,
    delta: XY,
    span: f64,
}
impl PanSamples {
    pub fn push(&mut self, now: Instant, point: XY) {
        let Some((then, old)) = self.last.replace((now, point)) else {
            return;
        };
        let d = (point.0 - old.0, point.1 - old.1);
        let dt = now.saturating_duration_since(then).as_secs_f64();
        // 低速点动、长停顿和换向直接跟手。合并的消息不可用作速度样本。
        self.span = if (0.001..=0.012).contains(&dt) && d.0 * self.delta.0 + d.1 * self.delta.1 > 0.
        {
            dt
        } else {
            0.
        };
        self.delta = d;
    }

    pub fn at(&self, now: Instant) -> Option<XY> {
        let (last, (x, y)) = self.last?;
        let back = self.span.min(0.008) - now.saturating_duration_since(last).as_secs_f64();
        if back <= 0. {
            return None;
        }
        let f = back / self.span;
        Some((x - self.delta.0 * f, y - self.delta.1 * f))
    }
}

/// GPUI 在 Windows 已把 WM_MOUSEWHEEL 乘以「每格滚动行数」；Shift 和横轮则是字符数。
/// 只读系统参数，还原物理格数，保留高精度滚轮的小数格与同一事件合并的多格。
/// 使用 1 秒短 TTL 线程局部缓存减少高频滚轮的 Win32 系统调用。
pub fn notches(lines: f32, horizontal: bool) -> f64 {
    if lines == 0. {
        return 0.;
    }
    #[cfg(windows)]
    {
        use std::cell::Cell;
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        thread_local! {
            static CACHE: Cell<(Instant, u32, u32)> = Cell::new((
                Instant::now()
                    .checked_sub(Duration::from_secs(10))
                    .unwrap_or_else(Instant::now),
                0,
                0,
            ));
        }
        let now = Instant::now();
        let count = CACHE.with(|slot| {
            let (at, mut v_lines, mut h_chars) = slot.get();
            if now.saturating_duration_since(at) >= Duration::from_secs(1) {
                let mut v = 0u32;
                let mut h = 0u32;
                // SAFETY: 两个 GET 操作都只写入一个 UINT，不发送设置变更。
                if unsafe {
                    SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, (&raw mut v).cast(), 0)
                } != 0
                {
                    v_lines = v;
                }
                if unsafe {
                    SystemParametersInfoW(SPI_GETWHEELSCROLLCHARS, 0, (&raw mut h).cast(), 0)
                } != 0
                {
                    h_chars = h;
                }
                slot.set((now, v_lines, h_chars));
            }
            if horizontal { h_chars } else { v_lines }
        });
        if count > 0 {
            return wheel_notches(lines, count);
        }
    }
    let _ = horizontal;
    lines as f64
}

/// gpui_platform_windows 0.3.0 的 events.rs 会直接乘上系统值转成的 f32，
/// 包括「一次滚动一个屏幕」的 u32::MAX。反算必须用同一系数，否则一格会翻多页。
#[cfg(any(windows, test))]
fn wheel_notches(lines: f32, per_notch: u32) -> f64 {
    f64::from(lines) / f64::from(per_notch as f32)
}

#[test]
fn windows_wheel_preference_does_not_change_page_count() {
    for unit in [1, 3, 7, u32::MAX] {
        for n in [-3., -0.25, 0.5, 1.] {
            assert_eq!(wheel_notches(n * unit as f32, unit), f64::from(n));
        }
    }
}

fn base_step(span: f64) -> f64 {
    (span * 0.145).clamp(96., 132.)
}

#[derive(Default)]
pub(crate) struct Wheel {
    samples: VecDeque<(Instant, f64)>,
}

impl Wheel {
    pub(crate) fn step(&mut self, now: Instant, count: f64, span: f64) -> f64 {
        let base = count * base_step(span);
        if count == 0. {
            return 0.;
        }
        // 碎格始终原速。换向从零起步，合包不为自身加速。
        if self.samples.back().is_some_and(|&(_, d)| d * count < 0.) {
            self.samples.clear();
        }
        if count.abs() < 1. {
            self.samples.clear();
            return base;
        }
        let age = |t| now.saturating_duration_since(t).as_secs_f64();
        while self.samples.front().is_some_and(|&(t, _)| age(t) >= 0.120) {
            self.samples.pop_front();
        }
        // 120ms 线性淡出窗，权重面积 60ms。同一时间戳的脉冲视作一包。
        let history: f64 = self
            .samples
            .iter()
            .filter(|&&(t, _)| t < now)
            .map(|&(t, d)| d.abs() * (1. - age(t) / 0.120))
            .sum();
        if let Some((t, d)) = self.samples.back_mut()
            && *t == now
        {
            *d += count;
        } else {
            self.samples.push_back((now, count));
        }
        // 只给连续快滚加至多 60% 助力，基础路程不打折。
        let fast = (history / 0.060 - 6.).max(0.);
        base * (1. + 0.6 * fast * fast / (fast * fast + 20. * 20.))
    }
}

#[derive(Default)]
pub struct Kinetics {
    /// 只在传统模式触边时累计碎格；与连续滚动的速度采样完全分离。
    turn: TurnInput,
    x: Wheel,
    y: Wheel,
    /// 只记实际走过的路程，不能用鼠标越过页边的位移产生虚假甩动。
    trail: VecDeque<(Instant, XY)>,
}
#[derive(Default)]
struct TurnInput {
    fraction: f64,
    last: Option<Instant>,
    turned: Option<(Instant, bool)>,
}
impl TurnInput {
    fn feed(&mut self, count: f64, now: Instant) -> bool {
        let forward = count > 0.;
        if self.fraction * count < 0.
            || self
                .last
                .is_some_and(|t| now.saturating_duration_since(t) > Duration::from_millis(200))
        {
            self.fraction = 0.;
        }
        self.last = Some(now);
        // 同一手势末尾常带紧邻的重复包。只保护同向切页，立即反向仍然有效。
        if self.turned.is_some_and(|(t, d)| {
            d == forward && now.saturating_duration_since(t) < Duration::from_millis(28)
        }) {
            return false;
        }
        self.fraction += count;
        if self.fraction.abs() + 1e-6 < 1. {
            return false;
        }
        self.fraction = self.fraction.fract();
        if self.fraction.abs() > 1. - 1e-6 {
            self.fraction = 0.;
        }
        self.turned = Some((now, forward));
        true
    }
}

impl Kinetics {
    fn track(&mut self, time: Instant, p: XY) {
        while self
            .trail
            .front()
            .is_some_and(|(t, _)| time.saturating_duration_since(*t).as_millis() > 80)
        {
            self.trail.pop_front();
        }
        if let [.., (_, a), (_, b)] = self.trail.make_contiguous()
            && (p.0 - b.0) * (b.0 - a.0) + (p.1 - b.1) * (b.1 - a.1) < 0.
        {
            self.trail.drain(..self.trail.len() - 1);
        }
        if self.trail.back().is_none_or(|(_, last)| *last != p) {
            self.trail.push_back((time, p));
        }
    }
    fn release(&mut self, now: Instant) -> Option<XY> {
        let samples = std::mem::take(&mut self.trail);
        let &(t, end) = samples.back()?;
        if now.saturating_duration_since(t).as_millis() > 45 {
            return None;
        }
        let &(start, p) = samples
            .iter()
            .find(|(t, _)| now.saturating_duration_since(*t).as_millis() <= 80)?;
        let dt = now.saturating_duration_since(start).as_secs_f64();
        if dt == 0. {
            return None;
        }
        let v = ((end.0 - p.0) / dt, (end.1 - p.1) / dt);
        (v.0.hypot(v.1) > 280.).then_some(v)
    }
}

enum Chase {
    Scroll,
    Zoom { cursor: XY, origin: ViewportState },
    Fling,
    Navigate,
}

pub struct Motion {
    displayed: ViewportState,
    last: Instant,
    chase: Chase,
}

impl Motion {
    fn advance(&mut self, s: &DocumentSession, now: Instant) {
        let dt = now
            .saturating_duration_since(self.last)
            .as_secs_f64()
            .min(0.050);
        if dt == 0. {
            return;
        }
        self.last = now;
        let v = &mut self.displayed;
        let target = &s.view;
        let zooming = v.zoom() != target.zoom();
        let tau = match self.chase {
            Chase::Fling => FLING_TAU,
            _ if zooming => ZOOM_TAU,
            _ => SCROLL_TAU,
        };
        // 1 - exp(-dt / τ) 始终在 (0, 1) 内；每帧只走剩余距离的一部分。
        let alpha = -(-dt / tau).exp_m1();
        let (w, h, _) = s.dimensions;
        if zooming {
            let old = v.zoom();
            let z = old * (target.zoom() / old).powf(alpha);
            // 以屏内残差收尾，不用随页码增长的整书坐标判断缩放是否停止。
            if (target.zoom() / z - 1.).abs() * w.max(h) < SNAP {
                *v = target.clone();
                return;
            }
            if let Chase::Zoom { cursor, ref origin } = self.chase {
                // 每帧从同一未夹紧锚点重投影，跨过适宽线或固定装订缝都不积累误差。
                *v = origin.clone();
                v.zoom_at(&s.layout, cursor, z);
            } else {
                // 预设倍率与适宽导航有自己的落点。页缝不缩放，偏移随倍率线性变化。
                let k = (z - old) / (target.zoom() - old);
                let x = v.scroll_x + (target.scroll_x - v.scroll_x) * k;
                let y = v.scroll_y + (target.scroll_y - v.scroll_y) * k;
                v.zoom_at(&s.layout, (0., 0.), z);
                v.scroll_x = x;
                v.scroll_y = y;
            }
            clip_zoom(v, s.extent(z), w, h, s.free_anchor, s.paged.is_some());
        } else {
            v.scroll_x += (target.scroll_x - v.scroll_x) * alpha;
            v.scroll_y += (target.scroll_y - v.scroll_y) * alpha;
            if (target.scroll_x - v.scroll_x)
                .abs()
                .max((target.scroll_y - v.scroll_y).abs())
                < SNAP
            {
                *v = target.clone();
            }
        }
    }
}

/// 页首尾保留 12px 外边距。导航轨和画布共用同一组起点、有效行程，
/// 短书的行程为零，拖动不会让它跑出居中位置。
pub fn limits(book: f64, screen: f64) -> (f64, f64) {
    if book <= screen {
        ((book - screen) * 0.5, 0.)
    } else {
        (-12., book - screen + 24.)
    }
}

pub fn horizontal(x: f64, width: f64, viewport: f64) -> f64 {
    if width <= viewport {
        (width - viewport) * 0.5
    } else {
        x.clamp(0., width - viewport)
    }
}

/// 传统模式不裁掉全书坐标系，只把活动行设为当前可平移的矩形。
pub fn extent(layout: &ContinuousLayout, paged: Option<usize>, z: f64) -> TextRect {
    if let Some(i) = paged {
        layout.row_bounds(layout.row_of(i), z)
    } else {
        let size = layout.bounds(z);
        TextRect {
            x: 0.,
            y: 0.,
            width: size.width,
            height: size.height,
        }
    }
}
fn clip_zoom(v: &mut ViewportState, b: TextRect, w: f64, h: f64, free: bool, paged: bool) {
    if !free {
        v.scroll_x = b.x + horizontal(v.scroll_x - b.x, b.width, w);
    }
    // 只在传统模式锁住上下边界；连续模式仍可自由锚定到书外。
    if paged {
        let (min, span) = limits(b.height, h);
        v.scroll_y = v.scroll_y.clamp(b.y + min, b.y + min + span);
    }
}

impl DocumentSession {
    /// 侧栏和导航轨只改宽度；不能借此把锚定在书外的纵坐标拉回页边。
    /// 两端使用相同的尺寸约束，DPI 变化只影响瓦片，不改逻辑位置。
    pub fn resize_view(&mut self, dims: (f64, f64, f64)) {
        let (w, h, _) = dims;
        let (old_w, old_h, _) = self.dimensions;
        self.dimensions = dims;
        if w > 48.
            && h > 48.
            && let Some(bookmark) = self.pending_open.take()
        {
            self.open_page(bookmark.as_ref().map_or(0, |b| b.page), bookmark.as_ref());
            return;
        }
        if (w, h) == (old_w, old_h) || w <= 48. || h <= 48. {
            return;
        }
        // 对开或切页时，侧栏伸缩也会改变可用纸宽。两端同时重投影，不重启滚动时钟；
        // 手动缩放已经清空 fitted，仍按原来的自由锚点语义处理。
        // 连续单页同样需要重算：双栏切入/退出后仍应保持用户选择的适宽或适页。
        let refit = self.fitted;
        let resize = |v: &mut ViewportState| {
            if let Some(width) = refit {
                let page = self.paged.or(self.destination).unwrap_or_else(|| {
                    self.layout
                        .visible(v.scroll_y + old_h * 0.35, 1., v.zoom())
                        .start
                        .min(self.meta.pages.len() - 1)
                });
                let row = self.layout.row_of(page);
                let old = self.layout.row_bounds(row, v.zoom());
                let anchor = (v.scroll_y - old.y + old_h * 0.35) / v.zoom();
                let z = self
                    .layout
                    .fit_zoom(page, (w - 32.).max(1.), (h - 24.).max(1.), width);
                let offset = v.scroll_y - old.y;
                v.zoom_at(&self.layout, (0., 0.), z);
                let new = self.layout.row_bounds(row, v.zoom());
                v.scroll_x = new.x + (new.width - w) / 2.;
                v.scroll_y = new.y
                    + if offset <= 0. {
                        offset
                    } else {
                        anchor * v.zoom() - h * 0.35
                    };
            }
            let b = extent(&self.layout, self.paged, v.zoom());
            if w != old_w && !self.free_anchor {
                v.scroll_x = b.x + horizontal(v.scroll_x - b.x, b.width, w);
            }
            if h != old_h || refit.is_some() {
                let (min, span) = limits(b.height, h);
                v.scroll_y = v.scroll_y.clamp(b.y + min, b.y + min + span);
            }
        };
        resize(&mut self.view);
        if let Some(m) = &mut self.motion {
            resize(&mut m.displayed);
        }
    }

    pub fn displayed(&self) -> ViewportState {
        self.motion
            .as_ref()
            .map_or(&self.view, |m| &m.displayed)
            .clone()
    }

    pub fn frame(&mut self, now: Instant) -> ViewportState {
        if let Some(mut m) = self.motion.take() {
            m.advance(self, now);
            if m.displayed != self.view {
                self.motion = Some(m);
            }
        }
        self.displayed()
    }

    pub fn stop_input(&mut self) {
        self.motion = None;
        self.input = Default::default();
    }

    /// 点击、抓手、空格要命中眼前的字，不在两帧之间再往前多走一步。
    pub fn freeze(&mut self) {
        if let Some(m) = self.motion.take() {
            if m.displayed.zoom() != self.view.zoom() {
                self.zoom_state.manual = true;
                self.fitted = None;
            }
            self.view = m.displayed;
            self.destination = None;
        }
        self.input = Default::default();
    }

    /// 直接位移或捏合先结算到输入时刻，再交给手指。
    pub fn brake(&mut self, now: Instant) {
        self.frame(now);
        self.freeze();
    }

    fn chase(&mut self, displayed: ViewportState, now: Instant, chase: Chase) {
        if displayed == self.view {
            self.motion = None;
        } else if let Some(m) = &mut self.motion {
            // frame 已经推进了显示态和时钟。续滚只改变目标，绝不重置时间。
            m.chase = chase;
        } else {
            self.motion = Some(Motion {
                displayed,
                last: now,
                chase,
            });
        }
    }

    pub fn animate_to(&mut self, mut from: ViewportState) {
        self.stop_input();
        // 跳页打断缩放时也按同一倍率比较距离，不扫过中间数百页。
        if self.destination.is_some() || from.zoom() == self.view.zoom() {
            let (w, h, _) = self.dimensions;
            let mut start = from.clone();
            start.zoom_at(&self.layout, (w / 2., h / 2.), self.view.zoom());
            let distance = self.view.scroll_y - start.scroll_y;
            let turning = self.paged.is_some_and(|page| {
                let r = self
                    .layout
                    .row_bounds(self.layout.row_of(page), from.zoom());
                r.y >= from.scroll_y + h
                    || r.y + r.height <= from.scroll_y
                    || (from.zoom() == self.view.zoom() && distance.abs() > 1.)
            });
            if turning && self.destination.is_some() {
                // 不滚过中间页；只让新行沿阅读方向轻移 10px，随后复用指数收尾。
                from = self.view.clone();
                from.scroll_y -= distance.signum() * 10.;
            } else if distance.abs() > h * 2. {
                from = self.view.clone();
                from.scroll_y -= distance.signum() * h * 0.12;
            }
        }
        self.chase(from, Instant::now(), Chase::Navigate);
    }

    /// 书外留白不随倍率放大；纵向页缝和书外距离由 zoom_at 保留。
    fn anchored_zoom(&mut self, mut cursor: XY, target: f64) -> Chase {
        self.zoom_state.manual = true;
        self.fitted = None;
        let b = self.extent(self.view.zoom());
        let x = (cursor.0 + self.view.scroll_x).clamp(b.x, b.x + b.width);
        cursor.0 = x - self.view.scroll_x;
        if self.paged.is_some() {
            cursor.1 =
                (cursor.1 + self.view.scroll_y).clamp(b.y, b.y + b.height) - self.view.scroll_y;
        }
        let origin = self.view.clone();
        self.view.zoom_at(&self.layout, cursor, target);
        self.zoom_state.factor = Some(self.view.zoom());
        let (w, h, _) = self.dimensions;
        let bounds = self.extent(self.view.zoom());
        clip_zoom(
            &mut self.view,
            bounds,
            w,
            h,
            self.free_anchor,
            self.paged.is_some(),
        );
        Chase::Zoom { cursor, origin }
    }

    pub fn pinch(&mut self, cursor: XY, factor: f64, now: Instant) {
        self.brake(now);
        if factor.is_finite() && factor > 0. && factor != 1. {
            self.destination = None;
            self.anchored_zoom(cursor, self.view.zoom() * factor);
        }
    }

    pub fn zoom_wheel(&mut self, cursor: XY, count: f64, now: Instant) {
        if count == 0. {
            return;
        }
        let eye = self.frame(now);
        self.input = Default::default();
        self.destination = None;
        let continuing = matches!(
            self.motion.as_ref().map(|m| &m.chase),
            Some(Chase::Zoom { .. })
        ) && (self.view.zoom() - eye.zoom()) * count > 0.;
        let base = if continuing {
            self.view.zoom()
        } else {
            eye.zoom()
        };
        let target = (base * 2f64.powf(count / 4.6)).clamp(MIN_ZOOM, MAX_ZOOM);
        if continuing && target == base {
            return;
        }
        self.view = eye.clone();
        let chase = self.anchored_zoom(cursor, target);
        self.chase(eye, now, chase);
    }

    /// 短页直接切换；长页必须等显示帧也抵达边界，再收到新输入才切页。
    /// 返回 true 表示这次输入属于翻页器（包括未凑满一格的碎格），不能再拿去平移。
    pub fn paged_wheel(&mut self, count: f64, now: Instant) -> bool {
        if self.paged.is_none() || count == 0. {
            return false;
        }
        let eye = self.frame(now);
        let b = self.extent(eye.zoom());
        let (min, span) = limits(b.height, self.dimensions.1);
        let forward = count > 0.;
        let edge = b.y + min + if forward { span } else { 0. };
        if span > 0. && (eye.scroll_y - edge).abs() > SNAP {
            self.input.turn = Default::default();
            return false;
        }
        if self.input.turn.feed(count, now) && self.step_page(forward) {
            let turn = std::mem::take(&mut self.input.turn);
            // 倒翻长页接上前一行的底端，而不是又从头读一遍。
            if !forward {
                let b = self.extent(self.view.zoom());
                let (min, span) = limits(b.height, self.dimensions.1);
                self.view.scroll_y = b.y + min + span;
            }
            self.advance();
            self.animate_to(eye);
            self.input.turn = turn;
        }
        true
    }
    pub fn roll(&mut self, delta: XY, now: Instant) {
        if self.paged_wheel(delta.1, now) {
            return;
        }
        if delta == (0., 0.) {
            return;
        }
        let eye = self.frame(now);
        let now = self.motion.as_ref().map_or(now, |m| m.last);
        self.input.trail.clear();
        self.destination = None;
        if self
            .motion
            .as_ref()
            .is_some_and(|m| !matches!(m.chase, Chase::Scroll))
        {
            self.view = eye.clone();
        }
        // 反向只刹停对应轴；同向即使在同一帧收到几十格也全部累加。
        if (self.view.scroll_x - eye.scroll_x) * delta.0 < 0. {
            self.view.scroll_x = eye.scroll_x;
        }
        if (self.view.scroll_y - eye.scroll_y) * delta.1 < 0. {
            self.view.scroll_y = eye.scroll_y;
        }
        let x = self.input.x.step(now, delta.0, self.dimensions.0);
        let y = self.input.y.step(now, delta.1, self.dimensions.1);
        self.pan_by((x, y));
        self.chase(eye, now, Chase::Scroll);
    }
    fn pan_by(&mut self, delta: XY) {
        let old = (self.view.scroll_x, self.view.scroll_y);
        let x = self.view.scroll_x + delta.0;
        let y = self.view.scroll_y + delta.1;
        self.view.scroll_x = x;
        self.view.scroll_y = y;
        self.constrain();
        // 自由锚点可能留在通常的平移边界外。夹紧只允许削减本次位移，不能
        // 突然把纸吸回去；垂直滚动也不应该改动横向锚点（反之亦然）。
        self.view.scroll_x = self.view.scroll_x.clamp(old.0.min(x), old.0.max(x));
        self.view.scroll_y = self.view.scroll_y.clamp(old.1.min(y), old.1.max(y));
        // 窄页的横向本来就不可滚；手指/鼠标的亚像素横摆不是撞边，不能吞掉纵向甩动。
        let b = self.extent(self.view.zoom());
        if (self.view.scroll_x != x && b.width > self.dimensions.0)
            || (self.view.scroll_y != y && b.height > self.dimensions.1)
        {
            self.input = Default::default();
        }
    }
    pub fn track(&mut self, now: Instant) {
        self.input
            .track(now, (self.view.scroll_x, self.view.scroll_y));
    }
    pub fn pixels(&mut self, delta: XY) {
        self.destination = None;
        self.pan_by(delta);
    }
    pub fn direct(&mut self, delta: XY, now: Instant) {
        self.pixels(delta);
        self.track(now);
    }
    pub fn release(&mut self, now: Instant) {
        let Some(v) = self.input.release(now) else {
            return;
        };
        let start = self.view.clone();
        self.pan_by((v.0 * 0.072, v.1 * 0.072));
        self.chase(start, now, Chase::Fling);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATES: [u64; 6] = [30, 60, 120, 144, 160, 240];
    const STEP: f64 = 104.4; // 720px 视口

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-7, "{a} != {b}");
    }

    #[test]
    fn pan_samples_125hz_at_60hz_and_stops_without_overshoot() {
        let start = Instant::now();
        let mut pan = PanSamples::default();
        let mut event = 0;
        for frame in 1..=60 {
            let t = frame as f64 / 60.;
            while event as f64 * 0.008 <= t {
                let x = event as f64;
                pan.push(start + ms(event * 8), (x, -2. * x));
                event += 1;
            }
            let (x, y) = pan.at(start + Duration::from_secs_f64(t)).unwrap();
            assert!((x - (t / 0.008 - 1.)).abs() < 0.000001);
            close(y, -2. * x);
        }
        assert!(pan.at(start + ms(1009)).is_none());
        pan.push(start + ms(1016), (10., 3.));
        assert!(pan.at(start + ms(1016)).is_none());
        pan.push(start + ms(1024), (11., 3.));
        assert!(pan.at(start + ms(1024)).is_none());
    }

    #[test]
    fn spread_refits_on_resize_until_manual_zoom() {
        for mode in [ScrollMode::Continuous, ScrollMode::Paged] {
            let mut s = test_session();
            s.arrange(&WindowPrefs {
                page_layout: PageLayoutMode::Double,
                scroll_mode: mode,
                ..Default::default()
            });
            s.fit(false);
            s.resize_view((306., 392., 2.));
            let row = s
                .layout
                .row_bounds(s.layout.row_of(s.current()), s.view.zoom());
            close(row.x - s.view.scroll_x, 16.);
            close(row.width, 274.);
            if mode == ScrollMode::Paged {
                close(row.y - s.view.scroll_y, (392. - row.height) / 2.);
            }
            s.zoom(2.);
            s.resize_view((1000., 720., 1.));
            close(s.view.zoom(), 2.);
        }
    }

    #[test]
    fn paged_steps_wait_for_the_displayed_edge() {
        let t = Instant::now();
        for (mode, step) in [(PageLayoutMode::Single, 1), (PageLayoutMode::Double, 2)] {
            let mut s = test_session();
            s.arrange(&WindowPrefs {
                page_layout: mode,
                // 从偶数页 40 验证完整的两页步长，不采用独立封面的奇数起始分组。
                double_cover_page: false,
                scroll_mode: ScrollMode::Paged,
                ..Default::default()
            });
            s.fit(false);
            for i in 0..7 {
                s.roll((0., 0.125), t + ms(i * 4));
            }
            assert_eq!(s.current(), 40);
            s.roll((0., 0.125), t + ms(28));
            assert_eq!(s.current(), 40 + step);
            s.roll((0., 1.), t + ms(29));
            assert_eq!(s.current(), 40 + step);
            s.roll((0., 1.), t + ms(70));
            assert_eq!(s.current(), 40 + step * 2);
            s.roll((0., -1.), t + ms(71));
            assert_eq!(s.current(), 40 + step);
            s.stop_input();
            s.zoom(2.);
            s.jump(40);
            s.roll((0., 20.), t + ms(100));
            s.roll((0., 1.), t + ms(110));
            assert_eq!(s.current(), 40);
            for k in 1..=14 {
                s.frame(t + ms(110 + k * 50));
            }
            s.roll((0., 1.), t + ms(850));
            assert_eq!(s.current(), 40 + step);
            s.stop_input();
            s.roll((0., -1.), t + ms(910));
            assert_eq!(s.current(), 40);
            let r = s.extent(2.);
            close(s.view.scroll_y, r.y + r.height + 12. - s.dimensions.1);
        }
    }
    #[test]
    fn every_notch_reaches_the_target() {
        let now = Instant::now();
        for (span, step) in [(300., 96.), (720., STEP), (850., 123.25), (1500., 132.)] {
            close(base_step(span), step);
        }
        for (count, n, gap) in [
            (1., 1, 0),
            (0.125, 8, 5),
            (0.125, 80, 1),
            (5., 1, 0),
            (1., 50, 0),
            (1., 20, 170),
        ] {
            let mut s = test_session();
            let y = s.view.scroll_y;
            for i in 0..n {
                s.roll((0., count), now + ms(i * gap));
                close(s.view.scroll_y - y, STEP * count * (i + 1) as f64);
            }
        }
        // 每格至少走满基础距离；提速只增加总位移，没有某个频率突然撞墙。
        for n in [5, 15, 20, 50] {
            let mut previous = 0.;
            for gap in (1..=150).rev() {
                let mut s = test_session();
                let y = s.view.scroll_y;
                for i in 0..n {
                    let before = s.view.scroll_y;
                    s.roll((0., 1.), now + ms(i * gap));
                    let gain = (s.view.scroll_y - before) / STEP;
                    assert!((1. - 1e-10..=1.60).contains(&gain));
                }
                let total = s.view.scroll_y - y;
                assert!(total >= previous, "{gap}ms: {total} < {previous}");
                previous = total;
            }
            assert!(previous > STEP * n as f64 * 1.3);
        }
    }

    // 复用 v0.3.0 的输入轨迹。显示“最后一笔输入后剩余距离”的 98% 与精确停帧时间。
    #[test]
    fn trace_distances() {
        let now = Instant::now();
        for (label, events) in [
            ("single", vec![(0, 1.)]),
            ("packet", vec![(0, 5.)]),
            ("burst", vec![(0, 1.); 15]),
            ("five", (0..5).map(|i| (10 * i, 1.)).collect()),
            ("fifteen", (0..15).map(|i| (10 * i, 1.)).collect()),
            ("fifty", (0..50).map(|i| (10 * i, 1.)).collect()),
            (
                "remote",
                (0..10)
                    .flat_map(|i| [(i * 50, 3.), (i * 50 + 5, 1.)])
                    .collect(),
            ),
        ] {
            let mut s = test_session();
            let y = s.view.scroll_y;
            let mut t = now;
            for (at, count) in events {
                let before = s.view.scroll_y;
                t = now + ms(at);
                s.roll((0., count), t);
                assert!(s.view.scroll_y - before >= count * STEP - 1e-8);
            }
            let end = s.view.scroll_y;
            let lag = end - s.frame(t).scroll_y;
            let mut first = 0.;
            let mut near = 0.;
            for i in 1..=160 {
                let frame = s.frame(t + Duration::from_micros(i * 6250));
                if i == 1 {
                    first = frame.scroll_y - y;
                }
                if near == 0. && end - frame.scroll_y <= lag * 0.02 {
                    near = i as f64 * 6.25;
                }
                if s.motion.is_none() {
                    assert!((193.75..=200.).contains(&near));
                    assert_eq!(frame, s.view);
                    println!(
                        "{label}: total={:.3} lag={lag:.3} first={first:.3} 98%={near:.2} exact={:.2}",
                        end - y,
                        i as f64 * 6.25
                    );
                    break;
                }
            }
            assert!(s.motion.is_none());
        }
    }

    #[test]
    fn jittered_remote_packets_never_bounce_or_overshoot() {
        let start = Instant::now();
        for hz in RATES {
            for sign in [1., -1.] {
                let mut s = test_session();
                let origin = s.view.scroll_y;
                let mut last = origin;
                let mut frame = 1;
                let mut at = 0;
                let mut seed = 13_u32;
                for i in 0..60 {
                    let count = if i % 2 == 0 { 3. } else { 1. };
                    let event = start + ms(at);
                    loop {
                        let t = start + Duration::from_secs_f64(frame as f64 / hz as f64);
                        if t >= event {
                            break;
                        }
                        let next = s.frame(t).scroll_y;
                        assert!((next - last) * sign > 0. && (s.view.scroll_y - next) * sign >= 0.);
                        last = next;
                        frame += 1;
                    }
                    let old = s.view.scroll_y;
                    s.roll((0., sign * count), event);
                    let eye = s.displayed().scroll_y;
                    assert!((eye - last) * sign >= 0. && (old - eye) * sign >= 0.);
                    assert!((s.view.scroll_y - old) * sign >= count * STEP - 1e-8);
                    // 一包三格，5ms 后一格，45ms 后再来一包；后半段加可复现的抖动。
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    at += if i % 2 == 0 { 5 } else { 45 };
                    if i >= 30 {
                        at = at + u64::from(seed % 9) - 4;
                    }
                }
                assert!((s.view.scroll_y - origin) * sign >= 120. * STEP);
                for _ in 0..hz / 2 {
                    let t = start + Duration::from_secs_f64(frame as f64 / hz as f64);
                    let next = s.frame(t).scroll_y;
                    assert!((next - last) * sign > 0. && (s.view.scroll_y - next) * sign >= 0.);
                    last = next;
                    frame += 1;
                    if s.motion.is_none() {
                        break;
                    }
                }
                assert!(s.motion.is_none());
                assert_eq!(last, s.view.scroll_y);
                assert_eq!(s.frame(start + ms(5000)), s.view);
            }
        }
    }

    #[test]
    fn first_frame_and_time_base() {
        let now = Instant::now();
        for hz in RATES {
            let mut s = test_session();
            let start = s.view.scroll_y;
            s.roll((0., 1.), now);
            let t = now + Duration::from_secs_f64(1. / hz as f64);
            let first = s.frame(t);
            let dy = first.scroll_y - start;
            println!("{hz}Hz: {dy:.3}px");
            if hz == 144 || hz == 160 {
                assert!((12.0..14.0).contains(&dy));
            }
            assert_eq!(s.frame(now), first);
            assert_eq!(s.frame(t), first);
            for i in 2..=hz / 10 {
                s.frame(now + Duration::from_secs_f64(i as f64 / hz as f64));
            }
            let v = s.frame(now + ms(100));
            close(v.scroll_y - start, STEP * (1. - (-2f64).exp()));
            let after_pause = s.frame(now + ms(5000));
            close(after_pause.scroll_y - start, STEP * (1. - (-3f64).exp()));
            s.roll((0., 1.), now + ms(4990));
            assert_eq!(s.frame(now + ms(5000)), after_pause);
            close(s.view.scroll_y - start, STEP * 2.);
        }
    }

    #[test]
    fn reverse_brake_and_mode_change_use_the_eye_not_the_landing() {
        let cursor = (530., 350.);
        let now = Instant::now();
        for sign in [1., -1.] {
            let mut s = test_session();
            s.free_anchor = true;
            s.roll((0., 10. * sign), now);
            let eye = s.frame(now + ms(25));
            s.roll((0., -sign), now + ms(25));
            assert_eq!(s.displayed(), eye);
            close(s.view.scroll_y, eye.scroll_y - STEP * sign);
            let reverse = s.frame(now + ms(30));
            assert!((reverse.scroll_y - eye.scroll_y) * sign < 0.);
            s.freeze();
            assert_eq!(s.frame(now + ms(600)), reverse);
            assert!(s.motion.is_none() && s.destination.is_none());
            s.track(now + ms(601));
            s.direct((0., 2.5), now + ms(610));
            let start = s.view.clone();
            for i in 0..8 {
                s.zoom_wheel(cursor, sign, now + ms(620 + i * 5));
                close(
                    s.view.zoom() / start.zoom(),
                    2f64.powf(sign * (i + 1) as f64 / 4.6),
                );
            }
            let t = now + ms(660);
            let eye = s.frame(t);
            s.zoom_wheel(cursor, -sign, t);
            assert_eq!(s.displayed(), eye);
            close(s.view.zoom() / eye.zoom(), 2f64.powf(-sign / 4.6));
            let next = s.frame(t + ms(5));
            assert!((next.zoom() - eye.zoom()) * sign < 0.);
            s.roll((0., 1.), t + ms(5));
            assert_eq!(s.view.zoom(), next.zoom());
            assert_eq!(s.view.scroll_x, next.scroll_x);
            close(s.view.scroll_y, next.scroll_y + STEP);
            let at = s.frame(t + ms(12));
            s.zoom_wheel(cursor, 1., t + ms(12));
            assert_eq!(s.displayed(), at);
            let mut target = at.clone();
            target.zoom_at(&s.layout, cursor, at.zoom() * 2f64.powf(1. / 4.6));
            assert_eq!(s.view, target);
        }
    }

    #[test]
    fn direct_pixels_and_hand_coast_respect_actual_travel() {
        let now = Instant::now();
        for (distance, delay, expected) in
            [(7., 0, 0.), (12., 0, 21.6), (800., 0, 1440.), (80., 60, 0.)]
        {
            let mut s = test_session();
            let start = s.view.scroll_y;
            s.track(now);
            s.direct((0.75, distance), now + ms(40));
            assert_eq!(s.displayed().scroll_y, start + distance);
            s.release(now + ms(40 + delay));
            close(s.view.scroll_y - start - distance, expected);
            close(
                s.frame(now + ms(74 + delay)).scroll_y - start - distance,
                expected * (1. - (-0.5f64).exp()),
            );
        }
        let mut s = test_session();
        let start = s.view.scroll_y;
        s.pixels((0., 80.75));
        s.release(now);
        assert!(s.motion.is_none());
        assert_eq!(s.view.scroll_y, start + 80.75);
        s.view.scroll_y = 50.;
        s.track(now);
        s.direct((1., -100.), now + ms(22));
        s.release(now + ms(23));
        assert_eq!(s.view.scroll_y, -12.);
        assert!(s.motion.is_none());
        s.roll((0., -10.), now + ms(24));
        assert!(s.motion.is_none());
        s.roll((0., 1.), now + ms(25));
        close(s.view.scroll_y, STEP - 12.);
    }

    #[test]
    fn repeated_input_at_both_book_edges_finishes_and_reverses_cleanly() {
        let now = Instant::now();
        for sign in [1., -1.] {
            let mut s = test_session();
            let (min, range) = limits(s.layout.bounds(1.).height, s.dimensions.1);
            let edge = if sign > 0. { min + range } else { min };
            s.view.scroll_y = edge - sign * 80.;
            let mut last = s.view.scroll_y;
            for i in 0..50 {
                let t = now + ms(i * 8);
                s.roll((0., sign * 3.), t);
                assert_eq!(s.view.scroll_y, edge);
                let y = s.frame(t).scroll_y;
                assert!((y - last) * sign >= 0. && (edge - y) * sign >= 0.);
                last = y;
            }
            assert_eq!(last, edge);
            assert!(s.motion.is_none());
            s.roll((0., -sign), now + ms(400));
            close(s.view.scroll_y, edge - sign * STEP);
        }
    }

    #[test]
    fn anchored_zoom_at_seams_edges_and_rotations() {
        let now = Instant::now();
        for rotation in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
            for page in [0, 40, 520] {
                for offset in [-5f64, 150., 805.] {
                    let mut s = test_session();
                    s.free_anchor = true;
                    s.layout.rotate_all(rotation);
                    s.jump(page);
                    let r = s.layout.page_rect(page, 1.);
                    // 上边距、缝内、纸内、最后一页下方。横向兼测左留白和纸上字列。
                    let cursor = (if offset < 0. { 4. } else { 412. }, 320.);
                    s.view.scroll_y = r.y + offset.min(r.height + 5.) - cursor.1;
                    let initial = s.view.clone();
                    let mut t = now;
                    for (count, end) in [(50., MAX_ZOOM), (-100., MIN_ZOOM)] {
                        s.zoom_wheel(cursor, count, t);
                        assert_eq!(s.view.zoom(), end);
                        for _ in 0..100 {
                            let prev = s.displayed().zoom();
                            t += ms(8);
                            let v = s.frame(t);
                            assert!(
                                (v.zoom() - prev) * count > 0. && (end - v.zoom()) * count >= 0.
                            );
                            let mut reference = initial.clone();
                            reference.zoom_at(
                                &s.layout,
                                (cursor.0.max(-initial.scroll_x), cursor.1),
                                v.zoom(),
                            );
                            close(v.scroll_x, reference.scroll_x);
                            close(v.scroll_y, reference.scroll_y);
                            if s.motion.is_none() {
                                break;
                            }
                        }
                        assert_eq!(s.displayed().zoom(), end);
                        assert!(s.motion.is_none());
                    }
                    for factor in [2., 0.5, 1000., 0.00001] {
                        let z = s.view.zoom();
                        s.pinch(cursor, factor, t);
                        assert!(s.motion.is_none());
                        assert_eq!(s.view.zoom(), (z * factor).clamp(MIN_ZOOM, MAX_ZOOM));
                        if offset < 0. {
                            close(
                                s.layout.page_rect(page, s.view.zoom()).y - s.view.scroll_y,
                                cursor.1 + 5.,
                            );
                            close(s.view.scroll_x, initial.scroll_x);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn log_chase_centers_narrow_pages_without_a_final_snap_across_fit_width() {
        let now = Instant::now();
        let cursor = (618., 305.);
        for hz in RATES {
            let mut s = test_session();
            let line = s.view.scroll_y + cursor.1 - 40. * 11.;
            let paper_x = s.view.scroll_x + cursor.0;
            s.zoom_wheel(cursor, 8., now);
            let target = s.view.zoom();
            for i in 1..=hz {
                let dt = Duration::from_secs_f64(i as f64 / hz as f64);
                let v = s.frame(now + dt);
                let z = v.zoom();
                if s.motion.is_some() {
                    close(
                        z.ln(),
                        target.ln() * (1. - (-dt.as_secs_f64() / 0.055).exp()),
                    );
                }
                close((v.scroll_y + cursor.1 - 40. * 11.) / z, line);
                close(
                    v.scroll_x,
                    horizontal(paper_x * z - cursor.0, 600. * z, 900.),
                );
            }
            assert!(s.motion.is_none());
            assert_eq!(s.displayed(), s.view);
        }
    }

    #[test]
    fn layout_changes_do_not_pull_either_axis_back() {
        let mut s = test_session();
        let now = Instant::now();
        s.free_anchor = true;
        s.view.scroll_x = -218.;
        s.view.scroll_y = -300.;
        s.roll((0., 1.), now);
        for n in 1..=20 {
            s.resize_view((900. - n as f64 * 10., 720., 2.));
            let eye = s.frame(now + ms(n * 10));
            assert_eq!(eye.scroll_x, -218.);
            close(s.view.scroll_y, -300. + STEP);
            assert!(eye.scroll_y <= s.view.scroll_y);
        }
        s.brake(now + ms(200));
        s.free_anchor = false;
        s.zoom(3.);
        s.jump(40);
        s.roll((1., 1.), now + ms(201));
        close(s.view.scroll_x, 700. * 0.145);
        assert!(s.destination.is_none());
        let end = s.view.scroll_y;
        s.resize_view((740., 720., 1.));
        assert_eq!(s.view.scroll_y, end);
        s.roll((0., 10.), now + ms(210));
        assert!(s.view.scroll_y > end);
        close(s.view.scroll_x, 700. * 0.145);
    }

    #[test]
    fn far_navigation_and_interrupted_presets() {
        let mut s = test_session();
        let from = s.view.clone();
        s.zoom(64.);
        s.animate_to(from);
        let at = Instant::now() + ms(12);
        let z = s.frame(at).zoom();
        s.zoom_wheel((300., 400.), 1., at);
        close(s.view.zoom() / z, 2f64.powf(1. / 4.6));
        for page in [520, 0, 250] {
            let eye = s.displayed();
            s.jump(page);
            s.animate_to(eye);
            close(
                (s.displayed().scroll_y - s.view.scroll_y).abs(),
                s.dimensions.1 * 0.12,
            );
            assert_eq!(s.current_at(&s.displayed()), page);
        }
    }
}
