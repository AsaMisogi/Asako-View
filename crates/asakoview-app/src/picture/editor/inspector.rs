//! 工具和对象共用一份纵向属性页。每个参数只在一个位置注册滑块事件。
use super::*;
use Param::*;
use ui::Controls;

impl Controls<'_, '_> {
    fn section(&self, title: &'static str) -> Div {
        row()
            .w_full()
            .mt(px(5.))
            .gap_2()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(self.t.muted)
            .child(title)
            .child(div().flex_1().h(px(1.)).bg(self.t.line))
    }
    fn transforms(&self) -> Div {
        let mut buttons = row().w_full().gap_1();
        for (icon, hint, a) in [
            ("turn-left", tr("逆时针旋转"), Action::Rotate(false)),
            ("rotate", tr("顺时针旋转"), Action::Rotate(true)),
            ("mirror-x", tr("水平翻转"), Action::Flip(true)),
            ("mirror-y", tr("垂直翻转"), Action::Flip(false)),
        ] {
            buttons = buttons.child(
                self.glyph(icon, hint, a)
                    .bg(self.t.chrome)
                    .flex_1()
                    .h(px(34.)),
            );
        }
        col()
            .gap_2()
            .child(self.section(tr("旋转与翻转")))
            .child(buttons)
            .child(
                self.button("", Action::Dial)
                    .h(px(34.))
                    .child(icon("free-rotate", 17.).text_color(self.t.accent))
                    .child(tr("自由旋转")),
            )
    }
    fn crop_options(&self) -> Div {
        let custom = if let Some(Composition {
            aspect: CropAspect::Custom(x, y),
            ..
        }) = self.e.crop
        {
            format!("{x:.2}:{y:.2}")
        } else {
            tr("自定义").into()
        };
        let t = self.t;
        let on = self.selected(Action::Inscribe);
        col()
            .gap_2()
            .child(
                row()
                    .justify_between()
                    .child(self.heading(tr("裁剪比例")))
                    .child(self.glyph("swapaxes", tr("横竖互换"), Action::Swap)),
            )
            .child(self.pair([
                (tr("自由"), Action::Ratio(CropAspect::Free)),
                ("1:1", Action::Ratio(CropAspect::Square)),
                ("4:3", Action::Ratio(CropAspect::FourThree)),
            ]))
            .child(
                row()
                    .gap(px(5.))
                    .w_full()
                    .child(
                        self.button("3:2", Action::Ratio(CropAspect::ThreeTwo))
                            .flex_1(),
                    )
                    .child(
                        self.button("16:9", Action::Ratio(CropAspect::SixteenNine))
                            .flex_1(),
                    )
                    .child(self.field_button(FieldKind::Ratio, custom, 78., true)),
            )
            .child(self.section(tr("地平线")))
            .child(self.number(Level))
            .child(
                self.button("", Action::Inscribe)
                    .border_0()
                    .bg(t.surface)
                    .px_0()
                    .justify_between()
                    .text_color(t.ink)
                    .child(tr("自动内切去黑边"))
                    .child(
                        row()
                            .w(px(34.))
                            .h(px(19.))
                            .px(px(3.))
                            .rounded_full()
                            .bg(if on {
                                t.accent
                            } else {
                                mix(t.surface, t.ink, 0.3)
                            })
                            .when(on, |d| d.justify_end())
                            .child(div().size(px(13.)).rounded_full().bg(if on {
                                t.on_accent()
                            } else {
                                t.surface
                            })),
                    ),
            )
            .child(self.transforms())
    }
    fn text_options(&self) -> Div {
        let mut alignment = row().gap_1();
        for (name, hint, a) in [
            ("alignleft", tr("左对齐"), Alignment::Left),
            ("alignmiddle", tr("居中对齐"), Alignment::Center),
            ("alignright", tr("右对齐"), Alignment::Right),
        ] {
            let glyph = self
                .glyph(name, hint, Action::Align(a))
                .flex_1()
                .when(self.e.options.font.align != a, |d| d.bg(self.t.chrome));
            alignment = alignment.child(glyph);
        }
        col()
            .relative()
            .gap_2()
            .child(self.heading(tr("字体")))
            .child(self.field_button(
                FieldKind::Font,
                self.e.options.font.family.clone(),
                244.,
                true,
            ))
            .child(self.number(Weight))
            .child(self.pair([
                (tr("细体"), Action::Weight(300)),
                (tr("常规"), Action::Weight(400)),
                (tr("中黑"), Action::Weight(500)),
                (tr("粗体"), Action::Weight(700)),
            ]))
            .child(self.number(Size))
            .child(self.number(Leading))
            .child(alignment)
            .child(self.section(tr("颜色")))
            .child(self.color(true))
            .child(self.number(Alpha))
            .when(self.editing(FieldKind::Font), |d| {
                d.child(self.font_list().top(px(58.)))
            })
    }
    fn shape_options(&self) -> Div {
        use ShapeKind::*;
        let shape = |k| (params::shape_name(k), Action::Kind(k));
        let kind = self.e.options.kind;
        col()
            .gap_2()
            .when(self.e.tool == Tool::Shape, |d| {
                d.child(self.pair([shape(Line), shape(Arrow), shape(Rectangle)]))
                    .child(self.pair([shape(Ellipse), shape(Cover), shape(InnerBorder)]))
            })
            .when(matches!(kind, Rectangle | Ellipse), |d| {
                d.child(self.section(tr("样式"))).child(self.pair([
                    (tr("描边"), Action::Fill(false)),
                    (tr("填充"), Action::Fill(true)),
                ]))
            })
            .when(kind != Cover && !self.e.options.shape().fill, |d| {
                d.child(self.number(Width))
            })
            .when(kind == InnerBorder, |d| {
                d.child(self.number(Inset))
                    .child(self.button(tr("整图边框"), Action::Border))
            })
            .child(self.section(tr("颜色")))
            .child(self.color(true))
            .child(self.number(Alpha))
    }
    fn effect_options(&self) -> Div {
        let o = &self.e.options;
        col()
            .gap_2()
            .child(self.pair([
                (tr("马赛克"), Action::Gaussian(false)),
                (tr("高斯模糊"), Action::Gaussian(true)),
            ]))
            .when(self.e.tool == Tool::Effect, |d| {
                d.child(self.section(tr("绘制方式")))
                    .child(self.pair([
                        (tr("画笔涂抹"), Action::Region(None)),
                        (tr("矩形区域"), Action::Region(Some(false))),
                        (tr("椭圆区域"), Action::Region(Some(true))),
                    ]))
                    .when(o.region.is_none(), |d| {
                        d.child(self.number(Diameter)).child(self.number(Hardness))
                    })
            })
            .child(self.number(if o.gaussian { Sigma } else { Block }))
            .child(self.number(Alpha))
    }
    fn tool_options(&self, tool: Tool) -> Div {
        let Self { e, t, .. } = *self;
        let body = col().gap_2();
        let move_tip = tr(
            "点击对象选中，拖动外框内侧移动。方向键微移 1 px，按住 Shift 移动 10 px。拖动空白处平移画布。",
        );
        match tool {
            Tool::Crop => self.crop_options(),
            Tool::Move => body
                .when(e.object_rect().is_some(), |d| d.child(self.number(Opacity)))
                .child(self.transforms())
                .child(self.section(tr("操作提示")))
                .child(
                    div()
                        .text_color(t.muted)
                        .line_height(px(21.))
                        .child(move_tip),
                ),
            Tool::Pen | Tool::Eraser => body
                .when(tool == Tool::Eraser, |d| {
                    d.child(self.button(
                        tr("擦除标注"),
                        Action::Eraser(Some(EraseTarget::Annotations)),
                    ))
                    .child(self.pair([
                        (
                            tr("擦当前层"),
                            Action::Eraser(Some(EraseTarget::CurrentLayer)),
                        ),
                        (tr("整笔删除"), Action::Eraser(None)),
                    ]))
                })
                .child(self.number(Diameter))
                .when(tool == Tool::Pen || e.options.erase.is_some(), |d| {
                    d.child(self.number(Hardness)).child(self.number(Alpha))
                })
                .when(tool == Tool::Pen, |d| {
                    d.child(self.section(tr("颜色"))).child(self.color(true))
                }),
            Tool::Text => self.text_options(),
            Tool::Shape => self.shape_options(),
            Tool::Effect => self.effect_options(),
            Tool::Picker => {
                let c = e.foreground();
                body.child(self.pair([
                    (tr("合并可见层"), Action::Merged(true)),
                    (tr("原图"), Action::Merged(false)),
                ]))
                .child(
                    div()
                        .w_full()
                        .h(px(114.))
                        .bg(rgb(c))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(t.line),
                )
                .child(mono(self.cx).child(format!("#{c:06X}")))
                .child(self.section(tr("颜色")))
                .child(self.color(true))
            }
            Tool::Marquee => body
                .child(self.pair([
                    (tr("矩形"), Action::Ellipse(false)),
                    (tr("椭圆"), Action::Ellipse(true)),
                ]))
                .child(self.section(tr("选区操作")))
                .child(self.pair([
                    (tr("移动选区像素"), Action::Float),
                    (tr("删除选区"), Action::Erase),
                ]))
                .child(self.pair([
                    (tr("复制当前层"), Action::Copy(Sample::Current)),
                    (tr("复制合并图"), Action::Copy(Sample::Merged)),
                ]))
                .child(self.pair([
                    (tr("填充"), Action::Paint),
                    (tr("裁至选区"), Action::CropSelection),
                ]))
                .child(
                    self.button(tr("取消选区"), Action::Clear)
                        .child(div().text_color(t.muted).child("Ctrl+D")),
                )
                .child(self.section(tr("颜色")))
                .child(self.color(true)),
            Tool::Adjust => body
                .child(self.number(Brightness))
                .child(self.number(Contrast))
                .child(self.number(Saturation))
                .child(self.number(Temperature))
                .child(self.button(tr("重置"), Action::Reset)),
        }
    }
    pub(super) fn inspector(&self) -> Div {
        let tool = self.e.inspector_tool();
        let (glyph, name, _) = tool.info();
        col()
            .px(px(15.))
            .pb_3()
            .pt_1()
            .gap_2()
            .text_size(ui_size(12.))
            .child(
                row()
                    .gap_2()
                    .h(px(32.))
                    .text_size(ui_size(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(icon(glyph, 17.).text_color(self.t.accent))
                    .child(name),
            )
            .child(self.tool_options(tool))
    }
}
