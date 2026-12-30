//! 单张与批量共用右侧检查器。工具只负责选择，参数、图层和输出始终纵向排布。
use super::*;
use crate::anim::IconId;
use Param::*;
use gpui::{SharedString, Stateful};
use ui::Controls;

impl Tool {
    pub(super) fn info(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Move => ("moveobject", tr("选择"), "V"),
            Self::Crop => ("cropframe", tr("裁剪"), "C"),
            Self::Pen => ("ink", tr("画笔"), "B"),
            Self::Eraser => ("eraser", tr("橡皮"), "E"),
            Self::Text => ("typetool", tr("文字"), "T"),
            Self::Shape => ("shapebox", tr("形状"), "U"),
            Self::Effect => ("mosaic", tr("打码"), "G"),
            Self::Marquee => ("marquee", tr("框选"), "M"),
            Self::Adjust => ("adjustments", tr("调色"), "A"),
            Self::Picker => ("dropper", tr("吸管"), "I"),
        }
    }
    fn hint(self) -> &'static str {
        match self {
            Self::Move => tr("点选对象，拖动手柄缩放，双击文字编辑"),
            Self::Crop => tr("拖动边角裁剪，Enter 应用，Esc 取消"),
            Self::Pen => tr("拖动画笔绘制，按住 Alt 取色"),
            Self::Eraser => tr("单击或拖动擦除，Ctrl+Z 撤销"),
            Self::Text => tr("点击输入，拖动上方抓手移动，Ctrl+Enter 完成"),
            Self::Shape => tr("拖动绘制，按住 Shift 约束方向或比例"),
            Self::Effect => tr("拖动打码，用橡皮恢复细节"),
            Self::Marquee => tr("拖动框选，Ctrl+D 取消选区"),
            Self::Adjust => tr("拖动滑块调色，自动创建或复用调色层"),
            Self::Picker => tr("按住 Alt 临时取色"),
        }
    }
}
impl Controls<'_, '_> {
    pub(super) fn selected(&self, a: Action) -> bool {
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
            Action::Fill(v) => o.shape().fill == v,
            Action::Eraser(v) => o.erase == v,
            Action::Region(v) => o.region == v,
            Action::Weight(v) => o.font.weight == v,
            Action::Marquee(v) => o.marquee == v,
            Action::Mask(v) => o.mask_op == v,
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
            .when(!label.is_empty(), |d| {
                d.child(div().min_w_0().truncate().child(label))
            })
    }
    pub(super) fn glyph(&self, name: &'static str, hint: &'static str, a: Action) -> Stateful<Div> {
        let key = IconId(
            "edit",
            name,
            match a {
                Action::Lock(id) | Action::Visible(id) => id.0 as usize,
                _ => 0,
            },
        );
        let active = self.selected(a);
        let b = self
            .button("", a)
            .px_0()
            .size(px(30.))
            .when(!active, |s| s.bg(gpui::transparent_black()))
            .child(self.view.glyph(
                key,
                17.,
                active,
                if active { self.t.accent } else { self.t.ink },
                self.cx,
            ))
            .tooltip(move |_, cx| cx.new(|_| Tip::action(hint)).into());
        self.view.icon_events(b, key, self.cx)
    }
    pub fn tools(&self, horizontal: bool) -> Div {
        let Self { view, t, e, cx, .. } = *self;
        let mut tools = if horizontal {
            row()
                .w_full()
                .h(px(54.))
                .gap(px(2.))
                .px_1()
                .bg(t.surface)
                .flex_none()
                .border_b_1()
                .border_color(t.line)
        } else {
            col().gap(px(3.)).items_center().py_2().w_full()
        };
        for tool in [
            Tool::Move,
            Tool::Crop,
            Tool::Pen,
            Tool::Eraser,
            Tool::Text,
            Tool::Shape,
            Tool::Effect,
            Tool::Marquee,
            Tool::Adjust,
            Tool::Picker,
        ] {
            let (name, label, key) = tool.info();
            let on = e.tool == tool;
            let glyph = IconId("editor-tools", name, 0);
            let pose = view.ui.icons.borrow_mut().pose(glyph, on);
            let ink = if on {
                t.accent
            } else {
                mix(t.ink, t.accent, pose.hover)
            };
            let button = self
                .button("", Action::Tool(tool))
                .relative()
                .flex_col()
                .border_0()
                .px_0()
                .h(px(48.))
                .gap(px(2.))
                .rounded(px(9.))
                .when(horizontal, |d| d.flex_1().min_w_0())
                .when(!horizontal, |d| d.w(px(54.)))
                .bg(if on { t.soft } else { rgba(0) })
                .text_color(ink)
                .text_size(ui_size(11.))
                .line_height(px(15.))
                .child(icons::paint(
                    name,
                    19.,
                    pose,
                    false,
                    ink,
                    t.accent,
                    rgb(e.foreground()),
                ))
                .child(div().max_w_full().truncate().child(label))
                .when(on, |d| {
                    d.font_weight(FontWeight::SEMIBOLD).child(
                        div()
                            .absolute()
                            .rounded_full()
                            .bg(t.accent)
                            .when(horizontal, |v| v.bottom_0().w(px(22.)).h(px(3.)))
                            .when(!horizontal, |v| v.left(px(-6.)).w(px(3.)).h(px(26.))),
                    )
                })
                .tooltip(move |_, cx| cx.new(|_| Tip::shortcut(label, key)).into());
            tools = tools.child(view.icon_events(button, glyph, cx));
        }
        tools
    }
    pub(super) fn color(&self, all: bool) -> Div {
        let Self { t, e, id, cx, .. } = *self;
        let current = e.foreground();
        let palette = app(cx).config.brushes.picture_colors;
        let mut bar = row()
            .flex_none()
            .justify_between()
            .when(all, |s| s.w_full());
        if all {
            for (i, c) in palette.into_iter().enumerate() {
                bar = bar.child(
                    row()
                        .id(("editor-swatch", i))
                        .size(px(25.))
                        .justify_center()
                        .rounded_full()
                        .border_1()
                        .border_color(if c == current { t.accent } else { rgba(0) })
                        .child(overlays::brush::dot(c, false, 19., t))
                        .tooltip(move |_, cx| cx.new(|_| Tip::text(format!("#{c:06X}"))).into())
                        .when(e.enabled(Action::Color(i)), |d| {
                            d.cursor_pointer().hover(move |s| s.bg(t.line)).on_click(
                                cx.listener(move |v, _, w, cx| {
                                    v.select_picture_color(id, i, w, cx)
                                }),
                            )
                        }),
                );
            }
        }
        bar.child(
            row()
                .id(if all {
                    "editor-custom"
                } else {
                    "editor-foreground"
                })
                .size(px(if all { 25. } else { 36. }))
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(if all { t.line } else { t.muted })
                .child(overlays::brush::dot(
                    current,
                    true,
                    if all { 20. } else { 28. },
                    t,
                ))
                .tooltip(move |_, cx| {
                    cx.new(|_| Tip::text(format!("{}  #{current:06X}", tr("自定义"))))
                        .into()
                })
                .when(e.enabled(Action::Color(0)), |d| {
                    d.cursor_pointer()
                        .hover(move |s| s.bg(t.soft).border_color(t.accent))
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.open_brush(overlays::brush::Target::Picture(id), w, cx)
                        }))
                }),
        )
    }
    pub(super) fn editing(&self, kind: FieldKind) -> bool {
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
    pub fn layers(&self) -> Div {
        let Self { e, t, id, cx, .. } = *self;
        let mut body = col()
            .h_full()
            .min_h_0()
            .p_3()
            .gap(px(8.))
            .text_size(ui_size(12.));
        let Some(doc) = e.doc() else { return body };
        body = body.child(self.number(Opacity));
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
        // 列表只创建视口行。重命名状态由 LayerId 和窗口 Field 持有，滚出后再滚回仍是同一输入框。
        let list = gpui::uniform_list(
            ("editor-layers", id),
            doc.layers().len(),
            cx.processor(move |view, range: std::ops::Range<usize>, _, cx| {
                let e = &pic(cx, id).editor;
                let c = Controls {
                    id,
                    t,
                    e,
                    cx,
                    view,
                    typing: e.pending_edit(),
                };
                range
                    .filter_map(|i| {
                        let doc = e.doc()?;
                        let l = doc.layers().get(doc.layers().len().checked_sub(i + 1)?)?;
                        Some(c.layer_row(l, doc))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .min_h_0()
        .w_full();
        body.child(list)
    }
    fn layer_row(&self, l: &Layer, doc: &EditDocument) -> Div {
        let Self { t, id, cx, .. } = *self;
        let layer = l.id();
        let chosen = Some(layer) == doc.selected();
        let glyph = match l.kind() {
            LayerKind::Background => "picture",
            LayerKind::Paint => "ink",
            LayerKind::Text(_) => "typetool",
            LayerKind::Effect(_) => "mosaic",
            LayerKind::Adjustment(_) => "adjustments",
            LayerKind::Shape(_) => "shapebox",
            LayerKind::Bitmap(_) => "layers",
        };
        let name = l.name().to_string();
        let mut r = row()
            .flex_none()
            .h(px(44.))
            .bg(t.chrome)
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
        div().h(px(50.)).w_full().child(r.child(self.glyph(
            if l.locked() { "padlock" } else { "unlocked" },
            if l.locked() {
                tr("解锁图层")
            } else {
                tr("锁定图层")
            },
            Action::Lock(layer),
        )))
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
    pub(super) fn font_list(&self) -> Div {
        let Self {
            cx, t, id, view, ..
        } = *self;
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
                            let result = e.update_object(true);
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
        panel(t).absolute().left_0().w_full().child(list)
    }
    fn document_bar(&self) -> Div {
        let Self {
            cx, t, e, view, id, ..
        } = *self;
        let width = view.chrome.pane_host.w / prefs(cx).ui_font_scale;
        let compact = width < 990.;
        let path = e.preview.as_ref().map_or(&pic(cx, id).path, |p| &p.path);
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let mut left = row()
            .flex_1()
            .min_w_0()
            .gap(px(6.))
            .child(if compact {
                self.glyph("prev", tr("返回看图"), Action::Back)
            } else {
                self.button("", Action::Back)
                    .bg(t.surface)
                    .child(icon("prev", 14.))
                    .child(tr("返回看图"))
            })
            .child(line(t));
        let custom = prefs(cx)
            .workbench
            .surfaces
            .contains_key(&config::workbench::Surface::EditorToolbar);
        if custom {
            let room = (width * 0.45 - 146.).max(50.);
            left = left.child(view.workbench_tools(room, cx).w(px(room)).border_b_0());
        }
        left = left.child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(name),
        );
        if !compact && let Some(p) = &e.preview {
            let (w, h) = p.full.dimensions();
            left = left.child(
                div()
                    .flex_none()
                    .text_size(ui_size(12.))
                    .text_color(t.muted)
                    .child(format!("{w} × {h}")),
            );
        }
        let middle = row()
            .gap_1()
            .flex_none()
            .child(self.glyph("editundo", tr("撤销|Ctrl+Z"), Action::Undo))
            .child(self.glyph("editredo", tr("重做|Ctrl+Y"), Action::Redo))
            .child(line(t))
            .child(if compact {
                self.glyph("compareedit", tr("对比原图"), Action::Compare)
            } else {
                self.button("", Action::Compare)
                    .when(!e.original(), |d| d.bg(t.surface))
                    .child(icon("compareedit", 16.))
                    .child(if e.original() {
                        tr("返回编辑")
                    } else {
                        tr("对比原图")
                    })
            });
        let mut right = row().flex_1().justify_end().gap(px(6.));
        if let Some(p) = &e.progress {
            right = right.child(trf!("导出中  {} / {}", p.done, p.total));
        } else {
            right = right
                .child(if compact {
                    self.glyph("layers", tr("批量编辑…"), Action::ChooseBatch)
                } else {
                    self.button("", Action::ChooseBatch)
                        .bg(t.surface)
                        .child(icon("layers", 16.))
                        .child(tr("批量编辑"))
                })
                .child(view.external_image_button(id, compact, cx).bg(t.surface))
                .child(
                    self.button("", Action::Export)
                        .px_3()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(icon("save", 15.).text_color(t.on_accent()))
                        .when(width >= 530., |d| d.child(tr("导出副本")))
                        .tooltip(|_, cx| {
                            cx.new(|_| Tip::shortcut(tr("导出副本"), "Ctrl+S")).into()
                        }),
                );
        }
        row()
            .flex_none()
            .w_full()
            .h(px(42.))
            .px_2()
            .gap_2()
            .border_b_1()
            .border_color(t.line)
            .bg(t.surface)
            .child(left)
            .child(middle)
            .child(
                right
                    .when(!custom, |r| r.child(view.fullscreen_button(cx)))
                    .child(self.glyph("side", tr("切换侧栏"), Action::Collapse)),
            )
    }
    pub(super) fn sidebar(&self) -> Div {
        let Self { e, t, view, .. } = *self;
        let sample = e.show_sample() && (e.tool != Tool::Picker || e.panel != Panel::Properties);
        let panel = if sample { Panel::Properties } else { e.panel };
        let count = e.doc().map_or(0, |d| d.layers().len());
        let mut tabs = row()
            .h(px(35.))
            .w_full()
            .p(px(3.))
            .gap(px(2.))
            .bg(t.chrome)
            .rounded(px(10.))
            .flex_none();
        for (p, label) in [
            (Panel::Properties, tr("属性").into()),
            (Panel::Layers, format!("{} ({count})", tr("图层"))),
            (
                Panel::Export,
                if e.is_batch() {
                    tr("输出")
                } else {
                    tr("导出")
                }
                .into(),
            ),
        ] {
            let active = p == panel;
            tabs = tabs.child(
                self.button("", Action::Page(p))
                    .flex_1()
                    .min_w_0()
                    .px(px(2.))
                    .border_0()
                    .bg(if active { t.elevated } else { rgba(0) })
                    .text_color(if active { t.accent } else { t.muted })
                    .when(active, |d| d.shadow_sm().font_weight(FontWeight::SEMIBOLD))
                    .child(div().truncate().child(label))
                    .map(smoke_ui!(
                        app(self.cx).isolated() && e.is_batch() && p == Panel::Export,
                        |d| { d.relative().child(view.probe_exact(smoke::BATCH_OUTPUT)) }
                    )),
            );
        }
        let content = match panel {
            Panel::Properties => self.inspector(),
            Panel::Layers => self.layers(),
            Panel::Export => {
                if let Some(b) = &e.batch {
                    self.settings(view, b)
                } else {
                    col()
                        .p_3()
                        .gap_3()
                        .text_size(ui_size(12.))
                        .child(self.output())
                        .child(self.ground())
                        .child(self.button(tr("导出副本"), Action::Export).h(px(36.)))
                        .child(self.button(tr("另存为"), Action::SaveAs).h(px(34.)))
                }
            }
        };
        col()
            .flex_none()
            .w(px(276.))
            .h_full()
            .bg(t.surface)
            .border_l_1()
            .border_color(t.line)
            .child(div().p_3().flex_none().child(tabs))
            .child(
                div()
                    .id(("edit-inspector", panel as usize))
                    .min_h_0()
                    .flex_1()
                    .when(!sample && panel != Panel::Layers, |d| {
                        d.overflow_y_scroll().track_scroll(&e.inspector_scroll)
                    })
                    .child(content),
            )
    }
    pub(super) fn canvas(&self) -> Div {
        let Self {
            e, t, view, cx, id, ..
        } = *self;
        let stage = col()
            .relative()
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(view.edit_stage(id, cx));
        let label = if e.crop.is_some() {
            tr("应用裁剪")
        } else if e.typing() {
            tr("完成文字")
        } else if e.floating.is_some() {
            tr("确认放置")
        } else if e.effect.is_some() {
            tr("应用效果")
        } else {
            return stage;
        };
        let shortcut = if e.typing() { "Ctrl+Enter" } else { "Enter" };
        stage.child(
            row()
                .absolute()
                .bottom(px(14.))
                .w_full()
                .justify_center()
                .child(
                    row()
                        .occlude()
                        .rounded_full()
                        .shadow_lg()
                        .p(px(5.))
                        .gap_1()
                        .bg(gpui::Rgba {
                            a: 0.95,
                            ..t.elevated
                        })
                        .border_1()
                        .border_color(t.line)
                        .child(
                            self.button("", Action::Apply)
                                .rounded_full()
                                .px_3()
                                .h(px(32.))
                                .child(icon("check", 16.).text_color(t.on_accent()))
                                .child(label)
                                .tooltip(move |_, cx| {
                                    cx.new(|_| Tip::shortcut(label, shortcut)).into()
                                }),
                        )
                        .child(
                            self.button("", Action::Abort)
                                .rounded_full()
                                .px_3()
                                .h(px(32.))
                                .bg(gpui::transparent_black())
                                .child(icon("close", 14.))
                                .child(tr("取消"))
                                .tooltip(|_, cx| {
                                    cx.new(|_| Tip::shortcut(tr("取消"), "Esc")).into()
                                }),
                        ),
                ),
        )
    }
    pub fn status(&self) -> Div {
        let Self { e, t, cx, view, .. } = *self;
        let mut bar = row()
            .flex_none()
            .w_full()
            .h(px(32.))
            .px_3()
            .gap_2()
            .text_size(ui_size(12.))
            .border_t_1()
            .border_color(t.line)
            .bg(t.surface);
        let (Some(p), Some((w, h))) = (&e.preview, e.size()) else {
            return bar.child(tr("正在准备编辑预览…"));
        };
        let (x, y) = p.full.dimensions();
        let available = view.chrome.pane_host.w
            - if e.is_batch() {
                if e.collapsed { 245. } else { 530. }
            } else {
                0.
            };
        if available > 440. {
            bar = bar.child(
                mono(cx)
                    .flex_none()
                    .text_size(ui_size(12.))
                    .child(format!("{x} × {y}  →  {w} × {h}")),
            );
        }
        if let Some(bytes) = e.comparison.as_ref().and_then(|c| c.bytes) {
            bar = bar.child(
                div()
                    .text_color(t.accent)
                    .child(format!("{:.2} KiB", bytes as f64 / 1024.)),
            );
        } else if available > 630. {
            bar =
                bar.child(line(t))
                    .child(div().size(px(6.)).rounded_full().bg(
                        if e.tiles.ready && e.motion.is_none() {
                            t.accent
                        } else {
                            t.muted
                        },
                    ))
                    .child(div().text_color(t.muted).child(
                        if e.tiles.ready && e.motion.is_none() {
                            tr("原像素就绪")
                        } else {
                            tr("正在细化…")
                        },
                    ));
        }
        bar.child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_center()
                .text_color(t.muted)
                .child(e.tool.hint()),
        )
        .child(
            mono(cx)
                .text_color(t.accent)
                .text_size(ui_size(12.))
                .child(format!("{:.1}%", 100. * e.stage.zoom)),
        )
        .child(
            self.button(tr("适应"), Action::Fit)
                .bg(t.surface)
                .h(px(25.)),
        )
        .child(self.button("100%", Action::Actual).bg(t.surface).h(px(25.)))
        .child(
            self.glyph("sampling", tr("邻近（像素锐利）"), Action::Nearest)
                .h(px(25.))
                .when(available > 810., |d| d.w(px(88.)).child(tr("邻近锐利"))),
        )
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
    /// 和看图圆盘一样，必须相对于整扇窗口定位，而不是相对于画布。
    pub(crate) fn editor_dial(&self, id: TabId, w: &Window, cx: &Cx) -> Option<Div> {
        let e = &pic(cx, id).editor;
        if !e.dial_open {
            return None;
        }
        let c = Controls {
            id,
            t: theme(cx),
            cx,
            e,
            view: self,
            typing: false,
        };
        let angle = Angle.value(e);
        let center = c.field_button(FieldKind::Number(Angle), format!("{angle:.1}°"), 88., true);
        let anchor = point(
            w.viewport_size().width - px(142.),
            px(self.header(cx) + 50.),
        );
        Some(rotate_dial::floating_panel(
            e.dial.clone(),
            anchor,
            rotate_dial::DialContent {
                angle,
                center,
                footer: None,
            },
            move |v, a, cx| {
                if pic(cx, id).editor.crop.is_some() {
                    v.param_change(id, Angle, a % 360., true, cx);
                }
            },
            move |v, w, cx| v.edit_action(id, Action::Dial, w, cx),
            w,
            cx,
        ))
    }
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
        pic_mut(cx, id).editor.prepare_info();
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
        if self.app_fullscreen() {
            return root.child(c.canvas());
        }
        if let Some(b) = &e.batch {
            return root.child(c.batch_editor(self, b, w));
        }
        root = root.child(c.document_bar());
        if e.base.is_none() && e.overview.is_none() {
            return root.child(row().flex_1().p_4().justify_center().child(if e.rendering {
                tr("正在准备编辑预览…").to_owned()
            } else {
                e.notice.clone()
            }));
        }
        let rail = col()
            .h_full()
            .flex_none()
            .w(px(68.))
            .bg(t.surface)
            .border_r_1()
            .border_color(t.line)
            .child(
                div()
                    .id("editor-tools")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(c.tools(false)),
            )
            .child(
                row()
                    .h(px(60.))
                    .flex_none()
                    .border_t_1()
                    .border_color(t.line)
                    .justify_center()
                    .child(c.color(false)),
            );
        root.child(
            row()
                .flex_1()
                .w_full()
                .min_h_0()
                .child(rail)
                .child(
                    col()
                        .h_full()
                        .min_w_0()
                        .flex_1()
                        .child(c.canvas())
                        .child(c.notice()),
                )
                .when(!e.collapsed, |r| r.child(c.sidebar())),
        )
        .child(c.status())
    }
}
