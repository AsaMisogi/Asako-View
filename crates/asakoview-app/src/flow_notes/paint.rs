use super::*;
use crate::text_editor::Hit;
use gpui::Rgba;
use std::ops::Range;

// 跟随实际纸色而非窗口的深浅主题。自定义浅墨时逐级降低覆盖，线条则向反差色靠拢。
fn colors(t: Theme, value: u32) -> (Rgba, Rgba) {
    let raw = rgb(value);
    let line = tint_until(raw, on_color(t.surface), t.surface, 3.1);
    let mut fill = if contrast(raw, t.surface) < 1.16 {
        mix(raw, line, 0.5)
    } else {
        raw
    };
    let minimum = contrast(t.ink, t.surface).min(4.5);
    let mut alpha = if t.is_dark { 0.26 } else { 0.39 };
    while alpha > 0.06 && contrast(t.ink, mix(t.surface, fill, alpha)) < minimum {
        alpha *= 0.75
    }
    fill.a = alpha;
    (fill, line)
}
impl View {
    pub fn begin(&mut self, w: &mut Window) {
        self.hits.get_mut().clear();
        self.dots.get_mut().clear();
        if let Some((_, time)) = self.flash {
            if time.elapsed().as_millis() >= 900 {
                self.flash = None
            } else {
                w.request_animation_frame()
            }
        }
    }
    /// 只查询可见折行。显示区间与 Markdown 源区间逐段投影；颜色相同也保留独立 ID。
    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &self,
        layer: &Layer,
        hit: &Hit,
        row: Range<usize>,
        y: Pixels,
        pos: impl Fn(usize) -> Pixels,
        clip: Bounds<Pixels>,
        t: Theme,
        w: &mut Window,
    ) {
        let h = hit.height;
        let mut draw = |a: Range<usize>, b: Range<usize>| {
            let lo = a.start.max(row.start);
            let hi = a.end.min(row.end);
            if lo >= hi {
                return;
            }
            let start = b.start + (lo - a.start).min(b.len());
            let end = if hi == a.end {
                b.end
            } else {
                b.start + (hi - a.start).min(b.len())
            };
            layer.index.visit(&layer.book.marks, start..end, &mut |m| {
                let l = lo.max(a.start + m.start.saturating_sub(b.start));
                let r = if m.end >= b.end {
                    hi
                } else {
                    hi.min(a.start + m.end.saturating_sub(b.start))
                };
                if l >= r {
                    return;
                }
                let (x0, x1) = (pos(l), pos(r));
                let b = Bounds::new(hit.origin + point(x0.min(x1), y), size((x1 - x0).abs(), h));
                let visible = b.intersect(&clip);
                if visible.size.width <= px(0.) || visible.size.height <= px(0.) {
                    return;
                }
                self.hits.borrow_mut().push((visible, m.id));
                let (fill, line) = colors(t, m.rgb);
                if let Some((id, at)) = self.flash
                    && id == m.id
                {
                    let alpha = 0.22 * (1. - at.elapsed().as_secs_f32() / 0.9).max(0.);
                    w.paint_quad(
                        gpui::fill(
                            b,
                            Rgba {
                                a: alpha,
                                ..t.accent
                            },
                        )
                        .corner_radii(px(3.)),
                    );
                }
                match m.kind {
                    Kind::Highlight => w.paint_quad(gpui::fill(b, fill).corner_radii(px(3.))),
                    Kind::Note | Kind::Underline | Kind::Strikeout => {
                        let dy = if m.kind == Kind::Strikeout {
                            h * 0.52
                        } else {
                            h - px(4.)
                        };
                        let stroke =
                            Bounds::new(b.origin + point(px(0.), dy), size(b.size.width, px(1.5)));
                        w.paint_quad(gpui::fill(stroke, line));
                    }
                }
                if m.note.is_some() && m.start >= start && m.start < end {
                    self.dots
                        .borrow_mut()
                        .push((hit.origin.x, b.center().y, line, m.id));
                }
            })
        };
        if hit.spans.is_empty() {
            draw(0..hit.line.len(), hit.start..hit.start + hit.line.len());
        } else {
            // 显示坐标始终按排版顺序递增，即使源坐标因样式乱序。
            let first = hit.spans.partition_point(|(a, _, _)| a.end <= row.start);
            for (a, b, _) in &hit.spans[first..] {
                if a.start >= row.end {
                    break;
                }
                draw(a.clone(), b.clone())
            }
        }
    }
    /// 在正文裁剪区外、列表视口内画点，避开文字和浮条，不改变行高。
    pub fn paint_dots(&self, b: Bounds<Pixels>, t: Theme, w: &mut Window) {
        for &(left, y, color, id) in self.dots.borrow().iter() {
            let x = (left - px(11.)).max(b.left() + px(6.));
            let center = point(x, y);
            if !b.contains(&center) {
                continue;
            }
            let dot = Bounds::new(center - point(px(4.), px(4.)), size(px(8.), px(8.)));
            w.paint_quad(gpui::fill(dot.dilate(px(2.)), t.surface).corner_radii(px(6.)));
            w.paint_quad(gpui::fill(dot, color).corner_radii(px(4.)));
            self.hits
                .borrow_mut()
                .push((dot.dilate(px(3.)).intersect(&b), id));
        }
    }
}

#[test]
fn bright_ink_and_lines_keep_paper_contrast() {
    let config = AppConfig::default();
    for id in PaperId::BUILTIN {
        let t = paper::palette(
            themes()[0].face(false),
            PaperKey::preset(&config.paper(id).unwrap()),
        );
        for value in config
            .brushes
            .annotation_colors
            .into_iter()
            .chain([0, 0xffffff, 0x408040])
        {
            let (fill, line) = colors(t, value);
            assert!(contrast(line, t.surface) >= 3.);
            assert!(contrast(t.ink, mix(t.surface, fill, fill.a)) >= 4.5);
        }
    }
}
