//! 参数一处定义：滑杆、数字输入与方向键共用步长、单位、边界。拖动时图层只
//! 更新草稿，鼠标释放后才提交一次事务，压缩试算也只在释放后触发。
use super::*;
use engine::raster::Brush;
#[derive(Clone, Copy)]
pub(super) struct ShapeStyle {
    pub width: f32,
    pub fill: bool,
    pub opacity: f32,
}
#[derive(Clone)]
pub(super) struct Options {
    pub pen: Brush,
    pub eraser: Brush,
    pub erase: Option<EraseTarget>,
    pub effect_brush: Brush,
    // None 是涂抹；区域模式按 Selection 约定区分矩形与椭圆。
    pub region: Option<bool>,
    pub font: TextObject,
    pub color: [u8; 4],
    pub kind: ShapeKind,
    shapes: [ShapeStyle; 6],
    pen_color: Option<[u8; 4]>,
    shape_color: Option<[u8; 4]>,
    text_color: Option<[u8; 4]>,
    pub picked: Option<[u8; 4]>,
    pub inset: f32,
    pub gaussian: bool,
    pub block: u32,
    pub sigma: f32,
    pub mosaic_alpha: f32,
    pub blur_alpha: f32,
    pub marquee: Marquee,
    pub mask_op: MaskOp,
    pub mask_brush: Brush,
    pub show_shape_controls: bool,
    pub merged: bool,
}
impl Default for Options {
    fn default() -> Self {
        let color = [234, 65, 67, 255];
        Self {
            pen: Brush::round(12.),
            eraser: Brush::round(36.),
            erase: Some(EraseTarget::Annotations),
            effect_brush: Brush::round(96.),
            region: None,
            font: TextObject {
                color,
                ..Default::default()
            },
            color,
            kind: ShapeKind::Rectangle,
            shapes: [ShapeStyle {
                width: 5.,
                fill: false,
                opacity: 1.,
            }; 6],
            pen_color: None,
            shape_color: None,
            text_color: None,
            picked: None,
            inset: 12.,
            gaussian: false,
            block: 20,
            sigma: 8.,
            mosaic_alpha: 1.,
            blur_alpha: 1.,
            marquee: Marquee::Rectangle,
            mask_op: MaskOp::Replace,
            mask_brush: Brush::round(48.),
            show_shape_controls: true,
            merged: true,
        }
    }
}
impl Options {
    pub fn filter(&self) -> Filter {
        if self.gaussian {
            Filter::Gaussian {
                sigma_px: self.sigma,
            }
        } else {
            Filter::Mosaic {
                block_px: self.block,
            }
        }
    }
    // 形状子工具各自记忆线宽、透明度与填充，切到边框时不改箭头参数。
    pub fn shape(&self) -> ShapeStyle {
        self.shapes[self.kind as usize]
    }
    pub fn shape_mut(&mut self) -> &mut ShapeStyle {
        &mut self.shapes[self.kind as usize]
    }
    // 独立吸管的结果交给下一个用色工具；Alt 临时取色则直接留在当前工具里。
    pub fn switch_color(&mut self, from: Tool, to: Tool) {
        match from {
            Tool::Pen => self.pen_color = Some(self.color),
            Tool::Shape => self.shape_color = Some(self.color),
            Tool::Text => self.text_color = Some(self.color),
            _ => {}
        }
        let remembered = match to {
            Tool::Pen => self.pen_color,
            Tool::Shape => self.shape_color,
            Tool::Text => self.text_color,
            _ => return,
        };
        self.color = self.picked.take().or(remembered).unwrap_or(self.color);
        self.font.color = self.color;
    }
    pub fn effect_opacity(&self) -> f32 {
        if self.gaussian {
            self.blur_alpha
        } else {
            self.mosaic_alpha
        }
    }
}
pub(super) fn shape_name(k: ShapeKind) -> &'static str {
    match k {
        ShapeKind::Line => tr("直线"),
        ShapeKind::Arrow => tr("箭头"),
        ShapeKind::Rectangle => tr("矩形"),
        ShapeKind::Ellipse => tr("椭圆"),
        ShapeKind::Cover => tr("实色遮挡"),
        ShapeKind::InnerBorder => tr("内边框"),
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Param {
    Diameter,
    Hardness,
    Alpha,
    Width,
    Inset,
    Block,
    Sigma,
    Size,
    Leading,
    Weight,
    Level,
    Angle,
    TextAngle,
    Hue,
    Opacity,
    Brightness,
    Contrast,
    Saturation,
    Temperature,
    Quality,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FieldKind {
    Number(Param),
    Ratio,
    Font,
    Rename(LayerId),
}
use Param::*;
impl Param {
    pub fn meta(self) -> (&'static str, &'static str, f32, f32, f32) {
        match self {
            Diameter => (tr("直径"), "px", 1., 512., 1.),
            Hardness => (tr("硬度"), "%", 0., 100., 1.),
            Alpha | Opacity => (tr("不透明度"), "%", 0., 100., 1.),
            Width => (tr("线宽"), "px", 0.1, 128., 0.1),
            Inset => (tr("内距"), "px", 0., 256., 1.),
            Block => (tr("块大小"), "px", 1., 256., 1.),
            Sigma => ("σ", "px", 0.1, 100., 0.1),
            Size => (tr("字号"), "px", 1., 256., 0.1),
            TextAngle => (tr("文字旋转"), "°", -180., 180., 0.1),
            Hue => (tr("色相"), "°", -180., 180., 1.),
            Leading => (tr("行距"), "%", 10., 400., 1.),
            Weight => (tr("字重"), "", 100., 900., 100.),
            Level => (tr("拉平"), "°", -45., 45., 0.1),
            Angle => (tr("旋转"), "°", -360., 360., 0.1),
            Brightness => (tr("亮度"), "", -100., 100., 1.),
            Contrast => (tr("对比度"), "", -100., 100., 1.),
            Saturation => (tr("饱和度"), "", -100., 100., 1.),
            Temperature => (tr("色温"), "", -100., 100., 1.),
            Quality => (tr("质量"), "", 1., 100., 1.),
        }
    }
    pub fn layer(self) -> bool {
        matches!(
            self,
            Opacity | Brightness | Contrast | Saturation | Hue | Temperature
        )
    }
    pub fn format(self, n: f32) -> String {
        if self.meta().4 < 1. {
            format!("{n:.1}")
        } else {
            format!("{n:.0}")
        }
    }
    pub fn value(self, e: &Editor) -> f32 {
        let o = &e.options;
        let l = e.current_layer();
        let c = e
            .crop
            .or_else(|| e.doc().map(|d| d.composition))
            .unwrap_or_default();
        let a = e.adjustment_value();
        match self {
            Diameter => e.brush().diameter_px,
            Hardness => e.brush().hardness * 100.,
            Alpha => {
                100. * match e.inspector_tool() {
                    Tool::Text => o.font.opacity,
                    Tool::Effect => o.effect_opacity(),
                    Tool::Shape => o.shape().opacity,
                    _ => e.brush().opacity,
                }
            }
            Width => o.shape().width,
            Inset => o.inset,
            Block => o.block as f32,
            Sigma => o.sigma,
            Size => o.font.size_px,
            TextAngle => o.font.rotation_deg as f32,
            Hue => a.hue_deg as f32,
            Leading => o.font.line_height * 100.,
            Weight => o.font.weight as f32,
            Level => c.straighten_deg as f32,
            Angle => c.rotation_deg as f32,
            Opacity => l.map_or(1., |l| l.opacity()) * 100.,
            Brightness => a.brightness as f32,
            Contrast => a.contrast as f32,
            Saturation => a.saturation as f32,
            Temperature => a.temperature as f32,
            Quality => e.quality as f32,
        }
    }
    pub(super) fn normalize(self, n: f32) -> f32 {
        let (_, _, min, max, step) = self.meta();
        // 滑轨覆盖常用范围；大图的精确输入可以超过滑轨长度。
        let max = if matches!(self, Diameter | Width | Inset | Block | Size) {
            65535.
        } else {
            max
        };
        ((n / step).round() * step).clamp(min, max)
    }
}
impl Editor {
    pub fn set_color(&mut self, mut color: [u8; 4]) {
        color[3] = 255;
        self.options.color = color;
        self.sampled = None;
        self.options.picked =
            (!matches!(self.inspector_tool(), Tool::Pen | Tool::Shape | Tool::Text))
                .then_some(color);
        self.options.font.color = color;
        if matches!(self.inspector_tool(), Tool::Text | Tool::Shape)
            && let Err(err) = self.update_object(true)
        {
            self.notice = diagnostics::reason(&err);
        }
    }
    pub(super) fn set_param(&mut self, p: Param, n: f32, done: bool) -> Result<()> {
        let n = p.normalize(n);
        if p.layer() {
            let mut d = self.base.clone().unwrap();
            if p != Opacity && n == 0. && Self::adjustment(&d).is_none() {
                self.tiles.cancel_slider();
                self.discard_draft();
                return Ok(());
            }
            if p == Opacity {
                let layer = d.current()?;
                ensure!(!layer.locked(), tr("图层已锁定"));
                d.set_opacity(layer.id(), n / 100.)?
            } else {
                let id = if let Some(l) = Self::adjustment(&d) {
                    l.id()
                } else {
                    d.add(tr("调色层"), LayerKind::Adjustment(Adjustment::default()))
                };
                d.select(id)?;
                let LayerKind::Adjustment(mut a) = *d.current()?.kind() else {
                    unreachable!()
                };
                let v = n as i16;
                match p {
                    Brightness => a.brightness = v,
                    Contrast => a.contrast = v,
                    Saturation => a.saturation = v,
                    Hue => a.hue_deg = v,
                    Temperature => a.temperature = v,
                    _ => {}
                }
                d.replace_object(id, LayerKind::Adjustment(a))?;
            }
            self.set_draft(d);
            if done {
                self.commit(self.draft.clone().unwrap())?;
                self.sync_object();
            }
            return Ok(());
        }
        let tool = self.inspector_tool();
        let o = &mut self.options;
        let b = if tool == Tool::Marquee {
            &mut o.mask_brush
        } else if tool == Tool::Eraser {
            &mut o.eraser
        } else if tool == Tool::Effect {
            &mut o.effect_brush
        } else {
            &mut o.pen
        };
        match p {
            Quality => {
                self.quality = n as u8;
                return Ok(());
            }
            Diameter => b.diameter_px = n,
            Hardness => b.hardness = n / 100.,
            Alpha => match tool {
                Tool::Text => o.font.opacity = n / 100.,
                Tool::Shape => o.shape_mut().opacity = n / 100.,
                Tool::Effect if o.gaussian => o.blur_alpha = n / 100.,
                Tool::Effect => o.mosaic_alpha = n / 100.,
                _ => b.opacity = n / 100.,
            },
            Size => o.font.size_px = n,
            TextAngle => o.font.rotation_deg = (n as f64 * 10.).round() / 10.,
            Leading => o.font.line_height = n / 100.,
            Weight => o.font.weight = n as u16,
            Width => o.shape_mut().width = n,
            Inset => o.inset = n,
            Block => o.block = n as u32,
            Sigma => o.sigma = n,
            Angle => return self.rotate(Some(n as f64), None),
            Level => {
                if let Some(mut c) = self.crop {
                    let before = c;
                    if c.straighten_deg == 0. && n != 0. {
                        c.auto_inscribe = self.trim_preference.unwrap_or(true);
                    }
                    c.straighten_deg = (n as f64 * 10.).round() / 10.;
                    return self.reorient(before, c);
                }
            }
            _ => {}
        }
        self.update_object(done)
    }
    pub(super) fn param_enabled(&self, p: Param) -> bool {
        if p == Quality {
            return !self.busy() && !self.original() && !self.locked();
        }
        self.editable()
            && self.gesture.is_none()
            && (!p.layer()
                || (!self.pending_edit() || self.slider == Some(p))
                    && (p != Opacity
                        || self
                            .doc()
                            .and_then(|d| d.current().ok())
                            .is_some_and(|l| !l.locked())))
    }
}
impl WorkspaceWindow {
    pub(super) fn param_change(&mut self, id: TabId, p: Param, n: f32, done: bool, cx: &mut Cx) {
        let e = &mut pic_mut(cx, id).editor;
        if !e.param_enabled(p) {
            return;
        }
        e.slider = (!done).then_some(p);
        let rev = e.revision;
        let result = e.set_param(p, n, done);
        if done && p == Quality && e.comparison.is_some() {
            self.compare_preview(id, true, cx);
        }
        finish(id, rev, result, cx);
    }
    pub(super) fn close_param(&mut self, id: TabId, cx: &mut Cx) {
        self.modal = Modal::None;
        pic_mut(cx, id).editor.field_kind = None;
        cx.notify();
    }
    pub(super) fn param_key(&mut self, id: TabId, key: &str, shift: bool, cx: &mut Cx) -> bool {
        if self.field.is_composing() {
            return false;
        }
        if key == "escape" {
            self.close_param(id, cx);
            return true;
        }
        let Some(kind) = pic(cx, id).editor.field_kind else {
            self.close_param(id, cx);
            return true;
        };
        let raw = self.field.value.trim();
        if let FieldKind::Number(p) = kind {
            let dir = match key {
                "up" => 1.,
                "down" => -1.,
                "enter" => 0.,
                _ => return false,
            };
            let Some(n) = raw.parse::<f32>().ok().filter(|n| n.is_finite()) else {
                self.notify(tr("请输入有效数值"), cx);
                return true;
            };
            let n = p.normalize(n + dir * p.meta().4 * if shift { 10. } else { 1. });
            if dir != 0. {
                self.field.set(&p.format(n));
                cx.notify();
                return true;
            }
            self.close_param(id, cx);
            self.param_change(id, p, n, true, cx);
            return true;
        }
        if key != "enter" {
            return false;
        }
        let rev = pic(cx, id).editor.revision;
        let result = match kind {
            FieldKind::Ratio => {
                let nums = raw.split_once([':', '：']).and_then(|(x, y)| {
                    Some((x.trim().parse::<f64>().ok()?, y.trim().parse::<f64>().ok()?))
                });
                let Some((x, y)) =
                    nums.filter(|(x, y)| x.is_finite() && y.is_finite() && *x > 0. && *y > 0.)
                else {
                    self.notify(tr("请输入比例，例如 5:4"), cx);
                    return true;
                };
                let e = &mut pic_mut(cx, id).editor;
                if let Some(c) = e.crop {
                    e.preview_crop(Composition {
                        aspect: CropAspect::Custom(x, y),
                        ..c
                    })
                } else {
                    Ok(())
                }
            }
            FieldKind::Rename(layer) if !raw.is_empty() => {
                pic_mut(cx, id).editor.change(|d| d.rename(layer, raw))
            }
            FieldKind::Font => {
                let q = font_index::key(raw);
                if let font_index::Index::Ready(list) = &app(cx).font_index
                    && let Some(item) = list.iter().find(|f| f.key.contains(&q))
                {
                    let name = item.name.clone();
                    let e = &mut pic_mut(cx, id).editor;
                    e.options.font.family = name;
                    e.update_object(true)
                } else {
                    return true;
                }
            }
            _ => return true,
        };
        if let Err(err) = result {
            self.notify(diagnostics::reason(&err), cx);
        } else {
            self.close_param(id, cx);
            finish(id, rev, Ok(()), cx);
        }
        true
    }
}
impl ui::Controls<'_, '_> {
    pub(super) fn number(&self, p: Param) -> Div {
        let Self { cx, t, e, id, .. } = *self;
        let (label, unit, min, max, _) = p.meta();
        let n = p.value(e);
        let enabled = e.param_enabled(p);
        let fraction = ((n - min) / (max - min)).clamp(0., 1.);
        let entity = cx.weak_entity();
        let active = e.slider == Some(p);
        let track = gpui::canvas(
            |b, w, _| w.insert_hitbox(b, gpui::HitboxBehavior::Normal),
            move |b, hit, w, _| {
                let x = b.left() + px(6.);
                let len = (b.size.width - px(12.)).max(px(1.));
                let y = b.center().y;
                let at = x + len * fraction;
                if p == Hue {
                    // 首尾都是青，中点是原色。分段在物理像素上微叠，避免分数 DPI 的细缝。
                    for i in 0..120 {
                        let f = i as f32 / 120.;
                        let c = gpui::hsla((f + 0.5) % 1., 0.82, 0.56, 1.);
                        w.paint_quad(gpui::fill(
                            Bounds::new(
                                point(x + len * f, y - px(3.)),
                                size(len / 120. + px(0.5), px(6.)),
                            ),
                            c,
                        ));
                    }
                    w.paint_quad(gpui::fill(
                        Bounds::centered_at(point(x + len * 0.5, y), size(px(1.5), px(13.))),
                        t.ink,
                    ));
                } else {
                    for (width, c) in [
                        (len, mix(t.surface, t.ink, 0.23)),
                        (len * fraction, t.accent),
                    ] {
                        w.paint_quad(
                            gpui::fill(Bounds::new(point(x, y - px(1.5)), size(width, px(3.))), c)
                                .corner_radii(px(2.)),
                        );
                    }
                }
                let r = if active { 6. } else { 5. };
                w.paint_quad(
                    gpui::fill(
                        Bounds::centered_at(point(at, y), size(px(2. * r), px(2. * r))),
                        t.accent,
                    )
                    .corner_radii(px(r))
                    .border_color(t.surface)
                    .border_widths(px(1.)),
                );
                if !enabled {
                    return;
                }
                let send = move |pos: Pixels, end: bool, w: &mut Window, cx: &mut App| {
                    let value = min + (max - min) * ((pos - x) / len).clamp(0., 1.);
                    let _ = entity.update(cx, |v, cx| v.slider_input(id, p, value, end, w, cx));
                    cx.stop_propagation();
                };
                let start = send.clone();
                w.on_mouse_event(move |ev: &MouseDownEvent, phase, w, cx| {
                    if phase.capture() && ev.button == MouseButton::Left && hit.id.is_hovered(w) {
                        w.capture_pointer(hit.id);
                        start(ev.position.x, false, w, cx);
                    }
                });
                let update = send.clone();
                w.on_mouse_event(move |ev: &gpui::MouseMoveEvent, phase, w, cx| {
                    if phase.capture()
                        && ev.pressed_button == Some(MouseButton::Left)
                        && pic(cx, id).editor.slider == Some(p)
                    {
                        update(ev.position.x, false, w, cx);
                    }
                });
                w.on_mouse_event(move |ev: &gpui::MouseUpEvent, phase, w, cx| {
                    if phase.capture()
                        && ev.button == MouseButton::Left
                        && pic(cx, id).editor.slider == Some(p)
                    {
                        send(ev.position.x, true, w, cx);
                    }
                });
            },
        )
        .size_full();
        let rail = div()
            .h(px(22.))
            .cursor_pointer()
            .child(track)
            .map(smoke_ui!(app(cx).isolated() && p == Brightness, |d| {
                d.relative().child(self.view.probe_exact(smoke::BRIGHTNESS))
            }));
        let value = self.field_button(
            FieldKind::Number(p),
            if p == Weight {
                let name = match n as u16 {
                    100 => tr("极细"),
                    200 => tr("纤细"),
                    300 => tr("细体"),
                    400 => tr("常规"),
                    500 => tr("中黑"),
                    600 => tr("半粗"),
                    700 => tr("粗体"),
                    800 => tr("特粗"),
                    _ => tr("超黑"),
                };
                format!("{n:.0} · {name}")
            } else {
                format!("{}{unit}", p.format(n))
            },
            if p == Weight {
                116.
            } else if unit.is_empty() {
                52.
            } else {
                66.
            },
            enabled,
        );
        let title = div()
            .flex_none()
            .whitespace_nowrap()
            .text_color(t.muted)
            .text_size(ui_size(12.))
            .child(label);
        let line = row().gap(px(4.)).flex_none();
        col()
            .flex_none()
            .w_full()
            .gap_0()
            .child(line.justify_between().child(title).child(value))
            .child(rail.w_full())
            .when(!enabled, |d| d.opacity(0.52))
    }
}
