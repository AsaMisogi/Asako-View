//! 编辑区只显示小预览。滚轮围绕鼠标放大，中键平移；所有画布手势最后都
//! 换算成 0..1，再交给编辑引擎，不把窗口尺寸或 DPI 写进操作历史。
use super::*;
use gpui::{ContentMask, LineCap, LineJoin, PathBuilder, PathStyle, StrokeOptions, fill};

#[derive(Default)]
pub(super) struct Stage {
    view: Bounds<Pixels>,
    frame: Bounds<Pixels>,
    zoom: f32,
    offset: Point<Pixels>,
    pan: Option<Point<Pixels>>,
    points: Vec<Pos>,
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

    fn inverse(&self, p: Point<Pixels>) -> Pos {
        let d = p - self.frame.origin;
        (
            (d.x / self.frame.size.width).clamp(0., 1.),
            (d.y / self.frame.size.height).clamp(0., 1.),
        )
    }
    fn project(&self, (x, y): Pos) -> Point<Pixels> {
        self.frame.origin + point(self.frame.size.width * x, self.frame.size.height * y)
    }
    fn extend(&mut self, p: Point<Pixels>, tool: Tool) {
        let pos = self.inverse(p);
        if tool == Tool::Pen {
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
                        .map_or(&p.texture, |c| &c.texture)
                        .clone(),
                    0,
                    false,
                ) {
                    eprintln!("绘制编辑预览失败：{err}");
                }
                if typing && let Some(at) = self.text_at {
                    w.paint_quad(fill(
                        Bounds::centered_at(s.project(at), size(px(2.), px(22.))),
                        rgb(self.color),
                    ));
                }
                let Some(&first) = s.points.first() else {
                    return;
                };
                let start = s.project(first);
                let end = s.project(*s.points.last().unwrap());
                if matches!(self.tool, Tool::Pen | Tool::Arrow) {
                    let width = frame.size.width.min(frame.size.height) * self.width();
                    let style = StrokeOptions {
                        line_width: f32::from(width.max(px(1.))),
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        ..Default::default()
                    };
                    let mut path = PathBuilder::stroke(width).with_style(PathStyle::Stroke(style));
                    path.move_to(start);
                    for &pt in &s.points[1..] {
                        path.line_to(s.project(pt));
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
                        w.paint_path(path, rgb(self.color));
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

    fn finish_drag(&mut self, pos: Point<Pixels>) -> Option<Op> {
        if self.stage.points.is_empty() {
            return None;
        }
        self.stage.extend(pos, self.tool);
        let points = std::mem::take(&mut self.stage.points);
        let w = self.width();
        if self.tool == Tool::Pen {
            return Some(Op::Stroke(points, self.color, w));
        }
        let a = points[0];
        let b = *points.last()?;
        let d = self.stage.project(a) - self.stage.project(b);
        let (dx, dy) = (f32::from(d.x).abs(), f32::from(d.y).abs());
        if self.tool == Tool::Arrow {
            return (dx.hypot(dy) >= 2.).then_some(Op::Arrow([a, b], self.color, w));
        }
        if dx < 2. || dy < 2. {
            return None;
        }
        match self.tool {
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
            .is_some_and(|p| p.editor.stage.pan.is_some() || !p.editor.stage.points.is_empty())
    }

    pub(super) fn edit_stage(&self, id: TabId, cx: &Context<Self>) -> Div {
        let typing = self.modal == Modal::PictureText;
        let editor = &pic(cx, id).editor;
        let cursor = if editor.stage.pan.is_some() {
            CursorStyle::ClosedHand
        } else if self.space {
            CursorStyle::OpenHand
        } else {
            CursorStyle::Crosshair
        };
        let release = move |this: &mut Self,
                            e: &gpui::MouseUpEvent,
                            _: &mut Window,
                            cx: &mut Context<Self>| {
            let editor = &mut pic_mut(cx, id).editor;
            if editor.stage.pan.is_none() && editor.stage.points.is_empty() {
                return;
            }
            if e.button == MouseButton::Middle || editor.stage.pan.is_some() {
                editor.stage.pan = None;
            } else if let Some(op) = editor.finish_drag(e.position) {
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
                        editor.text_at = Some(at);
                        if this.modal != Modal::PictureText {
                            this.field = Default::default();
                        }
                        this.modal = Modal::PictureText;
                        w.focus(&this.focus, cx);
                    } else {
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
                } else if !stage.points.is_empty() && e.pressed_button == Some(MouseButton::Left) {
                    stage.extend(e.position, editor.tool);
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
                        pic(cx, id)
                            .editor
                            .paint(w, colors(cx, window_prefs(w, cx)), typing);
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
