//! 复合行盒：普通文字仍由 GPUI 决定断行和字形簇，脚注、公式、按键和插图
//! 均是有源范围的原子。先比较每个盒子的上下边界，再按同一基线落位。
use super::*;
use md::{HtmlAlign, InlineStyle, ScriptPosition};

pub(super) fn alignment(a: Option<HtmlAlign>, default: TextAlign) -> TextAlign {
    match a {
        Some(HtmlAlign::Center) => TextAlign::Center,
        Some(HtmlAlign::Right) => TextAlign::Right,
        Some(HtmlAlign::Left) => TextAlign::Left,
        None => default,
    }
}
pub(super) fn special(s: &Inline) -> bool {
    let a = &s.style;
    a.math.is_some() || a.image.is_some() || a.footnote.is_some() || a.kbd || a.script.is_some()
}
pub(super) fn display(s: &Inline) -> String {
    if s.style.line_break == Some(md::LineBreak::Soft) {
        " ".into()
    } else {
        s.text.replace('\n', " ")
    }
}
/// 行内代码包含两侧反引号，显示的字节从正文起算，不能让光标写进定界符。
pub(super) fn visible_range(s: &Inline, source: &str) -> Range<usize> {
    let r = s.source_range.clone();
    if s.style.code
        && !s.style.marker
        && let Some(raw) = source.get(r.clone())
        && raw.starts_with('`')
        && raw.len() > s.text.len()
    {
        let ticks = raw.len() - raw.trim_start_matches('`').len();
        if let Some(inner) = raw.get(ticks..raw.len().saturating_sub(ticks)) {
            let pad =
                usize::from(inner.len() == s.text.len() + 2 && inner.starts_with([' ', '\n']));
            let start = r.start + ticks + pad;
            if inner.len() == s.text.len() + 2 * pad {
                return start..start + s.text.len();
            }
        }
    }
    r
}
pub(super) struct Boxed {
    pub node: Div,
    pub width: f32,
    pub above: f32,
    pub below: f32,
}
#[derive(Default)]
struct Line {
    boxes: Vec<Boxed>,
    width: f32,
    above: f32,
    below: f32,
}
fn inset(align: TextAlign, room: f32) -> f32 {
    match align {
        TextAlign::Right => room.max(0.),
        TextAlign::Center => room.max(0.) * 0.5,
        _ => 0.,
    }
}
impl Line {
    fn push(&mut self, item: Boxed) {
        self.above = self.above.max(item.above);
        self.below = self.below.max(item.below);
        self.width += item.width;
        self.boxes.push(item);
    }
    fn finish(&mut self, out: &mut Div, width: f32, align: TextAlign) {
        if self.boxes.is_empty() {
            return;
        }
        let line = std::mem::take(self);
        let mut x = inset(align, width - line.width);
        let mut d = div()
            .relative()
            .w(px(width))
            .h(px((line.above + line.below).ceil()))
            .flex_none();
        for item in line.boxes {
            d = d.child(
                item.node
                    .absolute()
                    .left(px(x))
                    .top(px(line.above - item.above)),
            );
            x += item.width;
        }
        out.extend([d.into_any_element()]);
    }
}
impl Painter<'_> {
    pub(super) fn rich_run(&self, a: &InlineStyle, level: u8, len: usize) -> TextRun {
        let fmt = self.fmt;
        let t = fmt.t;
        let font = if a.code || a.kbd {
            &fmt.mono
        } else if level > 0 {
            &fmt.heading
        } else {
            &fmt.reading
        };
        let mut r = run(
            font,
            len,
            if a.marker {
                t.muted
            } else if a.code {
                mix(t.accent, t.ink, 0.34)
            } else if a.link.is_some() || a.footnote.is_some() {
                t.accent
            } else if level > 0 {
                Typography::heading(t, level).1
            } else {
                t.ink
            },
        );
        if level > 0 && !a.bold {
            r.font.weight = Typography::heading(t, level).0;
        } else if a.bold || a.footnote.is_some() {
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
        if a.link.is_some() || a.underline {
            r.underline = Some(gpui::UnderlineStyle {
                thickness: px(1.),
                color: None,
                wavy: false,
            });
        }
        if a.highlight || a.code {
            r.background_color = Some(
                if a.highlight {
                    mix(t.surface, t.accent, 0.21)
                } else {
                    t.soft
                }
                .into(),
            );
        }
        r
    }
    fn text_box(
        &self,
        text: &str,
        raw: Range<usize>,
        style: &InlineStyle,
        level: u8,
        em: f32,
    ) -> Boxed {
        let t = self.fmt.t;
        let note = style.footnote.as_ref().and_then(|label| {
            let file = self.file();
            let n = file.preview.md.as_ref()?.notes.get(label)?;
            n.number
        });
        let script = if note.is_some() {
            Some(ScriptPosition::Super)
        } else {
            style.script
        };
        let size = em
            * if script.is_some() {
                0.71
            } else if style.kbd {
                0.86
            } else {
                1.
            };
        let value = note.map(|n| n.to_string());
        let text = value.as_deref().unwrap_or(text);
        let leading = if note.is_some() || style.kbd {
            1.32
        } else {
            Typography::leading(level)
        };
        let h = (size * leading).ceil();
        let run = self.rich_run(style, level, text.len());
        let shape = self.w.text_system().shape_line(
            text.to_owned().into(),
            px(size),
            std::slice::from_ref(&run),
            None,
        );
        let advance = f32::from(shape.width);
        // 与 GPUI line::paint 的 padding_top + ascent 完全一致；文字上下标只偏移基线。
        let baseline = (h + f32::from(shape.ascent - shape.descent)) * 0.5;
        let shift = match script {
            Some(ScriptPosition::Super) => em * 0.39,
            Some(ScriptPosition::Sub) => -em * 0.22,
            None => 0.,
        };
        let pad = if style.kbd {
            6.
        } else if note.is_some() {
            4.
        } else {
            0.
        };
        let width = advance + pad * 2.;
        let mut node = div().w(px(width)).h(px(h)).px(px(pad)).child(self.line(
            text,
            raw.start,
            vec![run],
            vec![(0..text.len(), raw.clone(), style.link.clone())],
            LineStyle {
                width: advance + 0.6,
                em: size,
                leading,
                wrap: true,
                align: TextAlign::Left,
            },
        ));
        if style.kbd {
            node = node
                .bg(t.reading.map_or(mix(t.surface, t.muted, 0.09), |p| p.code))
                .border_1()
                .border_b_2()
                .border_color(mix(t.line, t.muted, 0.24))
                .rounded(px(5.));
        }
        if note.is_some() {
            let at = raw.start;
            let badge = node
                .id(("note-ref", at))
                .cursor_pointer()
                .bg(if self.lit(at) {
                    mix(t.accent, t.surface, 0.63)
                } else {
                    mix(t.surface, t.accent, 0.12)
                })
                .rounded(px(6.))
                .hover(move |d| d.bg(mix(t.accent, t.soft, 0.14)))
                .role(gpui::Role::Link)
                .aria_label(tr("脚注"));
            node = self.region(
                div().w(px(width)).h(px(h)).child(badge),
                raw,
                Some(Follow::Note(at)),
                (0., 0.),
            );
        }
        Boxed {
            node,
            width,
            above: baseline + shift,
            below: h - baseline - shift,
        }
    }
    pub(super) fn compose(&self, group: &[Inline], width: f32, level: u8, align: TextAlign) -> Div {
        let width = width.max(8.);
        let em = self.fmt.size * Typography::SCALE[level.min(6) as usize];
        let mut out = col().w_full().flex_none();
        let mut line = Line::default();
        let align = if group.len() == 1
            && let Some(img) = &group[0].style.image
        {
            alignment(
                self.reading()
                    .local(group[0].source_range.start)
                    .align
                    .or(img.align),
                TextAlign::Center,
            )
        } else {
            align
        };
        for span in group.iter().filter(|s| !s.style.hidden) {
            let a = &span.style;
            let raw = visible_range(span, self.file().buf.text());
            let mut text = display(span);
            if special(span) {
                let object = if let Some(m) = &a.math {
                    self.math_box(m, em, width)
                } else if let Some(img) = &a.image {
                    Some(self.image_box(img, raw.clone(), width, em))
                } else {
                    Some(self.text_box(&text, raw.clone(), a, level, em))
                };
                if let Some(item) = object {
                    if line.width + item.width > width {
                        line.finish(&mut out, width, align);
                    }
                    line.push(item);
                    continue;
                }
                text = self
                    .file()
                    .buf
                    .text()
                    .get(raw.clone())
                    .unwrap_or(&text)
                    .replace('\n', " ");
            }
            if text.is_empty() {
                continue;
            }
            // 只在与前一个对象共享首行时使用余宽。余下所有行一次性求边界，
            // 避免超长中文段落在每个折行点重新 shape 整段后缀。
            let mut offset = 0;
            while offset < text.len() {
                if line.width + em * 0.7 > width {
                    line.finish(&mut out, width, align);
                }
                let rest = &text[offset..];
                let mut ends = vec![];
                if let Ok(shaped) = self.w.text_system().shape_text(
                    rest.to_owned().into(),
                    px(em),
                    &[self.rich_run(a, level, rest.len())],
                    Some(px((width - line.width).max(8.))),
                    None,
                ) && let Some(shaped) = shaped.first()
                {
                    for boundary in &shaped.wrap_boundaries {
                        let i = shaped.unwrapped_layout.runs[boundary.run_ix].glyphs
                            [boundary.glyph_ix]
                            .index;
                        if i > 0 && i < rest.len() && rest.is_char_boundary(i) {
                            ends.push(offset + i);
                        }
                        if line.width > 0. {
                            break;
                        }
                    }
                }
                if ends.is_empty() || line.width == 0. {
                    ends.push(text.len());
                }
                for end in ends {
                    if end <= offset {
                        continue;
                    }
                    let r = if raw.len() == text.len() {
                        raw.start + offset..raw.start + end
                    } else {
                        raw.clone()
                    };
                    let item = self.text_box(&text[offset..end], r, a, level, em);
                    if line.width + item.width > width + 0.5 {
                        line.finish(&mut out, width, align);
                    }
                    line.push(item);
                    offset = end;
                    if end < text.len() {
                        line.finish(&mut out, width, align);
                    }
                }
            }
        }
        line.finish(&mut out, width, align);
        out
    }
}

#[test]
fn rendered_code_maps_to_inner_utf8_and_preserves_closing_marks() {
    for source in ["甲 `中文`", "**甲** 和 `` a`b ``"] {
        let doc = md::MarkdownDoc::for_editor(source);
        let BlockKind::Paragraph(spans) = &doc.blocks[0].kind else {
            panic!()
        };
        let code = spans.iter().find(|s| s.style.code).unwrap();
        let r = visible_range(code, source);
        assert_eq!(&source[r.clone()], code.text);
        assert!(text_editor::closes_inline(&source[r.end..]));
    }
    assert!(text_editor::closes_inline("**"));
    assert!(text_editor::closes_inline("](./guide.md)"));
    assert!(!text_editor::closes_inline("** 还有正文"));
}

#[test]
fn wrapped_alignment_and_soft_break() {
    assert_eq!(inset(TextAlign::Center, 36.), 18.);
    assert_eq!(inset(TextAlign::Right, 36.), 36.);
    let doc = md::MarkdownDoc::for_editor("甲\n乙  \n丙");
    let BlockKind::Paragraph(spans) = &doc.blocks[0].kind else {
        panic!()
    };
    assert_eq!(
        spans
            .iter()
            .filter(|s| s.style.line_break == Some(md::LineBreak::Hard))
            .count(),
        1
    );
    assert!(
        spans
            .iter()
            .any(|s| s.style.line_break == Some(md::LineBreak::Soft) && display(s) == " ")
    );
}
