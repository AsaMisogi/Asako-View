//! 设置、字体列表和书桌共用一份滚动几何。ScrollHandle 负责裁剪和真实边界，
//! 捕获阶段只消费一次滚轮；没有计时器，最后 0.15 px 直接落在目标上。
use super::*;
use gpui::{ScrollDelta, ScrollHandle};
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Area {
    Settings(usize),
    Fonts,
    Books,
}
#[derive(Clone, Copy)]
pub struct Grab {
    area: Area,
    offset: f32,
}
pub struct Motion {
    area: Area,
    target: f32,
    last: Instant,
}
pub(crate) struct Track {
    pub top: f32,
    pub thumb: f32,
    travel: f32,
    max: f32,
}
impl Track {
    pub fn measure(handle: &ScrollHandle) -> Option<Self> {
        let max = f32::from(handle.max_offset().y);
        (max > 0.5).then(|| {
            Self::new(
                f32::from(handle.bounds().size.height),
                max,
                -f32::from(handle.offset().y),
            )
        })
    }
    pub fn grab(&self, y: f32) -> f32 {
        let dy = y - self.top;
        if (0.0..=self.thumb).contains(&dy) {
            dy
        } else {
            self.thumb / 2.
        }
    }
    pub fn drag(handle: &ScrollHandle, p: Point<Pixels>, offset: f32) {
        if let Some(track) = Self::measure(handle) {
            set(
                handle,
                track.project(f32::from(p.y - handle.bounds().top()), offset),
            );
        }
    }
    fn new(view: f32, max: f32, y: f32) -> Self {
        let length = (view - 12.).max(1.);
        let thumb = (length * view / (view + max)).max(30.).min(length);
        let travel = length - thumb;
        Self {
            top: 6. + travel * (y / max).clamp(0., 1.),
            thumb,
            travel,
            max,
        }
    }
    fn project(&self, y: f32, grab: f32) -> f32 {
        ((y - grab - 6.) / self.travel.max(1.)).clamp(0., 1.) * self.max
    }
}
fn damp(y: f32, target: f32, dt: f32) -> f32 {
    let result = target + (y - target) * (-dt / 0.055).exp();
    if (target - result).abs() < 0.15 {
        target
    } else {
        result
    }
}
fn set(handle: &ScrollHandle, y: f32) {
    handle.set_offset(point(px(0.), px(-y)));
}
impl WorkspaceWindow {
    fn handle(&self, area: Area) -> &ScrollHandle {
        match area {
            Area::Settings(i) => &self.settings_scroll[i],
            Area::Books => &self.books_scroll,
            Area::Fonts => &self.fonts_scroll,
        }
    }
    fn active_area(&self) -> Option<Area> {
        if self.modal == Modal::Settings {
            Some(if self.font_picker.is_some() {
                Area::Fonts
            } else {
                Area::Settings(self.settings_page as usize)
            })
        } else if self.nav.home && self.modal == Modal::None {
            Some(Area::Books)
        } else {
            None
        }
    }
    fn smooth_wheel(&mut self, area: Area, delta: ScrollDelta, cx: &mut Context<Self>) {
        if self.active_area() != Some(area) || app(cx).blocked() || self.drag.is_some() {
            return;
        }
        let h = self.handle(area);
        let y = -f32::from(h.offset().y);
        let dy = -f32::from(delta.pixel_delta(px(28.)).y);
        if dy == 0. {
            return;
        }
        let instant = delta.precise() || cx.reduce_motion() || prefs(cx).reduce_motion;
        let previous = self
            .scroll_motion
            .as_ref()
            .filter(|m| m.area == area && !instant && (m.target - y) * dy > 0.);
        let target = (previous.map_or(y, |m| m.target) + dy).clamp(0., f32::from(h.max_offset().y));
        if instant {
            set(h, target);
        }
        self.scroll_motion = (!instant && target != y).then(|| Motion {
            area,
            target,
            last: previous.map_or_else(Instant::now, |m| m.last),
        });
        cx.notify();
    }
    pub fn scroll_frame(&mut self, now: Instant, reduced: bool, w: &Window) {
        let Some(mut m) = self.scroll_motion.take() else {
            return;
        };
        if self.active_area() != Some(m.area) {
            return;
        }
        let h = self.handle(m.area);
        m.target = m.target.min(f32::from(h.max_offset().y));
        let next = if reduced {
            m.target
        } else {
            damp(
                -f32::from(h.offset().y),
                m.target,
                now.saturating_duration_since(m.last).as_secs_f32(),
            )
        };
        set(h, next);
        if next != m.target {
            m.last = now;
            self.scroll_motion = Some(m);
            w.request_animation_frame();
        }
    }
    pub fn drag_scroll(&self, g: Grab, p: Point<Pixels>) {
        Track::drag(self.handle(g.area), p, g.offset);
    }
    pub fn scroll_box(&self, area: Area, content: Div, cx: &Context<Self>) -> Div {
        let h = self.handle(area).clone();
        let t = theme(cx);
        let view = cx.weak_entity();
        let dragging = matches!(self.drag,Some(Drag::Scroll(g)) if g.area==area);
        let key = match area {
            Area::Settings(i) => i,
            Area::Fonts => 4,
            Area::Books => 5,
        };
        col()
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(
                col()
                    .id(("viewport", key))
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&h)
                    .child(content),
            )
            // 在最后一个子元素的 paint 读取同帧 prepaint 后的范围，避免切页/筛选时闪现过期滑块。
            .child(
                gpui::canvas(
                    |b, w, _| w.insert_hitbox(b, gpui::HitboxBehavior::Normal),
                    move |b, hit, w, _| {
                        let max = f32::from(h.max_offset().y);
                        let wheel = view.clone();
                        let box_id = hit.id;
                        w.on_mouse_event(move |e: &gpui::ScrollEvent, phase, w, cx| {
                            if phase.capture()
                                && box_id.should_handle_scroll(w)
                                && b.contains(&e.position)
                            {
                                let _ = wheel
                                    .update(cx, |this, cx| this.smooth_wheel(area, e.delta, cx));
                                cx.stop_propagation();
                            }
                        });
                        if max <= 0.5 {
                            return;
                        }
                        let y = -f32::from(h.offset().y);
                        let track = Track::new(f32::from(b.size.height), max, y);
                        let over =
                            move |p: Point<Pixels>| b.contains(&p) && p.x >= b.right() - px(15.);
                        let hover = over(w.mouse_position()) && hit.is_hovered(w);
                        let wide = hover || dragging;
                        let width = px(if dragging {
                            10.
                        } else if wide {
                            8.
                        } else {
                            6.
                        });
                        let x = b.right() - px(8.) - width / 2.;
                        let rect = Bounds::new(
                            point(x, b.top() + px(track.top)),
                            size(width, px(track.thumb)),
                        );
                        w.paint_quad(
                            gpui::fill(
                                rect,
                                if dragging {
                                    mix(t.accent, t.ink, 0.24)
                                } else if wide {
                                    t.accent
                                } else {
                                    mix(t.line, t.muted, 0.59)
                                },
                            )
                            .corner_radii(width / 2.),
                        );
                        for (top, more) in [(true, y > 0.5), (false, max - y > 0.5)] {
                            if more {
                                let origin = point(
                                    b.left() + px(1.),
                                    if top { b.top() } else { b.bottom() - px(12.) },
                                );
                                let edge = gpui::Rgba { a: 0.12, ..t.muted };
                                let clear = gpui::Rgba { a: 0., ..t.muted };
                                let fade = gpui::linear_gradient(
                                    if top { 180. } else { 0. },
                                    gpui::linear_color_stop(edge, 0.),
                                    gpui::linear_color_stop(clear, 1.),
                                );
                                w.paint_quad(gpui::fill(
                                    Bounds::new(origin, size(b.size.width - px(17.), px(12.))),
                                    fade,
                                ));
                            }
                        }
                        w.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, w, _| {
                            if phase.capture()
                                && hover != (over(e.position) && box_id.is_hovered(w))
                            {
                                w.refresh();
                            }
                        });
                        w.on_mouse_event(move |e: &gpui::MouseDownEvent, phase, w, cx| {
                            if phase.capture()
                                && e.button == MouseButton::Left
                                && over(e.position)
                                && box_id.is_hovered(w)
                            {
                                let offset = track.grab(f32::from(e.position.y - b.top()));
                                let _ = view.update(cx, |this, cx| {
                                    if this.active_area() != Some(area) {
                                        return;
                                    }
                                    let grab = Grab { area, offset };
                                    this.scroll_motion = None;
                                    this.drag = Some(Drag::Scroll(grab));
                                    this.drag_scroll(grab, e.position);
                                    cx.notify();
                                });
                                cx.stop_propagation();
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
    }
}
#[test]
fn track_and_damping_are_bounded() {
    let t = Track::new(320., 1480., 125.);
    assert!((t.project(t.top + 8., 8.) - 125.).abs() < 0.001);
    assert_eq!(t.project(-20., 9.), 0.);
    assert_eq!(t.project(360., 12.), 1480.);
    for (mut pos, end) in [(0., 400.), (400., 10.)] {
        for _ in 0..60 {
            let n = damp(pos, end, 0.016);
            assert!((n - pos) * (end - n) >= 0.);
            pos = n;
        }
        assert_eq!(pos, end);
    }
}

impl WorkspaceWindow {
    /// 搜索与侧栏使用同一条命中带。先让虚拟列表完成 prepaint，再按真实溢出量画滑块。
    pub(crate) fn list_track(
        &self,
        list: &gpui::UniformListScrollHandle,
        id: TabId,
        find: bool,
        cx: &Context<Self>,
    ) -> Div {
        let t = theme(cx);
        let h = list.0.borrow().base_handle.clone();
        let list = list.clone();
        let drawer = self.drawer;
        let dragging = if find {
            matches!(self.drag, Some(Drag::FindScroll(..)))
        } else {
            matches!(self.drag, Some(Drag::SideScroll(..)))
        };
        div()
            .flex_none()
            .w(px(13.))
            .h_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, e: &gpui::MouseDownEvent, _, cx| {
                    list.0.borrow_mut().deferred_scroll_to_item = None;
                    let h = list.0.borrow().base_handle.clone();
                    if let Some(track) = Track::measure(&h) {
                        let offset = track.grab(f32::from(e.position.y - h.bounds().top()));
                        v.drag = Some(if find {
                            Drag::FindScroll(id, offset)
                        } else {
                            Drag::SideScroll(id, drawer, offset)
                        });
                        Track::drag(&h, e.position, offset);
                        cx.notify();
                        cx.stop_propagation();
                    }
                }),
            )
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |b, _, w, _| {
                        if let Some(track) = Track::measure(&h) {
                            let rect = Bounds::new(
                                b.origin + point(px(2.), px(track.top)),
                                size(px(7.), px(track.thumb)),
                            );
                            let color = if dragging {
                                t.accent
                            } else {
                                mix(t.line, t.muted, 0.58)
                            };
                            w.paint_quad(gpui::fill(rect, color).corner_radii(px(3.5)));
                        }
                    },
                )
                .size_full(),
            )
    }
    pub(crate) fn side_list(
        &self,
        id: TabId,
        content: impl IntoElement,
        cx: &Context<Self>,
    ) -> Div {
        row()
            .flex_1()
            .w_full()
            .min_h_0()
            .child(content)
            .child(self.list_track(&self.list, id, false, cx))
    }
}
