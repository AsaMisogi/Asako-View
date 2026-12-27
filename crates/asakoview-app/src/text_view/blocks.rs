//! 容器和表格共用行内排版器。收起只影响本窗的呈现；命中搜索时临时穿透折叠。
use super::*;

impl Painter<'_> {
    pub(super) fn raw(&self, range: Range<usize>, width: f32) -> Div {
        let file = self.file();
        let text = file.buf.text().get(range.clone()).unwrap_or("");
        let mut start = range.start;
        let em = self.fmt.size;
        col()
            .flex_none()
            .children(text.trim_end_matches('\n').split('\n').map(|s| {
                let at = start;
                start += s.len() + 1;
                self.line(
                    s,
                    at,
                    vec![run(&self.fmt.mono, s.len(), self.fmt.t.ink)],
                    vec![],
                    LineStyle {
                        em,
                        width,
                        leading: if s.is_empty() { 1.06 } else { 1.7 },
                        wrap: true,
                        align: TextAlign::Left,
                    },
                )
            }))
    }
    fn opened(&self, b: &Block, initial: bool) -> bool {
        self.search(&b.source_range)
            || self.active(&b.source_range)
            || self
                .reading()
                .local(b.source_range.start)
                .open
                .unwrap_or(initial)
    }
    fn toggle(&self, b: &Block, open: bool, title: String) -> gpui::Stateful<Div> {
        let at = b.source_range.start;
        let start = self.reading().local(at).toggled;
        let still = self.fmt.still;
        let color = self.fmt.t.muted;
        self.button("disclose", at, "", move |s| {
            s.finish_inline();
            let local = s.reading.local.entry(at).or_default();
            local.open = Some(!open);
            local.toggled = Some(Instant::now());
        })
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |b, _, w, _| {
                    let progress = if still {
                        1.
                    } else {
                        start.map_or(1., |t| (t.elapsed().as_secs_f32() / 0.14).min(1.))
                    };
                    if progress < 1. {
                        w.request_animation_frame();
                    }
                    let k = anim::ease_out_cubic(progress);
                    let angle = if open { k } else { 1. - k } * std::f32::consts::FRAC_PI_2;
                    let (sin, cos) = angle.sin_cos();
                    let p = |x: f32, y: f32| {
                        b.center() + point(px(x * cos - y * sin), px(x * sin + y * cos))
                    };
                    let mut path = gpui::PathBuilder::stroke(px(1.65));
                    path.move_to(p(-2., -4.));
                    path.line_to(p(2., 0.));
                    path.line_to(p(-2., 4.));
                    if let Ok(arrow) = path.build() {
                        w.paint_path(arrow, color);
                    }
                },
            )
            .size(px(14.))
            .flex_none(),
        )
        .gap_2()
        .flex_1()
        .justify_start()
        .h(px((self.fmt.size * 1.7).max(30.)))
        .min_w_0()
        .text_size(px(self.fmt.size * 0.91))
        .font_weight(FontWeight::SEMIBOLD)
        .child(div().truncate().child(title))
    }
    pub(super) fn disclosure(
        &self,
        b: &Block,
        title: String,
        initial: bool,
        width: f32,
        content: impl FnOnce() -> Div,
    ) -> Div {
        let t = self.fmt.t;
        let open = self.opened(b, initial);
        let properties = matches!(b.kind, BlockKind::Frontmatter { .. });
        col()
            .w(px(width))
            .px(px(11.))
            .py(px(if properties { 3. } else { 6. }))
            .gap_2()
            .rounded(px(if properties && !open { 18. } else { 11. }))
            .bg(mix(
                t.surface,
                t.chrome,
                if properties { 0.38 } else { 0.72 },
            ))
            .border_1()
            .border_color(t.line)
            .child(
                row().w_full().child(
                    self.toggle(b, open, title)
                        .when(properties, |d| {
                            d.text_size(ui_size(13.)).text_color(t.muted)
                        })
                        .when(!properties, |d| d.text_color(t.ink)),
                ),
            )
            .when(open, |d| d.child(content()))
    }
    pub(super) fn quote(
        &self,
        b: &Block,
        callout: Option<&md::Callout>,
        blocks: &[Block],
        width: f32,
        file: &TextFile,
    ) -> Div {
        let t = self.fmt.t;
        let mut color = t.muted;
        let mut card = col()
            .gap(px(self.fmt.size * 0.36))
            .px(px(15.))
            .py(px(11.))
            .rounded(px(11.))
            .border_l(px(3.));
        let mut open = true;
        if let Some(c) = callout {
            // 语义色取自当前主题的语法色板。图标并列显示，不依赖分辨颜色。
            let (tone, glyph, label) = match c.kind {
                md::CalloutKind::Tip => (asakoview_text::TokenKind::String, "star", tr("提示")),
                md::CalloutKind::Important => {
                    (asakoview_text::TokenKind::Number, "pin", tr("重要"))
                }
                md::CalloutKind::Warning => {
                    (asakoview_text::TokenKind::Type, "highlight", tr("注意"))
                }
                md::CalloutKind::Caution => {
                    (asakoview_text::TokenKind::Keyword, "padlock", tr("警告"))
                }
                md::CalloutKind::Note => (asakoview_text::TokenKind::Key, "note", tr("笔记")),
            };
            color = mix(syntax_theme::pigment(t, tone), t.ink, 0.24);
            open = self.opened(b, c.initially_open.unwrap_or(true));
            let title = if c.title.is_empty() {
                label.into()
            } else {
                c.title.clone()
            };
            card = card.child(
                row()
                    .gap_1()
                    .pb(px(3.))
                    .when(open, |d| {
                        d.border_b_1().border_color(mix(t.surface, color, 0.16))
                    })
                    .child(icon(glyph, 17.).text_color(color))
                    .child(self.toggle(b, open, title).text_color(color)),
            );
        }
        card.bg(mix(
            t.surface,
            color,
            if callout.is_some() { 0.085 } else { 0.05 },
        ))
        .border_color(color)
        .when(open, |d| {
            d.children(blocks.iter().map(|b| self.block(b, width - 33., file)))
        })
    }
    pub(super) fn definition(
        &self,
        b: &Block,
        label: &str,
        blocks: &[Block],
        width: f32,
        file: &TextFile,
    ) -> Div {
        let t = self.fmt.t;
        let at = b.source_range.start;
        let note = file.preview.md.as_ref().and_then(|m| m.notes.get(label));
        let title = note
            .and_then(|n| n.number)
            .map_or_else(|| label.into(), |n| n.to_string());
        let mut header = row().gap_1().flex_wrap().child(
            div()
                .px_2()
                .rounded_md()
                .text_color(t.accent)
                .bg(t.soft)
                .child(title),
        );
        if let Some(n) = note.filter(|n| !n.references.is_empty()) {
            let last = self
                .reading()
                .back(n.definition.raw.start)
                .min(n.references.len() - 1);
            let dest = n.references[last].raw.start;
            header = header.child(
                self.button("note-return", at, "↩", move |s| s.jump_markdown(dest))
                    .text_size(px(17.))
                    .text_color(t.accent),
            );
            if n.references.len() > 1 {
                // 直接选第几处，默认回到刚点过的那一处；大量重复引用避免展开无界按钮阵列。
                let start = last.saturating_sub(3);
                for (i, p) in n.references.iter().enumerate().skip(start).take(8) {
                    let dest = p.raw.start;
                    header = header.child(
                        self.button("note-source", dest, (i + 1).to_string(), move |s| {
                            s.jump_markdown(dest)
                        })
                        .when(i == last, |d| d.bg(t.soft).text_color(t.accent)),
                    );
                }
            }
        }
        col()
            .pt_2()
            .gap_1()
            .border_t_1()
            .border_color(t.line)
            .child(header)
            .children(blocks.iter().map(|child| self.block(child, width, file)))
    }
    pub(super) fn table(
        &self,
        b: &Block,
        alignment: &[Alignment],
        rows: &[Vec<md::TableCell>],
        width: f32,
        file: &TextFile,
    ) -> Div {
        let t = self.fmt.t;
        let em = self.fmt.size;
        let mut widths = vec![em * 3.5 + 25.; alignment.len().max(1)];
        for (i, r) in rows.iter().take(48).enumerate() {
            for (size, cell) in widths.iter_mut().zip(r) {
                let measured = cell
                    .iter()
                    .map(|s| {
                        if let Some(img) = &s.style.image {
                            return img.width.map_or(em * 9., |w| w as f32);
                        }
                        let text = inline::display(s);
                        let run = self.rich_run(&s.style, if i == 0 { 6 } else { 0 }, text.len());
                        f32::from(
                            self.w
                                .text_system()
                                .shape_line(text.into(), px(em), &[run], None)
                                .width,
                        )
                    })
                    .sum::<f32>();
                *size = size.max(measured.ceil().min(em * 19.) + 27.);
            }
        }
        let extra = ((width - 2. - widths.iter().sum::<f32>()) / widths.len() as f32).max(0.);
        for w in &mut widths {
            *w += extra;
        }
        let total = widths.iter().sum::<f32>() + 2.;
        let grid = col()
            .border_1()
            .border_color(t.line)
            .rounded(px(11.))
            .overflow_hidden()
            .children(rows.iter().enumerate().map(|(i, r)| {
                row()
                    .items_stretch()
                    .flex_none()
                    .when(i == 0, |d| d.bg(mix(t.chrome, t.accent, 0.09)))
                    .when(i > 0, |d| d.border_t_1().border_color(t.line))
                    .when(i > 0 && i % 2 == 0, |d| {
                        d.bg(mix(t.surface, t.chrome, 0.55))
                    })
                    .children(r.iter().zip(&widths).enumerate().map(|(j, (cell, &w))| {
                        let align = match alignment.get(j) {
                            Some(Alignment::Right) => TextAlign::Right,
                            Some(Alignment::Center) => TextAlign::Center,
                            _ => TextAlign::Left,
                        };
                        let raw = cell.cell_range.clone();
                        let revealed;
                        let content = if self.active(&raw)
                            || self.reading().show_syntax && self.search(&raw)
                        {
                            let source = file.buf.text();
                            let cell_text = &source[raw.clone()];
                            let left = raw.end - cell_text.trim_start().len();
                            let right = raw.start + cell_text.trim_end().len();
                            let range = if self.active(&raw) {
                                left.min(self.flow.head)..right.max(self.flow.head)
                            } else {
                                left..right.max(left)
                            };
                            revealed = md::reveal_line(source, range, cell);
                            &revealed
                        } else {
                            &cell.content
                        };
                        let geometry = self.flow.geometry.clone();
                        // 空单元格也有解析器放置的零长度占位；居中/右对齐不能在 compose 中丢掉它。
                        let inner = if content
                            .iter()
                            .all(|s| s.text.is_empty() && !inline::special(s))
                        {
                            self.line(
                                "",
                                if self.flow.head >= raw.start && self.flow.head <= raw.end {
                                    self.flow.head
                                } else {
                                    raw.start
                                },
                                vec![],
                                vec![],
                                LineStyle {
                                    width: w - 25.,
                                    em,
                                    leading: 1.88,
                                    wrap: true,
                                    align,
                                },
                            )
                        } else {
                            self.prose(content, w - 25., if i == 0 { 6 } else { 0 }, align)
                        };
                        div()
                            .relative()
                            .flex_none()
                            .overflow_hidden()
                            .w(px(w))
                            .px(px(12.))
                            .py(px(7.))
                            .when(j > 0, |d| d.border_l_1().border_color(t.line))
                            .child(inner)
                            .child(
                                gpui::canvas(
                                    |_, _, _| (),
                                    move |b, _, _, _| {
                                        for hit in geometry.borrow_mut().iter_mut().rev() {
                                            if !(raw.start..=raw.end).contains(&hit.start) {
                                                break;
                                            }
                                            hit.cell = Some(b);
                                        }
                                    },
                                )
                                .absolute()
                                .inset_0(),
                            )
                    }))
            }));
        let table = self.scroll_box(b, width, total, grid);
        if total <= width + 0.5 {
            return table;
        }
        let offset = self
            .reading()
            .local(b.source_range.start)
            .x
            .min(total - width);
        let thumb = (width * width / total).clamp(24., width);
        let left = (width - thumb) * offset / (total - width);
        // 横向滚动位置与实际单元格偏移共用同一比例，避免把截断的表格误当成只有几列。
        col()
            .gap_1()
            .child(table)
            .child(
                div().rounded_full().bg(t.chrome).h(px(5.)).child(
                    div()
                        .ml(px(left))
                        .w(px(thumb))
                        .h_full()
                        .rounded_full()
                        .bg(mix(t.muted, t.accent, 0.35)),
                ),
            )
            .child(
                row()
                    .justify_center()
                    .text_size(ui_size(12.))
                    .text_color(t.muted)
                    .child("↔  Shift + 滚轮横向滚动"),
            )
    }
}
