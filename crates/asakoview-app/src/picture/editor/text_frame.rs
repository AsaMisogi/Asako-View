//! 框、命中和字号计算共享同一局部坐标。反复拖动只参考按下前的快照，
//! 排版取整和换行变化不会累积到下一帧。
use super::*;
use engine::typography::TextLayout;
use gestures::delta;
type Pos = Point<Pixels>;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Handle {
    Corner(usize),
    Width(bool),
    Rotate,
    Move,
}
pub(super) struct Drag {
    object: TextObject,
    at: XY,
    handle: Handle,
    frame: Area,
    map: geometry::Affine,
}
fn anchor(r: Area, h: Handle) -> XY {
    match h {
        Handle::Corner(i) => r.corners()[(i + 2) % 4],
        Handle::Width(left) => (if left { r.right() } else { r.x }, r.y),
        _ => r.center(),
    }
}
impl Drag {
    fn value(&self, p: XY, snap: bool) -> Result<TextObject> {
        let mut t = self.object.clone();
        if self.at == p {
            return Ok(t);
        }
        let a = self.map.map(anchor(self.frame, self.handle));
        let (dx, dy) = delta(self.at, p);
        match self.handle {
            Handle::Move => {
                t.position.0 += dx;
                t.position.1 += dy;
                return Ok(t);
            }
            Handle::Rotate => {
                let (x, y) = delta(a, self.at);
                let (u, v) = delta(a, p);
                if u.hypot(v) < 1e-6 {
                    return Ok(t);
                }
                let angle = t.rotation_deg + (x * v - y * u).atan2(x * u + y * v).to_degrees();
                let angle = if snap {
                    (angle / 15.).round() * 15.
                } else {
                    angle
                };
                t.rotation_deg = (angle + 180.).rem_euclid(360.) - 180.;
            }
            Handle::Corner(i) => {
                let (x, y) = delta(a, self.map.map(self.frame.corners()[i]));
                let ratio = 1. + (dx * x + dy * y) / (x * x + y * y).max(1e-9);
                let old = t.size_px as f64;
                t.size_px = (ratio * old).clamp(1., 65535.) as f32;
                if let Some(w) = &mut t.wrap_width {
                    *w = (*w * t.size_px as f64 / old).max(1.);
                }
            }
            Handle::Width(left) => {
                let inv = self.map.inverse();
                let x = inv.map(p).0 - inv.map(self.at).0;
                if let Some(w) = &mut t.wrap_width {
                    *w = (*w + if left { -x } else { x }).max(1.);
                }
            }
        }
        // 固定对角点（旋转时固定中心）。不能沿用变换前外接矩形的左上角。
        let layout = TextLayout::new(&t)?;
        let b = layout
            .local_to_doc
            .map(anchor(layout.local_frame(), self.handle));
        t.position.0 += a.0 - b.0;
        t.position.1 += a.1 - b.1;
        Ok(t)
    }
}
struct Frame {
    corners: [Pos; 4],
    sides: Option<[Pos; 2]>,
    stem: Pos,
    knob: Pos,
}
fn dist(a: Pos, b: Pos) -> f32 {
    f32::from(a.x - b.x).hypot(f32::from(a.y - b.y))
}
impl Editor {
    pub(super) fn text_object(&self) -> Option<&TextObject> {
        if self.selection_active()
            || self.comparison.is_some()
            || !(self.tool == Tool::Move || self.typing())
        {
            return None;
        }
        let l = self.current_layer()?;
        if !l.visible() || l.locked() {
            return None;
        }
        if let LayerKind::Text(t) = l.kind() {
            Some(t)
        } else {
            None
        }
    }
    fn text_frame(&self) -> Option<Frame> {
        let t = self.text_object()?;
        let s = &self.stage;
        s.transform?;
        let layout = self.current_layer()?.text_layout().ok()?;
        let (dx, dy) = self.motion.as_ref().map_or((0., 0.), |m| m.delta());
        let corners = layout.quad().map(|(x, y)| s.project((x + dx, y + dy)));
        let [a, b, c, d] = corners;
        let top = (a + b) * 0.5;
        let bottom = (d + c) * 0.5;
        let arm = (top - bottom) * (26. / dist(top, bottom).max(0.001));
        let (stem, knob) = if s.view.dilate(px(-9.)).contains(&(top + arm)) {
            (top, top + arm)
        } else {
            (bottom, bottom - arm)
        };
        Some(Frame {
            corners,
            sides: t.wrap_width.map(|_| [(a + d) * 0.5, (b + c) * 0.5]),
            stem,
            knob,
        })
    }
    pub(super) fn grip(&self) -> Option<Bounds<Pixels>> {
        self.text.as_ref()?;
        let f = self.text_frame()?;
        let s = &self.stage;
        let center = (f.corners[0] + f.corners[2]) * 0.5;
        let top = f.corners.iter().map(|p| p.y).min()?;
        let bottom = f.corners.iter().map(|p| p.y).max()?;
        let x = center.x.clamp(
            s.view.left() + px(38.),
            (s.view.right() - px(38.)).max(s.view.left() + px(38.)),
        );
        let y = top.min(f.knob.y) - px(24.);
        let y = if y < s.view.top() + px(13.) {
            (bottom.max(f.knob.y) + px(24.)).min(s.view.bottom() - px(13.))
        } else {
            y
        };
        Some(Bounds::centered_at(point(x, y), size(px(72.), px(24.))))
    }
    pub(super) fn grab_text(&self, pos: Pos) -> bool {
        if self.text_object().is_none() {
            return false;
        }
        if self.grip().is_some_and(|r| r.contains(&pos)) {
            return true;
        }
        let Some(l) = self.current_layer().and_then(|l| l.text_layout().ok()) else {
            return false;
        };
        let q = l.local_to_doc.inverse().map(self.stage.inverse(pos));
        let r = l.local_frame();
        let pad = 1. / self.stage.scale();
        gestures::inside(r.expand(7. * pad), q) && !gestures::inside(r.expand(-2. * pad), q)
    }
    fn control_hit(&self, pos: Pos) -> Option<(Handle, CursorStyle)> {
        if self.text.as_ref().is_some_and(|t| t.field.is_composing()) {
            return None;
        }
        let f = self.text_frame()?;
        if dist(f.knob, pos) <= 9. {
            return Some((Handle::Rotate, CursorStyle::PointingHand));
        }
        let cursor = |a: Pos, b: Pos| {
            let angle = f32::from(a.y - b.y).atan2(f32::from(a.x - b.x));
            match ((angle / std::f32::consts::FRAC_PI_4).round() as i32).rem_euclid(4) {
                0 => CursorStyle::ResizeLeftRight,
                1 => CursorStyle::ResizeUpLeftDownRight,
                2 => CursorStyle::ResizeUpDown,
                _ => CursorStyle::ResizeUpRightDownLeft,
            }
        };
        if let Some((i, &a)) = f
            .corners
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| dist(**a, pos).total_cmp(&dist(**b, pos)))
            && dist(a, pos) <= 7.
        {
            return Some((Handle::Corner(i), cursor(a, f.corners[(i + 2) % 4])));
        }
        if let Some([a, b]) = f.sides
            && dist(a, pos).min(dist(b, pos)) <= 7.
        {
            return Some((Handle::Width(dist(a, pos) < dist(b, pos)), cursor(a, b)));
        }
        self.grab_text(pos)
            .then_some((Handle::Move, CursorStyle::OpenHand))
    }
    pub(super) fn text_cursor(&self, pos: Pos) -> Option<CursorStyle> {
        Some(self.control_hit(pos)?.1)
    }
    pub(super) fn text_drag(&self, handle: Handle, at: XY, t: &TextObject) -> Result<Drag> {
        let l = self.current_layer().unwrap().text_layout()?;
        Ok(Drag {
            object: t.clone(),
            handle,
            at,
            frame: l.local_frame(),
            map: l.local_to_doc,
        })
    }
    pub(super) fn text_move(&self, at: XY) -> Option<Gesture> {
        let rect = self.doc()?.layer_bounds(self.current_layer()?.id())?;
        Some(Gesture::Object {
            at,
            rect,
            handle: None,
        })
    }
    pub(super) fn text_control(&self, pos: Pos) -> Option<Gesture> {
        let (handle, _) = self.control_hit(pos)?;
        let p = self.stage.inverse(pos);
        let t = self.text_object()?;
        if handle == Handle::Move {
            return if self.typing() {
                Some(Gesture::MoveText(p, t.position))
            } else {
                self.text_move(p)
            };
        }
        Some(Gesture::TextTransform(Box::new(
            self.text_drag(handle, p, t).ok()?,
        )))
    }
    fn install_text(&mut self, t: TextObject) -> Result<()> {
        self.options.font = t.clone();
        self.options.font.text.clear();
        if let Some(draft) = &mut self.text {
            draft.object = t;
            self.update_text()
        } else {
            let mut d = self.base.clone().unwrap();
            if matches!(d.current()?.kind(),LayerKind::Text(old) if *old==t) {
                self.discard_draft();
                return Ok(());
            }
            d.replace_object(d.current()?.id(), LayerKind::Text(t))?;
            d.current()?.text_layout()?;
            self.set_draft(d);
            Ok(())
        }
    }
    pub(super) fn apply_transform(&mut self, t: &Drag, p: XY, snap: bool) -> Result<()> {
        self.install_text(t.value(p, snap)?)
    }
    pub(super) fn restore_transform(&mut self, t: &Drag) {
        let _ = self.install_text(t.object.clone());
    }
    pub(super) fn paint_text_controls(&self, w: &mut Window, t: Theme) {
        let Some(f) = self.text_frame() else { return };
        stage::contour(w, &f.corners, true, false);
        stage::contour(w, &[f.stem, f.knob], false, false);
        for pos in f.corners.into_iter().chain(f.sides.into_iter().flatten()) {
            w.paint_quad(
                gpui::fill(
                    Bounds::centered_at(pos, size(px(8.), px(8.))),
                    rgb(0xffffff),
                )
                .border_color(rgb(0x151820))
                .border_widths(px(1.))
                .corner_radii(px(2.)),
            );
        }
        w.paint_quad(
            gpui::fill(
                Bounds::centered_at(f.knob, size(px(12.), px(12.))),
                t.accent,
            )
            .corner_radii(px(6.))
            .border_color(rgb(0xffffff))
            .border_widths(px(2.)),
        );
    }
    pub(super) fn text_badge(&self) -> Option<Div> {
        let Some(Gesture::TextTransform(d)) = &self.gesture else {
            return None;
        };
        if d.handle == Handle::Move {
            return None;
        }
        let t = self.text_object()?;
        let s = &self.stage;
        let pos = s.cursor? - s.view.origin;
        let x = (pos.x + px(14.))
            .min(s.view.size.width - px(158.))
            .max(px(2.));
        let y = (pos.y - px(36.)).max(px(3.));
        Some(
            div()
                .absolute()
                .left(x)
                .top(y)
                .rounded_md()
                .bg(rgba(0x10131dec))
                .text_color(rgb(0xffffff))
                .px_2()
                .py_1()
                .text_size(ui_size(12.))
                .child(format!("{:.1} px   ·   {:.1}°", t.size_px, t.rotation_deg)),
        )
    }
}

#[test]
fn rotated_type_is_anchored_after_reflow_and_never_flips() -> Result<()> {
    for flip_vertical in [false, true] {
        let object = TextObject {
            text: "微风与天空\nAsako View".into(),
            size_px: 29.4,
            rotation_deg: 32.,
            flip_vertical,
            position: (171., 219.),
            wrap_width: Some(214.),
            ..Default::default()
        };
        let l = TextLayout::new(&object)?;
        for handle in [
            Handle::Corner(0),
            Handle::Corner(2),
            Handle::Width(true),
            Handle::Width(false),
            Handle::Rotate,
        ] {
            let frame = l.local_frame();
            let at = match handle {
                Handle::Corner(i) => l.quad()[i],
                _ => l.quad()[1],
            };
            let drag = Drag {
                object: object.clone(),
                at,
                frame,
                handle,
                map: l.local_to_doc,
            };
            let a = l.local_to_doc.map(anchor(frame, handle));
            let p = (at.0 + 37.37, at.1 - 24.8);
            let t = drag.value(p, true)?;
            let next = TextLayout::new(&t)?;
            let b = next.local_to_doc.map(anchor(next.local_frame(), handle));
            assert!((a.0 - b.0).hypot(a.1 - b.1) < 1e-5);
            assert_eq!(drag.value(p, true)?, t);
            match handle {
                Handle::Corner(_) => {
                    let inverted = drag.value((2. * a.0 - at.0, 2. * a.1 - at.1), false)?;
                    assert_eq!(inverted.size_px, 1.);
                    assert!(t.size_px.fract() != 0.);
                }
                Handle::Width(_) => assert_eq!(t.size_px, object.size_px),
                Handle::Rotate => assert_eq!(t.rotation_deg % 15., 0.),
                _ => unreachable!(),
            }
        }
    }
    Ok(())
}
