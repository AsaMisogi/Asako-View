//! 动图时间轴在画布上方，文件夹翻图条在底部。双页两幅动图各有一条
//! 时间轴，标明左右图；只有文件目录会改变阅读方向，影片时间始终从左往右。
use super::*;
use playback::Player;
use std::{cell::Cell, rc::Rc};

fn time(value: Duration) -> String {
    let ticks = (value.as_micros() + 5_000) / 10_000;
    format!(
        "{}:{:02}.{:02}",
        ticks / 6000,
        ticks / 100 % 60,
        ticks % 100
    )
}

impl Picture {
    pub(super) fn player_mut(&mut self, slot: usize) -> Option<&mut Player> {
        let path = self.files.get(self.index + slot)?;
        self.assets.get_mut(path)?.player.as_mut()
    }

    /// 空格控制当前跨页中第一幅动图，包括「静图 + 动图」时的第二幅图。
    pub(super) fn first_animation(&self) -> Option<usize> {
        self.visible()
            .iter()
            .position(|path| self.assets.get(path).is_some_and(|a| a.player.is_some()))
    }
}

impl WorkspaceWindow {
    pub(super) fn picture_timeline(
        &self,
        id: TabId,
        width: f32,
        cx: &Context<Self>,
    ) -> (Option<Div>, f32) {
        let p = pic(cx, id);
        if self.split.is_some() || self.header(cx) <= 36. || p.first_animation().is_none() {
            return (None, 0.);
        }
        let t = theme(cx);
        let mut animated = p
            .visible()
            .iter()
            .enumerate()
            .filter_map(|(slot, path)| {
                p.assets
                    .get(path)?
                    .player
                    .as_ref()
                    .map(|player| (slot, player))
            })
            .collect::<Vec<_>>();
        if p.right_to_left() {
            animated.reverse();
        }
        let stacked = animated.len() > 1 && width < 780. * app(cx).config.ui_font_scale;
        let span = if stacked {
            width
        } else {
            width / animated.len() as f32
        };
        let height = if stacked { 80. } else { 40. };
        let tracks = animated.into_iter().map(|(slot, player)| {
            let label = if p.visible().len() == 1 {
                tr("动图")
            } else if (slot == 0) != p.right_to_left() {
                tr("左图")
            } else {
                tr("右图")
            };
            row()
                .w(px(span))
                .h(px(40.))
                .justify_center()
                .child(self.animation_track(id, slot, label, player, span, cx))
        });
        let b = if stacked { col() } else { row() };
        (
            Some(
                b.w_full()
                    .h(px(height))
                    .flex_none()
                    .overflow_hidden()
                    .bg(t.chrome)
                    .children(tracks),
            ),
            height,
        )
    }

    fn animation_track(
        &self,
        id: TabId,
        slot: usize,
        label: &'static str,
        player: &Player,
        width: f32,
        cx: &Context<Self>,
    ) -> Div {
        let t = theme(cx);
        let total = player.timeline.total();
        let position = player.position();
        let progress = (position.as_secs_f64() / total.as_secs_f64()) as f32;
        let width = width / app(cx).config.ui_font_scale.max(1.);
        // 用本次实际排版的轨道坐标做命中，避开字体、DPI、文件树和左右图带来的偏移。
        let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let measure = bounds.clone();
        let track = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(26.))
            .cursor(CursorStyle::OpenHand)
            .child(gpui::canvas(move |b, _, _| measure.set(b), |_, _, _, _| {}).size_full())
            .child(
                div()
                    .absolute()
                    .top(px(10.))
                    .w_full()
                    .h(px(6.))
                    .rounded_full()
                    .bg(mix(t.line, t.muted, 0.18))
                    .child(
                        div()
                            .w(gpui::relative(progress))
                            .h_full()
                            .rounded_full()
                            .bg(t.accent),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .left(gpui::relative(progress))
                    .ml(px(-6.))
                    .top(px(7.))
                    .size(px(12.))
                    .border_2()
                    .border_color(t.accent)
                    .rounded_full()
                    .bg(t.elevated),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, w, cx| {
                    let grab = Grab::Timeline(id, slot, bounds.get());
                    this.drag = Some(Drag::Picture(grab));
                    this.picture_drag(grab, e.position, w, cx);
                    cx.stop_propagation();
                }),
            );
        let count = player.timeline.count();
        let digits = count.ilog10() as usize + 1;
        let last = time(total);
        let frames = trf!(
            "{:>digits$} / {count} 帧",
            [digits, count],
            player.current + 1
        );
        let hint = if player.paused {
            tr("播放")
        } else {
            tr("暂停")
        };
        let show_time = width > 450. && last.len() <= 10;
        row()
            .w_full()
            .max_w(px(840.))
            .px(px(14.))
            .gap(px(13.))
            .text_size(ui_size(12.))
            .whitespace_nowrap()
            .when(width > 265. || label != tr("动图"), |bar| {
                bar.child(
                    div()
                        .text_color(t.muted)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                )
            })
            .child(
                row()
                    .id(("play-animation", slot))
                    .h(px(26.))
                    .px(px(10.))
                    .rounded(px(7.))
                    .bg(t.accent)
                    .text_color(t.elevated)
                    .cursor_pointer()
                    .hover(move |s| s.bg(mix(t.accent, t.ink, 0.2)))
                    .child(hint)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if let Some(player) = pic_mut(cx, id).player_mut(slot) {
                            player.toggle();
                            cx.notify();
                        }
                    })),
            )
            .when(show_time, |bar| {
                bar.child(
                    mono(cx)
                        .text_size(ui_size(12.))
                        .text_color(t.muted)
                        .child(format!("{:>n$}", time(position), n = last.len())),
                )
            })
            .child(track)
            .when(show_time, |bar| {
                bar.child(
                    mono(cx)
                        .text_size(ui_size(12.))
                        .text_color(t.muted)
                        .child(last),
                )
            })
            .child(
                mono(cx)
                    .text_size(ui_size(12.))
                    .text_color(t.accent)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(frames),
            )
    }
}

#[test]
fn hundredths_roll_over_into_minutes() {
    assert_eq!(time(Duration::from_millis(61_230)), "1:01.23");
    assert_eq!(time(Duration::from_micros(999_990)), "0:01.00");
}
