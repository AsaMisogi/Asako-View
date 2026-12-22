//! 阅读块与源码逻辑行共享同一个变高列表。布局阶段只测量可见项和少量预读项，
//! paint 阶段只留下本帧命中信息，绝不把 GPUI 元素或字形缓存挂到整本书上。
use super::*;
use asako_text::{
    Block, BlockKind, HighlightState, SyntaxLang,
    markdown::{Alignment, CalloutKind, Inline},
};
use gpui::{ClipboardItem, ElementInputHandler, TextAlign, TextRun};
use std::{ops::Range, rc::Rc};
use syntax_theme::{run, syntax};
use text_editor::{Flow, Hit};

pub fn family(name: &str, default: &str) -> String {
    if name.trim().is_empty() {
        default.into()
    } else {
        name.to_owned()
    }
}
pub struct Format {
    pub id: TabId,
    pub width: f32,
    pub size: f32,
    pub mono: String,
    pub reading: String,
    pub heading: String,
    pub wrap: bool,
    pub t: Theme,
    pub view: gpui::WeakEntity<WorkspaceWindow>,
}
type Spans = Vec<(Range<usize>, Range<usize>, Option<String>)>;
pub struct Painter<'a> {
    pub fmt: &'a Format,
    pub flow: &'a Flow,
    pub w: &'a mut Window,
    pub editing: bool,
    delta: isize,
}
struct LineStyle {
    width: f32,
    em: f32,
    leading: f32,
    wrap: bool,
    align: TextAlign,
}
impl Painter<'_> {
    /// 未编辑的块仍使用原排版；鼠标、选区、任务框则必须读写实时缓冲中的字节位置。
    fn source_range(&self, old: &Range<usize>) -> Range<usize> {
        old.start.saturating_add_signed(self.delta)..old.end.saturating_add_signed(self.delta)
    }

    /// run 的字节长度与传给 shape_text 的字符串完全一致。软换行后的每条
    /// 视觉行独立绘制交集，行号只在第一个基线上绘制。
    fn line(
        &self,
        text: &str,
        start: usize,
        runs: Vec<TextRun>,
        spans: Spans,
        style: LineStyle,
    ) -> Div {
        let LineStyle {
            width,
            em,
            leading,
            wrap,
            align,
        } = style;
        let t = self.fmt.t;
        let h = px((em * leading).ceil());
        let width = width.max(8.);
        let mut offset = 0;
        let mut capsules = vec![];
        let mut runs = runs;
        for r in &mut runs {
            if r.background_color == Some(t.soft.into()) {
                capsules.push(offset..offset + r.len);
                r.background_color = None;
            }
            offset += r.len;
        }
        let Ok(mut lines) = self.w.text_system().shape_text(
            text.to_owned().into(),
            px(em),
            &runs,
            wrap.then_some(px(width)),
            None,
        ) else {
            return div().text_color(t.muted).child(text.to_owned());
        };
        let Some(line) = lines.pop() else {
            return div().h(h);
        };
        let line = Rc::new(line);
        let height = h * (line.wrap_boundaries.len() + 1) as f32;
        let geometry = self.flow.geometry.clone();
        let head = self.flow.head;
        let caret = self.editing && head >= start && head <= start + text.len();
        let x = if wrap { 0. } else { self.flow.x };
        let mut bands = vec![];
        let mut band = |r: Range<usize>, color: gpui::Rgba, underline: bool| {
            if r.is_empty() {
                return;
            }
            if spans.is_empty() {
                if r.end > start && r.start < start + text.len() {
                    bands.push((
                        r.start.saturating_sub(start)..(r.end - start).min(text.len()),
                        color,
                        underline,
                    ));
                }
            } else {
                for (a, b, _) in &spans {
                    if b.start >= r.end || b.end <= r.start {
                        continue;
                    }
                    let l = a.start + r.start.saturating_sub(b.start).min(a.len());
                    let end = if r.end >= b.end {
                        a.end
                    } else {
                        a.start + (r.end - b.start).min(a.len())
                    };
                    bands.push((l..end, color, underline));
                }
            }
        };
        let hits = &self.flow.hits;
        let first = hits.partition_point(|m| m.range.end <= start);
        let end = spans.last().map_or(start + text.len(), |(_, b, _)| b.end);
        for m in hits[first..].iter().take_while(|m| m.range.start < end) {
            band(m.range.clone(), rgba(0xe4a83c70), false);
        }
        if let Some(r) = &self.flow.marked {
            band(r.clone(), t.accent, true);
        }
        band(
            self.flow.range(),
            gpui::Rgba {
                a: 0.25,
                ..t.accent
            },
            false,
        );
        let adjustment = if line.wrap_boundaries.is_empty() {
            let room = (px(width) - line.unwrapped_layout.width).max(px(0.));
            match align {
                TextAlign::Right => room,
                TextAlign::Center => room * 0.5,
                _ => px(0.),
            }
        } else {
            px(0.)
        };
        div()
            .flex_none()
            .w(px(width))
            .h(height)
            .overflow_hidden()
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |b, _, w, cx| {
                        let origin = b.origin + point(adjustment - px(x), px(0.));
                        let _ = line.paint_background(origin, h, TextAlign::Left, None, w, cx);
                        if !bands.is_empty() || !capsules.is_empty() {
                            let mut left = 0;
                            for (i, right) in line
                                .wrap_boundaries
                                .iter()
                                .map(|p| {
                                    line.unwrapped_layout.runs[p.run_ix].glyphs[p.glyph_ix].index
                                })
                                .chain([line.len()])
                                .enumerate()
                            {
                                let pos = |n| {
                                    line.unwrapped_layout.x_for_index(n)
                                        - line.unwrapped_layout.x_for_index(left)
                                };
                                for r in &capsules {
                                    let lo = r.start.max(left);
                                    let hi = r.end.min(right);
                                    if lo < hi {
                                        let cap = Bounds::new(
                                            origin + point(pos(lo) - px(2.), h * i as f32 + px(3.)),
                                            size(pos(hi) - pos(lo) + px(4.), h - px(6.)),
                                        );
                                        w.paint_quad(gpui::fill(cap, t.soft).corner_radii(px(5.)));
                                    }
                                }
                                for (range, color, underline) in &bands {
                                    let l = left.max(range.start);
                                    let r = right.min(range.end);
                                    if l >= r {
                                        continue;
                                    }
                                    let (y, thick) = if *underline {
                                        (h - px(4.), px(1.5))
                                    } else {
                                        (px(0.), h)
                                    };
                                    w.paint_quad(gpui::fill(
                                        Bounds::new(
                                            origin + point(pos(l), h * i as f32 + y),
                                            size(pos(r) - pos(l), thick),
                                        ),
                                        *color,
                                    ));
                                }
                                left = right;
                            }
                        }
                        let _ = line.paint(origin, h, TextAlign::Left, None, w, cx);
                        let hit = Hit {
                            origin,
                            height: h,
                            line,
                            start,
                            spans,
                        };
                        if caret && let Some(c) = hit.caret(head) {
                            w.paint_quad(gpui::fill(c, t.accent));
                        }
                        geometry.borrow_mut().push(hit);
                    },
                )
                .size_full(),
            )
    }
    pub fn numbered(
        &self,
        text: &str,
        start: usize,
        num: usize,
        language: Option<(SyntaxLang, HighlightState)>,
        width: f32,
    ) -> Div {
        let pdf = language.is_none();
        let (lang, mut state) = language.unwrap_or_default();
        let fmt = self.fmt;
        let t = fmt.t;
        let current =
            self.editing && self.flow.head >= start && self.flow.head <= start + text.len();
        let em = fmt.size;
        let gutter = (em * 4.2).max(60.);
        let font = if pdf { &fmt.reading } else { &fmt.mono };
        let runs = syntax(text, lang, &mut state, font, t);
        let height = (em * 1.7).ceil();
        row()
            .items_start()
            .flex_none()
            .w_full()
            .when(current, |d| d.bg(mix(t.surface, t.soft, 0.62)))
            .child(
                div()
                    .flex_none()
                    .w(px(gutter))
                    .h(px(height))
                    .line_height(px(height))
                    .text_right()
                    .font_family(fmt.mono.clone())
                    .text_size(px(em * 0.82))
                    .text_color(if current { t.accent } else { t.muted })
                    .border_r_1()
                    .border_color(t.line)
                    .pr(px(13.))
                    .child(num.to_string()),
            )
            .child(div().pl(px(16.)).child(self.line(
                text,
                start,
                runs,
                vec![],
                LineStyle {
                    width: width - gutter - 22.,
                    em,
                    leading: 1.7,
                    wrap: fmt.wrap,
                    align: TextAlign::Left,
                },
            )))
    }
    fn prose(&self, spans: &[Inline], width: f32, level: u8, align: TextAlign) -> Div {
        let fmt = self.fmt;
        let t = fmt.t;
        let em = fmt.size * [1., 1.94, 1.55, 1.31, 1.17, 1.08, 1.][level.min(6) as usize];
        let mut out = col().w_full().flex_none();
        for group in spans.split(|s| s.text == "\n") {
            let mut value = String::new();
            let mut runs = vec![];
            let mut map = vec![];
            for s in group {
                let a = &s.style;
                let from = value.len();
                let label = if a.image.is_some() {
                    format!("〔图片 · {}〕", s.text)
                } else {
                    s.text.replace('\n', " ")
                };
                value.push_str(&label);
                map.push((
                    from..value.len(),
                    self.source_range(&s.source_range),
                    a.link.clone(),
                ));
                let font = if a.code {
                    &fmt.mono
                } else if level > 0 {
                    &fmt.heading
                } else {
                    &fmt.reading
                };
                let mut r = run(
                    font,
                    label.len(),
                    if a.link.is_some() || a.code || a.footnote.is_some() {
                        t.accent
                    } else {
                        t.ink
                    },
                );
                if a.bold || level > 0 {
                    r.font.weight = FontWeight::BOLD;
                }
                if a.italic {
                    r.font.style = gpui::FontStyle::Italic;
                }
                if a.strike {
                    r.strikethrough = Some(gpui::StrikethroughStyle {
                        thickness: px(1.),
                        color: None,
                    });
                }
                if a.link.is_some() {
                    r.underline = Some(gpui::UnderlineStyle {
                        thickness: px(1.),
                        color: None,
                        wavy: false,
                    });
                }
                if a.highlight || a.code {
                    r.background_color = Some(
                        if a.highlight {
                            rgba(0xf4bb455c)
                        } else {
                            t.soft
                        }
                        .into(),
                    );
                }
                runs.push(r);
            }
            let start = map.first().map_or(0, |(_, r, _)| r.start);
            out = out.child(self.line(
                &value,
                start,
                runs,
                map,
                LineStyle {
                    width,
                    em,
                    leading: if level > 0 { 1.5 } else { 1.88 },
                    wrap: true,
                    align,
                },
            ));
        }
        out
    }
    fn block(&self, b: &Block, width: f32, file: &TextFile) -> Div {
        let fmt = self.fmt;
        let t = fmt.t;
        let em = fmt.size;
        match &b.kind {
            BlockKind::Heading { level, content } => self
                .prose(content, width, *level, TextAlign::Left)
                .pt(px(em * 0.72))
                .when(*level <= 2, |d| {
                    d.pb(px(em * 0.48)).border_b_1().border_color(t.line)
                }),
            BlockKind::Paragraph(spans) => self.prose(spans, width, 0, TextAlign::Left),
            BlockKind::Rule => div().my_3().bg(t.line).h(px(1.)).w_full(),
            BlockKind::BlockQuote { callout, blocks } => {
                let (color, title) = match callout {
                    Some(c) => {
                        let (tone, caption) = match c.kind {
                            CalloutKind::Tip => (0x489878, "提示"),
                            CalloutKind::Important => (0x9573bf, "重要"),
                            CalloutKind::Warning => (0xc68c2c, "注意"),
                            CalloutKind::Caution => (0xc15c56, "警告"),
                            CalloutKind::Note => (0x4c8aae, "笔记"),
                        };
                        (
                            mix(rgb(tone), t.ink, 0.22),
                            Some(if c.title.is_empty() {
                                caption.into()
                            } else {
                                c.title.clone()
                            }),
                        )
                    }
                    None => (t.muted, None),
                };
                col()
                    .gap_2()
                    .px(px(15.))
                    .py_3()
                    .rounded_r(px(9.))
                    .border_l(px(3.))
                    .border_color(color)
                    .bg(mix(t.surface, color, 0.075))
                    .when_some(title, |d, s| {
                        d.child(
                            row()
                                .gap_2()
                                .text_size(px(em * 0.91))
                                .font_weight(FontWeight::BOLD)
                                .text_color(color)
                                .child(icon("note", 15.))
                                .child(s),
                        )
                    })
                    .children(blocks.iter().map(|b| self.block(b, width - 33., file)))
            }
            BlockKind::List { start, items } => {
                col()
                    .gap_1()
                    .children(items.iter().enumerate().map(|(i, item)| {
                        let mut mark = row()
                            .w(px(35.))
                            .h(px(em * 1.88))
                            .justify_center()
                            .text_color(t.accent)
                            .text_size(px(em));
                        if let Some(task) = &item.task {
                            let mut task = task.clone();
                            task.source_range = self.source_range(&task.source_range);
                            let view = fmt.view.clone();
                            let id = fmt.id;
                            mark = mark.child(
                                row()
                                    .id(("task", task.source_range.start))
                                    .size(px(em))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(t.accent)
                                    .cursor_pointer()
                                    .justify_center()
                                    .when(task.checked, |r| {
                                        r.bg(t.accent)
                                            .child(icon("check", em * 0.78).text_color(t.elevated))
                                    })
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        cx.stop_propagation();
                                        let _ = view.update(cx, |_, cx| {
                                            let Some(s) =
                                                app(cx).sessions.get(&id).and_then(TabEntry::text)
                                            else {
                                                return;
                                            };
                                            let f = s.file.borrow();
                                            let at = task.source_range.start + 1;
                                            if !f.fresh()
                                                || !matches!(
                                                    f.buf.text().get(at - 1..at + 2),
                                                    Some("[ ]" | "[x]" | "[X]")
                                                )
                                            {
                                                return;
                                            }
                                            drop(f);
                                            text_editor::replace(
                                                id,
                                                at..at + 1,
                                                if task.checked { " " } else { "x" },
                                                false,
                                                cx,
                                            );
                                        });
                                    }),
                            );
                        } else {
                            mark = mark.child(
                                start.map_or_else(|| "•".into(), |n| format!("{}.", n + i as u64)),
                            );
                        }
                        row().items_start().child(mark).child(
                            col().flex_1().min_w_0().gap_1().children(
                                item.blocks.iter().map(|b| self.block(b, width - 35., file)),
                            ),
                        )
                    }))
            }
            BlockKind::CodeBlock { language, code } => {
                let lang =
                    SyntaxLang::from_label(language.split_whitespace().next().unwrap_or_default());
                let mut state = HighlightState::default();
                let copy = code.clone();
                let range = self.source_range(&b.source_range);
                let mut source = range.start;
                let raw = file.buf.text().get(range).unwrap_or("");
                if raw.trim_start().starts_with("\u{60}\u{60}\u{60}")
                    || raw.trim_start().starts_with("~~~")
                {
                    source += raw.find('\n').map_or(0, |i| i + 1);
                }
                col()
                    .rounded(px(11.))
                    .border_1()
                    .border_color(t.line)
                    .overflow_hidden()
                    .bg(t.chrome)
                    .child(
                        row()
                            .h(px(35.))
                            .px_3()
                            .border_b_1()
                            .border_color(t.line)
                            .text_color(t.muted)
                            .child(
                                div()
                                    .font_family(fmt.mono.clone())
                                    .text_size(ui_size(14.))
                                    .text_size(ui_size(12.))
                                    .child(if language.is_empty() {
                                        "text".into()
                                    } else {
                                        language.clone()
                                    }),
                            )
                            .child(div().flex_1())
                            .child(
                                row()
                                    .id(("copy-code", b.source_range.start))
                                    .gap_1()
                                    .rounded_md()
                                    .px_2()
                                    .py_1()
                                    .cursor_pointer()
                                    .hover(move |r| r.bg(t.soft).text_color(t.accent))
                                    .child(icon("copy", 13.))
                                    .child("复制代码")
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click({
                                        let view = fmt.view.clone();
                                        move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy.clone(),
                                            ));
                                            let _ =
                                                view.update(cx, |v, cx| v.notify("已复制代码", cx));
                                        }
                                    }),
                            ),
                    )
                    .child(col().px(px(15.)).py_3().children(code.lines().map(|line| {
                        let start = source;
                        source += line.len() + 1;
                        self.line(
                            line,
                            start,
                            syntax(line, lang, &mut state, &fmt.mono, t),
                            vec![],
                            LineStyle {
                                width: width - 32.,
                                em: em * 0.9,
                                leading: 1.68,
                                wrap: true,
                                align: TextAlign::Left,
                            },
                        )
                    })))
            }
            BlockKind::Table { alignments, rows } => {
                let cell = (width - 2.) / alignments.len().max(1) as f32;
                col()
                    .border_1()
                    .border_color(t.line)
                    .rounded(px(10.))
                    .overflow_hidden()
                    .children(rows.iter().enumerate().map(|(i, r)| {
                        row()
                            .items_stretch()
                            .when(i == 0, |d| d.bg(t.chrome))
                            .when(i != 0, |d| d.border_t_1().border_color(t.line))
                            .children(r.iter().enumerate().map(|(j, sp)| {
                                let align = match alignments.get(j) {
                                    Some(Alignment::Right) => TextAlign::Right,
                                    Some(Alignment::Center) => TextAlign::Center,
                                    _ => TextAlign::Left,
                                };
                                div()
                                    .w(px(cell))
                                    .overflow_hidden()
                                    .px(px(10.))
                                    .py_1()
                                    .when(j > 0, |d| d.border_l_1().border_color(t.line))
                                    .child(self.prose(
                                        sp,
                                        cell - 21.,
                                        if i == 0 { 6 } else { 0 },
                                        align,
                                    ))
                            }))
                    }))
            }
            BlockKind::Image { url, alt, .. } => {
                let path = file
                    .path
                    .as_deref()
                    .and_then(Path::parent)
                    .map(|p| p.join(url.replace("%20", " ")));
                let label = if alt.trim().is_empty() {
                    "插图暂不可用".to_string()
                } else {
                    format!("插图　·　{alt}")
                };
                let d = col()
                    .rounded_lg()
                    .bg(t.chrome)
                    .p_3()
                    .text_color(t.muted)
                    .overflow_hidden();
                if let Some(path) = path.filter(|p| !url.contains("://") && p.is_file()) {
                    d.child(
                        gpui::img(path)
                            .w_full()
                            .max_h(px(490.))
                            .object_fit(gpui::ObjectFit::Contain)
                            .with_fallback(move || div().child(label.clone()).into_any_element()),
                    )
                    .when(!alt.is_empty(), |d| d.child(alt.clone()))
                } else {
                    d.child(
                        row()
                            .justify_center()
                            .gap_2()
                            .text_size(ui_size(12.))
                            .child(icon("file", 14.))
                            .child(label),
                    )
                }
            }
            BlockKind::HtmlBlock(text) => {
                let raw = text.trim();
                if raw.starts_with("<details") || raw.starts_with("</details>") {
                    let summary = raw
                        .split_once("<summary>")
                        .and_then(|(_, s)| s.split_once("</summary>"))
                        .map(|(title, _)| title)
                        .filter(|s| !s.is_empty() && *s != "text_image");
                    div()
                        .text_color(t.muted)
                        .when_some(summary, |d, s| d.child(s.to_owned()))
                } else {
                    div()
                        .font_family(fmt.mono.clone())
                        .text_size(ui_size(14.))
                        .text_color(t.muted)
                        .child(text.clone())
                }
            }
            BlockKind::Footnote { label, blocks } => col()
                .border_t_1()
                .border_color(t.line)
                .pt_2()
                .child(format!("[{label}]"))
                .children(blocks.iter().map(|b| self.block(b, width, file))),
        }
    }
    fn text_item(&self, s: &TextSession, i: usize) -> Div {
        let f = s.file.borrow();
        let fmt = self.fmt;
        let b = f.display(s.mode);
        let prose = s.mode == ViewMode::Reading && f.kind != DocumentKind::Code;
        let width = if prose {
            (fmt.width - 64.).min((fmt.size * 43.).clamp(610., 960.))
        } else {
            fmt.width
        };
        let mut body = col()
            .flex_none()
            .w(px(width))
            .when(prose, |d| d.mb(px(fmt.size * 0.82)));
        if let Some(e) = &s.inline
            && e.index == i
        {
            let mut start = e.range.start;
            body = body
                .rounded(px(8.))
                .bg(fmt.t.chrome)
                .border_l_2()
                .border_color(fmt.t.accent)
                .py_2()
                .children(
                    f.buf
                        .text()
                        .get(e.range.clone())
                        .unwrap_or_default()
                        .split('\n')
                        .enumerate()
                        .map(|(j, line)| {
                            let at = start;
                            start += line.len() + 1;
                            self.numbered(
                                line,
                                at,
                                f.buf.line_of(e.range.start) + j + 1,
                                Some((f.lang, Default::default())),
                                width - 2.,
                            )
                        }),
                );
        } else if let Some(m) = s.markdown(&f) {
            if let Some(block) = m.blocks.get(i) {
                body = body.child(self.block(block, width, &f));
            } else {
                body = body.child(self.line(
                    "",
                    0,
                    vec![],
                    vec![],
                    LineStyle {
                        width,
                        em: fmt.size,
                        leading: 1.88,
                        wrap: true,
                        align: TextAlign::Left,
                    },
                ));
            }
        } else if let Some(line) = b.line(i) {
            let start = b.line_start(i).unwrap();
            if prose && f.kind == DocumentKind::PlainText {
                let heading = f
                    .preview
                    .outline
                    .binary_search_by_key(&i, |o| o.line)
                    .is_ok();
                let span = Inline {
                    text: line.into(),
                    style: Default::default(),
                    source_range: start..start + line.len(),
                };
                body = body.child(self.prose(
                    &[span],
                    width,
                    if heading { 2 } else { 0 },
                    TextAlign::Left,
                ));
            } else {
                let state = f.preview.states.get(i).copied().unwrap_or_default();
                body = body.child(self.numbered(line, start, i + 1, Some((f.lang, state)), width));
            }
        }
        row()
            .w_full()
            .justify_center()
            .when(i == 0, |d| d.pt(px(if prose { 30. } else { 14. })))
            .child(body)
    }
}

impl WorkspaceWindow {
    pub fn toggle_mode(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else { return };
        self.cancel_ink(cx);
        self.pen = false;
        self.drag = None;
        self.modal = Modal::None;
        let entry = tab_mut(cx, id);
        if let Some(s) = entry.text_mut() {
            let f = s.file.borrow();
            let mut top = s.top(&f);
            s.flow.jump = None;
            s.mode = if s.mode == ViewMode::Reading {
                ViewMode::Source
            } else {
                ViewMode::Reading
            };
            s.inline = None;
            s.flow.marked = None;
            s.flow.clear_search();
            let b = f.display(s.mode);
            if f.preview.pretty.is_some() && f.fresh() {
                let old = f.display(if s.mode == ViewMode::Reading {
                    ViewMode::Source
                } else {
                    ViewMode::Reading
                });
                let convert = |i: usize| {
                    let n = old.text()[..old.text().floor_char_boundary(i)]
                        .chars()
                        .filter(|c| !c.is_whitespace())
                        .count();
                    b.text()
                        .char_indices()
                        .filter(|(_, c)| !c.is_whitespace())
                        .nth(n)
                        .map_or(b.text().len(), |p| p.0)
                };
                top = convert(top);
                s.flow.head = convert(s.flow.head);
                s.flow.anchor = convert(s.flow.anchor);
            }
            s.flow.reset(s.count(&f), s.item(&f, top));
        } else if let Some(s) = entry.pdf_mut() {
            s.freeze();
            s.selection.clear();
            if s.source.active {
                let i = s.source.current();
                s.source.active = false;
                s.jump(i);
            } else {
                let i = s.current();
                s.source.active = true;
                s.source.flow.reset(s.meta.pages.len(), i);
                self.drawer = 0;
            }
        }
        self.last_hud_page = None;
        self.hud_state = Default::default();
        self.hook(id, asako_plugin::Hook::ModeChange, w, cx);
        state(cx).remember(id);
        cx.notify();
    }
    pub fn font_step(&mut self, delta: i8, w: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else { return };
        if tab(cx, id).flow().is_none() {
            let cmd = if delta == 0 {
                Cmd::Zoom(1.)
            } else {
                Cmd::Scale(1.1_f64.powi(delta as i32))
            };
            self.act(cmd, w, cx);
            return;
        }
        let a = state(cx);
        a.config.content_font_size = if delta == 0 {
            16.
        } else {
            (a.config.content_font_size + delta as f32).clamp(9., 48.)
        };
        a.save();
        self.zoom_feedback(id, cx);
        cx.refresh_windows();
    }
    pub fn flow_command(
        &mut self,
        cmd: Cmd,
        old: Modal,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use Cmd::*;
        let Some(id) = self.nav.reading() else {
            return false;
        };
        if tab(cx, id).flow().is_none() {
            return false;
        }
        match cmd {
            Cancel => {
                if old == Modal::Search {
                    tab_mut(cx, id).flow_mut().unwrap().clear_search();
                    if let Some(s) = tab_mut(cx, id).pdf_mut() {
                        s.search = Default::default();
                    }
                } else if old == Modal::None {
                    if tab(cx, id).text().is_some_and(|s| s.inline.is_some()) {
                        self.finish_block(cx);
                    } else {
                        let f = tab_mut(cx, id).flow_mut().unwrap();
                        if f.range().is_empty() {
                            self.clean = false;
                        }
                        f.anchor = f.head;
                    }
                }
                self.drag = None;
            }
            Deselect => {
                let f = tab_mut(cx, id).flow_mut().unwrap();
                f.anchor = f.head;
            }
            FindSelection => {
                let text = tab(cx, id).selection();
                self.act(Search, w, cx);
                self.field.set(text.trim());
                self.search(false, cx);
            }
            Copy | Cut | Paste => {
                if cmd != Paste {
                    let value = tab(cx, id).selection();
                    if value.is_empty() {
                        return true;
                    }
                    cx.write_to_clipboard(ClipboardItem::new_string(value));
                    if cmd == Copy {
                        self.notify("已复制选中文字", cx);
                        return true;
                    }
                }
                let value = if cmd == Paste {
                    let Some(value) = cx.read_from_clipboard().and_then(|c| c.text()) else {
                        return true;
                    };
                    value
                } else {
                    String::new()
                };
                if tab(cx, id).text().is_some_and(|s| !s.editable()) {
                    self.toggle_mode(w, cx);
                }
                let range = tab(cx, id).flow().unwrap().range();
                text_editor::replace(id, range, &value, false, cx);
            }
            All => {
                let e = tab_mut(cx, id);
                if let Some(s) = e.text_mut() {
                    s.flow.anchor = 0;
                    s.flow.head = s.file.borrow().display(s.mode).text().len();
                } else if let Some(s) = e.pdf_mut() {
                    s.source.select_page();
                }
            }
            Undo(redo) => text_editor::history(id, redo, cx),
            Scale(k) | Zoom(k) => {
                let f = tab_mut(cx, id).flow_mut().unwrap();
                f.zoom = if matches!(cmd, Scale(_)) {
                    f.zoom * k
                } else {
                    k
                }
                .clamp(0.25, 5.);
                self.zoom_feedback(id, cx);
            }
            Prev | Next | Jump(_) | Home | End | Arrow { .. } => {
                let s = edit(cx, id);
                let page = s.source.current();
                let last = s.meta.pages.len() - 1;
                let go = match cmd {
                    Jump(n) => n.min(last),
                    Home => 0,
                    End => last,
                    Prev => page.saturating_sub(1),
                    Next => (page + 1).min(last),
                    Arrow { positive, .. } => {
                        s.source
                            .flow
                            .list
                            .scroll_by(px(if positive { 50. } else { -50. }));
                        cx.notify();
                        return true;
                    }
                    _ => unreachable!(),
                };
                s.source.flow.scroll(go);
                s.jump(go);
                state(cx).remember(id);
            }
            _ => return false,
        }
        cx.notify();
        true
    }
    pub fn search_text(&mut self, id: TabId, query: String, back: bool, cx: &mut Context<Self>) {
        fn show(s: &mut TextSession) {
            if let Some(hit) = s.flow.hits.get(s.flow.index) {
                let (from, to) = (hit.range.start, hit.range.end);
                s.locate(from);
                s.flow.head = to;
                s.flow.reveal = true;
            }
        }
        let s = tab_mut(cx, id).text_mut().unwrap();
        if query == s.flow.query {
            let n = s.flow.hits.len();
            if n != 0 {
                s.flow.index = (s.flow.index + if back { n - 1 } else { 1 }) % n;
                show(s);
            }
            return;
        }
        s.flow.clear_search();
        s.flow.query = query.clone();
        let value = s.file.borrow().display(s.mode).text().to_owned();
        let task =
            cx.background_spawn(async move { asako_text::TextBuffer::new(&value).search(&query) });
        let pending = cx.spawn(async move |_, cx| {
            let hits = task.await;
            cx.update(|cx| {
                let Some(e) = state(cx).sessions.get_mut(&id) else {
                    return;
                };
                let owner = e.owner;
                let Some(s) = e.text_mut() else { return };
                s.flow.pending = None;
                s.flow.hits = hits;
                if back {
                    s.flow.index = s.flow.hits.len().saturating_sub(1);
                }
                show(s);
                cx.notify(owner);
            });
        });
        tab_mut(cx, id).flow_mut().unwrap().pending = Some(pending);
    }
    pub fn text_chip(
        &self,
        label: impl Into<String>,
        cmd: Cmd,
        on: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = theme(cx);
        let label = label.into();
        row()
            .id(gpui::SharedString::from(format!("text-{label}-{cmd:?}")))
            .h(px(27.))
            .px(px(9.))
            .justify_center()
            .flex_none()
            .rounded(px(8.))
            .text_size(px(12. * app(cx).config.ui_font_scale))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if on { t.accent } else { t.ink })
            .cursor_pointer()
            .when(on, |d| d.bg(t.elevated).shadow_sm())
            .hover(move |d| d.bg(t.soft).text_color(t.accent))
            .child(label)
            .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)))
    }
    pub fn mode_pill(&self, id: TabId, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let reading = tab(cx, id).mode() == ViewMode::Reading;
        let mut pill = row().flex_none().bg(t.chrome).p(px(3.)).rounded(px(11.));
        for (label, on) in [("阅览", reading), ("源码", !reading)] {
            let button = row()
                .id(label)
                .w(px(46.))
                .h(px(26.))
                .rounded(px(8.))
                .text_size(ui_size(12.))
                .justify_center()
                .text_color(if on { t.accent } else { t.muted })
                .when(on, |d| {
                    d.bg(t.elevated)
                        .shadow_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .when(!on, |d| {
                    d.cursor_pointer()
                        .hover(move |d| d.text_color(t.ink))
                        .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::Mode, w, cx)))
                })
                .tooltip(|_, cx| cx.new(|_| Tip("切换阅览 / 源码|Ctrl+E".into())).into())
                .child(label);
            pill = pill.child(button);
        }
        pill
    }
    pub fn flow_toolbar(&self, id: TabId, mut left: Div, w: &Window, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let wide = w.viewport_size().width > px(840.);
        if tab(cx, id).pdf().is_some() {
            left = left.child(self.text_chip("导出纯文本…", Cmd::ExportText, false, cx));
        } else {
            left = left.child(self.button("save", "保存|Ctrl+S", Cmd::SaveText(false), false, cx));
        }
        row()
            .flex_none()
            .w_full()
            .h(px(42.))
            .px(px(10.))
            .bg(t.surface)
            .border_b_1()
            .border_color(t.line)
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu))
            .child(left)
            .child(div().flex_1())
            .child(self.mode_pill(id, cx))
            .child(div().flex_1())
            .child(self.text_chip("A−", Cmd::Font(-1), false, cx))
            .child(self.text_chip("A+", Cmd::Font(1), false, cx))
            .child(line(t))
            .child(self.button(
                "search",
                "全文搜索|Ctrl+F",
                Cmd::Search,
                self.modal == Modal::Search,
                cx,
            ))
            .when(
                app(cx)
                    .mods
                    .catalog
                    .commands(asako_plugin::Placement::Toolbar)
                    .next()
                    .is_some(),
                |d| {
                    d.child(self.button(
                        "down",
                        "工具栏 Mod 命令",
                        Cmd::Extensions(asako_plugin::Placement::Toolbar),
                        false,
                        cx,
                    ))
                },
            )
            .child(self.button("keys", "命令面板|Ctrl+K", Cmd::Palette, false, cx))
            .child(self.theme_button(cx))
            .when(wide, |d| {
                d.child(self.button("puzzle", "插件与 Mod", Cmd::Mods, false, cx))
            })
            .child(self.button("settings", "阅读设置|Ctrl+,", Cmd::Settings, false, cx))
            .child(self.button("focus", "纯净阅读|F11", Cmd::Clean, self.clean, cx))
    }
    fn flow_hud(&self, id: TabId, width: f32, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let e = tab(cx, id);
        let f = e.flow().unwrap();
        let c = &app(cx).config;
        let (status, extra) = if let Some(s) = e.text() {
            let file = s.file.borrow();
            let st = &file.preview.stats;
            let (r, col) = file.display(s.mode).byte_to_line_col(f.head);
            use asako_text::TextEncoding::*;
            let enc = match file.format.encoding {
                Utf8 => "UTF-8",
                Utf8Bom => "UTF-8 BOM",
                Utf16Le => "UTF-16 LE",
                Utf16Be => "UTF-16 BE",
                Gb18030 => "GB18030",
            };
            (
                format!("{}　{}:{} ", enc, r + 1, col + 1),
                format!("{} 字符 · {} 汉字", st.chars, st.han),
            )
        } else {
            let s = e.pdf().unwrap();
            (
                format!("只读　{} / {}", s.source.current() + 1, s.meta.pages.len()),
                "PDF 文字层".into(),
            )
        };
        let width = width / c.ui_font_scale;
        let scale = format!("{} px · {:.0}%", c.content_font_size, f.zoom * 100.);
        row()
            .w_full()
            .justify_center()
            .flex_none()
            .h(px(55.))
            .child(
                row()
                    .rounded(px(14.))
                    .p(px(4.))
                    .gap(px(2.))
                    .bg(t.chrome)
                    .border_1()
                    .border_color(t.line)
                    .text_color(t.muted)
                    .text_size(ui_size(12.))
                    .when(width > 450., |d| {
                        d.child(self.text_chip(
                            if e.mode() == ViewMode::Reading {
                                "阅览"
                            } else {
                                "源码"
                            },
                            Cmd::Mode,
                            false,
                            cx,
                        ))
                    })
                    .when(width > 710., |d| d.child(div().px_2().child(extra)))
                    .when(width > 390., |d| d.child(div().px_1().child(status)))
                    .child(self.text_chip(
                        if c.source_word_wrap {
                            "自动换行"
                        } else {
                            "不换行"
                        },
                        Cmd::Wrap,
                        c.source_word_wrap,
                        cx,
                    ))
                    .child(line(t))
                    .child(self.text_chip("A−", Cmd::Font(-1), false, cx))
                    .child(self.text_chip(scale, Cmd::Zoom(1.), false, cx))
                    .child(self.text_chip("A+", Cmd::Font(1), false, cx)),
            )
    }
    pub fn flow_body(
        &mut self,
        id: TabId,
        w: &mut Window,
        cx: &mut Context<Self>,
        frame: &mut anim::Frame,
    ) -> Div {
        let width = f32::from(w.viewport_size().width) - self.sidebar_width();
        let t = theme(cx);
        let pdf = tab(cx, id).pdf().is_some();
        if pdf {
            pdf_source_view::prepare(id, cx);
        }
        let base = app(cx).config.content_font_size;
        let flow = tab_mut(cx, id).flow_mut().unwrap();
        let size = flow.animate((base * flow.zoom as f32).clamp(5., 160.), frame);
        let c = &app(cx).config;
        let fmt = Format {
            id,
            width,
            size,
            wrap: c.source_word_wrap,
            mono: family(&c.fonts.mono_font, "Consolas"),
            reading: family(&c.fonts.reading_font, "Microsoft YaHei"),
            heading: family(&c.fonts.heading_font, "Microsoft YaHei UI"),
            t,
            view: cx.weak_entity(),
        };
        let editing = self.modal == Modal::None
            && self.closing.is_none()
            && tab(cx, id).text().is_some_and(TextSession::editable);
        let flow = tab_mut(cx, id).flow_mut().unwrap();
        let metrics = (width, fmt.size, fmt.wrap);
        if metrics != flow.metrics {
            flow.metrics = metrics;
            flow.x = 0.;
            flow.list.remeasure();
        }
        flow.geometry.borrow_mut().clear();
        let list = flow.list.clone();
        let mut page = col()
            .relative()
            .flex_1()
            .h_full()
            .min_w_0()
            .overflow_hidden()
            .bg(t.surface);
        if let Some(s) = tab(cx, id).text() {
            let f = s.file.borrow();
            let hint = if f.format.lossy {
                Some("解码存在替换字符，原文件已保护。请另存为 UTF-8 副本。")
            } else {
                f.preview.invalid.as_deref()
            };
            if let Some(hint) = hint {
                page = page.child(
                    div()
                        .px_4()
                        .py_2()
                        .text_color(t.accent)
                        .bg(t.soft)
                        .child(hint.to_string()),
                );
            }
            if s.flow.reveal {
                let item = s.item(&f, s.flow.head);
                if list.bounds_for_item(item).is_none_or(|b| {
                    b.top()
                        >= w.viewport_size().height
                            - px(if self.hud_visible(cx) { 55. } else { 0. })
                        || b.bottom() <= px(self.header(cx))
                }) {
                    s.flow.scroll(item);
                }
            }
        }
        let focus = self.focus.clone();
        let input = self.text_input.clone();
        let view = cx.weak_entity();
        let viewport = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .cursor_text()
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e, w, cx| this.press_text(id, e, w, cx)),
            )
            .child(
                gpui::list(list, move |i, w, cx| {
                    if pdf {
                        pdf_source_view::fetch(id, i, cx);
                    }
                    let e = tab(cx, id);
                    let painter = Painter {
                        fmt: &fmt,
                        flow: e.flow().unwrap(),
                        w,
                        editing,
                        delta: e
                            .text()
                            .and_then(|s| s.inline.as_ref())
                            .filter(|e| e.index < i && e.preview.md.is_some())
                            .map_or(0, |e| e.delta),
                    };
                    let d = if let Some(s) = e.text() {
                        painter.text_item(s, i)
                    } else {
                        painter.pdf_item(e.pdf().unwrap(), i)
                    };
                    d.into_any_element()
                })
                .size_full(),
            )
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |b, _, w, cx| {
                        if editing {
                            w.handle_input(&focus, ElementInputHandler::new(b, input), cx);
                        }
                        let wrap = app(cx).config.source_word_wrap;
                        let f = tab_mut(cx, id).flow_mut().unwrap();
                        if std::mem::take(&mut f.reveal)
                            && let Some(c) = f.caret(f.head)
                        {
                            let dy = if c.top() < b.top() {
                                c.top() - b.top()
                            } else {
                                (c.bottom() - b.bottom()).max(px(0.))
                            };
                            let before = f.x;
                            if !wrap {
                                f.x = (f.x
                                    + f32::from(
                                        (c.left() - b.left() - px(100.)).min(px(0.))
                                            + (c.right() - b.right() + px(18.)).max(px(0.)),
                                    ))
                                .max(0.);
                            }
                            if dy != px(0.) || before != f.x {
                                f.list.scroll_by(dy);
                                w.refresh();
                            }
                        }
                        w.on_mouse_event(move |e: &gpui::ScrollEvent, phase, w, cx| {
                            if !phase.capture()
                                || !b.contains(&e.position)
                                || view.upgrade().is_none_or(|v| {
                                    !matches!(v.read(cx).modal, Modal::None | Modal::Search)
                                })
                            {
                                return;
                            }
                            if let Some(flow) =
                                state(cx).sessions.get_mut(&id).and_then(TabEntry::flow_mut)
                            {
                                flow.jump = None;
                            } else {
                                return;
                            }
                            let delta = e.delta.pixel_delta(px(28.));
                            if e.modifiers.control {
                                let _ = view.update(cx, |v, cx| {
                                    v.act(
                                        Cmd::Scale(
                                            (f32::from(delta.y) * 0.004).clamp(-0.3, 0.3).exp()
                                                as f64,
                                        ),
                                        w,
                                        cx,
                                    )
                                });
                                cx.stop_propagation();
                            } else if !wrap && (e.modifiers.shift || delta.x != px(0.)) {
                                let f = tab_mut(cx, id).flow_mut().unwrap();
                                let dx = if delta.x == px(0.) { delta.y } else { delta.x };
                                let max = f
                                    .geometry
                                    .borrow()
                                    .iter()
                                    .map(|h| {
                                        f32::from(h.line.unwrapped_layout.width - b.size.width)
                                            + 120.
                                    })
                                    .fold(0., f32::max);
                                f.x = (f.x - f32::from(dx)).clamp(0., max);
                                w.refresh();
                                cx.stop_propagation();
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            );
        page = page.child(viewport);
        if self.hud_visible(cx) {
            page = page.child(self.flow_hud(id, width, cx));
        }
        if self.hud_state.zooming(id) {
            let flow = tab(cx, id).flow().unwrap();
            page = page.child(
                row()
                    .absolute()
                    .right_4()
                    .top_4()
                    .py_2()
                    .px_3()
                    .rounded_full()
                    .bg(t.ink)
                    .text_color(t.surface)
                    .child(format!(
                        "{} px　{:.0}%",
                        app(cx).config.content_font_size,
                        flow.zoom * 100.
                    )),
            );
        }
        row()
            .flex_1()
            .min_h_0()
            .w_full()
            .when(self.sidebar_width() > 0., |d| {
                d.child(self.flow_sidebar(id, cx))
            })
            .child(page)
    }
}
