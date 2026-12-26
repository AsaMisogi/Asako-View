//! 鼠标采样定在落笔页上，存为未旋转的原页比例。缩放与旋转只作用于描画，
//! 从不回写原始采样值，也不让笔迹进入 PDF 瓦片缓存。
use super::*;
use asakoview_core::annotation::{Annotation, Color, Mark};
use gpui::{ContentMask, LineCap, LineJoin, PathBuilder, PathStyle, StrokeOptions};
type XY = (f64, f64);
#[derive(Clone, Copy)]
pub struct Pen {
    pub color: Color,
    width: f64,
}
impl Default for Pen {
    fn default() -> Self {
        Self {
            color: Color::Rose,
            width: 2.4,
        }
    }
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
        let Pen { color, width } = self.pen_style;
        edit(cx, id).draft = Some(Annotation {
            id: 0,
            page,
            color,
            mark: Mark::Ink {
                strokes: vec![vec![]],
                width,
            },
        });
        self.drag = Some(Drag::Ink(id));
        self.extend_ink(id, pos, cx);
        cx.notify();
    }
    pub fn extend_ink(&self, id: TabId, pos: Point<Pixels>, cx: &mut App) {
        let p = self.local(pos, cx);
        let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::pdf_mut) else {
            return;
        };
        let Some(Annotation {
            page,
            mark: Mark::Ink { strokes, .. },
            ..
        }) = s.draft.as_mut()
        else {
            return;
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
        if let Some(mut stroke) = s.draft.take() {
            // 单点也写为一段极短的圆头线，兼容忽略单点 InkList 的阅读器。
            if let Mark::Ink { strokes, .. } = &mut stroke.mark
                && strokes[0].len() == 1
            {
                let (x, y) = strokes[0][0];
                strokes[0].push((if x < 0.5 { x + 1e-6 } else { x - 1e-6 }, y));
            }
            if let Err(e) = a
                .notes
                .commit(s, annotations::Annotate::Save, None, Some(stroke))
            {
                self.notify(trf!("标注未保存：{e}", [e]), cx);
            }
            cx.refresh_windows();
        }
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
        for (i, color) in [Color::Amber, Color::Sage, Color::Sky, Color::Rose]
            .into_iter()
            .enumerate()
        {
            let ink = rgba(annotations::tint(color, 255));
            strip = strip.child(
                row()
                    .id(("pen-color", i))
                    .size(px(23.))
                    .rounded_full()
                    .justify_center()
                    .cursor_pointer()
                    .when(self.pen_style.color == color, |r| {
                        r.border_2().border_color(ink)
                    })
                    .hover(move |s| s.bg(t.elevated))
                    .active(move |s| s.bg(t.line))
                    .child(div().size(px(15.)).rounded_full().bg(ink))
                    .tooltip(move |_, cx| {
                        cx.new(|_| {
                            Tip::text([tr("琥珀"), tr("青苔"), tr("晴空"), tr("珊瑚")][i].into())
                        })
                        .into()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pen_style.color = color;
                        cx.notify();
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
                    .when(self.pen_style.width == width, |r| r.bg(t.soft))
                    .hover(move |s| s.bg(t.elevated))
                    .active(move |s| s.bg(t.line))
                    .child(
                        div()
                            .w(px(17.))
                            .h(px(width as f32))
                            .bg(if self.pen_style.width == width {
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
                        this.pen_style.width = width;
                        cx.notify();
                    })),
            );
        }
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
    for a in items[start..]
        .iter()
        .map(|m| &m.annotation)
        .take_while(|a| a.page < visible.end)
        .chain(s.draft.iter().filter(|a| visible.contains(&a.page)))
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
