//! 导航轨与列表共用逻辑项坐标。未测量项没有可靠像素高度，不能把已访问过的
//! 几屏像素相加当作全书高度。首尾两个不完整项按本帧实际可见比例折算。
use super::*;
use asakoview_text::{BlockKind, TokenKind};
use gpui::{ListOffset, ListState, Rgba};

#[derive(Clone, Copy)]
struct Map {
    count: usize,
    first: f32,
    visible: f32,
    progress: f32,
    height: f32,
    thumb: f32,
    top: f32,
    step: f32,
    offset: f32,
}
impl Map {
    fn measure(list: &ListState, mini: bool, pdf: bool) -> Self {
        let bounds = list.viewport_bounds();
        let start = list.logical_scroll_top();
        let count = list.item_count().max(1);
        let mut first = start.item_ix as f32;
        let mut end = first;
        for i in start.item_ix..count {
            let Some(b) = list.bounds_for_item(i) else {
                break;
            };
            let h = f32::from(b.size.height).max(1.);
            if i == start.item_ix {
                first += (f32::from(start.offset_in_item) / h).clamp(0., 1.);
            }
            end = i as f32 + (f32::from(bounds.bottom() - b.top()) / h).clamp(0., 1.);
            if b.bottom() >= bounds.bottom() {
                break;
            }
        }
        Self::new(
            count,
            first,
            end,
            f32::from(bounds.size.height).max(1.),
            mini,
            pdf,
        )
    }
    fn new(count: usize, first: f32, end: f32, height: f32, mini: bool, pdf: bool) -> Self {
        let n = count as f32;
        let visible = (end - first).clamp(0.001, n);
        let progress = if visible >= n {
            0.
        } else {
            (first / (n - visible)).clamp(0., 1.)
        };
        // 长文只画光标附近约一屏微线。读到书尾时局部窗口与全局滑块一起到底。
        let step = if !mini {
            height / n
        } else if pdf {
            78.
        } else {
            // 比例只由文档项数和轨道高度决定。末行恰好折到屏外时，不能因为
            // 可见项数变化就切换缩放比例，导致右侧缩略图整列闪跳。
            (height / n).max(3.5)
        };
        // 文本只有一两行可见时（长段、放大）仍留足抓取面积，不影响 PDF 的微缩轨。
        let minimum = if !mini {
            30.
        } else if pdf {
            12.
        } else {
            48.
        };
        let thumb = if visible >= n {
            height
        } else {
            (visible * step).max(minimum).min(height)
        };
        let top = progress * ((n * step).min(height) - thumb).max(0.);
        let offset = (step * n - height).max(0.) * progress;
        Self {
            count,
            first,
            visible,
            progress,
            height,
            thumb,
            top,
            step,
            offset,
        }
    }
    fn at(&self, y: f32, local: bool) -> f32 {
        if local {
            ((y + self.offset) / self.step - self.visible * 0.5)
                .clamp(0., self.count as f32 - self.visible)
        } else {
            ((y - self.thumb / 2.) / (self.height - self.thumb).max(1.)).clamp(0., 1.)
                * (self.count as f32 - self.visible)
        }
    }
}
#[derive(Clone, Copy)]
pub struct Grab {
    pub id: TabId,
    pub mode: ViewMode,
    map: Map,
    y: f32,
    start: f32,
    local: bool,
}
impl Grab {
    fn target(self, y: f32) -> f32 {
        let dy = y - self.y;
        let last = self.map.count as f32 - self.map.visible;
        // 局部预览点击后保留抓取点，否则第一次移动会从局部位置跳回全书比例。
        let pos = if !self.local {
            self.start
                + dy / ((self.map.step * self.map.count as f32).min(self.map.height)
                    - self.map.thumb)
                    .max(1.)
                    * last
        } else if dy < 0. {
            self.start * (1. + dy / self.y.max(1.))
        } else {
            self.start + (last - self.start) * dy / (self.map.height - self.y).max(1.)
        };
        pos.clamp(0., last)
    }
    pub fn drag(self, p: Point<Pixels>, cx: &mut App) {
        let Some(f) = state(cx)
            .sessions
            .get_mut(&self.id)
            .filter(|e| e.mode() == self.mode && e.visual_route().is_none())
            .and_then(TabEntry::manual_scroll)
        else {
            return;
        };
        let pos = self.target(f32::from(p.y - f.list.viewport_bounds().top()));
        f.brake();
        f.reveal = false;
        let i = (pos as usize).min(f.list.item_count().saturating_sub(1));
        if pos >= self.map.count as f32 - self.map.visible && pos > 0. {
            f.list.scroll_to_end();
        } else {
            let fraction = pos.fract();
            let height = f.list.bounds_for_item(i).map(|b| b.size.height);
            if height.is_none() && fraction > 0. {
                f.fraction = Some((i, fraction));
            }
            f.list.scroll_to(ListOffset {
                item_ix: i,
                offset_in_item: height.unwrap_or_default() * fraction,
            });
        }
    }
}
/// 分栏与导航轨使用相同的逻辑进度，不按离屏尚未测量的行高估算全书像素。
pub(crate) fn can_scroll(f: &text_editor::Flow, forward: bool) -> bool {
    let list = &f.list;
    if list.item_count() == 0 {
        return false;
    }
    let b = list.viewport_bounds();
    if forward {
        list.bounds_for_item(list.item_count() - 1)
            .is_none_or(|last| last.bottom() > b.bottom() + px(0.5))
    } else {
        let top = list.logical_scroll_top();
        top.item_ix > 0 || top.offset_in_item > px(0.5)
    }
}

pub(crate) fn linked_position(f: &text_editor::Flow) -> f64 {
    Map::measure(&f.list, false, false).progress as f64
}
pub(crate) fn linked_move(f: &mut text_editor::Flow, dy: f64) {
    let map = Map::measure(&f.list, false, false);
    let y = (map.progress + dy as f32).clamp(0., 1.);
    f.brake();
    f.reveal = false;
    if y >= 1. {
        f.list.scroll_to_end();
        return;
    }
    let pos = y * (map.count as f32 - map.visible);
    let i = pos as usize;
    let height = f.list.bounds_for_item(i).map(|b| b.size.height);
    if height.is_none() && pos.fract() > 0. {
        f.fraction = Some((i, pos.fract()));
    }
    f.list.scroll_to(ListOffset {
        item_ix: i,
        offset_in_item: height.unwrap_or_default() * pos.fract(),
    });
}
pub fn progress(id: TabId, b: Bounds<Pixels>, t: Theme, w: &mut Window, cx: &mut App) {
    let f = tab_mut(cx, id).flow_mut().unwrap();
    // 跳到尚未测量的长段/页：先定位项，再以真实高度兑现项内比例。
    if let Some((i, fraction)) = f.fraction.take()
        && let Some(item) = f.list.bounds_for_item(i)
    {
        f.list.scroll_to(ListOffset {
            item_ix: i,
            offset_in_item: item.size.height * fraction,
        });
        w.refresh();
    }
    let map = Map::measure(&f.list, false, false);
    if map.progress > 0. {
        w.paint_quad(gpui::fill(
            Bounds::new(b.origin, size(b.size.width * map.progress, px(2.))),
            mix(t.surface, t.accent, 0.72),
        ));
    }
}

type Projection = (usize, f32, u64, ViewMode, bool);

/// 只缓存相对 y，不缓存主题色、热区或绝对位置。PDF 批次从上次末尾继续合并。
#[derive(Default)]
pub struct Ticks {
    layout: Option<(Projection, bool)>,
    marks: Vec<f32>,
    hits: rail::Sparse,
    generation: u64,
}

impl Ticks {
    fn layout(
        &mut self,
        map: Map,
        revision: u64,
        mode: ViewMode,
        md: bool,
        show_ticks: bool,
        scan: impl FnOnce(&mut dyn FnMut(usize)),
    ) {
        let projection = (map.count, map.height, revision, mode, md);
        let key = (projection, show_ticks);
        if self.layout == Some(key) {
            return;
        }
        // 仅切换刻度时，已投影的搜索结果仍有效。
        if self.layout.is_none_or(|(old, _)| old != projection) {
            self.hits.reset();
        }
        self.layout = Some(key);
        self.marks.clear();
        if !show_ticks {
            return;
        }
        // PDF 书签不保证按页码排序。按屏幕行占位，空间只与轨高相关，保留稀疏标题的原始位置。
        const GAP: usize = 5;
        let mut occupied = vec![false; map.height.ceil() as usize];
        scan(&mut |i| {
            let y = (i as f32 / map.count as f32 * map.height) as usize;
            if y < occupied.len() && !occupied[y] {
                self.marks.push(y as f32);
                let end = (y + GAP).min(occupied.len());
                occupied[y.saturating_sub(GAP - 1)..end].fill(true);
            }
        });
    }
}

fn draw_rail(
    e: &TabEntry,
    map: Map,
    b: Bounds<Pixels>,
    t: Theme,
    content: Theme,
    (hot, dragging): (bool, bool),
    mini: bool,
    show_ticks: bool,
    w: &mut Window,
) {
    let width = f32::from(b.size.width);
    let mut bar = |x: f32, y: f32, len: f32, h: f32, color: Rgba, r: f32| {
        if len > 0. && h > 0. {
            w.paint_quad(
                gpui::fill(
                    Bounds::new(b.origin + point(px(x), px(y)), size(px(len), px(h))),
                    color,
                )
                .corner_radii(px(r)),
            );
        }
    };
    let orange = rgb(0xe49b32);
    let n = map.count as f32;
    let first = (map.offset / map.step) as usize;
    let end = (((map.offset + map.height) / map.step).ceil() as usize).min(map.count);
    if mini {
        let t = content;
        let mut micro = |line: &str, y: f32, kind: TokenKind, hit: bool| {
            // 只读能显示的前 96 列，单行压缩 JSON 也不逐帧扫描至行尾。
            let mut indent = 0;
            let mut cols = 0;
            for c in line.chars().take(96) {
                let advance = if c == '\t' {
                    4
                } else if c.is_ascii() {
                    1
                } else {
                    2
                };
                if c.is_whitespace() && indent == cols {
                    indent += advance;
                }
                cols += advance;
            }
            if cols == indent {
                return;
            }
            let x = 6. + (indent as f32 * 0.76).min(width * 0.65);
            let title = kind == TokenKind::Heading;
            let ink = if hit {
                orange
            } else if title {
                t.accent
            } else {
                mix(t.surface, syntax_theme::pigment(t, kind), 0.53)
            };
            let len = ((cols - indent) as f32 * 0.76).max(3.).min(width - x - 7.);
            bar(x, y, len, if title { 2.5 } else { 1.55 }, ink, 0.6);
        };
        if let Some(s) = e.text() {
            let file = s.file.borrow();
            let buf = file.display(s.mode);
            let md = s.markdown(&file);
            for i in first..end {
                if let Some(byte) = s.structure_byte(&file, i) {
                    let y = i as f32 * map.step - map.offset + 0.6;
                    let hit = s.flow.hit_items.binary_search(&i).is_ok();
                    let tail = &buf.text()[byte..];
                    // 同一物理行可能容纳十万节点，截断后才寻找换行。
                    let sample = &tail[..tail.floor_char_boundary(256)];
                    micro(
                        sample.lines().next().unwrap_or_default(),
                        y,
                        TokenKind::Key,
                        hit,
                    );
                    continue;
                }
                let block = md.and_then(|doc| doc.blocks.get(i));
                let row = block.map_or(i, |b| buf.line_of(b.source_range.start));
                let rows = block.map_or(1, |b| {
                    buf.line_of(b.source_range.end).saturating_sub(row) + 1
                });
                let kind = match block.map(|b| &b.kind) {
                    Some(BlockKind::Heading { .. }) => TokenKind::Heading,
                    Some(BlockKind::CodeBlock { .. }) => TokenKind::Code,
                    Some(BlockKind::BlockQuote { .. }) => TokenKind::Comment,
                    Some(_) => TokenKind::Plain,
                    None => file
                        .preview
                        .tones
                        .get(row)
                        .copied()
                        .unwrap_or(TokenKind::Plain),
                };
                let y = i as f32 * map.step - map.offset + 0.6;
                let hit = s.flow.hit_items.binary_search(&i).is_ok();
                for j in 0..rows.min((map.step / 3.) as usize) {
                    let line = buf.line(row + j).unwrap_or_default();
                    micro(line, y + j as f32 * 3., kind, hit);
                }
            }
        } else if let Some(s) = e.pdf() {
            for i in first..end {
                let y = i as f32 * map.step - map.offset;
                let hit = s.search.hits.binary_search_by_key(&i, |m| m.page).is_ok();
                micro(
                    &trf!("第 {} 页 ━━━━━━━━━", i + 1),
                    y,
                    TokenKind::Heading,
                    hit,
                );
                // 不为导航轨强取整本 PDF 的文字层。未到达的页只画分节线。
                if let Some(page) = s.source.pages.get(&i) {
                    let stride = page.lines.len().div_ceil(23).max(1);
                    for (j, l) in page.lines.iter().step_by(stride).enumerate() {
                        micro(&l.text, y + 5. + j as f32 * 3., TokenKind::Plain, false);
                    }
                }
            }
        }
    }
    // 刻度始终按全书绘制，相邻命中合并到同一物理行。
    let flow = e.flow().unwrap();
    let mut cache = flow.rail.borrow_mut();
    let (revision, mode, md, generation) = if let Some(s) = e.text() {
        let f = s.file.borrow();
        (
            f.preview.revision,
            s.mode,
            s.markdown(&f).is_some(),
            flow.search_generation,
        )
    } else {
        (
            0,
            ViewMode::Source,
            false,
            e.pdf().unwrap().search_generation,
        )
    };
    let project = |i| (i as f32 / n * map.height).floor();
    cache.layout(map, revision, mode, md, show_ticks, |mark| {
        if let Some(s) = e.text() {
            let f = s.file.borrow();
            if md {
                f.preview.heading_items.iter().copied().for_each(mark);
            } else {
                for item in f.outline(mode) {
                    mark(item.line);
                }
            }
        } else if let Some(s) = e.pdf() {
            s.meta.outline.iter().filter_map(|m| m.page).for_each(mark);
        }
    });
    if cache.generation != generation {
        cache.generation = generation;
        cache.hits.reset();
    }
    if let Some(s) = e.pdf() {
        cache
            .hits
            .extend(&s.search.hits, 2., |hit| project(hit.page));
    } else {
        cache.hits.extend(&flow.hit_items, 2., |&i| project(i));
    }
    if show_ticks {
        let len = if mini { 4. } else { 5. };
        for &y in &cache.marks {
            bar(width - len, y, len, 1., t.accent, 0.);
        }
    }
    let len = if mini { 4. } else { width };
    for &y in &cache.hits.rows {
        bar(width - len, y, len, 2., orange, 0.);
    }
    let edge = if mini {
        0.
    } else {
        ((width - rail::width(0.)) * 0.5).max(0.)
    };
    let inset = edge + if mini || hot { 1.5 } else { 3. };
    let ink = if mini {
        Rgba {
            a: if dragging {
                0.37
            } else if hot {
                0.24
            } else {
                0.14
            },
            ..t.accent
        }
    } else if dragging {
        mix(t.accent, t.ink, 0.24)
    } else if hot {
        t.accent
    } else {
        Rgba { a: 0.53, ..t.muted }
    };
    bar(inset, map.top, width - inset * 2., map.thumb, ink, 4.);
    if mini {
        bar(inset, map.top + 1., 2., map.thumb - 2., t.accent, 1.);
    }
}

impl WorkspaceWindow {
    pub fn flow_rail(&self, id: TabId, spec: chrome_layout::PaneRail, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let chrome_layout::PaneRail { width, mini } = spec;
        let content = reading_theme(cx);
        let show_ticks = prefs(cx).show_scrollbar_outline_ticks;
        let pdf = tab(cx, id).pdf().is_some();
        let dragging = matches!(self.drag, Some(Drag::FlowRail(g)) if g.id==id);
        let other = matches!(self.drag, Some(Drag::FlowRail(_) | Drag::Rail(_))) && !dragging;
        let mode = tab(cx, id).mode();
        let track = div()
            .id(("flow-rail", id))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu))
            .size_full()
            .overflow_hidden()
            .bg(if mini && content.reading.is_some() {
                content.surface
            } else {
                mix(t.chrome, t.surface, self.ui.rail.value())
            })
            .cursor(if dragging {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::PointingHand
            })
            .on_scroll(cx.listener(move |this, e, w, cx| this.wheel_flow(id, e, w, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &gpui::MouseDownEvent, w, cx| {
                    this.focus_pane(id, w, cx);
                    if this.nav.reading() != Some(id) || this.drag.is_some() {
                        return;
                    }
                    let Some(f) = app(cx)
                        .sessions
                        .get(&id)
                        .filter(|e| e.mode() == mode)
                        .and_then(TabEntry::flow)
                    else {
                        return;
                    };
                    let list = &f.list;
                    let b = list.viewport_bounds();
                    let map = Map::measure(list, mini, pdf);
                    let y = f32::from(e.position.y - b.top());
                    let inside = (map.top..=map.top + map.thumb).contains(&y);
                    let local = mini && !inside && e.position.x < b.right() + px(width - 6.);
                    let start = if inside { map.first } else { map.at(y, local) };
                    let grab = Grab {
                        id,
                        mode,
                        map,
                        y,
                        start,
                        local,
                    };
                    this.drag = Some(Drag::FlowRail(grab));
                    grab.drag(e.position, cx);
                    cx.notify();
                    cx.stop_propagation();
                }),
            )
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |b, _, w, cx| {
                        let hover = b.contains(&w.mouse_position());
                        w.on_mouse_event(move |e: &gpui::MouseMoveEvent, p, w, _| {
                            if p.capture() && hover != b.contains(&e.position) {
                                w.refresh();
                            }
                        });
                        let e = tab(cx, id);
                        let map = Map::measure(&e.flow().unwrap().list, mini, pdf);
                        draw_rail(
                            e,
                            map,
                            b,
                            t,
                            content,
                            (dragging || (hover && !other), dragging),
                            mini,
                            show_ticks,
                            w,
                        );
                    },
                )
                .size_full(),
            );
        let mut rail = div()
            .relative()
            .flex_none()
            .w(px(width))
            .h_full()
            .child(track);
        if dragging {
            let entry = tab(cx, id);
            let map = Map::measure(&entry.flow().unwrap().list, mini, pdf);
            let unit = if pdf {
                tr("页")
            } else if entry
                .text()
                .is_some_and(|s| s.markdown(&s.file.borrow()).is_some())
            {
                tr("块")
            } else {
                tr("行")
            };
            let title = trf!(
                "第 {} / {} {} · {:.0}%",
                (map.first as usize + 1).min(map.count),
                map.count,
                unit,
                map.progress * 100.
            );
            let y = (map.top + map.thumb / 2. - 15.).clamp(4., (map.height - 34.).max(4.));
            rail = rail.child(
                row()
                    .absolute()
                    .top(px(y))
                    .right(px(width + 10.))
                    .h(px(30.))
                    .px(px(13.))
                    .rounded_full()
                    .shadow_md()
                    .bg(t.ink)
                    .text_color(t.surface)
                    .child(
                        mono(cx)
                            .text_size(ui_size(13.))
                            .whitespace_nowrap()
                            .child(title),
                    ),
            );
        }
        rail
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dense_outline_is_lazy_spaced_and_switches_without_losing_hits() {
        let map = Map::new(10_000, 0., 10., 500., false, false);
        let mut ticks = Ticks::default();
        let off = config::WindowPrefs::default().show_scrollbar_outline_ticks;
        ticks.layout(map, 1, ViewMode::Reading, true, off, |_| {
            panic!("关闭时不取大纲")
        });
        ticks.hits.extend(&[20], 2., |_| 1.);
        ticks.layout(map, 1, ViewMode::Reading, true, true, |mark| {
            (0..10_000).for_each(mark);
        });
        assert_eq!(ticks.marks.len(), 100);
        assert!(ticks.marks.windows(2).all(|p| p[1] - p[0] >= 5.));
        ticks.layout(map, 1, ViewMode::Reading, true, true, |_| {
            panic!("缓存命中")
        });
        ticks.layout(map, 1, ViewMode::Reading, true, off, |_| {
            panic!("关闭时不取大纲")
        });
        assert!(ticks.marks.is_empty());
        assert_eq!(ticks.hits.rows, [1.]);
        ticks.layout(map, 1, ViewMode::Reading, true, true, |mark| {
            [200, 800, 210, 180].into_iter().for_each(mark);
        });
        assert_eq!(ticks.marks, [10., 40.]);
    }
    #[test]
    fn full_book_drag_and_local_targets() {
        let map = Map::new(1, 0.4, 0.41, 700., true, false);
        assert_eq!(map.thumb, 48.);
        assert!(map.top > 0. && map.top + map.thumb < map.height);
        for mini in [false, true] {
            let map = Map::new(9365, 4672.5, 4692.5, 700., mini, false);
            assert_eq!(map.progress, 0.5);
            let grab = Grab {
                id: 1,
                mode: ViewMode::Reading,
                map,
                y: 350.,
                start: map.first,
                local: false,
            };
            assert_eq!(grab.target(0.), 0.);
            assert_eq!(grab.target(700.), 9345.);
            assert_eq!(grab.target(350.), map.first);
            assert!((map.at(350., mini) - map.first).abs() < 0.01);
            assert_eq!(Map::new(1, 0., 1., 700., mini, true).thumb, 700.);
            assert_eq!(Map::new(3, 0., 3., 700., mini, false).thumb, 700.);
            assert_eq!(Map::new(1, 0.75, 1., 700., mini, true).progress, 1.);
        }
    }
}
