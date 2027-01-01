//! 右侧导航轨与正文并排。短轨按整书像素投影，Minimap 显示当前阅读位置附近的
//! 虚拟页带；点击对应局部页，拖拽则映射到整书行程。
use super::*;
use asakoview_core::annotation::Mark;
use gpui::{MouseDownEvent, canvas, fill, img};
use motion::limits;
use std::ops::Range;

const SLIM: f32 = 12.;
const MINI: f32 = 86.;
const STEP: f64 = 72.;
pub fn width(progress: f32) -> f32 {
    SLIM + (MINI - SLIM) * progress
}

#[derive(Clone, Copy)]
pub struct Grab {
    pub id: TabId,
    pointer: f64,
    progress: f64,
    travel: f64,
    local: bool,
    /// 局部点击保留真实页号；同一对开的两页共享纵坐标，但放大后落点不同。
    target: Option<usize>,
}
impl Grab {
    fn progress(self, y: f64, h: f64) -> f64 {
        // 拖动滑框保留抓取偏移。若按下的是缩略页，则从跳转后的位置出发，
        // 指针上、下剩余行程分别映射到书首、书尾，首个 move 不会突然跳几十页。
        let delta = y - self.pointer;
        let change = if !self.local {
            delta / self.travel.max(1.)
        } else if delta < 0. {
            delta * self.progress / self.pointer.max(1.)
        } else {
            delta * (1. - self.progress) / (h - self.pointer).max(1.)
        };
        (self.progress + change).clamp(0., 1.)
    }
}
struct Map {
    height: f64,
    progress: f64,
    top: f64,
    extent: f64,
    offset: f64,
    step: f64,
    pages: Range<usize>,
    travel: f64,
}
/// 不同尺寸、旋转、固定缝隙的书页映到等距页带。来回都保留小数页，
/// 只需二分首尾两处，不为每次滚动遍历整本书。
fn page_coord(layout: &ContinuousLayout, z: f64, n: usize, y: f64) -> f64 {
    let i = layout.visible(y, 1., z).start;
    if i == n {
        return n as f64;
    }
    let r = layout.row_bounds(layout.row_of(i), z);
    i as f64 + layout.spread_range(i).len() as f64 * ((y - r.y) / r.height).clamp(0., 1.)
}
impl Map {
    fn new(s: &DocumentSession, v: &ViewportState, mini: bool) -> Self {
        let height = s.dimensions.1.max(1.);
        let z = v.zoom();
        let n = s.meta.pages.len();
        let (min, span) = limits(s.layout.bounds(z).height, height);
        let current = s.current_at(v);
        let range = s.layout.spread_range(current);
        let progress = if s.paged.is_some() {
            s.layout.row_of(current) as f64 / s.layout.row_count().saturating_sub(1).max(1) as f64
        } else if span > 0. {
            ((v.scroll_y - min) / span).clamp(0., 1.)
        } else {
            0.
        };
        if !mini {
            let extent = (height * height / (span + height)).max(36.).min(height);
            let travel = height - extent;
            return Self {
                height,
                progress,
                top: progress * travel,
                extent,
                offset: 0.,
                step: 0.,
                pages: 0..0,
                travel,
            };
        }
        // 页带始终按书序排列。对开/切页用完整组框，不把右页误当作左页的下半截。
        let (first, last) = if s.paged.is_some() || s.layout.row_count() < n {
            (range.start as f64, range.end as f64)
        } else {
            (
                page_coord(&s.layout, z, n, v.scroll_y),
                page_coord(&s.layout, z, n, v.scroll_y + height),
            )
        };
        // 极小倍率下一屏可能跨许多页；仍为拖动留出行程。短文档不强行拉伸缩略图。
        let step = STEP.min(height * 0.76 / (last - first).max(1.));
        let strip = n as f64 * step;
        let extent = (last - first) * step;
        let travel = height.min(strip) - extent;
        let offset = (first * step - progress * travel).clamp(0., (strip - height).max(0.));
        let top = first * step - offset;
        let pages =
            (offset / step).floor() as usize..(((offset + height) / step).ceil() as usize).min(n);
        Self {
            height,
            progress,
            top,
            extent,
            offset,
            step,
            pages,
            travel,
        }
    }
    fn grab(&self, id: TabId, s: &DocumentSession, y: f64) -> Grab {
        let center = self.top + self.extent / 2.;
        let hit = (y - center).abs() <= (self.extent / 2.).max(7.);
        let local = !hit && self.step > 0.;
        // 放大后点选框内的另一张纸也应定位到对应一侧，不把它误判为原地拖动。
        let mut target = if hit && self.step > 0. && s.layout.row_count() < s.meta.pages.len() {
            let page = ((y + self.offset) / self.step) as usize;
            let current = s.current();
            (page != current && s.layout.spread_range(current).contains(&page)).then_some(page)
        } else {
            None
        };
        let progress = if hit {
            self.progress
        } else if local {
            let page = (y + self.offset) / self.step;
            let i = (page as usize).min(s.meta.pages.len() - 1);
            let z = s.view.zoom();
            let rect = s.layout.row_bounds(s.layout.row_of(i), z);
            let exact = s.paged.is_some() || s.layout.row_count() < s.meta.pages.len();
            if exact {
                target = Some(i);
            }
            let (min, span) = limits(s.layout.bounds(z).height, self.height);
            if s.paged.is_some() {
                s.layout.row_of(i) as f64 / s.layout.row_count().saturating_sub(1).max(1) as f64
            } else {
                let y = if exact {
                    rect.y - 10.
                } else {
                    rect.y + rect.height * (page - i as f64) - self.height / 2.
                };
                ((y - min) / span.max(1.)).clamp(0., 1.)
            }
        } else {
            ((y - self.extent / 2.) / self.travel.max(1.)).clamp(0., 1.)
        };
        Grab {
            id,
            pointer: y,
            progress,
            travel: self.travel,
            local,
            target,
        }
    }
}
impl WorkspaceWindow {
    fn grab_rail(
        &mut self,
        id: TabId,
        mini: bool,
        e: &MouseDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_pane(id, w, cx);
        if self.nav.reading() != Some(id)
            || self.drag.is_some()
            || !app(cx)
                .sessions
                .get(&id)
                .is_some_and(|e| e.pdf().is_some_and(|s| !s.source.active))
        {
            return;
        }
        let y = f64::from(f32::from(e.position.y) - self.pane_top(id, cx) - self.deck_top(id, cx));
        let s = edit(cx, id);
        s.brake(Instant::now());
        let grab = Map::new(s, &s.view, mini).grab(id, s, y);
        self.modal = Modal::None;
        self.drag = Some(Drag::Rail(grab));
        self.drag_rail(grab, e.position, cx);
        cx.stop_propagation();
        cx.notify();
    }
    pub fn drag_rail(&self, grab: Grab, p: Point<Pixels>, cx: &mut App) {
        let id = grab.id;
        let Some(s) = app(cx)
            .sessions
            .get(&id)
            .and_then(TabEntry::pdf)
            .filter(|s| !s.source.active)
        else {
            return;
        };
        let h = s.dimensions.1;
        let y = f64::from(f32::from(p.y) - self.pane_top(id, cx) - self.deck_top(id, cx));
        let s = edit(cx, id);
        let (min, span) = limits(s.layout.bounds(s.view.zoom()).height, h);
        if y == grab.pointer
            && let Some(page) = grab.target
        {
            s.jump(page);
            return;
        }
        let progress = grab.progress(y, h);
        if let Some(page) = s.paged {
            let row = (progress * s.layout.row_count().saturating_sub(1) as f64).round() as usize;
            // 独立封面与双页同在时，页码不是行号乘固定列数。
            if let Some(next) = s
                .layout
                .offset_spread(page, row as isize - s.layout.row_of(page) as isize)
            {
                s.jump(next);
            }
            return;
        }
        let next = min + progress * span;
        if next != s.view.scroll_y {
            s.destination = None;
            s.view.scroll_y = next;
        }
    }
    pub fn rail(
        &self,
        id: TabId,
        v: &ViewportState,
        spec: chrome_layout::PaneRail,
        side_thumbs: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = theme(cx);
        let chrome_layout::PaneRail { width, mini } = spec;
        let dragging = matches!(self.drag, Some(Drag::Rail(g)) if g.id==id);
        let other = matches!(self.drag, Some(Drag::Rail(_) | Drag::FlowRail(_))) && !dragging;
        let group = gpui::SharedString::from(format!("rail-{id}"));
        let s = edit(cx, id);
        let map = Map::new(s, v, mini);
        let zoom = v.zoom();
        // 两侧只公布范围，布局完成后由画布统一做并集差分。
        s.rail_range = map.pages.clone();
        if !side_thumbs {
            s.thumb_range = 0..0;
        }
        if width <= 0. {
            return None;
        }
        let mut track = div()
            .id(("reader-rail", id))
            .group(group.clone())
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(mix(t.chrome, t.surface, self.ui.rail.value()))
            .cursor(if dragging {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::PointingHand
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, e, w, cx| v.grab_rail(id, mini, e, w, cx)),
            )
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu))
            .on_scroll(cx.listener(Self::wheel))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .w(px(1.))
                    .h_full()
                    .bg(t.line),
            );
        if mini {
            for page in map.pages.clone() {
                track =
                    track.child(micro_page(id, page, &map, t, cx).opacity(self.ui.rail.value()));
            }
            // 6400% 时只给极细的滑框保留可见宽度，抓取区单独扩展。
            track = track.child(
                div()
                    .absolute()
                    .left(px(2.))
                    .right(px(2.))
                    .top(px(map.top.min(map.height - 2.).max(0.) as f32))
                    .h(px(map.extent.max(2.) as f32))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(t.accent)
                    .bg(gpui::Rgba {
                        a: if dragging { 0.37 } else { 0.14 },
                        ..t.accent
                    })
                    .when(!other, |d| {
                        d.group_hover(group, move |d| {
                            d.bg(gpui::Rgba {
                                a: if dragging { 0.37 } else { 0.23 },
                                ..t.accent
                            })
                        })
                    }),
            );
        } else {
            let edge = ((width - SLIM) * 0.5).max(0.);
            let pad = edge + if dragging { 1.5 } else { 3. };
            track = track
                .child(
                    canvas(
                        |_, _, _| (),
                        move |area, _, w, cx| ruler(id, zoom, area, w, cx),
                    )
                    .size_full(),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(map.top as f32))
                        .h(px(map.extent as f32))
                        .left(px(pad))
                        .right(px(pad))
                        .rounded_full()
                        .bg(if dragging {
                            mix(t.accent, t.ink, 0.24)
                        } else {
                            gpui::Rgba { a: 0.55, ..t.muted }
                        })
                        .when(!other, |d| {
                            d.group_hover(group, move |d| {
                                d.left(px(edge + 1.5))
                                    .right(px(edge + 1.5))
                                    .bg(if dragging {
                                        mix(t.accent, t.ink, 0.24)
                                    } else {
                                        t.accent
                                    })
                            })
                        }),
                );
        }
        let mut rail = div()
            .relative()
            .flex_none()
            .w(px(width))
            .h_full()
            .pt(px(self.deck_top(id, cx)))
            .pb(px(self.deck_bottom(id, cx)))
            .child(track);
        if dragging {
            let s = doc(cx, id);
            let hint = trf!(
                "第 {} / {} 页 · {:.0}%",
                s.current_at(v) + 1,
                s.meta.pages.len(),
                map.progress * 100.
            );
            let y = (map.top + map.extent / 2. - 15.).clamp(4., (map.height - 34.).max(4.));
            rail = rail.child(
                row()
                    .absolute()
                    .right(px(width + 10.))
                    .top(px(self.deck_top(id, cx) + y as f32))
                    .h(px(30.))
                    .px(px(13.))
                    .rounded_full()
                    .bg(t.ink)
                    .text_color(t.surface)
                    .shadow_md()
                    .child(
                        mono(cx)
                            .text_size(ui_size(13.))
                            .whitespace_nowrap()
                            .child(hint),
                    ),
            );
        }
        Some(rail)
    }
}

fn micro_page(
    id: TabId,
    page: usize,
    map: &Map,
    t: Theme,
    cx: &mut Context<WorkspaceWindow>,
) -> gpui::Stateful<Div> {
    let y = (page as f64 * map.step - map.offset) as f32;
    let s = doc(cx, id);
    let dim = s.layout.size(page);
    let scale = (50. / dim.width).min((map.step - 6.).max(1.) / dim.height);
    let (w, h) = ((dim.width * scale) as f32, (dim.height * scale) as f32);
    let hits = &s.search.hits;
    let marked = hits
        .get(hits.partition_point(|m| m.page < page))
        .is_some_and(|m| m.page == page);
    let notes = app(cx).notes.list(&s.meta);
    let color = notes
        .get(notes.partition_point(|m| m.annotation.page < page))
        .filter(|m| m.annotation.page == page)
        .map(|m| rgba(annotations::tint(m.annotation.color, 255)));
    let key = canvas::thumbnail(s, page, PaperKey::page(s, prefs(cx), cx));
    let cached = state(cx).cache.lru.get(&key).cloned();
    let active = y < (map.top + map.extent) as f32 && y + map.step as f32 > map.top as f32;
    let label = col()
        .w(px(27.))
        .items_center()
        .gap(px(4.))
        .child(
            mono(cx)
                .text_size(ui_size(11.))
                .text_color(if active { t.accent } else { t.muted })
                .child((page + 1).to_string()),
        )
        .child(
            row()
                .gap(px(3.))
                .h(px(5.))
                .when(marked, |d| {
                    d.child(div().w(px(9.)).h(px(3.)).rounded_full().bg(rgb(0xee9d32)))
                })
                .when_some(color, |d, c| {
                    d.child(div().size(px(5.)).rounded_full().bg(c))
                }),
        );
    row()
        .id(("micro-page", page))
        .absolute()
        .left(px(2.))
        .top(px(y))
        .h(px(map.step as f32))
        .w(px(82.))
        .rounded(px(4.))
        .hover(move |d| d.bg(t.soft))
        .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
        .child(label)
        .child(
            row().w(px(53.)).justify_center().child(
                div()
                    .w(px(w))
                    .h(px(h))
                    .bg(key.1.background(t.canvas))
                    .shadow_sm()
                    .when_some(cached, |d, image| d.child(img(image).size_full()))
                    .relative()
                    .children(pdf_edit::mini_header(id, page, cx)),
            ),
        )
}

/// 保存上次消耗的命中数（不是绘出的刻度数），保证跨批次边界去重与一次扫描一致。
#[derive(Default)]
pub struct Sparse {
    pub rows: Vec<f32>,
    consumed: usize,
}
impl Sparse {
    pub fn reset(&mut self) {
        self.rows.clear();
        self.consumed = 0;
    }
    pub fn extend<T>(&mut self, items: &[T], spacing: f32, project: impl Fn(&T) -> f32) {
        if items.len() < self.consumed {
            self.reset();
        }
        let mut last = self.rows.last().copied().unwrap_or(-spacing);
        for item in &items[self.consumed..] {
            let y = project(item);
            if (y - last).abs() < spacing {
                continue;
            }
            self.rows.push(y);
            last = y;
        }
        self.consumed = items.len();
    }
}

#[derive(Default)]
pub struct Ruler {
    geometry: Option<(usize, f32, f64, bool, u64)>,
    generation: u64,
    hits: Sparse,
    revision: Option<u64>,
    // 不合并标注：原顺序及重叠颜色也是用户信息。
    marks: Vec<(f32, u32)>,
}

/// 命中可能有数千条；相邻的同色刻度按屏幕像素合并，避免构造几千个交互元素。
fn ruler(id: TabId, z: f64, area: Bounds<Pixels>, w: &mut Window, cx: &App) {
    let Some(s) = app(cx).sessions.get(&id).and_then(TabEntry::pdf) else {
        return;
    };
    let height = s.layout.bounds(z).height;
    let h = f32::from(area.size.height);
    let project = |page: usize, b: Option<TextRect>| {
        if s.paged.is_some() {
            return ((s.layout.row_of(page) as f32 + 0.5) / s.layout.row_count() as f32 * h)
                .floor();
        }
        let page_rect = s.layout.page_rect(page, z);
        let y = b.map_or(page_rect.height / 2., |r| {
            let r = s.layout.rotation(page).rect(r, s.meta.pages[page]);
            (r.y + r.height / 2.) * z
        });
        (((page_rect.y + y) / height) as f32 * h).floor()
    };
    let mut cache = s.ruler.borrow_mut();
    let key = (
        s.meta.pages.len(),
        h,
        z,
        s.paged.is_some(),
        s.layout_revision,
    );
    if cache.geometry != Some(key) {
        cache.geometry = Some(key);
        cache.hits.reset();
        cache.revision = None;
    }
    if cache.generation != s.search_generation {
        cache.generation = s.search_generation;
        cache.hits.reset();
    }
    cache.hits.extend(&s.search.hits, 3., |hit| {
        project(hit.page, hit.rects.first().copied())
    });
    for &y in &cache.hits.rows {
        let b = Bounds::new(area.origin + point(px(1.), px(y)), size(px(7.), px(1.)));
        w.paint_quad(fill(b, rgba(0xe59a32dc)));
    }
    let notes = &app(cx).notes;
    if cache.revision != Some(notes.revision) {
        cache.revision = Some(notes.revision);
        cache.marks.clear();
        for item in notes.list(&s.meta) {
            let a = &item.annotation;
            if a.page >= s.meta.pages.len() {
                continue;
            }
            let size_pt = s.meta.pages[a.page];
            let point_rect = |x, y| TextRect {
                x,
                y,
                width: 0.,
                height: 0.,
            };
            let b = match &a.mark {
                Mark::Highlight(r) | Mark::Underline(r) | Mark::Strikeout(r) => r.first().copied(),
                Mark::Note {
                    position: (x, y), ..
                } => Some(point_rect(*x, *y)),
                Mark::Ink { strokes, .. } => strokes
                    .first()
                    .and_then(|v| v.first())
                    .map(|&(x, y)| point_rect(x * size_pt.width, y * size_pt.height)),
            };
            cache
                .marks
                .push((project(a.page, b), annotations::tint(a.color, 255)));
        }
    }
    for &(y, color) in &cache.marks {
        let rect = Bounds::new(
            area.origin + point(px(7.), px(y - 2.)),
            size(px(5.), px(5.)),
        );
        w.paint_quad(fill(rect, rgba(color)).corner_radii(px(2.5)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sparse_ticks_reuse_append_and_reset() {
        let mut ticks = Sparse::default();
        let hits: Vec<_> = (0..100_000).collect();
        let y = |&i: &i32| (i as f32 / 100_000. * 800.).floor();
        ticks.extend(&hits[..1001], 3., y);
        ticks.extend(&hits, 3., y);
        assert_eq!(
            ticks.rows,
            (0..800).step_by(3).map(|i| i as f32).collect::<Vec<_>>()
        );
        ticks.extend(&hits, 3., |_| panic!("未变化时不应重新投影"));
        ticks.reset();
        ticks.extend(&[8., 7., 6., 7., 9.], 2., |&y| y);
        assert_eq!(ticks.rows, [8., 6., 9.]);
        ticks.extend::<f32>(&[], 2., |&y| y);
        assert!(ticks.rows.is_empty());
    }
    #[test]
    fn minimap_preserves_both_targets_in_a_spread() {
        let mut s = test_session();
        for mode in [ScrollMode::Continuous, ScrollMode::Paged] {
            s.arrange(&WindowPrefs {
                page_layout: PageLayoutMode::Double,
                scroll_mode: mode,
                spread_order: SpreadOrder::RightToLeft,
                // 521 页、无独立封面时，只有最后一张落单。
                double_cover_page: false,
                ..Default::default()
            });
            s.jump(40);
            let map = Map::new(&s, &s.view, true);
            assert_eq!(map.extent, 2. * STEP);
            for i in [39, 41, 42, 43] {
                let y = (i as f64 + 0.5) * map.step - map.offset;
                assert_eq!(map.grab(1, &s, y).target, Some(i));
            }
            s.jump(520);
            assert_eq!(Map::new(&s, &s.view, true).extent, STEP);
        }
    }
    #[test]
    fn full_travel_without_grab_jump() {
        let mut s = test_session();
        let h = s.dimensions.1;
        let (origin, span) = limits(s.layout.bounds(1.).height, h);
        for mini in [false, true] {
            for p in [0., 0.01, 0.5, 0.82, 1.] {
                s.view.scroll_y = origin + p * span;
                let map = Map::new(&s, &s.view, mini);
                let y = map.top + map.extent * 0.7;
                let gr = map.grab(1, &s, y);
                assert!((gr.progress(y, h) - p).abs() < 1e-9);
                assert!(map.top >= -1e-8 && map.top + map.extent <= h + 1e-8);
                if mini {
                    assert!(map.pages.len() <= 11);
                    assert!(
                        (map.top + map.offset
                            - page_coord(&s.layout, 1., 521, s.view.scroll_y) * STEP)
                            .abs()
                            < 1e-8
                    );
                    assert!(
                        map.pages
                            .contains(&s.layout.visible(s.view.scroll_y, h, 1.).start)
                    );
                } else {
                    assert_eq!(map.extent, 36.);
                    assert!((map.top - p * (h - 36.)).abs() < 1e-8);
                }
                assert_eq!(gr.progress(-h, h), 0.);
                assert_eq!(gr.progress(2. * h, h), 1.);
            }
        }
    }
    #[test]
    fn click_targets_visible_thumbnail_then_scrubs_globally() {
        let mut s = test_session();
        s.view.scroll_y = s.layout.page_rect(250, 1.).y + 100.;
        let map = Map::new(&s, &s.view, true);
        let h = s.dimensions.1;
        let y = 108.;
        let gr = map.grab(1, &s, y);
        let (min, span) = limits(s.layout.bounds(1.).height, h);
        let center = min + span * gr.progress(y, h) + h / 2.;
        assert!((page_coord(&s.layout, 1., 521, center) - (map.offset + y) / STEP).abs() < 1e-9);
        assert!(gr.progress(0., h) < 1e-9 && gr.progress(h, h) > 1. - 1e-9);
        assert!((map.extent - STEP * (700. / 800. + 9. / 800.)).abs() < 1e-9);
    }
}
