//! 手势只修改工作副本。笔迹/形状在抬起时一次入栈，构图、特效、浮选和文字
//! 在显式确认前始终可丢弃。移动量都相对于按下时刻计算，不累加舍入误差。
use super::*;
use engine::raster::{Brush, LiveStroke};
use geometry::Handle;

pub(super) enum Gesture {
    Stroke {
        live: LiveStroke,
        original: EditDocument,
        id: LayerId,
        color: Option<[u8; 4]>,
    },
    QueuedInk(ink::Queue),
    Erase(LiveErase, Option<XY>),
    Effect(LiveEffectStroke, Option<XY>),
    Delete(XY, bool),
    Box {
        at: XY,
        rect: Option<Area>,
        handle: Option<Handle>,
    },
    Object {
        at: XY,
        rect: Area,
        handle: Option<Handle>,
    },
    Float(XY, (i32, i32)),
    Shape(XY),
    Range(XY, PixelSelection),
    Pixels(XY),
    Mask(engine::SelectionBrush),
    TextTransform(Box<text_frame::Drag>),
    Pick,
    SelectText(usize),
    MoveText(XY, XY),
}
pub(super) fn inside(r: Area, (x, y): XY) -> bool {
    x >= r.x && x <= r.right() && y >= r.y && y <= r.bottom()
}
fn shift(p: XY, delta: XY) -> XY {
    (p.0 + delta.0, p.1 + delta.1)
}
pub(super) fn delta(a: XY, b: XY) -> XY {
    (b.0 - a.0, b.1 - a.1)
}
fn boxed(
    start: XY,
    p: XY,
    r: Option<Area>,
    handle: Option<Handle>,
    limit: Area,
    ratio: CropAspect,
    shift: bool,
) -> Area {
    let mut a = match (r, handle) {
        (Some(r), Some(h)) => geometry::drag_handle(r, h, p, ratio, shift),
        (Some(r), None) => r.translate(p.0 - start.0, p.1 - start.1),
        _ => {
            let mut a = Area::between(start, p);
            if let Some(t) = ratio.ratio().or(shift.then_some(1.)) {
                a = a.fit(t)
            }
            a
        }
    };
    let f = (limit.w / a.w).min(limit.h / a.h).min(1.);
    a.w *= f;
    a.h *= f;
    a.x = a.x.clamp(0., (limit.w - a.w).max(0.));
    a.y = a.y.clamp(0., (limit.h - a.h).max(0.));
    a
}

impl Editor {
    pub fn brush(&self) -> Brush {
        if self.tool == Tool::Marquee {
            self.options.mask_brush
        } else if self.tool == Tool::Eraser {
            self.options.eraser
        } else if self.tool == Tool::Effect {
            self.options.effect_brush
        } else {
            self.options.pen
        }
    }
    pub fn set_draft(&mut self, d: EditDocument) {
        self.tiles
            .changed(self.draft.as_ref().or(self.base.as_ref()), &d);
        self.draft = Some(d);
    }
    pub(super) fn discard_draft(&mut self) {
        if let (Some(old), Some(base)) = (self.draft.take(), &self.base) {
            self.tiles.changed(Some(&old), base);
        }
    }
    pub fn abort(&mut self) {
        self.cancel_motion();
        self.picker = None;
        self.polygon = Default::default();
        self.input_frame = Default::default();
        self.unlock_move = false;
        if let (Some(old), Some(base)) = (&self.draft, &self.base) {
            self.tiles.changed(Some(old), base);
        }
        if self.crop.take().is_some() {
            self.tool = Tool::Move;
            self.stage.reset();
        }
        self.draft = None;
        self.text = None;
        self.dial_open = false;
        self.dial.cancel_drag();
        self.effect = None;
        self.floating = None;
        self.gesture = None;
        self.slider = None;
        self.sync_object();
    }
    pub fn accept(&mut self) -> Result<()> {
        if self.gesture.is_some() || self.slider.is_some() {
            return Ok(());
        }
        if let Some(c) = self.crop {
            if self.has_changes() {
                self.change(|d| {
                    d.composition = c;
                    Ok(())
                })?;
            }
            self.stage.reset();
        } else if self.has_changes() {
            let mut d = self.draft.clone().context(tr("请先完成当前操作"))?;
            if let Some(t) = &self.text
                && t.field.value.trim().is_empty()
            {
                d.delete(t.layer)?;
                self.tiles.changed(self.draft.as_ref(), &d);
            }
            if let Some(f) = &self.floating {
                self.commit_pixels(d, f.pixel_area()?)?;
            } else {
                self.commit(d)?;
            }
        }
        self.abort();
        Ok(())
    }
    pub(super) fn switch(&mut self, tool: Tool) -> Result<()> {
        self.inspect();
        self.collapsed = false;
        if self.tool == tool && self.pending_edit() {
            return Ok(());
        }
        if self.pending_edit() {
            if self.text.is_some() || self.effect.is_some() {
                self.accept()?
            } else if self.has_changes() {
                anyhow::bail!(tr("请先应用或取消当前编辑"))
            } else {
                self.abort()
            }
        }
        self.picker = None;
        self.unlock_move = false;
        let picked = self.options.picked;
        self.options.switch_color(self.tool, tool);
        self.tool = tool;
        self.sync_object();
        if let Some(color) = picked
            && self.options.picked.is_none()
        {
            self.options.color = color;
            self.options.font.color = color;
        }
        self.notice.clear();
        if tool == Tool::Crop {
            let d = self.base.as_ref().unwrap();
            self.crop = Some(d.composition);
            self.stage.reset();
            self.preview_crop(d.composition)?;
        } else if tool == Tool::Effect
            && let Some(elliptical) = self.options.region
            && let Some(PixelSelection::Primitive(mut sel)) = self.selection
        {
            sel.elliptical = elliptical;
            self.preview_effect(sel)?;
        }
        Ok(())
    }
    /// 构图框是相对 expanded 的坐标。画布永远显示未裁版本，仅框与输出尺寸取最终 transform。
    pub fn preview_crop(&mut self, c: Composition) -> Result<()> {
        let mut d = self.base.clone().unwrap();
        c.transform(d.dimensions())?;
        self.crop = Some(c);
        let full = Composition {
            crop: None,
            aspect: CropAspect::Free,
            auto_inscribe: false,
            ..c
        };
        if self.doc().unwrap().composition != full {
            d.composition = full;
            self.set_draft(d);
        }
        Ok(())
    }
    pub fn rotate(&mut self, angle: Option<f64>, horizontal: Option<bool>) -> Result<()> {
        let d = self.base.as_ref().unwrap();
        let mut c = self.crop.unwrap_or(d.composition);
        let before = c;
        if let Some(a) = angle {
            c.rotation_deg = a % 360.;
        }
        if let Some(x) = horizontal {
            if x {
                c.flip_horizontal ^= true
            } else {
                c.flip_vertical ^= true
            }
        }
        self.reorient(before, c)
    }
    /// 以未内切、未套比例的原始请求框为准，避免连续拖动时反复内切导致裁框只缩不放。
    /// 先将中心还原到照片坐标，再映射到新画布。只有直角旋转才交换长短边。
    pub(super) fn reorient(&mut self, before: Composition, mut c: Composition) -> Result<()> {
        if let Some(rect) = before.crop {
            let dims = self.base.as_ref().unwrap().dimensions();
            let (old, _) = before.expanded(dims)?;
            let (new, _) = c.expanded(dims)?;
            let (x, y) = new.map(old.inverse().map(rect.center()));
            let (mut w, mut h) = (rect.w, rect.h);
            if ((c.rotation_deg - before.rotation_deg).abs() % 180. - 90.).abs() < 0.001 {
                std::mem::swap(&mut w, &mut h);
                if c.aspect.ratio().is_some() {
                    c.aspect = CropAspect::Custom(w, h);
                }
            }
            c.crop = Some(Area::new(x - w / 2., y - h / 2., w, h));
        }
        if self.crop.is_some() {
            self.preview_crop(c)
        } else {
            self.change(|d| {
                d.composition = c;
                Ok(())
            })
        }
    }
    pub fn preview_effect(&mut self, sel: Selection) -> Result<()> {
        let mut d = self.base.clone().unwrap();
        let o = &self.options;
        let filter = o.filter();
        let mask = if sel.elliptical {
            EffectMask::Ellipse(sel.rect)
        } else {
            EffectMask::Rectangle(sel.rect)
        };
        let id = d.add(
            if o.gaussian {
                tr("高斯模糊")
            } else {
                tr("马赛克")
            },
            LayerKind::Effect(Effect { filter, mask }),
        );
        d.set_opacity(id, o.effect_opacity())?;
        self.effect = Some(sel);
        self.set_draft(d);
        Ok(())
    }
    pub fn shape(&self, start: XY, end: XY) -> Layer {
        let o = &self.options;
        let mut s = Shape::new(o.kind, start, end, o.color, o.shape().width);
        s.inset_px = o.inset;
        if o.shape().fill && matches!(o.kind, ShapeKind::Rectangle | ShapeKind::Ellipse) {
            s.fill = Some(o.color);
            s.width_px = 0.;
        }
        Layer::new(params::shape_name(o.kind), LayerKind::Shape(s)).properties(
            true,
            o.shape().opacity,
            false,
        )
    }
    fn box_gesture(&self, p: XY) -> Gesture {
        let crop = self.crop.is_some();
        let rect = if let Some(c) = self.crop {
            c.transform(self.base.as_ref().unwrap().dimensions())
                .ok()
                .map(|t| t.crop)
        } else {
            self.effect.map(|sel| sel.rect)
        };
        let handle = rect.and_then(|r| {
            if !crop && self.effect.is_none() {
                return None;
            }
            objects::handle_at(r, p, self.stage.scale())
        });
        let rect = rect.filter(|r| {
            if handle.is_some() {
                return true;
            }
            // 初始全画布框没有移动余地，第一次内拖自然成为重新框取。
            let full = crop && *r == Area::canvas(self.stage.transform.unwrap().expanded_size);
            !full && inside(*r, p) && (self.tool != Tool::Effect || self.effect.is_some())
        });
        Gesture::Box {
            at: p,
            rect,
            handle,
        }
    }
    fn stroke_begin(&mut self) -> Result<Gesture> {
        let mut d = self.base.clone().unwrap();
        let id = match d.current() {
            Ok(l)
                if !l.locked()
                    && l.visible()
                    && matches!(
                        l.kind(),
                        LayerKind::Paint | LayerKind::Bitmap(_) | LayerKind::Background
                    ) =>
            {
                l.id()
            }
            _ => d.add(tr("绘制层"), LayerKind::Paint),
        };
        self.draft = Some(d.clone());
        Ok(Gesture::Stroke {
            live: LiveStroke::new(d.dimensions(), self.brush()),
            original: d,
            id,
            color: Some(self.options.color),
        })
    }

    pub fn drag(&mut self, pos: Point<Pixels>, shift_key: bool) -> Result<()> {
        let Some(mut gesture) = self.gesture.take() else {
            return Ok(());
        };
        let p = self.stage.inverse(pos);
        let result = (|| -> Result<()> {
            let d = self.base.as_ref().unwrap();
            match &mut gesture {
                Gesture::Stroke { .. } | Gesture::Erase(..) => {
                    let changed = ink::push(&mut gesture, &mut self.draft, p, self.tiles.scale)?;
                    self.tiles.regions(changed);
                }
                Gesture::QueuedInk(_) => unreachable!("后台笔迹统一由帧队列接手"),
                Gesture::Effect(live, last) if *last != Some(p) => {
                    *last = Some(p);
                    self.draft = None;
                    live.push(p)?;
                    self.tiles
                        .regions(live.dirty_tiles_on(tiles::grid(), self.tiles.scale)?);
                    let mut preview = live.preview().clone();
                    let opacity = self.options.effect_opacity();
                    if opacity != 1. {
                        preview.set_opacity(live.layer_id(), opacity)?;
                    }
                    self.draft = Some(preview);
                }
                Gesture::Effect(..) => {}
                Gesture::Delete(last, hit) => {
                    if *hit && p == *last {
                        return Ok(());
                    }
                    let (dx, dy) = delta(*last, p);
                    let radius = self.brush().diameter_px as f64 / 2.;
                    let steps = (dx.hypot(dy) / radius.max(1.)).ceil().max(1.) as usize;
                    let mut draft = self.draft.as_ref().unwrap_or(d).clone();
                    let mut dirty = false;
                    for i in 1..=steps {
                        let f = i as f64 / steps as f64;
                        dirty |= draft.delete_stroke_at(shift(*last, (dx * f, dy * f)), radius)?;
                    }
                    *last = p;
                    if dirty {
                        *hit = true;
                        self.set_draft(draft);
                    }
                }
                Gesture::Box { at, rect, handle } => {
                    let (pt, limit, ratio) = if let Some(c) = self.crop {
                        (
                            self.stage.canvas(pos),
                            Area::canvas(self.stage.transform.unwrap().expanded_size),
                            c.aspect,
                        )
                    } else {
                        (p, Area::canvas(d.dimensions()), CropAspect::Free)
                    };
                    let r = boxed(*at, pt, *rect, *handle, limit, ratio, shift_key);
                    if r.w >= 1. && r.h >= 1. {
                        if let Some(c) = self.crop {
                            self.preview_crop(Composition { crop: Some(r), ..c })?;
                        } else if self.tool == Tool::Effect {
                            self.preview_effect(Selection {
                                rect: r,
                                elliptical: self.options.region == Some(true),
                            })?;
                        } else {
                            self.set_selection(Some(
                                Selection {
                                    rect: r,
                                    elliptical: self.options.marquee == Marquee::Ellipse,
                                }
                                .into(),
                            ));
                        }
                    }
                }
                Gesture::Shape(at) => {
                    let mut b = p;
                    if shift_key {
                        let (dx, dy) = delta(*at, p);
                        if matches!(self.options.kind, ShapeKind::Line | ShapeKind::Arrow) {
                            let a = std::f64::consts::FRAC_PI_4;
                            let (s, c) = ((dy.atan2(dx) / a).round() * a).sin_cos();
                            b = shift(*at, (c * dx.hypot(dy), s * dx.hypot(dy)));
                        } else {
                            let v = dx.abs().max(dy.abs());
                            b = shift(*at, (v * dx.signum(), v * dy.signum()));
                        }
                    }
                    if b != *at {
                        let mut draft = d.clone();
                        draft.insert(self.shape(*at, b));
                        self.set_draft(draft);
                    } else {
                        self.discard_draft();
                    }
                }
                Gesture::Object { at, rect, handle } => {
                    let diff = delta(*at, p);
                    let r = match *handle {
                        Some(h) => geometry::drag_handle(
                            *rect,
                            h,
                            shift(rect.handles()[h as usize], diff),
                            CropAspect::Free,
                            shift_key,
                        ),
                        None => rect.translate(diff.0, diff.1),
                    };
                    self.object_pose(*rect, if r.valid() { r } else { *rect })?;
                }
                Gesture::Float(at, origin) => {
                    self.pixel_pose((
                        origin.0 + (p.0 - at.0).round() as i32,
                        origin.1 + (p.1 - at.1).round() as i32,
                    ))?;
                }
                Gesture::Pixels(at) => {
                    self.pixel_pose(((p.0 - at.0).round() as i32, (p.1 - at.1).round() as i32))?
                }
                Gesture::Range(at, area) => self.set_selection(Some(
                    area.translated((p.0 - at.0).round() as i32, (p.1 - at.1).round() as i32)?,
                )),
                Gesture::Mask(brush) => {
                    let keys = brush.push(p)?;
                    if !keys.is_empty() {
                        self.mask_view.dirty(&keys);
                        let mask = brush.preview();
                        self.selection = (!mask.is_empty()).then(|| Arc::new(mask.clone()).into());
                        self.selection_epoch = next_revision();
                    }
                }
                Gesture::TextTransform(t) => self.apply_transform(t, p, shift_key)?,
                Gesture::Pick => self.pick_point(pos),
                Gesture::SelectText(anchor) => {
                    let at = self.text_hit(p)?;
                    let t = self.text.as_mut().unwrap();
                    t.field.select(*anchor, at);
                    t.reset_caret();
                }
                Gesture::MoveText(at, origin) => {
                    self.text.as_mut().unwrap().object.position = shift(*origin, delta(*at, p));
                    self.update_text()?;
                }
            }
            Ok(())
        })();
        self.gesture = Some(gesture);
        result
    }
    pub fn release_drag(&mut self) -> Result<()> {
        // 鼠标按住时保持视口宽度不变，避免折叠的面板展开后改变指针的逆变换。
        if matches!(
            self.gesture,
            Some(Gesture::Object { .. } | Gesture::SelectText(_) | Gesture::Shape(_))
        ) {
            self.collapsed = false;
            self.inspect();
        }
        match self.gesture.take() {
            Some(Gesture::Stroke {
                live,
                mut original,
                id,
                color,
            }) => {
                self.draft = None;
                if !live.commit(&mut original, id, color)?.is_empty() {
                    self.commit(original)?
                } else {
                    self.draft = None;
                }
            }
            Some(Gesture::Erase(live, _)) => {
                self.draft = None;
                if let Some(doc) = live.finish() {
                    self.commit(doc)?;
                }
            }
            Some(Gesture::Effect(live, _)) => {
                let id = live.layer_id();
                self.draft = None;
                if let Some(mut doc) = live.finish() {
                    doc.rename(
                        id,
                        if self.options.gaussian {
                            tr("模糊画笔")
                        } else {
                            tr("马赛克画笔")
                        },
                    )?;
                    doc.set_opacity(id, self.options.effect_opacity())?;
                    self.commit(doc)?;
                }
            }
            Some(Gesture::Object { .. } | Gesture::Pixels(..) | Gesture::Float(..)) => {
                self.end_motion()?
            }
            Some(Gesture::Pick) => self.end_pick(),
            Some(Gesture::Mask(b)) => {
                let mask = b.finish();
                self.selection = (!mask.is_empty()).then(|| mask.into());
            }
            Some(Gesture::TextTransform(_)) if self.text.is_some() => {}
            Some(Gesture::Delete(_, true) | Gesture::Shape(_) | Gesture::TextTransform(_)) => {
                if let Some(d) = self.draft.take() {
                    self.commit(d)?;
                    self.sync_object();
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl WorkspaceWindow {
    pub(super) fn begin_gesture(
        &mut self,
        id: TabId,
        ev: &MouseDownEvent,
        cx: &mut Cx,
    ) -> Result<()> {
        let e = &mut pic_mut(cx, id).editor;
        let pos = ev.position;
        let p = e.stage.inverse(pos);
        if e.text.as_ref().is_some_and(|t| t.field.is_composing()) {
            return Ok(());
        }
        e.picker = None;
        e.input_frame.start(pos, e.selection.clone());
        if ev.modifiers.alt || e.tool == Tool::Picker {
            return picker::begin(id, pos, cx);
        }
        if e.tool == Tool::Move && e.selection.is_some() {
            if e.in_selection(p) {
                e.gesture = Some(if let Some(f) = &e.floating {
                    Gesture::Float(p, f.delta)
                } else {
                    Gesture::Pixels(p)
                });
                return Ok(());
            }
            if e.floating.is_some() {
                return Ok(());
            }
            e.set_selection(None);
        }
        // 小字号时点进正文也可能落入角柄的容差圈，双击正文始终优先进入编辑。
        if ev.click_count >= 2
            && e.tool == Tool::Move
            && e.text_object().is_some()
            && e.current_layer()
                .and_then(|l| l.text_layout().ok())
                .is_some_and(|l| l.contains_local(p.0, p.1))
        {
            e.tool = Tool::Text;
            return self.begin_text(id, p, false, cx);
        }
        if let Some(g) = e.text_control(pos) {
            e.gesture = Some(g);
            return Ok(());
        }
        let g = match e.tool {
            Tool::Pen => e.stroke_begin()?,
            Tool::Eraser => {
                if let Some(target) = e.options.erase {
                    Gesture::Erase(
                        LiveErase::new(e.base.as_ref().unwrap(), e.brush(), target)?,
                        None,
                    )
                } else {
                    Gesture::Delete(p, false)
                }
            }
            Tool::Effect if e.options.region.is_none() => Gesture::Effect(
                LiveEffectStroke::new(e.base.as_ref().unwrap(), e.options.filter(), e.brush())?,
                None,
            ),
            Tool::Shape | Tool::Move => {
                let rect = e.object_rect();
                let handle = rect.and_then(|r| objects::handle_at(r, p, e.stage.scale()));
                if e.tool == Tool::Move && handle.is_none() {
                    let d = e.base.as_ref().unwrap();
                    if let Some(id) = d.hit_test_layer(p, 4. / e.stage.scale()) {
                        e.select_layer(id)?;
                    } else if !rect.is_some_and(|r| inside(r, p)) {
                        if let Some(bg) = d
                            .layers()
                            .iter()
                            .find(|l| matches!(l.kind(), LayerKind::Background))
                        {
                            e.select_layer(bg.id())?;
                        }
                        e.stage.pan = Some(pos);
                        return Ok(());
                    }
                }
                if e.tool == Tool::Move
                    && e.text_object().is_some()
                    && e.current_layer()
                        .and_then(|l| l.text_layout().ok())
                        .is_some_and(|l| l.contains_local(p.0, p.1))
                {
                    if ev.click_count >= 2 {
                        e.tool = Tool::Text;
                        return self.begin_text(id, p, false, cx);
                    }
                    e.gesture = e.text_move(p);
                    return Ok(());
                }
                if let Some(r) = e.object_rect()
                    && (handle.is_some() || inside(r.expand(4. / e.stage.scale()), p))
                {
                    Gesture::Object {
                        at: p,
                        rect: r,
                        handle,
                    }
                } else if e.tool == Tool::Shape {
                    Gesture::Shape(p)
                } else {
                    return Ok(());
                }
            }
            Tool::Adjust => {
                e.stage.pan = Some(pos);
                return Ok(());
            }
            Tool::Crop => e.box_gesture(e.stage.canvas(pos)),
            Tool::Marquee if e.floating.is_none() => match e.options.marquee {
                Marquee::Polygon => {
                    return e.polygon_click(p, ev.click_count >= 2, ev.modifiers.shift);
                }
                Marquee::Brush => e.mask_begin()?,
                _ if e.in_selection(p) => Gesture::Range(p, e.selection.clone().unwrap()),
                _ => e.box_gesture(p),
            },
            Tool::Marquee | Tool::Effect => {
                if let Some(area) = e.effect
                    && !inside(area.rect, p)
                    && objects::handle_at(area.rect, p, e.stage.scale()).is_none()
                {
                    e.accept()?;
                }
                if let Some(f) = &e.floating {
                    Gesture::Float(p, f.delta)
                } else {
                    e.box_gesture(p)
                }
            }
            Tool::Text => return self.begin_text(id, p, ev.modifiers.shift, cx),
            Tool::Picker => unreachable!(),
        };
        let immediate = matches!(
            g,
            Gesture::Mask(_)
                | Gesture::Stroke { .. }
                | Gesture::Delete(..)
                | Gesture::Erase(..)
                | Gesture::Effect(..)
        );
        e.gesture = Some(g);
        if e.large_ink() {
            e.queue_input(pos, ev.modifiers.shift);
            ink::dispatch(id, false, cx);
            return Ok(());
        }
        if immediate {
            e.drag(pos, ev.modifiers.shift)?;
        }
        e.input_frame.applied(pos, ev.modifiers.shift);
        Ok(())
    }
}
