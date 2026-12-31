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
/// 以页内每 64 处为一个预览块，键为块首在整份结果中的序号。worker 只在整页
/// 搜完后发布，因此流继续追加不会挪动键。极端单页也不会让缓存退化为整本书。
#[derive(Default)]
pub struct Previews {
    ready: std::collections::VecDeque<(usize, Vec<String>)>,
    pending: HashMap<usize, gpui::Task<()>>,
}
impl Previews {
    const LIMIT: usize = 64;
    fn block(first: usize, index: usize) -> usize {
        first + (index.saturating_sub(first) / 64) * 64
    }
    fn get(&self, first: usize, index: usize) -> Option<&String> {
        let start = Self::block(first, index);
        self.ready
            .iter()
            .find(|(key, _)| *key == start)?
            .1
            .get(index.checked_sub(start)?)
    }
    fn touch(&mut self, key: usize) -> bool {
        let Some(pos) = self.ready.iter().position(|(k, _)| *k == key) else {
            return false;
        };
        if let Some(item) = self.ready.remove(pos) {
            self.ready.push_front(item);
        }
        true
    }
    fn insert(&mut self, key: usize, values: Vec<String>) {
        self.ready.push_front((key, values));
        self.ready.truncate(Self::LIMIT);
    }
    #[cfg(any(test, feature = "smoke"))]
    pub fn is_empty(&self) -> bool {
        self.ready.is_empty() && self.pending.is_empty()
    }
}

/// 仅由展开的虚拟列表调用。限制在途请求，快速拖动时不会把扫过的每页都排进队列。
fn request_previews(id: TabId, range: Range<usize>, cx: &mut Context<WorkspaceWindow>) {
    let Some(engine) = app(cx).engine.clone() else {
        return;
    };
    let mut i = range.start;
    while i < range.end {
        let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::pdf_mut) else {
            return;
        };
        if !s.find.as_ref().is_some_and(|p| p.expanded) {
            return;
        }
        let hits = &s.search.hits;
        let Some(hit) = hits.get(i) else { return };
        let page = hit.page;
        let first = hits.partition_point(|h| h.page < page);
        let start = Previews::block(first, i);
        let end = hits
            .partition_point(|h| h.page <= page)
            .min(start.saturating_add(64));
        if end <= i {
            return;
        }
        i = end;
        let cache = &mut s.search.previews;
        if cache.touch(start) || cache.pending.contains_key(&start) {
            continue;
        }
        if cache.pending.len() >= 4 {
            return;
        }
        let Some(offsets) = s.search.offsets.get(start..end) else {
            return;
        };
        let (doc, generation, owner) = (s.meta.id, s.search_generation, s.owner);
        let reply = engine.search_previews(doc, page, offsets.to_vec());
        let task = cx.spawn(async move |_, cx| {
            let result = reply.recv().await;
            cx.update(|cx| {
                let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::pdf_mut) else {
                    return;
                };
                if s.meta.id != doc || s.search_generation != generation || s.owner != owner {
                    return;
                }
                let cache = &mut s.search.previews;
                if cache.pending.remove(&start).is_none() {
                    return;
                }
                // 读取失败也缓存本块的缺失状态，显示原查询；不逐帧重试或串用邻页文摘。
                let values = match result {
                    Ok(Ok(v)) if v.len() == end - start => v,
                    _ => Vec::new(),
                };
                cache.insert(start, values);
                cx.notify(owner);
            });
        });
        if let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::pdf_mut) {
            s.search.previews.pending.insert(start, task);
        }
    }
}

fn hit_bounds(text: &str, range: Range<usize>) -> (usize, usize) {
    let start = text.floor_char_boundary(range.start.min(text.len()));
    (
        start,
        text.ceil_char_boundary(range.end.min(text.len()))
            .max(start),
    )
}
impl TabEntry {
    pub fn find(&self) -> Option<&Pane> {
        match &self.content {
            TabContent::Pdf(s) => s.find.as_deref(),
            TabContent::Text(s) => s.find.as_deref(),
            _ => None,
        }
    }
    fn pane(&mut self) -> Option<&mut Option<Box<Pane>>> {
        match &mut self.content {
            TabContent::Pdf(s) => Some(&mut s.find),
            TabContent::Text(s) => Some(&mut s.find),
            _ => None,
        }
    }
    fn results(&self) -> (usize, usize, bool) {
        if let Some(s) = self.pdf() {
            (s.search.index, s.search.hits.len(), s.search.pending)
        } else if let Some(s) = self.text() {
            let f = &s.flow;
            (f.index, f.hits.len(), f.pending.is_some())
        } else {
            (0, 0, false)
        }
    }
    fn reveal_hit(&mut self, n: usize) {
        if let Some(s) = self.pdf_mut() {
            if s.search
                .hits
                .get(n)
                .is_none_or(|hit| hit.page >= s.meta.pages.len())
            {
                return;
            }
            s.remember_jump();
            s.search.index = n;
            s.show_hit();
        } else if let Some(s) = self.text_mut()
            && let Some(hit) = s.flow.hits.get(n)
        {
            let (from, to) = {
                let file = s.file.borrow();
                let text = file.display(s.mode).text();
                hit_bounds(text, hit.range)
            };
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
            if list.item_count() > 0 {
                let item = s.item(&s.file.borrow(), from);
                // GPUI 的项内偏移必须非负。写入 -128 再向下滚几像素，
                // SumTree 会从本项向前寻找一个在本项之前的高度并 panic。
                // 先落在块首，待本帧测完前面的块，才按真实高度留出上文。
                s.flow.scroll(item);
                s.flow.reveal_context = item > 0;
            }
            s.flow.reveal_retries = 0;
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
impl DocumentSession {
    pub(crate) fn reset_search(&mut self) {
        self.search = Default::default();
        self.source.reset_search();
    }
}
impl WorkspaceWindow {
    pub fn find_open(&self, cx: &App) -> bool {
        self.nav
            .reading()
            .is_some_and(|id| tab(cx, id).find().is_some())
    }
    pub fn focus_find(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        let Some(slot) = state(cx).sessions.get_mut(&id).and_then(TabEntry::pane) else {
            return;
        };
        let p = slot.get_or_insert_with(Default::default);
        self.modal = Modal::Search;
        self.field = Default::default();
        self.field.set(&p.draft);
        w.focus(&self.focus, cx);
    }
    pub fn close_find(&mut self, cx: &mut App) {
        let Some(id) = self.nav.reading() else { return };
        let e = tab_mut(cx, id);
        let Some(slot) = e.pane() else { return };
        slot.take();
        if let Some(s) = e.pdf_mut() {
            s.reset_search();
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
        if let Some(Some(p)) = entry.pane() {
            p.expanded = !p.expanded;
            if p.expanded && n > 0 {
                p.scroll.scroll_to_item(i, ScrollStrategy::Center);
            } else if !p.expanded
                && let Some(s) = entry.pdf_mut()
            {
                s.search.previews.pending.clear();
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
        let Some(Some(p)) = e.pane() else { return };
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
        let Some(Some(p)) = entry.pane() else { return };
        p.draft.clone_from(&self.field.value);
        if entry.query() != query {
            self.run_find(id, query, Some(back), false, cx);
            return;
        }
        let (i, n, _) = entry.results();
        if n > 0 {
            let current = i.min(n - 1);
            let next = if back {
                current.checked_sub(1).unwrap_or(n - 1)
            } else {
                (current + 1) % n
            };
            entry.reveal_hit(next);
            state(cx).remember(id);
        }
    }
    /// 匹配方式是标签内偏好。重用通用面板的请求代次，旧的模糊结果不能覆盖精确查询。
    pub(crate) fn toggle_tree_match(&self, id: TabId, cx: &mut Context<Self>) {
        let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::text_mut) else {
            return;
        };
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
        let Some(entry) = state(cx).sessions.get_mut(&id) else {
            return;
        };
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
                    if s.flow.search_generation != generation
                        || f.parse_key() != key
                        || !file
                            .upgrade()
                            .is_some_and(|old| std::rc::Rc::ptr_eq(&s.file, &old))
                    {
                        return None;
                    }
                    // 防抖结束才借当前修订的两个只读快照；点下一词不复制整本书。
                    let blocks = s.markdown(&f).map(|_| f.preview.block_starts.clone());
                    let reading = s.mode == ViewMode::Reading;
                    Some((
                        f.display(s.mode).snapshot(),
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
            if let Some(s) = tab_mut(cx, id).text_mut() {
                s.flow.pending = Some(pending);
            }
            return;
        }
        let Some(s) = entry.pdf_mut() else { return };
        s.reset_search();
        if query.is_empty() || s.meta.pages.is_empty() {
            return;
        }
        let Some(engine) = app(cx).engine.clone() else {
            return;
        };
        let Some(s) = tab_mut(cx, id).pdf_mut() else {
            return;
        };
        s.search.query.clone_from(&query);
        s.search.pending = true;
        s.search_generation = s.search_generation.wrapping_add(1);
        let generation = s.search_generation;
        let book = s.meta.id;

        let task = cx.spawn(async move |_, cx| {
            if debounce {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
            }
            let stream = engine.search_positions(book, query);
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
                            let received = !batch.hits.is_empty();
                            s.search.hits.extend(batch.hits);
                            s.search.offsets.extend(batch.offsets);
                            if received && first && jump == Some(false) {
                                go = Some(0);
                            }
                            true
                        }
                        err => {
                            s.search.pending = false;
                            if let Ok(Err(_)) = err {
                                s.error = Some(tr("搜索失败，请重新打开文档").into());
                            } else if !first && jump == Some(true) {
                                go = s.search.hits.len().checked_sub(1);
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
        if let Some(s) = tab_mut(cx, id).pdf_mut() {
            s.search.task = Some(task);
        }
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
        let position = trf!(
            "第 {} 页 · 第 {} 处",
            hit.page.saturating_add(1),
            i.saturating_sub(start) + 1
        );
        let snippet = s
            .search
            .previews
            .get(start, i)
            .filter(|s| !s.is_empty())
            .unwrap_or(&s.search.query);
        Some((position, snippet.clone()))
    } else {
        let s = e.text()?;
        let hit = s.flow.hits.get(i)?;
        let start = s.flow.hits.partition_point(|h| h.line < hit.line);
        let f = s.file.borrow();
        let text = f.display(s.mode).text();
        let position = trf!(
            "第 {} 行 · 第 {} 处",
            hit.line.saturating_add(1),
            i.saturating_sub(start) + 1
        );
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
        let rail = self.pane_rail(id, w, cx).width;
        let pane = self.pane_width(id, w);
        let inset = (f32::from(window.width) - self.pane_left(id) - pane).max(0.);
        let dock = self.find_width > 0.;
        // 停靠查找占独立列；只有浮动查找需要避开本栏上方的格式条。
        let inset_y = if dock {
            0.
        } else {
            self.format_inset(id, w, cx)
        };
        let origin = self.pane_top(id, cx) + inset_y;
        let top = if self.tools_visible() {
            origin.max(42.)
        } else {
            origin
        };
        let height = self.pane_height(id, w, cx) - inset_y - (top - origin);
        let bottom = (f32::from(window.height) - top - height).max(0.);
        let pad = (pane * 0.05).min(10.);
        let width = if dock {
            self.find_width.min(pane)
        } else {
            (self.content_width(id, w, cx) - pad * 2.)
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
                        request_previews(id, range.clone(), cx);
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
    fn non_document_and_stale_ranges_are_harmless() {
        let mut entry = TabEntry {
            owner: 1u64.into(),
            tree: None,
            content: TabContent::Home,
        };
        assert!(entry.pane().is_none());
        assert_eq!(entry.results(), (0, 0, false));
        entry.reveal_hit(0);
        assert_eq!(hit_bounds("中📚", 1..4), (0, 7));
        // 模拟过期的反向命中范围，不将它用作迭代器。
        let stale = Range {
            start: usize::MAX,
            end: 1,
        };
        assert_eq!(hit_bounds("中📚", stale), (7, 7));
        // 未测量的虚拟列表也必须能接管定位后的第一个小滚轮增量。
        let flow = text_editor::Flow::default();
        flow.reset(147349, 70553);
        assert_eq!(flow.list.logical_scroll_top().offset_in_item, px(0.));
        flow.list.scroll_by(px(1.));
    }
    #[test]
    fn bounded_page_previews_keep_ordinals_and_recency() {
        let mut p = Previews::default();
        for i in 0..Previews::LIMIT {
            p.insert(7 + 64 * i, vec![i.to_string()]);
        }
        assert!(p.touch(7));
        p.insert(7 + 64 * Previews::LIMIT, vec!["末".into()]);
        assert_eq!(p.ready.len(), Previews::LIMIT);
        assert_eq!(p.get(7, 7).map(String::as_str), Some("0"));
        assert!(p.get(7, 71).is_none());
        assert_eq!(p.get(7, 135).map(String::as_str), Some("2"));
        assert!(p.get(7, 136).is_none());
        assert!(p.get(7, usize::MAX).is_none());
    }
    #[test]
    fn excerpts_bound_long_lines_and_keep_unicode() {
        let text = format!("{}📚\n搜索{}", "前".repeat(1200), "尾".repeat(3000));
        let snippet = excerpt(&text, text.find("搜索").unwrap());
        assert!(snippet.contains("📚 搜索"));
        assert!(snippet.chars().count() <= 42);
    }
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "需独立 Windows GPUI 消息循环"]
fn find_multiview_roundtrip() -> anyhow::Result<()> {
    use crate::test_input::{draw, shortcut};
    use anyhow::ensure;
    crate::window::native_tests::run(async |reader, cx| {
        let dir = tempfile::tempdir()?;
        for (name, data) in [
            ("plain.txt", "目标📚\r\n重复目标📚"),
            (
                "note.md",
                "# 目标📚\n\n|标题|\n|---|\n|目标📚|\n\n~~~rust\n目标📚\n~~~",
            ),
            ("tree.json", r#"{"a":"目标📚","b":["目标📚"]}"#),
            ("table.csv", "名称,值\n甲,目标📚\n乙,目标📚"),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, data)?;
            let file = std::rc::Rc::new(std::cell::RefCell::new(TextFile::load(Some(path))?));
            let (id, handle) = reader.update(cx, |v, w, cx| {
                v.add_text(file, true, false, None, w, cx);
                (v.nav.reading().unwrap(), w.window_handle())
            })?;
            handle.update(cx, |_, w, cx| {
                draw(w, cx);
                shortcut(w, cx, "ctrl-f");
                draw(w, cx);
            })?;
            reader.update(cx, |v, _, cx| {
                v.field.set("目标📚");
                v.search(false, cx);
            })?;
            let deadline = Instant::now() + Duration::from_secs(5);
            while reader.update(cx, |_, _, cx| tab(cx, id).results().2)? {
                ensure!(Instant::now() < deadline, "等待查找 {name}");
                cx.background_executor()
                    .timer(Duration::from_millis(10))
                    .await;
            }
            let (_, n, _) = reader.update(cx, |_, _, cx| tab(cx, id).results())?;
            ensure!(n >= 2, "{name}: {n}");
            for i in 0..=n {
                handle.update(cx, |_, w, cx| {
                    if i > 0 {
                        shortcut(w, cx, "enter");
                    }
                    draw(w, cx);
                    draw(w, cx);
                })?;
                ensure!(
                    reader.update(cx, |_, _, cx| tab(cx, id).results().0 == i % n)?,
                    "定位 {name} 结果 {i}"
                );
            }
            handle.update(cx, |_, w, cx| shortcut(w, cx, "escape"))?;
        }
        Ok(())
    })
}

/// 只在隔离窗口中送入 GPUI 事件，不向系统注入输入，不打印路径、正文或摘录。
#[cfg(all(test, windows))]
#[test]
#[ignore = "ASAKO_TEST_EPUB 指定本地大书；独立进程运行，分页可传 ASAKO_TEST_PDF"]
fn large_book_window() -> anyhow::Result<()> {
    use crate::test_input::{draw, hover, shortcut};
    use anyhow::ensure;
    use gpui::{PlatformInput, ScrollDelta, ScrollEvent};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    crate::window::native_tests::run(async |reader, cx| {
        let dir = tempfile::tempdir()?;
        let paged = std::env::var_os("ASAKO_TEST_PAGED").is_some();
        let book = std::path::absolute(std::env::var_os("ASAKO_TEST_EPUB").unwrap())?;
        if paged {
            // 按正式缓存键放入真实排版副本。仍打开 EPUB，验证实际分流、书签和页面交互，
            // 不把直接打开一个 PDF 当作 Calibre 电子书，也不使用用户的历史副本。
            let cache = dir.path().join("books");
            std::fs::create_dir_all(&cache)?;
            let key = ebook::stable_identity(&book)?;
            std::fs::copy(
                std::env::var_os("ASAKO_TEST_PDF").unwrap(),
                cache.join(format!("{key:016x}.pdf")),
            )?;
        }
        let (window, hwnd) = reader.update(cx, |v, w, cx| {
            state(cx).data_dir = Some(dir.path().to_owned());
            state(cx).config.ebook_engine = if paged {
                config::EbookEngine::Calibre
            } else {
                config::EbookEngine::Native
            };
            state(cx).config.reduce_motion = false;
            v.load_tabs(vec![book], None, w, cx);
            (w.window_handle(), frame::hwnd(w).unwrap())
        })?;
        // 真实窗口、真实交换链，限于本回归进程的 HWND。
        unsafe {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        let start = Instant::now();
        let id = loop {
            cx.background_executor()
                .timer(Duration::from_millis(25))
                .await;
            if let Some(id) = reader.update(cx, |v, _, cx| {
                v.nav.reading().filter(|id| {
                    let e = tab(cx, *id);
                    if paged {
                        e.pdf().is_some()
                    } else {
                        e.text().is_some()
                    }
                })
            })? {
                break id;
            }
            ensure!(start.elapsed().as_secs() < 90, "等待打开");
        };
        let pos = |cx: &mut App| {
            let e = tab(cx, id);
            if let Some(s) = e.text() {
                let top = s.flow.list.logical_scroll_top();
                (top.item_ix, f32::from(top.offset_in_item))
            } else {
                (0, e.pdf().unwrap().view.scroll_y as f32)
            }
        };
        eprintln!("opened {:?} paged={paged}", start.elapsed());
        for (case, word) in ["韩立", "的", "灵石", "，"].into_iter().enumerate() {
            window.update(cx, |_, w, cx| {
                draw(w, cx);
                shortcut(w, cx, "ctrl-f");
                draw(w, cx);
            })?;
            ensure!(reader.update(cx, |v, _, cx| v.find_open(cx))?);
            let t = Instant::now();
            reader.update(cx, |v, _, cx| {
                v.field.set(word);
                v.update_find(cx);
            })?;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let (_, n, pending) = cx.update(|cx| tab(cx, id).results());
                if n > 0 {
                    eprintln!(
                        "case={case} first={:?} n={n} pending={pending}",
                        t.elapsed()
                    );
                    break;
                }
                ensure!(pending && t.elapsed().as_secs() < 60, "无首跳");
            }
            window.update(cx, |_, w, cx| draw(w, cx))?;
            ensure!(
                cx.update(|cx| {
                    let e = tab(cx, id);
                    if let Some(s) = e.pdf() {
                        s.meta.kind == DocumentKind::Epub
                            && s.search.previews.is_empty()
                            && s.search.offsets.len() == s.search.hits.len()
                            && s.search.pending
                            && s.error.is_none()
                    } else {
                        let f = &e.text().unwrap().flow;
                        f.hits.len() == [51456, 251225, 1421, 403658][case]
                            && f.hits.get(0).is_some_and(|m| m.range == f.range())
                            && f.list.logical_scroll_top().offset_in_item >= px(0.)
                    }
                }),
                "首跳结果或高亮异常"
            );
            if case == 0 || case == 1 && !paged {
                cx.background_executor().timer(Duration::from_secs(5)).await;
            }
            if paged && case == 3 {
                while cx.update(|cx| tab(cx, id).results().2) {
                    ensure!(t.elapsed().as_secs() < 480);
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                }
                ensure!(
                    cx.update(|cx| tab(cx, id).results().1) == 403656,
                    "排版副本末批不完整"
                );
                eprintln!(
                    "completed={:?} n={}",
                    t.elapsed(),
                    cx.update(|cx| tab(cx, id).results().1)
                );
            }
            if !(paged && case == 2) {
                if !paged && (case == 1 || case == 3) {
                    cx.update(|cx| {
                        tab_mut(cx, id).reveal_hit(if case == 1 { 136573 } else { 218197 })
                    });
                    window.update(cx, |_, w, cx| {
                        draw(w, cx);
                        draw(w, cx)
                    })?;
                }
                let geometry = |cx: &mut App| {
                    tab(cx, id).text().and_then(|s| {
                        s.flow
                            .geometry
                            .borrow()
                            .first()
                            .map(|hit| (hit.start, hit.origin.y))
                    })
                };
                for dy in [-3., 3.] {
                    let painted = cx.update(geometry);
                    let before = cx.update(pos);
                    let wheel = Instant::now();
                    window.update(cx, |_, w, cx| {
                        let sz = w.viewport_size();
                        let position = point(sz.width * 0.4, sz.height * 0.55);
                        hover(w, cx, position);
                        w.dispatch_event(
                            PlatformInput::Scroll(ScrollEvent {
                                position,
                                delta: ScrollDelta::Lines(point(0., dy)),
                                ..Default::default()
                            }),
                            cx,
                        );
                    })?;
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(20))
                            .await;
                        let after = cx.update(pos);
                        if if dy < 0. {
                            after > before
                        } else {
                            after < before
                        } {
                            eprintln!("scroll {before:?}->{after:?} elapsed={:?}", wheel.elapsed());
                            break;
                        }
                        ensure!(
                            wheel.elapsed().as_secs() < 3,
                            "滚动未生效 {before:?} {after:?}"
                        );
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(320))
                        .await;
                    if !paged {
                        ensure!(
                            painted.is_some() && cx.update(geometry) != painted,
                            "正文未重绘"
                        );
                    }
                }
                if paged && case == 1 {
                    // 仍在扫描时走真实 Ctrl+滚轮，再跳到最新批次的异页命中。
                    let before = cx.update(|cx| doc(cx, id).view.zoom());
                    window.update(cx, |_, w, cx| {
                        let sz = w.viewport_size();
                        w.dispatch_event(
                            PlatformInput::Scroll(ScrollEvent {
                                position: point(sz.width * 0.4, sz.height * 0.55),
                                delta: ScrollDelta::Lines(point(0., 3.)),
                                modifiers: gpui::Modifiers {
                                    control: true,
                                    ..Default::default()
                                },
                                ..Default::default()
                            }),
                            cx,
                        );
                    })?;
                    let (page, index) = cx.update(|cx| {
                        let s = doc(cx, id);
                        (s.search.hits.last().unwrap().page, s.search.hits.len() - 1)
                    });
                    ensure!(cx.update(|cx| doc(cx, id).view.zoom()) > before);
                    cx.update(|cx| tab_mut(cx, id).reveal_hit(index));
                    window.update(cx, |_, w, cx| draw(w, cx))?;
                    let target = Instant::now();
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(20))
                            .await;
                        if cx.update(|cx| {
                            let s = doc(cx, id);
                            s.search.pending
                                && s.error.is_none()
                                && s.search.index == index
                                && s.plan.iter().any(|(k, p)| {
                                    k.0.page == page
                                        && *p == Priority::VisibleTile
                                        && app(cx).cache.lru.contains(k)
                                })
                        }) {
                            break;
                        }
                        ensure!(target.elapsed().as_secs() < 4, "边搜边跳的可见瓦片未就绪");
                    }
                    eprintln!("zoom + jump page={page} tile={:?}", target.elapsed());
                }
                for open in [true, false] {
                    let t = Instant::now();
                    reader.update(cx, |v, w, cx| v.act(Cmd::FindList, w, cx))?;
                    window.update(cx, |_, w, cx| draw(w, cx))?;
                    ensure!(cx.update(|cx| tab(cx, id).find().unwrap().expanded) == open);
                    eprintln!(
                        "list={open} width={} paint={:?}",
                        reader.update(cx, |v, _, _| v.find_width)?,
                        t.elapsed()
                    );
                    cx.background_executor()
                        .timer(Duration::from_millis(300))
                        .await;
                    if open && paged {
                        let ready = cx.update(|cx| {
                            let s = &tab(cx, id).pdf().unwrap().search;
                            let Some(hit) = s.hits.get(s.index) else {
                                return false;
                            };
                            let first = s.hits.partition_point(|h| h.page < hit.page);
                            s.previews
                                .get(first, s.index)
                                .is_some_and(|line| line.contains(word))
                                && s.previews.ready.len() <= Previews::LIMIT
                        });
                        ensure!(ready, "展开后未按页取得对应摘录");
                    }
                    if case == 1 {
                        let width = if open { 980 } else { 1260 };
                        // 除停靠侧栏外，真实改变原生窗口宽度，覆盖列表重新测量。
                        unsafe {
                            ensure!(
                                SetWindowPos(
                                    hwnd,
                                    std::ptr::null_mut(),
                                    0,
                                    0,
                                    width,
                                    760,
                                    SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER
                                ) != 0
                            );
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(240))
                            .await;
                        ensure!(cx.update(|cx| tab(cx, id).results().1) > 0);
                    }
                }
            }
            let close = Instant::now();
            window.update(cx, |_, w, cx| shortcut(w, cx, "escape"))?;
            eprintln!("esc={:?}", close.elapsed());
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            ensure!(cx.update(|cx| tab(cx, id).results()) == (0, 0, false));
            ensure!(!reader.update(cx, |v, _, cx| v.find_open(cx))?);
        }
        Ok(())
    })
}
