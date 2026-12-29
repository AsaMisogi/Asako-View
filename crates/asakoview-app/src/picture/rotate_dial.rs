//! 圆盘自身只读写连续角度，中心内容和交付回调由使用方提供。
//! 编辑器可直接复用 dial，在回调中更新编辑草稿而不触发看图命令或文件 I/O。
use super::*;
use std::{cell::Cell, rc::Rc};
pub(crate) type DragState = Rc<Cell<Option<f32>>>;

fn unwrap_angle(last: f32, next: f32) -> f32 {
    last + (next - last + 180.).rem_euclid(360.) - 180.
}
fn snap(deg: f32, shift: bool) -> f32 {
    if shift {
        (deg / 15.).round() * 15.
    } else {
        (deg * 100.).round() / 100.
    }
}
fn dial_point(center: Point<Pixels>, radius: f32, angle: f32) -> Point<Pixels> {
    let (sin, cos) = angle.to_radians().sin_cos();
    center + point(px(radius * sin), px(-radius * cos))
}
fn face(w: &mut Window, center: Point<Pixels>, a: f32, t: Theme) {
    let disk = |pos, r: f32, color| {
        let b = Bounds::new(pos - point(px(r), px(r)), size(px(2. * r), px(2. * r)));
        gpui::fill(b, color).corner_radii(px(r))
    };
    w.paint_quad(
        disk(center, 87., t.soft)
            .border_widths(px(1.))
            .border_color(t.line),
    );
    // 所有同色刻度合为一条 path；避免每帧构造七十多个可命中的元素。
    for major in [false, true] {
        let mut path = gpui::PathBuilder::stroke(px(if major { 1.9 } else { 1. }));
        for i in 0..72 {
            if (i % 3 == 0) != major {
                continue;
            }
            let deg = i as f32 * 5.;
            path.move_to(dial_point(center, 81., deg));
            path.line_to(dial_point(
                center,
                if i % 18 == 0 {
                    66.
                } else if major {
                    70.
                } else {
                    76.
                },
                deg,
            ));
        }
        if let Ok(p) = path.build() {
            w.paint_path(p, if major { t.muted } else { t.line });
        }
    }
    let tip = dial_point(center, 74., a);
    let mut line = gpui::PathBuilder::stroke(px(2.5));
    line.move_to(center);
    line.line_to(tip);
    if let Ok(path) = line.build() {
        w.paint_path(path, t.accent);
    }
    w.paint_quad(
        disk(tip, 8., t.accent)
            .border_widths(px(2.))
            .border_color(t.elevated),
    );
}

/// 角度以正上方为零，顺时针为正。保留未吸附值，释放 Shift 时无需重新起拖。
pub(crate) fn dial(
    angle: f32,
    drag: DragState,
    center: Div,
    apply: impl Fn(&mut WorkspaceWindow, f32, &mut Cx) + 'static,
    cx: &Cx,
) -> Div {
    let entity = cx.weak_entity();
    let t = theme(cx);
    let canvas = gpui::canvas(
        |b, w, _| w.insert_hitbox(b, gpui::HitboxBehavior::Normal),
        move |b, hit, w, _| {
            let c = b.center();
            face(w, c, angle, t);
            let send = Rc::new(
                move |pt: Point<Pixels>, shift: bool, start: bool, end: bool, cx: &mut App| {
                    let d = pt - c;
                    let (x, y) = (f32::from(d.x), f32::from(d.y));
                    let r = x.hypot(y);
                    if start && !(48.0..=94.0).contains(&r) {
                        return;
                    }
                    let Some(last) = (if start { Some(angle) } else { drag.get() }) else {
                        return;
                    };
                    let raw = if r < 2. {
                        last
                    } else {
                        unwrap_angle(last, x.atan2(-y).to_degrees())
                    };
                    drag.set((!end).then_some(raw));
                    let _ = entity.update(cx, |v, cx| apply(v, snap(raw, shift), cx));
                    cx.stop_propagation();
                },
            );
            let begin = send.clone();
            w.on_mouse_event(move |e: &MouseDownEvent, phase, w, cx| {
                if phase.capture() && e.button == MouseButton::Left && hit.id.is_hovered(w) {
                    let d = e.position - c;
                    if (48.0..=94.0).contains(&f32::from(d.x).hypot(f32::from(d.y))) {
                        w.capture_pointer(hit.id);
                    }
                    begin(e.position, e.modifiers.shift, true, false, cx);
                }
            });
            // 用窗口捕获而非 div.on_mouse_move，鼠标拖出面板仍可连续绕圈。
            let update = send.clone();
            w.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, _, cx| {
                if phase.capture() && e.pressed_button == Some(MouseButton::Left) {
                    update(e.position, e.modifiers.shift, false, false, cx);
                }
            });
            w.on_mouse_event(move |e: &gpui::MouseUpEvent, phase, _, cx| {
                if phase.capture() && e.button == MouseButton::Left {
                    send(e.position, e.modifiers.shift, false, true, cx);
                }
            });
        },
    )
    .absolute()
    .inset_0();
    row()
        .relative()
        .size(px(188.))
        .flex_none()
        .justify_center()
        .cursor(CursorStyle::Crosshair)
        .child(canvas)
        .child(center)
}
// 用户看到的是相对初始图像的角度，90° 快捷键已烘入离散方向。
// 数字输入和复位只改残差，不为一个反向四分之一圈重新解码原件。
fn quarter(o: Orientation) -> f32 {
    [0., 90., 180., -90.][o.turns as usize]
}
fn angle(id: TabId, cx: &App) -> f32 {
    let e = tab(cx, id);
    e.picture().map_or_else(
        || {
            let v = &e.text().unwrap().vector;
            v.free_angle_deg + quarter(v.orientation)
        },
        |p| p.free_angle_deg + quarter(p.orientation),
    )
}
impl WorkspaceWindow {
    pub(crate) fn open_rotation(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(id) = self.nav.reading() else { return };
        self.dial = Default::default();
        self.modal = Modal::PictureMenu(Tool::FreeRotate, w.mouse_position().x);
        self.field.set(&format!("{:.2}", angle(id, cx)));
        w.focus(&self.focus, cx);
        cx.notify();
    }
    fn apply_rotation(&mut self, id: TabId, deg: f32, cx: &mut Cx) {
        if self.nav.reading() != Some(id)
            || !matches!(self.modal, Modal::PictureMenu(Tool::FreeRotate, _))
        {
            return;
        }
        let keep = prefs(cx).pictures.keep_rotation_zoom;
        let e = tab_mut(cx, id);
        let camera = if let Some(p) = e.picture_mut() {
            p.free_angle_deg = deg - quarter(p.orientation);
            &mut p.camera
        } else {
            let v = &mut e.text_mut().unwrap().vector;
            v.free_angle_deg = deg - quarter(v.orientation);
            &mut v.camera
        };
        camera.change_image(keep);
        self.field.set(&format!("{deg:.2}"));
        cx.notify();
    }
    pub(crate) fn rotation_key(&mut self, key: &str, shift: bool, cx: &mut Cx) {
        let Some(id) = self.nav.reading() else { return };
        let Some(n) = self
            .field
            .value
            .trim()
            .trim_end_matches('°')
            .parse::<f32>()
            .ok()
            .filter(|n| n.is_finite())
        else {
            self.notify(tr("请输入有效角度"), cx);
            return;
        };
        let sign = match key {
            "left" | "down" => -1.,
            "right" | "up" => 1.,
            _ => 0.,
        };
        self.apply_rotation(id, (n % 360.) + sign * if shift { 15. } else { 0.1 }, cx);
    }
    pub(super) fn rotation_menu(&self, id: TabId, x: Pixels, w: &Window, cx: &Cx) -> Div {
        let t = theme(cx);
        let width = px(246.).min(w.viewport_size().width - px(16.));
        let left = (x - width * 0.5).clamp(
            px(8.),
            (w.viewport_size().width - width - px(8.)).max(px(8.)),
        );
        let top = px(self.header(cx) + 5.);
        let field = row()
            .w(px(96.))
            .px_2()
            .py_1()
            .bg(t.elevated)
            .border_1()
            .border_color(t.line)
            .rounded_md()
            .text_color(t.accent)
            .font_family(mono_family(cx))
            .child(self.editor("0", cx))
            .child("°");
        let mut keys = row().gap_2().justify_center();
        for (glyph, label, cmd) in [
            ("turn-left", tr("逆时针旋转"), Cmd::PictureTool(Tool::Left)),
            ("rotate", tr("顺时针旋转"), Cmd::Rotate),
            ("mirror-x", tr("水平翻转"), Cmd::PictureTool(Tool::FlipX)),
            ("mirror-y", tr("垂直翻转"), Cmd::PictureTool(Tool::FlipY)),
        ] {
            keys = keys.child(
                row()
                    .id(glyph)
                    .w(px(40.))
                    .h(px(32.))
                    .rounded_md()
                    .bg(t.soft)
                    .cursor_pointer()
                    .justify_center()
                    .hover(move |s| s.text_color(t.accent).bg(t.chrome))
                    .child(icon(glyph, 18.))
                    .tooltip(move |_, cx| cx.new(|_| Tip::action(label)).into())
                    .on_click(cx.listener(move |v, _, w, cx| {
                        let menu = v.modal;
                        v.act(cmd, w, cx);
                        v.modal = menu;
                        v.field.set(&format!("{:.2}", angle(id, cx)));
                        cx.notify();
                    })),
            );
        }
        panel(t)
            .absolute()
            .top(top)
            .left(left)
            .w(width)
            .occlude()
            .child(
                col()
                    .id("rotation-dial")
                    .max_h((w.viewport_size().height - top - px(10.)).max(px(60.)))
                    .overflow_y_scroll()
                    .p_3()
                    .items_center()
                    .gap_1()
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .child(tr("自由旋转"))
                            .child(
                                controls::chip("rotate-0", tr("重置为 0°"), true, t).on_click(
                                    cx.listener(move |v, _, _, cx| v.apply_rotation(id, 0., cx)),
                                ),
                            ),
                    )
                    .child(dial(
                        angle(id, cx),
                        self.dial.clone(),
                        field,
                        move |v, a, cx| v.apply_rotation(id, a, cx),
                        cx,
                    ))
                    .child(
                        div()
                            .text_color(t.muted)
                            .text_size(ui_size(12.))
                            .child(tr("方向键 ±0.1° · Shift 吸附 15°")),
                    )
                    .child(keys.mt_1()),
            )
    }
}
#[test]
fn crossing_the_seam_keeps_turn_count() {
    assert_eq!(unwrap_angle(179., -178.), 182.);
    assert_eq!(unwrap_angle(-179., 178.), -182.);
    assert_eq!(unwrap_angle(539., -178.), 542.);
    assert_eq!(snap(-23., true), -30.);
}
