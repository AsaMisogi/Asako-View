//! 仅普通单栏 Markdown 固定在底边。沉浸浮层、原生书和其他流式视图仍使用 flow_hud。
use super::*;
use asakoview_text::LineEnding;

impl WorkspaceWindow {
    pub(crate) fn fixed_markdown_status(&self, cx: &App) -> bool {
        self.split.is_none()
            && self.hud_visible(cx)
            && self.chrome.reader.bottom > 0.
            && self
                .nav
                .reading()
                .and_then(|id| tab(cx, id).text())
                .is_some_and(|s| s.file.borrow().writing_markdown())
    }

    pub(super) fn markdown_status(
        &self,
        id: TabId,
        s: &TextSession,
        width: f32,
        height: f32,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let f = s.file.borrow();
        let b = &f.buf;
        let t = theme(cx);
        let scale = prefs(cx).ui_font_scale;
        let mono: gpui::SharedString = mono_family(cx).into();
        let ui: gpui::SharedString = ui_family(cx).into();
        let bg = mix(t.surface, t.chrome, 0.70);
        let muted = theme::readable(t.muted, bg);
        let accent = theme::readable(t.accent, bg);
        let button_h = height - 4.;
        let row_index = b.line_of(s.flow.head);
        let col = b.counts(b.line_start(row_index).unwrap()..s.flow.head).0;
        let (total, han) = b.counts(0..b.text().len());
        let selection = s.flow.range();
        let full_count = if selection.is_empty() {
            trf!("{} 字符 · {} 汉字", total, han)
        } else {
            trf!("已选 {} · 共 {} 字符", b.counts(selection).0, total)
        };
        let short_count = trf!("{} 字符", total);
        let position = trf!("行 {} · 列 {}", row_index + 1, col + 1);
        let mixed = !f.format.mixed_endings.is_empty();
        let ending = if mixed {
            tr("混合")
        } else {
            f.format.line_ending.label()
        };
        let encoding = format!("{} · {} ▾", f.format.encoding.short_label(), ending);
        let zoom = format!("{:.0}% ▾", s.flow.zoom * 100.);
        let busy = f.saving || f.queued;
        let failed = f.save_failure.as_ref().filter(|_| !busy && f.is_dirty());
        let state = if busy {
            Some(tr("保存中…"))
        } else if failed.is_some() {
            Some(tr("保存失败 · 另存为"))
        } else if f.is_dirty() {
            Some(tr("未保存"))
        } else {
            None
        };

        // 用实际 UI/等宽字体测量四语标签。先保留定位和总数，再加失败操作、
        // 编码、倍率、扩展和细节。间距属于它所跟随的内容，绝不单独绘制分隔符。
        let measure = |label: &str, family: &gpui::SharedString| {
            let line = w.text_system().shape_line(
                label.to_owned().into(),
                px(12. * scale),
                &[run(family, label.len(), muted)],
                None,
            );
            f32::from(line.width).ceil() + 2.
        };
        let pad = if width < 360. * scale { 6. } else { 12. };
        let gap = 12. * scale;
        let mut remaining = width - 2. * pad - measure(&position, &mono);
        let mut reserve = |amount: f32| {
            let fits = remaining >= amount;
            if fits {
                remaining -= amount;
            }
            fits
        };
        let short = measure(&short_count, &ui);
        let count = reserve(short + gap);
        let save = state.is_some_and(|label| reserve(measure(label, &ui) + 14. + gap));
        let encoding_visible = reserve(measure(&encoding, &ui) + 18. * scale);
        let zoom_visible = reserve(measure(&zoom, &ui) + 18. * scale);
        let extension = self.status_slot(id, button_h, cx).filter(|_| reserve(98.));
        let detailed = count && reserve((measure(&full_count, &ui) - short).max(0.));
        let chip = |label: String, cmd, on, name: &'static str| {
            self.text_chip(label, cmd, on, cx)
                .h(px(button_h))
                .px(px(6. * scale))
                .rounded(px(5.))
                .role(gpui::Role::Button)
                .aria_label(name)
                .text_color(if on { accent } else { muted })
                .tooltip(move |_, cx| cx.new(|_| Tip::action(name)).into())
        };
        row()
            .w_full()
            .flex_none()
            .h(px(height))
            .px(px(pad))
            .whitespace_nowrap()
            .bg(bg)
            .border_t_1()
            .border_color(mix(bg, t.line, 0.8))
            .text_size(ui_size(12.))
            .text_color(muted)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|v, e, w, cx| v.bar_menu(e, w, cx)),
            )
            .when_some(state.filter(|_| save), |d, label| {
                let text = row()
                    .flex_none()
                    .gap(px(6.))
                    .mr(px(gap))
                    .h(px(button_h))
                    .child(div().size(px(6.)).rounded_full().bg(accent))
                    .child(label);
                if let Some(message) = failed {
                    let message = message.clone();
                    d.child(
                        text.id(("md-save-failure", id))
                            .role(gpui::Role::Button)
                            .aria_label(label)
                            .text_color(accent)
                            .cursor_pointer()
                            .hover(move |d| d.underline())
                            .tooltip(move |_, cx| cx.new(|_| Tip::text(message.clone())).into())
                            .on_click(cx.listener(move |this, _, w, cx| {
                                if this.nav.reading() == Some(id) {
                                    this.act(Cmd::SaveText(true), w, cx)
                                }
                            })),
                    )
                } else {
                    d.child(text)
                }
            })
            .child(div().font_family(mono).min_w_0().truncate().child(position))
            .when(count, |d| {
                d.child(div().flex_none().ml(px(gap)).child(if detailed {
                    full_count
                } else {
                    short_count
                }))
            })
            .child(div().flex_1())
            .when(encoding_visible, |d| {
                // 锚点必须与可点击范围完全重合，不能把相邻的倍率或间距包进来。
                let anchor = self.encoding_anchor.clone();
                d.child(
                    chip(
                        encoding,
                        Cmd::Encoding(EncodingMode::Convert),
                        matches!(self.modal, Modal::EncodingMenu(_)),
                        tr("编码与换行符…"),
                    )
                    .when(mixed || f.format.line_ending == LineEnding::Cr, |d| {
                        d.bg(t.soft).text_color(theme::readable(t.accent, t.soft))
                    })
                    .relative()
                    .child(
                        gpui::canvas(|_, _, _| (), move |b, _, _, _| anchor.set(b))
                            .absolute()
                            .inset_0(),
                    ),
                )
            })
            .when(zoom_visible, |d| {
                d.child(chip(
                    zoom,
                    Cmd::Presets,
                    self.modal == Modal::Presets,
                    tr("缩放倍率"),
                ))
            })
            .when_some(extension, |d, ext| d.child(ext.ml(px(4.))))
    }
}
