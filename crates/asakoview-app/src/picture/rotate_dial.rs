//! 看图和编辑器共用浮窗与圆盘；调用方提供角度框、底部操作和更新角度的回调。
use super::*;
use gpui::Size;
use std::{cell::Cell, rc::Rc};

pub(crate) type DragState = Rc<Cell<Option<f32>>>;

const MARGIN: f32 = 8.;
const DIAL_SIZE: f32 = 188.;
const TITLE_HEIGHT: f32 = 42.;
const FOOTER_HEIGHT: f32 = 32.;
const BODY_PAD: f32 = 8.;
const HINT_GAP: f32 = 4.;

#[derive(Default)]
pub(crate) struct FloatingDial {
    // 窗口坐标。只保存用户拖过的位置；临时缩窗不覆盖原来的停靠点。
    offset: Cell<Option<Point<Pixels>>>,
    dragging: Cell<Option<(Point<Pixels>, Point<Pixels>)>>,
    dial: DragState,
}

impl FloatingDial {
    pub(crate) fn cancel_drag(&self) {
        self.dragging.set(None);
        self.dial.set(None);
    }

    fn move_to(&self, mouse: Point<Pixels>, panel: Size<Pixels>, viewport: Size<Pixels>) {
        if let Some((start, origin)) = self.dragging.get() {
            self.offset.set(Some(clamp_origin(
                origin + (mouse - start),
                panel,
                viewport,
            )));
        }
    }
}

fn clamp_origin(
    origin: Point<Pixels>,
    panel: Size<Pixels>,
    viewport: Size<Pixels>,
) -> Point<Pixels> {
    let margin = px(MARGIN);
    let min = point(margin, margin);
    let max = point(viewport.width - panel.width, viewport.height - panel.height) - min;
    origin.clamp(&min, &max.max(&min))
}

fn initial_origin(anchor: Point<Pixels>, width: Pixels, viewport: Size<Pixels>) -> Point<Pixels> {
    // 靠按钮所在的一侧展开，给画面中线留出空隙。
    let mid = viewport.width * 0.5;
    let x = if anchor.x < mid {
        (anchor.x - width * 0.75).min(mid - width - px(MARGIN))
    } else {
        (anchor.x - width * 0.25).max(mid + px(MARGIN))
    };
    point(x, anchor.y)
}

fn panel_size(viewport: Size<Pixels>, scale: f32, footer: bool) -> Size<Pixels> {
    // 标题固定，矮窗只滚动下方内容。外框的实际尺寸也用于拖动边界。
    let mut height = 2. + TITLE_HEIGHT + 2. * BODY_PAD + DIAL_SIZE + HINT_GAP + 20. * scale;
    if footer {
        height += BODY_PAD + FOOTER_HEIGHT;
    }
    let fit =
        |wanted: f32, available: Pixels| px(wanted).min((available - px(2. * MARGIN)).max(px(0.)));
    size(
        fit(246. * scale, viewport.width),
        fit(height, viewport.height),
    )
}

fn title_handle(
    state: Rc<FloatingDial>,
    origin: Point<Pixels>,
    panel: Size<Pixels>,
    t: Theme,
) -> Div {
    let grip = gpui::canvas(
        |b, w, _| w.insert_hitbox(b, gpui::HitboxBehavior::Normal),
        move |b, hit, w, _| {
            let dragging = state.dragging.get().is_some();
            if dragging {
                w.set_window_cursor_style(CursorStyle::ClosedHand);
            } else {
                w.set_cursor_style(CursorStyle::OpenHand, &hit);
            }
            for x in [12., 17.] {
                for y in [-5., 0., 5.] {
                    let center = point(b.left() + px(x), b.center().y + px(y));
                    let dot = Bounds::centered_at(center, size(px(2.5), px(2.5)));
                    w.paint_quad(
                        gpui::fill(dot, if dragging { t.accent } else { t.muted })
                            .corner_radii(px(1.25)),
                    );
                }
            }

            let begin = state.clone();
            w.on_mouse_event(move |e: &MouseDownEvent, phase, w, cx| {
                if phase.capture() && e.button == MouseButton::Left && hit.id.is_hovered(w) {
                    begin.dial.set(None);
                    begin.dragging.set(Some((e.position, origin)));
                    w.capture_pointer(hit.id);
                    cx.stop_propagation();
                    w.refresh();
                }
            });
            // 捕获后不再检查悬停；一次跨过圆盘、面板或窗口边缘也不会丢失拖动。
            let moving = state.clone();
            w.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, w, cx| {
                if phase.capture() && moving.dragging.get().is_some() {
                    if e.pressed_button == Some(MouseButton::Left) {
                        moving.move_to(e.position, panel, w.viewport_size());
                    } else {
                        moving.cancel_drag();
                        w.release_pointer();
                    }
                    cx.stop_propagation();
                    w.refresh();
                }
            });
            w.on_mouse_event(move |e: &gpui::MouseUpEvent, phase, w, cx| {
                if phase.capture()
                    && e.button == MouseButton::Left
                    && state.dragging.get().is_some()
                {
                    state.move_to(e.position, panel, w.viewport_size());
                    state.dragging.set(None);
                    cx.stop_propagation();
                    w.refresh();
                }
            });
        },
    )
    .absolute()
    .inset_0();

    row()
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .pl(px(28.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(div().truncate().child(tr("自由旋转")))
        .child(grip)
}

pub(crate) struct DialContent {
    pub angle: f32,
    pub center: Div,
    pub footer: Option<Div>,
}

/// 挂在窗口根层。anchor 是按钮横坐标和工具栏下沿；拖动后以窗口内的记忆位置为准。
/// 重置和旋转走同一个 apply，编辑器可只修改草稿。footer 为可选的单行快捷操作。
pub(crate) fn floating_panel(
    state: Rc<FloatingDial>,
    anchor: Point<Pixels>,
    content: DialContent,
    apply: impl Fn(&mut WorkspaceWindow, f32, &mut Cx) + Clone + 'static,
    close: impl Fn(&mut WorkspaceWindow, &mut Window, &mut Cx) + 'static,
    w: &Window,
    cx: &Cx,
) -> Div {
    let t = theme(cx);
    let viewport = w.viewport_size();
    let scale = prefs(cx).ui_font_scale.max(1.);
    let dims = panel_size(viewport, scale, content.footer.is_some());
    let preferred = state
        .offset
        .get()
        .unwrap_or_else(|| initial_origin(anchor, dims.width, viewport));
    let origin = clamp_origin(preferred, dims, viewport);
    let reset = apply.clone();
    let header = row()
        .h(px(TITLE_HEIGHT))
        .w_full()
        .flex_none()
        .pr(px(7.))
        .border_b_1()
        .border_color(t.line)
        .child(title_handle(state.clone(), origin, dims, t))
        .child(
            controls::chip("rotate-0", format!("{} 0°", tr("重置")), true, t)
                .on_click(cx.listener(move |v, _, _, cx| reset(v, 0., cx))),
        )
        .child(
            row()
                .id("rotate-close")
                .ml(px(4.))
                .size(px(28.))
                .flex_none()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .hover(move |s| s.bg(t.chrome))
                .child(icon("close", 16.).text_color(t.muted))
                .tooltip(|_, cx| cx.new(|_| Tip::action(tr("关闭"))).into())
                .on_click(cx.listener(move |v, _, w, cx| close(v, w, cx))),
        );
    let body = col()
        .id("rotation-dial")
        .flex_1()
        .min_h_0()
        .items_center()
        .overflow_y_scroll()
        .py(px(BODY_PAD))
        .child(dial(
            content.angle,
            state.dial.clone(),
            content.center,
            apply,
            cx,
        ))
        .child(
            row()
                .flex_none()
                .mt(px(HINT_GAP))
                .h(px(20. * scale))
                .text_color(t.muted)
                .text_size(ui_size(12.))
                .whitespace_nowrap()
                .child(tr("方向键 ±0.1° · Shift 吸附 15°")),
        )
        .when_some(content.footer, |body, footer| {
            body.child(footer.flex_none().mt(px(BODY_PAD)).h(px(FOOTER_HEIGHT)))
        });
    panel(t)
        .absolute()
        .left(origin.x)
        // 菜单宿主另有入场 margin-top；从下沿定位，贴底时也留足 8px。
        .bottom(viewport.height - origin.y - dims.height)
        .w(dims.width)
        .h(dims.height)
        .overflow_hidden()
        .child(header)
        .child(body)
}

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
        .size(px(DIAL_SIZE))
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
        self.canvas_clicks = Default::default();
        self.dial.cancel_drag();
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
        // 圆盘抬键和输入框确认可能重复提交同一角度，不应重置平移中心/双击返回点。
        if (angle(id, cx) - deg).abs() < 0.0001 {
            self.field.set(&format!("{deg:.2}"));
            cx.notify();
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
        floating_panel(
            self.dial.clone(),
            point(x, px(self.header(cx) + MARGIN)),
            DialContent {
                angle: angle(id, cx),
                center: field,
                footer: Some(keys),
            },
            move |v, a, cx| v.apply_rotation(id, a, cx),
            |v, w, cx| v.act(Cmd::Cancel, w, cx),
            w,
            cx,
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

#[test]
fn first_open_leaves_the_image_center_clear() {
    let viewport = size(px(1000.), px(720.));
    let dims = panel_size(viewport, 1., true);
    for x in [12., 480., 500., 987.] {
        let anchor = point(px(x), px(90.));
        let origin = clamp_origin(initial_origin(anchor, dims.width, viewport), dims, viewport);
        assert_eq!(origin.y, anchor.y);
        if x < 500. {
            assert!(origin.x >= px(8.) && origin.x + dims.width <= px(492.));
        } else {
            assert!(origin.x >= px(508.) && origin.x + dims.width <= px(992.));
        }
    }
}

#[test]
fn drag_clamps_the_whole_panel_and_remembers_the_grab_point() {
    let state = FloatingDial::default();
    let viewport = size(px(1000.), px(720.));
    let dims = panel_size(viewport, 1., true);
    let origin = point(px(100.), px(80.));
    let start = point(px(148.), px(100.));
    state.dragging.set(Some((start, origin)));
    state.move_to(point(px(-500.), px(-500.)), dims, viewport);
    assert_eq!(state.offset.get(), Some(point(px(8.), px(8.))));
    state.move_to(point(px(2000.), px(1800.)), dims, viewport);
    assert_eq!(
        state.offset.get(),
        Some(point(px(992.) - dims.width, px(712.) - dims.height))
    );
    state.move_to(point(px(250.), px(220.)), dims, viewport);
    state.cancel_drag();
    assert_eq!(state.offset.get(), Some(point(px(202.), px(200.))));
    assert!(state.dragging.get().is_none());
    let small = size(px(230.), px(190.));
    let resized = panel_size(small, 1.4, false);
    assert_eq!(resized, size(px(214.), px(174.)));
    assert_eq!(
        clamp_origin(state.offset.get().unwrap(), resized, small),
        point(px(8.), px(8.))
    );
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "需独立的 Windows GPUI 消息循环"]
fn floating_dial_roundtrip() -> anyhow::Result<()> {
    use crate::test_input::{click, draw, hover, press, release, shortcut};
    use anyhow::{Context as _, ensure};
    use gpui::{MouseMoveEvent, PlatformInput};

    crate::window::native_tests::run(async |reader, cx| {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon.png");
        let (id, handle, state) = reader.update(cx, |v, w, cx| {
            v.add_picture(path, true, false, None, w, cx);
            (v.nav.reading().unwrap(), w.window_handle(), v.dial.clone())
        })?;
        handle.update(cx, |_, w, cx| {
            hover(w, cx, point(px(20.), px(30.)));
            draw(w, cx);
        })?;
        reader.update(cx, |v, w, cx| v.open_rotation(w, cx))?;
        handle.update(cx, |_, w, cx| {
            draw(w, cx);
            shortcut(w, cx, "right");
            draw(w, cx);
        })?;
        let input = reader
            .update(cx, |v, _, _| v.field.field_point(0))?
            .context("旋转输入框")?
            + point(px(8.), px(0.));
        handle.update(cx, |_, w, cx| {
            hover(w, cx, input);
            for n in [1, 2] {
                press(w, cx, input, MouseButton::Left, n);
                release(w, cx, input, n);
                draw(w, cx);
            }
        })?;
        ensure!(
            reader.update(cx, |v, _, _| v.field.selected == (0..v.field.value.len())
                && v.drag.is_none())?
        );
        let from = reader.update(cx, |v, _, cx| point(px(45.), px(v.header(cx) + 28.)))?;
        let to = from + point(px(245.), px(68.));
        handle.update(cx, |_, w, cx| {
            hover(w, cx, from);
            press(w, cx, from, MouseButton::Left, 1);
            ensure!(w.captured_hitbox().is_some() && state.dragging.get().is_some());
            for position in [point(px(2000.), px(1800.)), to] {
                w.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        pressed_button: Some(MouseButton::Left),
                        ..Default::default()
                    }),
                    cx,
                );
                draw(w, cx);
            }
            release(w, cx, to, 1);
            draw(w, cx);
            ensure!(w.captured_hitbox().is_none() && state.dragging.get().is_none());
            Ok::<_, anyhow::Error>(())
        })??;
        let pos = state.offset.get().context("标题栏未移动")?;
        ensure!(pos == to - point(px(37.), px(20.)), "拖动后的位置 {pos:?}");
        ensure!(reader.update(cx, |v, _, cx| {
            v.drag.is_none() && (angle(id, cx) - 0.1).abs() < 0.01
        })?);
        let tap = |cx: &mut gpui::AsyncApp, x| {
            handle.update(cx, |_, w, cx| {
                let pt = pos + point(px(x), px(21.));
                hover(w, cx, pt);
                click(w, cx, pt);
                draw(w, cx);
            })
        };
        tap(cx, 176.)?;
        ensure!(reader.update(cx, |_, _, cx| angle(id, cx) == 0.)?);
        tap(cx, 224.)?;
        ensure!(reader.update(cx, |v, _, _| v.modal == Modal::None)?);
        reader.update(cx, |v, w, cx| v.open_rotation(w, cx))?;
        handle.update(cx, |_, w, cx| draw(w, cx))?;
        tap(cx, 224.)?;
        ensure!(reader.update(cx, |v, _, _| v.modal == Modal::None)?);
        // 遮罩的点击不能借位。用真实画布按下/抬起验证两组连击，连按四次也要恢复。
        // 让出消息泵，直到中心的“正在打开图片”遮罩确实已被图像替换。
        let deadline = Instant::now() + Duration::from_secs(5);
        while reader.update(cx, |_, _, cx| pic(cx, id).zoom_percent() == 0.)? {
            ensure!(Instant::now() < deadline, "图片未就绪");
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
            handle.update(cx, |_, w, cx| draw(w, cx))?;
        }
        reader.update(cx, |v, w, cx| {
            // 本例验证两组连击后回到之前的适宽；默认返回适窗由 boundary_and_inspect_roundtrip 覆盖。
            controls::set_pref(cx, |p| p.double_click_return = DoubleClickReturn::Previous);
            v.act(Cmd::Fit(true), w, cx);
        })?;
        handle.update(cx, |_, w, cx| draw(w, cx))?;
        let before = reader.update(cx, |_, _, cx| prefs(cx).pictures.default_zoom_mode)?;
        let key = cx.update(|cx| file_key(&pic(cx, id).path));
        for counts in [[1, 2, 1, 2], [1, 2, 3, 4]] {
            for (i, n) in counts.into_iter().enumerate() {
                handle.update(cx, |_, w, cx| {
                    let pt = point(
                        w.viewport_size().width * 0.5,
                        w.viewport_size().height * 0.5,
                    );
                    hover(w, cx, pt);
                    press(w, cx, pt, MouseButton::Left, n);
                    release(w, cx, pt, n);
                    draw(w, cx);
                })?;
                let mode = if matches!(i, 1 | 2) {
                    Cmd::Zoom(1.)
                } else {
                    Cmd::Fit(true)
                };
                ensure!(
                    reader.update(cx, |_, _, cx| tab(cx, id).picture_zoom_active(mode))?,
                    "点击 {n} i={i} 后模式错误"
                );
                ensure!(
                    reader.update(cx, |_, _, cx| prefs(cx).pictures.default_zoom_mode)? == before
                );
                // 双击会同步本图的手动倍率；本例从适宽出发，实际大小和返回适宽都不应写入倍率。
                ensure!(cx.update(|cx| {
                    let config = &app(cx).config;
                    config.picture_zoom(&key).is_none()
                        && config.file_zoom(&key, config::ZoomSlot::Picture).is_none()
                }));
            }
        }
        Ok(())
    })
}
