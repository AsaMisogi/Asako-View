//! 滚轮发出的是“再走几组”，不是绝对页码。输入、准备、实际提交分开；
//! 只有画布真正画过一组才从待办里扣掉这一步，避免两格合包吞掉中间一页。
use super::*;

#[derive(Default)]
pub(super) struct Turns {
    // 待办相对最后已提交位置计算。保留起点才能正确撤回从偶数页开始的非标准双页。
    base: usize,
    pending: isize,
    staged: isize,
    burst: isize,
    merged: bool,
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
        self.last = Some(now);
        self.burst = self.burst.saturating_add(steps);
        self.pending = self.pending.saturating_add(steps);
        // 快扫在真正上屏前反向一格，只修正终点，不把刚合并过的中间页再拆出来播放。
        self.merged = self.pending != 0
            && (self.merged || self.pending.unsigned_abs() >= 3 || self.burst.unsigned_abs() >= 3);
    }

    fn prepare(&mut self, len: usize, width: usize) -> usize {
        // 连续扫动只留净终点；不能把中间组排成长队，在用户松手后补播。
        self.staged = if self.merged {
            self.pending
        } else {
            self.pending.signum()
        };
        if self.staged == 0 {
            self.base
        } else {
            cycle(
                self.base,
                len,
                width,
                self.staged > 0,
                self.staged.unsigned_abs(),
            )
        }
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
        p.turns.push(p.index, steps, now);
        p.counter_at = Some(now);
        self.prepare_turn(id, w, cx);
        cx.notify();
    }
    pub(super) fn prepare_turn(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        let p = pic_mut(cx, id);
        let width = if p.double() { 2 } else { 1 };
        let index = p.turns.prepare(p.files.len(), width);
        p.slides.cancel();
        self.move_picture(id, index, w, cx);
    }
}

#[test]
fn two_detents_wait_for_paint_and_fast_input_has_no_tail() {
    let mut t = Turns::default();
    let now = Instant::now();
    t.push(0, 2, now);
    assert_eq!(t.prepare(9, 2), 2);
    assert!(t.presented(2));
    assert_eq!(t.prepare(9, 2), 4);
    assert!(!t.presented(4));
    for i in 1..=3 {
        t.push(4, 1, now + Duration::from_millis(300 + 16 * i));
        assert_eq!(t.prepare(9, 1), if i == 3 { 7 } else { 5 });
    }
    assert!(!t.presented(7));
    t.push(7, -2, now + Duration::from_secs(1));
    assert_eq!(t.prepare(9, 1), 6);
    t.push(6, 1, now + Duration::from_secs(1));
    assert_eq!(t.prepare(9, 1), 6);
    t.push(6, 1, now + Duration::from_secs(1));
    assert_eq!(t.prepare(9, 1), 7);
    assert!(!t.pending());
}

#[test]
fn reverse_before_commit_restores_unaligned_spread() {
    let mut t = Turns::default();
    let now = Instant::now();
    t.push(1, -1, now);
    assert_eq!(t.prepare(5, 2), 0);
    t.push(0, 1, now);
    assert_eq!(t.prepare(5, 2), 1);
}

#[test]
fn correcting_a_sweep_does_not_requeue_pages() {
    let mut turns = Turns::default();
    let now = Instant::now();
    turns.push(0, 3, now);
    assert_eq!(turns.prepare(9, 1), 3);
    turns.push(3, -1, now);
    assert_eq!(turns.prepare(9, 1), 2);
    assert!(!turns.presented(2));
    assert!(!turns.pending());
    turns.push(2, 2, now + Duration::from_secs(1));
    assert_eq!(turns.prepare(9, 1), 3);
    assert!(turns.presented(3));
    assert!(!turns.presented(3));
    assert!(turns.pending());
}
