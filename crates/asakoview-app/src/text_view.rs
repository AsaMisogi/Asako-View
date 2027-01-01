//! 阅读块与源码逻辑行共享同一个变高列表。布局阶段只测量可见项和少量预读项，
//! paint 阶段只留下本帧命中信息，绝不把 GPUI 元素或字形缓存挂到整本书上。
use super::*;
use asakoview_text::{
    Block, BlockKind, HighlightState, SyntaxLang,
    markdown::{Alignment, Inline},
};
use gpui::{ClipboardItem, ElementInputHandler, TextAlign, TextRun};
use std::{ops::Range, rc::Rc};
use syntax_theme::{run, syntax};
use text_editor::{Flow, Hit};
mod blocks;
mod code;
pub(crate) mod css_view;
pub mod formatting;
pub mod grid;
mod inline;
pub mod interaction;
pub(crate) mod media;
pub mod office;
mod scrollbar;
#[cfg(feature = "smoke")]
pub(crate) mod smoke;
mod status;
#[cfg(all(test, windows))]
mod structured_tests;
mod tree_view;
use crate::markdown_media as mm;
use asakoview_text::markdown as md;
use interaction::Follow;

/// 树与网格共用可横向滚动的次工具栏；窄分栏也能访问全部命令。
pub(crate) fn strip(id: &'static str, t: Theme) -> gpui::Stateful<Div> {
    row()
        .id(id)
        .w_full()
        .overflow_x_scroll()
        .flex_none()
        .h(px(39.))
        .px_2()
        .gap_1()
        .border_b_1()
        .border_color(t.line)
        .bg(mix(t.surface, t.chrome, 0.48))
        .text_size(ui_size(12.))
        .text_color(t.muted)
        .whitespace_nowrap()
}
pub(crate) fn tool(
    label: &'static str,
    active: bool,
    cx: &Context<WorkspaceWindow>,
    action: impl Fn(&mut WorkspaceWindow, &mut Window, &mut Context<WorkspaceWindow>) + 'static,
) -> gpui::Stateful<Div> {
    let t = theme(cx);
    row()
        .id(label)
        .role(gpui::Role::Button)
        .aria_label(label)
        .cursor_pointer()
        .flex_none()
        .h(px(26.))
        .px_2()
        .rounded_md()
        .justify_center()
        .child(label)
        .text_color(if active { t.accent } else { t.ink })
        .when(active, |b| b.bg(t.soft).font_weight(FontWeight::SEMIBOLD))
        .hover(move |b| b.bg(mix(t.surface, t.accent, 0.12)).text_color(t.accent))
        .active(move |b| b.bg(mix(t.surface, t.accent, 0.22)))
        .on_click(cx.listener(move |this, _, w, cx| {
            action(this, w, cx);
            cx.notify();
        }))
}
/// Markdown 和结构树使用相同的箭头动效及减少动态效果设置。
fn disclosure_arrow(
    open: bool,
    start: Option<Instant>,
    still: bool,
    color: gpui::Rgba,
) -> impl IntoElement {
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
            let p =
                |x: f32, y: f32| b.center() + point(px(x * cos - y * sin), px(x * sin + y * cos));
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
    .flex_none()
}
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
// Office 保留其既有字号。
const HEADING_SCALE: [f32; 7] = [1., 1.78, 1.50, 1.30, 1.16, 1.08, 1.];
/// Markdown 阅读、行内盒、表格和源码标记共用这一把尺，切换语法时基线不动。
struct Typography;
impl Typography {
    const SCALE: [f32; 7] = [1., 1.70, 1.50, 1.30, 1.15, 1.10, 1.];
    const BODY: f32 = 1.61;
    const TITLE: f32 = 1.45;
    const GAP: f32 = 0.34;
    fn leading(level: u8) -> f32 {
        if level == 0 { Self::BODY } else { Self::TITLE }
    }
    fn heading(t: Theme, level: u8) -> (FontWeight, gpui::Rgba) {
        // 用主题墨色校正澄境六阶强调色，浅纸与夜间主题都留足对比。
        let i = level.min(6) as usize;
        let weight = [400., 700., 650., 600., 550., 520., 500.][i];
        if t.reading.is_some() {
            return (
                FontWeight(weight),
                if i == 0 {
                    t.ink
                } else if i < 3 {
                    t.accent
                } else {
                    syntax_theme::pigment(t, asakoview_text::TokenKind::Heading)
                },
            );
        }
        let tint = [
            t.ink,
            t.accent,
            mix(t.accent, t.ink, 0.24),
            rgb(0x8670e8),
            rgb(0xe09132),
            rgb(0x4ca88e),
            rgb(0x9b80c8),
        ][i];
        (
            FontWeight(weight),
            mix(
                tint,
                t.ink,
                if i < 3 {
                    0.18
                } else if t.is_dark {
                    0.36
                } else {
                    0.48
                },
            ),
        )
    }
}
pub(crate) const MD_LEADING: f32 = 1.75;

/// 行号字号、槽宽、字形起点与横移边界统一从本帧字号计算。左侧多出来的
/// 行号借用写作列的外边距；正文仍在中轴线上，不把整列向右推半个槽。
#[derive(Clone, Copy)]
struct Numbered {
    markdown: bool,
    gutter: f32,
    label: f32,
    pad: f32,
    end: f32,
    balance: f32,
    focus: bool,
}
impl Numbered {
    fn left(self) -> f32 {
        self.gutter + self.pad
    }
    fn body(self, column: f32) -> f32 {
        (column - self.left() - self.end).max(1.)
    }
    fn layout(&mut self, width: f32, comfortable: f32) -> f32 {
        let outer = (comfortable + self.left() + self.end).min(width);
        self.balance = (self.left() - self.end).max(0.).min(width - outer);
        outer
    }
}
#[derive(Clone)]
pub struct Format {
    accessible: Option<a11y::Frame>,
    numbered: Numbered,
    viewport: Bounds<Pixels>,
    still: bool,
    limit_images: bool,
    panning: Option<usize>,
    scrolling: Option<(usize, gpui::Axis)>,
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
    requests: std::cell::RefCell<Vec<mm::Key>>,
    session: Option<&'a TextSession>,
    cx: &'a App,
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

fn hit_color(t: Theme, active: bool) -> gpui::Rgba {
    if let Some(p) = t.reading {
        return if active { p.current } else { p.hit };
    }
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
            let mark = mix(t.surface, t.accent, 0.21);
            if r.background_color == Some(t.soft.into()) || r.background_color == Some(mark.into())
            {
                let color = if r.background_color == Some(t.soft.into()) {
                    t.reading.map_or(mix(t.surface, t.muted, 0.12), |p| p.code)
                } else {
                    t.reading.map_or(mark, |p| p.hit)
                };
                capsules.push((offset..offset + r.len, color));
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
        let annotated = self.session.is_some_and(|s| {
            s.file
                .borrow()
                .flow_notes
                .as_ref()
                .is_some_and(|l| !l.book.marks.is_empty())
        });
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
                        r.start.saturating_sub(start)..r.end.saturating_sub(start).min(text.len()),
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
            // 富文本先投影，再按排版行裁切。乱序 span 也不能用首尾猜测范围。
            let lo = if monotone {
                start
            } else {
                spans.iter().map(|s| s.1.start).min().unwrap_or(start)
            };
            let hi = if monotone {
                last.end
            } else {
                spans.iter().map(|s| s.1.end).max().unwrap_or(last.end)
            };
            hits.lower_bound(lo).visit_row(lo..hi, |n, range| {
                band(
                    &mut mapped,
                    range,
                    hit_color(t, n == self.flow.index),
                    false,
                );
            });
        }
        if let Some(r) = &self.flow.marked {
            band(&mut bands, r.clone(), t.accent, true);
        }
        band(
            &mut bands,
            self.flow.range(),
            t.reading.map_or(
                gpui::Rgba {
                    a: 0.25,
                    ..t.accent
                },
                |p| p.selection,
            ),
            false,
        );
        // 隐藏的 **、反引号等语法会把同一段选区拆为多个 run。先并集再按折行裁切，
        // 只给可见外端圆角，避免在字体或颜色变化处留缝。
        bands.dedup_by(|cur, prev| {
            if cur.2 == prev.2 && prev.0.end == cur.0.start {
                prev.0.end = cur.0.end;
                true
            } else {
                false
            }
        });
        let current = self.editing
            && self.fmt.numbered.focus
            && self.flow.range().is_empty()
            && self.session.is_some_and(|s| {
                s.mode == ViewMode::Reading && s.file.borrow().preview.md.is_some()
            });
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
        let accessible = self.fmt.accessible.clone();
        div()
            .flex_none()
            .w(px(width))
            .h(height)
            .overflow_hidden()
            .child(
                gpui::canvas(
                    move |b, w, cx| {
                        let origin = b.origin + point(adjustment - px(x), px(0.));
                        let hit = Hit {
                            cell: None,
                            origin,
                            height: h,
                            line,
                            start,
                            spans,
                        };
                        // 父节点在 prepaint 返回后立即封树。把同一个 Hit 交给 paint，
                        // 不读上一帧的 geometry，也不复制富文本映射。
                        if let Some(frame) = accessible {
                            frame.flow(&hit, w, cx);
                        }
                        hit
                    },
                    move |b, hit, w, cx| {
                        let origin = hit.origin;
                        let line = &hit.line;
                        if current && let Some(c) = hit.caret(head) {
                            w.paint_quad(
                                gpui::fill(
                                    Bounds::new(point(b.left(), c.top()), size(b.size.width, h)),
                                    gpui::Rgba {
                                        a: 0.05,
                                        ..t.accent
                                    },
                                )
                                .corner_radii(px(4.)),
                            );
                        }
                        let _ = line.paint_background(origin, h, TextAlign::Left, None, w, cx);
                        let flow = app(cx)
                            .sessions
                            .get(&id)
                            .and_then(TabEntry::flow)
                            .filter(|f| plain && !f.hits.is_empty());
                        let marks = annotated.then(|| tab(cx, id).text()).flatten();
                        let file = marks.map(|s| s.file.borrow());
                        if marks.is_some()
                            || flow.is_some()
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
                            // 直接从首个可见折行进入差分流；不为每一行重放段前的所有命中。
                            let mut search =
                                flow.map(|f| (f.hits.lower_bound(start + left), f.index));
                            let mut previous_left = left;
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
                                let start_cap = capsules.partition_point(|(r, _)| r.end <= left);
                                for (r, color) in &capsules[start_cap..] {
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
                                        w.paint_quad(gpui::fill(cap, *color).corner_radii(px(5.)));
                                    }
                                }
                                // 代码底 → 永久标注 → 搜索 → 选区/IME → 字形和页边备注点。
                                if let Some(s) = marks
                                    && let Some(layer) =
                                        file.as_ref().and_then(|f| f.flow_notes.as_ref())
                                {
                                    s.marks
                                        .paint(layer, &hit, left..right, top, pos, clip, t, w);
                                }
                                let mut paint = |l, r, color: gpui::Rgba, underline| {
                                    if l >= r {
                                        return;
                                    }
                                    let underline =
                                        underline || t.reading.is_some() && color == t.surface;
                                    let color = if underline && color == t.surface {
                                        t.muted
                                    } else {
                                        color
                                    };
                                    let (y, thick) = if underline {
                                        (h - px(4.), px(1.5))
                                    } else {
                                        (px(0.), h)
                                    };
                                    let x = pos(l);
                                    w.paint_quad(
                                        gpui::fill(
                                            Bounds::new(
                                                origin + point(x, top + y),
                                                size(pos(r) - x, thick),
                                            ),
                                            color,
                                        )
                                        .corner_radii(px(if underline { 0. } else { 3. })),
                                    );
                                };
                                if !sorted {
                                    cursor = None;
                                }
                                if let Some((hits, active)) = &mut search {
                                    // 双向文字可能令视觉行的源字节坐标倒退；只在这种边界重定位。
                                    if left < previous_left
                                        && let Some(f) = flow
                                    {
                                        *hits = f.hits.lower_bound(start + left);
                                    }
                                    hits.visit_row(start + left..start + right, |n, r| {
                                        paint(
                                            r.start - start,
                                            r.end - start,
                                            hit_color(t, n == *active),
                                            false,
                                        );
                                    });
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
                                previous_left = left;
                                left = right;
                                x0 = x1;
                            }
                        }
                        drop(file);
                        let _ = line.paint(origin, h, TextAlign::Left, None, w, cx);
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
        let metrics = fmt.numbered;
        let md = metrics.markdown;
        let focus = current && metrics.focus;
        let font = if pdf { &fmt.reading } else { &fmt.mono };
        let leading = if md { MD_LEADING } else { 1.7 };
        let height = (em * leading).ceil();
        // 当前行只用极薄的纸面染色；失焦或跨行拖选时让选区成为唯一焦点。
        let surface = if focus && md {
            mix(t.surface, t.accent, 0.055)
        } else {
            t.surface
        };
        let gutter_bg = mix(surface, t.muted, 0.035);
        let runs = if md && lang == SyntaxLang::Markdown {
            syntax_theme::markdown_source(text, &mut state, font, t, surface)
        } else {
            syntax(text, lang, &mut state, font, t)
        };
        row()
            .relative()
            .items_start()
            .when(md, |d| d.items_stretch())
            .flex_none()
            .w_full()
            .when(current && !md, |d| d.bg(mix(t.surface, t.soft, 0.62)))
            .when(md, |d| d.bg(surface))
            .when(metrics.gutter > 0., |d| {
                d.child(
                    // 高度随整条逻辑行拉伸，文字基线只对齐第一条视觉行。
                    div()
                        .flex_none()
                        .w(px(metrics.gutter))
                        .when(!md, |d| d.h(px(height)))
                        .line_height(px(height))
                        .text_right()
                        .font_family(fmt.mono.clone())
                        .text_size(px(metrics.label))
                        .when(md, |d| d.bg(gutter_bg))
                        .text_color(if md {
                            theme::readable(if focus { t.accent } else { t.muted }, gutter_bg)
                        } else if current {
                            t.accent
                        } else {
                            t.muted
                        })
                        .when(focus && md, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .border_r_1()
                        .border_color(if md {
                            mix(t.surface, t.line, 0.74)
                        } else {
                            t.line
                        })
                        .pr(px(if md { metrics.pad * 0.75 } else { 13. }))
                        .child(num.to_string()),
                )
            })
            .child(div().pl(px(metrics.pad)).child(self.line(
                text,
                start,
                runs,
                vec![],
                LineStyle {
                    width: metrics.body(width),
                    em,
                    leading,
                    wrap: fmt.wrap,
                    align: TextAlign::Left,
                },
            )))
            .when(focus && md, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .w(px(2.))
                        .left(px((metrics.gutter - 1.).max(0.)))
                        .bg(theme::readable(t.accent, surface)),
                )
            })
    }
    fn prose(&self, spans: &[Inline], width: f32, level: u8, align: TextAlign) -> Div {
        let fmt = self.fmt;
        let em = fmt.size * Typography::SCALE[level.min(6) as usize];
        let mut out = col().w_full().flex_none();
        let align = inline::alignment(spans.iter().find_map(|s| s.style.align), align);
        // 编辑视图始终按同一物理换行排版，Enter 后不把两行悄悄接成一个空格。
        for group in spans.split(|s| s.style.line_break.is_some()) {
            if group.is_empty() {
                out = out.child(div().h(px(em * Typography::BODY)));
                continue;
            }
            if !matches!(align, TextAlign::Left) || group.iter().any(inline::special) {
                out = out.child(self.compose(group, width, level, align));
                continue;
            }
            let mut value = String::new();
            let mut runs = vec![];
            let mut map = vec![];
            for s in group.iter().filter(|s| !s.style.hidden) {
                let from = value.len();
                value.push_str(&inline::display(s));
                map.push((
                    from..value.len(),
                    inline::visible_range(s, self.file().buf.text()),
                    s.style.link.clone(),
                ));
                runs.push(self.rich_run(&s.style, level, value.len() - from));
            }
            if map.is_empty() {
                continue;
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
                    leading: Typography::leading(level),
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
        let search = self.reading().show_syntax
            && self.search(&b.source_range)
            && spans
                .iter()
                .any(|s| self.search(&s.source_range) && (s.style.hidden || inline::special(s)));
        if spans.is_empty() && !self.live && level > 0 {
            return self.line(
                "",
                b.source_range.end,
                vec![],
                vec![],
                LineStyle {
                    width,
                    em: self.fmt.size * Typography::SCALE[level.min(6) as usize],
                    leading: Typography::TITLE,
                    wrap: true,
                    align: TextAlign::Left,
                },
            );
        }
        if !self.active(&b.source_range) && !search {
            return self.prose(spans, width, level, TextAlign::Left);
        }
        let source = file.buf.text();
        let local = source;
        let mut start = local.floor_char_boundary(b.source_range.start);
        let range = start..local.ceil_char_boundary(b.source_range.end).max(start);
        let mut lines = col().w_full().flex_none();
        let mut groups = spans.split(|s| s.style.line_break.is_some());
        for raw in local.get(range).unwrap_or_default().split_terminator('\n') {
            let group = groups.next().unwrap_or_default();
            let end = start + raw.len();
            // 紧凑列表中的 Paragraph 区间有时只覆盖正文。把紧贴正文的强调符也计入。
            let line_start = local
                .get(..start)
                .unwrap_or_default()
                .rfind('\n')
                .map_or(0, |p| p + 1);
            let mut left = start;
            let mut right = end;
            if level > 0 {
                left += raw.len() - raw.trim_start_matches('#').trim_start().len();
            } else {
                if let Some(rest) = raw.strip_prefix('>') {
                    left += raw.len() - rest.trim_start().len();
                }
                let syntax = |ch: char| matches!(ch, '*' | '_' | '~' | '=' | '[' | ']');
                left -= local
                    .get(line_start..left)
                    .unwrap_or_default()
                    .chars()
                    .rev()
                    .take_while(|c| syntax(*c))
                    .count();
                right += local
                    .get(right..)
                    .unwrap_or_default()
                    .chars()
                    .take_while(|c| syntax(*c))
                    .count();
                // 紧凑列表末尾的空格不在解析器的文本事件里，但光标可以落在它之后。
                right += local
                    .get(right..)
                    .unwrap_or_default()
                    .bytes()
                    .take_while(|b| matches!(b, b' ' | b'\t'))
                    .count();
            }
            let right = local.ceil_char_boundary(right);
            let left = local.floor_char_boundary(left).min(right);
            let revealed = asakoview_text::markdown::reveal_line(local, left..right, group);
            let mut row = self
                .prose(&revealed, width, level, TextAlign::Left)
                .relative();
            let prefix = local.get(line_start..left).unwrap_or_default();
            if !prefix.is_empty() && (level > 0 || prefix.trim() == ">") {
                let marker = self.marker(
                    prefix,
                    line_start,
                    if level > 0 { self.fmt.hanging } else { 15. },
                    (self.fmt.size
                        * Typography::SCALE[level.min(6) as usize]
                        * Typography::leading(level))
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
        let width = width.max(24.);
        let raw = b.source_range.clone();
        let at = raw.start;
        let active = self.active(&raw);
        let reveal = active || self.reading().show_syntax && self.search(&raw);
        let block = match &b.kind {
            BlockKind::HiddenComment | BlockKind::HiddenDefinition
                if !reveal && !self.search(&raw) =>
            {
                div()
            }
            BlockKind::HiddenComment | BlockKind::HiddenDefinition | BlockKind::LiteralLine => {
                self.raw(raw.clone(), width)
            }
            BlockKind::Frontmatter { .. } | BlockKind::DisplayMath(_) | BlockKind::Image { .. }
                if reveal =>
            {
                self.raw(raw.clone(), width)
            }
            BlockKind::Frontmatter { body } => {
                self.disclosure(b, tr("文档属性").into(), false, width, || {
                    self.raw(body.clone(), width - 24.)
                })
            }
            BlockKind::DisplayMath(m) => self.display_math(b, m, width),
            BlockKind::Heading { level, content } => self
                .live_prose(b, content, width, *level, file)
                .relative()
                .pt(px(em * if *level <= 2 { 1.05 } else { 0.76 }))
                .pb(px(em * 0.26))
                .when(*level == 1, |d| {
                    d.pb(px(em * 0.42))
                        .border_b_1()
                        .border_color(mix(t.line, t.accent, 0.22))
                })
                .when(*level == 2, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(-10.))
                            .top(px(em * 1.55))
                            .h(px(em * 1.22))
                            .w(px(4.))
                            .rounded_full()
                            .bg(t.accent),
                    )
                }),
            BlockKind::Paragraph(spans) => {
                self.indicated(at, self.live_prose(b, spans, width, 0, file))
            }
            BlockKind::Rule if active => self.live_prose(b, &[], width, 0, file),
            BlockKind::Rule => div().my_3().bg(t.line).h(px(1.)).w_full(),
            BlockKind::BlockQuote { callout, blocks } => {
                self.quote(b, callout.as_ref(), blocks, width, file)
            }
            BlockKind::List { start, items } => {
                let gutter = start.map_or(35., |n| {
                    ((n.saturating_add(items.len() as u64).to_string().len() + 2) as f32
                        * em
                        * 0.66)
                        .max(35.)
                });
                col()
                    .gap(px(em * Typography::GAP))
                    .children(items.iter().enumerate().map(|(i, item)| {
                        let mut mark = row()
                            .w(px(gutter))
                            .h(px(em * Typography::BODY))
                            .justify_center()
                            .text_color(t.accent)
                            .text_size(px(em));
                        let line_start = item.source_range.start;
                        let content = item.blocks.first().map(|b| b.source_range.start);
                        // 不把整张列表一起切成源码。只有光标进入前缀才露出该项的原始标记。
                        if self.live
                            && item.task.is_none()
                            && self.flow.head >= line_start
                            && self.flow.head < content.unwrap_or(item.source_range.end)
                        {
                            let from = item.source_range.start;
                            let raw = &file.buf.text()[from..];
                            let marker = raw.find(char::is_whitespace).unwrap_or(0);
                            let n =
                                marker + raw[marker..].chars().take_while(|c| *c == ' ').count();
                            mark = mark.child(self.marker(
                                &raw[..n],
                                from,
                                35.,
                                em * Typography::BODY,
                            ));
                        } else if let Some(task) = &item.task {
                            let task = task.clone();

                            let view = fmt.view.clone();
                            let id = fmt.id;
                            mark = mark.child(
                                row()
                                    .id(("task", task.source_range.start))
                                    .role(gpui::Role::CheckBox)
                                    .aria_label(tr("任务列表"))
                                    .aria_toggled(if task.checked {
                                        gpui::Toggled::True
                                    } else {
                                        gpui::Toggled::False
                                    })
                                    .size(px((em * Typography::BODY).min(gutter)))
                                    .rounded_md()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |d| d.bg(t.soft))
                                    .active(move |d| d.bg(mix(t.surface, t.accent, 0.20)))
                                    .child(
                                        row()
                                            .size(px(em))
                                            .rounded(px(4.))
                                            .border_1()
                                            .border_color(t.accent)
                                            .justify_center()
                                            .when(task.checked, |r| {
                                                r.bg(t.accent).child(
                                                    icon("check", em * 0.78)
                                                        .text_color(t.on_accent()),
                                                )
                                            }),
                                    )
                                    // click 由 GPUI 在同一命中区按下并抬起后生成，拖出不会误改文件。
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(move |_, _, cx| {
                                        let _ = view.update(cx, |_, cx| {
                                            text_editor::toggle_task(id, &task, cx)
                                        });
                                    }),
                            );
                        } else {
                            mark = mark.child(start.map_or_else(
                                || "•".into(),
                                |n| format!("{}.", n.saturating_add(i as u64)),
                            ));
                        }
                        let checked = item.task.as_ref().is_some_and(|task| task.checked);
                        let mut body = col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(em * Typography::GAP))
                            .children(item.blocks.iter().map(|b| {
                                // 只改变本项的字形装饰，嵌套子任务保留自己的完成状态和行高。
                                if checked && let BlockKind::Paragraph(spans) = &b.kind {
                                    let mut done = spans.clone();
                                    for span in &mut done {
                                        span.style.strike = true;
                                    }
                                    self.indicated(
                                        b.source_range.start,
                                        self.live_prose(b, &done, width - gutter, 0, file),
                                    )
                                    .opacity(0.72)
                                } else {
                                    self.block(b, width - gutter, file)
                                }
                            }));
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
                                    width: width - gutter,
                                    em,
                                    leading: Typography::BODY,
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

            BlockKind::CodeBlock {
                language,
                code,
                meta,
            } => self.code_block(b, language, code, meta, width),
            BlockKind::Table { alignments, rows } => self.table(b, alignments, rows, width, file),
            BlockKind::Image {
                url,
                alt,
                title,
                width: w,
                height,
                align,
            } => {
                let img = md::Image {
                    url: url.clone(),
                    alt: alt.clone(),
                    title: title.clone(),
                    link: None,
                    width: *w,
                    height: *height,
                    align: *align,
                };
                let align = &self.reading().local(at).align.or(*align);
                let pic = self.image_box(&img, raw.clone(), width, em);
                row()
                    .w_full()
                    .when(*align == Some(md::HtmlAlign::Right), |d| d.justify_end())
                    .when(
                        *align != Some(md::HtmlAlign::Right) && *align != Some(md::HtmlAlign::Left),
                        |d| d.justify_center(),
                    )
                    .child(pic.node)
            }
            BlockKind::Details {
                open,
                summary,
                blocks,
            } => {
                let label = md::plain_text(summary);
                let label = if label.trim().is_empty() {
                    tr("详细信息").into()
                } else {
                    label
                };
                self.disclosure(b, label, *open, width, || {
                    col().gap_1().children(
                        blocks
                            .iter()
                            .map(|child| self.block(child, width - 24., file)),
                    )
                })
            }
            BlockKind::HtmlGroup { blocks } => {
                col().children(blocks.iter().map(|child| self.block(child, width, file)))
            }
            BlockKind::HtmlBlock(_) => self.raw(raw.clone(), width),
            BlockKind::Footnote { label, blocks } => self.definition(b, label, blocks, width, file),
        };
        if matches!(
            b.kind,
            BlockKind::Heading { .. } | BlockKind::Footnote { .. }
        ) {
            self.region(
                block.when(self.lit(at), |d| d.bg(t.soft).rounded_md()),
                raw,
                None,
                (0., 0.),
            )
        } else {
            block
        }
    }
    fn text_item(&mut self, s: &TextSession, i: usize) -> Div {
        let f = s.file.borrow();
        if s.mode == ViewMode::Reading {
            if let Some(table) = &f.preview.table {
                return s
                    .grid_row_number(i)
                    .filter(|&r| r < table.rows.len())
                    .map_or_else(div, |row| self.sheet_row(s, &f, row, false));
            }
            if let Some(doc) = &f.preview.tree {
                return self.tree_row(s, &f, doc, i);
            }
            if f.rich.structured() && !f.fresh() {
                return div();
            }
        }
        let fmt = self.fmt;
        let b = f.display(s.mode);
        let prose = prose_view(s, &f);
        let width = fmt.width;
        let mut body = col()
            .flex_none()
            .w(px(width))
            .when(prose && f.kind == DocumentKind::PlainText, |d| {
                d.mb(px(fmt.size * 0.42))
            });
        self.live = s.syntax_at(i);
        if let Some(m) = s.markdown(&f) {
            if let Some(block) = m.blocks.get(i) {
                body = body.child(self.block(block, width, &f));
                if matches!(block.kind, BlockKind::Paragraph(_))
                    && m.blocks
                        .get(i + 1)
                        .is_some_and(|b| !matches!(b.kind, BlockKind::LiteralLine))
                {
                    body = body.pb(px(fmt.size * Typography::GAP));
                }
            }
        } else if let Some(line) = b.line(i) {
            let start = b.line_start(i).unwrap();
            if prose && let Some(book) = &f.office {
                body = body.child(match &book.layout {
                    asakoview_office::Layout::Word(paras) => self.word(paras.get(i), line, start),
                    asakoview_office::Layout::Workbook(_) => self.sheet_row(s, &f, i, false),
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
                        em: fmt.size * if heading { Typography::SCALE[2] } else { 1. },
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
            .when(fmt.numbered.balance > 0., |d| {
                d.pr(px(fmt.numbered.balance))
            })
            .when(i == 0 && f.kind != DocumentKind::Workbook, |d| {
                d.pt(px(if f.writing_markdown() {
                    24.
                } else if prose {
                    32.
                } else {
                    14.
                }))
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
    let Some(s) = app(cx).sessions.get(&id).and_then(TabEntry::text) else {
        return;
    };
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
            theme::readable(t.accent, t.surface)
        } else {
            theme::readable(t.muted, t.surface)
        };
        let line = w.text_system().shape_line(
            label.clone().into(),
            px(11.),
            &[run(&mono, label.len(), ink)],
            None,
        );
        // 行号只能借用正文外的页边距。为当前标题的悬挂标记再留一段净空；
        // 极窄时宁可不画行号，也不能把它推入正文第一列。
        let margin = (f32::from(b.size.width) - column) * 0.5;
        let edge = if file.writing_markdown() {
            margin - (margin - 40.).clamp(16., 80.) - 12.
        } else {
            // 普通阅读器沿用原有行号基线，只在无页边距时禁止侵入正文。
            (margin - 88.).max(36.).min(margin - 12.)
        };
        let x = b.left() + px(edge) - line.width;
        if x < b.left() + px(3.) {
            continue;
        }
        let _ = line.paint(point(x, h.origin.y), h.height, TextAlign::Left, None, w, cx);
    }
}
fn prose_view(s: &TextSession, f: &TextFile) -> bool {
    s.mode == ViewMode::Reading
        && f.kind != DocumentKind::Code
        && !f.block.is_some_and(|b| b.binary)
        && (f.kind != DocumentKind::PlainText || f.lang == SyntaxLang::Plain)
}
impl TabEntry {
    /// 与实际调用 numbered / 代码行布局的分支一致。正文和 Office 网格
    /// 有自己的排版，不应因别处修改源码偏好清空测量值或横向位置。
    pub fn can_wrap(&self) -> bool {
        self.text().map_or_else(
            || self.flow().is_some(),
            |s| !s.structured() && !prose_view(s, &s.file.borrow()),
        )
    }
    pub(crate) fn effective_wrap(&self, pref: bool) -> bool {
        !self.can_wrap()
            || pref
            || self
                .flow()
                .is_some_and(|f| f.zoom_mode == Some(config::PictureZoomMode::FitWidth))
    }
}
fn slider([left, right]: [f32; 2], phase: f32) -> (f32, f32) {
    (left * phase, left + (right - left) * phase)
}

#[test]
fn mode_pill_interpolates_both_edges() {
    assert_eq!(slider([46., 74.], 0.), (0., 46.));
    assert_eq!(slider([46., 74.], 0.5), (23., 60.));
    assert_eq!(slider([46., 74.], 1.), (46., 74.));
}

impl WorkspaceWindow {
    /// 视觉投影提供 UTF-8 字节偏移；先切到归属分栏，再走原有模式和光标逻辑。
    pub(crate) fn show_source_at(
        &mut self,
        id: TabId,
        byte: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.nav.reading() != Some(id) {
            self.focus_pane(id, w, cx);
        }
        if tab(cx, id).mode() == ViewMode::Reading {
            self.toggle_mode(w, cx);
        }
        let s = tab_mut(cx, id).text_mut().unwrap();
        s.locate(byte);
        s.flow.reveal = true;
        w.focus(&self.focus, cx);
        cx.notify();
    }
    pub fn toggle_mode(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else { return };
        if !tab(cx, id).capabilities().dual_mode {
            return;
        }
        self.cancel_ink(cx);
        self.finish_block(cx);
        w.notify_text_input_changed(&self.focus);
        self.pen = false;
        self.drag = None;
        self.modal = Modal::None;
        let entry = tab_mut(cx, id);
        if let Some(s) = entry.text_mut() {
            s.file.borrow_mut().buf.end_edit_group();
            // 已离开的 CSS 取色器和关联列表不能在下次返回阅读视图时遮住网页。
            s.reset_css_layers();
            let f = s.file.borrow();
            let markdown = f.preview.md.is_some();
            let (mut top, dy) = if markdown {
                s.visible_source_byte(&f)
            } else {
                (s.top(&f), px(0.))
            };
            let previous = s.flow.list.logical_scroll_top();
            let back = s.reading.mode_return.take();
            s.flow.brake();
            s.mode = if s.mode == ViewMode::Reading {
                ViewMode::Source
            } else {
                ViewMode::Reading
            };
            s.inline = None;
            s.reading.reset_transient();
            s.flow.marked = None;
            s.flow.clear_search();
            let structured = f.rich.structured() || f.kind == DocumentKind::Workbook;
            if structured {
                if s.mode == ViewMode::Reading {
                    top = s.flow.head;
                } else {
                    s.flow.move_to(top, false);
                }
                s.flow.x = 0.;
                s.structured.hits.clear();
                s.structured.filtered = false;
                s.structured.matched_rows.clear();
                s.flow.geometry.borrow_mut().clear();
            }
            drop(f);
            if structured {
                s.sync_structure(true);
            }
            let f = s.file.borrow();
            s.flow.reveal = structured;
            s.flow.reset(s.count(&f), s.item(&f, top));
            if markdown {
                s.flow.reveal = false;
                // 无滚动往返时直接恢复原 ListOffset；否则由目标视图在字形排定后修正。
                if let Some((byte, offset, position)) = back
                    && byte == top
                    && (offset - dy).abs() < px(1.)
                {
                    s.flow.list.scroll_to(position);
                } else {
                    s.reading.restore = Some((top, dy));
                }
                s.reading.mode_return = Some((top, dy, previous));
            }
        } else if let Some(s) = entry.pdf_mut() {
            s.freeze();
            s.selection.clear();
            if s.source.active {
                let i = s.source.current();
                s.source.active = false;
                s.jump(i);
            } else {
                let i = s.current();
                // 纸面即将离开屏幕：先记下上一屏，使随后切走标签仍能复用贴图。
                s.remember_screen();
                s.clear_demand();
                s.source.active = true;
                s.source.destination = Some(i);
                s.source.flow.reset(s.meta.pages.len(), i);
                if self.drawer != tree::DRAWER {
                    self.drawer = 0;
                }
            }
        }
        state(cx).ensure_zoom(id);
        *self.hud_mut(id) = Default::default();
        state(cx).cache.dirty = true;
        dispatch(cx);
        self.hook(id, asakoview_plugin::Hook::ModeChange, w, cx);
        state(cx).remember(id);
        cx.notify();
    }
    pub fn font_step(&mut self, delta: i8, w: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else { return };
        // SVG/网页的工具栏加减作用于本标签倍率，不能悄悄改掉所有文档的字体偏好。
        if tab(cx, id).flow().is_none()
            || tab(cx, id).text().is_some_and(|s| {
                let rich = s.file.borrow().rich;
                s.mode == ViewMode::Reading && (rich == RichViewKind::Svg || s.page.enabled(rich))
            })
        {
            let cmd = if delta == 0 {
                Cmd::Zoom(1.)
            } else {
                Cmd::Scale(1.1_f64.powi(delta as i32))
            };
            self.act(cmd, w, cx);
            return;
        }
        set_pref_leaf(
            cx,
            "content_font_size",
            reading_size(prefs(cx).content_font_size, delta),
        );
        app(cx).save();
        self.zoom_feedback(id, cx);
        cx.refresh_windows();
    }
    pub fn flow_command(&mut self, cmd: Cmd, w: &mut Window, cx: &mut Context<Self>) -> bool {
        use Cmd::*;
        let Some(id) = self.nav.reading() else {
            return false;
        };
        if tab(cx, id).flow().is_none() {
            return false;
        }
        if tab(cx, id)
            .text()
            .is_some_and(|s| s.mode == ViewMode::Reading && s.file.borrow().rich.visual())
        {
            if matches!(cmd, Cut | Paste | All) {
                return true;
            }
            if matches!(cmd, Scale(_) | Zoom(_))
                && tab(cx, id)
                    .text()
                    .is_some_and(|s| s.page.enabled(s.file.borrow().rich))
            {
                tab_mut(cx, id).text_mut().unwrap().zoom_state.manual = true;
                let page = &mut tab_mut(cx, id).text_mut().unwrap().page;
                page.zoom = match cmd {
                    Scale(k) => page.zoom() * k,
                    Zoom(z) => z,
                    _ => 1.,
                }
                .clamp(0.25, 5.);
                cx.notify();
                return true;
            }
            if tab(cx, id)
                .text()
                .is_some_and(|s| s.file.borrow().rich == RichViewKind::Svg)
                && self.vector_command(id, cmd, cx)
            {
                return true;
            }
        }
        if tab(cx, id).text().is_some_and(TextSession::grid) {
            if self.grid_command(id, cmd, w, cx) {
                return true;
            }
        } else if tab(cx, id).text().is_some_and(TextSession::structured)
            && matches!(cmd, Cut | Paste | All)
        {
            // 树的节点范围不是可编辑选区；编辑只经过源码或显式排版。
            return true;
        }
        match cmd {
            Cancel => {
                let entry = tab(cx, id);
                if entry
                    .text()
                    .is_some_and(|s| s.input_flow().marked.is_some())
                {
                    return true;
                }
                if entry.visual_route().is_none() && !entry.flow().unwrap().range().is_empty() {
                    let f = tab_mut(cx, id).flow_mut().unwrap();
                    f.anchor = f.head;
                    w.notify_text_selection_changed(&self.focus);
                } else if entry.text().is_some_and(|s| s.inline.is_some()) {
                    self.finish_block(cx);
                    w.notify_text_input_changed(&self.focus);
                } else if entry.text().is_some_and(|s| s.mode == ViewMode::Source)
                    && entry.capabilities().dual_mode
                {
                    self.toggle_mode(w, cx);
                } else {
                    return false;
                }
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
                f.zoom_mode = None;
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
                    Jump(n) => {
                        s.remember_jump();
                        n.min(last)
                    }
                    Home => 0,
                    End => last,
                    Prev => page.saturating_sub(1),
                    Next => (page + 1).min(last),
                    Arrow { positive, .. } => {
                        s.source.destination = None;
                        s.source
                            .flow
                            .list
                            .scroll_by(px(if positive { 50. } else { -50. }));
                        cx.notify();
                        return true;
                    }
                    _ => unreachable!(),
                };
                s.source.destination = Some(go);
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
            .id(gpui::SharedString::from(format!(
                "text-{cmd:?}-{}",
                matches!(cmd, Cmd::Encoding(_)) && label.ends_with('▾')
            )))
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
            .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
            .child(label)
            .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)))
    }
    /// 两段固定按较粗字重测量，一次布局同时用于装箱、命中区与滑块。
    /// 即使切换后两段粗细对调，控件的总宽与左端坐标也完全不变。
    pub(crate) fn mode_widths(labels: [&str; 2], w: &Window, cx: &Context<Self>) -> [f32; 2] {
        let scale = prefs(cx).ui_font_scale;
        labels.map(|label| {
            let mut font = gpui::font(ui_family(cx));
            font.weight = FontWeight::SEMIBOLD;
            let run = gpui::TextRun {
                len: label.len(),
                font,
                color: theme(cx).ink.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line =
                w.text_system()
                    .shape_line(label.to_owned().into(), px(12. * scale), &[run], None);
            (f32::from(line.width).ceil() + 16. * scale).max(46.)
        })
    }
    pub(crate) fn mode_pill(
        &self,
        labels: [&str; 2],
        widths: [f32; 2],
        commands: [Cmd; 2],
        second: bool,
        cx: &Context<Self>,
    ) -> Div {
        let t = theme(cx);
        let reverse = commands[0] == Cmd::Layout(PageLayoutMode::Double);
        let phase = self.ui.segment.value();
        let phase = if reverse { 1. - phase } else { phase };
        let (x, width) = slider(widths, phase);
        let mut pill = row()
            .relative()
            .flex_none()
            .bg(t.chrome)
            .p(px(3.))
            .rounded(px(11.))
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(px(3. + x))
                    .w(px(width))
                    .h(px(26.))
                    .bg(t.elevated)
                    .rounded(px(8.))
                    .shadow_sm(),
            );
        for (i, label) in labels.into_iter().enumerate() {
            let on = (i == 1) == second;
            let cmd = commands[i];
            let button = row()
                .id(("mode-segment", i))
                .w(px(widths[i]))
                .flex_none()
                .whitespace_nowrap()
                .h(px(26.))
                .rounded(px(8.))
                .text_size(ui_size(12.))
                .justify_center()
                .text_color(mix(
                    t.muted,
                    t.accent,
                    if i == 1 { phase } else { 1. - phase },
                ))
                .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
                .when(!on, |d| {
                    d.cursor_pointer()
                        .hover(move |d| d.text_color(t.ink))
                        .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                        .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)))
                })
                .role(gpui::Role::Button)
                .aria_label(label.to_owned())
                .when(cmd == Cmd::Mode, |d| {
                    d.aria_keyshortcuts(keymap::hint("Ctrl+E"))
                })
                .child(label.to_owned());
            pill = pill.child(button);
        }
        pill
    }
    pub(crate) fn flow_hud(&self, id: TabId, width: f32, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let e = tab(cx, id);
        let f = e.flow().unwrap();
        let c = prefs(cx);
        if let Some(pos) = e.book_position() {
            return self.native_hud(id, pos, width / c.ui_font_scale, cx);
        }
        let (status, extra) = if let Some(s) = e.text() {
            let file = s.file.borrow();
            let st = &file.preview.stats;
            if s.mode == ViewMode::Reading
                && let Some(table) = &file.preview.table
            {
                (
                    grid::address(s.structured.cell),
                    trf!("{} 行 · {} 列", table.rows.len(), table.columns),
                )
            } else if s.mode == ViewMode::Reading
                && let Some(doc) = &file.preview.tree
            {
                (
                    trf!("{} 个节点", doc.nodes.len()),
                    if doc.is_xml() {
                        "XML".into()
                    } else {
                        "JSON".into()
                    },
                )
            } else if let Some(book) = &file.office
                && file.kind == DocumentKind::Workbook
            {
                (
                    office::status(book, &file.buf, f.head).unwrap_or_default(),
                    tr("Tab 换列 · Enter 换行").into(),
                )
            } else {
                let (r, col) = file.display(s.mode).byte_to_line_col(f.head);
                (
                    format!("{}:{} ", r + 1, col + 1),
                    trf!("{} 字符 · {} 汉字", st.chars, st.han),
                )
            }
        } else {
            let s = e.pdf().unwrap();
            (
                trf!("只读　{} / {}", s.source.current() + 1, s.meta.pages.len()),
                tr("提取文字").into(),
            )
        };
        let width = width / c.ui_font_scale;
        let scale = format!("{} px · {:.0}%", c.content_font_size, f.zoom * 100.);
        row()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &gpui::MouseDownEvent, w, cx| {
                    if let Some(s) = tab_mut(cx, id).text_mut()
                        && let Some(a) = s.reading.photo_at(e.position)
                    {
                        s.reading.tools = Some(a);
                        cx.stop_propagation();
                        cx.notify();
                    } else {
                        this.bar_menu(e, w, cx)
                    }
                }),
            )
            .w_full()
            .justify_center()
            .flex_none()
            .h(px(55.))
            .child(
                row()
                    .when(self.app_fullscreen(), |d| d.occlude().shadow_lg())
                    .rounded(px(14.))
                    .p(px(4.))
                    .gap(px(2.))
                    .bg(t.chrome)
                    .border_1()
                    .border_color(t.line)
                    .text_color(t.muted)
                    .text_size(ui_size(12.))
                    .when(width > 630. && e.capabilities().dual_mode, |d| {
                        d.child(self.text_chip(
                            e.mode_labels()[usize::from(e.mode() == ViewMode::Source)],
                            Cmd::Mode,
                            false,
                            cx,
                        ))
                    })
                    .when(width > 840., |d| {
                        d.child(div().max_w(px(270.)).truncate().px_2().child(extra))
                    })
                    .when_some(
                        e.text().filter(|_| {
                            e.capabilities().text_encoding
                                && (!self.app_fullscreen() || width > 640.)
                        }),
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
                    .child(line(t))
                    .when(width > 860., |d| {
                        d.child(self.text_chip(
                            tr("适宽"),
                            Cmd::Fit(true),
                            e.zoom_active(Cmd::Fit(true)),
                            cx,
                        ))
                        .child(self.text_chip(
                            tr("适应窗口"),
                            Cmd::Fit(false),
                            e.zoom_active(Cmd::Fit(false)),
                            cx,
                        ))
                    })
                    .child(self.text_chip("−", Cmd::Scale(0.8), false, cx))
                    .child(self.text_chip(scale, Cmd::Presets, self.modal == Modal::Presets, cx))
                    .child(self.text_chip("+", Cmd::Scale(1.25), false, cx))
                    .when(width > 780., |d| d.children(self.status_action(id, cx))),
            )
    }
    pub fn flow_body(
        &mut self,
        id: TabId,
        w: &mut Window,
        cx: &mut Context<Self>,
        frame: &mut anim::Frame,
    ) -> Div {
        let width = self.content_width(id, w, cx);
        // 保留文本标签、侧栏和书签，只替换阅览的中心画布。
        let route = tab(cx, id).visual_route();
        let body = match route {
            Some(RichViewKind::Svg) => Some(self.vector_body(id, w, cx, frame)),
            Some(RichViewKind::Html) => Some(self.document_body(id, w, cx)),
            Some(RichViewKind::Css) => Some(self.css_body(id, width, w, cx)),
            _ => None,
        };
        if let Some(body) = body {
            return row()
                .flex_1()
                .min_h_0()
                .w_full()
                .when(self.chrome.drawer_width() > 0., |r| {
                    r.child(if self.drawer == tree::DRAWER {
                        self.tree_panel(id, w, cx)
                    } else {
                        self.flow_sidebar(id, cx)
                    })
                })
                .child(
                    div()
                        .id(("visual-view", id))
                        .flex()
                        .min_w_0()
                        .min_h_0()
                        .flex_1()
                        .h_full()
                        .child(body),
                )
                .child(self.find_space());
        }
        let rail = self.pane_rail(id, w, cx);
        let tools = self.image_tools(id, cx);
        let still = cx.reduce_motion() || prefs(cx).reduce_motion;
        if let Some(s) = tab_mut(cx, id).text_mut() {
            if s.reading.tick(frame.now, still) {
                w.request_animation_frame();
            }
            s.reading.regions.borrow_mut().clear();
            s.marks.begin(w);
            if let Some((_, time)) = s.reading.flash {
                if time.elapsed() > Duration::from_millis(950) {
                    s.reading.flash = None
                } else {
                    w.request_animation_frame();
                }
            }
        }
        let flow = tab_mut(cx, id).flow_mut().unwrap();
        if flow.motion.running() {
            let dy = flow.motion.frame(frame.now);
            flow.list.scroll_by(px(dy));
            if flow.motion.running() {
                w.request_animation_frame();
            }
        }
        // 只传递到正文格式与内容视口，控制条、提示和侧栏继续使用 UI 主题。
        let t = theme(cx);
        let palette = reading_theme(cx);
        let pdf = tab(cx, id).pdf().is_some();
        if pdf {
            pdf_source_view::prepare(id, cx);
        }
        let base = prefs(cx).content_font_size;
        let grid_view = tab(cx, id).text().is_some_and(TextSession::grid);
        if grid_view && !self.frame.bare {
            let s = tab(cx, id).text().unwrap();
            let height = f32::from(s.flow.list.viewport_bounds().size.height);
            let scale = grid::grid_scale(s, width, height, base);
            let f = tab_mut(cx, id).flow_mut().unwrap();
            f.zoom = scale.into();
            f.display_size = None;
        }
        let flow = tab_mut(cx, id).flow_mut().unwrap();
        let size = if self.frame.bare {
            let zoom = flow.zoom * f64::from(self.flow_scale(w));
            flow.bare_zoom = Some(zoom);
            (base * zoom as f32).clamp(5., 160.)
        } else {
            if let Some(zoom) = flow.bare_zoom.take() {
                flow.zoom_mode = None;
                flow.zoom = zoom;
                flow.display_size = None;
            }
            let effective = (base * flow.zoom as f32).clamp(5., 160.);
            if grid_view {
                effective
            } else {
                flow.animate(effective, frame)
            }
        };
        let c = prefs(cx);
        let reading = !pdf && tab(cx, id).mode() == ViewMode::Reading;
        let grid = reading
            && tab(cx, id)
                .text()
                .is_some_and(|s| s.file.borrow().kind == DocumentKind::Workbook);
        let structured = tab(cx, id).text().is_some_and(TextSession::structured);
        let numbers = reading && !grid && !structured && c.reading_line_numbers;
        let mode = tab(cx, id).flow().unwrap().zoom_mode;
        let wide = mode == Some(config::PictureZoomMode::FitWidth);
        let wrap = tab(cx, id).effective_wrap(c.source_word_wrap);
        let entry = tab(cx, id);
        let source = entry
            .text()
            .filter(|s| s.mode == ViewMode::Source && s.file.borrow().writing_markdown());
        let mono: gpui::SharedString = family(&c.fonts.mono_font, "Consolas").into();
        let mut numbered = Numbered {
            markdown: false,
            gutter: (size * 4.2).max(60.),
            label: size * 0.82,
            pad: 16.,
            end: 6.,
            balance: 0.,
            focus: true,
        };
        let column = if let Some(s) = source {
            let f = s.file.borrow();
            let b = &f.buf;
            let label = (size * 0.76).clamp(9., 40.);
            let pad = (size * 0.9).clamp(10., 20.);
            // 按实际等宽字体测量，避免 9→10、999→1000 或字体替换时行号越界。
            let digits = b.line_count().max(1).ilog10() as usize + 1;
            let sample = "8".repeat(digits);
            let digit_width = w
                .text_system()
                .shape_line(
                    sample.into(),
                    px(label),
                    &[run(&mono, digits, palette.muted)],
                    None,
                )
                .width;
            let gutter = (f32::from(digit_width) + pad * 1.5 + 1.).ceil();
            numbered = Numbered {
                markdown: true,
                gutter: if width > gutter + pad + 48. {
                    gutter
                } else {
                    0.
                },
                label,
                pad,
                end: pad,
                balance: 0.,
                focus: b.line_of(s.flow.head) == b.line_of(s.flow.anchor),
            };
            if wrap && !wide {
                // 对齐阅览的默认页边与 52 字行长，源码大屏限制在 840px。
                // 收窄到约 680px 时两侧外边距连续退到零，不在临界宽度重排一整屏。
                let comfortable = reading_width(width, c.reading_margin_pct)
                    .max(620.)
                    .min((size * 52.).clamp(800., 840.));
                numbered.layout(width, comfortable)
            } else {
                width
            }
        } else if pdf || reading && !grid && !structured {
            let available =
                column_width(width, if wide { 0 } else { c.reading_margin_pct }, numbers);
            // 0% 是用户明确选择铺满；其它档位仍按舒适行长收窄。
            if reading
                && !wide
                && mode != Some(config::PictureZoomMode::ActualSize)
                && c.reading_margin_pct != 0
                && tab(cx, id)
                    .text()
                    .is_some_and(|s| s.file.borrow().preview.md.is_some())
            {
                // 中文约 52 字一行；小屏先让出页边距，大屏避免视线横跨整块显示器。
                available
                    .min((size * 52.).clamp(760., 1120.))
                    .min((width - 72.).max(320.))
            } else {
                available
            }
        } else {
            width
        };
        let list = &tab(cx, id).flow().unwrap().list;
        let accessible = a11y::Frame::new(self, id, w, cx);
        let mut fmt = Format {
            accessible: accessible.clone(),
            numbered,
            viewport: list.viewport_bounds(),
            still: c.reduce_motion || cx.reduce_motion(),
            limit_images: c.markdown_limit_images,
            scrolling: match self.drag {
                Some(Drag::MarkdownMedia(media::Grab::Scroll { tab, at, axis, .. }))
                    if tab == id =>
                {
                    Some((at, axis))
                }
                _ => None,
            },
            panning: match self.drag {
                Some(Drag::MarkdownMedia(media::Grab::Diagram { tab, at, .. })) if tab == id => {
                    Some(at)
                }
                _ => None,
            },
            id,
            width: column,
            hanging: ((width - column) / 2. - if numbers { 40. } else { 0. }).clamp(16., 80.),
            size,
            wrap,
            mono,
            reading: family(&c.fonts.reading_font, "Microsoft YaHei").into(),
            heading: family(&c.fonts.heading_font, "Microsoft YaHei UI").into(),
            t: palette,
            view: cx.weak_entity(),
        };
        let progress = !self.frame.bare;
        let viewing = tab(cx, id)
            .text()
            .is_some_and(|s| s.reading.viewer.is_some());
        let input_ready = self.searches.active.is_none()
            && !viewing
            && self.nav.reading() == Some(id)
            && !pdf
            && self.modal == Modal::None
            && self.closing.is_none();
        if structured || grid {
            grid::follow(tab_mut(cx, id).text_mut().unwrap(), column, size);
        }
        let editing = self.searches.active.is_none()
            && !viewing
            && self.nav.reading() == Some(id)
            && self.modal == Modal::None
            && self.closing.is_none()
            && tab(cx, id).text().is_some_and(TextSession::editable);
        let focused = editing && w.is_window_active() && self.focus.is_focused(w);
        fmt.numbered.focus &= focused;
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
        let format_target = formatting::Target::capture(id, cx);
        let selection = tab(cx, id).flow().and_then(|flow| {
            if structured
                || grid
                || tools.is_some()
                || viewing
                || self.nav.reading() != Some(id)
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
            let visible = |p| flow.caret(p).filter(|r| b.contains(&r.origin));
            if let Some(target) = flow_notes::Target::capture(id, cx) {
                let caret = visible(flow.head).or_else(|| visible(flow.anchor))?;
                return Some(self.book_selection(target, b, caret, cx));
            }
            let caret = visible(flow.head)?;
            let top = if caret.top() - b.top() > px(48.) {
                caret.top() - b.top() - px(46.)
            } else {
                caret.bottom() - b.top() + px(6.)
            };
            let bar_width =
                px(if format_target.is_some() { 150. } else { 82. } * prefs(cx).ui_font_scale);
            let left = (caret.left() - b.left() - bar_width * 0.5)
                .clamp(px(0.), (b.size.width - bar_width).max(px(0.)));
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
                    ))
                    .when_some(format_target, |d, target| {
                        d.child(self.format_button(
                            target,
                            tr("格式"),
                            tr("格式"),
                            formatting::Choice::More,
                            cx,
                        ))
                    }),
            )
        });
        let flow = tab_mut(cx, id).flow_mut().unwrap();
        // GPUI 每帧自动布局可见项，宽度变化也会自动清空测量缓存。
        // 只在字号动画落定后更新离屏高度，避免每帧遍历整本书的 SumTree。
        let (left, inner) = if !reading {
            (
                (width - column - numbered.balance) * 0.5 + numbered.left(),
                numbered.body(column),
            )
        } else {
            ((width - column) * 0.5, column)
        };
        let metrics = (
            if numbered.markdown { inner } else { fmt.width },
            fmt.size,
            fmt.wrap,
        );
        flow.text_left = left;
        flow.text_width = inner;
        if metrics != flow.metrics
            && !flow.display_size.as_ref().is_some_and(anim::Tween::running)
            && (grid_view || !self.ui.rail.running() && !self.ui.drawer.running())
            && !matches!(self.drag, Some(Drag::Margin(_)))
        {
            if flow.metrics.1 > 0. && f32::from(flow.list.viewport_bounds().size.width) == width {
                flow.list.remeasure();
            }
            flow.metrics = metrics;
            if fmt.wrap {
                flow.x = 0.;
            }
        }
        flow.geometry.borrow_mut().clear();
        let list = flow.list.clone();
        let mut page = col()
            .relative()
            .flex_1()
            .h_full()
            .min_w_0()
            .overflow_hidden()
            .bg(palette.surface)
            .on_pinch(cx.listener(move |this, e: &gpui::PinchEvent, w, cx| {
                if e.phase == gpui::TouchPhase::Moved
                    && this.modal == Modal::None
                    && !this.frame.bare
                    && !tab(cx, id).text().is_some_and(|s| s.reading.viewing())
                {
                    this.focus_pane(id, w, cx);
                    if this.nav.reading() == Some(id) {
                        let k = 1. + f64::from(e.delta);
                        if let Some(s) = tab_mut(cx, id).text_mut()
                            && s.reading.zoom_diagram(e.position, true, k.ln() as f32)
                        {
                            cx.notify();
                        } else {
                            this.act(Cmd::Scale(k), w, cx);
                        }
                    }
                }
            }));
        if let Some(s) = tab(cx, id).text() {
            let f = s.file.borrow();
            if grid || structured {
                if s.grid() {
                    page = page.child(grid::controls(
                        id,
                        s,
                        &f,
                        column,
                        size,
                        self.app_fullscreen(),
                        cx,
                    ));
                    let mut painter = Painter {
                        fmt: &fmt,
                        flow: &s.flow,
                        requests: Default::default(),
                        session: Some(s),
                        cx,
                        w,
                        editing: false,
                        show_caret: false,
                        live: false,
                    };
                    if s.structured.header && f.preview.table.is_some() {
                        page = page.child(painter.sheet_row(s, &f, 0, true));
                    }
                } else if let Some(doc) = &f.preview.tree {
                    page = page.when(!self.app_fullscreen(), |d| {
                        d.child(tree_view::controls(id, s, &f, doc, cx))
                    });
                } else if !f.fresh() {
                    page = page.child(div().p_3().text_color(t.muted).child(tr("正在解析…")));
                }
            }
            if let Some(error) = f.flow_notes.as_ref().and_then(|l| l.error.as_ref()) {
                page = page.child(
                    div()
                        .px_4()
                        .py_2()
                        .text_color(t.accent)
                        .child(error.clone()),
                );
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
            } else {
                None
            };
            if let Some(error) = &f.preview.problem {
                let byte = error.byte;
                let message = trf!(
                    "第 {} 行，第 {} 列 · {}　定位源码",
                    error.line,
                    error.column,
                    tr(error.message)
                );
                page = page.child(
                    row()
                        .id("parse-error")
                        .flex_none()
                        .px_4()
                        .py_2()
                        .bg(t.soft)
                        .text_color(t.accent)
                        .cursor_pointer()
                        .child(message)
                        .on_click(cx.listener(move |this, _, w, cx| {
                            if tab(cx, id).mode() == ViewMode::Reading {
                                this.toggle_mode(w, cx);
                            }
                            let s = tab_mut(cx, id).text_mut().unwrap();
                            s.locate(byte);
                            s.flow.reveal = true;
                            w.focus(&this.focus, cx);
                            cx.notify();
                        })),
                );
            }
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
            .bg(palette.surface)
            .text_color(palette.ink)
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .cursor(
                if matches!(
                    self.drag,
                    Some(Drag::FlowPan(..) | Drag::MarkdownMedia(media::Grab::Pan { .. }))
                ) {
                    CursorStyle::ClosedHand
                } else if structured || grid {
                    CursorStyle::Arrow
                } else if self.space {
                    CursorStyle::OpenHand
                } else {
                    CursorStyle::IBeam
                },
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, e, w, cx| this.press_text(id, e, w, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &gpui::MouseDownEvent, w, cx| {
                    if let Some(s) = tab_mut(cx, id).text_mut()
                        && let Some(a) = s.reading.photo_at(e.position)
                    {
                        s.reading.tools = Some(a);
                        cx.stop_propagation();
                        cx.notify();
                    } else {
                        this.bar_menu(e, w, cx)
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e, w, cx| {
                    if !structured && !grid {
                        this.press_text(id, e, w, cx)
                    } else if tab(cx, id).flow().is_some_and(|f| f.range().is_empty()) {
                        this.reading_press(id, e, cx);
                    }
                }),
            )
            .child(
                gpui::list(list, move |i, w, cx| {
                    let e = tab(cx, id);
                    let mut painter = Painter {
                        fmt: &fmt,
                        flow: e.flow().unwrap(),
                        requests: Default::default(),
                        session: e.text(),
                        cx,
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
                    let keys = painter.requests.into_inner();
                    let owner = e.owner;
                    // 预量高度不等于上屏。非图片资源以已绘制的列表项为单位登记，
                    // 插图由 region 按自身裁剪后的像素矩形登记，长段落也不会误播。
                    let d = d.when(!keys.is_empty(), |d| {
                        d.relative().child(
                            gpui::canvas(
                                |_, _, _| (),
                                move |b, _, w, cx| {
                                    if b.intersect(&w.content_mask().bounds).size.height > px(0.) {
                                        for key in keys {
                                            mm::mark(cx, owner, key, false);
                                        }
                                    }
                                },
                            )
                            .absolute()
                            .inset_0(),
                        )
                    });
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
                            paint_numbers(id, b, column, palette, w, cx);
                        }
                        if input_ready {
                            w.handle_input(&focus, ElementInputHandler::new(b, input), cx);
                        }
                        let wrap = tab(cx, id).effective_wrap(window_prefs(w, cx).source_word_wrap);
                        // 先画、再看插入点是否真的出界。刚换行时新项还没量过，
                        // bounds_for_item 返回 None 并不等于它在屏幕之外。
                        let entry = tab_mut(cx, id);
                        if let Some(s) = entry.text_mut()
                            && s.file.borrow().native_ebook()
                        {
                            s.marks.paint_dots(b, palette, w);
                            s.measure_book(b, w);
                        }
                        if let Some(s) = entry.text_mut()
                            && let Some((byte, dy)) = s.reading.restore.take()
                        {
                            let rect = s.flow.caret(byte).or_else(|| {
                                s.reading
                                    .regions
                                    .borrow()
                                    .iter()
                                    .find(|r| r.raw.contains(&byte) && r.action.is_some())
                                    .map(|r| r.bounds)
                            });
                            if let Some(rect) = rect {
                                let delta = rect.top() - b.top() - dy;
                                if delta.abs() > px(0.25) {
                                    s.flow.list.scroll_by(delta);
                                    w.refresh();
                                }
                            }
                        }
                        let Some(f) = entry.flow_mut() else { return };
                        if !viewing && std::mem::take(&mut f.reveal) {
                            // 虚拟行尚未测量时允许再排几帧；隐藏语法/空单元格可能永远没有光标。
                            let retries = std::mem::take(&mut f.reveal_retries);
                            let context = std::mem::take(&mut f.reveal_context);
                            if let Some(c) = f.caret(f.head) {
                                let dy = if c.top() < b.top() {
                                    c.top() - b.top()
                                } else {
                                    // 前面 320 px 已预量；向上滚时 GPUI 会把距离换成
                                    // 真正的上一块和非负项内偏移。长段落先保证命中可见。
                                    let room = if context
                                        && f.list.logical_scroll_top().offset_in_item == px(0.)
                                    {
                                        (b.size.height * 0.25).min(px(128.))
                                    } else {
                                        px(0.)
                                    };
                                    (c.bottom() - b.bottom()).max(-room)
                                };
                                let before = f.x;
                                if !wrap {
                                    f.x = (f.x
                                        + f32::from(
                                            (c.left() - b.left() - px(f.text_left)).min(px(0.))
                                                + (c.right()
                                                    - b.left()
                                                    - px(f.text_left + f.text_width))
                                                .max(px(0.)),
                                        ))
                                    .max(0.);
                                }
                                if dy != px(0.) || before != f.x {
                                    f.list.scroll_by(dy);
                                    w.refresh();
                                }
                            } else if retries < 4
                                && let Some(s) = entry.text()
                                && s.flow.list.item_count() > 0
                            {
                                let list = &s.flow.list;
                                let item = s
                                    .item(&s.file.borrow(), s.flow.head)
                                    .min(list.item_count() - 1);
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
                                    // 重试也不能把负偏移带入下一帧滚轮/自动校正。
                                    s.flow.scroll(item);
                                    true
                                };
                                if moved && let Some(flow) = entry.flow_mut() {
                                    flow.reveal_retries = retries + 1;
                                    flow.reveal_context = context;
                                    flow.reveal = true;
                                    w.refresh();
                                }
                            }
                        }
                        let hitbox = hit.id;
                        w.on_mouse_event(move |e: &gpui::ScrollEvent, phase, w, cx| {
                            if viewing
                                || !phase.capture()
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
        let viewport = a11y::container(viewport, id, accessible, cx);
        let format_h = self.format_inset(id, w, cx);
        // 外层 page 是本栏，视口才是正文。先放预算内的格式行，避免二次扣高。
        page = page.children(self.format_bar(id, width, format_h, cx));
        let reopen = self.format_reopen(id, cx)
            && !viewing
            && (self.chrome.toolbar.is_none() || self.nav.reading() != Some(id))
            && self.pane_height(id, w, cx) >= 96.
            && width >= 116.;
        // 分栏边缘有时恰好在整窗中央，避开全局 68px 展开把手的实际热区。
        let handle_right = if self.split.is_some() {
            self.pane_left(id)
        } else {
            self.chrome.content.x
        } + width
            - 10.;
        let center = self.chrome.title.w * 0.5;
        let avoid = self.document_toolbar_folded(cx)
            && handle_right > center - 34.
            && handle_right - 84. * prefs(cx).ui_font_scale < center + 34.;
        page = page.child(
            row()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(viewport)
                .when(reopen, |d| {
                    d.child(
                        self.format_handle(id, true, cx)
                            .absolute()
                            .right(px(rail.width + 10.))
                            .top(px(5.))
                            .when(avoid, |d| d.top(px(44.))),
                    )
                })
                .children(selection)
                .children(self.flow_editor(id, cx))
                .children(self.format_panel(id, cx))
                .children(tools)
                .when(rail.width > 0., |r| r.child(self.flow_rail(id, rail, cx)))
                .children(self.media_layer(id, w, cx)),
        );
        if let Some(s) = tab(cx, id).text().filter(|s| s.grid()) {
            page = page.child(grid::footer(id, s, column, size, self.app_fullscreen(), cx));
        }
        if self.split.is_none() && self.chrome.reader.bottom > 0. {
            let h = self.chrome.reader.bottom;
            let (hud, full) = if let Some(s) = tab(cx, id)
                .text()
                .filter(|s| s.file.borrow().writing_markdown())
            {
                let full = chrome_layout::status_height(prefs(cx).ui_font_scale);
                (
                    self.markdown_status(id, s, width + rail.width, full, w, cx),
                    full,
                )
            } else {
                (self.flow_hud(id, width, cx), 55.)
            };
            page = page.child(
                col()
                    .relative()
                    .w_full()
                    .flex_none()
                    .overflow_hidden()
                    .h(px(h))
                    .child(hud.opacity((h / full).min(1.)))
                    .when(!self.hud_visible(cx), |d| {
                        d.child(div().absolute().inset_0().occlude())
                    }),
            );
        }
        if self.hud_for(id).zooming(id) {
            let flow = tab(cx, id).flow().unwrap();
            page = page.child(
                row()
                    .absolute()
                    .right_4()
                    .top(px(format_h + 16.))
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
            .when(self.chrome.drawer_width() > 0., |d| {
                d.child(if self.drawer == tree::DRAWER {
                    self.tree_panel(id, w, cx)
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

#[test]
fn illustration_supports_network_and_unc() {
    let doc = Some(Path::new(r"C:\local\doc.md"));
    assert!(matches!(
        mm::resolve(doc, "https://example.org/a.png").0,
        mm::Reference::Http(_)
    ));
    for url in [
        "%5C%5Cserver%5Cshare%5Cx.png",
        "//server/share/x",
        "file://server/share/x",
    ] {
        assert!(
            matches!(mm::resolve(doc,url).0,mm::Reference::File(p) if p.is_absolute()),
            "{url}"
        );
    }
}
