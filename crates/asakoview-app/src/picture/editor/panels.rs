//! 顶部只放会话操作与当前工具属性；窄窗让参数行横向滚动，确认和取消始终可达。
//! 颜色、字号、图标与普通阅读器共用主题令牌，不把图片颜色写到全局 UI 偏好。
use super::*;
use Param::*;
use gpui::{SharedString, Stateful};
use ui::Controls;
impl Tool {
    fn info(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Move => ("moveobject", tr("移动"), "V"),
            Self::Marquee => ("marquee", tr("框选"), "M"),
            Self::Crop => ("cropframe", tr("裁剪与拉平"), "C"),
            Self::Pen => ("ink", tr("画笔"), "B"),
            Self::Eraser => ("eraser", tr("橡皮擦"), "E"),
            Self::Shape => ("shapebox", tr("形状"), "U"),
            Self::Text => ("typetool", tr("文字"), "T"),
            Self::Effect => ("sampling", tr("区域效果"), "G"),
            Self::Picker => ("dropper", tr("吸管"), "I"),
        }
    }
}
impl Controls<'_, '_> {
    fn selected(&self, a: Action) -> bool {
        let e = self.e;
        let o = &e.options;
        match a {
            Action::Tool(v) => e.tool == v,
            Action::Format(v) => e.format == v,
            Action::Lossless => e.lossless,
            Action::Queue(cmd) => cmd.selected(e),
            Action::Page(p) => p == e.panel,
            Action::Compare => e.original(),
            Action::Nearest => e.nearest,
            Action::Kind(k) => o.kind == k,
            Action::Fill => o.shape().fill,
            Action::Whole(v) => o.whole == v,
            Action::Ellipse(v) => o.ellipse == v,
            Action::Gaussian(v) => o.gaussian == v,
            Action::Merged(v) => o.merged == v,
            Action::Dial => e.dial_open,
            Action::Align(v) => o.font.align == v,
            Action::Inscribe => e.crop.is_some_and(|c| c.auto_inscribe),
            Action::Ratio(v) => e.crop.is_some_and(|c| c.aspect == v),
            Action::Ground(v) => e.doc().is_some_and(|d| d.composition.fill == v),
            _ => false,
        }
    }
    pub fn button(&self, label: &'static str, a: Action) -> Stateful<Div> {
        let Self { cx, t, e, id, .. } = *self;
        let selected = self.selected(a);
        let primary = matches!(
            a,
            Action::Apply | Action::Export | Action::Queue(queue::Command::Retry)
        );
        let enabled = e.enabled(a) && !matches!(self.view.modal, Modal::BatchName(_));
        let bg = if primary {
            t.accent
        } else if selected {
            t.soft
        } else {
            t.chrome
        };
        let ink = if primary {
            t.on_accent()
        } else if selected {
            t.accent
        } else {
            t.ink
        };
        row()
            .id(SharedString::from(format!("edit-{a:?}-{label}")))
            .flex_none()
            .h(px(29.))
            .px(px(9.))
            .gap_1()
            .rounded(px(6.))
            .justify_center()
            .text_size(ui_size(12.))
            .whitespace_nowrap()
            .bg(bg)
            .text_color(ink)
            .when(selected, |d| {
                d.border_1().border_color(mix(t.soft, t.accent, 0.38))
            })
            .when(!enabled, |d| d.opacity(0.45))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(move |s| s.bg(mix(bg, ink, 0.10)))
                    .active(move |s| s.bg(mix(bg, ink, 0.18)))
                    .on_click(cx.listener(move |v, _, w, cx| v.edit_action(id, a, w, cx)))
            })
            .when(!label.is_empty(), |d| d.child(label))
    }
    fn glyph(&self, name: &'static str, hint: &'static str, a: Action) -> Stateful<Div> {
        self.button("", a)
            .px_0()
            .size(px(30.))
            .when(!self.selected(a), |s| s.bg(gpui::transparent_black()))
            .child(icon(name, 17.))
            .tooltip(move |_, cx| cx.new(|_| Tip::action(hint)).into())
    }
    pub fn tools(&self, horizontal: bool) -> Div {
        let mut tools = if horizontal {
            row().gap_1().px_2().h(px(40.)).flex_none()
        } else {
            col().gap_1().items_center().py_2().w_full()
        };
        for tool in [
            Tool::Move,
            Tool::Marquee,
            Tool::Crop,
            Tool::Pen,
            Tool::Eraser,
            Tool::Shape,
            Tool::Text,
            Tool::Effect,
            Tool::Picker,
        ] {
            let (name, hint, key) = tool.info();
            if matches!(tool, Tool::Pen | Tool::Shape | Tool::Picker) {
                tools = tools.child(if horizontal {
                    line(self.t)
                } else {
                    div().w(px(24.)).my(px(3.)).h(px(1.)).bg(self.t.line)
                });
            }
            tools = tools.child(
                self.button("", Action::Tool(tool))
                    .px_0()
                    .size(px(if horizontal { 30. } else { 34. }))
                    .when(self.e.tool != tool, |d| d.bg(gpui::transparent_black()))
                    .child(icon(name, 19.))
                    .tooltip(move |_, cx| cx.new(|_| Tip::shortcut(hint, key)).into()),
            );
        }
        if !horizontal {
            tools = tools.child(div().mt_2().child(self.color(false)));
        }
        tools
    }
    fn color(&self, all: bool) -> Div {
        let Self { t, e, id, cx, .. } = *self;
        let [r, g, b, _] = e.options.color;
        let current = u32::from_be_bytes([0, r, g, b]);
        let palette = app(cx).config.brushes.picture_colors;
        let mut bar = row().flex_none().gap(px(2.));
        for (i, c) in palette.into_iter().enumerate() {
            let custom = i + 1 == palette.len();
            if !custom && !all {
                continue;
            }
            let c = if custom { current } else { c };
            bar = bar.child(
                row()
                    .id(("editor-swatch", i + usize::from(all) * 100))
                    .size(px(if all { 23. } else { 30. }))
                    .justify_center()
                    .rounded_full()
                    .border_1()
                    .border_color(if c == current { t.accent } else { t.line })
                    .child(overlays::brush::dot(
                        c,
                        custom,
                        if all { 17. } else { 23. },
                        t,
                    ))
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(format!("#{c:06X}"))).into())
                    .when(e.enabled(Action::Color(i)), |d| {
                        d.cursor_pointer()
                            .hover(move |s| s.bg(t.line))
                            .on_click(cx.listener(move |v, _, w, cx| {
                                if custom {
                                    v.open_brush(overlays::brush::Target::Picture(id), w, cx)
                                } else {
                                    v.select_picture_color(id, i, w, cx)
                                }
                            }))
                    }),
            );
        }
        bar
    }
    fn editing(&self, kind: FieldKind) -> bool {
        self.view.modal == Modal::PictureParam && self.e.field_kind == Some(kind)
    }
    pub fn field_button(&self, kind: FieldKind, value: String, width: f32, enabled: bool) -> Div {
        let Self {
            t, cx, id, view, ..
        } = *self;
        let active = self.editing(kind);
        let base = row()
            .flex_none()
            .h(px(27.))
            .w(px(width))
            .bg(t.elevated)
            .border_1()
            .border_color(if active { t.accent } else { t.line })
            .rounded(px(5.))
            .px(px(5.))
            .text_size(ui_size(12.))
            .text_color(t.ink)
            .whitespace_nowrap();
        if active {
            return base.child(view.editor(
                if kind == FieldKind::Font {
                    tr("搜索中文或英文字体名")
                } else {
                    ""
                },
                cx,
            ));
        }
        base.child(
            row()
                .id(SharedString::from(format!("edit-value-{kind:?}")))
                .w_full()
                .h_full()
                .justify_center()
                .child(div().truncate().child(value))
                .when(enabled, |d| {
                    d.cursor_text()
                        .hover(move |s| s.text_color(t.accent))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |v, _, w, cx| {
                                v.open_param(id, kind, w, cx);
                                cx.stop_propagation();
                            }),
                        )
                }),
        )
    }
    fn transforms(&self) -> Div {
        row()
            .flex_none()
            .gap(px(1.))
            .child(self.glyph("turn-left", tr("逆时针旋转"), Action::Rotate(false)))
            .child(self.glyph("rotate", tr("顺时针旋转"), Action::Rotate(true)))
            .child(self.glyph("mirror-x", tr("水平翻转"), Action::Flip(true)))
            .child(self.glyph("mirror-y", tr("垂直翻转"), Action::Flip(false)))
    }
    pub fn properties(&self) -> Div {
        let Self { e, t, .. } = *self;
        let o = &e.options;
        let mut bar = row()
            .gap(px(5.))
            .px_2()
            .h_full()
            .flex_none()
            .text_size(ui_size(12.));
        let num = |p| self.number(p, false);
        match e.tool {
            Tool::Move => {
                bar = bar.child(self.transforms()).child(line(t)).child(
                    div()
                        .text_color(t.muted)
                        .child(tr("拖动所选图层 · 空格拖动画布")),
                )
            }
            Tool::Pen | Tool::Eraser => {
                if e.tool == Tool::Eraser {
                    bar = bar
                        .child(self.button(tr("局部擦除"), Action::Whole(false)))
                        .child(self.button(tr("整笔删除"), Action::Whole(true)))
                        .child(line(t));
                }
                bar = bar.child(num(Diameter));
                if e.tool == Tool::Pen || !o.whole {
                    bar = bar.child(num(Hardness)).child(num(Alpha));
                }
                if e.tool == Tool::Pen {
                    bar = bar.child(line(t)).child(self.color(true));
                }
            }
            Tool::Text => {
                bar = bar
                    .child(self.field_button(FieldKind::Font, o.font.family.clone(), 154., true))
                    .child(num(Weight))
                    .child(num(Size))
                    .child(num(Leading));
                for (glyph, name, a) in [
                    ("alignleft", tr("左对齐"), Alignment::Left),
                    ("alignmiddle", tr("居中对齐"), Alignment::Center),
                    ("alignright", tr("右对齐"), Alignment::Right),
                ] {
                    bar = bar.child(self.glyph(glyph, name, Action::Align(a)));
                }
                bar = bar.child(self.color(false)).child(num(Alpha));
            }
            Tool::Shape => {
                for k in [
                    ShapeKind::Line,
                    ShapeKind::Arrow,
                    ShapeKind::Rectangle,
                    ShapeKind::Ellipse,
                    ShapeKind::Cover,
                    ShapeKind::InnerBorder,
                ] {
                    bar = bar.child(self.button(params::shape_name(k), Action::Kind(k)));
                }
                if matches!(o.kind, ShapeKind::Rectangle | ShapeKind::Ellipse) {
                    bar = bar.child(self.button(
                        if o.shape().fill {
                            tr("填充")
                        } else {
                            tr("描边")
                        },
                        Action::Fill,
                    ));
                }
                if o.kind != ShapeKind::Cover {
                    bar = bar.child(num(Width));
                }
                if o.kind == ShapeKind::InnerBorder {
                    bar = bar
                        .child(num(Inset))
                        .child(self.button(tr("整图边框"), Action::Border));
                }
                bar = bar.child(num(Alpha)).child(self.color(true));
            }
            Tool::Effect => {
                bar = bar
                    .child(self.button(tr("马赛克"), Action::Gaussian(false)))
                    .child(self.button(tr("高斯模糊"), Action::Gaussian(true)))
                    .child(num(if o.gaussian { Sigma } else { Block }))
                    .child(num(Alpha));
                if e.effect.is_none() {
                    bar = bar.child(
                        div()
                            .text_color(t.muted)
                            .child(tr("拖框或使用选区预览效果")),
                    );
                }
            }
            Tool::Picker => {
                bar = bar
                    .child(self.button(tr("合并可见层"), Action::Merged(true)))
                    .child(self.button(tr("原图"), Action::Merged(false)))
                    .child(line(t))
                    .child(self.color(true))
                    .child(tr("按住 Alt 临时取色"))
            }
            Tool::Crop => {
                for (label, r) in [
                    (tr("自由"), CropAspect::Free),
                    ("1:1", CropAspect::Square),
                    ("4:3", CropAspect::FourThree),
                    ("3:2", CropAspect::ThreeTwo),
                    ("16:9", CropAspect::SixteenNine),
                ] {
                    bar = bar.child(self.button(label, Action::Ratio(r)));
                }
                let ratio = if let Some(Composition {
                    aspect: CropAspect::Custom(x, y),
                    ..
                }) = e.crop
                {
                    format!("{x:.2}:{y:.2}")
                } else {
                    tr("自定义").into()
                };
                bar = bar
                    .child(self.field_button(FieldKind::Ratio, ratio, 80., true))
                    .child(self.glyph("swapaxes", tr("横竖互换"), Action::Swap))
                    .child(line(t))
                    .child(num(Level))
                    .child(self.button(tr("自动内切"), Action::Inscribe))
                    .child(self.glyph("free-rotate", tr("自由旋转"), Action::Dial))
                    .child(self.transforms());
            }
            Tool::Marquee => {
                bar = bar
                    .child(self.button(tr("矩形"), Action::Ellipse(false)))
                    .child(self.button(tr("椭圆"), Action::Ellipse(true)))
                    .child(line(t))
                    .child(self.button(tr("移动选区像素"), Action::Float))
                    .child(self.button(tr("复制当前层"), Action::Copy(Sample::Current)))
                    .child(self.button(tr("复制合并图"), Action::Copy(Sample::Merged)))
                    .child(self.button(tr("删除选区"), Action::Erase))
                    .child(self.button(tr("填充"), Action::Paint))
                    .child(self.color(false))
                    .child(self.button(tr("裁至选区"), Action::CropSelection))
                    .child(self.button(tr("取消选区"), Action::Clear).tooltip(|_, cx| {
                        cx.new(|_| Tip::shortcut(tr("取消选区"), "Ctrl+D")).into()
                    }));
            }
        }
        let text_active = e.typing();
        // 鼠标滚轮可沿属性栏横移；显式箭头也让没有触控板的窄窗用户发现隐藏参数。
        let scroll = e.properties_scroll.clone();
        let step = |next: bool| {
            let handle = scroll.clone();
            row()
                .id(("param-scroll", usize::from(next)))
                .h(px(28.))
                .w(px(20.))
                .flex_none()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .hover(move |s| s.bg(t.soft).text_color(t.accent))
                .child(icon(if next { "next" } else { "prev" }, 14.))
                .on_click(self.cx.listener(move |_, _, _, cx| {
                    let by = if next { -180. } else { 180. };
                    handle.set_offset(point(
                        (handle.offset().x + px(by)).clamp(-handle.max_offset().x, px(0.)),
                        px(0.),
                    ));
                    cx.notify();
                }))
        };
        let mut strip = row()
            .flex_none()
            .w_full()
            .h(px(43.))
            .gap_1()
            .px_2()
            .bg(t.surface)
            .border_b_1()
            .border_color(t.line)
            .child(icon(e.tool.info().0, 16.).text_color(t.accent))
            .when(scroll.max_offset().x > px(0.), |d| d.child(step(false)))
            .child(
                row()
                    .id(("tool-options", e.tool as usize))
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_x_scroll()
                    .track_scroll(&scroll)
                    .child(bar),
            )
            .when(scroll.max_offset().x > px(0.), |d| d.child(step(true)));
        if e.text.is_some() || e.crop.is_some() || e.floating.is_some() || e.effect.is_some() {
            strip = strip
                .child(self.glyph("close", tr("取消|Esc"), Action::Abort))
                .child(
                    self.button(tr("应用"), Action::Apply)
                        .child(icon("check", 15.))
                        .tooltip(move |_, cx| {
                            cx.new(|_| {
                                Tip::shortcut(
                                    tr("应用"),
                                    if text_active { "Ctrl+Enter" } else { "Enter" },
                                )
                            })
                            .into()
                        }),
                );
        }
        strip
    }

    fn adjustments(&self) -> Div {
        let selected = self
            .e
            .doc()
            .and_then(|d| d.current().ok())
            .is_some_and(|l| matches!(l.kind(), LayerKind::Adjustment(_)));
        if !selected {
            return col()
                .gap_2()
                .child(self.button(tr("新建调色层"), Action::New(true)));
        }
        let mut body = col().gap_2();
        for p in [Brightness, Contrast, Saturation, Temperature] {
            body = body.child(self.number(p, true));
        }
        body.child(self.button(tr("重置"), Action::Reset))
    }
    pub fn layers(&self) -> Div {
        let Self { e, t, id, cx, .. } = *self;
        let mut body = col().p_3().gap(px(8.)).text_size(ui_size(12.));
        let Some(doc) = e.doc() else { return body };
        body = body.child(self.number(Opacity, true));
        let mut actions = row()
            .w_full()
            .justify_between()
            .pb_2()
            .border_b_1()
            .border_color(t.line);
        for (glyph, hint, a) in [
            ("plus", tr("新建绘制层"), Action::New(false)),
            ("adjustments", tr("新建调色层"), Action::New(true)),
            ("copy", tr("复制图层"), Action::Duplicate),
            ("up", tr("上移图层"), Action::Order(true)),
            ("down", tr("下移图层"), Action::Order(false)),
            ("delete", tr("删除图层"), Action::Delete),
        ] {
            actions = actions.child(self.glyph(glyph, hint, a));
        }
        body = body.child(actions);
        for l in doc.layers().iter().rev() {
            let layer = l.id();
            let chosen = Some(layer) == doc.selected();
            let glyph = match l.kind() {
                LayerKind::Background => "picture",
                LayerKind::Paint => "ink",
                LayerKind::Text(_) => "typetool",
                LayerKind::Effect(_) => "sampling",
                LayerKind::Adjustment(_) => "adjustments",
                LayerKind::Shape(_) => "shapebox",
                LayerKind::Bitmap(_) => "layers",
            };
            let name = l.name().to_string();
            let mut r = row()
                .flex_none()
                .h(px(40.))
                .gap(px(4.))
                .rounded(px(6.))
                .when(chosen, |d| d.bg(t.soft))
                .child(self.glyph(
                    if l.visible() { "eye" } else { "eye-off" },
                    tr("切换显隐"),
                    Action::Visible(layer),
                ))
                .child(icon(glyph, 16.).text_color(if chosen { t.accent } else { t.muted }));
            let field = FieldKind::Rename(layer);
            if self.editing(field) {
                r = r.child(self.field_button(field, name, 106., true));
            } else {
                r = r.child(
                    row()
                        .id(("select-layer", layer.0 as usize))
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .pl_1()
                        .cursor_pointer()
                        .when(chosen, |d| {
                            d.text_color(t.accent).font_weight(FontWeight::SEMIBOLD)
                        })
                        .child(div().truncate().child(name.clone()))
                        .tooltip(move |_, cx| cx.new(|_| Tip::text(name.clone())).into())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |v, ev: &MouseDownEvent, w, cx| {
                                if ev.click_count == 2
                                    && pic(cx, id).editor.enabled(Action::Layer(layer))
                                {
                                    v.open_param(id, field, w, cx)
                                } else {
                                    v.edit_action(id, Action::Layer(layer), w, cx);
                                }
                            }),
                        ),
                );
            }
            body = body.child(r.child(self.glyph(
                if l.locked() { "padlock" } else { "unlocked" },
                if l.locked() {
                    tr("解锁图层")
                } else {
                    tr("锁定图层")
                },
                Action::Lock(layer),
            )));
        }
        if e.is_batch()
            && doc
                .current()
                .is_ok_and(|l| matches!(l.kind(), LayerKind::Adjustment(_)))
        {
            body = body.child(self.adjustments());
        }
        body
    }
    pub fn ground(&self) -> Div {
        col()
            .gap_1()
            .child(self.heading(tr("扩画底色")))
            .child(self.pair([
                (tr("透明"), Action::Ground(CanvasFill::Transparent)),
                (tr("白色"), Action::Ground(CanvasFill::White)),
                (tr("黑色"), Action::Ground(CanvasFill::Black)),
            ]))
            .child(row().gap_2().child(self.color(false)).child(self.button(
                tr("使用当前色"),
                Action::Ground(CanvasFill::Custom(self.e.options.color)),
            )))
    }
    fn sidebar(&self) -> Div {
        let Self { t, e, .. } = *self;
        let content = match e.panel {
            Panel::Layers => self.layers(),
            Panel::Adjust => col().p_3().child(self.adjustments()),
            Panel::Export => col()
                .p_3()
                .gap_3()
                .text_size(ui_size(12.))
                .child(self.output())
                .child(self.ground())
                .child(self.button(tr("导出副本"), Action::Export))
                .child(self.button(tr("另存为"), Action::SaveAs)),
        };
        col()
            .flex_none()
            .w(px((264. * prefs(self.cx).ui_font_scale).clamp(248., 330.)))
            .h_full()
            .bg(t.surface)
            .border_l_1()
            .border_color(t.line)
            .child(row().p_2().flex_none().child(self.pair([
                (tr("图层"), Action::Page(Panel::Layers)),
                (tr("调色"), Action::Page(Panel::Adjust)),
                (tr("导出"), Action::Page(Panel::Export)),
            ])))
            .child(
                div()
                    .id(("edit-sidebar", e.panel as usize))
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .child(content),
            )
    }
    pub fn status(&self) -> Div {
        let Self { t, e, cx, .. } = *self;
        let mut r = row()
            .h(px(36.))
            .flex_none()
            .gap_2()
            .px_2()
            .bg(t.surface)
            .border_t_1()
            .border_color(t.line)
            .text_size(ui_size(12.));
        if e.overview.is_some() {
            return r.child(div().text_color(t.muted).child(tr("正在准备编辑预览…")));
        }
        if let (Some(p), Some((w, h))) = (&e.preview, e.size()) {
            let (x, y) = p.full.dimensions();
            let info = format!("{x} × {y}  →  {w} × {h}");
            r = r.child(
                mono(cx)
                    .id("edit-dims")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(ui_size(12.))
                    .child(info.clone())
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(info.clone())).into()),
            );
            if let Some(n) = e.comparison.as_ref().and_then(|c| c.bytes) {
                r = r.child(
                    mono(cx)
                        .text_size(ui_size(12.))
                        .text_color(t.accent)
                        .child(format!("{:.2} KiB", n as f64 / 1024.)),
                );
            } else if self.view.chrome.pane_host.w > if e.is_batch() { 1170. } else { 860. } {
                r = r.child(div().text_color(t.muted).child(if e.tiles.ready {
                    tr("原像素就绪")
                } else {
                    tr("正在细化…")
                }));
            }
            r = r
                .child(
                    mono(cx)
                        .text_size(ui_size(12.))
                        .text_color(t.accent)
                        .child(format!("{:.1}%", 100. * e.stage.zoom)),
                )
                .child(self.button(tr("适应"), Action::Fit))
                .child(self.button("100%", Action::Actual))
                .child(self.glyph("sampling", tr("邻近（像素锐利）"), Action::Nearest));
        }
        r
    }
    fn popover(&self) -> Div {
        let Self {
            e, cx, t, id, view, ..
        } = *self;
        if self.editing(FieldKind::Font) {
            let mut list = col()
                .id("picture-fonts")
                .max_h(px(324.))
                .overflow_y_scroll()
                .p_2();
            if let font_index::Index::Ready(fonts) = &app(cx).font_index {
                let q = font_index::key(&view.field.value);
                let mut found = false;
                for (i, f) in fonts.iter().enumerate().filter(|(_, f)| f.key.contains(&q)) {
                    found = true;
                    let name = f.name.clone();
                    list = list.child(
                        row()
                            .id(("font-item", i))
                            .flex_none()
                            .h(px(31.))
                            .rounded_md()
                            .px_2()
                            .cursor_pointer()
                            .hover(move |s| s.bg(t.soft).text_color(t.accent))
                            .child(div().truncate().child(f.label.clone()))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                let e = &mut pic_mut(cx, id).editor;
                                e.options.font.family = name.clone();
                                let rev = e.revision;
                                let result = e.style_text();
                                v.close_param(id, cx);
                                finish(id, rev, result, cx);
                            })),
                    );
                }
                if !found {
                    list = list.child(tr("没有找到匹配的字体，试试中文名或英文名。"));
                }
            } else {
                list = list.child(tr("正在读取本机字体…"));
            }
            return panel(t)
                .absolute()
                .top(px(90.))
                .left(px(38.))
                .w(px(346.))
                .child(list);
        }
        if e.dial_open {
            let angle = Angle.value(e);
            let center =
                self.field_button(FieldKind::Number(Angle), format!("{angle:.1}°"), 88., true);
            return panel(t)
                .absolute()
                .top(px(92.))
                .right(px(
                    if e.collapsed || e.is_batch() || view.chrome.pane_host.w < 540. {
                        12.
                    } else {
                        280.
                    },
                ))
                .items_center()
                .p_3()
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .child(tr("自由旋转"))
                        .child(self.glyph("close", tr("关闭"), Action::Dial)),
                )
                .child(rotate_dial::dial(
                    angle,
                    e.dial.clone(),
                    center,
                    move |v, a, cx| {
                        if pic(cx, id).editor.crop.is_some() {
                            v.param_change(id, Angle, a % 360., true, cx);
                        }
                    },
                    cx,
                ))
                .child(
                    div()
                        .text_size(ui_size(12.))
                        .text_color(t.muted)
                        .child(tr("方向键 ±0.1° · Shift 吸附 15°")),
                );
        }
        div().absolute()
    }
    pub fn notice(&self) -> Div {
        let Self { t, e, .. } = *self;
        let n = e.skipped;
        if n > 0 || !e.notice.is_empty() {
            return div()
                .flex_none()
                .px_3()
                .py_1()
                .text_size(ui_size(12.))
                .bg(t.soft)
                .text_color(t.ink)
                .child(if n > 0 && e.notice.is_empty() {
                    trf!(
                        "{} 项贴图、粘贴或像素移动仅用于当前图片，不会复制到其他图片。",
                        n
                    )
                } else {
                    e.notice.clone()
                });
        }
        div()
    }
}

impl WorkspaceWindow {
    pub(super) fn open_param(&mut self, id: TabId, kind: FieldKind, w: &mut Window, cx: &mut Cx) {
        let e = &mut pic_mut(cx, id).editor;
        let value = match kind {
            FieldKind::Number(p) => p.format(p.value(e)),
            FieldKind::Font => String::new(),
            FieldKind::Ratio => match e.crop.map(|c| c.aspect) {
                Some(CropAspect::Custom(x, y)) => format!("{x}:{y}"),
                _ => "5:4".into(),
            },
            FieldKind::Rename(layer) => e
                .doc()
                .and_then(|d| d.layer(layer).ok())
                .map_or(String::new(), |l| l.name().into()),
        };
        e.field_kind = Some(kind);
        self.modal = Modal::PictureParam;
        self.field.set(&value);
        if kind == FieldKind::Font {
            font_index::load(cx);
        }
        w.focus(&self.focus, cx);
        cx.notify();
    }
    pub(crate) fn picture_editor(&mut self, id: TabId, w: &mut Window, cx: &mut Cx) -> Div {
        self.prepare_text(id, w, cx);
        let e = &pic(cx, id).editor;
        let t = theme(cx);
        let c = Controls {
            id,
            t,
            cx,
            e,
            view: self,
            typing: matches!(self.modal, Modal::BatchName(_)) || e.pending_edit(),
        };
        let mut root = col()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .bg(t.canvas)
            .text_color(t.ink)
            .text_size(ui_size(13.))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu));
        if let Some(b) = &e.batch {
            return root.child(c.batch_editor(self, b, w)).child(c.popover());
        }
        let width = self.chrome.pane_host.w;
        let compact = width / prefs(cx).ui_font_scale < 960.;
        let mut top = row()
            .flex_none()
            .h(px(47.))
            .w_full()
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(t.line)
            .bg(t.surface)
            .child(if compact {
                c.glyph("prev", tr("返回看图"), Action::Back)
            } else {
                c.button(tr("返回看图"), Action::Back)
            })
            .child(line(t));
        // 用户定制的工作区保留原工具树及溢出菜单；未定制时直接呈现编辑工作流。
        let custom = prefs(cx)
            .workbench
            .surfaces
            .contains_key(&config::workbench::Surface::EditorToolbar);
        if custom {
            let room = (width - if compact { 316. } else { 530. }).max(160.);
            top = top.child(self.workbench_tools(room, cx).w(px(room)).border_b_0());
        } else {
            top = top
                .child(c.glyph("editundo", tr("撤销|Ctrl+Z"), Action::Undo))
                .child(c.glyph("editredo", tr("重做|Ctrl+Y"), Action::Redo));
        }
        top = top
            .child(c.glyph("free-rotate", tr("自由旋转"), Action::Dial))
            .child(if compact {
                c.glyph("compareedit", tr("对比原图"), Action::Compare)
            } else {
                c.button(
                    if e.original() {
                        tr("返回编辑")
                    } else {
                        tr("对比原图")
                    },
                    Action::Compare,
                )
            })
            .child(div().flex_1().min_w_0());
        if let Some(p) = &e.progress {
            top = top.child(trf!("导出中  {} / {}", p.done, p.total));
        } else {
            top = top
                .child(if compact {
                    c.glyph("layers", tr("批量编辑…"), Action::ChooseBatch)
                } else {
                    c.button(tr("批量编辑…"), Action::ChooseBatch)
                })
                .child(self.external_image_button(id, compact, cx));
            if !custom {
                top =
                    top.child(c.button(tr("导出副本"), Action::Export).tooltip(|_, cx| {
                        cx.new(|_| Tip::shortcut(tr("导出副本"), "Ctrl+S")).into()
                    }));
            }
        }
        root = root.child(top.child(c.glyph("side", tr("切换侧栏"), Action::Collapse)));
        if e.base.is_none() && e.overview.is_none() {
            return root.child(row().flex_1().p_4().justify_center().child(if e.rendering {
                tr("正在准备编辑预览…").to_owned()
            } else {
                e.notice.clone()
            }));
        }
        let rail = col()
            .id("editor-tools")
            .h_full()
            .flex_none()
            .w(px(49.))
            .bg(t.surface)
            .border_r_1()
            .border_color(t.line)
            .overflow_y_scroll()
            .child(c.tools(false));
        let center = col()
            .h_full()
            .min_w_0()
            .flex_1()
            .child(self.edit_stage(id, cx))
            .child(c.notice())
            .child(c.status());
        root.child(c.properties())
            .child(
                row()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .child(rail)
                    .child(center)
                    .when(!e.collapsed, |r| r.child(c.sidebar())),
            )
            .child(c.popover())
    }
}
