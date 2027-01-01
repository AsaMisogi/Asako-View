//! 纸面链接只处理热区与导航；按下仍走画布原有的划词/抓手路径。
use super::*;
use asakoview_pdf::NativeLinks;
use gpui::{MouseMoveEvent, MouseUpEvent, Task};

#[derive(Default)]
struct Page {
    native: Option<NativeLinks>,
    inferred: Vec<PageLink>,
    text: Option<Arc<PageText>>,
    native_task: Option<Task<()>>,
    text_task: Option<Task<()>>,
    // UIA 复用原有取字通道。排版另走后台，既不占 PDFium 队列，也不推迟鼠标选字。
    accessible: bool,
    text_failed: bool,
    lines: Option<a11y::PageLines>,
    layout: Option<Task<()>>,
}

/// 每个纸面会话独立持有，换文档/内容代次会整体丢弃。撤销 Task 会关掉接收端，
/// PDF 工作线程因而能跳过已经离屏的请求，不会积累快速翻页扫过的几百个页面。
#[derive(Default)]
pub(crate) struct Cache {
    pages: HashMap<usize, Page>,
}
#[cfg(all(test, windows))]
impl Cache {
    pub(crate) fn has_accessible_tasks(&self) -> bool {
        self.pages
            .values()
            .any(|p| p.accessible || p.layout.is_some() || p.lines.is_some())
    }
}

fn current<'a>(
    cx: &'a mut App,
    id: TabId,
    book: DocumentId,
    generation: &ViewportGen,
) -> Option<&'a mut DocumentSession> {
    let s = state(cx).sessions.get_mut(&id)?.pdf_mut()?;
    (s.meta.id == book && generation.is_current()).then_some(s)
}

/// 只预取可见的两页注释，缩得很小时额外照顾鼠标所在页。预取不读取文字，
/// 首帧、快速滚动掠过的页面不会占用工作线程；实际停留的页面才按需取字框。
pub(super) fn prepare(id: TabId, v: &ViewportState, pointer: Option<(f64, f64)>, cx: &mut App) {
    let Some(engine) = app(cx).engine.clone() else {
        return;
    };
    let s = edit(cx, id);
    let hovered = pointer.and_then(|(x, y)| s.hit_page_at(x, y, v));
    let first = s.pages(v).take(2);
    let selection = s.selection.start.map(|p| p.0);
    s.links.pages.retain(|&i, page| {
        page.accessible
            || Some(i) == hovered
            || Some(i) == selection
            || first.clone().any(|p| p == i)
    });
    let book = s.meta.id;
    let generation = s.content_gen.current();
    for page in first.chain(hovered) {
        let s = edit(cx, id);
        let entry = s.links.pages.entry(page).or_default();
        if entry.native_task.is_none() {
            let engine = engine.clone();
            let generation = generation.clone();
            let task = cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(60))
                    .await;
                let native = engine.page_links(book, page).recv().await;
                cx.update(|cx| {
                    let Some(s) = current(cx, id, book, &generation) else {
                        return;
                    };
                    let Some(entry) = s.links.pages.get_mut(&page) else {
                        return;
                    };
                    if let Ok(Ok(links)) = native {
                        entry.native = Some(links);
                        let owner = s.owner;
                        cx.notify(owner);
                    }
                });
            });
            edit(cx, id).links.pages.get_mut(&page).unwrap().native_task = Some(task);
        }
    }
    // 指针已落在原生链接上时无需再启动文字提取。若实际拖选，仍走下面的交互请求。
    let s = doc(cx, id);
    if let (Some(page), Some(point)) = (hovered, pointer)
        && s.links.pages[&page].native.is_some()
        && s.links.pages[&page].text_task.is_none()
        && s.link_hit(v, point).is_none()
    {
        text(id, page, false, cx);
    }
}

/// 同页同时只保留一个字框请求；主动划词直接用交互优先级，悬停才用低优先级。
/// 一拿到文字即交给选区，不等目录分类、标签或大纲匹配。
pub(super) fn text(id: TabId, page: usize, select: bool, cx: &mut App) {
    request(id, page, select, false, cx);
}

fn request(id: TabId, page: usize, select: bool, access: bool, cx: &mut App) {
    let s = edit(cx, id);
    let entry = s.links.pages.entry(page).or_default();
    if let Some((i, cached)) = &s.selection.text
        && *i == page
    {
        entry.text = Some(cached.clone());
    }
    if select && let Some(text) = &entry.text {
        s.selection.text = Some((page, text.clone()));
        s.select();
        return;
    }
    if entry.text_task.is_some() {
        return;
    }
    let known = entry.text.clone();
    let book = s.meta.id;
    let generation = s.content_gen.current();
    let meta = s.meta.clone();
    let Some(engine) = app(cx).engine.clone() else {
        return;
    };
    let task = cx.spawn(async move |cx| {
        let text = if let Some(text) = known {
            text
        } else {
            let rx = if select {
                engine.page_text(book, page)
            } else {
                engine.page_text_low(book, page)
            };
            let Ok(Ok(text)) = rx.recv().await else {
                cx.update(|cx| {
                    if let Some(s) = current(cx, id, book, &generation)
                        && let Some(entry) = s.links.pages.get_mut(&page)
                    {
                        entry.text_failed = true;
                        // UIA 不自动重试，但不能让一次低优先级失败挡住后续手动划词。
                        if access {
                            entry.text_task = None;
                        }
                        if entry.accessible {
                            let owner = s.owner;
                            cx.notify(owner);
                        }
                    }
                });
                return;
            };
            Arc::new(text)
        };
        let live = cx.update(|cx| {
            let s = current(cx, id, book, &generation)?;
            let entry = s.links.pages.get_mut(&page)?;
            entry.text = Some(text.clone());
            let accessible = entry.accessible;
            let owner = s.owner;
            // 纯 UIA 请求不附带目录识别；以后真正悬停时仍能用已有字框识别。
            if access {
                entry.text_task = None;
            }
            if s.selection.start.is_some_and(|p| p.0 == page) && s.selection.end.is_some() {
                s.selection.text = Some((page, text.clone()));
                s.select();
                cx.notify(owner);
            } else if accessible {
                cx.notify(owner);
            }
            Some(())
        });
        if live.is_none() || access {
            return;
        }
        let contents = cx
            .background_spawn(async move { toc::Contents::detect(&text) })
            .await;
        if contents.is_empty() {
            return;
        }
        let Ok(Ok(labels)) = engine.page_labels(book).recv().await else {
            return;
        };
        let links = cx
            .background_spawn(async move {
                contents.links(page, meta.pages.len(), &labels, &meta.outline)
            })
            .await;
        cx.update(|cx| {
            if let Some(s) = current(cx, id, book, &generation)
                && let Some(entry) = s.links.pages.get_mut(&page)
            {
                entry.inferred = links;
                let owner = s.owner;
                cx.notify(owner);
            }
        });
    });
    edit(cx, id).links.pages.get_mut(&page).unwrap().text_task = Some(task);
}

pub(crate) fn cached(s: &DocumentSession, page: usize) -> Option<Arc<PageText>> {
    s.selection
        .text
        .as_ref()
        .filter(|(p, _)| *p == page)
        .map(|(_, text)| text.clone())
        .or_else(|| s.links.pages.get(&page)?.text.clone())
}

pub(crate) fn lines(s: &DocumentSession, page: usize) -> Option<&a11y::PageLines> {
    s.links.pages.get(&page)?.lines.as_ref()
}

/// 需求按选中页、可见页排序。页表归属 (TabId, DocumentId, content_gen)，
/// 换代或离屏就随表撤掉 Task。完成或失败才通知一次，空页/失败页不逐帧重试。
pub(crate) fn accessible(id: TabId, wanted: &[usize], cx: &mut App) {
    let s = edit(cx, id);
    s.links
        .pages
        .retain(|p, entry| !entry.accessible || wanted.contains(p));
    let mut busy = s
        .links
        .pages
        .values()
        .filter(|p| {
            p.layout.is_some() || p.text_task.is_some() && p.text.is_none() && !p.text_failed
        })
        .count();
    for &page in wanted {
        let s = edit(cx, id);
        let known = cached(s, page);
        let entry = s.links.pages.entry(page).or_default();
        entry.accessible = true;
        if busy >= 2 || entry.lines.is_some() || entry.layout.is_some() {
            continue;
        }
        let Some(text) = known else {
            if entry.text_task.is_none() && !entry.text_failed {
                request(id, page, false, true, cx);
                busy += 1;
            }
            continue;
        };
        entry.text = Some(text.clone());
        let book = s.meta.id;
        let generation = s.content_gen.current();
        let task = cx.spawn(async move |cx| {
            let lines = cx
                .background_spawn(async move { a11y::PageLines::new(page, &text) })
                .await;
            cx.update(|cx| {
                if let Some(s) = current(cx, id, book, &generation)
                    && let Some(entry) = s.links.pages.get_mut(&page)
                {
                    entry.lines = Some(lines);
                    entry.layout = None;
                    let owner = s.owner;
                    cx.notify(owner);
                }
            });
        });
        edit(cx, id).links.pages.get_mut(&page).unwrap().layout = Some(task);
        busy += 1;
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Hit {
    page: usize,
    inferred: bool,
    index: usize,
}
struct Press {
    id: TabId,
    book: DocumentId,
    generation: ViewportGen,
    origin: Point<Pixels>,
    hit: Hit,
}
#[derive(Default)]
pub(crate) struct Pointer {
    hover: Option<(TabId, Point<Pixels>)>,
    press: Option<Press>,
    landing: Option<Task<()>>,
}
impl Pointer {
    pub(crate) fn cancel(&mut self) {
        self.press = None;
        self.landing = None;
    }
    pub(crate) fn travel(&mut self, pos: Point<Pixels>) {
        // 一旦形成过拖动就永久撤掉点击资格，即使选区随后被清空、指针又移回起点。
        if self
            .press
            .as_ref()
            .is_some_and(|p| drag_started(p.origin, pos))
        {
            self.press = None;
        }
    }
}

impl DocumentSession {
    fn link_hit(
        &self,
        v: &ViewportState,
        (x, y): (f64, f64),
    ) -> Option<(Hit, &PageLink, TextRect)> {
        if !(0.0..self.dimensions.0).contains(&x) || !(0.0..self.dimensions.1).contains(&y) {
            return None;
        }
        let page = self.hit_page_at(x, y, v)?;
        let data = self.links.pages.get(&page)?;
        let native = data.native.as_ref()?;
        let p = relative(&self.layout, page, v);
        let (x, y) = ((x - p.x) / v.zoom(), (y - p.y) / v.zoom());
        // 逆序优先最上层注释；危险协议和无效目标也截断查找，不能变成下面的目录链接。
        for (inferred, links) in [(false, &native.links), (true, &data.inferred)] {
            for (index, link) in links.iter().enumerate().rev() {
                for &rect in &link.rects {
                    let r = self.layout.rotation(page).rect(rect, self.meta.pages[page]);
                    if (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y) {
                        // 异常注释可跨出裁切框甚至远大于纸面，不能把巨大坐标或配页
                        // 留白交给 GPUI。只有纸面与视口的交集能成为可视反馈。
                        let left = (p.x + r.x.max(0.) * v.zoom()).max(0.);
                        let top = (p.y + r.y.max(0.) * v.zoom()).max(0.);
                        let right = (p.x + ((r.x + r.width) * v.zoom()).min(p.width))
                            .min(self.dimensions.0);
                        let bottom = (p.y + ((r.y + r.height) * v.zoom()).min(p.height))
                            .min(self.dimensions.1);
                        let screen = TextRect {
                            x: left,
                            y: top,
                            width: right - left,
                            height: bottom - top,
                        };
                        return (link.target != LinkTarget::Inactive).then_some((
                            Hit {
                                page,
                                index,
                                inferred,
                            },
                            link,
                            screen,
                        ));
                    }
                }
            }
        }
        None
    }

    fn follow_page(&mut self, page: usize, top: Option<f64>) {
        self.remember_jump();
        let start = self.displayed();
        self.freeze();
        self.jump(page);
        if let Some(top) = top.filter(|y| y.is_finite()) {
            // 目标是原纸面的一条水平线。阅读时又转了 90°/270°，这条线就在横轴上。
            let z = self.view.zoom();
            let p = self.layout.page_rect(page, z);
            let dy = top.clamp(0., self.meta.pages[page].height) * z;
            match self.layout.rotation(page) {
                Rotation::R0 => self.view.scroll_y = p.y + dy,
                Rotation::R180 => self.view.scroll_y = p.y + p.height - dy,
                Rotation::R90 => self.view.scroll_x = p.x + p.width - dy - self.dimensions.0 / 2.,
                Rotation::R270 => self.view.scroll_x = p.x + dy - self.dimensions.0 / 2.,
            }
            self.constrain();
        }
        self.animate_to(start);
        self.advance();
    }
}

impl WorkspaceWindow {
    pub(super) fn links_enabled(&self, id: TabId, cx: &App) -> bool {
        let Some(s) = app(cx).sessions.get(&id).and_then(TabEntry::pdf) else {
            return false;
        };
        self.modal == Modal::None
            && self.brush.is_none()
            && !self.pen
            && !self.space
            && self.closing.is_none()
            && !self.opening.visible()
            && !app(cx).blocked()
            && !self.frame.bare
            && !s.source.active
            && s.note_draft.is_none()
            && !app(cx).notes.edits.contains_key(&s.meta.id)
            && matches!(
                s.meta.kind,
                DocumentKind::Pdf | DocumentKind::Epub | DocumentKind::Presentation
            )
            && !self
                .nav
                .reading()
                .and_then(|t| tab(cx, t).text())
                .is_some_and(|s| s.reading.viewing())
    }
    pub(super) fn link_point(&self, id: TabId, cx: &App) -> Option<(f64, f64)> {
        let (owner, p) = self.paper_links.hover?;
        (owner == id).then(|| self.paper_local(id, p, cx))
    }
    pub(super) fn move_link(&mut self, id: TabId, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        if e.pressed_button.is_some() || self.drag.is_some() {
            return;
        }
        let s = doc(cx, id);
        let v = s.displayed();
        let at = |p: (f64, f64)| {
            (
                s.hit_page_at(p.0, p.1, &v),
                s.link_hit(&v, p).map(|(hit, _, r)| (hit, r)),
            )
        };
        let old = self.link_point(id, cx).map(at);
        self.paper_links.hover = Some((id, e.position));
        if old != Some(at(self.paper_local(id, e.position, cx))) {
            cx.notify();
        }
    }
    pub(super) fn leave_link(&mut self, id: TabId, cx: &mut Context<Self>) {
        if self.paper_links.hover.is_some_and(|(owner, _)| owner == id) {
            self.paper_links.hover = None;
            cx.notify();
        }
    }

    /// 仅为指针下这一段创建 GPUI 元素，复用原生提示与主题。没有遮挡或鼠标处理器，
    /// 所有按下/移动仍会到达 reader；千条链接的目录不会多建千个布局节点。
    pub(super) fn link_overlay(
        &self,
        id: TabId,
        v: &ViewportState,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        if self.drag.is_some() {
            return None;
        }
        let s = doc(cx, id);
        let (hit, link, r) = s.link_hit(v, self.link_point(id, cx)?)?;
        let tip = match &link.target {
            LinkTarget::Page { page, .. } if hit.inferred => {
                trf!("跳转至第 {} 页（目录页码）", page + 1)
            }
            LinkTarget::Page { page, .. } => trf!("跳转至第 {} 页", page + 1),
            LinkTarget::Uri(uri) => uri.clone(),
            LinkTarget::Inactive => return None,
        };
        let variant = PaperKey::page(s, self.preferences(cx), cx);
        let accent = readable(theme(cx).accent, variant.background(rgb(0xffffff)));
        let tint = variant.overlay((paper::packed(paper::bytes(accent)) << 8) | 38);
        Some(
            div()
                .id(format!(
                    "paper-link-{id}-{}-{}-{}",
                    hit.page, hit.inferred, hit.index
                ))
                .absolute()
                .left(px(r.x as f32))
                .top(px(r.y as f32 - 2.))
                .w(px(r.width as f32))
                .h(px(r.height as f32 + 5.))
                .cursor_pointer()
                .hover(move |d| d.bg(rgba(tint)).border_b_1().border_color(accent))
                // 异步数据可能在鼠标已经停稳后才到。普通 Div 的计时从下一次 MouseMove
                // 开始，这里从热区首次绘制开始；移开后元素销毁，弱引用不会再弹出旧提示。
                .child(
                    canvas(
                        move |bounds, w, cx| {
                            let visible = w.use_state(cx, |_, cx| {
                                cx.spawn(async move |weak, cx| {
                                    cx.background_executor()
                                        .timer(Duration::from_millis(320))
                                        .await;
                                    let _ = weak.update(cx, |view, cx| {
                                        *view = Some(cx.new(|_| Tip::text(tip)).into());
                                        cx.notify();
                                    });
                                })
                                .detach();
                                None::<gpui::AnyView>
                            });
                            if let Some(view) = visible.read(cx) {
                                w.set_tooltip(gpui::AnyTooltip {
                                    view: view.clone(),
                                    mouse_position: w.mouse_position() + point(px(0.), px(14.)),
                                    check_visible_and_update: std::rc::Rc::new(move |_, w, _| {
                                        !w.last_input_was_keyboard()
                                            && bounds.contains(&w.mouse_position())
                                    }),
                                });
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .size_full(),
                ),
        )
    }
    pub(super) fn press_link(&mut self, id: TabId, e: &MouseDownEvent, cx: &App) {
        self.paper_links.cancel();
        if e.button != MouseButton::Left
            || e.click_count != 1
            || e.modifiers.modified()
            || self.dismissed_press.get().is_some()
            || !self.links_enabled(id, cx)
        {
            return;
        }
        let s = doc(cx, id);
        if let Some((hit, _, _)) = s.link_hit(&s.displayed(), self.paper_local(id, e.position, cx))
        {
            self.paper_links.press = Some(Press {
                id,
                book: s.meta.id,
                generation: s.content_gen.current(),
                origin: e.position,
                hit,
            });
            self.cancel_reading_click();
        }
    }
    pub(crate) fn release_link(&mut self, e: &MouseUpEvent, cx: &mut Context<Self>) {
        self.paper_links.travel(e.position);
        let Some(press) = self.paper_links.press.take() else {
            return;
        };
        let id = press.id;
        if e.button != MouseButton::Left
            || e.modifiers.modified()
            || self.nav.reading() != Some(id)
            || !press.generation.is_current()
            || !self.links_enabled(id, cx)
        {
            return;
        }
        let s = doc(cx, id);
        if s.meta.id != press.book || s.selection.end.is_some() || !s.selection.range.is_empty() {
            return;
        }
        let Some((hit, link, _)) = s.link_hit(&s.displayed(), self.paper_local(id, e.position, cx))
        else {
            return;
        };
        if hit != press.hit {
            return;
        }
        match &link.target {
            LinkTarget::Uri(uri) if safe_link_uri(uri) => {
                let uri = uri.clone();
                cx.open_url(&uri);
            }
            LinkTarget::Page { page, top } if *page < s.meta.pages.len() => {
                let (page, top) = (*page, *top);
                let at = s.links.pages[&hit.page]
                    .native
                    .as_ref()
                    .and_then(|n| n.location(hit.index));
                if !hit.inferred
                    && let Some(at) = at
                    && let Some(engine) = &app(cx).engine
                {
                    let rx = engine.link_top(press.book, at);
                    let from = s.view.clone();
                    // 慢页返回时须仍在原签、原版本、原视口。此间的新手势优先，绝不迟到抢跳。
                    self.paper_links.landing = Some(cx.spawn(async move |this, cx| {
                        let top = rx.recv().await.ok().and_then(Result::ok).flatten();
                        let _ = this.update(cx, |this, cx| {
                            if this.nav.reading() == Some(id)
                                && press.generation.is_current()
                                && app(cx)
                                    .sessions
                                    .get(&id)
                                    .and_then(TabEntry::pdf)
                                    .is_some_and(|s| {
                                        s.meta.id == press.book
                                            && s.view == from
                                            && s.motion.is_none()
                                    })
                                && this.links_enabled(id, cx)
                            {
                                this.follow_link(id, page, top, cx);
                            }
                        });
                    }));
                } else {
                    self.follow_link(id, page, top, cx);
                }
            }
            _ => {}
        }
    }
    fn follow_link(&mut self, id: TabId, page: usize, top: Option<f64>, cx: &mut Context<Self>) {
        edit(cx, id).follow_page(page, top);
        state(cx).remember(id);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spread_links_follow_projected_page_and_native_masks() {
        let mut s = test_session();
        s.dimensions = (900., 720., 2.);
        let rect = TextRect {
            x: 100.,
            y: 210.,
            width: 140.,
            height: 12.,
        };
        let mask = TextRect { width: 60., ..rect };
        let target = LinkTarget::Page {
            page: 111,
            top: None,
        };
        let mut native = NativeLinks::default();
        native.links.push(PageLink {
            rects: vec![mask],
            target: LinkTarget::Inactive,
        });
        s.links.pages.insert(
            41,
            Page {
                native: Some(native),
                inferred: vec![PageLink {
                    rects: vec![rect],
                    target: target.clone(),
                }],
                ..Default::default()
            },
        );
        for order in [SpreadOrder::LeftToRight, SpreadOrder::RightToLeft] {
            s.arrange(&WindowPrefs {
                page_layout: PageLayoutMode::Double,
                double_cover_page: false,
                spread_order: order,
                scroll_mode: ScrollMode::Paged,
                ..Default::default()
            });
            for rotation in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
                s.layout.rotate_all(rotation);
                s.jump(41);
                s.fit(false);
                for page in [40, 41] {
                    let at = |x| {
                        let p = relative(&s.layout, page, &s.view);
                        let r = rotation.rect(
                            TextRect {
                                x,
                                y: 216.,
                                width: 0.,
                                height: 0.,
                            },
                            s.meta.pages[page],
                        );
                        s.link_hit(
                            &s.view,
                            (p.x + r.x * s.view.zoom(), p.y + r.y * s.view.zoom()),
                        )
                        .map(|(_, l, _)| &l.target)
                    };
                    assert_eq!(at(105.), None);
                    assert_eq!(at(180.), (page == 41).then_some(&target));
                }
            }
        }
        s.invalidate_content();
        assert!(s.links.pages.is_empty());
    }
    #[test]
    fn returning_after_drag_never_rearms_link() {
        let origin = point(px(30.), px(40.));
        let mut pointer = Pointer {
            press: Some(Press {
                id: 2,
                book: DocumentId(1),
                origin,
                generation: ViewportClock::default().current(),
                hit: Hit {
                    page: 1,
                    inferred: false,
                    index: 2,
                },
            }),
            ..Default::default()
        };
        pointer.travel(origin + point(px(4.), px(0.)));
        assert!(pointer.press.is_some());
        pointer.travel(origin + point(px(3.), px(4.)));
        pointer.travel(origin);
        assert!(pointer.press.is_none());
    }
}
