//! 目标视口交给瓦片调度器，显示视口只做采样。所有速度以逻辑像素/秒或 ln(倍率)/秒计，
//! 不以帧数作时钟；后台慢帧跨过终点时直接返回精确目标。
use super::*;
use std::collections::VecDeque;

const ZOOM_TIME: f64 = 0.214;
const ZOOM_TAU: f64 = 0.052;
const STEP: f64 = 78.;
const FAST_RATIO: f64 = 0.34;
// 必须小于 3，保证快滚时的时间映射严格递增（见 Motion::curve）。
const MAX_LEAD: f64 = 2.6;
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
    // 记录有符号的真实格数，不为合包猜测中间事件，也不把碎格数当作速度。
    samples: VecDeque<(Instant, XY)>,
}

fn smooth(x: f64) -> f64 {
    let t = x.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

impl Wheel {
    /// 100ms 窗口前 50ms 等权，后半段平滑退场（等效面积 75ms）。
    /// 扣除起步的一格：单格、拆成八份的一格都没有加速；孤立大包只计距离，
    /// 等下次真实输入才知道滚动仍在继续。方向改变立即清除旧样本。
    fn step(&mut self, now: Instant, delta: XY) -> (f64, bool, f64) {
        let along = |d: XY| d.0 * delta.0 + d.1 * delta.1;
        let continued = self.samples.back().is_some_and(|(_, d)| along(*d) > 0.);
        if !continued {
            self.samples.clear();
        }
        let age = |t| now.saturating_duration_since(t).as_secs_f64();
        while self.samples.front().is_some_and(|&(t, _)| age(t) >= 0.100) {
            self.samples.pop_front();
        }
        let count = delta.0.hypot(delta.1);
        let mut history = 0.;
        let mut observed = 0.;
        for &(t, d) in &self.samples {
            let projected = along(d) / count;
            history += projected * smooth((0.100 - age(t)) / 0.050);
            observed += projected.min(1.);
        }
        // 窗口内每个已过去的间隔只算一次真实输入，最多一格，碎格按实际份额计。
        // 10 格/秒以内沿用原曲线，随后在约 33 格/秒的区间内渐进提前消费部分尾程，
        // 避免下一格撞上债务上限。额外一格内按真实格数平滑开启，碎格不会突然提速。
        // 不为孤立合包或相同时间戳猜测间隔，也不把这个节奏计入位移增益。
        let elapsed = self.samples.front().map_or(0., |&(t, _)| age(t));
        self.samples.push_back((now, delta));
        let extra = (history + count.min(1.) - 1.).max(0.);
        let rate = extra / 0.075;
        let lead = if elapsed > 0. {
            MAX_LEAD * smooth(extra) * smooth((observed / elapsed - 10.) * 0.030)
        } else {
            0.
        };
        // 额外 14 格/秒到达半增益，极限 2.35 倍；整段函数没有速度档位跳变。
        (rate * rate / (rate * rate + 14. * 14.), continued, lead)
    }
}

/// 只压缩“新增”的路程，已有欠账不反复打折。线性区结束后斜率从 1 连续
/// 衰减到 0；减速时即便旧债超过新上限，也不把目标拉回头。两种输入共用，
/// 滚动的单位是 px，缩放的单位是 ln(倍率)。
fn accept(debt: f64, amount: f64, cap: f64) -> f64 {
    let linear = (cap * 0.76 - debt).clamp(0., amount);
    let room = cap - debt - linear;
    if room <= 0. || linear == amount {
        return linear;
    }
    linear - room * (-(amount - linear) / room).exp_m1()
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
    // 继承的归一化速度（每秒走过的剩余距离比例）。零表示新起步，没有旧速要匹配。
    initial: f64,
    // 仅同向快滚续接使用。只调整段内进度，不改变起止时刻、位移或接缝速度。
    lead: f64,
    wheel: bool,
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
            initial: 0.,
            lead: 0.,
            wheel: false,
            anchor_x: None,
        }
    }
    /// 令 E 为减去末速、再归一到起速 1 的指数。起步直接用 E慢，反向也立刻起速；
    /// 只有同向续接才取 v = v0·E快 + b·(E慢 − E快)，保持接缝处的位置和速度连续。
    /// 对速度解析积分，令总面积为 1 解出 b；不逐帧积分，也不在接缝打补丁。
    /// 两项在整段均非负，且终点都为零。极近边界续接时按剩余
    /// 距离缩短快衰减，保证 v0·面积快 < 1，绝不需要负速度来纠正越界。
    fn curve(&self, time: f64) -> (f64, f64) {
        if time >= self.duration {
            return (1., 0.);
        }
        // 将一部分位移移到快滚前段。令 u=t/T，额外时间为 lead·t·(1−exp(−q))·(1−u)²。
        // 两端的时间偏移及其一阶导数都为零，故接缝处位置、速度不变。中段按链式
        // 法则还原真实速度；(1−u)(1−3u) ≥ −1/3，故时钟速率 ≥ 1−lead/3 > 0。
        let (time, clock_speed) = if self.lead > 0. {
            let u = time / self.duration;
            let left = 1. - u;
            let q = time / (FAST_RATIO * self.tau);
            let rise = -(-q).exp_m1();
            (
                time * (1. + self.lead * rise * left * left),
                1. + self.lead * left * (rise * (1. - 3. * u) + q * (1. - rise) * left),
            )
        } else {
            (time, 1.)
        };
        let exponential = |tau: f64| {
            let tail = (-self.duration / tau).exp();
            let integral = |t: f64| (-tau * (-t / tau).exp_m1() - t * tail) / (1. - tail);
            (
                integral(time),
                ((-time / tau).exp() - tail) / (1. - tail),
                integral(self.duration),
            )
        };
        let v0 = self.initial;
        let (x, v, area) = exponential(self.tau);
        if v0 == 0. {
            return (x / area, v / area);
        }
        let (xf, vf, af) = exponential((FAST_RATIO * self.tau).min(0.9 / v0));
        let b = (1. - v0 * af) / (area - af);
        (
            (v0 * xf + b * (x - xf)).clamp(0., 1.),
            (v0 * vf + b * (v - vf)) * clock_speed,
        )
    }
    fn carry(&mut self, speed: f64, remaining: f64) {
        if speed * remaining > 0. {
            self.initial = speed / remaining;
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
    /// 锚点在页缝或书外时，纵坐标保留到最近页边的逻辑像素距离。
    /// 自由模式的横坐标也只缩放纸张，不放大左右空白，防止书被推到屏幕外。
    fn anchored_zoom(&mut self, cursor: XY, target: f64) -> f64 {
        let width = self.layout.bounds(self.view.zoom()).width;
        let x = (cursor.0 + self.view.scroll_x).clamp(0., width) - self.view.scroll_x;
        self.view.zoom_at(&self.layout, (x, cursor.1), target);
        if !self.free_anchor {
            self.view.scroll_x = horizontal(
                self.view.scroll_x,
                self.layout.bounds(self.view.zoom()).width,
                self.dimensions.0,
            );
        }
        x
    }
    pub fn pinch(&mut self, cursor: XY, factor: f64, now: Instant) {
        self.brake(now);
        if factor.is_finite() && factor > 0. && factor != 1. {
            self.destination = None;
            self.anchored_zoom(cursor, self.view.zoom() * factor);
        }
    }
    pub fn zoom_wheel(&mut self, cursor: XY, delta: f64, now: Instant) {
        if delta == 0. {
            return;
        }
        self.input = Default::default();
        let start = self.frame(now);
        let step = delta * std::f64::consts::LN_2 / 360.;
        let debt = (self.view.zoom() / start.zoom()).ln();
        // 只有同向缩放才继承未完成的对数差；反滚和切换模式从眼前这一帧出发。
        // 菜单预设可能正从 10% 跳到 6400%，不把它的巨大差值算成滚轮债务。
        let continuing =
            debt * step > 0. && self.motion.as_ref().is_some_and(|m| m.anchor_x.is_some());
        let speed = self.motion.as_ref().filter(|_| continuing).map_or(0., |m| {
            m.curve(now.duration_since(m.began).as_secs_f64()).1
                * (self.view.zoom() / m.from.zoom()).ln()
        });
        let debt = if continuing { debt } else { 0. };
        // 约 3 格内完整响应，连甩时最多再放大 1.72 倍（缩小完全对称）。
        let change = accept(debt.abs(), step.abs(), 1.72_f64.ln()).copysign(step);
        let target = (start.zoom() * (debt + change).exp()).clamp(MIN_ZOOM, MAX_ZOOM);
        if continuing && self.view.zoom() == target {
            return;
        }
        self.destination = None;
        self.view = start.clone();
        let anchor = self.anchored_zoom(cursor, target);
        self.motion = (self.view != start).then(|| {
            let dz = (target / start.zoom()).ln();
            let mut motion = Motion::new(start, now, ZOOM_TIME, ZOOM_TAU);
            motion.anchor_x = Some(anchor);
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
        let (power, continued, lead) = self.input.wheel.step(now, delta);
        let gain = 1. + 1.35 * power;
        let vertical = delta.1.abs() >= delta.0.abs();
        let axis = |v: &ViewportState| if vertical { v.scroll_y } else { v.scroll_x };
        let mut speed = 0.;
        if let Some(m) = &self.motion {
            // 触边会清空增益历史，但向边缘运动的滚轮段不能被同向输入反复重启。
            let to_edge = m.wheel
                && (axis(&self.view) - axis(&start)) * (if vertical { delta.1 } else { delta.0 })
                    > 0.;
            if (continued || to_edge) && m.from.zoom() == self.view.zoom() {
                speed = m.curve(now.duration_since(m.began).as_secs_f64()).1
                    * (axis(&self.view) - axis(&m.from));
            } else {
                // 包括松开 Ctrl：连同锚点与倍率一起冻结，绝不把缩放目标交给平移动画。
                self.view = start.clone();
                self.motion = None;
            }
        }
        self.destination = None;
        let before = self.view.clone();
        let span = if vertical {
            self.dimensions.1
        } else {
            self.dimensions.0
        };
        let count = delta.0.abs().max(delta.1.abs());
        // 合包确实包含多格位移，但不代表速度：只放宽尾程，不改变 gain 和阻尼。
        // 普通阅读留 0.32 屏，快滚或大包最多 0.55 屏；小窗线性区至少容纳完整一格。
        let burst = power.max(smooth((count - 1.) / 3.));
        let cap = (span * (0.32 + 0.23 * smooth((burst - 0.45) / 0.45))).max(STEP / 0.76);
        let debt = (axis(&before) - axis(&start)).abs();
        let factor = accept(debt, count * STEP * gain, cap) / count;
        self.pan_by((delta.0 * factor, delta.1 * factor));
        if self.view == before {
            // 饱和或已在向边界运动时不要重启动画。
            return;
        }
        let remaining = axis(&self.view) - axis(&start);
        let mut motion = Motion::new(start, now, 0.204 + 0.046 * power, 0.048 + 0.012 * power);
        motion.wheel = true;
        motion.carry(speed, remaining);
        if motion.initial > 0. {
            motion.lead = lead;
        }
        self.motion = Some(motion);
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
        // 只有鼠标抓手走这条路径；精确触控板由系统完成减速。
        let speed = v.0.hypot(v.1);
        let power = ((speed - 330.) / 2600.).clamp(0., 1.);
        let coast = 0.052;
        let factor = coast * (1. - 330. / speed) * (6000. / speed).min(1.);
        let start = self.view.clone();
        self.pan_by((v.0 * factor, v.1 * factor));
        self.motion = (self.view != start).then(|| {
            let mut motion = Motion::new(start, now, 0.220 + 0.060 * power, coast);
            motion.initial = 1. / factor;
            motion
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }
    #[test]
    fn cadence_fragments_and_packets() {
        let now = Instant::now();
        let gain = |interval, count| {
            let mut wheel = Wheel::default();
            let mut power = 0.;
            for i in 0..count {
                power = wheel.step(now + ms(i * interval), (0., 1.)).0;
            }
            1. + 1.35 * power
        };
        assert_eq!(gain(120u64, 5u64), 1.);
        assert!((1.45..1.70).contains(&gain(60, 5)));
        assert!((2.25..2.35).contains(&gain(16, 7)));
        assert!(gain(30, 5) < gain(16, 5));
        assert!((gain(99, 5) - gain(100, 5)).abs() < 0.001);
        assert_eq!(Wheel::default().step(now, (0., 5.)), (0., false, 0.));
        let mut s = test_session();
        let y = s.view.scroll_y;
        for i in 0..8 {
            s.roll((0., 0.125), now + ms(i * 8));
            assert_eq!(s.motion.as_ref().unwrap().lead, 0.);
        }
        assert_eq!(s.view.scroll_y - y, STEP);
    }
    #[test]
    fn five_notches_never_travel_less_at_a_faster_cadence() {
        let now = Instant::now();
        let mut previous = 0.;
        // 720px 视口逐毫秒扫过相邻档位，在每次重定向时同时检查位置与尾程。
        for interval in (16..=120).rev() {
            let mut s = test_session();
            assert_eq!(s.dimensions.1, 720.);
            let y = s.view.scroll_y;
            for i in 0..5 {
                let t = now + ms(i * interval);
                let eye = s.displayed_at(t);
                s.roll((0., 1.), t);
                assert_eq!(s.displayed_at(t), eye);
                assert!((0.0..=396.).contains(&(s.view.scroll_y - eye.scroll_y)));
            }
            let total = s.view.scroll_y - y;
            assert!(total >= previous, "{interval}ms: {total} < {previous}");
            if interval == 120 {
                assert_eq!(total, 390.);
            } else if interval == 60 || interval == 30 {
                assert!(total > previous);
            }
            previous = total;
        }
    }
    #[test]
    fn distances_and_stopping_envelope() {
        let now = Instant::now();
        for (count, steps, interval) in [
            (1., 1, 0),
            (0.125, 8, 8),
            (2., 1, 0),
            (1., 5, 181),
            (1., 5, 180),
            (1., 5, 120),
            (1., 5, 60),
            (1., 5, 30),
            (1., 5, 16),
            (5., 1, 0),
            (1., 120, 4),
        ] {
            let mut s = test_session();
            let y = s.view.scroll_y;
            let mut last = y;
            let mut t = now;
            for i in 0..steps {
                t = now + ms(i * interval);
                let eye = s.displayed_at(t);
                s.roll((0., count), t);
                assert_eq!(s.displayed_at(t), eye);
                assert!(
                    s.view.scroll_y >= last
                        && s.view.scroll_y - eye.scroll_y <= s.dimensions.1 * 0.55 + 1e-9
                );
                last = s.view.scroll_y;
            }
            let remaining = |dt| last - s.displayed_at(t + ms(dt)).scroll_y;
            println!(
                "steps={steps} count={count} interval={interval} total={:.2} debt={:.2} debt50={:.2} debt100={:.2}",
                last - y,
                remaining(0),
                remaining(50),
                remaining(100)
            );
            if interval >= 100 || steps == 8 || (steps == 1 && count <= 2.) {
                assert_eq!(last - y, count * steps as f64 * STEP);
            }
            if interval >= 60 || (steps == 1 && count <= 2.) {
                assert!(remaining(0) <= s.dimensions.1 * 0.35);
            }
            if steps == 1 && count == 5. {
                assert!((340.0..=380.).contains(&(last - y)));
            }
            for hz in [60, 120, 144, 160, 240] {
                let mut prev = s.displayed_at(t).scroll_y;
                for i in 1..=hz / 3 {
                    let next = s
                        .displayed_at(t + Duration::from_secs_f64(i as f64 / hz as f64))
                        .scroll_y;
                    assert!(next >= prev && next <= last);
                    prev = next;
                }
                assert_eq!(prev, last);
            }
        }
        let mut s = test_session();
        s.dimensions.1 = 120.;
        let y = s.view.scroll_y;
        s.roll((0., 1.), now);
        assert_eq!(s.view.scroll_y - y, STEP);
    }
    #[test]
    fn cold_scroll_and_zoom_respond_on_first_frame() {
        let mut s = test_session();
        let now = Instant::now();
        let y = s.view.scroll_y;
        s.roll((0., 1.), now);
        for hz in [60, 120, 144, 160, 240] {
            let distance = s
                .displayed_at(now + Duration::from_secs_f64(1. / hz as f64))
                .scroll_y
                - y;
            println!("hz={hz} first={distance:.3}");
            if hz == 160 {
                assert!((8.0..=10.5).contains(&distance));
            }
        }
        let mut s = test_session();
        let initial = s.view.zoom();
        s.zoom_wheel((450., 360.), 72., now);
        let first = s.displayed_at(now + Duration::from_micros(6250)).zoom() / initial;
        println!("160Hz zoom={first:.6}");
        assert!((1.015..1.020).contains(&first));
    }
    #[test]
    fn matched_speed_monotone_at_every_retarget() {
        let now = Instant::now();
        let mut s = test_session();
        let dt = Duration::from_micros(1);
        s.roll((0., 1.), now);
        for i in 1..=12 {
            let t = now + ms(i * 16);
            let pos = s.displayed_at(t).scroll_y;
            let incoming = pos - s.displayed_at(t - dt).scroll_y;
            s.roll((0., 1.), t);
            assert_eq!(s.displayed_at(t).scroll_y, pos);
            let outgoing = s.displayed_at(t + dt).scroll_y - pos;
            assert!((incoming - outgoing).abs() < incoming * 0.001);
        }
        // 极端续接（靠近页边）也不允许靠回弹来消化多余速度。
        let check_curve = |initial, lead| {
            let mut m = Motion::new(s.view.clone(), now, 0.210, 0.05);
            m.initial = initial;
            m.lead = lead;
            let (start, speed) = m.curve(0.);
            assert_eq!(start, 0.);
            if initial == 0. {
                assert!(speed > 0.);
            } else {
                assert_eq!(speed, initial);
            }
            let mut last = 0.;
            for n in 1..=2100 {
                let (p, speed) = m.curve(n as f64 / 10000.);
                assert!((last..=1.).contains(&p) && speed >= 0.);
                last = p;
            }
            assert_eq!(m.curve(0.210), (1., 0.));
        };
        check_curve(0., 0.);
        for initial in [4., 28., 120., 1e5] {
            check_curve(initial, 0.);
            check_curve(initial, MAX_LEAD);
        }
    }
    #[test]
    fn reverse_and_brake_discard_unspent_distance() {
        let mut s = test_session();
        let now = Instant::now();
        let y = s.view.scroll_y;
        s.roll((0., 1.), now);
        assert_eq!(s.view.scroll_y - y, STEP);
        s.roll((0., 1.), now + ms(12));
        let reverse = now + ms(22);
        let eye = s.displayed_at(reverse);
        s.roll((0., -1.), reverse);
        assert_eq!(s.displayed_at(reverse), eye);
        assert_eq!(s.view.scroll_y, eye.scroll_y - STEP);
        let t = reverse + ms(6);
        let stopped = s.displayed_at(t);
        assert!(stopped.scroll_y < eye.scroll_y);
        s.brake(t);
        assert_eq!(s.frame(t + ms(400)), stopped);
        s.view.scroll_y = -12.;
        s.roll((0., -1.), t);
        assert!(s.motion.is_none() && s.input.wheel.samples.is_empty());
        s.roll((0., 1.), t + ms(6));
        assert_eq!(s.view.scroll_y, 66.);
        s.stop_input();
        s.view.scroll_y = 10.;
        for n in 0..30 {
            s.roll((0., -1.), t + ms(n * 8));
        }
        assert_eq!(s.displayed_at(t + ms(240)).scroll_y, -12.);
    }
    #[test]
    fn direct_pixels_fling_and_slow_release() {
        let now = Instant::now();
        let release = |dist, delay: u64| {
            let mut s = test_session();
            let start = s.view.scroll_y;
            s.track(now);
            s.direct((0.75, dist), now + ms(40));
            assert_eq!(s.displayed().scroll_y, start + dist);
            s.release(now + ms(40 + delay));
            s.view.scroll_y - start - dist
        };
        assert!(release(80., 1) > 0.);
        assert_eq!(release(7., 0), 0.);
        assert_eq!(release(80., 60), 0.);
        let mut s = test_session();
        let start = s.view.scroll_y;
        s.pixels((0., 80.75));
        s.release(now);
        assert!(s.motion.is_none());
        assert_eq!(s.view.scroll_y, start + 80.75);
    }
    #[test]
    fn vertical_edge_clears_hand_momentum() {
        let mut s = test_session();
        let now = Instant::now();
        s.view.scroll_y = 50.;
        s.track(now);
        s.direct((1., -100.), now + ms(22));
        s.release(now + ms(23));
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
        assert!((at.zoom().ln() - s.view.zoom().ln() * ease).abs() < 1e-10 && at.zoom() > 1.005);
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
        s.zoom_wheel(cursor, -720., now + ms(220));
        check(&s, now + ms(220));
        assert_eq!(s.frame(now + ms(440)), s.view);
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

    #[test]
    fn reverse_zoom_then_pan_freezes_displayed_scale_and_anchor() {
        let cursor = (580., 170.);
        let now = Instant::now();
        for sign in [1., -1.] {
            let mut s = test_session();
            s.free_anchor = true;
            s.zoom_wheel(cursor, sign * 216., now);
            let t = now + ms(16);
            let eye = s.displayed_at(t);
            s.zoom_wheel(cursor, -sign * 72., t);
            assert_eq!(s.displayed_at(t), eye);
            let next = s.displayed_at(t + ms(4));
            assert!((next.zoom() - eye.zoom()) * sign < 0.);
            assert!((s.view.zoom() / eye.zoom() - 2f64.powf(-sign / 5.)).abs() < 1e-10);
            s.roll((0., 1.), t + ms(4));
            assert_eq!(s.displayed_at(t + ms(4)), next);
            assert_eq!(s.view.zoom(), next.zoom());
            assert_eq!(s.view.scroll_x, next.scroll_x);
            assert_eq!(s.view.scroll_y, next.scroll_y + STEP);
            let eye = s.displayed_at(t + ms(14));
            s.zoom_wheel(cursor, sign * 72., t + ms(14));
            assert_eq!(s.displayed_at(t + ms(14)), eye);
        }
    }
    #[test]
    fn interrupt_large_preset_does_not_inherit_its_debt() {
        let mut s = test_session();
        let from = s.view.clone();
        s.zoom(64.);
        s.animate_to(from);
        let now = Instant::now() + ms(12);
        let z = s.displayed_at(now).zoom();
        s.zoom_wheel((300., 400.), 72., now);
        assert!((s.view.zoom() / z - 2f64.powf(0.2)).abs() < 1e-10);
    }
    #[test]
    fn log_cap_and_direct_pinch_at_edges_seams_and_rotation() {
        let now = Instant::now();
        let mut s = test_session();
        s.free_anchor = true;
        for sign in [1., -1.] {
            for i in 0..20 {
                let t = now + ms(i * 4);
                let before = s.displayed_at(t);
                s.zoom_wheel((410., 210.), sign * 3600., t);
                assert!((s.view.zoom() / before.zoom()).ln().abs() <= 1.72_f64.ln() + 1e-10);
            }
            s.brake(now + ms(100));
        }
        for rotation in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
            s.layout.rotate_all(rotation);
            for page in [0, 40, 520] {
                s.jump(page);
                let r = s.layout.page_rect(page, s.view.zoom());
                let cursor = (4., r.y - s.view.scroll_y - 5.);
                let x = s.view.scroll_x;
                for factor in [2., 0.5, 1000., 0.00001, 10.] {
                    let z = s.view.zoom();
                    s.pinch(cursor, factor, now);
                    assert!(s.motion.is_none());
                    assert_eq!(s.view.zoom(), (z * factor).clamp(MIN_ZOOM, MAX_ZOOM));
                    let r = s.layout.page_rect(page, s.view.zoom());
                    assert!((r.y - s.view.scroll_y - cursor.1 - 5.).abs() < 1e-7);
                    if x + cursor.0 <= 0. {
                        assert!((s.view.scroll_x - x).abs() < 1e-9);
                    }
                }
            }
        }
    }
}
