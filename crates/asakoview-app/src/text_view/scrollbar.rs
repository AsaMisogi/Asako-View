//! 代码与表格共用一维轨道。滑块有最小抓取长度，因此反算时要用实际剩余行程。
use super::*;
use gpui::{Along, Axis};

#[derive(Clone, Copy)]
pub(super) struct Track {
    pub(super) start: f32,
    pub(super) thumb: f32,
    travel: f32,
    limit: f32,
}

impl Track {
    pub(super) fn new(view: f32, limit: f32, offset: f32) -> Self {
        let thumb = (view * view / (view + limit)).max(24_f32.min(view * 0.5));
        let travel = view - thumb;
        Self {
            start: travel * (offset / limit).clamp(0., 1.),
            thumb,
            travel,
            limit,
        }
    }

    pub(super) fn grab(self, origin: f32, pointer: f32) -> DragOffset {
        let delta = pointer - origin - self.start;
        let anchor = if (0. ..=self.thumb).contains(&delta) {
            delta
        } else {
            self.thumb / 2.
        };
        DragOffset {
            zero: origin + anchor,
            travel: self.travel,
            limit: self.limit,
        }
    }
}

#[derive(Clone, Copy)]
pub struct DragOffset {
    zero: f32,
    travel: f32,
    limit: f32,
}

impl DragOffset {
    pub(super) fn at(self, p: f32) -> f32 {
        ((p - self.zero) / self.travel).clamp(0., 1.) * self.limit
    }

    pub(super) fn apply(self, local: &mut interaction::Local, axis: Axis, p: Point<Pixels>) {
        let offset = self.at(f32::from(p.along(axis)));
        match axis {
            Axis::Horizontal => local.x = offset,
            Axis::Vertical => local.y = offset,
        }
    }
}

impl Painter<'_> {
    /// 12px 的热区始终保留在正文外，悬停不改变排版尺寸。
    pub(super) fn scrollbar(
        &self,
        at: usize,
        axis: Axis,
        view: f32,
        limit: f32,
        offset: f32,
    ) -> Div {
        let t = self.fmt.t;
        let tab = self.fmt.id;
        let window = self.fmt.view.clone();
        let dragging = self.fmt.scrolling == Some((at, axis));
        let track = Track::new(view, limit, offset);
        let origin = Rc::new(std::cell::Cell::new(0.));
        let measured = origin.clone();
        let vertical = axis == Axis::Vertical;
        let bar = div()
            .relative()
            .rounded_full()
            .bg(mix(t.chrome, t.muted, 0.16))
            .when(vertical, |d| d.w(px(6.)).h_full())
            .when(!vertical, |d| d.h(px(6.)).w_full())
            .child(
                div()
                    .absolute()
                    .rounded_full()
                    .bg(if dragging {
                        t.accent
                    } else {
                        mix(t.line, t.muted, 0.88)
                    })
                    .group_hover("md-scroll", move |d| d.bg(t.accent))
                    .when(vertical, |d| {
                        d.w_full().top(px(track.start)).h(px(track.thumb))
                    })
                    .when(!vertical, |d| {
                        d.h_full().left(px(track.start)).w(px(track.thumb))
                    }),
            );
        div()
            .relative()
            .flex_none()
            .group("md-scroll")
            .cursor_pointer()
            .when(vertical, |d| d.w(px(12.)).h(px(view)).px(px(3.)))
            .when(!vertical, |d| d.h(px(12.)).w(px(view)).py(px(3.)))
            .child(bar)
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |b, _, _, _| measured.set(f32::from(b.origin.along(axis))),
                )
                .absolute()
                .inset_0(),
            )
            .on_mouse_down(MouseButton::Left, move |e, _, cx| {
                cx.stop_propagation();
                let _ = window.update(cx, |v, cx| {
                    let pointer = f32::from(e.position.along(axis));
                    let delta = pointer - origin.get() - track.start;
                    if !(0. ..=track.thumb).contains(&delta) {
                        let goal = ((pointer - origin.get() - track.thumb / 2.) / track.travel)
                            .clamp(0., 1.)
                            * track.limit;
                        if let Some(s) = tab_mut(cx, tab).text_mut() {
                            s.reading.track(at, axis, goal);
                        }
                        cx.notify();
                        return;
                    }
                    let grab = media::Grab::Scroll {
                        tab,
                        at,
                        axis,
                        drag: track.grab(origin.get(), f32::from(e.position.along(axis))),
                    };
                    v.drag_button = MouseButton::Left;
                    v.drag = Some(Drag::MarkdownMedia(grab));
                    grab.apply(e.position, cx);
                    cx.notify();
                });
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumb_reflects_visible_fraction_and_reaches_both_ends() {
        let middle = Track::new(200., 600., 300.);
        assert_eq!((middle.thumb, middle.start), (50., 75.));
        for (view, limit) in [(200., 600.), (200., 400_000.), (18., 900.)] {
            let first = Track::new(view, limit, 0.);
            let last = Track::new(view, limit, limit);
            assert!(first.thumb > 0. && first.travel > 0.);
            assert_eq!(first.start, 0.);
            assert_eq!(last.start + last.thumb, view);
        }
    }

    #[test]
    fn drag_preserves_grip_and_track_click_centers_on_pointer() {
        let track = Track::new(200., 600., 300.);
        let mut local = interaction::Local::default();
        let grip = track.grab(100., 182.);
        let p = |y| point(px(0.), px(y));
        grip.apply(&mut local, Axis::Vertical, p(182.));
        assert_eq!(local.y, 300.);
        grip.apply(&mut local, Axis::Vertical, p(207.));
        assert_eq!(local.y, 400.);
        let jump = track.grab(100., 150.);
        jump.apply(&mut local, Axis::Horizontal, point(px(150.), px(0.)));
        assert_eq!((local.x, local.y), (100., 400.));
        grip.apply(&mut local, Axis::Vertical, p(-2.));
        assert_eq!(local.y, 0.);
        grip.apply(&mut local, Axis::Vertical, p(500.));
        assert_eq!(local.y, 600.);
    }
}
