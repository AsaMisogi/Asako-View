//! 滚轮发出的是“再走几组”，不是绝对页码。输入、准备、实际提交分开；
//! 只有画布真正画过一组才从待办里扣掉这一步，避免两格合包吞掉中间一页。
use super::*;

// 快速扫页与拖动用同一驻留期；到期后即使鼠标还没抬起也启动正式解码。
pub(super) const DWELL: Duration = Duration::from_millis(40);

#[derive(Clone, Copy, Default)]
pub(super) enum TurnSource {
    User,
    // 拖动中途可能已画过终点，只有抬键才算确认。
    Release(usize),
    #[default]
    Passive,
}
impl TurnSource {
    pub(super) fn hint(
        self,
        enabled: bool,
        from: usize,
        index: usize,
        visible: usize,
        total: usize,
    ) -> BoundaryHint {
        let from = match self {
            Self::User => from,
            Self::Release(origin) => origin,
            Self::Passive => return BoundaryHint::Off,
        };
        BoundaryHint::request(enabled, from, index, visible, total)
    }
}

#[derive(Default)]
pub(super) struct Turns {
    source: TurnSource,
    // 待办相对最后已提交位置计算。保留起点才能正确撤回从偶数页开始的非标准双页。
    base: usize,
    pending: isize,
    staged: isize,
    burst: isize,
    merged: bool,
    // 画布提交可以清掉 staged，但不能让相邻两次脉冲之间的空档误触发反向预取。
    swept_at: Option<Instant>,
    last: Option<Instant>,
}

impl Turns {
    fn push(&mut self, index: usize, steps: isize, now: Instant) {
        if self.pending == 0 {
            self.base = index;
        }
        if self.burst.signum() != steps.signum()
            || self
                .last
                .is_none_or(|t| now.duration_since(t) > Duration::from_millis(110))
        {
            self.burst = 0;
        }
        let rapid = self.last.is_some_and(|t| now.duration_since(t) <= DWELL);
        self.last = Some(now);
        self.burst = self.burst.saturating_add(steps);
        self.pending = self.pending.saturating_add(steps);
        // 快扫在真正上屏前反向一格，只修正终点，不把刚合并过的中间页再拆出来播放。
        self.merged = self.pending != 0
            && (rapid
                || self.merged
                || self.pending.unsigned_abs() >= 3
                || self.burst.unsigned_abs() >= 3);
        self.swept_at = self.merged.then_some(now);
    }

    fn prepare(&mut self, len: usize, spread: Spread) -> usize {
        // 连续扫动只留净终点；不能把中间组排成长队，在用户松手后补播。
        self.staged = if self.merged {
            self.pending
        } else {
            self.pending.signum()
        };
        if self.staged == 0 {
            self.base
        } else {
            spread.cycle(self.base, len, self.staged > 0, self.staged.unsigned_abs())
        }
    }

    // 离散两格：逻辑位置只走到第一组，解码器可同时抢跑第二组；反向修正时立即撤回。
    pub(super) fn ahead(&self, len: usize, spread: Spread) -> Option<usize> {
        (self.staged != 0 && self.pending != self.staged).then(|| {
            spread.cycle(
                self.base,
                len,
                self.pending > 0,
                self.pending.unsigned_abs(),
            )
        })
    }
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.swept_at.map(|t| t + DWELL)
    }
    pub(super) fn moving(&self) -> bool {
        self.swept_at.is_some_and(|t| t.elapsed() < DWELL)
    }

    pub(super) fn presented(&mut self, index: usize) -> bool {
        // 弹层、失焦等使下一组暂缓准备。重复绘制上一帧不是一次新的提交。
        if self.staged == 0 {
            return false;
        }
        self.pending -= self.staged;
        self.merged = false;
        self.staged = 0;
        self.base = index;
        self.pending != 0
    }
    pub(super) fn pending(&self) -> bool {
        self.pending != 0
    }
    pub(super) fn sweeping(&self) -> bool {
        self.merged
    }
    pub(super) fn preparing(&self) -> bool {
        self.staged != 0
    }
}

/// 拖条是绝对坐标，不能把事件排成滚轮步数。target 立刻跟手；display_target
/// 是下一次交给画布的整组，只有 present 真正画过它，才允许慢拖迈出下一步。
pub(super) struct StripIntent {
    origin: usize,
    pub(super) target: usize,
    display_target: usize,
    // None 表示按下/掉头后的第一目标还没上屏，不能把它冒充已确认页。
    ack: Option<usize>,
    forward: bool,
    directed: bool,
    last: Instant,
    speed: f32,
    // 急扫只保护一个已经开工的近邻，既不排历史队列，也不让它阻塞新目标。
    handoff: Option<(usize, Instant)>,
}
impl StripIntent {
    fn down(origin: usize, index: usize, forward: bool, now: Instant) -> Self {
        Self {
            origin,
            target: index,
            display_target: index,
            ack: Some(index),
            forward,
            directed: false,
            last: now,
            speed: 0.,
            handoff: None,
        }
    }
    fn point(&mut self, index: usize, forward: bool, now: Instant, running: Option<usize>) -> bool {
        let delta = self.target.abs_diff(index);
        if delta == 0 {
            return false;
        }
        let reverse = self.directed && self.forward != forward;
        self.directed = true;
        let dt = now.duration_since(self.last).as_secs_f32().max(0.004);
        let rate = delta as f32 / dt;
        self.speed = if reverse {
            rate
        } else {
            self.speed * 0.35 + rate * 0.65
        };
        self.last = now;
        self.target = index;
        self.forward = forward;
        let base = self.ack.unwrap_or(self.display_target);
        let slow = delta <= 2 && base.abs_diff(index) <= 2 && (index > base) == forward;
        if reverse {
            self.ack = None;
            self.handoff = None;
            self.display_target = index;
        } else if slow {
            self.handoff = None;
            self.display_target = match self.ack {
                None if delta == 1 => self.display_target,
                Some(ack) if ack.abs_diff(index) == 2 => ack.midpoint(index),
                _ => index,
            };
        } else {
            if self.handoff.is_none()
                && let Some(active) = running
                && Some(active) != self.ack
                && (index > active) == forward
            {
                self.handoff = Some((active, now + DWELL));
            }
            self.display_target = index;
        }
        reverse
    }
    pub(super) fn deadline(&self) -> Instant {
        self.last + Duration::from_millis(120)
    }
    pub(super) fn ahead(&self) -> Option<usize> {
        (self.display_target != self.target)
            .then_some(self.target)
            .or_else(|| self.handoff.map(|h| h.0))
    }
    pub(super) fn predict(&self, len: usize) -> Option<usize> {
        if self.speed < 15. || self.ahead().is_some() {
            return None;
        }
        // 用实测页速外推约一帧；边缘不环绕，反向时不沿用旧速度。
        let n = (self.speed * 0.018).round().clamp(1., 12.) as usize;
        let i = if self.forward {
            self.target.saturating_add(n).min(len - 1)
        } else {
            self.target.saturating_sub(n)
        };
        (i != self.target).then_some(i)
    }
    pub(super) fn presented(&mut self, index: usize) -> bool {
        if index != self.display_target {
            return false;
        }
        self.ack = Some(index);
        self.handoff = None;
        self.display_target = self.target;
        index != self.target
    }
}

impl WorkspaceWindow {
    pub(super) fn strip_input(
        &mut self,
        id: TabId,
        index: usize,
        forward: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = pic(cx, id);
        let down = p.strip.is_none();
        let moved = p.indicator() != index;
        let held = self.drag.is_some();
        #[cfg(feature = "smoke")]
        if let Some(stats) = &p.strip_stats {
            stats.borrow_mut().target(index, moved, held, p.double());
        }
        if !held {
            let p = pic_mut(cx, id);
            let forward = if moved { forward } else { p.forward };
            let source = p
                .strip
                .take()
                .map_or(TurnSource::User, |s| TurnSource::Release(s.origin));
            self.seek_picture(id, index, forward, source, w, cx);
            raster::sync(id, self.split.is_none(), false, cx);
            cx.notify();
            return;
        }
        if !down && !moved {
            return;
        }
        let running = raster::in_flight(p).then_some(p.index);
        let hit = raster::group_hit(id, index, cx);
        let now = Instant::now();
        let p = pic_mut(cx, id);
        p.boundary = BoundaryHint::Off;
        let old = p.indicator();
        let origin = p.displayed_index();
        let s = p
            .strip
            .get_or_insert_with(|| StripIntent::down(origin, index, forward, now));
        if down && moved {
            s.directed = true;
            s.ack = None;
        }
        let reverse = s.point(index, forward, now, running);
        p.forward = s.forward;
        if reverse {
            // 折返两侧都值得留；不因此给旧方向续发解码票。
            let painted = p.index;
            raster::mark_turn(id, old, cx);
            if painted != old {
                raster::mark_turn(id, painted, cx);
            }
        }
        if down || reverse || hit {
            self.flush_strip(id, now, w, cx);
            raster::sync(id, false, true, cx);
            if reverse {
                raster::mark_turn(id, index, cx);
            }
        }
        // 普通 MouseMove 只改指示页；同一帧不反复搬工作集、改标题或撤销任务。
        cx.notify();
    }
    pub(super) fn flush_strip(
        &mut self,
        id: TabId,
        now: Instant,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut s) = pic_mut(cx, id).strip.take() else {
            return;
        };
        if let Some((i, until)) = s.handoff {
            let radius = (s.speed * 0.04).ceil().clamp(3., 24.) as usize;
            if now >= until || i.abs_diff(s.target) > radius || raster::group_hit(id, s.target, cx)
            {
                s.handoff = None;
            } else if raster::group_hit(id, i, cx) {
                s.display_target = i;
                s.handoff = None;
            }
        }
        if pic(cx, id).index != s.display_target || pic(cx, id).turns.pending() {
            self.seek_picture(id, s.display_target, s.forward, TurnSource::Passive, w, cx);
        }
        pic_mut(cx, id).strip = Some(s);
    }

    // 等待驻留、页码消退或网络提示时不占用合成器；新截止点替换旧单次任务。
    pub(super) fn picture_wake(id: TabId, at: Option<Instant>, cx: &mut Context<Self>) {
        if pic(cx, id).wake.as_ref().map(|a| a.0) == at {
            return;
        }
        let wake = at.map(|at| wake_task(at, cx));
        pic_mut(cx, id).wake = wake;
    }

    pub(crate) fn picture_steps(
        &mut self,
        id: TabId,
        steps: isize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = pic_mut(cx, id);
        let now = Instant::now();
        // 输入符号才是意图：跨首尾、多圈、反向纠偏都不能由目标下标推断。
        p.forward = steps > 0;
        // 记录输入时的发起栏，不能等下一组上屏时再读可能已切换的焦点。
        p.turns.source = if self.nav.reading() == Some(id) {
            TurnSource::User
        } else {
            TurnSource::Passive
        };
        p.turns.push(p.index, steps, now);
        p.counter_at = Some(now);
        self.prepare_turn(id, w, cx);
        // 输入回调里就抢占过时的工作集，不等下一次渲染才取消预取、发起 Mid。
        let moving = pic(cx, id).turns.moving();
        raster::sync(id, self.split.is_none(), moving, cx);
        cx.notify();
    }
    pub(super) fn prepare_turn(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        let p = pic_mut(cx, id);
        let index = p.turns.prepare(p.files.len(), p.spread);
        p.slides.cancel();
        let source = p.turns.source;
        self.move_picture(id, index, source, w, cx);
    }
}

#[cfg(test)]
fn spread(width: usize) -> Spread {
    Spread {
        mode: if width == 2 {
            PageLayoutMode::Double
        } else {
            PageLayoutMode::Single
        },
        order: Default::default(),
        cover: false,
    }
}
#[test]
fn boundary_hints_follow_user_wrap_and_strip_release_only() {
    use super::boundary::Edge::*;
    use BoundaryHint::*;
    let first = spread(1).cycle(3, 4, true, 1);
    let last = spread(2).cycle(0, 4, false, 1);
    assert_eq!(TurnSource::User.hint(true, 3, first, 1, 4), Pending(First));
    assert_eq!(TurnSource::User.hint(true, 0, last, 2, 4), Pending(Last));
    // 幻灯片、联动跟随栏、拖条中途都走被动路径。
    assert_eq!(TurnSource::Passive.hint(true, 3, first, 1, 4), Off);
    assert_eq!(
        TurnSource::Release(2).hint(true, 0, 0, 1, 4),
        Pending(First)
    );
    assert_eq!(TurnSource::Release(0).hint(true, 2, 0, 1, 4), Off);
}

#[test]
fn two_detents_wait_for_paint_and_fast_input_has_no_tail() {
    let mut t = Turns::default();
    let now = Instant::now();
    t.push(0, 2, now);
    assert_eq!(t.prepare(9, spread(2)), 2);
    assert_eq!(t.ahead(9, spread(2)), Some(4));
    assert!(t.presented(2));
    assert_eq!(t.prepare(9, spread(2)), 4);
    assert!(!t.presented(4));
    for i in 1..=3 {
        t.push(4, 1, now + Duration::from_millis(300 + 16 * i));
        assert_eq!(t.prepare(9, spread(1)), 4 + i as usize);
    }
    assert!(!t.presented(7));
    t.push(7, -2, now + Duration::from_secs(1));
    assert_eq!(t.prepare(9, spread(1)), 6);
    t.push(6, 1, now + Duration::from_secs(1));
    assert_eq!(t.prepare(9, spread(1)), 6);
    t.push(6, 1, now + Duration::from_secs(1));
    assert_eq!(t.prepare(9, spread(1)), 7);
    assert!(!t.pending());
}

#[test]
fn reverse_before_commit_restores_unaligned_spread() {
    let mut t = Turns::default();
    let now = Instant::now();
    t.push(1, -1, now);
    assert_eq!(t.prepare(5, spread(2)), 0);
    t.push(0, 1, now);
    assert_eq!(t.prepare(5, spread(2)), 1);
}

#[test]
fn correcting_a_sweep_does_not_requeue_pages() {
    let mut turns = Turns::default();
    let now = Instant::now();
    turns.push(0, 3, now);
    assert_eq!(turns.prepare(9, spread(1)), 3);
    turns.push(3, -1, now);
    assert_eq!(turns.prepare(9, spread(1)), 2);
    assert!(!turns.presented(2));
    assert!(!turns.pending());
    turns.push(2, 2, now + Duration::from_secs(1));
    assert_eq!(turns.prepare(9, spread(1)), 3);
    assert!(turns.presented(3));
    assert!(!turns.presented(3));
    assert!(turns.pending());
}

#[test]
fn rapid_second_pulse_and_wrapping_lookahead() {
    let mut turns = Turns::default();
    let now = Instant::now();
    turns.push(0, -2, now);
    assert_eq!(turns.prepare(7, spread(2)), 6);
    assert_eq!(turns.ahead(7, spread(2)), Some(4));
    turns.push(6, 1, now + DWELL);
    assert_eq!(turns.prepare(7, spread(2)), 6);
    assert!(turns.sweeping());
    assert_eq!(turns.ahead(7, spread(2)), None);
    assert!(!turns.presented(6));
    turns.push(6, 1, now + Duration::from_secs(1));
    assert_eq!(turns.prepare(7, spread(2)), 0);
    turns.push(0, 1, now + Duration::from_secs(1) + DWELL);
    assert_eq!(turns.prepare(7, spread(2)), 2);
    assert!(!turns.presented(2));
}

#[test]
fn strip_stages_two_positions_until_real_paint() {
    let t = Instant::now();
    let mut s = StripIntent::down(12, 12, true, t);
    assert!(!s.point(14, true, t + Duration::from_millis(90), None));
    assert_eq!((s.target, s.display_target, s.ahead()), (14, 13, Some(14)));
    assert!(!s.presented(12)); // 候场重播不算确认
    assert!(s.presented(13));
    assert_eq!(s.display_target, 14);
    assert!(!s.presented(14));
    assert_eq!(s.ahead(), None);
}
#[test]
fn fast_strip_protects_one_real_flight_then_reverses() {
    let t = Instant::now();
    let mut s = StripIntent::down(4, 4, true, t);
    s.point(20, true, t + Duration::from_millis(20), None);
    assert!(s.predict(225).unwrap() > 20);
    s.point(24, true, t + Duration::from_millis(24), Some(20));
    s.point(27, true, t + Duration::from_millis(26), Some(24));
    assert_eq!(s.ahead(), Some(20));
    assert!(s.point(25, false, t + Duration::from_millis(28), Some(24)));
    assert_eq!((s.ahead(), s.display_target), (None, 25));
    assert!(s.predict(225).unwrap() < 25);
    s.point(24, false, t + Duration::from_millis(50), Some(25));
    assert_eq!((s.display_target, s.ahead()), (25, Some(24)));
    assert!(s.presented(25));
    assert_eq!(s.display_target, 24);
}
