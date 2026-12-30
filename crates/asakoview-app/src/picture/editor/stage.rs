//! 画布坐标分三层：窗口逻辑点 → 展开/裁后像素 → 原图像素。所有工具（包括
//! IME 和吸管）共用最后一层逆变换；缩放只改变相机，不改变文档。
use super::*;
use geometry::CanvasTransform;
use gpui::{ContentMask, PathBuilder, fill};

#[derive(Default)]
pub(super) struct Stage {
    pub view: Bounds<Pixels>,
    pub frame: Bounds<Pixels>,
    pub transform: Option<CanvasTransform>,
    pub zoom: f32,
    target: Option<f32>,
    dpi: f32,
    offset: Point<Pixels>,
    pub cursor: Option<Point<Pixels>>,
    pub hit: Option<gpui::HitboxId>,
    pub pan: Option<Point<Pixels>>,
}
impl Stage {
    pub fn reset(&mut self) {
        self.target = None;
        self.offset = Default::default();
    }
    pub fn actual(&mut self) {
        self.target = Some(1.);
        self.offset = Default::default();
    }
    pub fn place(&mut self, view: Bounds<Pixels>, dpi: f32, m: CanvasTransform) {
        self.view = view;
        self.dpi = dpi;
        self.transform = Some(m);
        let (w, h) = (m.output_size.0 as f32, m.output_size.1 as f32);
        let fit = ((f32::from(view.size.width) - 42.).max(1.) / w)
            .min((f32::from(view.size.height) - 42.).max(1.) / h)
            * dpi;
        self.zoom = self.target.unwrap_or(fit);
        let scale = self.zoom / dpi;
        let wh = size(px(w * scale), px(h * scale));
        let clamp = |v: Pixels, len: Pixels, span: Pixels| {
            let limit = ((len + span) * 0.5 - px(24.)).max(px(0.));
            v.clamp(-limit, limit)
        };
        self.offset.x = clamp(self.offset.x, wh.width, view.size.width);
        self.offset.y = clamp(self.offset.y, wh.height, view.size.height);
        self.frame = Bounds::centered_at(view.center() + self.offset, wh);
        if self.zoom >= 1. {
            let snap = |v: Pixels| px((f32::from(v) * dpi).round() / dpi);
            self.frame.origin = point(snap(self.frame.origin.x), snap(self.frame.origin.y));
        }
    }
    pub fn scale(&self) -> f64 {
        (self.zoom / self.dpi) as f64
    }
    fn zoom_at(&mut self, cursor: Point<Pixels>, factor: f32) {
        if self.zoom <= 0. {
            return;
        }
        let next = (self.zoom * factor).clamp(0.00001, 128.);
        self.offset =
            cursor - self.view.center() - (cursor - self.frame.origin) * (next / self.zoom)
                + point(self.frame.size.width, self.frame.size.height) * (0.5 * next / self.zoom);
        self.target = Some(next);
    }
    pub fn canvas(&self, p: Point<Pixels>) -> XY {
        let v = p - self.frame.origin;
        (
            f32::from(v.x) as f64 / self.scale(),
            f32::from(v.y) as f64 / self.scale(),
        )
    }
    pub fn inverse(&self, p: Point<Pixels>) -> XY {
        self.transform.unwrap().inverse.map(self.canvas(p))
    }
    pub fn screen(&self, (x, y): XY) -> Point<Pixels> {
        self.frame.origin + point(px((x * self.scale()) as f32), px((y * self.scale()) as f32))
    }
    pub fn project(&self, p: XY) -> Point<Pixels> {
        self.screen(self.transform.unwrap().forward.map(p))
    }
    pub fn box_at(&self, r: Area) -> Bounds<Pixels> {
        Bounds::from_corners(
            self.screen((r.x, r.y)),
            self.screen((r.right(), r.bottom())),
        )
    }
}

/// 外黑内白的双线始终在深浅图片上可辨；虚线按屏幕长度分段，缩放不改变节距。
pub(super) fn contour(w: &mut Window, pts: &[Point<Pixels>], closed: bool, dashed: bool) {
    for (width, color) in [(2.6, 0x111318), (1.25, 0xffffff)] {
        let mut path = PathBuilder::stroke(px(width));
        path.move_to(pts[0]);
        let mut phase = 0.;
        for i in 1..pts.len() + usize::from(closed) {
            let a = pts[i - 1];
            let b = pts[i % pts.len()];
            if !dashed || width > 2. {
                path.line_to(b);
                continue;
            }
            let d = b - a;
            let n = f32::from(d.x).hypot(f32::from(d.y));
            let mut j = 0.;
            while j < n {
                let end = (j + 5. - phase % 5.).min(n);
                if phase < 5. {
                    path.line_to(a + d * (end / n));
                } else {
                    path.move_to(a + d * (end / n));
                }
                if end <= j {
                    break;
                }
                phase = (phase + end - j) % 10.;
                j = end;
            }
        }
        if let Ok(path) = path.build() {
            w.paint_path(path, rgb(color));
        }
    }
}
fn handles(w: &mut Window, pts: [Point<Pixels>; 8]) {
    for p in pts {
        let b = Bounds::centered_at(p, size(px(9.), px(9.)));
        w.paint_quad(
            fill(b, rgb(0xffffff))
                .border_widths(px(1.))
                .border_color(rgb(0x16191d))
                .corner_radii(px(2.)),
        );
    }
}
impl Editor {
    fn handle_cursor(&self, pos: Point<Pixels>) -> Option<CursorStyle> {
        let s = &self.stage;
        let transform = s.transform?;
        if let Some(c) = self.text_cursor(pos) {
            return Some(c);
        }
        if self.selection_active()
            && self.in_selection(s.inverse(pos))
            && (self.tool == Tool::Move
                || matches!(self.options.marquee, Marquee::Rectangle | Marquee::Ellipse))
        {
            return Some(CursorStyle::OpenHand);
        }
        let (r, p) = if let Some(c) = self.crop {
            (
                c.transform(self.base.as_ref()?.dimensions()).ok()?.crop,
                s.canvas(pos),
            )
        } else {
            (
                self.effect.map(|s| s.rect).or_else(|| self.object_rect())?,
                s.inverse(pos),
            )
        };
        let h = objects::handle_at(r, p, s.scale())?;
        // 从投影方向选系统指针，旋转/镜像后仍沿实际的拖动轴。
        let (x, y) = Area::new(-1., -1., 2., 2.).handles()[h as usize];
        let (x, y) = if self.crop.is_some() {
            (x, y)
        } else {
            let origin = transform.forward.map((0., 0.));
            let q = transform.forward.map((x, y));
            (q.0 - origin.0, q.1 - origin.1)
        };
        let axis = (y.atan2(x) / std::f64::consts::FRAC_PI_4).round() as i32;
        Some(match axis.rem_euclid(4) {
            0 => CursorStyle::ResizeLeftRight,
            1 => CursorStyle::ResizeUpLeftDownRight,
            2 => CursorStyle::ResizeUpDown,
            _ => CursorStyle::ResizeUpRightDownLeft,
        })
    }
    fn ring(&self) -> bool {
        matches!(self.tool, Tool::Pen | Tool::Eraser)
            || self.tool == Tool::Marquee
                && self.options.marquee == Marquee::Brush
                && self.floating.is_none()
            || self.tool == Tool::Effect && self.options.region.is_none()
    }
    fn paint(&self, w: &mut Window, t: Theme) {
        let Some(p) = &self.preview else {
            if self.history.depth() == 0
                && let Some((_, image)) = &self.overview
            {
                let b = self.stage.frame;
                let _ = w.paint_image_with_options(
                    b,
                    b,
                    Default::default(),
                    image.clone(),
                    0,
                    false,
                    Default::default(),
                );
            }
            return;
        };
        let s = &self.stage;
        if s.transform.is_none() {
            return;
        }
        let clip = s.view.intersect(&s.frame);
        w.with_content_mask(Some(ContentMask { bounds: clip }), |w| {
            use asakoview_core::config::PictureGround::*;
            paint_ground(
                if t.is_dark {
                    DarkTransparent
                } else {
                    Transparent
                },
                clip,
                w,
                t,
            );
            let fallback = self.comparison.as_ref().is_none_or(|c| c.bytes.is_none())
                && self.doc().is_some_and(|d| {
                    self.original()
                        || d.composition == Composition::default()
                            && d.layers().len() == 1
                            && matches!(d.layers()[0].kind(), LayerKind::Background)
                            && d.layers()[0].visible()
                            && d.layers()[0].opacity() == 1.
                            && d.layers()[0].raster().tile_count() == 0
                });
            self.tiles.paint(
                s,
                self.nearest,
                w,
                if fallback { p.texture.as_ref() } else { None },
            );
        });
        if self.comparison.is_some() {
            return;
        }
        if let Some(c) = self.crop
            && let Ok(transform) = c.transform(p.full.dimensions())
        {
            let r = transform.crop;
            let b = s.box_at(r);
            let (tl, br) = (s.frame.origin, s.frame.bottom_right());
            for (a, z) in [
                (tl, point(br.x, b.top())),
                (point(tl.x, b.bottom()), br),
                (point(tl.x, b.top()), point(b.left(), b.bottom())),
                (point(b.right(), b.top()), point(br.x, b.bottom())),
            ] {
                if z.x > a.x && z.y > a.y {
                    w.paint_quad(fill(Bounds::from_corners(a, z), rgba(0x090b11a8)));
                }
            }
            for [a, z] in r.thirds() {
                let mut path = PathBuilder::stroke(px(1.));
                path.move_to(s.screen(a));
                path.line_to(s.screen(z));
                if let Ok(path) = path.build() {
                    w.paint_path(path, rgba(0xffffffb0));
                }
            }
            contour(w, &r.corners().map(|p| s.screen(p)), true, false);
            handles(w, r.handles().map(|p| s.screen(p)));
        } else if let Some(sel) = self.effect {
            let r = sel.rect;
            if sel.elliptical {
                let (x, y) = r.center();
                let points: [_; 128] = std::array::from_fn(|i| {
                    let (sn, cs) = (std::f64::consts::TAU * i as f64 / 128.).sin_cos();
                    s.project((x + r.w * cs / 2., y + r.h * sn / 2.))
                });
                contour(w, &points, true, true);
            } else {
                contour(w, &r.corners().map(|p| s.project(p)), true, true);
            }
            if self.effect.is_some() {
                handles(w, r.handles().map(|p| s.project(p)));
            }
        }
        self.paint_marquee(w);
        self.paint_text_controls(w, t);
        if let Some(r) = self.object_rect() {
            contour(w, &r.corners().map(|p| s.project(p)), true, false);
            handles(w, r.handles().map(|p| s.project(p)));
        }
        if self.picker.is_none()
            && self.ring()
            && s.pan.is_none()
            && s.frame.contains(&w.mouse_position())
        {
            let d = px((self.brush().diameter_px * s.scale() as f32).max(2.));
            let b = Bounds::centered_at(w.mouse_position(), size(d, d));
            for (pad, color) in [(1., 0x111111), (0., 0xffffff)] {
                w.paint_quad(
                    gpui::outline(b.dilate(px(pad)), rgb(color), Default::default())
                        .corner_radii(d * 0.5 + px(pad)),
                );
            }
        }
    }
}
impl WorkspaceWindow {
    pub(crate) fn picture_editor_dragging(&self, cx: &App) -> bool {
        self.nav
            .reading()
            .and_then(|id| tab(cx, id).picture())
            .is_some_and(|p| {
                p.editor.stage.pan.is_some()
                    || p.editor.gesture.is_some()
                    || p.editor.slider.is_some()
            })
    }
    pub(super) fn edit_stage(&self, id: TabId, cx: &Cx) -> Div {
        let e = &pic(cx, id).editor;
        let t = theme(cx);
        let pointer = e.stage.cursor;
        let over_object = pointer.is_some_and(|p| {
            (matches!(e.tool, Tool::Shape) || e.effect.is_some())
                && e.effect
                    .map(|s| s.rect)
                    .or_else(|| e.object_rect())
                    .is_some_and(|r| gestures::inside(r, e.stage.inverse(p)))
        });
        let cursor = if e.stage.pan.is_some()
            || matches!(
                e.gesture,
                Some(
                    Gesture::MoveText(..)
                        | Gesture::Object { .. }
                        | Gesture::Pixels(..)
                        | Gesture::Range(..)
                        | Gesture::Float(..)
                )
            ) {
            CursorStyle::ClosedHand
        } else if !self.space
            && let Some(c) = pointer.and_then(|p| e.handle_cursor(p))
        {
            c
        } else if self.space
            || (matches!(e.tool, Tool::Move | Tool::Adjust) && !e.selection_active())
            || over_object
            || pointer.is_some_and(|p| e.grab_text(p))
        {
            CursorStyle::OpenHand
        } else if e.tool == Tool::Text {
            CursorStyle::IBeam
        } else {
            CursorStyle::Crosshair
        };
        let focus = self.focus.clone();
        let release = move |_: &mut Self, ev: &gpui::MouseUpEvent, w: &mut Window, cx: &mut Cx| {
            let e = &mut pic_mut(cx, id).editor;
            if e.stage.pan.take().is_some() {
                cx.notify();
                return;
            }
            if ev.button != MouseButton::Left || e.gesture.is_none() {
                return;
            }
            e.queue_input(ev.position, ev.modifiers.shift);
            w.release_pointer();
            input_frame::flush(id, true, w, cx);
        };
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .size_full()
            .overflow_hidden()
            .bg(mix(t.canvas, t.ink, 0.065))
            .cursor(cursor)
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |_, ev: &MouseDownEvent, _, cx| {
                    pic_mut(cx, id).editor.stage.pan = Some(ev.position);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, ev: &MouseDownEvent, w, cx| {
                    if v.modal == Modal::PictureParam {
                        v.close_param(id, cx);
                        return;
                    }
                    if v.modal != Modal::None {
                        return;
                    }
                    w.focus(&v.focus, cx);
                    let e = &mut pic_mut(cx, id).editor;
                    if v.space {
                        e.batch_space = None;
                        e.stage.pan = Some(ev.position);
                        cx.notify();
                        return;
                    }
                    if !e.editable()
                        || e.gesture.is_some()
                        || e.slider.is_some()
                        || e.stage.transform.is_none()
                        || !matches!(e.tool, Tool::Move | Tool::Adjust)
                            && e.text_cursor(ev.position).is_none()
                            && !e.grab_text(ev.position)
                            && !e.stage.frame.dilate(px(10.)).contains(&ev.position)
                    {
                        return;
                    }
                    let rev = e.revision;
                    let result = v.begin_gesture(id, ev, cx);
                    let e = &mut pic_mut(cx, id).editor;
                    if result.is_err() {
                        e.cancel_pointer();
                    } else if e.gesture.is_some()
                        && let Some(hit) = e.stage.hit
                    {
                        w.capture_pointer(hit);
                    }
                    finish(id, rev, result, cx);
                }),
            )
            .on_scroll(cx.listener(move |_, ev: &ScrollEvent, _, cx| {
                let e = &mut pic_mut(cx, id).editor;
                if e.gesture.is_none() && e.motion.is_none() {
                    let factor = match ev.delta {
                        ScrollDelta::Lines(d) => 1.2f32.powf(motion::notches(d.y, false) as f32),
                        ScrollDelta::Pixels(d) => 2f32.powf(f32::from(d.y) / 360.),
                    };
                    e.stage.zoom_at(ev.position, factor);
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .on_mouse_move(cx.listener(move |_, ev: &gpui::MouseMoveEvent, _, cx| {
                let e = &mut pic_mut(cx, id).editor;
                e.stage.cursor = Some(ev.position);
                if let Some(previous) = e.stage.pan {
                    e.stage.offset += ev.position - previous;
                    e.stage.pan = Some(ev.position);
                } else if e.gesture.is_some() {
                    return;
                } else if !e.polygon.points.is_empty() {
                    e.polygon_hover(ev.position, ev.modifiers.shift);
                } else if !e.ring()
                    && !matches!(
                        e.tool,
                        Tool::Shape | Tool::Text | Tool::Move | Tool::Crop | Tool::Marquee
                    )
                    && e.effect.is_none()
                {
                    return;
                }
                cx.notify();
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(release))
            .on_mouse_up_out(MouseButton::Left, cx.listener(release))
            .on_mouse_up(MouseButton::Middle, cx.listener(release))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(release))
            .child(
                gpui::canvas(
                    move |b, w, cx| {
                        tiles::schedule(id, b, w.scale_factor(), cx);
                        marquee::schedule(id, cx);
                        let hit = w.insert_hitbox(b, gpui::HitboxBehavior::Normal);
                        pic_mut(cx, id).editor.stage.hit = Some(hit.id);
                    },
                    move |b, _, w, cx| {
                        // 捕获时 div 的 hover 不一定成立（指针可以飞出画布）。
                        w.on_mouse_event(move |ev: &gpui::MouseMoveEvent, phase, w, cx| {
                            if phase.capture() && ev.pressed_button == Some(MouseButton::Left) {
                                let e = &mut pic_mut(cx, id).editor;
                                if e.gesture.is_some() {
                                    e.stage.cursor = Some(ev.position);
                                    e.queue_input(ev.position, ev.modifiers.shift);
                                    input_frame::schedule(id, w, cx);
                                    cx.stop_propagation();
                                }
                            }
                        });
                        pic(cx, id).editor.paint(w, colors(cx, window_prefs(w, cx)));
                        if pic(cx, id).editor.typing() {
                            text::paint(id, b, &focus, w, cx);
                        }
                    },
                )
                .size_full(),
            )
            .when_some(e.grip(), |d, b| {
                let offset = b.origin - e.stage.view.origin;
                d.child(
                    row()
                        .absolute()
                        .left(offset.x)
                        .top(offset.y)
                        .w(b.size.width)
                        .h(b.size.height)
                        .rounded_full()
                        .shadow_md()
                        .bg(t.accent)
                        .text_color(t.on_accent())
                        .cursor(CursorStyle::OpenHand)
                        .gap_1()
                        .justify_center()
                        .text_size(ui_size(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(icon("moveobject", 15.).text_color(t.on_accent()))
                        .child(tr("拖动")),
                )
            })
            .when_some(e.text_badge(), |d, b| d.child(b))
            .when_some(e.lens(), |d, b| d.child(b))
    }
}

#[test]
fn physical_zoom_tracks_cursor_across_dpi_and_rotated_crop() -> Result<()> {
    let mut s = Stage::default();
    let m = Composition {
        rotation_deg: 31.,
        auto_inscribe: true,
        ..Default::default()
    }
    .transform((4000, 3000))?;
    let view = Bounds::new(point(px(15.), px(48.)), size(px(800.), px(608.)));
    s.actual();
    s.place(view, 1.5, m);
    assert!((s.scale() * 1.5 - 1.).abs() < 0.00001);
    let p = point(px(244.), px(305.));
    let anchor = s.inverse(p);
    s.zoom_at(p, 20.);
    s.place(view, 1.5, m);
    assert_eq!(s.zoom, 20.);
    let d = p - s.project(anchor);
    assert!(f32::from(d.x).hypot(f32::from(d.y)) < 0.6);
    Ok(())
}
