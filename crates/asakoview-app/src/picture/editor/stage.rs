//! 编辑区只显示小预览。滚轮围绕鼠标放大，中键平移；所有画布手势最后都
//! 换算成 0..1，再交给编辑引擎，不把窗口尺寸或 DPI 写进操作历史。
use super::*;
use gpui::{ContentMask, LineCap, LineJoin, PathBuilder, PathStyle, StrokeOptions, fill};

#[derive(Default)]
pub(super) struct Stage {
    view: Bounds<Pixels>,
    pub(super) frame: Bounds<Pixels>,
    zoom: f32,
    offset: Point<Pixels>,
    pan: Option<Point<Pixels>>,
    points: Vec<Pos>,
    // 一次拖动只在按下时读色板。已经放入编辑历史的 Op 持有颜色值，与后续设置无关。
    stroke_color: u32,
}

impl Stage {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    fn place(&mut self, view: Bounds<Pixels>, (w, h): Dimensions) {
        self.view = view;
        let fit_x = (f32::from(view.size.width) - 32.).max(1.) / w as f32;
        let fit_y = (f32::from(view.size.height) - 32.).max(1.) / h as f32;
        self.zoom = self.zoom.max(1.);
        let scale = fit_x.min(fit_y) * self.zoom;
        let frame = size(px(w as f32 * scale), px(h as f32 * scale));
        let clamp = |x: Pixels, span: Pixels| {
            let limit = (span * 0.5).max(px(0.));
            x.clamp(-limit, limit)
        };
        self.offset.x = clamp(self.offset.x, frame.width - view.size.width);
        self.offset.y = clamp(self.offset.y, frame.height - view.size.height);
        self.frame = Bounds::centered_at(view.center() + self.offset, frame);
    }

    fn zoom_at(&mut self, cursor: Point<Pixels>, factor: f32) {
        if self.zoom == 0. || !self.points.is_empty() {
            return;
        }
        let next = (self.zoom * factor).clamp(1., 12.);
        let focus = cursor - self.view.center();
        self.offset = focus - (focus - self.offset) * (next / self.zoom);
        self.zoom = next;
    }

    pub(super) fn inverse(&self, p: Point<Pixels>) -> Pos {
        let d = p - self.frame.origin;
        (
            (d.x / self.frame.size.width).clamp(0., 1.),
            (d.y / self.frame.size.height).clamp(0., 1.),
        )
    }
    pub(super) fn project(&self, (x, y): Pos) -> Point<Pixels> {
        self.frame.origin + point(self.frame.size.width * x, self.frame.size.height * y)
    }
    /// 在等比缩放后的画布上吸附，不能按 0..1 坐标比较：长方形照片的 x/y 比例不同。
    /// 先取最接近的 45° 倍数，再同时限制两个轴，以免碰到图边时正圆被压扁。
    fn constrain(&self, start: Pos, end: Pos, tool: Tool) -> Pos {
        let a = self.project(start);
        let d = self.project(end) - a;
        let (x, y) = (f32::from(d.x), f32::from(d.y));
        let (dx, dy) = (x.abs(), y.abs());
        if matches!(tool, Tool::Line | Tool::Arrow) {
            let tangent = std::f32::consts::FRAC_PI_8.tan();
            if dy <= dx * tangent {
                return (end.0, start.1);
            }
            if dx <= dy * tangent {
                return (start.0, end.1);
            }
        } else if !matches!(tool, Tool::Rectangle | Tool::Ellipse) {
            return end;
        }
        let min = a - self.frame.origin;
        let max = self.frame.bottom_right() - a;
        let side = px(dx.max(dy))
            .min(if x < 0. { min.x } else { max.x })
            .min(if y < 0. { min.y } else { max.y });
        self.inverse(a + point(side * x.signum(), side * y.signum()))
    }

    fn extend(&mut self, p: Point<Pixels>, tool: Tool, shift: bool) {
        let mut pos = self.inverse(p);
        if shift && let Some(&a) = self.points.first() {
            pos = self.constrain(a, pos, tool);
        }
        if matches!(tool, Tool::Pen | Tool::Eraser) {
            if let Some(&last) = self.points.last() {
                let delta = self.project(last) - self.project(pos);
                if f32::from(delta.x).hypot(f32::from(delta.y)) < 0.75 {
                    return;
                }
            }
        } else {
            self.points.truncate(1);
        }
        self.points.push(pos);
    }

    /// 编辑中像素尺寸随裁剪框同步变化，而非显示经过缩放的画布尺寸。
    pub(super) fn crop_size(&self, size: Dimensions) -> Dimensions {
        if let [a, b] = self.points.as_slice() {
            Op::Crop([*a, *b]).output_size(size)
        } else {
            size
        }
    }
}

impl Editor {
    fn paint(&self, w: &mut Window, t: Theme, typing: bool) {
        let Some(p) = &self.preview else {
            return;
        };
        let s = &self.stage;
        let draft = self.text.as_deref().filter(|_| typing);
        let frame = s.frame;
        w.with_content_mask(
            Some(ContentMask {
                bounds: s.view.intersect(&frame),
            }),
            |w| {
                w.paint_quad(fill(frame, t.elevated));
                if let Err(err) = w.paint_image(
                    frame,
                    frame,
                    Default::default(),
                    self.comparison
                        .as_ref()
                        .map(|c| &c.texture)
                        .or_else(|| draft.and_then(text::Draft::texture))
                        .unwrap_or(&p.texture)
                        .clone(),
                    0,
                    false,
                ) {
                    eprintln!("绘制编辑预览失败：{err}");
                }
                if let Some(d) = draft {
                    d.paint(s, w, t);
                }
                let Some(&first) = s.points.first() else {
                    return;
                };
                let start = s.project(first);
                let end = s.project(*s.points.last().unwrap());
                if matches!(
                    self.tool,
                    Tool::Pen
                        | Tool::Line
                        | Tool::Arrow
                        | Tool::Rectangle
                        | Tool::Ellipse
                        | Tool::Eraser
                ) {
                    let erasing = self.tool == Tool::Eraser;
                    let width = if erasing {
                        px(self.eraser_radius() * 2.)
                    } else {
                        frame.size.width.min(frame.size.height) * self.width()
                    };
                    let style = StrokeOptions {
                        line_width: f32::from(width.max(px(1.))),
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        ..Default::default()
                    };
                    let mut path = PathBuilder::stroke(width).with_style(PathStyle::Stroke(style));
                    match self.tool {
                        Tool::Rectangle => {
                            path.move_to(start);
                            path.line_to(point(start.x, end.y));
                            path.line_to(end);
                            path.line_to(point(end.x, start.y));
                            path.close();
                        }
                        Tool::Ellipse => {
                            if start.x == end.x || start.y == end.y {
                                return;
                            }
                            let mid_y = (start.y + end.y) * 0.5;
                            let radii =
                                point((end.x - start.x).abs(), (end.y - start.y).abs()) * 0.5;
                            path.move_to(point(start.x, mid_y));
                            path.arc_to(radii, px(0.), false, true, point(end.x, mid_y));
                            path.arc_to(radii, px(0.), false, true, point(start.x, mid_y));
                            path.close();
                        }
                        _ => {
                            path.move_to(start);
                            for &pt in &s.points[1..] {
                                path.line_to(s.project(pt));
                            }
                        }
                    }
                    if self.tool == Tool::Arrow && start != end {
                        let d = end - start;
                        let length = f32::from(d.x).hypot(f32::from(d.y));
                        let factor = (5. * f32::from(width) / length).min(0.45);
                        for side in [-0.55, 0.55] {
                            path.move_to(end);
                            path.line_to(end - point(d.x + d.y * side, d.y - d.x * side) * factor);
                        }
                    }
                    if let Ok(path) = path.build() {
                        let mut color = rgb(s.stroke_color);
                        if erasing {
                            color = t.accent;
                            color.a = 0.25;
                        }
                        w.paint_path(path, color);
                    }
                    if erasing {
                        let tip = Bounds::centered_at(end, size(width, width));
                        w.paint_quad(
                            gpui::outline(tip.dilate(px(1.)), rgb(0xffffff), Default::default())
                                .corner_radii(width),
                        );
                        w.paint_quad(
                            gpui::outline(tip, t.accent, Default::default()).corner_radii(width),
                        );
                    }
                    return;
                }
                if start.x == end.x || start.y == end.y {
                    return;
                }
                let (x0, x1) = (start.x.min(end.x), start.x.max(end.x));
                let (y0, y1) = (start.y.min(end.y), start.y.max(end.y));
                let region = Bounds::from_corners(point(x0, y0), point(x1, y1));
                if self.tool == Tool::Crop {
                    let (tl, br) = (frame.origin, frame.bottom_right());
                    for (a, b) in [
                        (tl, point(br.x, y0)),
                        (point(tl.x, y1), br),
                        (point(tl.x, y0), point(x0, y1)),
                        (point(x1, y0), point(br.x, y1)),
                    ] {
                        w.paint_quad(fill(Bounds::from_corners(a, b), rgba(0x10131899)));
                    }
                    for ratio in [1. / 3., 2. / 3.] {
                        w.paint_quad(fill(
                            Bounds::new(point(x0 + (x1 - x0) * ratio, y0), size(px(1.), y1 - y0)),
                            rgba(0xffffff77),
                        ));
                        w.paint_quad(fill(
                            Bounds::new(point(x0, y0 + (y1 - y0) * ratio), size(x1 - x0, px(1.))),
                            rgba(0xffffff77),
                        ));
                    }
                } else {
                    w.paint_quad(fill(region, rgba(0x10131866)));
                }
                w.paint_quad(gpui::outline(region, rgb(0xffffff), Default::default()));
            },
        );
    }

    fn finish_drag(&mut self, pos: Point<Pixels>, shift: bool) -> Option<Op> {
        if self.stage.points.is_empty() {
            return None;
        }
        self.stage.extend(pos, self.tool, shift);
        let points = std::mem::take(&mut self.stage.points);
        let w = self.width();
        if self.tool == Tool::Pen {
            return Some(Op::Stroke(points, self.stage.stroke_color, w));
        }
        let a = points[0];
        let b = *points.last()?;
        let d = self.stage.project(a) - self.stage.project(b);
        let (dx, dy) = (f32::from(d.x).abs(), f32::from(d.y).abs());
        let color = self.stage.stroke_color;
        if matches!(self.tool, Tool::Arrow | Tool::Line) {
            return (dx.hypot(dy) >= 2.).then(|| {
                if self.tool == Tool::Arrow {
                    Op::Arrow([a, b], color, w)
                } else {
                    Op::Stroke(points, color, w)
                }
            });
        }
        if dx < 2. || dy < 2. {
            return None;
        }
        match self.tool {
            Tool::Rectangle => Some(Op::Rectangle([a, b], color, w)),
            Tool::Ellipse => Some(Op::Ellipse([a, b], color, w)),
            Tool::Crop => Some(Op::Crop([a, b])),
            Tool::Mosaic => Some(Op::Mosaic([a, b], [0.013, 0.03, 0.06][self.weight])),
            Tool::Gaussian => Some(Op::Gaussian([a, b], [0.005, 0.012, 0.025][self.weight])),
            _ => None,
        }
    }
}

impl WorkspaceWindow {
    /// 编辑器在自有画布上捕获中键和笔划，不经过文档视图的 Drag 枚举。
    pub(crate) fn picture_editor_dragging(&self, cx: &App) -> bool {
        self.nav
            .reading()
            .and_then(|id| tab(cx, id).picture())
            .is_some_and(|p| {
                p.editor.stage.pan.is_some()
                    || !p.editor.stage.points.is_empty()
                    || p.editor.text.as_ref().is_some_and(|d| d.moving())
            })
    }

    pub(super) fn edit_stage(&self, id: TabId, cx: &Context<Self>) -> Div {
        let typing = self.modal == Modal::PictureText;
        let editor = &pic(cx, id).editor;
        let cursor =
            if editor.stage.pan.is_some() || editor.text.as_ref().is_some_and(|d| d.moving()) {
                CursorStyle::ClosedHand
            } else if self.space || typing {
                CursorStyle::OpenHand
            } else {
                CursorStyle::Crosshair
            };
        let release = move |this: &mut Self,
                            e: &gpui::MouseUpEvent,
                            _: &mut Window,
                            cx: &mut Context<Self>| {
            let editor = &mut pic_mut(cx, id).editor;
            if e.button == MouseButton::Left
                && let Some(d) = &mut editor.text
                && d.moving()
            {
                d.drag(&editor.stage, e.position, true);
                cx.notify();
                return;
            }
            if editor.stage.pan.is_none() && editor.stage.points.is_empty() {
                return;
            }
            if e.button == MouseButton::Middle || editor.stage.pan.is_some() {
                editor.stage.pan = None;
            } else if editor.tool == Tool::Eraser {
                editor.stage.extend(e.position, Tool::Eraser, false);
                let path = std::mem::take(&mut editor.stage.points);
                if let Some(step) = editor.erase(&path) {
                    this.preview_step(id, step, cx);
                }
            } else if let Some(op) = editor.finish_drag(e.position, e.modifiers.shift) {
                this.preview_step(id, Step::Append(op), cx);
            }
            cx.notify();
        };
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .cursor(cursor)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, w, cx| {
                    // 按住空格 + 左键拖拽可直接平移编辑画布，方便触控板和无中键鼠标用户。
                    if this.space && !matches!(this.modal, Modal::PictureText | Modal::BatchName(_))
                    {
                        pic_mut(cx, id).editor.stage.pan = Some(e.position);
                        cx.notify();
                        return;
                    }
                    let colors = app(cx).config.brushes.picture_colors;
                    let editor = &mut pic_mut(cx, id).editor;
                    if editor.busy()
                        || editor.comparison.is_some()
                        || editor.locked()
                        || matches!(this.modal, Modal::BatchName(_))
                        || !editor.stage.frame.contains(&e.position)
                    {
                        return;
                    }
                    let at = editor.stage.inverse(e.position);
                    if editor.tool == Tool::Text {
                        this.start_text(id, e.position, cx);
                        w.focus(&this.focus, cx);
                    } else {
                        editor.stage.stroke_color = colors[editor.color_slot];
                        editor.stage.points = vec![at];
                    }
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |_, e: &MouseDownEvent, _, cx| {
                    pic_mut(cx, id).editor.stage.pan = Some(e.position);
                    cx.notify();
                }),
            )
            .on_scroll(cx.listener(move |_, e: &ScrollEvent, _, cx| {
                let factor = match e.delta {
                    ScrollDelta::Lines(d) => 1.2f32.powf(motion::notches(d.y, false) as f32),
                    ScrollDelta::Pixels(d) => 2f32.powf(f32::from(d.y) / 360.),
                };
                pic_mut(cx, id).editor.stage.zoom_at(e.position, factor);
                cx.stop_propagation();
                cx.notify();
            }))
            .on_mouse_move(cx.listener(move |_, e: &gpui::MouseMoveEvent, _, cx| {
                let editor = &mut pic_mut(cx, id).editor;
                let stage = &mut editor.stage;
                if let Some(previous) = stage.pan
                    && matches!(
                        e.pressed_button,
                        Some(MouseButton::Middle | MouseButton::Left)
                    )
                {
                    stage.offset += e.position - previous;
                    stage.pan = Some(e.position);
                } else if let Some(d) = &mut editor.text
                    && d.moving()
                    && e.pressed_button == Some(MouseButton::Left)
                {
                    d.drag(stage, e.position, false);
                } else if !stage.points.is_empty() && e.pressed_button == Some(MouseButton::Left) {
                    stage.extend(e.position, editor.tool, e.modifiers.shift);
                } else {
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
                    move |b, _, cx| {
                        let editor = &mut pic_mut(cx, id).editor;
                        let size = if editor.original() {
                            editor.preview.as_ref().map(|p| p.original_size)
                        } else {
                            editor.size()
                        };
                        if let Some((w, h)) = size {
                            editor.stage.place(b, (w, h));
                        }
                    },
                    move |_, _, w, cx| {
                        let editor = &pic(cx, id).editor;
                        editor.paint(w, colors(cx, window_prefs(w, cx)), typing);
                    },
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shift_snaps_to_image_pixels_and_release_matches_preview() {
        let mut e = Editor::fresh();
        let s = &mut e.stage;
        s.place(
            Bounds::new(point(px(80.), px(62.)), size(px(832.), px(432.))),
            (4000, 2000),
        );
        let start = (0.25, 0.25);
        assert_eq!(s.constrain(start, (0.76, 0.34), Tool::Line), (0.76, 0.25));
        assert_eq!(s.constrain(start, (0.27, 0.66), Tool::Arrow), (0.25, 0.66));
        for tool in [Tool::Rectangle, Tool::Ellipse, Tool::Line] {
            let end = s.constrain(start, (0.75, 0.95), tool);
            assert_eq!(end, (0.625, 1.));
        }
        let b = s.project((0.1, 0.2));
        s.points = vec![start];
        s.extend(b, Tool::Ellipse, true);
        let preview = s.points[1];
        e.tool = Tool::Ellipse;
        let Some(Op::Ellipse([_, end], ..)) = e.finish_drag(b, true) else {
            panic!()
        };
        assert_eq!(end, preview);
        assert_eq!(end, (0.125, 0.));
    }

    #[test]
    fn zoom_keeps_pointer_at_same_original_pixel() {
        let view = Bounds::new(point(px(0.), px(82.)), size(px(808.), px(616.)));
        let mut s = Stage::default();
        s.place(view, (4000, 3000));
        let cursor = point(px(259.), px(324.));
        let at = s.inverse(cursor);
        s.zoom_at(cursor, 3.);
        s.place(view, (4000, 3000));
        let delta = s.project(at) - cursor;
        assert!(f32::from(delta.x).hypot(f32::from(delta.y)) < 0.01);
        assert_eq!(s.inverse(point(px(-2000.), px(6000.))), (0., 1.));
    }
}
