//! 阅读块与源码逻辑行共享同一个变高列表。布局阶段只测量可见项和少量预读项，
//! paint 阶段只留下本帧命中信息，绝不把 GPUI 元素或字形缓存挂到整本书上。
use super::*;
use asakoview_text::{
    Block, BlockKind, HighlightState, SyntaxLang,
    markdown::{Alignment, CalloutKind, Inline},
};
use gpui::{ClipboardItem, ElementInputHandler, TextAlign, TextRun};
use std::{ops::Range, rc::Rc};
use syntax_theme::{run, syntax};
use text_editor::{Flow, Hit};
pub mod office;

/// 留白按已扣除侧栏和导航轨的可视宽度算；窄窗优先保证正文宽度。
pub fn reading_width(viewport: f32, pct: u8) -> f32 {
    let viewport = viewport.max(1.);
    let margin = (viewport * pct.min(35) as f32 / 100.).max(20.);
    (viewport - 2. * margin).max(320.).min(viewport)
}
pub fn column_width(viewport: f32, pct: u8, numbers: bool) -> f32 {
    let width = reading_width(viewport, pct);
    if numbers {
        width.min((viewport - 120.).max(320.))
    } else {
        width
    }
}
pub fn family(name: &str, default: &str) -> String {
    if name.trim().is_empty() {
        default.into()
    } else {
        name.to_owned()
    }
}
fn closing_fence(raw: &str) -> Option<&str> {
    raw.lines()
        .next_back()
        .filter(|l| l.starts_with("\u{60}\u{60}\u{60}") || l.starts_with("~~~"))
}
const HEADING_SCALE: [f32; 7] = [1., 1.94, 1.55, 1.31, 1.17, 1.08, 1.];
pub struct Format {
    pub id: TabId,
    pub width: f32,
    pub size: f32,
    pub mono: gpui::SharedString,
    pub reading: gpui::SharedString,
    pub heading: gpui::SharedString,
    pub wrap: bool,
    pub hanging: f32,
    pub t: Theme,
    pub view: gpui::WeakEntity<WorkspaceWindow>,
}
type Spans = Vec<(Range<usize>, Range<usize>, Option<String>)>;
pub struct Painter<'a> {
    pub fmt: &'a Format,
    pub flow: &'a Flow,
    probes: std::cell::RefCell<Vec<PathBuf>>,
    pub w: &'a mut Window,
    pub editing: bool,
    show_caret: bool,
    live: bool,
}
struct LineStyle {
    width: f32,
    em: f32,
    leading: f32,
    wrap: bool,
    align: TextAlign,
}
/// 两个指针只前进：跨折行的命中保留到下一行，首行直接二分跳过裁剪区上方。
fn intersect_hits<T>(
    hits: &[T],
    range: impl Fn(&T) -> &Range<usize>,
    cursor: &mut Option<usize>,
    row: Range<usize>,
    mut paint: impl FnMut(usize, Range<usize>),
) {
    let i = cursor.get_or_insert_with(|| hits.partition_point(|m| range(m).end <= row.start));
    while hits.get(*i).is_some_and(|m| range(m).end <= row.start) {
        *i += 1;
    }
    for (n, m) in hits
        .iter()
        .enumerate()
        .skip(*i)
        .take_while(|(_, m)| range(m).start < row.end)
    {
        let r = range(m);
        let part = row.start.max(r.start)..row.end.min(r.end);
        if !part.is_empty() {
            paint(n, part);
        }
    }
}

/// GPUI 取绘制顺序中第一个 index >= n 的字形。跨 run 也验证单调性，
/// 重复索引取第一个；双向/乱序排版完全交还 GPUI。只借用 run，不复制字形。
fn glyph_lookup(layout: &gpui::LineLayout) -> (bool, impl Fn(usize) -> Pixels + '_) {
    let runs: Vec<_> = layout
        .runs
        .iter()
        .filter(|r| !r.glyphs.is_empty())
        .collect();
    let sorted = runs
        .iter()
        .flat_map(|r| r.glyphs.iter().map(|g| g.index))
        .is_sorted();
    (sorted, move |n| {
        if !sorted {
            return layout.x_for_index(n);
        }
        let k = runs.partition_point(|r| r.glyphs.last().unwrap().index < n);
        runs.get(k).map_or(layout.width, |r| {
            let i = r.glyphs.partition_point(|g| g.index < n);
            r.glyphs[i].position.x
        })
    })
}

type Band = (Range<usize>, gpui::Rgba, bool);

fn hit_color(active: bool) -> gpui::Rgba {
    rgba(if active { 0xe58a28a0 } else { 0xe4a83c65 })
}

impl Painter<'_> {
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
        let caret = self.show_caret
            && head >= start
            && head <= spans.last().map_or(start + text.len(), |s| s.1.end);
        let x = if wrap { 0. } else { self.flow.x };
        let mut bands = vec![];
        let mut mapped = Vec::new();
        let monotone = spans.windows(2).all(|w| w[0].1.end <= w[1].1.start);
        let band = |bands: &mut Vec<Band>, r: Range<usize>, color: gpui::Rgba, underline: bool| {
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
                // 普通 Markdown 片段按原文排列，跳过与当前命中无关的片段。
                let first = if monotone {
                    spans.partition_point(|(_, b, _)| b.end <= r.start)
                } else {
                    0
                };
                for (a, b, _) in &spans[first..] {
                    if monotone && b.start >= r.end {
                        break;
                    }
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
        let id = self.fmt.id;
        let plain = spans.is_empty()
            || (spans.len() == 1
                && spans[0].0 == (0..text.len())
                && spans[0].1 == (start..start + text.len()));
        // 富文本先按源区间映射；普通行等到 paint 拿到真正的裁剪区再借用命中。
        if !plain && let Some((_, last, _)) = spans.last() {
            let hits = &self.flow.hits;
            let first = hits.partition_point(|m| m.range.end <= start);
            for (n, m) in hits
                .iter()
                .enumerate()
                .skip(first)
                .take_while(|(_, m)| m.range.start < last.end)
            {
                band(
                    &mut mapped,
                    m.range.clone(),
                    hit_color(n == self.flow.index),
                    false,
                );
            }
        }
        if let Some(r) = &self.flow.marked {
            band(&mut bands, r.clone(), t.accent, true);
        }
        band(
            &mut bands,
            self.flow.range(),
            gpui::Rgba {
                a: 0.25,
                ..t.accent
            },
            false,
        );
        let ordered = mapped
            .windows(2)
            .all(|w| w[0].0.start <= w[1].0.start && w[0].0.end <= w[1].0.end);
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
                        let flow = app(cx)
                            .sessions
                            .get(&id)
                            .and_then(TabEntry::flow)
                            .filter(|f| {
                                plain
                                    && f.hits
                                        .get(f.hits.partition_point(|m| m.range.end <= start))
                                        .is_some_and(|m| m.range.start < start + line.len())
                            });
                        if flow.is_some()
                            || !mapped.is_empty()
                            || !bands.is_empty()
                            || !capsules.is_empty()
                        {
                            let clip = w.content_mask().bounds;
                            let first = ((clip.top() - origin.y) / h).floor() as usize;
                            let end = (((clip.bottom() - origin.y) / h).ceil() as usize)
                                .min(line.wrap_boundaries.len() + 1);
                            let layout = &line.unwrapped_layout;
                            let boundary = |i: usize| {
                                line.wrap_boundaries.get(i).map_or(line.len(), |p| {
                                    layout.runs[p.run_ix].glyphs[p.glyph_ix].index
                                })
                            };
                            let (sorted, locate) = glyph_lookup(layout);
                            let mut cursor = None;
                            let mut left = first.checked_sub(1).map_or(0, boundary);
                            let mut x0 = locate(left);
                            for i in first..end {
                                let right = boundary(i);
                                let x1 = locate(right);
                                let pos = |n| {
                                    if n == left {
                                        px(0.)
                                    } else if n == right {
                                        x1 - x0
                                    } else {
                                        locate(n) - x0
                                    }
                                };
                                let top = h * i as f32;
                                let start_cap = capsules.partition_point(|r| r.end <= left);
                                for r in &capsules[start_cap..] {
                                    if r.start >= right {
                                        break;
                                    }
                                    let lo = r.start.max(left);
                                    let hi = r.end.min(right);
                                    if lo < hi {
                                        let cap = Bounds::new(
                                            origin + point(pos(lo) - px(2.), top + px(3.)),
                                            size(pos(hi) - pos(lo) + px(4.), h - px(6.)),
                                        );
                                        w.paint_quad(gpui::fill(cap, t.soft).corner_radii(px(5.)));
                                    }
                                }
                                let mut paint = |l, r, color: gpui::Rgba, underline| {
                                    if l >= r {
                                        return;
                                    }
                                    let (y, thick) = if underline {
                                        (h - px(4.), px(1.5))
                                    } else {
                                        (px(0.), h)
                                    };
                                    let x = pos(l);
                                    w.paint_quad(gpui::fill(
                                        Bounds::new(
                                            origin + point(x, top + y),
                                            size(pos(r) - x, thick),
                                        ),
                                        color,
                                    ));
                                };
                                if !sorted {
                                    cursor = None;
                                }
                                if let Some(f) = flow {
                                    let row = start + left..start + right;
                                    let first =
                                        f.hits.partition_point(|m| m.range.end <= row.start);
                                    for (n, m) in f
                                        .hits
                                        .iter()
                                        .enumerate()
                                        .skip(first)
                                        .take_while(|(_, m)| m.range.start < row.end)
                                    {
                                        paint(
                                            m.range.start.max(row.start) - start,
                                            m.range.end.min(row.end) - start,
                                            hit_color(n == f.index),
                                            false,
                                        );
                                    }
                                } else if ordered {
                                    intersect_hits(
                                        &mapped,
                                        |m| &m.0,
                                        &mut cursor,
                                        left..right,
                                        |n, part| {
                                            paint(part.start, part.end, mapped[n].1, false);
                                        },
                                    );
                                } else {
                                    for (range, color, _) in &mapped {
                                        paint(
                                            left.max(range.start),
                                            right.min(range.end),
                                            *color,
                                            false,
                                        );
                                    }
                                }
                                // 富文本搜索层、IME 下划线、选区保持原覆盖顺序。
                                for (range, color, underline) in &bands {
                                    paint(
                                        left.max(range.start),
                                        right.min(range.end),
                                        *color,
                                        *underline,
                                    );
                                }
                                left = right;
                                x0 = x1;
                            }
                        }
                        let _ = line.paint(origin, h, TextAlign::Left, None, w, cx);
                        let hit = Hit {
                            cell: None,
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
        let em = fmt.size * HEADING_SCALE[level.min(6) as usize];
        let mut out = col().w_full().flex_none();
        for group in spans.split(|s| s.text == "\n") {
            let mut value = String::new();
            let mut runs = vec![];
            let mut map = vec![];
            for s in group {
                let a = &s.style;
                let from = value.len();
                if a.image.is_some() {
                    value.push_str(&trf!("〔图片 · {}〕", s.text));
                } else if s.text.contains('\n') {
                    value.push_str(&s.text.replace('\n', " "));
                } else {
                    value.push_str(&s.text);
                }
                map.push((from..value.len(), s.source_range.clone(), a.link.clone()));
                let font = if a.code {
                    &fmt.mono
                } else if level > 0 {
                    &fmt.heading
                } else {
                    &fmt.reading
                };
                let mut r = run(
                    font,
                    value.len() - from,
                    if a.marker {
                        t.muted
                    } else if a.link.is_some() || a.code || a.footnote.is_some() {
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
    /// 块标记悬挂在排版列之外，不参与正文折行。标题显露 # 时，首字的基线、
    /// x 坐标与行宽都不变。列表用原来 35px 的标记槽，引用用左侧内边距。
    fn marker(&self, raw: &str, at: usize, width: f32, height: f32) -> Div {
        let em = (self.fmt.size * 0.77).min(width / (raw.chars().count().max(1) as f32 * 0.62));
        self.line(
            raw,
            at,
            vec![run(&self.fmt.mono, raw.len(), self.fmt.t.muted)],
            vec![],
            LineStyle {
                width,
                em,
                leading: height / em,
                wrap: true,
                align: TextAlign::Right,
            },
        )
    }
    fn live_prose(
        &self,
        b: &Block,
        spans: &[Inline],
        width: f32,
        level: u8,
        file: &TextFile,
    ) -> Div {
        if !self.live {
            return self.prose(spans, width, level, TextAlign::Left);
        }
        let source = file.buf.text();
        let local = source;
        let range = b.source_range.clone();
        let mut start = range.start;
        let mut lines = col().w_full().flex_none();
        let mut groups = spans.split(|s| s.text == "\n");
        for raw in local[range].split_terminator('\n') {
            let group = groups.next().unwrap_or_default();
            let end = start + raw.len();
            // 紧凑列表中的 Paragraph 区间有时只覆盖正文。把紧贴正文的强调符也计入。
            let line_start = local[..start].rfind('\n').map_or(0, |p| p + 1);
            let mut left = start;
            let mut right = end;
            if level > 0 {
                left += raw.len() - raw.trim_start_matches('#').trim_start().len();
            } else {
                if let Some(rest) = raw.strip_prefix('>') {
                    left += raw.len() - rest.trim_start().len();
                }
                let syntax = |ch: char| matches!(ch, '*' | '_' | '~' | '=' | '[' | ']');
                left -= local[line_start..left]
                    .chars()
                    .rev()
                    .take_while(|c| syntax(*c))
                    .count();
                right += local[right..].chars().take_while(|c| syntax(*c)).count();
                // 紧凑列表末尾的空格不在解析器的文本事件里，但光标可以落在它之后。
                right += local[right..]
                    .bytes()
                    .take_while(|b| matches!(b, b' ' | b'\t'))
                    .count();
            }
            let revealed = asakoview_text::markdown::reveal_line(local, left..right, group);
            let mut row = self
                .prose(&revealed, width, level, TextAlign::Left)
                .relative();
            let prefix = &local[line_start..left];
            if !prefix.is_empty() && (level > 0 || prefix.trim() == ">") {
                let marker = self.marker(
                    prefix,
                    line_start,
                    if level > 0 { self.fmt.hanging } else { 15. },
                    (self.fmt.size
                        * HEADING_SCALE[level as usize]
                        * if level == 0 { 1.88 } else { 1.5 })
                    .ceil(),
                );
                row = row.child(marker.absolute().right(gpui::relative(1.)).top_0());
            }
            lines = lines.child(row);
            start = end + 1;
        }
        lines
    }
    fn block(&self, b: &Block, width: f32, file: &TextFile) -> Div {
        let fmt = self.fmt;
        let t = fmt.t;
        let em = fmt.size;
        match &b.kind {
            BlockKind::LiteralLine => {
                let r = b.source_range.clone();
                let raw = &file.buf.text()[r.clone()];
                self.line(
                    raw,
                    r.start,
                    vec![run(&fmt.reading, raw.len(), t.ink)],
                    vec![],
                    LineStyle {
                        width,
                        em,
                        leading: if raw.is_empty() { 1.3 } else { 1.88 },
                        wrap: true,
                        align: TextAlign::Left,
                    },
                )
            }
            BlockKind::Heading { level, content } => self
                .live_prose(b, content, width, *level, file)
                .pt(px(em * 0.72))
                .when(*level <= 2, |d| {
                    d.pb(px(em * 0.48)).border_b_1().border_color(t.line)
                }),
            BlockKind::Paragraph(spans) => self.live_prose(b, spans, width, 0, file),
            BlockKind::Rule if self.live => self.live_prose(b, &[], width, 0, file),
            BlockKind::Rule => div().my_3().bg(t.line).h(px(1.)).w_full(),
            BlockKind::BlockQuote { callout, blocks } => {
                let (color, title) = match callout {
                    Some(c) => {
                        let (tone, caption) = match c.kind {
                            CalloutKind::Tip => (0x489878, tr("提示")),
                            CalloutKind::Important => (0x9573bf, tr("重要")),
                            CalloutKind::Warning => (0xc68c2c, tr("注意")),
                            CalloutKind::Caution => (0xc15c56, tr("警告")),
                            CalloutKind::Note => (0x4c8aae, tr("笔记")),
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
                        let line_start = item.source_range.start;
                        let content = item.blocks.first().map(|b| b.source_range.start);
                        // 不把整张列表一起切成源码。只有光标进入前缀才露出该项的原始标记。
                        if self.live
                            && self.flow.head >= line_start
                            && self.flow.head < content.unwrap_or(item.source_range.end)
                        {
                            let from = item.source_range.start;
                            let raw = &file.buf.text()[from..];
                            let marker = if let Some(task) = &item.task {
                                task.source_range.end - from
                            } else {
                                raw.find(char::is_whitespace).unwrap_or(0)
                            };
                            let n =
                                marker + raw[marker..].chars().take_while(|c| *c == ' ').count();
                            mark = mark.child(self.marker(&raw[..n], from, 35., em * 1.88));
                        } else if let Some(task) = &item.task {
                            let task = task.clone();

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
                        let mut body =
                            col().flex_1().min_w_0().gap_1().children(
                                item.blocks.iter().map(|b| self.block(b, width - 35., file)),
                            );
                        if item.blocks.is_empty() {
                            let tail = file.buf.text()[line_start..]
                                .split('\n')
                                .next()
                                .unwrap()
                                .len();
                            body = body.child(self.line(
                                "",
                                line_start + tail,
                                vec![],
                                vec![],
                                LineStyle {
                                    width: width - 35.,
                                    em,
                                    leading: 1.88,
                                    wrap: true,
                                    align: TextAlign::Left,
                                },
                            ));
                        }
                        let mut group = col().w_full();
                        if i > 0 {
                            // 松散列表内部的空行不属于任何段落，但仍是可点击、可输入的行。
                            let text = file.buf.text();
                            let prev = items[i - 1].source_range.start;
                            let end = prev + text[prev..line_start].trim_end().len();
                            let first = file.buf.line_of(end) + 1;
                            for row in first..file.buf.line_of(line_start) {
                                let range = file.buf.line_range(row).unwrap();
                                let raw = &text[range.clone()];
                                group = group.child(self.line(
                                    raw,
                                    range.start,
                                    vec![run(&fmt.reading, raw.len(), t.ink)],
                                    vec![],
                                    LineStyle {
                                        width,
                                        em,
                                        leading: 1.3,
                                        wrap: true,
                                        align: TextAlign::Left,
                                    },
                                ));
                            }
                        }
                        group.child(row().items_start().child(mark).child(body))
                    }))
            }
            BlockKind::CodeBlock { language, code } => {
                let lang =
                    SyntaxLang::from_label(language.split_whitespace().next().unwrap_or_default());
                let mut state = HighlightState::default();
                let copy = code.clone();
                let range = b.source_range.clone();
                let mut source = range.start;
                let raw = file.buf.text().get(range.clone()).unwrap_or("");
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
                            .child(if self.live && source > range.start {
                                self.marker(
                                    raw.lines().next().unwrap_or_default(),
                                    range.start,
                                    (width - 140.).clamp(60., 160.),
                                    35.,
                                )
                            } else {
                                div()
                                    .font_family(fmt.mono.clone())
                                    .text_size(ui_size(12.))
                                    .child(if language.is_empty() {
                                        "text".into()
                                    } else {
                                        language.clone()
                                    })
                            })
                            .child(div().flex_1())
                            .child(
                                row()
                                    .id(("copy-code", range.start))
                                    .gap_1()
                                    .rounded_md()
                                    .px_2()
                                    .py_1()
                                    .cursor_pointer()
                                    .hover(move |r| r.bg(t.soft).text_color(t.accent))
                                    .child(icon("copy", 13.))
                                    .child(tr("复制代码"))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click({
                                        let view = fmt.view.clone();
                                        move |_, _, cx| {
                                            crate::state(cx).next_copy();
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy.clone(),
                                            ));
                                            let _ = view
                                                .update(cx, |v, cx| v.notify(tr("已复制代码"), cx));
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
                    .when_some(closing_fence(raw).filter(|_| self.live), |d, fence| {
                        let at = range.start + raw.trim_end_matches('\n').len() - fence.len();
                        d.relative().child(
                            self.marker(fence, at, 28., 14.)
                                .absolute()
                                .bottom_0()
                                .right(px(15.)),
                        )
                    })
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
                                let projected;
                                let sp = if self.live
                                    && let (Some(a), Some(z)) = (sp.first(), sp.last())
                                {
                                    let local = file.buf.text();
                                    let start = a.source_range.start;
                                    let end = z.source_range.end;
                                    let first =
                                        local[..start].rfind(['|', '\n']).map_or(0, |p| p + 1);
                                    let last = local[end..]
                                        .find(['|', '\n'])
                                        .map_or(local.len(), |n| end + n);
                                    let pad = local[first..start].trim_start().len();
                                    let tail = local[end..last].trim_end().len();
                                    projected = asakoview_text::markdown::reveal_line(
                                        local,
                                        start - pad..end + tail,
                                        sp,
                                    );
                                    &projected
                                } else {
                                    sp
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
                    .and_then(|doc| illustration_path(doc, url));
                let label = if alt.trim().is_empty() {
                    tr("插图暂不可用").to_string()
                } else {
                    trf!("插图　·　{alt}", [alt])
                };
                let d = col()
                    .rounded_lg()
                    .bg(t.chrome)
                    .p_3()
                    .text_color(t.muted)
                    .overflow_hidden();
                if let Some(path) = path.filter(|p| {
                    let mut cache = file.preview.illustrations.borrow_mut();
                    *cache.entry(p.clone()).or_insert_with(|| {
                        self.probes.borrow_mut().push(p.clone());
                        None
                    }) == Some(true)
                }) {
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
                        .filter(|s| !s.is_empty());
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
    fn text_item(&mut self, s: &TextSession, i: usize) -> Div {
        let f = s.file.borrow();
        let fmt = self.fmt;
        let b = f.display(s.mode);
        let prose = s.mode == ViewMode::Reading
            && f.kind != DocumentKind::Code
            && !f.block.is_some_and(|b| b.binary)
            && (f.kind != DocumentKind::PlainText || f.lang == SyntaxLang::Plain);
        let width = fmt.width;
        let mut body = col()
            .flex_none()
            .w(px(width))
            .when(prose && f.kind == DocumentKind::PlainText, |d| {
                d.mb(px(fmt.size * 0.42))
            });
        self.live = s.inline.as_ref().is_some_and(|e| e.index == i) && s.flow.range().is_empty();
        if let Some(m) = s.markdown(&f) {
            if let Some(block) = m.blocks.get(i) {
                body = body.child(self.block(block, width, &f));
            }
        } else if let Some(line) = b.line(i) {
            let start = b.line_start(i).unwrap();
            if prose && let Some(book) = &f.office {
                body = body.child(match &book.layout {
                    asakoview_office::Layout::Word(paras) => self.word(paras.get(i), line, start),
                    asakoview_office::Layout::Workbook(_) => {
                        self.grid_row(s, book.sheet(i).unwrap(), i, line, start)
                    }
                });
            } else if prose && f.kind == DocumentKind::PlainText {
                let heading = f
                    .preview
                    .outline
                    .binary_search_by_key(&i, |o| o.line)
                    .is_ok();
                // 纯文本逻辑行没有内嵌换行或富文本映射，省去 Inline、replace 和拼接副本。
                let font = if heading { &fmt.heading } else { &fmt.reading };
                let mut r = run(font, line.len(), fmt.t.ink);
                if heading {
                    r.font.weight = FontWeight::BOLD;
                }
                body = body.child(self.line(
                    line,
                    start,
                    vec![r],
                    vec![],
                    LineStyle {
                        width,
                        em: fmt.size * if heading { HEADING_SCALE[2] } else { 1. },
                        leading: if heading { 1.5 } else { 1.88 },
                        wrap: true,
                        align: TextAlign::Left,
                    },
                ));
            } else {
                let state = f.preview.states.get(i).copied().unwrap_or_default();
                body = body.child(if s.mode == ViewMode::Reading {
                    let mut state = state;
                    self.line(
                        line,
                        start,
                        syntax(line, f.lang, &mut state, &fmt.mono, fmt.t),
                        vec![],
                        LineStyle {
                            width,
                            em: fmt.size,
                            leading: 1.7,
                            wrap: fmt.wrap,
                            align: TextAlign::Left,
                        },
                    )
                } else {
                    self.numbered(line, start, i + 1, Some((f.lang, state)), width)
                });
            }
        }
        row()
            .w_full()
            .justify_center()
            .when(i == 0 && f.kind != DocumentKind::Workbook, |d| {
                d.pt(px(if prose { 30. } else { 14. }))
            })
            .child(body)
    }
}

/// 行号直接使用正文绘制留下的首个命中基线。表格多列、软换行或悬挂语法不重复编号。
fn paint_numbers(
    id: TabId,
    b: Bounds<Pixels>,
    column: f32,
    t: Theme,
    w: &mut Window,
    cx: &mut App,
) {
    let s = tab(cx, id).text().unwrap();
    let file = s.file.clone();
    let current = s.inline.as_ref().map(|_| s.flow.head);
    let file = file.borrow();
    let buf = file.display(s.mode);
    let geometry = s.flow.geometry.clone();
    let mut prev = None;
    let mono = text_view::family(&window_prefs(w, cx).fonts.mono_font, "Consolas").into();
    for h in geometry.borrow().iter() {
        let row = buf.line_of(h.start);
        if prev == Some(row) {
            continue;
        }
        prev = Some(row);
        let label = (row + 1).to_string();
        let ink = if current.is_some_and(|n| buf.line_of(n) == row) {
            t.accent
        } else {
            mix(t.surface, t.muted, 0.76)
        };
        let line = w.text_system().shape_line(
            label.clone().into(),
            px(11.),
            &[run(&mono, label.len(), ink)],
            None,
        );
        let x =
            b.left() + px(((f32::from(b.size.width) - column) / 2. - 88.).max(36.)) - line.width;
        let _ = line.paint(point(x, h.origin.y), h.height, TextAlign::Left, None, w, cx);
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
            s.flow.brake();
            s.mode = if s.mode == ViewMode::Reading {
                ViewMode::Source
            } else {
                ViewMode::Reading
            };
            s.inline = None;
            s.flow.marked = None;
            s.flow.clear_search();
            if f.preview.pretty.is_some() && (f.fresh() || f.projecting) {
                let convert = |i| f.preview.json.map(i, s.mode == ViewMode::Source);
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
                s.plan.clear();
                s.source.active = true;
                s.source.flow.reset(s.meta.pages.len(), i);
                if self.drawer != tree::DRAWER {
                    self.drawer = 0;
                }
            }
        }
        self.last_hud_page = None;
        self.hud_state = Default::default();
        state(cx).cache.dirty = true;
        self.hook(id, asakoview_plugin::Hook::ModeChange, w, cx);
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
        let c = prefs_mut(cx);
        c.content_font_size = reading_size(c.content_font_size, delta);
        app(cx).save();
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
                if old == Modal::None {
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
                    if tab(cx, id).pdf().is_some_and(|s| s.source.active) {
                        self.copy_source(id, cx);
                        return true;
                    }
                    let value = tab(cx, id).selection();
                    if value.is_empty() {
                        return true;
                    }
                    state(cx).next_copy();
                    cx.write_to_clipboard(ClipboardItem::new_string(value));
                    if cmd == Copy {
                        self.notify(tr("已复制选中文字"), cx);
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
                if let Some(s) = tab_mut(cx, id).text_mut()
                    && !s.editable()
                {
                    let file = s.file.clone();
                    s.bind_inline(&file.borrow());
                }
                let range = tab(cx, id).flow().unwrap().range();
                if !text_editor::replace(id, range, &value, false, cx)
                    && tab(cx, id).text().is_some()
                {
                    self.notify(
                        tr("无法编辑：请检查工作表保护和粘贴范围，不能跨表或超出当前行列"),
                        cx,
                    );
                }
            }
            All => {
                let e = tab_mut(cx, id);
                if let Some(s) = e.text_mut() {
                    let file = s.file.clone();
                    let f = file.borrow();
                    let buf = f.display(s.mode);
                    // 工作簿的缓冲包含所有可见表，Ctrl+A 仅作用于当前工作表。
                    let range = f
                        .office
                        .as_ref()
                        .and_then(|book| book.sheet(buf.line_of(s.flow.head)))
                        .map(|sheet| {
                            let last = sheet.start + sheet.rows.len() - 1;
                            buf.line_start(sheet.start).unwrap()..buf.line_range(last).unwrap().end
                        })
                        .unwrap_or(0..buf.text().len());
                    s.flow.anchor = range.start;
                    s.flow.move_to(range.end, true);
                    s.bind_inline(&f);
                    w.notify_text_selection_changed(&self.focus);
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
            .text_size(px(12. * prefs(cx).ui_font_scale))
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
        let labels = tab(cx, id).mode_labels();
        for (label, on) in [(labels[0], reading), (labels[1], !reading)] {
            let button = row()
                .id(label)
                .min_w(px(46.))
                .px_2()
                .whitespace_nowrap()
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
                .tooltip(move |_, cx| {
                    cx.new(|_| Tip::shortcut(trf!("切换{} / {}", labels[0], labels[1]), "Ctrl+E"))
                        .into()
                })
                .child(label);
            pill = pill.child(button);
        }
        pill
    }
    pub fn flow_toolbar(&self, id: TabId, mut left: Div, w: &Window, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let wide = w.viewport_size().width > px(840.);
        if let Some(s) = tab(cx, id).text()
            && s.file.borrow().office.is_none()
        {
            let lang = s.file.borrow().lang;
            let label = if wide {
                syntax_theme::label(lang)
            } else {
                tr("语法")
            };
            left = left.child(
                row()
                    .id("syntax-picker")
                    .h(px(28.))
                    .px_2()
                    .gap_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(move |s| s.bg(t.soft))
                    .text_size(ui_size(12.))
                    .child(label)
                    .child(icon("down", 13.))
                    .tooltip(|_, cx| cx.new(|_| Tip::text(tr("代码语言与配色").into())).into())
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.finish_block(cx);
                        this.modal = Modal::Syntax(None);
                        w.focus(&this.focus, cx);
                        cx.notify();
                    })),
            );
        }
        if self.supports(Cmd::SvgPreview, cx) {
            left = left.child(self.button(
                "picture",
                tr("在新标签预览 SVG"),
                Cmd::SvgPreview,
                false,
                cx,
            ));
        }
        if tab(cx, id).pdf().is_some() {
            left = left.child(self.text_chip(tr("导出纯文本…"), Cmd::ExportText, false, cx));
        } else {
            left =
                left.child(self.button("save", tr("保存|Ctrl+S"), Cmd::SaveText(false), false, cx));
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
                tr("全文搜索|Ctrl+F"),
                Cmd::Search,
                self.find_open(cx),
                cx,
            ))
            .when(
                app(cx)
                    .mods
                    .catalog
                    .commands(asakoview_plugin::Placement::Toolbar)
                    .next()
                    .is_some(),
                |d| {
                    d.child(self.button(
                        "down",
                        tr("工具栏 Mod 命令"),
                        Cmd::Extensions(asakoview_plugin::Placement::Toolbar),
                        false,
                        cx,
                    ))
                },
            )
            .child(self.button(
                "minimap",
                if prefs(cx).minimap_rail {
                    tr("切换常规滚动条")
                } else {
                    tr("切换文本缩略图条")
                },
                Cmd::Minimap,
                prefs(cx).minimap_rail,
                cx,
            ))
            .child(self.button("keys", tr("命令面板|Ctrl+K"), Cmd::Palette, false, cx))
            .child(self.theme_button(cx))
            .when(wide, |d| {
                d.child(self.button("puzzle", tr("插件与 Mod"), Cmd::Mods, false, cx))
            })
            .child(self.button("settings", tr("阅读设置|Ctrl+,"), Cmd::Settings, false, cx))
            .child(self.bare_button(cx))
            .child(self.button("focus", tr("纯净阅读|F11"), Cmd::Clean, self.clean, cx))
    }
    fn flow_hud(&self, id: TabId, width: f32, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let e = tab(cx, id);
        let f = e.flow().unwrap();
        let c = prefs(cx);
        let (status, extra) = if let Some(s) = e.text() {
            let file = s.file.borrow();
            let st = &file.preview.stats;
            let (r, col) = file.display(s.mode).byte_to_line_col(f.head);
            if let Some(book) = &file.office
                && file.kind == DocumentKind::Workbook
            {
                (
                    office::status(book, &file.buf, f.head).unwrap_or_default(),
                    tr("Tab 换列 · Enter 换行").into(),
                )
            } else {
                (
                    format!("{}:{} ", r + 1, col + 1),
                    trf!("{} 字符 · {} 汉字", st.chars, st.han),
                )
            }
        } else {
            let s = e.pdf().unwrap();
            (
                trf!("只读　{} / {}", s.source.current() + 1, s.meta.pages.len()),
                tr("PDF 文字层").into(),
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
                    .when(width > 630., |d| {
                        d.child(self.text_chip(
                            e.mode_labels()[usize::from(e.mode() == ViewMode::Source)],
                            Cmd::Mode,
                            false,
                            cx,
                        ))
                    })
                    .when(width > 840., |d| d.child(div().px_2().child(extra)))
                    .when_some(
                        e.text().filter(|s| s.file.borrow().office.is_none()),
                        |d, s| {
                            let file = s.file.borrow();
                            let format = &file.format;
                            let anchor = self.encoding_anchor.clone();
                            d.child(
                                row()
                                    .relative()
                                    .child(self.text_chip(
                                        format!("{} ▾", format.encoding.short_label()),
                                        Cmd::Encoding(EncodingMode::Convert),
                                        matches!(self.modal, Modal::EncodingMenu(_)),
                                        cx,
                                    ))
                                    .child(self.text_chip(
                                        if format.mixed_endings.is_empty() {
                                            format.line_ending.label()
                                        } else {
                                            tr("混合")
                                        },
                                        Cmd::Encoding(EncodingMode::Convert),
                                        false,
                                        cx,
                                    ))
                                    .child(
                                        gpui::canvas(|_, _, _| (), move |b, _, _, _| anchor.set(b))
                                            .absolute()
                                            .inset_0(),
                                    ),
                            )
                        },
                    )
                    .when(width > 540., |d| d.child(div().px_1().child(status)))
                    .child(self.text_chip(
                        if c.source_word_wrap {
                            tr("自动换行")
                        } else {
                            tr("不换行")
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
        let width = (self.pane_width(id, w)
            - self.sidebar_width()
            - self.flow_rail_width(id, cx)
            - self.find_width)
            .max(1.);
        let flow = tab_mut(cx, id).flow_mut().unwrap();
        if flow.motion.running() {
            let dy = flow.motion.frame(frame.now);
            flow.list.scroll_by(px(dy));
            if flow.motion.running() {
                w.request_animation_frame();
            }
        }
        let t = theme(cx);
        let pdf = tab(cx, id).pdf().is_some();
        if pdf {
            pdf_source_view::prepare(id, cx);
        }
        let base = prefs(cx).content_font_size;
        let flow = tab_mut(cx, id).flow_mut().unwrap();
        let size = if self.frame.bare {
            let zoom = flow.zoom * f64::from(self.flow_scale(w));
            flow.bare_zoom = Some(zoom);
            (base * zoom as f32).clamp(5., 160.)
        } else {
            if let Some(zoom) = flow.bare_zoom.take() {
                flow.zoom = zoom;
                flow.display_size = None;
            }
            flow.animate((base * flow.zoom as f32).clamp(5., 160.), frame)
        };
        let c = prefs(cx);
        let reading = !pdf && tab(cx, id).mode() == ViewMode::Reading;
        let grid = reading
            && tab(cx, id)
                .text()
                .is_some_and(|s| s.file.borrow().kind == DocumentKind::Workbook);
        let numbers = reading && !grid && c.reading_line_numbers;
        let column = if pdf || reading && !grid {
            column_width(width, c.reading_margin_pct, numbers)
        } else {
            width
        };
        let fmt = Format {
            id,
            width: column,
            hanging: ((width - column) / 2. - if numbers { 40. } else { 0. }).clamp(16., 80.),
            size,
            wrap: c.source_word_wrap,
            mono: family(&c.fonts.mono_font, "Consolas").into(),
            reading: family(&c.fonts.reading_font, "Microsoft YaHei").into(),
            heading: family(&c.fonts.heading_font, "Microsoft YaHei UI").into(),
            t,
            view: cx.weak_entity(),
        };
        let progress = !self.frame.bare;
        let input_ready = self.nav.reading() == Some(id)
            && !pdf
            && self.modal == Modal::None
            && self.closing.is_none();
        if grid {
            office::follow(tab_mut(cx, id).text_mut().unwrap(), column, size);
        }
        let editing = self.nav.reading() == Some(id)
            && self.modal == Modal::None
            && self.closing.is_none()
            && tab(cx, id).text().is_some_and(TextSession::editable);
        let focused = editing && w.is_window_active() && self.focus.is_focused(w);
        // 不为闪烁跑常驻动画。每次只预约下一次明暗切换，离开编辑或窗口失焦即停。
        let mut show_caret = focused;
        if let Some(flow) = tab_mut(cx, id).flow_mut() {
            if !focused || !flow.range().is_empty() || flow.marked.is_some() {
                flow.blink_timer = None;
                show_caret &= flow.range().is_empty();
            } else {
                let ms = flow.blink_start.elapsed().as_millis() as u64;
                show_caret = ms % 1060 < 530;
                if flow.blink_timer.is_none() {
                    let timer = cx.spawn(async move |_, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(530 - ms % 530))
                            .await;
                        cx.update(|cx| {
                            if let Some(entry) = state(cx).sessions.get_mut(&id) {
                                let owner = entry.owner;
                                if let Some(flow) = entry.flow_mut() {
                                    flow.blink_timer = None;
                                    cx.notify(owner);
                                }
                            }
                        });
                    });
                    tab_mut(cx, id).flow_mut().unwrap().blink_timer = Some(timer);
                }
            }
        }
        // 利用上次排版的光标矩形定位选区操作；只读几何信息，直到用户点击
        // 才提取选区文本。滚动、拖选和输入法组合期间不遮挡正文。
        let selection = tab(cx, id).flow().and_then(|flow| {
            if self.nav.reading() != Some(id)
                || self.modal != Modal::None
                || self.drag.is_some()
                || flow.range().is_empty()
                || flow.marked.is_some()
                || flow.motion.running()
                || !prefs(cx).show_selection_bar
            {
                return None;
            }
            let b = flow.list.viewport_bounds();
            let caret = flow.caret(flow.head)?;
            if !b.contains(&caret.origin) {
                return None;
            }
            let top = if caret.top() - b.top() > px(48.) {
                caret.top() - b.top() - px(46.)
            } else {
                caret.bottom() - b.top() + px(6.)
            };
            let left = (caret.left() - b.left() - px(39.))
                .clamp(px(0.), (b.size.width - px(82.)).max(px(0.)));
            Some(
                row()
                    .absolute()
                    .top(top)
                    .left(left)
                    .bg(t.elevated)
                    .occlude()
                    .rounded_md()
                    .border_1()
                    .border_color(t.line)
                    .shadow_md()
                    .p_1()
                    .child(self.button_in(
                        anim::IconId("selection", "copy", 0),
                        tr("复制|Ctrl+C"),
                        Cmd::Copy,
                        false,
                        cx,
                    ))
                    .child(self.button_in(
                        anim::IconId("selection", "web", 0),
                        tr("用 Bing 搜索所选文字 ↗"),
                        Cmd::WebSearch,
                        false,
                        cx,
                    )),
            )
        });
        let flow = tab_mut(cx, id).flow_mut().unwrap();
        // GPUI 每帧自动布局可见项，宽度变化也会自动清空测量缓存。
        // 只在字号动画落定后更新离屏高度，避免每帧遍历整本书的 SumTree。
        let metrics = (fmt.width, fmt.size, fmt.wrap);
        if metrics != flow.metrics
            && !flow.display_size.as_ref().is_some_and(anim::Tween::running)
            && !self.ui.rail.running()
            && !self.ui.drawer.running()
            && !matches!(self.drag, Some(Drag::Margin(_)))
        {
            if flow.metrics.1 > 0. && f32::from(flow.list.viewport_bounds().size.width) == width {
                flow.list.remeasure();
            }
            flow.metrics = metrics;
            flow.x = 0.;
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
            if grid && let Some(book) = &f.office {
                page = page.child(office::controls(id, s, book, column, size, cx));
            }
            if let Some(info) = &f.fallback {
                // 兼容按钮也会保留原始诊断入口；窄窗直接点击提示即可打开。
                page = page.child(
                    div()
                        .id("fallback-cause")
                        .px_4()
                        .py_2()
                        .bg(t.soft)
                        .text_color(t.accent)
                        .cursor_pointer()
                        .child(info.hint())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.modal = Modal::Trial;
                            cx.notify();
                        })),
                );
            }
            let hint = if f.block.is_some() {
                Some(tr(
                    "仅显示当前分段，原文件已保护。点击顶部的分段按钮跳转或切换阅读方式。",
                ))
            } else if f.format.lossy {
                Some(tr(
                    "解码存在替换字符，原文件已保护。请点击底栏编码重新打开，或另存副本。",
                ))
            } else if reading && f.preview.pretty.is_some() {
                // JSON 还在输入、暂缺引号或逗号时保持原有版面。离开编辑且仍无效才展示原文提示。
                None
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
        }
        let focus = self.focus.clone();
        let input = self.text_input.clone();
        let view = cx.weak_entity();
        let viewport = div()
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .cursor(if matches!(self.drag, Some(Drag::FlowPan(..))) {
                CursorStyle::ClosedHand
            } else if self.space {
                CursorStyle::OpenHand
            } else {
                CursorStyle::IBeam
            })
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, e, w, cx| this.press_text(id, e, w, cx)),
            )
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
                    let mut painter = Painter {
                        fmt: &fmt,
                        flow: e.flow().unwrap(),
                        probes: Default::default(),
                        w,
                        editing,
                        show_caret,
                        live: false,
                    };
                    let d = if let Some(s) = e.text() {
                        painter.text_item(s, i)
                    } else {
                        painter.pdf_item(e.pdf().unwrap(), i)
                    };
                    let probes = painter.probes.into_inner();
                    // 绘制只登记首次可见的路径，文件系统探测绝不在布局/绘制回调中执行。
                    // 编辑产生新的 Preview 后，旧修订的返回值不能写入新缓存。
                    if !probes.is_empty()
                        && let Some(s) = e.text()
                    {
                        let file = Rc::downgrade(&s.file);
                        let rev = s.file.borrow().preview.revision;
                        let task = cx.background_spawn(async move {
                            probes
                                .into_iter()
                                .map(|p| {
                                    let ok = p.is_file();
                                    (p, ok)
                                })
                                .collect::<Vec<_>>()
                        });
                        cx.spawn(async move |cx| {
                            let found = task.await;
                            cx.update(|cx| {
                                let Some(file) = file.upgrade() else { return };
                                let f = file.borrow();
                                if f.preview.revision != rev {
                                    return;
                                }
                                let mut cache = f.preview.illustrations.borrow_mut();
                                for (path, ok) in found {
                                    cache.insert(path, Some(ok));
                                }
                                cx.refresh_windows();
                            });
                        })
                        .detach();
                    }
                    d.into_any_element()
                })
                .size_full(),
            )
            .child(
                gpui::canvas(
                    |b, w, _| w.insert_hitbox(b, gpui::HitboxBehavior::Normal),
                    move |b, hit, w, cx| {
                        if progress {
                            flow_rail::progress(id, b, t, w, cx);
                        }
                        if numbers {
                            paint_numbers(id, b, column, t, w, cx);
                        }
                        if input_ready {
                            w.handle_input(&focus, ElementInputHandler::new(b, input), cx);
                        }
                        let wrap = window_prefs(w, cx).source_word_wrap;
                        // 先画、再看插入点是否真的出界。刚换行时新项还没量过，
                        // bounds_for_item 返回 None 并不等于它在屏幕之外。
                        let entry = tab_mut(cx, id);
                        let f = entry.flow_mut().unwrap();
                        if std::mem::take(&mut f.reveal) {
                            if let Some(c) = f.caret(f.head) {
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
                            } else if let Some(s) = entry.text() {
                                let item = s.item(&s.file.borrow(), s.flow.head);
                                let list = &s.flow.list;
                                let top = list.logical_scroll_top().item_ix;
                                let moved = if item < top {
                                    s.flow.scroll(item);
                                    true
                                } else if let Some(row) = list.bounds_for_item(item) {
                                    let dy = row.bottom() - b.bottom();
                                    if row.top() >= b.bottom() {
                                        list.scroll_by(dy.min(row.top() - b.top()));
                                        true
                                    } else {
                                        false
                                    }
                                } else {
                                    // 远距离跳转到未测量的目标时，保留约半屏上文。
                                    list.scroll_to(gpui::ListOffset {
                                        item_ix: item,
                                        offset_in_item: -b.size.height * 0.45,
                                    });
                                    true
                                };
                                if moved {
                                    entry.flow_mut().unwrap().reveal = true;
                                    w.refresh();
                                }
                            }
                        }
                        let hitbox = hit.id;
                        w.on_mouse_event(move |e: &gpui::ScrollEvent, phase, w, cx| {
                            if !phase.capture()
                                || !b.contains(&e.position)
                                || !hitbox.should_handle_scroll(w)
                                || view.upgrade().is_none_or(|v| {
                                    !matches!(v.read(cx).modal, Modal::None | Modal::Search)
                                })
                            {
                                return;
                            }
                            let _ = view.update(cx, |this, cx| this.wheel_flow(id, e, w, cx));
                            cx.stop_propagation();
                        });
                    },
                )
                .absolute()
                .inset_0(),
            );
        page = page.child(
            row()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(viewport)
                .children(selection)
                .when(!self.frame.bare && self.split.is_none(), |r| {
                    r.child(self.flow_rail(id, cx))
                }),
        );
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
                        prefs(cx).content_font_size,
                        flow.zoom * 100.
                    )),
            );
        }
        row()
            .flex_1()
            .min_h_0()
            .w_full()
            .when(self.sidebar_width() > 0., |d| {
                d.child(if self.drawer == tree::DRAWER {
                    self.tree_panel(id, cx)
                } else {
                    self.flow_sidebar(id, cx)
                })
            })
            .child(page)
            .child(self.find_space())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn margins_clamp_without_squeezing_narrow_windows() {
        assert_eq!(column_width(1200., 0, false), 1160.);
        assert_eq!(column_width(1200., 0, true), 1080.);
        assert_eq!(column_width(1200., 14, true), 864.);
        for (width, pct, expected) in [
            (1200., 0, 1160.),
            (1200., 14, 864.),
            (1200., 255, 360.),
            (600., 35, 320.),
            (300., 14, 300.),
        ] {
            assert_eq!(reading_width(width, pct), expected);
        }
    }
}

#[test]
fn clipped_long_line_keeps_crossing_and_active_hits() {
    let hits = asakoview_text::TextBuffer::search_text(&"12345".repeat(100_000), "234");
    let mut cursor = None;
    for left in (488_888..489_120).step_by(29) {
        let mut got = vec![];
        intersect_hits(
            &hits,
            |m| &m.range,
            &mut cursor,
            left..left + 29,
            |n, r| got.push((n, r)),
        );
        let expected: Vec<_> = hits
            .iter()
            .enumerate()
            .filter_map(|(n, m)| {
                let r = left.max(m.range.start)..(left + 29).min(m.range.end);
                (!r.is_empty()).then_some((n, r))
            })
            .collect();
        assert_eq!(got, expected);
    }
}

#[test]
fn glyph_positions_match_gpui_for_clusters_and_rtl() {
    use gpui::{FontId, GlyphId, ShapedGlyph, ShapedGlyphs, ShapedRun};
    let run = |indices: &[usize], x: usize| ShapedRun {
        font_id: FontId(0),
        glyphs: ShapedGlyphs::from_vec(
            indices
                .iter()
                .enumerate()
                .map(|(i, &index)| ShapedGlyph {
                    id: GlyphId(0),
                    position: point(px((x + i) as f32), px(0.)),
                    index,
                    is_emoji: false,
                })
                .collect(),
        ),
    };
    for (indices, expected) in [([5, 5, 8], true), ([8, 6, 5], false), ([2, 5, 8], false)] {
        let layout = gpui::LineLayout {
            width: px(50.),
            runs: vec![run(&[0, 3, 5], 0), run(&[], 9), run(&indices, 12)],
            ..Default::default()
        };
        let (sorted, lookup) = glyph_lookup(&layout);
        assert_eq!(sorted, expected);
        for i in 0..12 {
            assert_eq!(lookup(i), layout.x_for_index(i));
        }
    }
}

/// 文档内的 URL 不能暗中触发 UNC、设备路径或网络协议访问。相对路径
/// 仍可跟随用户主动打开的共享盘文档；解码后再检查，避免百分号绕过。
fn illustration_path(doc: &Path, url: &str) -> Option<PathBuf> {
    let decoded = percent_encoding::percent_decode_str(url)
        .decode_utf8()
        .ok()?;
    let normalized = decoded.replace('\\', "/");
    if normalized.starts_with("//") || normalized.contains("://") || normalized.contains('\0') {
        return None;
    }
    let path = Path::new(&normalized);
    if normalized.contains(':') && (!path.is_absolute() || normalized.get(2..)?.contains(':')) {
        return None;
    }
    let parent = doc.parent()?;
    if path.is_absolute() && path.components().next() != parent.components().next() {
        return None;
    }
    Some(parent.join(path))
}
#[test]
fn illustration_rejects_implicit_network() {
    let doc = Path::new(r"C:\local\doc.md");
    for url in [
        "https://example.org/a.png",
        "%5C%5Cserver%5Cx.png",
        "//server/x",
        "file://server/x",
    ] {
        assert!(illustration_path(doc, url).is_none());
    }
    assert!(illustration_path(Path::new(r"\\server\share\a.md"), "图.png").is_some());
}
