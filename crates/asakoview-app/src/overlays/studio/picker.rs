//! HSV 画布只画两层渐变和六段色相，分辨率无关；不生成位图、不逐像素上传。
//! HSV 单独保留在草稿中，经过纯黑/灰时也不会因为 RGB 量化突然跳回红色。
use super::*;
use gpui::{Rgba, linear_color_stop as stop, linear_gradient as gradient};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Hsv {
    h: f32,
    s: f32,
    v: f32,
}
impl Hsv {
    pub fn from_rgb(value: u32) -> Self {
        let Rgba { r, g, b, .. } = rgb(value);
        let v = r.max(g).max(b);
        let range = v - r.min(g).min(b);
        let hue = if range == 0. {
            0.
        } else if v == r {
            (g - b) / range
        } else if v == g {
            2. + (b - r) / range
        } else {
            4. + (r - g) / range
        };
        Self {
            h: hue.rem_euclid(6.) / 6.,
            s: if v > 0. { range / v } else { 0. },
            v,
        }
    }
    /// CSS 局部改色与主题共用同一色面和游标，不把低饱和度颜色重新量化为零色相。
    pub(crate) fn set(&mut self, hue: bool, x: f32, y: f32) {
        if hue {
            self.h = x;
        } else {
            self.s = x;
            self.v = 1. - y;
        }
    }
    pub(crate) fn paint(self, hue: bool, b: Bounds<Pixels>, w: &mut Window) {
        let hsv = self;
        let marker = if hue {
            for i in 0..6 {
                let lo = i as f32 / 6.;
                let hi = (i + 1) as f32 / 6.;
                let rect = Bounds::from_corners(
                    point(b.left() + b.size.width * lo, b.top()),
                    point(b.left() + b.size.width * hi, b.bottom()),
                );
                w.paint_quad(gpui::fill(
                    rect,
                    gradient(90., stop(Hsv::color(lo), 0.), stop(Hsv::color(hi), 1.)),
                ));
            }
            point(b.left() + b.size.width * hsv.h, b.center().y)
        } else {
            w.paint_quad(gpui::fill(
                b,
                gradient(90., stop(rgb(0xffffff), 0.), stop(Hsv::color(hsv.h), 1.)),
            ));
            w.paint_quad(gpui::fill(
                b,
                gradient(180., stop(rgba(0), 0.), stop(rgb(0), 1.)),
            ));
            point(
                b.left() + b.size.width * hsv.s,
                b.top() + b.size.height * (1. - hsv.v),
            )
        };
        for (r, c) in [
            (8., rgb(0x1b1c22)),
            (7., rgb(0xffffff)),
            (
                5.,
                if hue {
                    Hsv::color(hsv.h)
                } else {
                    rgb(hsv.rgb())
                },
            ),
        ] {
            let rect = Bounds::new(marker - point(px(r), px(r)), size(px(r * 2.), px(r * 2.)));
            w.paint_quad(gpui::fill(rect, c).corner_radii(px(r)));
        }
    }
    pub(crate) fn rgb(self) -> u32 {
        let channel = |n: f32| {
            let k = (n + self.h * 6.).rem_euclid(6.);
            (255. * self.v * (1. - self.s * k.min(4. - k).clamp(0., 1.))).round() as u32
        };
        (channel(5.) << 16) | (channel(3.) << 8) | channel(1.)
    }
    fn color(h: f32) -> Rgba {
        rgb(Self { h, s: 1., v: 1. }.rgb())
    }
}

impl WorkspaceWindow {
    // 主题、纸面及画笔三处色盘互斥，拖动只送到打开的那一处。共用同一套捕获逻辑，拖出色面也能到达纯黑或纯白。
    fn picking(&self, hue: bool) -> bool {
        self.paper_draft
            .as_ref()
            .is_some_and(|d| d.dragging == Some(hue))
            || self.brush.as_ref().is_some_and(|d| d.dragging == Some(hue))
            || self
                .studio
                .as_ref()
                .is_some_and(|d| d.dragging == Some(hue))
    }
    fn pick(
        &mut self,
        hue: bool,
        b: Bounds<Pixels>,
        point: Point<Pixels>,
        start: bool,
        cx: &mut Cx,
    ) {
        let x = ((point.x - b.left()) / b.size.width).clamp(0., 1.);
        let y = ((point.y - b.top()) / b.size.height).clamp(0., 1.);
        if let Some(d) = &mut self.paper_draft {
            self.scroll_motion = None;
            d.pick(hue, x, y, start);
            cx.notify();
            return;
        }
        if self.brush.is_some() {
            return self.pick_brush(hue, x, y, start, cx);
        }
        let Some(d) = self.studio.as_mut() else {
            return;
        };
        if start {
            d.checkpoint = true;
            d.dragging = Some(hue);
            d.input = None;
            d.invalid = false;
            self.scroll_motion = None;
        }
        if d.dragging != Some(hue) {
            return;
        }
        d.hsv.set(hue, x, y);
        d.change(d.hsv.rgb());
        self.preview_studio(cx);
    }
    pub(in crate::overlays) fn color_plane(&self, hue: bool, hsv: Hsv, cx: &Cx) -> Div {
        let view = cx.weak_entity();
        let dragging = self.picking(hue);
        let pad = gpui::canvas(
            |b, w, _| w.insert_hitbox(b, gpui::HitboxBehavior::Normal),
            move |b, hit, w, _| {
                hsv.paint(hue, b, w);
                let target = view.clone();
                w.on_mouse_event(move |e: &gpui::MouseDownEvent, phase, w, cx| {
                    if phase.capture()
                        && e.button == MouseButton::Left
                        && b.contains(&e.position)
                        && hit.id.is_hovered(w)
                    {
                        let _ = target.update(cx, |v, cx| v.pick(hue, b, e.position, true, cx));
                        cx.stop_propagation();
                    }
                });
                // 在窗口捕获阶段跟踪，这样向外拖至边缘也能准确取 0% 或 100%。
                let target = view.clone();
                w.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, _, cx| {
                    if phase.capture()
                        && e.pressed_button == Some(MouseButton::Left)
                        && (dragging
                            || target.read_with(cx, |v, _| v.picking(hue)).unwrap_or(false))
                    {
                        let _ = target.update(cx, |v, cx| v.pick(hue, b, e.position, false, cx));
                        cx.stop_propagation();
                    }
                });
                w.on_mouse_event(move |e: &gpui::MouseUpEvent, phase, _, cx| {
                    if phase.capture()
                        && e.button == MouseButton::Left
                        && view.read_with(cx, |v, _| v.picking(hue)).unwrap_or(false)
                    {
                        let _ = view.update(cx, |v, cx| {
                            v.pick(hue, b, e.position, false, cx);
                            if let Some(d) = &mut v.paper_draft {
                                d.dragging = None;
                            }
                            if let Some(d) = &mut v.studio {
                                d.dragging = None;
                            }
                            if let Some(d) = &mut v.brush {
                                d.dragging = None;
                            }
                        });
                        cx.stop_propagation();
                    }
                });
            },
        )
        .size_full();
        div()
            .flex_none()
            .w_full()
            .h(px(if hue { 18. } else { 143. }))
            .rounded(px(8.))
            // 画笔弹窗留有 16px 内边距，容纳纯黑/白及色相端点的完整游标。
            .when(self.brush.is_none(), |d| d.overflow_hidden())
            .cursor_pointer()
            .child(pad)
    }
    pub(super) fn picker(&self, d: &Draft, cx: &Cx) -> Div {
        let t = theme(cx);
        let mut dots = row().justify_between().h(px(27.));
        // 保留当前色相，提供邻近、互补以及同色的明暗阶。
        let Hsv { h, s, v } = d.hsv;
        for (i, color) in [
            (h, s, 0.28),
            (h, s, 0.56),
            (h, s, 0.85),
            (h, s * 0.33, 0.96),
            (h - 1. / 12., s.max(0.4), v.max(0.65)),
            (h + 1. / 12., s.max(0.4), v.max(0.65)),
            (h + 0.5, s.max(0.4), v.max(0.65)),
        ]
        .map(|(h, s, v)| Hsv { h, s, v }.rgb())
        .into_iter()
        .enumerate()
        {
            dots = dots.child(
                div()
                    .id(("harmony", i))
                    .rounded_full()
                    .size(px(22.))
                    .cursor_pointer()
                    .bg(rgb(color))
                    .border_1()
                    .border_color(t.line)
                    .hover(move |s| s.border_color(t.ink))
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(hex(color))).into())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if let Some(d) = &mut v.paper_draft {
                            d.dragging = None;
                        }
                        if let Some(d) = &mut v.studio {
                            d.checkpoint = true;
                            d.change(color);
                            d.select(d.slot);
                            v.preview_studio(cx);
                        }
                    })),
            );
        }
        col()
            .gap(px(10.))
            .child(self.color_plane(false, d.hsv, cx))
            .child(self.color_plane(true, d.hsv, cx))
            .child(dots)
    }
}
#[test]
fn roundtrip_hsv() {
    for family in themes() {
        for c in family
            .light
            .into_iter()
            .chain(family.dark)
            .chain([0, 0xff0000, 0x0000ff, 0x00ff00])
        {
            assert_eq!(Hsv::from_rgb(c).rgb(), c);
        }
    }
}
