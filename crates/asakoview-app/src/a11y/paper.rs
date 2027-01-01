//! PDF、分页书、幻灯片共用原页字框。行分析只依赖 PageText，全部放在后台。
//! 纸面投影只使用这一帧传入画布的 v，不能读取动画终点 s.view。
use super::*;
use canvas::links;

pub(crate) struct PageLines(Vec<Row>);
struct Row {
    line: Line,
    bounds: Rect,
    direction: TextDirection,
}

fn rect(r: TextRect) -> Rect {
    Rect::new(r.x, r.y, r.x + r.width, r.y + r.height)
}
fn boxed(c: &CharBox) -> Option<Rect> {
    c.bounds
        .filter(|r| r.valid() && r.width > 0. && r.height > 0. && !matches!(c.ch, '\r' | '\n'))
        .map(rect)
}

fn direction(a: Rect, b: Rect) -> Option<TextDirection> {
    use TextDirection::*;
    let x = (b.x0 + b.x1 - a.x0 - a.x1) * 0.5;
    let y = (b.y0 + b.y1 - a.y0 - a.y1) * 0.5;
    let em = a.height().max(b.height()).max(a.width().min(b.width()));
    let gap_x = (a.x0 - b.x1).max(b.x0 - a.x1);
    let gap_y = (a.y0 - b.y1).max(b.y0 - a.y1);
    if gap_y < 0. && gap_x <= em * 1.5 && x.abs() >= y.abs() {
        Some(if x < 0. { RightToLeft } else { LeftToRight })
    } else if gap_x < 0. && gap_y <= em * 0.45 && x.abs() < y.abs() {
        Some(if y < 0. { BottomToTop } else { TopToBottom })
    } else {
        None
    }
}

impl PageLines {
    pub(crate) fn new(page: usize, text: &PageText) -> Self {
        let mut rows = Vec::new();
        let chars = &text.chars;
        let mut first = 0;
        let mut last = None;
        let mut dir = None;
        for (i, c) in chars.iter().enumerate() {
            // PDFium 生成的 CRLF 同属前行，不能在 CR 和 LF 之间断开。
            let hard =
                c.ch == '\n' || c.ch == '\r' && chars.get(i + 1).is_none_or(|n| n.ch != '\n');
            if hard {
                Self::push(&mut rows, page, chars, first..i + 1, dir);
                first = i + 1;
                last = None;
                dir = None;
                continue;
            }
            let Some(r) = boxed(c) else { continue };
            if let Some(prev) = last {
                let next = direction(prev, r);
                if next.is_none() || dir.is_some() && next != dir {
                    Self::push(&mut rows, page, chars, first..i, dir);
                    first = i;
                    dir = None;
                } else {
                    dir = next;
                }
            }
            last = Some(r);
        }
        Self::push(&mut rows, page, chars, first..chars.len(), dir);
        Self(rows)
    }

    fn push(
        rows: &mut Vec<Row>,
        page: usize,
        chars: &[CharBox],
        range: Range<usize>,
        dir: Option<TextDirection>,
    ) {
        let start = page * PAGE + range.start;
        let chars = &chars[range];
        let Some(bounds) = chars.iter().filter_map(boxed).reduce(|a, b| a.union(b)) else {
            return;
        };
        let direction = dir.unwrap_or(TextDirection::LeftToRight);
        let mut offsets: Vec<_> = chars
            .iter()
            .scan(0, |n, c| {
                let i = *n;
                *n += c.ch.len_utf8();
                Some(i)
            })
            .collect();
        let value: String = chars.iter().map(|c| c.ch).collect();
        offsets.push(value.len());
        let mut prev = None;
        let line = Line::new(value, |bytes| {
            let a = offsets.partition_point(|&n| n < bytes.start);
            let b = offsets.partition_point(|&n| n < bytes.end);
            let source = start + a..start + b;
            // 合成空白与换行占下标却无墨迹；给零 advance，不借整行框当作单字框。
            let ink = chars[a..b]
                .iter()
                .filter_map(boxed)
                .reduce(|a, b| a.union(b));
            let r = ink.unwrap_or_else(|| {
                let p: Rect = prev.unwrap_or(bounds);
                let trailing = prev.is_some();
                match direction {
                    TextDirection::LeftToRight | TextDirection::RightToLeft => {
                        let x = if trailing == (direction == TextDirection::LeftToRight) {
                            p.x1
                        } else {
                            p.x0
                        };
                        Rect::new(x, p.y0, x, p.y1)
                    }
                    _ => {
                        let y = if trailing == (direction == TextDirection::TopToBottom) {
                            p.y1
                        } else {
                            p.y0
                        };
                        Rect::new(p.x0, y, p.x1, y)
                    }
                }
            });
            prev = Some(r);
            (source, r)
        });
        rows.push(Row {
            line,
            bounds,
            direction,
        });
    }
}

struct Projection {
    rotation: Rotation,
    metrics: PageMetrics,
    origin: (f64, f64),
    zoom: f64,
    scale: f64,
}
impl Projection {
    fn apply(&self, r: Rect) -> Rect {
        let b = self.rotation.rect(
            TextRect {
                x: r.x0,
                y: r.y0,
                width: r.width(),
                height: r.height(),
            },
            self.metrics,
        );
        let x = |n: f64| (self.origin.0 + n * self.zoom) * self.scale;
        let y = |n: f64| (self.origin.1 + n * self.zoom) * self.scale;
        Rect::new(x(b.x), y(b.y), x(b.x + b.width), y(b.y + b.height))
    }
    fn direction(&self, dir: TextDirection) -> TextDirection {
        use TextDirection::*;
        let dirs = [LeftToRight, TopToBottom, RightToLeft, BottomToTop];
        let turns = match self.rotation {
            Rotation::R0 => 0,
            Rotation::R90 => 1,
            Rotation::R180 => 2,
            Rotation::R270 => 3,
        };
        dirs[(dirs.iter().position(|&d| d == dir).unwrap() + turns) % 4]
    }
}

impl Frame {
    pub(crate) fn paper(&self, v: &ViewportState, b: Bounds<Pixels>, w: &Window, cx: &mut App) {
        let s = doc(cx, self.id);
        let clip = b.intersect(&w.content_mask().bounds);
        let selected = self
            .selection
            .map(|(a, _)| a / PAGE)
            .filter(|&p| p < s.meta.pages.len());
        let mut wanted: Vec<_> = selected.into_iter().collect();
        for page in s.pages(v) {
            let visible =
                canvas::bounds(canvas::relative(&s.layout, page, v), b.origin).intersect(&clip);
            if Some(page) != selected && visible.size.width > px(0.) && visible.size.height > px(0.)
            {
                wanted.push(page);
            }
        }
        links::accessible(self.id, &wanted, cx);
        let s = doc(cx, self.id);
        let mask = physical(clip, w.scale_factor());
        let mut state = self.state.borrow_mut();
        for page in wanted {
            let Some(rows) = links::lines(s, page) else {
                continue;
            };
            let p = canvas::relative(&s.layout, page, v);
            let projection = Projection {
                rotation: s.layout.rotation(page),
                metrics: s.meta.pages[page],
                origin: (
                    p.x + f32::from(b.left()) as f64,
                    p.y + f32::from(b.top()) as f64,
                ),
                zoom: v.zoom(),
                scale: w.scale_factor() as f64,
            };
            for row in &rows.0 {
                let line = &row.line;
                let start = line.units[0].source.start;
                let end = line.units.last().unwrap().source.end;
                let selected = self
                    .selection
                    .is_some_and(|(a, b)| a.min(b) < end && a.max(b) > start);
                if !selected && projection.apply(row.bounds).intersect(mask).is_empty() {
                    continue;
                }
                let parts = fragments(
                    line,
                    projection.direction(row.direction),
                    mask,
                    |r| projection.apply(r),
                    self.selection,
                );
                state.rows.insert((start, 0), parts);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn projection_rotates_before_zoom_scroll_pane_and_dpi() {
        // 页面相对位置 (30,40) - 滚动 (50,20) + pane (100,20) = (80,40)。
        let glyph = Rect::new(10., 20., 15., 28.);
        for (rotation, coords, direction) in [
            (
                Rotation::R0,
                (10., 20., 15., 28.),
                TextDirection::LeftToRight,
            ),
            (
                Rotation::R90,
                (272., 10., 280., 15.),
                TextDirection::TopToBottom,
            ),
            (
                Rotation::R180,
                (185., 272., 190., 280.),
                TextDirection::RightToLeft,
            ),
            (
                Rotation::R270,
                (20., 185., 28., 190.),
                TextDirection::BottomToTop,
            ),
        ] {
            let p = Projection {
                rotation,
                metrics: PageMetrics {
                    width: 200.,
                    height: 300.,
                },
                origin: (80., 40.),
                zoom: 2.,
                scale: 1.5,
            };
            let (l, t, r, b) = coords;
            assert_eq!(
                p.apply(glyph),
                Rect::new(120. + 3. * l, 60. + 3. * t, 120. + 3. * r, 60. + 3. * b)
            );
            assert_eq!(p.direction(TextDirection::LeftToRight), direction);
        }
    }

    #[test]
    fn paper_no_ocr_and_hard_break_keeps_its_character_indices() {
        assert!(PageLines::new(0, &PageText { chars: vec![] }).0.is_empty());
        let chars = "中A\r\n文"
            .chars()
            .enumerate()
            .map(|(i, ch)| CharBox {
                ch,
                bounds: (!ch.is_control()).then_some(TextRect {
                    x: 10. * i as f64,
                    y: 5.,
                    width: 9.,
                    height: 11.,
                }),
            })
            .collect();
        let rows = PageLines::new(2, &PageText { chars }).0;
        assert_eq!(rows.len(), 2);
        let u = &rows[0].line.units[2];
        assert_eq!(u.source, 2 * PAGE + 2..2 * PAGE + 4);
        assert_eq!(u.bytes.len(), 2);
        assert_eq!(rows[1].line.units[0].source.start, 2 * PAGE + 4);
    }
}
