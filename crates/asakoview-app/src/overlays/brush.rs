//! 画笔色板。颜色选择只在“应用”时写入全局配置；拖动期间只更新本窗草稿。
//! 文档手绘、高亮、图片编辑与 PDF 文字共用主题工作室的 HSV 控件和单行 HEX 输入。
use super::*;
use config::BrushColors;
use studio::{Hsv, hex, parse_hex};

#[derive(Clone, Copy)]
pub(crate) enum Palette {
    Annotation,
    Picture,
    Pdf,
}

impl Palette {
    fn colors(self, b: &BrushColors) -> &[u32] {
        match self {
            Self::Annotation => &b.annotation_colors,
            Self::Picture => &b.picture_colors,
            Self::Pdf => &b.pdf_colors,
        }
    }

    fn set(self, b: &mut BrushColors, index: usize, color: u32) {
        match self {
            Self::Annotation => b.annotation_colors[index] = color,
            Self::Picture => b.picture_colors[index] = color,
            Self::Pdf => b.pdf_colors[index] = color,
        }
    }
}

/// 设置只改色板；从工具打开时还应直接选中、应用该色。保存发起窗口的上下文，
/// 异步打开新文档后不能把上一个文档的文字样式或高亮落到新文档。
#[derive(Clone, Copy)]
pub(crate) enum Target {
    Settings(Palette, usize),
    Pen,
    Highlight,
    Flow(flow_notes::Target),
    Picture(TabId),
    Pdf(bool),
}
impl Target {
    fn slot(self, colors: &BrushColors) -> (Palette, usize) {
        let palette = match self {
            Self::Settings(palette, i) => return (palette, i),
            Self::Pen | Self::Highlight | Self::Flow(_) => Palette::Annotation,
            Self::Picture(_) => Palette::Picture,
            Self::Pdf(_) => Palette::Pdf,
        };
        (palette, palette.colors(colors).len() - 1)
    }
}

pub(crate) struct Draft {
    target: Target,
    tab: Option<TabId>,
    hsv: Hsv,
    pub(crate) dragging: Option<bool>,
    pub(crate) previous: crate::input::Field,
}

/// 白色在浅色主题、黑色在深色主题都需可见；自定义槽的加号随其亮度反色。
pub(crate) fn dot(color: u32, custom: bool, size: f32, t: Theme) -> Div {
    row()
        .flex_none()
        .size(px(size))
        .justify_center()
        .rounded_full()
        .bg(rgb(color))
        .border_1()
        .border_color(t.line)
        .when(custom, |r| {
            r.child(icon("plus", size * 0.76).text_color(on_color(rgb(color))))
        })
}

impl WorkspaceWindow {
    pub(crate) fn open_brush(&mut self, target: Target, w: &mut Window, cx: &mut Cx) {
        if self.brush.is_some() || self.closing.is_some() || app(cx).blocked() {
            return;
        }
        if self.field.is_composing() {
            return self.notify(tr("请先确认输入法候选词"), cx);
        }
        let colors = &app(cx).config.brushes;
        let (palette, i) = target.slot(colors);
        let color = match target {
            Target::Picture(id) => tab(cx, id).picture().unwrap().editor.foreground(),
            _ => palette.colors(colors)[i],
        };
        self.brush = Some(Box::new(Draft {
            target,
            tab: self.nav.reading(),
            hsv: Hsv::from_rgb(color),
            dragging: None,
            previous: std::mem::take(&mut self.field),
        }));
        self.scroll_motion = None;
        self.field.set(&hex(color));
        w.focus(&self.focus, cx);
        w.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    pub(super) fn pick_brush(&mut self, hue: bool, x: f32, y: f32, start: bool, cx: &mut Cx) {
        let Some(d) = self.brush.as_mut() else { return };
        if self.field.is_composing() || self.closing.is_some() || app(cx).blocked() {
            return;
        }
        if start {
            d.dragging = Some(hue);
        }
        if d.dragging == Some(hue) {
            d.hsv.set(hue, x, y);
            self.field.set(&hex(d.hsv.rgb()));
            cx.notify();
        }
    }

    pub(crate) fn brush_input(&mut self) {
        if !self.field.is_composing()
            && let Some(d) = self.brush.as_mut()
            && let Some(color) = parse_hex(&self.field.value)
            && color != d.hsv.rgb()
        {
            d.hsv = Hsv::from_rgb(color);
        }
    }

    // 异步切签不能让旧色板关闭时把旧字段恢复到另一标签的备注里。
    pub(crate) fn cancel_flow_brush(&mut self) {
        if self
            .brush
            .as_ref()
            .is_some_and(|b| matches!(b.target, Target::Flow(_)))
        {
            self.field = self.brush.take().unwrap().previous;
        }
    }
    fn finish_brush(&mut self, apply: bool, w: &mut Window, cx: &mut Cx) {
        if self.field.is_composing() || self.closing.is_some() || app(cx).blocked() {
            return;
        }
        let color = parse_hex(&self.field.value);
        if apply && color.is_none() {
            return self.notify(tr("请输入六位色值，例如 #38704E"), cx);
        }
        let Some(d) = self.brush.take() else { return };
        self.field = d.previous;
        w.notify_text_input_changed(&self.focus);
        cx.notify();
        let Some(color) = color.filter(|_| apply && d.tab == self.nav.reading()) else {
            return;
        };
        if let Target::Flow(target) = d.target
            && !target.valid(self, cx)
        {
            return;
        }
        let config = &mut state(cx).config.brushes;
        let (palette, index) = d.target.slot(config);
        if palette.colors(config)[index] != color {
            palette.set(config, index, color);
            app(cx).save();
            cx.refresh_windows();
        }
        match d.target {
            Target::Settings(..) => {}
            Target::Pen => {
                self.pen_style.erasing = false;
                self.pen_style.slot = index;
            }
            Target::Picture(id) => self.select_picture_color(id, index, w, cx),
            Target::Pdf(fill) => self.set_pdf_color(color, fill, w, cx),
            Target::Flow(target) => self.act(
                Cmd::Flow(flow_notes::Action::Add(
                    target,
                    flow::Kind::Highlight,
                    color,
                )),
                w,
                cx,
            ),
            Target::Highlight => self.act(
                Cmd::Mark(annotations::Annotate::Highlight(
                    annotation::Color::from_rgb(color),
                )),
                w,
                cx,
            ),
        }
    }

    pub(crate) fn brush_key(&mut self, e: &gpui::KeyDownEvent, w: &mut Window, cx: &mut Cx) {
        if self.field.is_composing() {
            return;
        }
        let k = &e.keystroke;
        match k.key.as_str() {
            "escape" | "enter" => {
                if !e.is_held {
                    self.finish_brush(k.key == "enter", w, cx);
                }
                cx.stop_propagation();
            }
            key => self.edit_key(key, k.modifiers.control && !k.modifiers.alt, w, cx),
        }
    }

    pub(crate) fn brush_dialog(&self, w: &Window, cx: &Cx) -> Div {
        let d = self.brush.as_ref().unwrap();
        let t = theme(cx);
        let defaults = BrushColors::default();
        let (palette, i) = d.target.slot(&defaults);
        let values = palette.colors(&defaults);
        let default = values[i];
        let invalid = parse_hex(&self.field.value).is_none();
        let button = |label, primary| {
            let bg = if primary { t.accent } else { t.chrome };
            let ink = if primary { t.on_accent() } else { t.ink };
            row()
                .id(label)
                .h(px(31.))
                .px_2()
                .rounded_md()
                .cursor_pointer()
                .bg(bg)
                .text_color(ink)
                .justify_center()
                .hover(move |r| r.bg(mix(bg, ink, 0.09)))
                .active(move |r| r.bg(mix(bg, ink, 0.18)))
                .child(label)
        };
        let popup = panel(t)
            .p(px(16.))
            .gap(px(12.))
            .w(px(318. * prefs(cx).ui_font_scale.max(1.)).min(w.viewport_size().width - px(20.)))
            .child(
                row()
                    .gap_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(dot(d.hsv.rgb(), false, 22., t))
                    .child(if i + 1 == values.len() {
                        tr("自定义色")
                    } else {
                        tr("编辑预设颜色")
                    }),
            )
            .child(self.color_plane(false, d.hsv, cx))
            .child(self.color_plane(true, d.hsv, cx))
            .child(
                row()
                    .gap_2()
                    .child(mono(cx).text_color(t.muted).child("HEX"))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .rounded_md()
                            .border_1()
                            .border_color(if invalid { rgb(0xd24b55) } else { t.accent })
                            .px_2()
                            .h(px(32.))
                            .font_family(mono_family(cx))
                            .child(self.field_editor("#RRGGBB", &self.field, true, cx)),
                    )
                    .child(button(tr("恢复默认"), false).on_click(cx.listener(
                        move |v, _, w, cx| {
                            if !v.field.is_composing() {
                                v.field.set(&hex(default));
                                v.brush_input();
                                w.notify_text_input_changed(&v.focus);
                                cx.notify();
                            }
                        },
                    ))),
            )
            .child(
                row()
                    .gap_2()
                    .justify_end()
                    .child(
                        button(tr("取消"), false)
                            .px_4()
                            .on_click(cx.listener(|v, _, w, cx| v.finish_brush(false, w, cx))),
                    )
                    .child(
                        button(tr("应用"), true)
                            .px_4()
                            .on_click(cx.listener(|v, _, w, cx| v.finish_brush(true, w, cx))),
                    ),
            );
        row()
            .absolute()
            .inset_0()
            .justify_center()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(rgba(0x10141a59))
                    .id("brush-backdrop")
                    .on_click(cx.listener(|v, _, w, cx| v.finish_brush(false, w, cx))),
            )
            .child(popup)
    }

    pub(super) fn brush_settings(&self, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let colors = &app(cx).config.brushes;
        let mut card = section(t)
            .py_3()
            .gap(px(7.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr("画笔颜色（全局）")),
            )
            .child(caption(
                t,
                tr("点击色块调整颜色。只影响新画的笔迹和新标注。"),
            ));
        for (group, name) in [
            (Palette::Annotation, tr("手绘与高亮")),
            (Palette::Picture, tr("图片编辑")),
            (Palette::Pdf, tr("PDF 文字与填充")),
        ] {
            let values = group.colors(colors);
            let mut palette = row().gap(px(2.)).flex_none();
            for (i, &color) in values.iter().enumerate() {
                let custom = i + 1 == values.len();
                palette = palette.child(
                    row()
                        .size(px(30.))
                        .justify_center()
                        .rounded_full()
                        .child(dot(color, custom, 21., t))
                        .id((name, i))
                        .when(live, |b| {
                            b.cursor_pointer()
                                .hover(move |s| s.bg(t.soft))
                                .tooltip(move |_, cx| {
                                    cx.new(|_| {
                                        Tip::text(if custom {
                                            format!("{} · {}", tr("自定义色"), hex(color))
                                        } else {
                                            hex(color)
                                        })
                                    })
                                    .into()
                                })
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.open_brush(Target::Settings(group, i), w, cx)
                                }))
                        }),
                );
            }
            card = card.child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap_1()
                    .child(name)
                    .child(palette),
            );
        }
        card
    }
}

/// 与设置输入测试共用一个隐藏真窗。键盘经过 GPUI 的 IME 路由；
/// 色面的按下、松开走真实热区，取消后必须恢复底下的输入框和选区。
#[cfg(all(test, windows))]
pub(crate) fn exercise(
    panel: &gpui::Entity<WorkspaceWindow>,
    w: &mut Window,
    cx: &mut App,
) -> anyhow::Result<()> {
    use anyhow::{Context as _, ensure};
    let original = app(cx).config.brushes;
    panel.update(cx, |v, cx| {
        v.act(Cmd::Reading, w, cx);
        v.field.set("旧草稿");
        v.open_brush(Target::Settings(Palette::Picture, 0), w, cx);
    });
    test_input::draw(w, cx);
    let anchor = panel
        .read(cx)
        .field
        .field_point(0)
        .context("色值输入框不可见")?;
    let p = point(w.viewport_size().width * 0.5, anchor.y - px(96.));
    test_input::hover(w, cx, p);
    test_input::click(w, cx, p);
    ensure!(panel.read(cx).field.value != hex(original.picture_colors[0]));
    ensure!(app(cx).config.brushes == original);
    test_input::shortcut(w, cx, "escape");
    ensure!(panel.read(cx).field.value == "旧草稿" && panel.read(cx).brush.is_none());
    ensure!(panel.read(cx).field.selected == (0.."旧草稿".len()));
    panel.update(cx, |v, cx| {
        v.open_brush(Target::Settings(Palette::Picture, 0), w, cx)
    });
    test_input::draw(w, cx);
    for k in ["0", "f", "a", "b", "c", "d"] {
        w.dispatch_keystroke(gpui::Keystroke::parse(k).unwrap(), cx);
    }
    ensure!(panel.read(cx).brush.as_ref().unwrap().hsv.rgb() == 0x0fabcd);
    test_input::shortcut(w, cx, "enter");
    ensure!(app(cx).config.brushes.picture_colors[0] == 0x0fabcd);
    ensure!(panel.read(cx).brush.is_none() && panel.read(cx).modal == Modal::Settings);
    panel.update(cx, |v, _| v.field = Default::default());
    state(cx).config.brushes = original;
    Ok(())
}
