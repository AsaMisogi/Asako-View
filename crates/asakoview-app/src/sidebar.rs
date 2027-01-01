//! 目录和缩略图共用固定高度虚拟列表，列表测量阶段不发起整书请求。
use super::*;
use gpui::{ScrollStrategy, img, uniform_list};
use std::ops::Range;
impl WorkspaceWindow {
    pub fn sidebar(&mut self, id: TabId, v: &ViewportState, w: &Window, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let s = doc(cx, id);
        let mut tabs = row()
            .p(px(3.))
            .bg(t.chrome)
            .border_1()
            .border_color(t.line)
            .rounded(px(12.))
            .m(px(10.))
            .flex_none();
        let counts = [
            s.meta.outline.len(),
            s.meta.pages.len(),
            app(cx).notes.list(&s.meta).len(),
        ];
        for (i, name) in [tr("目录"), tr("缩略图"), tr("标注")]
            .into_iter()
            .enumerate()
        {
            // 页签保留固定语义编号，隐藏目录时缩略图仍是 Drawer(1)。
            if !Cmd::Drawer(i).supported(s.capabilities()) {
                continue;
            }
            let active = self.drawer == i;
            let total = counts[i];
            tabs = tabs.child(
                row()
                    .id(("side", i))
                    .flex_1()
                    .gap(px(4.))
                    .justify_center()
                    .rounded(px(9.))
                    .h(px(30.))
                    .cursor_pointer()
                    .text_color(t.muted)
                    .text_size(ui_size(12.))
                    .when(active, |r| {
                        r.bg(t.elevated).shadow_sm().text_color(t.accent)
                    })
                    .hover(move |r| r.text_color(t.accent).bg(t.elevated))
                    .active(move |r| r.bg(t.line))
                    .child(name)
                    .child(
                        mono(cx)
                            .rounded_full()
                            .px(px(4.))
                            .text_size(ui_size(11.))
                            .bg(if active { t.soft } else { t.canvas })
                            .child(if total > 9999 {
                                "9k+".into()
                            } else {
                                total.to_string()
                            }),
                    )
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(format!("{name} · {total}"))).into())
                    .on_click(cx.listener(move |this, _, w, cx| this.act(Cmd::Drawer(i), w, cx))),
            );
        }
        let mut panel = col()
            .w(px(anim::SIDE))
            .h_full()
            .min_h_0()
            .flex_none()
            .bg(t.surface)
            .border_r_1()
            .border_color(t.line)
            .child(tabs);
        let editing = self.drawer == 1 && self.editing_pdf(cx).is_some();
        let metrics = Metrics::new(
            if editing { self.thumb_zoom } else { DEFAULT },
            w.scale_factor(),
            matches!(self.drag, Some(Drag::ThumbZoom(..))),
        );
        let grab = match self.drag {
            Some(Drag::ThumbPage(g)) if g.started => Some(g),
            _ => None,
        };
        if editing {
            panel = panel
                .child(self.pdf_sidebar(cx))
                .child(self.zoom_control(id, cx));
        }
        let pages = s.meta.pages.len();
        let outline = &s.meta.outline;
        let current = s.current_at(v);
        let spread = s.layout.spread_range(current);
        let thumb = self.drawer == 1;
        // 仅在目录页签下计算当前高亮章节，避免在缩略图/标注页签每帧全扫数千项大纲。
        let chapter = (self.drawer == 0)
            .then(|| {
                outline
                    .iter()
                    .enumerate()
                    .filter_map(|(i, item)| item.page.filter(|p| *p <= current).map(|p| (p, i)))
                    .max()
                    .map(|(_, i)| i)
            })
            .flatten();
        if self.drawer == 2 && !app(cx).notes.list(&s.meta).is_empty() {
            return panel.child(self.marks_panel(id, cx));
        }
        if self.drawer == 2 || (!thumb && outline.is_empty()) {
            let (name, title, help) = if self.drawer == 2 {
                ("note", tr("还没有标注"), tr("高亮与批注将汇集在这里"))
            } else {
                ("book", tr("本书没有目录"), tr("可以使用缩略图快速翻页"))
            };
            return panel.child(
                col()
                    .items_center()
                    .gap_2()
                    .mt(px(82.))
                    .text_color(t.muted)
                    .child(icon(name, 28.).text_color(t.muted))
                    .child(div().mt_2().text_color(t.ink).child(title))
                    .child(div().text_size(ui_size(12.)).child(help)),
            );
        }
        let index = if thumb { current } else { chapter.unwrap_or(0) };
        if !self.side_interaction() && self.list_page != Some((id, self.drawer, index)) {
            self.list.scroll_to_item(
                index,
                if self.list_page.is_some() {
                    ScrollStrategy::Nearest
                } else {
                    ScrollStrategy::Center
                },
            );
            self.list_page = Some((id, self.drawer, index));
        }
        panel = panel.child(
            self.side_list(
                id,
                uniform_list(
                    ("entries", self.drawer),
                    if thumb { pages } else { outline.len() },
                    cx.processor(move |_, range: Range<usize>, _, cx| {
                        let variant = PaperKey::page(doc(cx, id), prefs(cx), cx);
                        range
                            .map(|i| {
                                if thumb {
                                    let s = doc(cx, id);
                                    let key = metrics.key(s, i, variant);
                                    let p = s.layout.size(i);
                                    let scale = metrics.fit(p);
                                    let image = metrics.image(key, cx);
                                    let frame = div()
                                        .p(px(2.))
                                        .rounded(px(7.))
                                        .border_2()
                                        .border_color(if spread.contains(&i) {
                                            t.accent
                                        } else {
                                            t.surface
                                        })
                                        .child(
                                            div()
                                                .bg(key.1.background(t.canvas))
                                                .shadow_sm()
                                                .w(px((p.width * scale) as f32))
                                                .h(px((p.height * scale) as f32))
                                                .when_some(image, |d, image| {
                                                    d.child(img(image).size_full())
                                                })
                                                .relative()
                                                .children(pdf_edit::mini_header(id, i, cx)),
                                        );
                                    col()
                                        .id(("thumb", i))
                                        .w_full()
                                        .h(px(metrics.row()))
                                        .when(grab.is_some_and(|g| g.from == i), |d| d.opacity(0.4))
                                        .justify_center()
                                        .items_center()
                                        .gap(px(5.))
                                        .cursor_pointer()
                                        .rounded(px(12.))
                                        .hover(move |d| d.bg(t.chrome))
                                        .active(move |d| d.bg(t.soft))
                                        .tooltip(move |_, cx| {
                                            cx.new(|_| Tip::text(trf!("跳到第 {} 页", i + 1)))
                                                .into()
                                        })
                                        .child(frame)
                                        .child(
                                            mono(cx)
                                                .rounded_full()
                                                .px(px(9.))
                                                .text_size(ui_size(12.))
                                                .when(spread.contains(&i), |d| d.bg(t.soft))
                                                .text_color(if spread.contains(&i) {
                                                    t.accent
                                                } else {
                                                    t.muted
                                                })
                                                .child((i + 1).to_string()),
                                        )
                                        .when(editing, |d| {
                                            d.on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(
                                                    move |v, e: &gpui::MouseDownEvent, _, cx| {
                                                        v.grab_thumb(id, i, e.position, cx);
                                                    },
                                                ),
                                            )
                                        })
                                        .when(!editing, |d| {
                                            d.on_click(cx.listener(move |this, _, w, cx| {
                                                this.act(Cmd::Jump(i), w, cx)
                                            }))
                                        })
                                        .into_any_element()
                                } else {
                                    let item = &doc(cx, id).meta.outline[i];
                                    let title = item.title.clone();
                                    let target = item.page;
                                    let selected = Some(i) == chapter;
                                    div()
                                        .w_full()
                                        .px(px(9.))
                                        .h(px(35.))
                                        .child(
                                            row()
                                                .id(("toc", i))
                                                .relative()
                                                .rounded(px(8.))
                                                .h(px(32.))
                                                .gap_2()
                                                .pl(px(12. + item.depth.min(9) as f32 * 12.))
                                                .pr(px(9.))
                                                .text_size(ui_size(12.))
                                                .when(selected, |r| {
                                                    r.bg(t.soft)
                                                        .text_color(t.accent)
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(
                                                            div()
                                                                .absolute()
                                                                .left_0()
                                                                .top(px(6.))
                                                                .w(px(3.))
                                                                .h(px(20.))
                                                                .rounded_full()
                                                                .bg(t.accent),
                                                        )
                                                })
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .min_w_0()
                                                        .flex_1()
                                                        .child(title.clone()),
                                                )
                                                .tooltip(move |_, cx| {
                                                    cx.new(|_| Tip::text(title.clone())).into()
                                                })
                                                .when_some(target, |r, p| {
                                                    r.cursor_pointer()
                                                        .hover(move |d| {
                                                            d.bg(if selected {
                                                                t.soft
                                                            } else {
                                                                t.chrome
                                                            })
                                                        })
                                                        .active(move |d| d.bg(t.line))
                                                        .child(
                                                            mono(cx)
                                                                .text_size(ui_size(12.))
                                                                .text_color(t.muted)
                                                                .child((p + 1).to_string()),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, w, cx| {
                                                                this.act(Cmd::Jump(p), w, cx)
                                                            },
                                                        ))
                                                }),
                                        )
                                        .into_any_element()
                                }
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .with_width_from_item(Some(index))
                .with_decoration(Visible {
                    id,
                    thumb,
                    metrics,
                    grab,
                    t,
                })
                .track_scroll(&self.list)
                .flex_1()
                .min_w_0()
                .h_full(),
                cx,
            ),
        );
        panel
    }
}

/// 文本目录只持有源锚点；与 PDF 文字版共用样式和虚拟滚动，不生成缩略图。
impl WorkspaceWindow {
    pub fn flow_sidebar(&self, id: TabId, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let entry = tab(cx, id);
        let count = if let Some(s) = entry.text() {
            s.file.borrow().outline(s.mode).len()
        } else {
            doc(cx, id).meta.outline.len()
        };
        let mut panel = col()
            .flex_none()
            .w(px(self.chrome.drawer_width()))
            .overflow_hidden()
            .h_full()
            .bg(t.chrome)
            .border_r_1()
            .border_color(t.line);
        if entry.flow_annotations() {
            let s = entry.text().unwrap();
            let n = s
                .file
                .borrow()
                .flow_notes
                .as_ref()
                .unwrap()
                .book
                .marks
                .len();
            let marks = self.drawer == 2;
            let tabs = row()
                .px_3()
                .h(px(52.))
                .gap_1()
                .flex_none()
                .child(self.text_chip(tr("目录"), Cmd::Drawer(0), !marks, cx))
                .child(self.text_chip(format!("{} · {n}", tr("标注")), Cmd::Drawer(2), marks, cx));
            panel = panel.child(tabs);
            if marks {
                return panel.child(self.flow_list(id, n, cx));
            }
        } else {
            panel = panel.child(
                row()
                    .px_4()
                    .h(px(52.))
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr("文档大纲"))
                    .child(div().flex_1())
                    .child(mono(cx).text_color(t.muted).child(count.to_string())),
            );
        }
        if count == 0 {
            return panel.child(
                div()
                    .p_4()
                    .text_color(t.muted)
                    .child(tr("未找到章节或符号"))
                    .when(entry.book_position().is_some(), |d| {
                        d.child(row().mt_3().child(self.text_chip(
                            tr("快速跳页"),
                            Cmd::Go,
                            true,
                            cx,
                        )))
                    }),
            );
        }
        panel = panel.child(
            self.side_list(
                id,
                uniform_list(
                    ("flow-outline", id),
                    count,
                    cx.processor(move |_, range: Range<usize>, _, cx| {
                        // 当前阅读位置对整批可见行相同；PDF 大纲不一定按页排序，只扫描一次。
                        let active = if let Some(s) = tab(cx, id).text() {
                            let f = s.file.borrow();
                            let top = s.top(&f);
                            Some(
                                f.outline(s.mode)
                                    .partition_point(|o| o.byte_offset <= top)
                                    .saturating_sub(1),
                            )
                        } else {
                            let s = doc(cx, id);
                            let page = s.source.current();
                            s.meta
                                .outline
                                .iter()
                                .enumerate()
                                .filter_map(|(i, o)| o.page.filter(|&p| p <= page).map(|p| (p, i)))
                                .max()
                                .map(|(_, i)| i)
                        };
                        range
                            .map(|i| {
                                let (title, depth, target, current) =
                                    if let Some(s) = tab(cx, id).text() {
                                        let f = s.file.borrow();
                                        let items = f.outline(s.mode);
                                        let item = &items[i];
                                        (
                                            item.title.clone(),
                                            item.level.saturating_sub(1) as usize,
                                            Some(item.byte_offset),
                                            active == Some(i),
                                        )
                                    } else {
                                        let s = doc(cx, id);
                                        let o = &s.meta.outline[i];
                                        (o.title.clone(), o.depth, o.page, active == Some(i))
                                    };
                                div().h(px(35.)).px_2().child(
                                    row()
                                        .id(("flow-heading", i))
                                        .h(px(32.))
                                        .pl(px(11. + depth.min(8) as f32 * 12.))
                                        .pr_2()
                                        .rounded(px(7.))
                                        .cursor_pointer()
                                        .text_size(ui_size(12.))
                                        .text_color(t.muted)
                                        .when(current, |d| {
                                            d.bg(t.soft)
                                                .text_color(t.accent)
                                                .font_weight(FontWeight::SEMIBOLD)
                                        })
                                        .hover(move |d| d.bg(t.surface).text_color(t.ink))
                                        .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                                        .child(div().truncate().child(title))
                                        .on_click(cx.listener(move |v, _, w, cx| {
                                            if let Some(pos) = target {
                                                if let Some(s) = tab_mut(cx, id).text_mut() {
                                                    s.jump_markdown(pos);
                                                    cx.notify();
                                                } else {
                                                    v.act(Cmd::Jump(pos), w, cx);
                                                }
                                            }
                                        })),
                                )
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.list)
                .flex_1()
                .min_w_0()
                .h_full(),
                cx,
            ),
        );
        panel
    }
}

use asakoview_core::pdf_edit::PageId;
pub const DEFAULT: f32 = 85. / 194.;
const EDGES: [u32; 12] = [96, 120, 144, 176, 208, 240, 288, 352, 432, 544, 704, 960];

/// 单一几何来源：滑杆在原尺寸两侧分别线性插值，默认仍为 174×201、行高 247。
#[derive(Clone, Copy)]
pub struct Metrics {
    width: f64,
    height: f64,
    dpi: f64,
    adjusting: bool,
}
impl Default for Metrics {
    fn default() -> Self {
        Self::new(DEFAULT, 1., false)
    }
}
impl Metrics {
    fn new(z: f32, dpi: f32, adjusting: bool) -> Self {
        let width = if z <= DEFAULT {
            100. + 74. * z / DEFAULT
        } else {
            174. + 52. * (z - DEFAULT) / (1. - DEFAULT)
        };
        Self {
            width: width.min(anim::SIDE - 13. - 24.) as _,
            height: (116. + 194. * z) as _,
            dpi: dpi as _,
            adjusting,
        }
    }
    fn row(self) -> f32 {
        self.height as f32 + 46.
    }
    fn fit(self, p: PageMetrics) -> f64 {
        (self.width / p.width).min(self.height / p.height)
    }
    pub fn key(self, s: &DocumentSession, i: usize, variant: PaperKey) -> Key {
        let p = s.layout.size(i);
        let target = (p.width.max(p.height) * self.fit(p) * self.dpi).ceil() as u32;
        // 拖动中只预订轻量底图；已有的相邻档仍优先用于显示，抬手补齐目标档。
        let edge = if self.adjusting {
            target.min(208)
        } else {
            target
        };
        let long_edge = EDGES.into_iter().find(|v| *v >= edge).unwrap_or(1440);
        Key(
            RasterKey {
                document: s.meta.id,
                page: i,
                rotation: s.layout.rotation(i),
                layer: Layer::Base { long_edge },
            },
            variant,
        )
    }
    fn image(self, key: Key, cx: &mut App) -> Option<Arc<RenderImage>> {
        let lru = &mut state(cx).cache.lru;
        let Layer::Base { long_edge } = key.0.layer else {
            return None;
        };
        if !self.adjusting
            && let Some(img) = lru.get(&key)
        {
            return Some(img.clone());
        }
        let mut edges = EDGES;
        if self.adjusting {
            edges.reverse()
        } else {
            edges.sort_by_key(|v| v.abs_diff(long_edge))
        }
        edges.into_iter().find_map(|long_edge| {
            lru.get(&Key(
                RasterKey {
                    layer: Layer::Base { long_edge },
                    ..key.0
                },
                key.1,
            ))
            .cloned()
        })
    }
}
#[derive(Clone, Copy)]
pub struct PageGrab {
    tab: TabId,
    book: DocumentId,
    page: PageId,
    revision: u64,
    from: usize,
    start: Point<Pixels>,
    p: Point<Pixels>,
    started: bool,
    last: Instant,
}
fn gap_at(y: f32, row: f32, n: usize) -> usize {
    ((y / row).round() as usize).min(n)
}
fn speed(y: f32, height: f32) -> f32 {
    let band = 32f32.min(height / 2.).max(1.);
    let edge = (y.min(height - y) / band).clamp(0., 1.);
    (y - height / 2.).signum() * 1550. * (1. - edge).powi(2)
}
struct Visible {
    t: Theme,
    id: TabId,
    thumb: bool,
    metrics: Metrics,
    grab: Option<PageGrab>,
}
impl gpui::UniformListDecoration for Visible {
    fn compute(
        &self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        offset: Point<Pixels>,
        row_h: Pixels,
        n: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> gpui::AnyElement {
        // 样本测量不属于可见范围；即使放大后只露出一行，也必须发出请求。
        if self.thumb {
            let s = edit(cx, self.id);
            s.thumb_range = range.start.saturating_sub(1)..(range.end + 1).min(n);
            s.thumb_metrics = self.metrics;
        }
        let Some(g) = self.grab else {
            return div().into_any_element();
        };
        let t = self.t;
        // decoration 原点已带负偏移；间隙坐标在整张列表上，而不是在视口上。
        let gap = gap_at(f32::from(g.p.y - bounds.top()), row_h.into(), n);
        let dest = gap - usize::from(g.from < gap) + 1;
        let y = row_h * gap as f32;
        let label = (g.p.y - bounds.top() - px(15.)).clamp(
            -offset.y,
            (bounds.size.height - offset.y - px(30.)).max(-offset.y),
        );
        div()
            .w(bounds.size.width)
            .h(row_h * n as f32)
            .relative()
            .child(
                div()
                    .absolute()
                    .left(px(6.))
                    .right(px(6.))
                    .top((y - px(1.5)).clamp(px(0.), (row_h * n as f32 - px(3.)).max(px(0.))))
                    .h(px(3.))
                    .rounded_full()
                    .bg(t.accent),
            )
            .child(
                row()
                    .absolute()
                    .top(label)
                    .right(px(8.))
                    .rounded(px(8.))
                    .px_2()
                    .h(px(28.))
                    .shadow_sm()
                    .bg(t.accent)
                    .text_color(rgb(0xffffff))
                    .text_size(ui_size(12.))
                    .child(trf!("移至第 {} 页", dest)),
            )
            .into_any_element()
    }
}
fn anchored(old: f32, new: f32, top: f32, y: f32, height: f32, count: usize) -> f32 {
    // 保留光标下的物理行号和行内比例，更新前不能用旧的 max_offset 钳制新列表。
    ((top + y) / old * new - y).clamp(0., (new * count as f32 - height).max(0.))
}
impl WorkspaceWindow {
    pub(crate) fn side_interaction(&self) -> bool {
        matches!(
            self.drag,
            Some(Drag::SideScroll(..) | Drag::ThumbZoom(..) | Drag::ThumbPage(_))
        )
    }
    fn set_thumb_zoom(&mut self, z: f32, anchor: Option<Pixels>, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else { return };
        let mut list = self.list.0.borrow_mut();
        list.deferred_scroll_to_item = None;
        let h = &list.base_handle;
        let height = f32::from(h.bounds().size.height);
        let y = anchor.map_or(height / 2., |y| f32::from(y - h.bounds().top()));
        let row = |z| Metrics::new(z, 1., false).row();
        let z = z.clamp(0., 1.);
        let top = anchored(
            row(self.thumb_zoom),
            row(z),
            -f32::from(h.offset().y),
            y,
            height,
            doc(cx, id).meta.pages.len(),
        );
        h.set_offset(point(px(0.), px(-top)));
        self.thumb_zoom = z;
        cx.notify();
    }
    pub(crate) fn thumb_wheel(&mut self, e: &gpui::ScrollEvent, cx: &mut Context<Self>) {
        if self.drawer != 1
            || !self.side
            || self.modal != Modal::None
            || self.editing_pdf(cx).is_none()
            || !self
                .list
                .0
                .borrow()
                .base_handle
                .bounds()
                .contains(&e.position)
        {
            return;
        }
        if self.side_interaction() {
            cx.stop_propagation();
            return;
        }
        if e.modifiers.control {
            cx.stop_propagation();
            let delta = f32::from(e.delta.pixel_delta(px(24.)).y);
            self.set_thumb_zoom(
                self.thumb_zoom + (delta / 650.).clamp(-0.14, 0.14),
                Some(e.position.y),
                cx,
            );
        }
    }
    fn zoom_control(&self, id: TabId, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let z = self.thumb_zoom;
        let view = cx.weak_entity();
        let slider = gpui::canvas(
            |b, w, _| w.insert_hitbox(b, gpui::HitboxBehavior::Normal),
            move |b, hit, w, _| {
                let rail = Bounds::new(
                    point(b.left() + px(6.), b.center().y - px(2.)),
                    size(b.size.width - px(12.), px(4.)),
                );
                w.paint_quad(gpui::fill(rail, t.line).corner_radii(px(2.)));
                w.paint_quad(
                    gpui::fill(
                        Bounds::new(rail.origin, size(rail.size.width * z, px(4.))),
                        t.accent,
                    )
                    .corner_radii(px(2.)),
                );
                let x = rail.left() + rail.size.width * z;
                w.paint_quad(
                    gpui::fill(
                        Bounds::new(
                            point(x - px(6.), b.center().y - px(6.)),
                            size(px(12.), px(12.)),
                        ),
                        t.accent,
                    )
                    .corner_radii(px(6.)),
                );
                w.on_mouse_event(move |e: &gpui::MouseDownEvent, phase, w, cx| {
                    if phase.bubble()
                        && e.button == MouseButton::Left
                        && hit.is_hovered(w)
                        && b.contains(&e.position)
                    {
                        let _ = view.update(cx, |v, cx| {
                            let drag = Drag::ThumbZoom(id, rail);
                            v.drag = Some(drag);
                            v.side_motion(drag, e.position, false, w, cx);
                        });
                        cx.stop_propagation();
                    }
                });
            },
        )
        .flex_1()
        .h(px(26.));
        let btn = |label: &'static str, delta: f32, hint: &'static str| {
            row()
                .id(label)
                .h(px(25.))
                .min_w(px(26.))
                .px_1()
                .rounded(px(6.))
                .justify_center()
                .text_size(ui_size(if delta == 0. { 12. } else { 17. }))
                .text_color(t.muted)
                .cursor_pointer()
                .hover(move |d| d.bg(t.chrome).text_color(t.accent))
                .child(label)
                .tooltip(move |_, cx| cx.new(|_| Tip::text(hint.into())).into())
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.set_thumb_zoom(
                        if delta == 0. {
                            DEFAULT
                        } else {
                            v.thumb_zoom + delta
                        },
                        None,
                        cx,
                    )
                }))
        };
        row()
            .flex_none()
            .px_3()
            .pb_2()
            .gap_1()
            .child(btn("−", -0.1, tr("缩小缩略图")))
            .child(slider)
            .child(btn("+", 0.1, tr("放大缩略图")))
            .child(btn(tr("复位"), 0., tr("恢复缩略图大小")))
    }
    fn grab_thumb(&mut self, tab: TabId, from: usize, p: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(book) = self.editing_pdf(cx) else {
            return;
        };
        if !self.can_drag_page(book, cx) {
            return;
        }
        let e = &app(cx).notes.edits[&book];
        let Some(slot) = e.snapshot.pages.get(from) else {
            return;
        };
        self.list.0.borrow_mut().deferred_scroll_to_item = None;
        self.drag = Some(Drag::ThumbPage(PageGrab {
            tab,
            book,
            from,
            page: slot.id,
            revision: e.revision,
            start: p,
            p,
            started: false,
            last: Instant::now(),
        }));
        cx.stop_propagation();
        cx.notify();
    }
    fn valid_side(&self, drag: Drag, cx: &App) -> bool {
        if !self.side || self.modal != Modal::None || self.frame.bare || self.closing.is_some() {
            return false;
        }
        match drag {
            Drag::SideScroll(id, drawer, _) => {
                self.nav.reading() == Some(id) && self.drawer == drawer
            }
            Drag::ThumbZoom(id, _) => {
                self.nav.reading() == Some(id) && self.drawer == 1 && self.editing_pdf(cx).is_some()
            }
            Drag::ThumbPage(g) => {
                self.nav.reading() == Some(g.tab)
                    && self.drawer == 1
                    && self.can_drag_page(g.book, cx)
                    && app(cx).notes.edits[&g.book].revision == g.revision
            }
            _ => false,
        }
    }
    pub(crate) fn side_motion(
        &mut self,
        drag: Drag,
        p: Point<Pixels>,
        up: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        if !self.valid_side(drag, cx) {
            self.drag = None;
            return;
        }
        let h = self.list.0.borrow().base_handle.clone();
        match drag {
            Drag::SideScroll(_, _, grab) => scroll::Track::drag(&h, p, grab),
            Drag::ThumbZoom(_, b) => self.set_thumb_zoom(
                f32::from(p.x - b.left()) / f32::from(b.size.width).max(1.),
                None,
                cx,
            ),
            Drag::ThumbPage(mut g) => {
                if !h.bounds().contains(&p) {
                    self.drag = None;
                    return;
                }
                let d = p - g.start;
                if !g.started && f32::from(d.x).hypot(d.y.into()) >= 5. {
                    g.started = true;
                    g.last = Instant::now()
                }
                g.p = p;
                if !up {
                    self.drag = Some(Drag::ThumbPage(g));
                    return;
                }
                if !g.started {
                    self.act(Cmd::Jump(g.from), w, cx);
                    return;
                }
                let s = doc(cx, g.tab);
                let gap = gap_at(
                    f32::from(p.y - h.bounds().top() - h.offset().y),
                    s.thumb_metrics.row(),
                    s.meta.pages.len(),
                );
                self.move_pdf_gap(g.book, g.page, gap, cx);
            }
            _ => {}
        }
    }
    /// 静止指针也能滚动；只在还可向该方向移动时申请下一帧，丢失焦点绝不合成松手。
    pub(crate) fn thumb_frame(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.side_interaction() {
            return;
        }
        if !w.is_window_active() || !self.valid_side(self.drag.unwrap(), cx) {
            self.drag = None;
            return;
        }
        let Some(Drag::ThumbPage(g)) = &mut self.drag else {
            return;
        };
        if !g.started {
            return;
        }
        let h = self.list.0.borrow().base_handle.clone();
        let b = h.bounds();
        if !b.contains(&g.p) {
            self.drag = None;
            return;
        }
        let now = Instant::now();
        let dt = now.duration_since(g.last).as_secs_f32().min(0.08);
        g.last = now;
        let v = speed(f32::from(g.p.y - b.top()), b.size.height.into());
        let max = f32::from(h.max_offset().y);
        let next = (-f32::from(h.offset().y) + dt * v).clamp(0., max);
        h.set_offset(point(px(0.), px(-next)));
        if (v > 0. && next < max) || (v < 0. && next > 0.) {
            w.request_animation_frame()
        }
    }
}

#[cfg(test)]
mod thumb_tests {
    use super::*;
    #[test]
    fn fit_anchor_gap_and_edge_speed() {
        let initial = Metrics::default();
        assert_eq!(
            (initial.width, initial.height, initial.row()),
            (174., 201., 247.)
        );
        let big = Metrics::new(1., 2., false);
        assert_eq!((big.width, big.height), (226., 310.));
        assert_eq!(
            anchored(247., 356., 247. * 30., 123.5, 400., 1000),
            356. * 30.5 - 123.5
        );
        assert_eq!(gap_at(123., 247., 10), 0);
        assert_eq!(gap_at(124., 247., 10), 1);
        assert_eq!(gap_at(2470., 247., 10), 10);
        assert_eq!(speed(32., 400.), 0.);
        assert!(speed(1., 400.) < speed(12., 400.) && speed(399., 400.) > speed(388., 400.));
    }
}
