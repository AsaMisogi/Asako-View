//! 鼠标采样定在落笔页上，存为未旋转的原页比例。缩放与旋转只作用于描画，
//! 从不回写原始采样值，也不让笔迹进入 PDF 瓦片缓存。
use super::*;
use asakoview_core::annotation::{Annotation, Color, Mark};
use gpui::{ContentMask, LineCap, LineJoin, PathBuilder, PathStyle, StrokeOptions};
type XY = (f64, f64);
#[derive(Clone, Copy)]
pub struct Pen {
    pub slot: usize,
    pub erasing: bool,
    width: f64,
}
impl Default for Pen {
    fn default() -> Self {
        Self {
            slot: 3,
            erasing: false,
            width: 2.4,
        }
    }
}
/// 草稿两种状态互斥。划动时只暂存命中的本地 ID，松手才合并为一次可撤销操作。
/// 原 PDF 上其他作者的标注不在本地笔迹集合中，正文和高亮也不会参与命中测试。
pub enum Draft {
    Draw(Annotation),
    Erase {
        page: usize,
        last: XY,
        hits: HashSet<u64>,
    },
}

/// 橡皮从 a 移到 b 时扫过一个胶囊形区域。先排除相距很远的线段；若两条
/// 中心线未相交，最小距离一定出现在某个端点和另一段之间。不能只看采样点，
/// 否则快速横划一根竖线时即使穿过笔迹也会漏擦。点击和单点墨迹也适用。
pub(crate) fn touches(a: XY, b: XY, c: XY, d: XY, radius: f64) -> bool {
    if a.0.min(b.0) > c.0.max(d.0) + radius
        || c.0.min(d.0) > a.0.max(b.0) + radius
        || a.1.min(b.1) > c.1.max(d.1) + radius
        || c.1.min(d.1) > a.1.max(b.1) + radius
    {
        return false;
    }
    fn side(a: XY, b: XY, p: XY) -> f64 {
        (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
    }
    fn near(p: XY, a: XY, b: XY, radius: f64) -> bool {
        let (x, y) = (b.0 - a.0, b.1 - a.1);
        let (u, v) = (p.0 - a.0, p.1 - a.1);
        let len2 = x * x + y * y;
        let t = if len2 == 0. {
            0.
        } else {
            ((x * u + y * v) / len2).clamp(0., 1.)
        };
        (u - x * t).powi(2) + (v - y * t).powi(2) <= radius * radius
    }
    (side(a, b, c) * side(a, b, d) < 0. && side(c, d, a) * side(c, d, b) < 0.)
        || near(a, c, d, radius)
        || near(b, c, d, radius)
        || near(c, a, b, radius)
        || near(d, a, b, radius)
}

fn inverse((x, y): XY, r: TextRect, rotation: Rotation) -> XY {
    let (u, v) = (
        ((x - r.x) / r.width).clamp(0., 1.),
        ((y - r.y) / r.height).clamp(0., 1.),
    );
    match rotation {
        Rotation::R0 => (u, v),
        Rotation::R90 => (v, 1. - u),
        Rotation::R180 => (1. - u, 1. - v),
        Rotation::R270 => (1. - v, u),
    }
}
fn project((x, y): XY, r: TextRect, rotation: Rotation) -> XY {
    let (u, v) = match rotation {
        Rotation::R0 => (x, y),
        Rotation::R90 => (1. - y, x),
        Rotation::R180 => (1. - x, 1. - y),
        Rotation::R270 => (y, 1. - x),
    };
    (r.x + u * r.width, r.y + v * r.height)
}
impl WorkspaceWindow {
    pub fn start_ink(
        &mut self,
        id: TabId,
        page: usize,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Pen {
            slot,
            width,
            erasing,
        } = self.pen_style;
        let draft = if erasing {
            Draft::Erase {
                page,
                last: self.local(pos, cx),
                hits: HashSet::new(),
            }
        } else {
            // 当前选中的是色格。只在落笔时取一次实际颜色，中途改设置不会让半笔变色。
            Draft::Draw(Annotation {
                id: 0,
                page,
                color: Color::from_rgb(app(cx).config.brushes.annotation_colors[slot]),
                mark: Mark::Ink {
                    strokes: vec![vec![]],
                    width,
                },
            })
        };
        edit(cx, id).draft = Some(draft);
        self.drag = Some(Drag::Ink(id));
        self.extend_ink(id, pos, cx);
        cx.notify();
    }
    pub fn extend_ink(&self, id: TabId, pos: Point<Pixels>, cx: &mut App) {
        let p = self.local(pos, cx);
        let a = state(cx);
        let Some(s) = a.sessions.get_mut(&id).and_then(TabEntry::pdf_mut) else {
            return;
        };
        let (page, strokes) = match s.draft.as_mut() {
            Some(Draft::Erase { page, last, hits }) => {
                let r = canvas::relative(&s.layout, *page, &s.view);
                let rotation = s.layout.rotation(*page);
                let items = a.notes.list(&s.meta);
                // 点击两笔交叠处只擦最上面的一笔，松键时的相同坐标不能再擦下一层。
                let point_only = *last == p;
                if point_only && !hits.is_empty() {
                    return;
                }
                let start = items.partition_point(|m| m.annotation.page < *page);
                let end = items.partition_point(|m| m.annotation.page <= *page);
                // 只扫描落笔页，点投影到当前屏幕再命中，横竖页面和 90° 旋转下
                // 都保留约 6 个逻辑像素的点击容差。背景原文不参与检测。
                for m in items[start..end].iter().rev() {
                    let id = m.annotation.id;
                    let Mark::Ink { strokes, width } = &m.annotation.mark else {
                        continue;
                    };
                    if hits.contains(&id) {
                        continue;
                    }
                    let radius = 6. + (width * s.view.zoom()).max(0.65) * 0.5;
                    if strokes.iter().any(|stroke| {
                        let mut points = stroke.iter().map(|&xy| project(xy, r, rotation));
                        let Some(mut prev) = points.next() else {
                            return false;
                        };
                        if points.len() == 0 {
                            return touches(*last, p, prev, prev, radius);
                        }
                        points.any(|q| {
                            let hit = touches(*last, p, prev, q, radius);
                            prev = q;
                            hit
                        })
                    }) {
                        hits.insert(id);
                        if point_only {
                            break;
                        }
                    }
                }
                *last = p;
                return;
            }
            Some(Draft::Draw(Annotation {
                page,
                mark: Mark::Ink { strokes, .. },
                ..
            })) => (page, strokes),
            _ => return,
        };
        let r = canvas::relative(&s.layout, *page, &s.view);
        let next = inverse(p, r, s.layout.rotation(*page));
        let points = &mut strokes[0];
        if let Some(&prev) = points.last() {
            let size = s.meta.pages[*page];
            // 抽稀按屏幕距离判定，6400% 时不会把细小的字形当成噪声。
            let d = ((next.0 - prev.0) * size.width).hypot((next.1 - prev.1) * size.height)
                * s.view.zoom();
            if d < 1.25 {
                return;
            }
            if points.len() >= 2 {
                let i = points.len() - 1;
                let a = points[i - 1];
                points[i] = (
                    prev.0 * 0.8 + (a.0 + next.0) * 0.1,
                    prev.1 * 0.8 + (a.1 + next.1) * 0.1,
                );
            }
        }
        points.push(next);
    }
    pub fn cancel_ink(&mut self, cx: &mut App) {
        if let Some(Drag::Ink(id)) = self.drag {
            if let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::pdf_mut) {
                s.draft = None;
            }
            self.drag = None;
        }
    }
    /// 抬笔、失去捕获、执行命令都收束同一个草稿。先解绑拖动，再取走笔迹；
    /// 异步捕获通知和迟到的 MouseUp 即使都到达，也只会提交一次。
    pub fn finish_ink(&mut self, cx: &mut Context<Self>) {
        let Some(Drag::Ink(id)) = self.drag else {
            return;
        };
        self.drag = None;
        let a = state(cx);
        let Some(s) = a.sessions.get_mut(&id).and_then(TabEntry::pdf_mut) else {
            return;
        };
        let result = match s.draft.take() {
            None => return,
            Some(Draft::Erase { hits, .. }) => a.notes.erase_ink(s, &hits),
            Some(Draft::Draw(mut stroke)) => {
                // 单点也写为一段极短的圆头线，兼容忽略单点 InkList 的阅读器。
                if let Mark::Ink { strokes, .. } = &mut stroke.mark
                    && strokes[0].len() == 1
                {
                    let (x, y) = strokes[0][0];
                    strokes[0].push((if x < 0.5 { x + 1e-6 } else { x - 1e-6 }, y));
                }
                a.notes
                    .commit(s, annotations::Annotate::Save, None, Some(stroke))
            }
        };
        if let Err(e) = result {
            self.notify(trf!("标注未保存：{e}", [e]), cx);
        }
        cx.refresh_windows();
    }
    pub fn ink_tools(&self, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let mut strip = row()
            .occlude()
            .flex_none()
            .h(px(32.))
            .px(px(5.))
            .gap(px(2.))
            .rounded(px(10.))
            .bg(t.chrome);
        let erasing = self.pen_style.erasing;
        let colors = app(cx).config.brushes.annotation_colors;
        for (i, color) in colors.into_iter().enumerate() {
            let custom = i + 1 == colors.len();
            strip = strip.child(
                row()
                    .id(("pen-color", i))
                    .size(px(23.))
                    .rounded_full()
                    .justify_center()
                    .cursor_pointer()
                    .when(!erasing && self.pen_style.slot == i, |r| {
                        r.border_2().border_color(readable(rgb(color), t.elevated))
                    })
                    .hover(move |s| s.bg(t.elevated))
                    .active(move |s| s.bg(t.line))
                    .child(overlays::brush::dot(color, custom, 16., t))
                    .tooltip(move |_, cx| {
                        cx.new(|_| Tip::text(annotations::color_name(i, color)))
                            .into()
                    })
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if custom {
                            this.open_brush(overlays::brush::Target::Pen, w, cx);
                        } else {
                            this.pen_style.erasing = false;
                            this.pen_style.slot = i;
                            cx.notify();
                        }
                    })),
            );
        }
        strip = strip.child(line(t));
        for (i, (label, width)) in [(tr("细"), 1.2), (tr("中"), 2.4), (tr("粗"), 4.8)]
            .into_iter()
            .enumerate()
        {
            strip = strip.child(
                row()
                    .id(("pen-width", i))
                    .w(px(30.))
                    .h(px(25.))
                    .justify_center()
                    .rounded_md()
                    .cursor_pointer()
                    .when(!erasing && self.pen_style.width == width, |r| r.bg(t.soft))
                    .hover(move |s| s.bg(t.elevated))
                    .active(move |s| s.bg(t.line))
                    .child(
                        div()
                            .w(px(17.))
                            .h(px(width as f32))
                            .bg(if !erasing && self.pen_style.width == width {
                                t.accent
                            } else {
                                t.muted
                            })
                            .rounded_full(),
                    )
                    .tooltip(move |_, cx| {
                        cx.new(|_| Tip::text(format!("{label}  ·  {width} pt")))
                            .into()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pen_style.erasing = false;
                        this.pen_style.width = width;
                        cx.notify();
                    })),
            );
        }
        // 同一个开关切回上次的笔色和宽度；直接点色格或笔宽也会退出橡皮。
        let icon = anim::IconId("ink-tools", "eraser", 0);
        let fg = if erasing { t.accent } else { t.ink };
        strip = strip.child(
            self.icon_events(
                row()
                    .id("ink-eraser")
                    .flex_none()
                    .h(px(26.))
                    .px(px(6.))
                    .gap(px(3.))
                    .rounded_md()
                    .cursor_pointer()
                    .when(erasing, |r| r.bg(t.soft))
                    .hover(move |s| s.bg(t.elevated))
                    .active(move |s| s.bg(t.line)),
                icon,
                cx,
            )
            .child(self.glyph(icon, 16., erasing, fg, cx))
            .child(div().text_size(px(12.)).text_color(fg).child(tr("橡皮擦")))
            .role(gpui::Role::Button)
            .aria_label(tr("橡皮擦"))
            .tooltip(|_, cx| {
                cx.new(|_| Tip::text(tr("点击或划过笔迹 · 整笔擦除").to_string()))
                    .into()
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.pen_style.erasing = !this.pen_style.erasing;
                cx.notify();
            })),
        );
        strip.child(self.button_in(
            anim::IconId("ink-tools", "check", 0),
            tr("结束手绘|P"),
            Cmd::Pen,
            false,
            cx,
        ))
    }
}
pub fn paint(
    s: &DocumentSession,
    v: &ViewportState,
    area: Bounds<Pixels>,
    w: &mut Window,
    cx: &App,
) {
    // 放大、翻页以及草稿尚未提交时都遵守同一对开范围。
    if !s.capabilities().canvas_annotations {
        return;
    }
    let visible = s.pages(v);
    let items = app(cx).notes.list(&s.meta);
    let start = items.partition_point(|m| m.annotation.page < visible.start);
    let (draw, hidden) = match &s.draft {
        Some(Draft::Draw(a)) => (Some(a), None),
        Some(Draft::Erase { hits, .. }) => (None, Some(hits)),
        None => (None, None),
    };
    for a in items[start..]
        .iter()
        .map(|m| &m.annotation)
        .take_while(|a| a.page < visible.end)
        .filter(|a| !hidden.is_some_and(|ids| ids.contains(&a.id)))
        .chain(draw.filter(|a| visible.contains(&a.page)))
    {
        let Mark::Ink { strokes, width } = &a.mark else {
            continue;
        };
        let r = canvas::relative(&s.layout, a.page, v);
        let to_point = |xy| {
            let (x, y) = project(xy, r, s.layout.rotation(a.page));
            area.origin + point(px(x as f32), px(y as f32))
        };
        let style = StrokeOptions {
            line_width: (width * v.zoom()).max(0.65) as f32,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        let pad = style.line_width * 0.5 + 2.;
        let view_min_x = area.origin.x - px(pad);
        let view_min_y = area.origin.y - px(pad);
        let view_max_x = area.origin.x + area.size.width + px(pad);
        let view_max_y = area.origin.y + area.size.height + px(pad);
        w.with_content_mask(
            Some(ContentMask {
                bounds: canvas::bounds(r, area.origin),
            }),
            |w| {
                for stroke in strokes {
                    let Some(&first) = stroke.first() else {
                        continue;
                    };
                    // 快速视口包围盒裁剪：高倍放大时跳过完全在当前视口外的笔迹，免去无效曲线三角化。
                    let mut min_x = f32::INFINITY;
                    let mut min_y = f32::INFINITY;
                    let mut max_x = f32::NEG_INFINITY;
                    let mut max_y = f32::NEG_INFINITY;
                    for &xy in stroke {
                        let p = to_point(xy);
                        let (px_x, px_y) = (f32::from(p.x), f32::from(p.y));
                        min_x = min_x.min(px_x);
                        min_y = min_y.min(px_y);
                        max_x = max_x.max(px_x);
                        max_y = max_y.max(px_y);
                    }
                    if max_x < f32::from(view_min_x)
                        || min_x > f32::from(view_max_x)
                        || max_y < f32::from(view_min_y)
                        || min_y > f32::from(view_max_y)
                    {
                        continue;
                    }
                    let mut path = PathBuilder::stroke(px(style.line_width))
                        .with_style(PathStyle::Stroke(style));
                    let mut prev = to_point(first);
                    path.move_to(prev);
                    for &xy in &stroke[1..] {
                        let next = to_point(xy);
                        path.curve_to((prev + next) * 0.5, prev);
                        prev = next;
                    }
                    if stroke.len() == 1 {
                        prev.x += px(0.01);
                    }
                    path.line_to(prev);
                    if let Ok(path) = path.build() {
                        w.paint_path(path, rgba(annotations::tint(a.color, 255)));
                    }
                }
            },
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn eraser_sweeps_between_events_and_tolerates_dots() {
        let (a, b) = ((0., 0.), (100., 0.));
        assert!(touches(a, b, (50., -50.), (50., 50.), 1.));
        assert!(touches(a, b, (55., 6.), (70., 6.), 6.));
        assert!(touches(a, b, (20., 0.), (20., 0.), 1.));
        assert!(touches(a, a, (0., 3.), (0., 3.), 3.));
        assert!(!touches(a, b, (104., 5.), (110., 5.), 6.));
        assert!(!touches(a, a, (4., 5.), (4., 5.), 6.));
        assert!(!touches(a, b, (50., 7.), (120., 7.), 6.));
    }
    #[test]
    fn original_page_round_trip() {
        for zoom in [0.1, 1., 64.] {
            for rot in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
                let size = rot.size(PageMetrics {
                    width: 523.,
                    height: 798.,
                });
                let r = TextRect {
                    x: -270.,
                    y: 17.,
                    width: size.width * zoom,
                    height: size.height * zoom,
                };
                let p = (0.245, 0.836);
                let q = inverse(project(p, r, rot), r, rot);
                assert!((q.0 - p.0).hypot(q.1 - p.1) < 1e-12);
            }
        }
    }
}
