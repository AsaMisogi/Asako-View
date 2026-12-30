//! 每个编辑会话同时只排一次下一帧。鼠标抬起是同步屏障，不能等下一帧再落笔。
use super::*;
type Input = (Point<Pixels>, bool);
#[derive(Default)]
pub(super) struct InputFrame {
    pub(super) ticket: u64,
    pub(super) line: Vec<Input>,
    last: Option<Input>,
    down: Option<Point<Pixels>>,
    crossed: bool,
    slider: Option<f32>,
    applied: Option<f32>,
    before: Option<Box<Options>>,
    crop: Option<Composition>,
    selection: Option<PixelSelection>,
}
impl InputFrame {
    pub fn start(&mut self, pos: Point<Pixels>, sel: Option<PixelSelection>) {
        *self = Self {
            down: Some(pos),
            selection: sel,
            ..Default::default()
        };
    }
    pub fn applied(&mut self, pos: Point<Pixels>, shift: bool) {
        self.last = Some((pos, shift))
    }
    fn push(&mut self, input: Input, line: bool, threshold: bool) {
        if threshold
            && !self.crossed
            && let Some(down) = self.down
        {
            let p = input.0 - down;
            self.crossed = f32::from(p.x).hypot(f32::from(p.y)) > 2.5;
            if !self.crossed {
                return;
            }
        }
        if !line {
            self.line.clear();
        }
        if !self
            .line
            .last()
            .copied()
            .or(self.last)
            .is_some_and(|old| old == input || line && old.0 == input.0)
        {
            self.line.push(input)
        }
    }
    fn reserve(&mut self) -> Option<u64> {
        if self.ticket != 0 {
            return None;
        }
        self.ticket = next_revision();
        Some(self.ticket)
    }
}
impl Editor {
    pub(super) fn queue_input(&mut self, pos: Point<Pixels>, shift: bool) {
        let line = matches!(
            self.gesture,
            Some(
                Gesture::QueuedInk(_)
                    | Gesture::Stroke { .. }
                    | Gesture::Effect(..)
                    | Gesture::Erase(..)
                    | Gesture::Delete(..)
                    | Gesture::Mask(_)
            )
        );
        let threshold = matches!(
            self.gesture,
            Some(
                Gesture::Object { .. }
                    | Gesture::MoveText(..)
                    | Gesture::TextTransform(_)
                    | Gesture::Pixels(..)
                    | Gesture::Range(..)
                    | Gesture::Float(..)
            )
        ) || self.tool == Tool::Marquee
            && matches!(self.gesture, Some(Gesture::Box { .. }));
        self.input_frame.push((pos, shift), line, threshold);
    }
    fn flush_input(&mut self) -> Result<()> {
        self.input_frame.ticket = 0;
        let mut line = std::mem::take(&mut self.input_frame.line);
        for (pos, shift) in line.drain(..) {
            self.drag(pos, shift)?;
            self.input_frame.applied(pos, shift);
        }
        self.input_frame.line = line;
        Ok(())
    }
    pub(super) fn cancel_pointer(&mut self) {
        self.stage.pan = None;
        self.picker = None;
        self.cancel_motion();
        let frame = std::mem::take(&mut self.input_frame);
        if self.slider.take().is_some() {
            self.tiles.cancel_slider();
            if let Some(o) = frame.before {
                self.options = *o;
            }
            if let Some(c) = frame.crop {
                let _ = self.preview_crop(c);
            } else if self.typing() {
                let _ = self.style_text();
            } else if let Some(sel) = self.effect {
                let _ = self.preview_effect(sel);
            } else {
                self.discard_draft();
                self.sync_object();
            }
        }
        match self.gesture.take() {
            Some(Gesture::TextTransform(t)) => self.restore_transform(&t),
            Some(Gesture::MoveText(_, pos)) => {
                if let Some(t) = &mut self.text {
                    t.object.position = pos;
                    let _ = self.update_text();
                }
            }
            Some(Gesture::Range(..) | Gesture::Mask(_) | Gesture::Box { .. })
                if self.tool == Tool::Marquee =>
            {
                self.set_selection(frame.selection)
            }
            Some(Gesture::Box { .. }) => self.abort(),
            Some(
                Gesture::Pick | Gesture::SelectText(_) | Gesture::Float(..) | Gesture::Pixels(..),
            )
            | None => {}
            _ => self.discard_draft(),
        }
    }
    pub(crate) fn lose_pointer(&mut self, w: &mut Window) {
        if matches!(&self.gesture,Some(Gesture::QueuedInk(q)) if q.up) {
            return;
        }
        if self.gesture.is_some()
            || self.stage.pan.is_some()
            || self.slider.is_some()
            || self.picker.is_some()
        {
            w.release_pointer();
            self.cancel_pointer();
        }
    }
}

pub(super) fn flush(id: TabId, up: bool, w: &mut Window, cx: &mut App) {
    let e = &mut pic_mut(cx, id).editor;
    let rev = e.revision;
    if e.large_ink() {
        if up {
            w.release_pointer();
        }
        ink::dispatch(id, up, cx);
        return;
    }
    let result = e
        .flush_input()
        .and_then(|_| if up { e.release_drag() } else { Ok(()) });
    if result.is_err() {
        e.cancel_pointer();
        w.release_pointer();
    }
    if up {
        e.input_frame = Default::default();
    }
    transform::pump(id, cx);
    picker::pump(id, cx);
    finish(id, rev, result, cx);
}
pub(super) fn schedule(id: TabId, w: &Window, cx: &mut App) {
    let e = &mut pic_mut(cx, id).editor;
    if e.input_frame.line.is_empty() {
        return;
    }
    let Some(ticket) = e.input_frame.reserve() else {
        return;
    };
    let rev = e.revision;
    w.on_next_frame(move |w, cx| {
        if pending(cx, id, rev).is_some_and(|e| e.input_frame.ticket == ticket) {
            flush(id, false, w, cx);
        }
    });
}
impl WorkspaceWindow {
    pub(super) fn slider_input(
        &mut self,
        id: TabId,
        p: Param,
        n: f32,
        end: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let e = &mut pic_mut(cx, id).editor;
        let n = p.normalize(n);
        if e.slider.is_none() {
            if end || !e.param_enabled(p) {
                return;
            }
            e.input_frame = InputFrame {
                before: Some(Box::new(e.options.clone())),
                crop: e.crop,
                applied: Some(n),
                ..Default::default()
            };
            self.param_change(id, p, n, false, cx);
        } else if end {
            let same = e.input_frame.applied == Some(n);
            e.input_frame = Default::default();
            if same {
                // 已显示的同一值只提交现成草稿，不再排版或生成第二份调色层。
                e.slider = None;
                let rev = e.revision;
                let mut result = Ok(());
                if e.text.is_none()
                    && e.effect.is_none()
                    && e.crop.is_none()
                    && let Some(doc) = e.draft.take()
                {
                    result = e.commit(doc);
                    e.sync_object();
                }
                if p == Param::Quality && e.comparison.is_some() {
                    self.compare_preview(id, true, cx);
                }
                finish(id, rev, result, cx);
            } else {
                self.param_change(id, p, n, true, cx);
            }
        } else {
            e.input_frame.slider = Some(n);
            let Some(ticket) = e.input_frame.reserve() else {
                return;
            };
            let rev = e.revision;
            cx.on_next_frame(w, move |v, _, cx| {
                let Some(e) = pending(cx, id, rev) else {
                    return;
                };
                if e.input_frame.ticket != ticket || e.slider != Some(p) {
                    return;
                }
                e.input_frame.ticket = 0;
                if let Some(n) = e.input_frame.slider.take()
                    && e.input_frame.applied != Some(n)
                {
                    e.input_frame.applied = Some(n);
                    v.param_change(id, p, n, false, cx);
                }
            });
        }
    }
}

#[test]
fn jitter_latest_pose_and_polyline_have_different_rules() {
    let p = |n: f32| (point(px(n), px(10.)), false);
    let mut f = InputFrame::default();
    f.start(p(5.).0, None);
    f.push(p(7.), false, true);
    assert!(f.line.is_empty());
    for x in [8., 13., 9.] {
        f.push(p(x), false, true);
    }
    assert_eq!(f.line, [p(9.)]);
    f.line.clear();
    f.applied(p(9.).0, false);
    f.push(p(9.), false, true);
    assert!(f.line.is_empty());
    for x in [9., 13., 13., 12., 9.] {
        f.push(p(x), true, false);
    }
    assert_eq!(f.line, [p(13.), p(12.), p(9.)]);
    assert!(f.reserve().is_some() && f.reserve().is_none());
}
