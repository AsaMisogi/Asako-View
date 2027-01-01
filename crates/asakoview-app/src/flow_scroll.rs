//! 流式文档没有稳定的全文像素高度。只累计尚未交给 ListState 的路程，
//! 不把离屏未测量区域误当成书尾。物理格换算和快滚助力直接复用纸面引擎。
use super::*;
use text_editor::Flow;

#[derive(Default)]
pub struct Motion {
    wheel: motion::Wheel,
    last: Option<Instant>,
    remaining: f64,
    ready: f64,
}
impl Motion {
    pub fn running(&self) -> bool {
        self.last.is_some()
    }
    fn integrate(&mut self, now: Instant) {
        if let Some(last) = self.last {
            let dt = now.saturating_duration_since(last).as_secs_f64();
            let next = self.remaining * (-dt / 0.048).exp();
            self.ready += self.remaining - next;
            self.remaining = next;
        }
        self.last = Some(now);
    }
    fn push(&mut self, now: Instant, count: f64, height: f64) {
        if count == 0. {
            return;
        }
        if (self.remaining + self.ready) * count < 0. {
            *self = Self::default();
        }
        self.integrate(now);
        self.remaining += self.wheel.step(now, count, height);
    }
    pub fn frame(&mut self, now: Instant) -> f32 {
        self.integrate(now);
        if self.remaining.abs() < 0.15 {
            self.ready += std::mem::take(&mut self.remaining);
        }
        // 反向越过预读区时 GPUI 未测项高度为零。超大合包分帧消费，余额不丢弃。
        let dy = self.ready.clamp(-300., 300.);
        self.ready -= dy;
        if self.remaining == 0. && self.ready == 0. {
            self.last = None;
        }
        dy as f32
    }
}
impl Flow {
    pub fn brake(&mut self) {
        self.motion = Default::default();
        self.jump = None;
        self.book_seek = None;
        self.reveal_context = false;
        self.fraction = None;
    }
    pub(crate) fn pan_x(&mut self, dx: Pixels) {
        if self.metrics.2 || dx == px(0.) {
            return;
        }
        let max = self
            .geometry
            .borrow()
            .iter()
            .map(|h| f32::from(h.line.unwrapped_layout.width) - self.text_width + 1.5)
            .fold(0., f32::max);
        self.x = (self.x + f32::from(dx)).clamp(0., max);
    }
}

impl TabEntry {
    /// 用户滚动优先于索引就绪后的自动定位；滚轮与拖轨都要撤销未完成的跳转。
    pub(crate) fn manual_scroll(&mut self) -> Option<&mut text_editor::Flow> {
        if let Some(s) = self.pdf_mut() {
            s.source.target = None;
            s.source.destination = None;
        }
        let f = self.flow_mut()?;
        f.jump = None;
        f.book_seek = None;
        f.fraction = None;
        f.reveal = false;
        f.reveal_context = false;
        f.reveal_retries = 0;
        Some(f)
    }
}
impl WorkspaceWindow {
    pub fn brake_flow(&self, cx: &mut App) {
        if let Some(id) = self.nav.reading()
            && let Some(f) = state(cx).sessions.get_mut(&id).and_then(TabEntry::flow_mut)
        {
            f.brake();
        }
    }
    pub fn finish_space(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.space_tap.take() else {
            return;
        };
        if self.modal != Modal::None || self.closing.is_some() || self.nav.reading() != Some(id) {
            return;
        }
        if let Some(s) = tab(cx, id).text() {
            if s.reading.viewing() {
                return;
            }
            if s.editable() {
                text_editor::replace(id, s.flow.range(), " ", true, cx);
                w.notify_text_input_changed(&self.focus);
            } else {
                s.flow
                    .list
                    .scroll_by(s.flow.list.viewport_bounds().size.height * 0.85);
            }
        }
    }
    pub fn pan_flow(&mut self, id: TabId, last: Point<Pixels>, p: Point<Pixels>, cx: &mut App) {
        if self.nav.reading() == Some(id)
            && let Some(f) = tab_mut(cx, id).flow_mut()
        {
            f.pan_x(last.x - p.x);
            f.list.scroll_by(last.y - p.y);
            self.drag = Some(Drag::FlowPan(id, p));
        }
    }
    pub fn wheel_flow(
        &mut self,
        id: TabId,
        e: &gpui::ScrollEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.nav.reading() != Some(id) || self.closing.is_some() {
            return;
        }
        if let Some(s) = tab_mut(cx, id).text_mut() {
            if s.reading.viewing() {
                return;
            }
            s.reading.dismiss_tools();
        }
        let delta = e.delta.pixel_delta(px(28.));
        let power = match e.delta {
            gpui::ScrollDelta::Lines(d) => motion::notches(d.y, false) * 0.17,
            gpui::ScrollDelta::Pixels(_) => f32::from(delta.y) as f64 * 0.004,
        };
        if let Some(s) = tab_mut(cx, id).text_mut()
            && !e.modifiers.shift
            && s.reading
                .zoom_diagram(e.position, e.modifiers.control, power as f32)
        {
            s.flow.brake();
            cx.notify();
            return;
        }
        let Some(f) = tab_mut(cx, id).manual_scroll() else {
            return;
        };
        if e.modifiers.control {
            f.brake();
            self.act(Cmd::Scale(power.clamp(-0.6, 0.6).exp()), w, cx);
            return;
        }
        if let Some(s) = tab_mut(cx, id).text_mut()
            && s.reading.scroll(
                e.position,
                e.delta,
                e.touch_phase,
                e.modifiers.shift,
                Instant::now(),
            )
        {
            s.flow.brake();
            cx.notify();
            return;
        }
        // 横向触控板保留像素精度；鼠标每格移动一列。两种输入和拖动共用同一偏移。
        if (e.modifiers.shift || delta.x.abs() > delta.y.abs())
            && let Some(s) = tab_mut(cx, id).text_mut()
            && s.grid()
        {
            let dx = if delta.x == px(0.) {
                -delta.y
            } else {
                -delta.x
            };
            s.pan_columns(
                f32::from(dx),
                matches!(e.delta, gpui::ScrollDelta::Lines(_)),
            );
            cx.notify();
            return;
        }
        let f = tab_mut(cx, id).flow_mut().unwrap();
        if !f.metrics.2 && e.modifiers.shift {
            f.brake();
            f.pan_x(if delta.x == px(0.) {
                -delta.y
            } else {
                -delta.x
            });
        } else {
            f.pan_x(-delta.x);
            match e.delta {
                gpui::ScrollDelta::Pixels(d) => {
                    f.brake();
                    f.list.scroll_by(-d.y);
                }
                gpui::ScrollDelta::Lines(d) => {
                    let h = f32::from(f.list.viewport_bounds().size.height);
                    f.motion
                        .push(Instant::now(), motion::notches(-d.y, false), h as f64);
                }
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conserved_across_frames_packets_and_stalls() {
        for step in [4, 16, 150] {
            let t = Instant::now();
            let mut m = Motion::default();
            m.push(t, 0.5, 800.);
            m.push(t + Duration::from_millis(1), 0.5, 800.);
            m.push(t + Duration::from_millis(2), 4., 800.);
            let mut total = 0.;
            let mut n = 0;
            while m.running() {
                n += 1;
                let dy = m.frame(t + Duration::from_millis(n * step));
                assert!((0. ..=300.).contains(&dy) && n < 300);
                total += dy;
            }
            assert!((total - 580.).abs() < 0.001);
        }
    }
    #[test]
    fn reversing_brakes_immediately() {
        let mut m = Motion::default();
        let t = Instant::now();
        m.push(t, 3., 800.);
        m.push(t + Duration::from_millis(5), -1., 800.);
        assert_eq!(m.frame(t + Duration::from_secs(1)), -116.);
        assert!(!m.running());
    }
}
