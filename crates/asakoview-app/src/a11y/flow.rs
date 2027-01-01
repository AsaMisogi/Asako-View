//! 从同一个 WrappedLine 读折行和字形，不参与测量、绘制、鼠标命中。
use super::*;
use text_editor::Hit;

pub(super) type Cache = HashMap<(usize, usize), Cached>;
#[derive(Default)]
pub(crate) struct FlowCache(RefCell<Cache>);
impl FlowCache {
    #[cfg(all(test, windows))]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.borrow().is_empty()
    }

    pub(super) fn take(&self) -> Cache {
        self.0.take()
    }
}
pub(super) struct Cached {
    view: View,
    layout: std::sync::Weak<gpui::LineLayout>,
    bytes: Range<usize>,
    height: Pixels,
    line: Line,
    direction: TextDirection,
}

type Span = (Range<usize>, Range<usize>, Option<String>);

/// 显示字节落在两个 span 的公共端点时，分别向内取边界。例如 **甲**[乙](url)
/// 的两个相邻字并不相邻于源码。实体、脚注等非等长原子只能整体选，不能
/// 用显示串的字节数去截一个可能处在多字节字符中间的源码位置。
pub(super) fn source(spans: &[Span], start: usize, bytes: Range<usize>) -> Range<usize> {
    let edge = |n: usize, right: bool| {
        let k = spans.partition_point(|(a, _, _)| a.end < n || !right && a.end == n);
        let Some((a, b, _)) = spans.get(k).filter(|(a, _, _)| a.start <= n) else {
            return start + n;
        };
        if a.len() == b.len() {
            b.start + (n - a.start)
        } else if right {
            b.end
        } else {
            b.start
        }
    };
    edge(bytes.start, false)..edge(bytes.end, true)
}

fn suffix(e: &TabEntry, end: usize, rich: bool) -> (usize, usize) {
    if let Some(s) = e.text() {
        let file = s.file.borrow();
        let buf = &file.buf;
        let next = buf
            .line_start(buf.line_of(end) + 1)
            .unwrap_or(buf.text().len());
        let tail = buf.text().get(end..next).unwrap_or_default();
        // 行尾闭合标记属于源文档，不进入 value；保留其后的真换行。
        let rest = if rich {
            let tail = tail.trim_start_matches(['*', '_', '~', '`', '=']);
            if let Some(url) = tail.strip_prefix("](")
                && let Some((_, after)) = url.split_once(')')
            {
                after
            } else {
                tail
            }
        } else {
            tail
        };
        (
            end + tail.len() - rest.len(),
            usize::from(rest.starts_with('\n')),
        )
    } else {
        let pages = &e.pdf().unwrap().source.pages;
        let page = end / PAGE;
        let Some(data) = pages.get(&page) else {
            return (end, 0);
        };
        let tail = data.formatted_text().get(end % PAGE..).unwrap_or_default();
        (
            end,
            tail.bytes().take(2).take_while(|&c| c == b'\n').count(),
        )
    }
}

fn glyph_x(hit: &Hit, wrap: usize) -> Pixels {
    let line = &hit.line;
    wrap.checked_sub(1)
        .and_then(|i| line.wrap_boundaries.get(i))
        .map_or(px(0.), |b| {
            line.unwrapped_layout.runs[b.run_ix].glyphs[b.glyph_ix]
                .position
                .x
        })
}

/// 即便一条源码逻辑行有十万字，也只走横向窗口内的字形；每个 run 按绘制
/// 位置二分，保留两边相邻字形确定 advance。不按字节顺序假定字形也单调。
fn glyphs(
    hit: &Hit,
    row: Range<usize>,
    x0: Pixels,
    clip: Bounds<Pixels>,
) -> Vec<(usize, Pixels, Pixels)> {
    let layout = &hit.line.unwrapped_layout;
    let left = x0 + clip.left() - hit.origin.x;
    let right = x0 + clip.right() - hit.origin.x;
    let mut visible = Vec::new();
    for (i, r) in layout.runs.iter().enumerate() {
        let g = &r.glyphs;
        if g.is_empty() || g[0].position.x > right {
            continue;
        }
        let first = g.partition_point(|p| p.position.x < left).saturating_sub(1);
        let last = g.partition_point(|p| p.position.x <= right);
        for j in first..last {
            if !row.contains(&g[j].index) {
                continue;
            }
            let next = g
                .get(j + 1)
                .or_else(|| layout.runs[i + 1..].iter().find_map(|r| r.glyphs.first()));
            let end = next.map_or(layout.width, |p| p.position.x);
            if end >= left {
                visible.push((g[j].index, g[j].position.x - x0, end - x0));
            }
        }
    }
    visible
}

fn build(
    hit: &Hit,
    row: Range<usize>,
    x0: Pixels,
    clip: Bounds<Pixels>,
    e: &TabEntry,
    view: View,
) -> Option<Cached> {
    let mut glyphs = glyphs(hit, row.clone(), x0, clip);
    if glyphs.is_empty() && !row.is_empty() {
        return None;
    }
    let rtl = glyphs
        .first()
        .zip(glyphs.last())
        .is_some_and(|(a, b)| a.0 > b.0);
    let direction = if rtl {
        TextDirection::RightToLeft
    } else {
        TextDirection::LeftToRight
    };
    glyphs.sort_by_key(|g| g.0);
    let left = glyphs.first().map_or(row.start, |g| g.0);
    // 末尾不可见时只保留最后命中字素；不扫描其后整条未折行源码。
    let text = &hit.line.text;
    let right = if hit.line.wrap_width.is_some()
        || hit.origin.x + hit.line.unwrapped_layout.width <= clip.right()
    {
        // 行末可能是合字，最后一个 glyph 的 index 不一定等于末字素起点。
        row.end
    } else if let Some(&(i, _, _)) = glyphs.last() {
        i + text.get(i..row.end)?.graphemes(true).next()?.len()
    } else {
        row.end
    };
    let bytes = left..right;
    let mut value = text.get(bytes.clone())?.to_owned();
    let len = value.len();
    let end = source(&hit.spans, hit.start, bytes.clone()).end;
    let (lf, count) = if right == text.len() {
        suffix(e, end, !hit.spans.is_empty())
    } else {
        (end, 0)
    };
    value.extend(std::iter::repeat_n('\n', count));
    let h = f32::from(hit.height) as f64;
    let mut last = 0.;
    let line = Line::new(value, |r| {
        if r.start >= len {
            let i = r.start - len;
            return (lf + i..lf + i + 1, Rect::new(last, 0., last, h));
        }
        let display = left + r.start..left + r.end;
        let first = glyphs.partition_point(|g| g.0 < display.start);
        let end = glyphs.partition_point(|g| g.0 < display.end);
        let bounds = glyphs[first..end]
            .iter()
            .map(|&(_, l, r)| Rect::new(f32::from(l) as f64, 0., f32::from(r) as f64, h))
            .reduce(|a, b| a.union(b))
            .unwrap_or(Rect::new(last, 0., last, h));
        last = if rtl { bounds.x0 } else { bounds.x1 };
        (source(&hit.spans, hit.start, display), bounds)
    });
    Some(Cached {
        view,
        layout: Arc::downgrade(&hit.line.unwrapped_layout),
        bytes,
        height: hit.height,
        line,
        direction,
    })
}

impl Frame {
    pub(crate) fn flow(&self, hit: &Hit, w: &Window, cx: &App) {
        let clip = w.content_mask().bounds;
        let h = hit.height;
        let first = ((clip.top() - hit.origin.y) / h).floor() as usize;
        let end = (((clip.bottom() - hit.origin.y) / h).ceil() as usize)
            .min(hit.line.wrap_boundaries.len() + 1);
        if first >= end || clip.size.width <= px(0.) {
            return;
        }
        let e = tab(cx, self.id);
        let cache = &e.flow().unwrap().accessible_lines;
        let layout = &hit.line.unwrapped_layout;
        let boundary = |i: usize| {
            hit.line.wrap_boundaries.get(i).map_or(hit.line.len(), |b| {
                layout.runs[b.run_ix].glyphs[b.glyph_ix].index
            })
        };
        let scale = w.scale_factor() as f64;
        let mask = physical(clip, w.scale_factor());
        let mut state = self.state.borrow_mut();
        for i in first..end {
            let row = i.checked_sub(1).map_or(0, boundary)..boundary(i);
            let key = (hit.start, row.start);
            let x0 = glyph_x(hit, i);
            let x = f32::from(hit.origin.x) as f64;
            let y = f32::from(hit.origin.y + h * i as f32) as f64;
            let previous = state.previous.remove(&key).filter(|c| {
                c.view == self.view
                    && c.height == h
                    && c.bytes == row
                    && c.layout.ptr_eq(&Arc::downgrade(layout))
                    && (layout.width <= clip.size.width || hit.line.wrap_width.is_some())
            });
            let Some(c) = previous.or_else(|| build(hit, row, x0, clip, e, self.view)) else {
                continue;
            };
            let project = |b: Rect| {
                Rect::new(
                    (x + b.x0) * scale,
                    (y + b.y0) * scale,
                    (x + b.x1) * scale,
                    (y + b.y1) * scale,
                )
            };
            let mut parts = fragments(&c.line, c.direction, mask, project, self.selection);
            // 最后一空行没有字形，仍需合法的第 0 个插入点。
            if self.editable && c.line.units.is_empty() {
                let bounds = project(Rect::new(0., 0., 1.5, f32::from(h) as f64)).intersect(mask);
                if !bounds.is_empty() {
                    let mut node = Node::new(Role::TextRun);
                    node.set_value("");
                    node.set_bounds(bounds);
                    node.set_character_lengths([]);
                    node.set_character_positions([]);
                    node.set_character_widths([]);
                    node.set_word_starts([]);
                    node.set_text_direction(c.direction);
                    node.add_action(Action::ScrollIntoView);
                    parts.push(Fragment {
                        offset: 0,
                        node,
                        mapping: Mapping {
                            source: vec![],
                            start: hit.start,
                            bounds,
                            clip: mask,
                        },
                    });
                }
            }
            if let Some(s) = e.pdf()
                && let Some(start) = parts.first().map(|p| p.mapping.start)
                && start > 0
                && start % PAGE == 0
                && let Some(prev) = s.source.pages.get(&(start / PAGE - 1))
                && let Some((_, previous)) = state.rows.range_mut(..key).next_back()
            {
                // 只在两页真正相邻上屏时补 PdfSource::selected 的页间分隔符。
                join_pages(previous, start - PAGE + prev.formatted_text().len(), start);
            }
            state.rows.insert(key, parts);
            cache.0.borrow_mut().insert(key, c);
        }
    }
}

fn join_pages(previous: &mut Vec<Fragment>, end: usize, next: usize) {
    let Some(last) = previous.last().filter(|f| f.mapping.end() == end) else {
        return;
    };
    let r = last.mapping.bounds;
    let line = Line::new("\n\n".into(), |b| {
        let source = if b.start == 0 { end..end } else { end..next };
        (source, Rect::new(r.x1, r.y0, r.x1, r.y1))
    });
    let mut separator = fragments(
        &line,
        TextDirection::LeftToRight,
        last.mapping.clip,
        |r| r,
        None,
    );
    if let Some(part) = separator.first_mut() {
        part.offset = usize::MAX;
    }
    previous.extend(separator);
}
