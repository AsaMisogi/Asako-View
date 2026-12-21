//! 目标视口交给瓦片调度器，显示视口只做采样。所有速度以逻辑像素/秒或 ln(倍率)/秒计，
//! 不以帧数作时钟；后台慢帧跨过终点时直接返回精确目标。
use super::*;
use std::collections::VecDeque;

const ZOOM_TIME: f64 = 0.176;
const ZOOM_TAU: f64 = 0.042;
type XY = (f64, f64);

/// GPUI 在 Windows 已把 WM_MOUSEWHEEL 乘以「每格滚动行数」；Shift 和横轮则是字符数。
/// 只读系统参数，还原物理格数，保留高精度滚轮的小数格与同一事件合并的多格。
pub fn notches(lines: f32, horizontal: bool) -> f64 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let action = if horizontal {
            SPI_GETWHEELSCROLLCHARS
        } else {
            SPI_GETWHEELSCROLLLINES
        };
        let mut count = 0u32;
        // SAFETY: 两个 GET 操作都只写入一个 UINT，不发送设置变更。
        if unsafe { SystemParametersInfoW(action, 0, (&raw mut count).cast(), 0) } != 0 && count > 0
        {
            return lines as f64 / count as f64;
        }
    }
    let _ = horizontal;
    lines as f64
}

#[derive(Default)]
struct Wheel {
    last: Option<(Instant, XY)>,
    energy: f64,
}
impl Wheel {
    /// 时间决定巡航倍率，连击能量决定爬升。孤立的一格永远不会带走上次快滚的尾速。
    fn step(&mut self, now: Instant, delta: XY) -> (f64, bool) {
        let count = delta.0.hypot(delta.1);
        let interval = self.last.replace((now, delta)).and_then(|(when, old)| {
            (old.0 * delta.0 + old.1 * delta.1 > 0.).then(|| now.duration_since(when).as_secs_f64())
        });
        let continued = interval.is_some();
        let dt = interval.unwrap_or(1.);
        if dt > 0.180 {
            self.energy = 0.;
        }
        // 合并事件内部也有若干脉冲；按半强度计入能量，避免把一大包输入当成慢速单格。
        let extra = (count - 1.).max(0.);
        let pace = if extra > 0. { dt.min(0.020) } else { dt };
        let medium = ((0.180 - pace) / 0.120).clamp(0., 1.);
        let rapid = ((0.060 - pace) / 0.046).clamp(0., 1.);
        let gain = 0.6 + 1.0 * medium + 2.2 * rapid * rapid * (3. - 2. * rapid);
        self.energy = (self.energy * (-dt / 0.085).exp()
            + if dt <= 0.180 { count.min(1.) } else { 0. }
            + extra * 0.55)
            .min(6.);
        let boost = if pace > 0.180 {
            0.
        } else {
            gain * (1. - (-self.energy * 1.65).exp())
        };
        (1. + boost, continued)
    }
}

#[derive(Default)]
pub struct Kinetics {
    wheel: Wheel,
    /// 只记实际走过的路程，不能用鼠标越过页边的位移产生虚假甩动。
    trail: VecDeque<(Instant, XY)>,
}
impl Kinetics {
    fn track(&mut self, time: Instant, p: XY) {
        while self
            .trail
            .front()
            .is_some_and(|(t, _)| time.duration_since(*t).as_millis() > 80)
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
        if now.duration_since(t).as_millis() > 45 {
            return None;
        }
        let &(start, p) = samples
            .iter()
            .find(|(t, _)| now.duration_since(*t).as_millis() <= 80)?;
        let dt = now.duration_since(start).as_secs_f64().max(0.008);
        let v = ((end.0 - p.0) / dt, (end.1 - p.1) / dt);
        (v.0.hypot(v.1) > 330.).then_some(v)
    }
}

pub struct Motion {
    from: ViewportState,
    began: Instant,
    duration: f64,
    tau: f64,
    /// 同向滚轮续接时，修正初始斜率，使瞬时速度连续。
    slope_adjust: f64,
    /// 滚轮缩放可在动画中跨越适宽点，不能在两个已夹紧的横坐标之间直接插值。
    anchor_x: Option<f64>,
}
impl Motion {
    fn new(from: ViewportState, began: Instant, duration: f64, tau: f64) -> Self {
        Self {
            from,
            began,
            duration,
            tau,
            slope_adjust: 0.,
            anchor_x: None,
        }
    }
    /// 归一化指数速度积分，减去终点残速，保证末帧速度也为零。
    /// 短暂的速度接续项 t·exp(-t/9ms) 在两端位移为零，不会改变累计目标。
    fn curve(&self, time: f64) -> (f64, f64) {
        let t = time.min(self.duration);
        let u = t / self.tau;
        let end = self.duration / self.tau;
        let tail = (-end).exp();
        let norm = 1. - (1. + end) * tail;
        let fade = 1. - t / self.duration;
        let join = self.slope_adjust * (-t / 0.009).exp() * fade;
        let pos = (-(-u).exp_m1() - u * tail) / norm + join * t * fade;
        let speed = ((-u).exp() - tail) / (norm * self.tau)
            + join * ((1. - t / 0.009) * fade - 2. * t / self.duration);
        (pos, speed)
    }
    fn carry(&mut self, speed: f64, remaining: f64) {
        if speed * remaining > 0. {
            let initial = self.curve(0.).1;
            self.slope_adjust = (speed / remaining).min(initial * 1.5) - initial;
        }
    }
    fn sample(&self, s: &DocumentSession, now: Instant) -> ViewportState {
        let dt = now.saturating_duration_since(self.began).as_secs_f64();
        let target = &s.view;
        if dt >= self.duration {
            return target.clone();
        }
        let a = &self.from;
        let ease = self.curve(dt).0;
        let mut v = a.clone();
        let dz = target.zoom() - a.zoom();
        // 倍率在对数空间缓出。页内偏移是倍率的一次函数（页缝不缩放），
        // 所以用实际倍率进度而非时间进度插值，垂直锚点可跨任意数量固定页缝。
        let k = if dz != 0. {
            v.zoom_at(
                &s.layout,
                (self.anchor_x.unwrap_or(0.), 0.),
                a.zoom() * (target.zoom() / a.zoom()).powf(ease),
            );
            (v.zoom() - a.zoom()) / dz
        } else {
            ease
        };
        if self.anchor_x.is_none() {
            v.scroll_x = a.scroll_x + (target.scroll_x - a.scroll_x) * k;
        }
        if !s.free_anchor {
            v.scroll_x = horizontal(v.scroll_x, s.layout.bounds(v.zoom()).width, s.dimensions.0);
        }
        v.scroll_y = a.scroll_y + (target.scroll_y - a.scroll_y) * k;
        v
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

impl DocumentSession {
    pub fn displayed(&self) -> ViewportState {
        self.displayed_at(Instant::now())
    }
    pub fn displayed_at(&self, now: Instant) -> ViewportState {
        self.motion
            .as_ref()
            .map_or_else(|| self.view.clone(), |m| m.sample(self, now))
    }
    pub fn frame(&mut self, now: Instant) -> ViewportState {
        if self
            .motion
            .as_ref()
            .is_some_and(|m| now.saturating_duration_since(m.began).as_secs_f64() >= m.duration)
        {
            self.motion = None;
        }
        self.displayed_at(now)
    }
    pub fn stop_input(&mut self) {
        self.motion = None;
        self.input = Default::default();
    }
    pub fn brake(&mut self, now: Instant) {
        if self.motion.is_some() {
            self.view = self.frame(now);
            self.destination = None;
            self.advance();
        }
        self.stop_input();
    }
    pub fn animate_to(&mut self, mut from: ViewportState) {
        self.stop_input();
        // 远距离跳页只在目的地附近收尾，不闪过中间数百页，也不向它们发请求。
        let distance = self.view.scroll_y - from.scroll_y;
        if from.zoom() == self.view.zoom() && distance.abs() > self.dimensions.1 * 2. {
            from.scroll_y = self.view.scroll_y - distance.signum() * self.dimensions.1 * 0.12;
            from.scroll_x = self.view.scroll_x;
        }
        self.motion =
            (from != self.view).then(|| Motion::new(from, Instant::now(), ZOOM_TIME, ZOOM_TAU));
    }
    pub fn zoom_wheel(&mut self, cursor: XY, delta: f64, now: Instant) {
        if delta == 0. {
            return;
        }
        self.input = Default::default();
        let start = self.frame(now);
        let zooming = self
            .motion
            .as_ref()
            .filter(|m| m.from.zoom() != self.view.zoom());
        let speed = zooming.map_or(0., |m| {
            let v = m.curve(now.duration_since(m.began).as_secs_f64()).1;
            v * (self.view.zoom() / m.from.zoom()).ln()
        });
        let target = (self.view.zoom() * 2f64.powf(delta / 360.)).clamp(MIN_ZOOM, MAX_ZOOM);
        if self.view.zoom() == target && zooming.is_some() {
            return;
        }
        self.destination = None;
        self.view = start.clone();
        self.view.zoom_at(&self.layout, cursor, target);
        let book = self.layout.bounds(start.zoom());
        let anchored = self.view.clone();
        self.constrain();
        let in_x = (0.0..=book.width).contains(&(cursor.0 + start.scroll_x));
        if self.free_anchor && in_x {
            self.view.scroll_x = anchored.scroll_x;
        }
        if (0.0..=book.height).contains(&(cursor.1 + start.scroll_y)) {
            self.view.scroll_y = anchored.scroll_y;
        }
        self.motion = (self.view != start).then(|| {
            let dz = (target / start.zoom()).ln();
            let mut motion = Motion::new(start, now, ZOOM_TIME, ZOOM_TAU);
            if !self.free_anchor || in_x {
                motion.anchor_x = Some(cursor.0)
            }
            motion.carry(speed, dz);
            motion
        });
    }
    pub fn roll(&mut self, delta: XY, now: Instant) {
        if delta == (0., 0.) {
            return;
        }
        let start = self.frame(now);
        self.input.trail.clear();
        let (gain, continued) = self.input.wheel.step(now, delta);
        let mut speed = 0.;
        let vertical = delta.1.abs() >= delta.0.abs();
        let axis = |v: &ViewportState| if vertical { v.scroll_y } else { v.scroll_x };
        if let Some(m) = &self.motion
            && m.from.zoom() == self.view.zoom()
        {
            if continued {
                speed = m.curve(now.duration_since(m.began).as_secs_f64()).1
                    * (axis(&self.view) - axis(&m.from));
            } else {
                // 反向时抛弃尚未走完的目标距离，新的一格从眼前的字开始。
                self.view = start.clone();
                self.motion = None;
            }
        }
        self.destination = None;
        let before = self.view.clone();
        self.pan_by((delta.0 * 74. * gain, delta.1 * 74. * gain));
        let remaining = axis(&self.view) - axis(&start);
        if self.view == before {
            // 已有指向边界的动画让它自然抵达，不因继续向外滚而反复重启。
            self.input.wheel = Default::default();
            return;
        }
        let power = ((gain - 1.) / 3.8).min(1.);
        let mut motion = Motion::new(start, now, 0.220 + 0.060 * power, 0.043 + 0.016 * power);
        motion.carry(speed, remaining);
        self.motion = Some(motion);
    }
    fn pan_by(&mut self, delta: XY) {
        let x = self.view.scroll_x + delta.0;
        let y = self.view.scroll_y + delta.1;
        self.view.scroll_x = x;
        self.view.scroll_y = y;
        self.constrain();
        // 纵向滚动不应把自由锚点横向吸回；反之亦然。
        if delta.0 == 0. {
            self.view.scroll_x = x;
        }
        if delta.1 == 0. {
            self.view.scroll_y = y;
        }
        // 窄页的横向本来就不可滚；手指/鼠标的亚像素横摆不是撞边，不能吞掉纵向甩动。
        let b = self.layout.bounds(self.view.zoom());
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
    pub fn direct(&mut self, delta: XY, now: Instant) {
        self.destination = None;
        self.pan_by(delta);
        self.track(now);
    }
    pub fn release(&mut self, now: Instant, touch: bool) {
        let Some(v) = self.input.release(now) else {
            return;
        };
        // 触控板在系统端可能已有减速段，仅快速离手补少量尾程，慢拖/停顿不滑。
        let speed = v.0.hypot(v.1);
        let power = ((speed - 330.) / 2600.).clamp(0., 1.);
        let coast = if touch { 0.019 } else { 0.052 };
        let factor = coast * (1. - 330. / speed) * (6000. / speed).min(1.);
        let start = self.view.clone();
        self.pan_by((v.0 * factor, v.1 * factor));
        self.motion =
            (self.view != start).then(|| Motion::new(start, now, 0.220 + 0.060 * power, coast));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }
    #[test]
    fn cadence_energy_and_coalesced_notches() {
        let start = Instant::now();
        let gain = |interval: u64, steps: u64| {
            let mut w = Wheel::default();
            let mut gain = 1.;
            for i in 0..steps {
                gain = w.step(start + ms(i * interval), (0., 1.)).0;
            }
            gain
        };
        assert_eq!(gain(181, 5), 1.);
        let med = gain(120, 5);
        assert!((1.5..2.6).contains(&med));
        let fast = gain(16, 6);
        assert!(fast > gain(16, 2) && (4.0..5.).contains(&fast));
        assert!(gain(60, 6) > med && gain(60, 6) < fast);
        assert!(Wheel::default().step(start, (0., 5.)).0 > 4.);
    }
    #[test]
    fn reverse_and_brake_discard_unspent_distance() {
        let mut s = test_session();
        let now = Instant::now();
        let y = s.view.scroll_y;
        s.roll((0., 1.), now);
        assert_eq!(s.view.scroll_y - y, 74.);
        s.roll((0., 1.), now + ms(12));
        let reverse = now + ms(22);
        let eye = s.displayed_at(reverse);
        s.roll((0., -1.), reverse);
        assert_eq!(s.displayed_at(reverse), eye);
        assert_eq!(s.view.scroll_y, eye.scroll_y - 74.);
        let t = reverse + ms(6);
        let stopped = s.displayed_at(t);
        assert!(stopped.scroll_y < eye.scroll_y);
        s.brake(t);
        assert_eq!(s.frame(t + ms(400)), stopped);
        s.view.scroll_y = -12.;
        s.roll((0., -1.), t);
        assert!(s.motion.is_none() && s.input.wheel.last.is_none());
        s.roll((0., 1.), t + ms(6));
        assert_eq!(s.view.scroll_y, 62.);
    }
    #[test]
    fn direct_pixels_fling_and_slow_release() {
        let now = Instant::now();
        let release = |dist, delay: u64, touch| {
            let mut s = test_session();
            let start = s.view.scroll_y;
            s.track(now);
            s.direct((0.75, dist), now + ms(40));
            assert_eq!(s.displayed().scroll_y, start + dist);
            s.release(now + ms(40 + delay), touch);
            s.view.scroll_y - start - dist
        };
        let fast = release(80., 1, false);
        let touch = release(80., 1, true);
        assert!(fast > touch && touch > 0.);
        assert_eq!(release(7., 0, false), 0.);
        assert_eq!(release(80., 60, false), 0.);
    }
    #[test]
    fn vertical_edge_clears_hand_momentum() {
        let mut s = test_session();
        let now = Instant::now();
        s.view.scroll_y = 50.;
        s.track(now);
        s.direct((1., -100.), now + ms(22));
        s.release(now + ms(23), false);
        assert_eq!(s.view.scroll_y, -12.);
        assert!(s.motion.is_none());
    }
    #[test]
    fn log_zoom_keeps_line_and_centers_every_frame() {
        let mut s = test_session();
        let now = Instant::now();
        let cursor = (212., 305.);
        let page_y = |v: &ViewportState| (v.scroll_y + cursor.1 - 40. * 11.) / v.zoom();
        let old = page_y(&s.view);
        s.zoom_wheel(cursor, 720., now);
        let at = s.displayed_at(now + ms(6));
        let ease = s.motion.as_ref().unwrap().curve(0.006).0;
        assert!((at.zoom().ln() - 4f64.ln() * ease).abs() < 1e-10 && at.zoom() > 1.1);
        let check = |s: &DocumentSession, start: Instant| {
            for hz in [60, 120, 144, 160, 240] {
                for n in 0..=hz / 5 {
                    let v = s.displayed_at(start + Duration::from_secs_f64(n as f64 / hz as f64));
                    let width = 600. * v.zoom();
                    if width <= 900. {
                        assert_eq!(v.scroll_x, (width - 900.) / 2.);
                    } else {
                        assert!((0.0..=width - 900.).contains(&v.scroll_x));
                    }
                    assert!((page_y(&v) - old).abs() < 1e-8);
                }
            }
        };
        check(&s, now);
        s.zoom_wheel(cursor, -720., now + ms(200));
        check(&s, now + ms(200));
        assert_eq!(s.frame(now + ms(376)), s.view);
        assert!(s.motion.is_none());
    }
    #[test]
    fn free_anchor_and_velocity_survive_retargeting() {
        let mut s = test_session();
        s.free_anchor = true;
        let now = Instant::now();
        let cursor = (550., 350.);
        let x = s.view.scroll_x + cursor.0;
        s.zoom_wheel(cursor, 72., now);
        let t = now + ms(17);
        let eye = s.displayed_at(t);
        let dt = Duration::from_micros(1);
        let old = (eye.zoom() / s.displayed_at(t - dt).zoom()).ln();
        s.zoom_wheel(cursor, 72., t);
        assert_eq!(s.displayed_at(t), eye);
        let next = (s.displayed_at(t + dt).zoom() / eye.zoom()).ln();
        assert!((old - next).abs() / old < 0.001);
        assert!((s.view.zoom() - 2f64.powf(0.4)).abs() < 1e-10);
        for n in 0..=180 {
            let v = s.displayed_at(t + ms(n));
            assert!(((v.scroll_x + cursor.0) / v.zoom() - x).abs() < 1e-8);
        }
    }
}
