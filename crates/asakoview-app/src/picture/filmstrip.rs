//! 独立于拖动进度条的导航带。滚动只改变一个浮点偏移；即使目录有数万项，
//! 每帧只构造本屏和前后各两格，选中页变化才重新定位，不与用户的滚轮抢位置。
use super::*;
use std::ops::Range;
// 这里只需要认出构图。保留整格点击面积与独立的页码行，细看用进度条浮标。
pub(super) const SLOT: f32 = 48.;
pub(super) const HEIGHT: f32 = 48.;
#[derive(Default)]
pub(super) struct Strip {
    pub open: bool,
    pub reveal: anim::Tween,
    pub floating: anim::Tween,
    scroll: anim::Tween,
    target: f32,
    focus: Option<(usize, usize, bool, u64)>,
}
fn visible(n: usize, offset: f32, width: f32) -> Range<usize> {
    let first = (offset / SLOT).floor() as usize;
    let last = ((offset + width) / SLOT).ceil() as usize;
    first.saturating_sub(2).min(n)..last.saturating_add(2).min(n)
}
impl Picture {
    pub(crate) fn filmstrip_open(&self) -> bool {
        self.filmstrip.open && !self.editor.active()
    }
    pub(crate) fn film_height(&self, target: bool) -> f32 {
        if target {
            HEIGHT * f32::from(self.filmstrip_open())
        } else {
            HEIGHT * self.filmstrip.reveal.value()
        }
    }
    pub(crate) fn film_gap(&self, target: bool) -> f32 {
        if target {
            80. * f32::from(self.filmstrip_open() && !self.prefs.classic_bar)
        } else {
            80. * self.filmstrip.floating.value()
        }
    }
}
impl WorkspaceWindow {
    pub(super) fn filmstrip(
        &self,
        id: TabId,
        width: f32,
        height: f32,
        frame: &mut anim::Frame,
        cx: &mut Cx,
    ) -> Option<Div> {
        let t = theme(cx);
        let number_px = px((11. * prefs(cx).ui_font_scale).clamp(10., 12.));
        let p = pic_mut(cx, id);
        let index = p.indicator();
        let n = p.files.len();
        let count = p.group(index).len();
        let rtl = p.right_to_left();
        let alpha = (height / HEIGHT).clamp(0., 1.);
        let focus = (index, count, rtl, p.list_revision);
        let mut wanted = Vec::new();
        let active = !p.window_hidden && !self.frame.bare && !p.editor.active();
        if active && p.prefs.hover_thumbnail {
            if let Some((at, forward)) = self.tracks.hover_page(id) {
                for i in 0..p.group(at).len() {
                    wanted.push((at + i, 0));
                }
                // 优先移动方向，反向保留一格。下标越界由服务统一忽略。
                let d = if forward { 1 } else { -1 };
                for step in [d, 2 * d, -d, 3 * d] {
                    if let Some(i) = at.checked_add_signed(step) {
                        wanted.push((i, 1));
                    }
                }
            }
            if p.files.len() > 1
                && p.last_jump
                    .is_none_or(|at| at.elapsed() >= Duration::from_millis(145))
                && p.strip.is_none()
                && !p.turns.pending()
                && p.assets.get(&p.path).is_some_and(|a| a.preview.is_some())
            {
                for step in [0, 1, -1, 2, -2, 3, -3] {
                    if let Some(i) = index.checked_add_signed(step) {
                        wanted.push((i, 3));
                    }
                }
            }
        }
        let f = &mut p.filmstrip;
        if height <= 0. {
            f.focus = None;
            thumb_service::sync(id, wanted, cx);
            return None;
        }
        let end = (n as f32 * SLOT - width).max(0.);
        if f.focus != Some(focus) {
            let first = if rtl { n - index - count } else { index };
            let center = (first as f32 + count as f32 * 0.5) * SLOT - width / 2.;
            f.target = center.clamp(0., end);
            // 首次展开直接落在当前组，不从第 1 张扫过整部相册。
            if f.focus.is_none() {
                f.scroll = anim::Tween::at(f.target);
            }
            f.focus = Some(focus);
        }
        f.target = f.target.clamp(0., end);
        let offset = f.scroll.to(f.target, 145, frame).clamp(0., end);
        let inset = ((width - n as f32 * SLOT) / 2.).max(0.);
        let loading = active && f.open;
        let mut strip = div()
            .relative()
            .w_full()
            .h(px(height))
            .flex_none()
            .overflow_hidden()
            .bg(t.surface)
            .border_t_1()
            .border_color(t.line)
            .opacity(alpha)
            .on_scroll(cx.listener(move |_, e: &ScrollEvent, _, cx| {
                let delta = match e.delta {
                    ScrollDelta::Lines(d) => (if d.x.abs() > d.y.abs() { d.x } else { d.y }) * SLOT,
                    ScrollDelta::Pixels(d) => {
                        f32::from(if d.x.abs() > d.y.abs() { d.x } else { d.y })
                    }
                };
                let f = &mut pic_mut(cx, id).filmstrip;
                f.target = (f.target - delta).clamp(0., end);
                cx.stop_propagation();
                cx.notify();
            }));
        for slot in visible(n, offset, width) {
            let i = if rtl { n - slot - 1 } else { slot };
            if loading {
                wanted.push((i, 2));
            }
            let on = (index..index + count).contains(&i);
            strip = strip.child(
                col()
                    .id(("film", i))
                    .absolute()
                    .left(px(inset + slot as f32 * SLOT - offset + 1.))
                    .top(px(2. + (1. - alpha) * 4.))
                    .w(px(SLOT - 2.))
                    .h(px(HEIGHT - 4.))
                    .p(px(1.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(if on { t.accent } else { t.surface })
                    .text_color(if on { t.accent } else { t.muted })
                    .cursor_pointer()
                    .when(on, |b| b.bg(t.soft).font_weight(FontWeight::SEMIBOLD))
                    .hover(move |s| s.bg(t.soft).text_color(t.accent))
                    .child(
                        gpui::canvas(
                            |_, _, _| (),
                            move |b, _, w, cx| thumb_service::paint(id, i, b, w, cx, t),
                        )
                        .w_full()
                        .flex_1()
                        .min_h_0(),
                    )
                    .child(
                        div()
                            .text_center()
                            .text_size(number_px)
                            .line_height(px(13.))
                            .whitespace_nowrap()
                            .child((i + 1).to_string()),
                    )
                    .on_click(cx.listener(move |v, _, w, cx| {
                        if v.nav.reading() == Some(id) {
                            v.act(Cmd::Jump(i), w, cx);
                        }
                    })),
            );
        }
        thumb_service::sync(id, wanted, cx);
        Some(strip)
    }
}
#[test]
fn virtual_range_keeps_two_cells_and_clamps_edges() {
    assert_eq!(visible(0, 0., 900.), 0..0);
    assert_eq!(visible(3, 0., 900.), 0..3);
    assert_eq!(visible(50_000, 2000. * SLOT, 5. * SLOT), 1998..2007);
    assert_eq!(visible(50_000, 49995. * SLOT, 5. * SLOT), 49993..50000);
    assert!(visible(1_000_000, 32123., 1200.).len() <= 30);
}
