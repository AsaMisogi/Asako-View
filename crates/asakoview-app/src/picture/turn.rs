//! 滚轮发出的是“再走几组”，不是绝对页码。输入、准备、实际提交分开；
//! 只有画布真正画过一组才从待办里扣掉这一步，避免两格合包吞掉中间一页。
use super::*;

// 快速扫页与拖动用同一驻留期；到期后即使鼠标还没抬起也启动正式解码。
pub(super) const DWELL: Duration = Duration::from_millis(40);

#[derive(Default)]
pub(super) struct Turns {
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

impl WorkspaceWindow {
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
        self.move_picture(id, index, w, cx);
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
