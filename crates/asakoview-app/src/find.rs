//! Ctrl+F 属于文档而不是弹窗。标签持有搜索草稿、列表和结果；
//! Modal::Search 只表示键盘/IME 此刻交给搜索框。点击画布或打开菜单
//! 可以交出焦点，但只有明确关闭搜索才清除此标签的状态。
use super::*;
use gpui::{ScrollStrategy, UniformListScrollHandle, uniform_list};
use scroll::Track;
use std::ops::Range;

#[derive(Default)]
pub struct Pane {
    draft: String,
    pub expanded: bool,
    pub scroll: UniformListScrollHandle,
}
impl TabEntry {
    pub fn find(&self) -> Option<&Pane> {
        match &self.content {
            TabContent::Pdf(s) => s.find.as_deref(),
            TabContent::Text(s) => s.find.as_deref(),
            _ => None,
        }
    }
    fn pane(&mut self) -> &mut Option<Box<Pane>> {
        match &mut self.content {
            TabContent::Pdf(s) => &mut s.find,
            TabContent::Text(s) => &mut s.find,
            _ => unreachable!("只有可查找的文档能打开搜索面板"),
        }
    }
    fn results(&self) -> (usize, usize, bool) {
        if let Some(s) = self.pdf() {
            (s.search.index, s.search.hits.len(), s.search.pending)
        } else {
            let f = &self.text().unwrap().flow;
            (f.index, f.hits.len(), f.pending.is_some())
        }
    }
    fn reveal_hit(&mut self, n: usize) {
        if let Some(s) = self.pdf_mut() {
            s.remember_jump();
            s.search.index = n;
            s.show_hit();
        } else if let Some(s) = self.text_mut()
            && let Some(hit) = s.flow.hits.get(n)
        {
            let (from, to) = (hit.range.start, hit.range.end);
            s.remember_jump();
            s.flow.index = n;
            s.flow.move_to(from, false);
            if s.structured() || s.grid() {
                s.end_cell();
                s.sync_structure(false);
                let count = s.count(&s.file.borrow());
                if count != s.flow.list.item_count() {
                    s.flow.list.reset(count);
                }
            }
            let list = &s.flow.list;
            // 留少量上文，防止长行的命中恰好落在右上角悬浮查找框下面。
            list.scroll_to(gpui::ListOffset {
                item_ix: s.item(&s.file.borrow(), from),
                offset_in_item: -(list.viewport_bounds().size.height * 0.25).min(px(128.)),
            });
            // 结构命中的末尾可能恰好是下个节点的起点；始终按起点选中。
            if !s.structured() && !s.grid() {
                s.flow.head = to;
            }
            s.flow.reveal = true;
        }
        if let Some(p) = self.find().filter(|p| p.expanded) {
            p.scroll.scroll_to_item(n, ScrollStrategy::Nearest);
        }
    }
}
impl WorkspaceWindow {
    pub fn find_open(&self, cx: &App) -> bool {
        self.nav
            .reading()
            .is_some_and(|id| tab(cx, id).find().is_some())
    }
    pub fn focus_find(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        let p = tab_mut(cx, id).pane().get_or_insert_with(Default::default);
        self.modal = Modal::Search;
        self.field = Default::default();
        self.field.set(&p.draft);
        w.focus(&self.focus, cx);
    }
    pub fn close_find(&mut self, cx: &mut App) {
        let Some(id) = self.nav.reading() else { return };
        let e = tab_mut(cx, id);
        e.pane().take();
        if let Some(s) = e.pdf_mut() {
            s.search = Default::default();
            s.source.flow.close_search();
            s.source.target = None;
        } else if let Some(s) = e.text_mut() {
            // 关闭搜索只折叠由搜索产生的选区，不清掉后来手动选择的正文。
            if s.flow
                .hits
                .get(s.flow.index)
                .is_some_and(|h| h.range == s.flow.range())
            {
                s.flow.anchor = s.flow.head;
            }
            s.flow.close_search();
            s.structured.hits.clear();
            s.structured.matched_rows.clear();
            if std::mem::take(&mut s.structured.filtered) {
                s.refresh_grid();
            }
        }
        self.modal = Modal::None;
        self.field = Default::default();
        self.drag = None;
    }
    pub fn toggle_find(&mut self, cx: &mut App) {
        let Some(id) = self.nav.reading() else { return };
        let entry = tab_mut(cx, id);
        let (i, n, _) = entry.results();
        if let Some(p) = entry.pane() {
            p.expanded = !p.expanded;
            if p.expanded && n > 0 {
                p.scroll.scroll_to_item(i, ScrollStrategy::Center);
            }
        }
    }
    pub fn find_space(&self) -> Div {
        div().flex_none().w(px(self.find_width))
    }
    pub fn prepare_find(&mut self, cx: &mut Context<Self>) {
        self.find_width = 0.;
        let Some(id) = self.nav.reading() else { return };
        let e = tab(cx, id);
        let Some(p) = e.find() else { return };
        if self.modal == Modal::None && (self.field.value != p.draft || self.field.is_composing()) {
            self.field.set(&p.draft);
        }
        // 共享正文修改、JSON 重新排版或切回搜索中断的标签：只恢复命中，
        // 不把编辑光标和当前阅读位置抢回到第一个结果。
        if p.draft.trim() != e.query() {
            self.run_find(id, p.draft.trim().to_owned(), None, true, cx);
        }
    }
    /// 输入时只安排最后一次检索。等待期间绝不复制正文，也不唤醒 PDFium。
    pub fn update_find(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else { return };
        let e = tab_mut(cx, id);
        let Some(p) = e.pane() else { return };
        if self.field.value != p.draft {
            p.draft.clone_from(&self.field.value);
            let q = self.field.value.trim();
            if e.query() != q {
                self.run_find(id, q.to_owned(), Some(false), true, cx);
            }
        }
    }
    pub fn search(&mut self, back: bool, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else { return };
        let query = self.field.value.trim().to_owned();
        let entry = tab_mut(cx, id);
        let Some(p) = entry.pane() else { return };
        p.draft.clone_from(&self.field.value);
        if entry.query() != query {
            self.run_find(id, query, Some(back), false, cx);
            return;
        }
        let (i, n, _) = entry.results();
        if n > 0 {
            entry.reveal_hit((i + if back { n - 1 } else { 1 }) % n);
            state(cx).remember(id);
        }
    }
    /// 匹配方式是标签内偏好。重用通用面板的请求代次，旧的模糊结果不能覆盖精确查询。
    pub(crate) fn toggle_tree_match(&self, id: TabId, cx: &mut Context<Self>) {
        let s = tab_mut(cx, id).text_mut().unwrap();
        s.structured.exact = !s.structured.exact;
        let query = s.flow.query.clone();
        if !query.is_empty() {
            self.run_find(id, query, Some(false), false, cx);
        }
    }
    fn run_find(
        &self,
        id: TabId,
        query: String,
        jump: Option<bool>,
        debounce: bool,
        cx: &mut Context<Self>,
    ) {
        let entry = tab_mut(cx, id);
        if let Some(s) = entry.text_mut() {
            if s.flow
                .hits
                .get(s.flow.index)
                .is_some_and(|h| h.range == s.flow.range())
            {
                s.flow.anchor = s.flow.head;
            }
            s.flow.clear_search();
            s.structured.hits.clear();
            s.structured.matched_rows.clear();
            if query.is_empty() {
                s.structured.filtered = false;
                s.refresh_grid();
                return;
            }
            s.flow.query.clone_from(&query);
            s.flow.cancel = Default::default();
            let cancel = s.flow.cancel.clone();
            let generation = s.flow.search_generation;
            let file = std::rc::Rc::downgrade(&s.file);
            let key = s.file.borrow().parse_key();
            let pending = cx.spawn(async move |_, cx| {
                if debounce {
                    cx.background_executor()
                        .timer(Duration::from_millis(120))
                        .await;
                }
                let Some((text, blocks, tree, table, exact)) = cx.update(|cx| {
                    let s = app(cx).sessions.get(&id)?.text()?;
                    let f = s.file.borrow();
                    let blocks = s.markdown(&f).map(|m| {
                        m.blocks
                            .iter()
                            .map(|b| b.source_range.start)
                            .collect::<Vec<_>>()
                    });
                    if s.flow.search_generation != generation || f.parse_key() != key {
                        return None;
                    }
                    let reading = s.mode == ViewMode::Reading;
                    Some((
                        f.display(s.mode).text().to_owned(),
                        blocks,
                        f.preview.tree.clone().filter(|_| reading),
                        f.preview.table.clone().filter(|_| reading),
                        s.structured.exact,
                    ))
                }) else {
                    return;
                };
                let Some((hits, items, query, structured_hits)) = cx
                    .background_spawn(async move {
                        if let Some(doc) = tree {
                            let (hits, ids) = doc.search(&text, &query, exact, &cancel)?;
                            return Some((hits, vec![], query, ids));
                        }
                        if let Some(t) = table {
                            let (hits, rows, starts) = t.search(&text, &query, &cancel)?;
                            return Some((hits, rows, query, starts));
                        }
                        // 命中和块按原文顺序递增，一次扫描映射到缩略轨，不在 UI 线程逐项二分。
                        let mut items = Vec::new();
                        let mut i = 0;
                        let hits = asakoview_text::buffer::MatchIndex::search(
                            &text,
                            &query,
                            &cancel,
                            |hit| {
                                let item = if let Some(blocks) = &blocks {
                                    while blocks.get(i + 1).is_some_and(|at| *at <= hit.range.start)
                                    {
                                        i += 1;
                                    }
                                    i
                                } else {
                                    hit.line
                                };
                                if items.last() != Some(&item) {
                                    items.push(item);
                                }
                            },
                        )?;
                        Some((hits, items, query, vec![]))
                    })
                    .await
                else {
                    return;
                };
                cx.update(|cx| {
                    let Some(e) = state(cx).sessions.get_mut(&id) else {
                        return;
                    };
                    let Some(s) = e.text_mut().filter(|s| {
                        s.flow.query == query
                            && s.flow.search_generation == generation
                            && file
                                .upgrade()
                                .is_some_and(|f| std::rc::Rc::ptr_eq(&s.file, &f))
                            && s.file.borrow().parse_key() == key
                    }) else {
                        return;
                    };
                    s.flow.pending = None;
                    s.flow.hit_items = items;
                    s.structured.hits = structured_hits;
                    if s.grid() && s.structured() {
                        s.structured.matched_rows = std::mem::take(&mut s.flow.hit_items);
                        s.refresh_grid();
                    }
                    if s.mode == ViewMode::Reading
                        && let Some(doc) = &s.file.borrow().preview.tree
                    {
                        let p = &mut s.structured.projection;
                        p.reveal(doc, &s.structured.hits);
                        s.flow.hit_items = s
                            .structured
                            .hits
                            .iter()
                            .map(|&id| p.index(doc, id))
                            .collect();
                        if p.rows.len() != s.flow.list.item_count() {
                            s.flow.list.reset(p.rows.len());
                        }
                    }
                    let n = hits.len();
                    s.flow.hits = hits;
                    if let Some(back) = jump
                        && n > 0
                    {
                        e.reveal_hit(if back { n - 1 } else { 0 });
                    }
                    let owner = e.owner;
                    cx.notify(owner);
                });
            });
            tab_mut(cx, id).flow_mut().unwrap().pending = Some(pending);
            return;
        }
        let s = edit(cx, id);
        s.search = Default::default();
        if query.is_empty() {
            return;
        }
        s.search.query.clone_from(&query);
        s.search.pending = true;
        s.search_generation = s.search_generation.wrapping_add(1);
        let generation = s.search_generation;
        let book = s.meta.id;
        let engine = app(cx).engine.as_ref().unwrap().clone();
        let task = cx.spawn(async move |_, cx| {
            if debounce {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
            }
            let stream = engine.search_stream(book, query);
            loop {
                let result = stream.recv().await;
                let more = cx.update(|cx| {
                    let Some(e) = state(cx).sessions.get_mut(&id) else {
                        return false;
                    };
                    let owner = e.owner;
                    let Some(s) = e
                        .pdf_mut()
                        .filter(|s| s.accepts_search(owner, book, generation))
                    else {
                        return false;
                    };
                    let first = s.search.hits.is_empty();
                    let mut go = None;
                    let more = match result {
                        Ok(Ok(batch)) => {
                            s.search.hits.extend(batch.hits);
                            s.search.excerpts.extend(batch.excerpts);
                            if first && jump == Some(false) {
                                go = Some(0);
                            }
                            true
                        }
                        err => {
                            s.search.pending = false;
                            if let Ok(Err(_)) = err {
                                s.error = Some(tr("搜索失败，请重新打开文档").into());
                            } else if !first && jump == Some(true) {
                                go = Some(s.search.hits.len() - 1);
                            }
                            false
                        }
                    };
                    if let Some(i) = go {
                        e.reveal_hit(i);
                        state(cx).remember(id);
                    }
                    cx.notify(owner);
                    more
                });
                if !more {
                    break;
                }
            }
        });
        edit(cx, id).search.task = Some(task);
    }
}

/// 列表只为可见行摘取少量文字；尤其不能对一整行的超大 JSON 调用 chars().count()。
fn excerpt(text: &str, at: usize) -> String {
    let at = text.floor_char_boundary(at);
    let left = text[..at].char_indices().rev().nth(6).map_or(0, |p| p.0);
    let right = text[at..]
        .char_indices()
        .nth(35)
        .map_or(text.len(), |p| at + p.0);
    text[left..right]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn hit_row(e: &TabEntry, i: usize) -> Option<(String, String)> {
    if let Some(s) = e.pdf() {
        let hit = s.search.hits.get(i)?;
        let start = s.search.hits.partition_point(|h| h.page < hit.page);
        let position = trf!("第 {} 页 · 第 {} 处", hit.page + 1, i - start + 1);
        let snippet = s
            .search
            .excerpts
            .get(i)
            .filter(|s| !s.is_empty())
            .unwrap_or(&s.search.query);
        Some((position, snippet.clone()))
    } else {
        let s = e.text()?;
        let hit = s.flow.hits.get(i)?;
        let start = s.flow.hits.partition_point(|h| h.line < hit.line);
        let f = s.file.borrow();
        let text = f.display(s.mode).text();
        let position = trf!("第 {} 行 · 第 {} 处", hit.line + 1, i - start + 1);
        Some((position, excerpt(text, hit.range.start)))
    }
}
impl WorkspaceWindow {
    fn find_row(&self, id: TabId, i: usize, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let e = tab(cx, id);
        let Some((location, snippet)) = hit_row(e, i) else {
            return div();
        };
        let active = e.results().0 == i;
        let height = 58. * prefs(cx).ui_font_scale.max(1.);
        div().h(px(height)).w_full().px(px(7.)).py(px(2.)).child(
            col()
                .id(("search-match", i))
                .size_full()
                .overflow_hidden()
                .justify_center()
                .rounded(px(7.))
                .gap(px(3.))
                .px(px(10.))
                .cursor_pointer()
                .when(active, |d| d.bg(t.soft))
                .hover(move |d| d.bg(if active { t.soft } else { t.chrome }))
                .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                .child(
                    row()
                        .justify_between()
                        .text_color(if active { t.accent } else { t.muted })
                        .text_size(ui_size(11.))
                        .child(location)
                        .child(
                            mono(cx)
                                .text_size(ui_size(11.))
                                .child(format!("#{}", i + 1)),
                        ),
                )
                .child(div().text_size(ui_size(13.)).truncate().child(snippet))
                .on_click(cx.listener(move |this, _, w, cx| {
                    if this.nav.reading() != Some(id) || !this.find_open(cx) {
                        return;
                    }
                    if this.modal == Modal::None {
                        this.finish_block(cx);
                        this.focus_find(id, w, cx);
                    }
                    let e = tab_mut(cx, id);
                    if i >= e.results().1 {
                        return;
                    }
                    e.reveal_hit(i);
                    if this.find_width == 0. {
                        this.toggle_find(cx);
                    }
                    state(cx).remember(id);
                    w.focus(&this.focus, cx);
                    cx.notify();
                })),
        )
    }
    pub fn find_panel(&self, w: &Window, cx: &Context<Self>) -> Option<Div> {
        if self.opening.visible()
            || (self.frame.bare && !self.frame.moving() && self.modal != Modal::Search)
        {
            return None;
        }
        let id = self.nav.reading()?;
        let e = tab(cx, id);
        let p = e.find()?;
        let t = theme(cx);
        let (index, n, pending) = e.results();
        let count = if n > 0 {
            format!("{} / {}{}", index + 1, n, if pending { "…" } else { "" })
        } else if pending {
            tr("查找中…").to_owned()
        } else if e.query().is_empty() {
            String::new()
        } else {
            tr("无结果").to_owned()
        };
        let focused = self.modal == Modal::Search;
        let window = w.viewport_size();
        // 双栏不占用正文宽度；查找框对齐当前栏右侧，避免盖住另一份文档。
        let rail = self.chrome.rail_width();
        let pane = self.pane_width(id, w);
        let inset = (f32::from(window.width) - self.pane_left(id) - pane).max(0.);
        let top = self.pane_top(id, cx);
        let height = self.pane_height(id, w, cx);
        let bottom = (f32::from(window.height) - top - height).max(0.);
        let pad = (pane * 0.05).min(10.);
        let dock = self.find_width > 0.;
        let width = if dock {
            self.find_width.min(pane)
        } else {
            (pane - rail - pad * 2.)
                .max(1.)
                .min(if p.expanded { 310. } else { 445. })
        };
        let stacked = p.expanded || width < 375.;
        let mut panel = if dock {
            col()
                .absolute()
                .top(px(top))
                .bottom(px(bottom))
                .right(px(inset))
                .occlude()
                .bg(t.surface)
                .border_l_1()
                .border_color(t.line)
        } else {
            panel(t)
                .absolute()
                .right(px(inset + rail + pad))
                .top(px(top + pad))
                .max_h(px((height - pad * 2.).max(1.)))
                .when(p.expanded, |d| d.bottom(px(bottom + pad)))
        }
        .w(px(width))
        .overflow_hidden();
        let field = if matches!(self.modal, Modal::Search | Modal::None) {
            self.editor(tr("查找文档内容…"), cx)
        } else {
            // 快捷跳页、命令面板等正在使用共用 IME 实体；此时只读地展示原词。
            div().flex_1().min_w_0().truncate().child(p.draft.clone())
        };
        let field = row()
            .flex_1()
            .min_w_0()
            .h(px(32.))
            .rounded(px(7.))
            .border_1()
            .border_color(if focused { t.accent } else { t.line })
            .px(px(7.))
            .gap(px(6.))
            .bg(t.elevated)
            .child(icon("search", 15.).text_color(if focused { t.accent } else { t.muted }))
            .child(field);
        let count = mono(cx)
            .text_size(ui_size(12.))
            .text_color(t.muted)
            .truncate()
            .child(count);
        let list = row()
            .id("toggle-results")
            .flex_none()
            .h(px(28.))
            .rounded(px(7.))
            .px(px(7.))
            .cursor_pointer()
            .text_size(ui_size(12.))
            .text_color(t.accent)
            .hover(move |d| d.bg(t.soft))
            .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
            .role(gpui::Role::Button)
            .aria_label(if p.expanded {
                tr("收起列表")
            } else {
                tr("结果列表")
            })
            .child(if width < 260. {
                "≡"
            } else if p.expanded {
                tr("收起列表")
            } else {
                tr("结果列表")
            })
            .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::FindList, w, cx)));
        let up = self.button_in(
            anim::IconId("search", "up", 0),
            tr("上一个|Shift+Enter"),
            Cmd::NextHit(true),
            false,
            cx,
        );
        let down = self.button_in(
            anim::IconId("search", "down", 0),
            tr("下一个|Enter"),
            Cmd::NextHit(false),
            false,
            cx,
        );
        let close = self.button_in(
            anim::IconId("search", "close", 0),
            tr("关闭搜索|Esc"),
            Cmd::Cancel,
            false,
            cx,
        );
        let bar = col().flex_none().gap(px(5.)).p(px(7.));
        panel = panel.child(if stacked {
            bar.child(row().gap(px(4.)).child(field).child(close))
                .child(
                    row()
                        .pl(px(4.))
                        .child(count)
                        .child(div().flex_1())
                        .child(up)
                        .child(down)
                        .child(list),
                )
        } else {
            bar.child(
                row()
                    .gap(px(3.))
                    .child(field)
                    .child(count)
                    .child(up)
                    .child(down)
                    .child(list)
                    .child(close),
            )
        });
        if p.expanded {
            panel = panel.child(div().h(px(1.)).flex_none().bg(t.line).mb(px(4.)));
            if n == 0 {
                panel = panel.child(
                    div()
                        .mt(px(20.))
                        .px_4()
                        .text_size(ui_size(13.))
                        .text_color(t.muted)
                        .child(if pending {
                            tr("正在查找…")
                        } else if e.query().is_empty() {
                            tr("输入关键词查看匹配位置")
                        } else {
                            tr("未找到匹配内容")
                        }),
                );
            } else {
                let results = uniform_list(
                    ("find-results", id),
                    n,
                    cx.processor(move |this, range: Range<usize>, _, cx| {
                        range.map(|i| this.find_row(id, i, cx)).collect::<Vec<_>>()
                    }),
                )
                .with_width_from_item(Some(index))
                .track_scroll(&p.scroll)
                .flex_1()
                .min_w_0()
                .h_full();
                // 虚拟列表有自己的滚动状态。轨道与设置复用同一映射，单击定位、
                // 按住滑块保持原抓取点，滚动列表绝不影响身旁的文档缩略图。
                let h = p.scroll.0.borrow().base_handle.clone();
                let dragging = matches!(self.drag, Some(Drag::FindScroll(..)));
                let rail = div()
                    .flex_none()
                    .w(px(13.))
                    .h_full()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                            let Some(pane) = tab(cx, id).find() else {
                                return;
                            };
                            // 刚点过结果时，GPUI 的自动定位可能还在等下一帧。
                            // 用户已主动抓住滚动条，则不能被尚未执行的定位拉回去。
                            pane.scroll.0.borrow_mut().deferred_scroll_to_item = None;
                            let h = pane.scroll.0.borrow().base_handle.clone();
                            if let Some(track) = Track::measure(&h) {
                                let offset = track.grab(f32::from(e.position.y - h.bounds().top()));
                                this.drag = Some(Drag::FindScroll(id, offset));
                                Track::drag(&h, e.position, offset);
                                cx.notify();
                                cx.stop_propagation();
                            }
                        }),
                    )
                    .child(
                        gpui::canvas(
                            |_, _, _| (),
                            move |b, _, w, _| {
                                if let Some(track) = Track::measure(&h) {
                                    let rect = Bounds::new(
                                        b.origin + point(px(2.), px(track.top)),
                                        size(px(7.), px(track.thumb)),
                                    );
                                    let color = if dragging {
                                        t.accent
                                    } else {
                                        mix(t.line, t.muted, 0.58)
                                    };
                                    w.paint_quad(gpui::fill(rect, color).corner_radii(px(3.5)));
                                }
                            },
                        )
                        .size_full(),
                    );
                panel = panel.child(row().flex_1().min_h_0().w_full().child(results).child(rail));
            }
        }
        Some(panel)
    }
}

pub fn drag_list(id: TabId, p: Point<Pixels>, offset: f32, cx: &App) {
    if let Some(pane) = app(cx).sessions.get(&id).and_then(TabEntry::find) {
        Track::drag(&pane.scroll.0.borrow().base_handle, p, offset);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn excerpts_bound_long_lines_and_keep_unicode() {
        let text = format!("{}📚\n搜索{}", "前".repeat(1200), "尾".repeat(3000));
        let snippet = excerpt(&text, text.find("搜索").unwrap());
        assert!(snippet.contains("📚 搜索"));
        assert!(snippet.chars().count() <= 42);
    }
}
