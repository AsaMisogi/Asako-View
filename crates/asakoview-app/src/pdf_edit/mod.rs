//! PDF 编辑只在点击「编辑」后分配，按后端 DocumentId 共享。原稿、投影和当前
//! 输入框分三层：按键不复制页表，笔记与书签只在收到提交凭据后才改变基线。
use super::*;
use asakoview_core::{
    annotation::{Edit, UndoRedoStack},
    pdf_edit::*,
};
use gpui::{Entity, FocusHandle, MouseDownEvent};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
mod header;
mod input;
pub use bar::{KeyOutcome, Menu};
pub(crate) use header::{Draft as HeaderDraft, mini_header};
pub use input::{CursorHint, Grab, cursor, paint};
mod bar;
pub(crate) mod output;
use bar::Action;
use input::Active;

pub fn revision() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
#[derive(Clone, PartialEq)]
enum Change {
    HeaderFooter(HeaderFooter),
    Text(PageId, Option<PageChanges>),
    // 一次旋转只保留一行，一次交换只保留两行。大书的历史不会按总页数倍增。
    Pages(Span),
    /// 长距离拖动只保存稳定身份和终点，绝不把中间几千张页面装入撤销栈。
    Move {
        page_id: PageId,
        index: usize,
        focus_id: PageId,
    },
}
#[derive(Clone, PartialEq)]
struct Span {
    headers: Option<HeaderFooter>,
    start: usize,
    focus: usize,
    slots: Vec<(PageSlot, Option<PageSource>, Option<PageChanges>)>,
}
impl Span {
    fn capture(
        s: &EditSnapshot,
        start: usize,
        end: usize,
        focus: usize,
        with_headers: bool,
    ) -> Change {
        Change::Pages(Self {
            headers: with_headers.then(|| s.header_footer.clone()),
            start,
            focus,
            slots: s.pages[start..end]
                .iter()
                .map(|p| {
                    (
                        p.clone(),
                        s.clone_sources.get(&p.id).cloned(),
                        s.changes.get(&p.id).cloned(),
                    )
                })
                .collect(),
        })
    }
    fn restore(self, s: &mut EditSnapshot, remove: usize) {
        if let Some(rule) = self.headers {
            s.header_footer = rule;
        }
        for p in s.pages.drain(self.start..self.start + remove) {
            s.clone_sources.remove(&p.id);
            s.changes.remove(&p.id);
        }
        let rows = self.slots.into_iter().map(|(slot, source, changes)| {
            if let Some(src) = source {
                s.clone_sources.insert(slot.id, src);
            }
            if let Some(c) = changes {
                s.changes.insert(slot.id, c);
            }
            slot
        });
        s.pages.splice(self.start..self.start, rows);
    }
}
fn affected(old: &[PageSlot], new: &[PageSlot]) -> (usize, usize, usize) {
    let start = old.iter().zip(new).take_while(|(x, y)| x == y).count();
    let tail = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    (start, old.len() - tail, new.len() - tail)
}

pub struct PdfEditSession {
    pub original: Arc<DocumentMetadata>,
    pub snapshot: Arc<EditSnapshot>,
    pub revision: u64,
    history: UndoRedoStack<Change>,
    turns: HashMap<TabId, Rotation>,
    active: Option<Active>,
    add: bool,
    hover: Option<(TabId, PageId, usize)>,
    cursor: CursorHint,
    probe: Option<PdfEditProbe>,
    probing: Option<(PageId, gpui::Task<()>)>,
    error: Option<String>,
    saving: bool,
    exporting: Option<Arc<AtomicBool>>,

    options: PdfExportOptions,
    page_range: String,
    /// 原件成员只用于决定哪些底图必须去旧字，不随本轮范围收缩而缩小。
    source_rule: Option<Arc<HeaderFooterSpec>>,
    scanning: Option<gpui::Task<()>>,
    scan_error: Option<String>,
}
impl PdfEditSession {
    /// 导入页可在原页、克隆源、撤销与重做两边出现。仅迁移引用，不使编辑历史变脏。
    pub(crate) fn rename_source(&mut self, key: &Path, new: &Path) {
        if file_key(&self.original.path) == key {
            Arc::make_mut(&mut self.original).path = new.into();
        }
        let update = |src: &mut PageSource| {
            if let PageSource::ImportedPdf { path, .. } | PageSource::ImportedImage { path, .. } =
                src
                && file_key(path) == key
            {
                *path = new.into();
            }
        };
        let s = Arc::make_mut(&mut self.snapshot);
        for slot in &mut s.pages {
            update(&mut slot.source);
        }
        for src in s.clone_sources.values_mut() {
            update(src);
        }
        for edit in self.history.edits_mut() {
            for change in [&mut edit.before, &mut edit.after] {
                if let Change::Pages(span) = change {
                    for (slot, source, _) in &mut span.slots {
                        update(&mut slot.source);
                        if let Some(src) = source {
                            update(src);
                        }
                    }
                }
            }
        }
    }

    fn new(
        meta: Arc<DocumentMetadata>,
        stamp: storage::Version,
        notes: &annotations::Notes,
    ) -> Self {
        let mut s = EditSnapshot::new(&meta, stamp);
        s.original_layer = notes.layer(&meta.path).unwrap_or_default();
        s.marks = notes.original(&meta).to_vec();
        s.original_layer
            .pages
            .extend(s.marks.iter().map(|m| m.annotation.page));
        Self {
            original: meta,
            snapshot: Arc::new(s),
            revision: revision(),
            history: Default::default(),
            turns: Default::default(),
            active: None,
            add: false,
            hover: None,
            cursor: CursorHint::Default,
            probe: None,
            probing: None,
            error: None,
            saving: false,
            exporting: None,
            options: PdfExportOptions::new(PdfExportFormat::Pdf, PathBuf::new()),
            page_range: String::new(),
            source_rule: None,
            scanning: None,
            scan_error: None,
        }
    }
    pub fn dirty(&self) -> bool {
        self.history.can_undo() || self.active.as_ref().is_some_and(Active::changed)
    }
    pub fn busy(&self) -> bool {
        self.saving || self.exporting.is_some()
    }
    fn can_history(&self, redo: bool) -> bool {
        if self.active.as_ref().is_some_and(|a| a.can_undo(redo)) {
            return true;
        }
        if redo {
            !self.active.as_ref().is_some_and(Active::changed) && self.history.can_redo()
        } else {
            self.history.can_undo()
        }
    }
    fn can_page(&self, action: Action, page: usize) -> bool {
        match action {
            Action::Remove => self.snapshot.pages.len() > 1,
            Action::Move(-1) => page > 0,
            Action::Move(_) => page + 1 < self.snapshot.pages.len(),
            _ => true,
        }
    }
    fn touch(&mut self) {
        self.revision = revision();
        self.error = None
    }
    fn page(&self, id: PageId) -> Option<usize> {
        self.snapshot.pages.iter().position(|p| p.id == id)
    }
    /// 拆分时冻结的是每张纸在原书中的编号，不是位置永久绑定的数字。
    /// 一旦改动页序，转回动态展开；撤销回原页序时共享原表，无须把整张编号表放进 Move 历史。
    fn reconcile_numbers(&mut self) {
        let Some(source) = self.source_rule.as_ref().filter(|r| !r.fixed.is_empty()) else {
            return;
        };
        let Some(r) = self.snapshot.header_footer.rule() else {
            return;
        };
        let keep = r.start == source.start
            && r.skip_first == source.skip_first
            && r.ranges == source.ranges
            && self.snapshot.pages.len() == self.original.pages.len()
            && self
                .snapshot
                .pages
                .iter()
                .enumerate()
                .all(|(i, p)| matches!(p.source,PageSource::Original{index} if index==i));
        if keep == r.fixed.is_empty()
            && let HeaderFooter::Set(rule) = &mut Arc::make_mut(&mut self.snapshot).header_footer
        {
            Arc::make_mut(rule).fixed = if keep {
                source.fixed.clone()
            } else {
                Default::default()
            };
        }
    }
    fn mask_header(&self, slot: &PageSlot) -> bool {
        match self.snapshot.source(slot) {
            Ok(PageSource::Original { index }) => self
                .source_rule
                .as_ref()
                .is_some_and(|r| r.number(*index, self.original.pages.len()).is_some()),
            Ok(PageSource::ImportedPdf { .. }) => self.snapshot.header_footer != HeaderFooter::Keep,
            _ => false,
        }
    }
    // 预览只需要一个物理源。复制页也可直接使用已冻结的来源，不构造整书副本。
    fn single(&self, page: usize) -> EditSnapshot {
        let s = &self.snapshot;
        let mut slot = s.pages[page].clone();
        slot.source = s.source(&slot).expect("页来源在插入时冻结").clone();
        let mut layer = asakoview_core::annotation::NativeLayer {
            key: s.original_layer.key.clone(),
            pages: Default::default(),
            dirty: false,
        };
        if let PageSource::Original { index } = slot.source
            && s.original_layer.pages.contains(&index)
        {
            layer.pages.insert(index);
        }
        let id = slot.id;
        EditSnapshot {
            // 临时底图只移除既有受管字。新文字按完整页序在 GPUI 可见层绘制，绝不把它烘成 1/1。
            header_footer: if self.mask_header(&s.pages[page]) {
                HeaderFooter::Clear
            } else {
                HeaderFooter::Keep
            },
            document: s.document,
            source_stamp: s.source_stamp,
            pages: vec![slot],
            changes: s
                .changes
                .get(&id)
                .map(|c| (id, c.clone()))
                .into_iter()
                .collect(),
            clone_sources: Default::default(),
            original_layer: layer,
            marks: vec![],
        }
    }
    /// 原页重排后仍可走已有的优先级队列和瓦片渲染。只有有内容差异的页交给 A3。
    pub fn render(
        &self,
        engine: &PdfEngine,
        key: &mut RasterKey,
        priority: Priority,
        generation: ViewportGen,
        ticket: PaintTicket,
    ) -> Option<Reply<Raster>> {
        let slot = self.snapshot.pages.get(key.page)?;
        if !self.mask_header(slot)
            && slot.turn == Rotation::R0
            && !self.snapshot.changes.contains_key(&slot.id)
            && let Ok(PageSource::Original { index }) = self.snapshot.source(slot)
        {
            key.page = *index;
            return None;
        }
        let region = key.layer.region(slot.size())?;
        Some(engine.preview_tracked(
            Arc::new(self.single(key.page)),
            slot.id,
            region,
            priority,
            generation,
            ticket,
        ))
    }
}
/// 发现是会话任务，不绑定发起窗口。文档关闭时 task 随会话销毁，worker 下一页停止。
fn discover_headers(book: DocumentId, cx: &mut App) {
    let stamp = session(cx, book).snapshot.source_stamp;
    let rx = app(cx).engine.as_ref().unwrap().headers(book, stamp);
    let task = cx.spawn(async move |cx| {
        let result = rx.recv().await.map_err(anyhow::Error::from).and_then(|r| r);
        cx.update(|cx| {
            let Some(e) = state(cx).notes.edits.get_mut(&book) else {
                return;
            };
            if e.snapshot.source_stamp != stamp {
                return;
            }
            e.scanning = None;
            match result {
                Ok(Some(rule)) => {
                    let rule = Arc::new(rule);
                    e.source_rule = Some(rule.clone());
                    Arc::make_mut(&mut e.snapshot).header_footer = HeaderFooter::Set(rule);
                    // 后台扫描可能落后于已经发生的页序编辑。
                    e.reconcile_numbers();
                    invalidate(book, 0..usize::MAX, cx);
                }
                Ok(None) => {}
                Err(err) => {
                    e.scan_error = Some(
                        match err.to_string().as_str() {
                            "存在多套页眉和页脚规则，不能自动合并" => {
                                tr("存在多套页眉和页脚规则，不能自动合并")
                            }
                            _ => tr("无法读取页眉和页脚规则"),
                        }
                        .into(),
                    );
                    e.error = e.scan_error.clone();
                }
            }
            cx.refresh_windows();
        });
    });
    session_mut(cx, book).scanning = Some(task);
}
fn session(cx: &App, book: DocumentId) -> &PdfEditSession {
    &app(cx).notes.edits[&book]
}
fn session_mut(cx: &mut App, book: DocumentId) -> &mut PdfEditSession {
    state(cx).notes.edits.get_mut(&book).unwrap()
}

fn invalidate(book: DocumentId, range: std::ops::Range<usize>, cx: &mut App) {
    let a = state(cx);
    for s in a
        .sessions
        .values_mut()
        .filter_map(TabEntry::pdf_mut)
        .filter(|s| s.meta.id == book)
    {
        s.invalidate_content();
        s.base_edges.retain(|i, _| !range.contains(i));
    }
    let old = a
        .cache
        .lru
        .remove_where(|k| k.0.document == book && range.contains(&k.0.page));
    a.cache.dirty = true;
    release(old, None, cx);
    cx.refresh_windows();
}
/// 页表是唯一的真相。按原页号一次建立目录投影，按 PageId 保持其他视图的阅读锚点。
fn project(
    book: DocumentId,
    old: &EditSnapshot,
    focus: Option<(TabId, usize)>,
    exit: bool,
    cx: &mut App,
) {
    if !exit {
        session_mut(cx, book).reconcile_numbers();
    }
    let a = state(cx);
    let e = &a.notes.edits[&book];
    let pages = &e.snapshot.pages;
    let by_id: HashMap<_, _> = pages.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
    let mut meta = (*e.original).clone();
    if !exit {
        meta.pages = pages.iter().map(PageSlot::size).collect();
        for item in &mut meta.outline {
            item.page = item
                .page
                .and_then(|p| by_id.get(&PageId(p as u64 + 1)).copied());
        }
    }
    let meta = Arc::new(meta);
    for (&id, t) in &mut a.sessions {
        let Some(s) = t.pdf_mut().filter(|s| s.meta.id == book) else {
            continue;
        };
        s.freeze();
        let from = s.current();
        let mut anchor = Bookmark::capture(&s.meta.path, from, &s.layout, &s.view);
        let mapped = old.pages.get(from).and_then(|p| {
            if exit {
                match old.source(p).ok()? {
                    PageSource::Original { index } => Some(*index),
                    _ => None,
                }
            } else {
                by_id.get(&p.id).copied()
            }
        });
        let target = focus
            .filter(|(i, _)| *i == id)
            .map(|(_, p)| p)
            .or(mapped)
            .unwrap_or(from)
            .min(meta.pages.len() - 1);
        anchor.rotation = if exit {
            e.turns.get(&id).copied().unwrap_or_default()
        } else {
            Rotation::R0
        };
        anchor.page = target;
        s.meta = meta.clone();
        s.layout = ContinuousLayout::new(
            &meta.pages,
            a.config.prefs(a.routing.scope(s.owner)).page_gap,
        );
        s.layout.arrange(s.spread.mode, s.spread.order);
        s.layout.set_cover_page(s.spread.cover);
        s.layout_revision += 1;
        s.paged = s.paged.map(|_| target);
        s.destination = Some(target);
        anchor.restore(&mut s.layout, &mut s.view);
        if mapped != Some(target) {
            s.jump(target)
        } else {
            s.constrain()
        }
        s.thumb_range = 0..0;
        s.rail_range = 0..0;
        s.selection.clear();

        s.source = Default::default();
        s.search = Default::default();
        s.find = None;
        s.search_generation += 1;
        s.ruler = Default::default();
    }
    a.notes.revision += 1;
    let (start, _, end) = affected(&old.pages, pages);
    let changed = if exit || e.snapshot.header_footer != HeaderFooter::Keep {
        0..usize::MAX
    } else if pages.len() == old.pages.len() {
        start..end
    } else {
        start..usize::MAX
    };
    invalidate(book, changed, cx);
}
pub(crate) fn prepare_output(book: DocumentId, cx: &mut App) -> bool {
    let e = session(cx, book);
    if e.scanning.is_some() || e.busy() || e.active.as_ref().is_some_and(Active::composing) {
        return false;
    }
    accept(book, false, cx);
    true
}
fn accept(book: DocumentId, delete: bool, cx: &mut App) {
    let Some(active) = session_mut(cx, book).active.take() else {
        return;
    };
    session_mut(cx, book).cursor = CursorHint::Default;
    if !delete && !active.changed() {
        return;
    }
    let id = active.item.bx.page_id;
    // 草稿按文档共享，提交时最初编辑它的标签可能已经关闭。用 PDF 点作测量单位，
    // 使同一段文字从不同缩放比例的标签保存时得到同一份布局。
    let text = gpui::WindowTextSystem::new(cx.text_system().clone());
    let e = session_mut(cx, book);
    let before = e.snapshot.changes.get(&id).cloned();
    let page = e.page(id).unwrap();
    let snapshot = Arc::make_mut(&mut e.snapshot);
    let rect = active.layout(snapshot.pages[page].base_size, 1., &text).0;
    active.apply(snapshot, delete, rect);
    let after = snapshot.changes.get(&id).cloned();
    e.history.record(Edit {
        before: Change::Text(id, before),
        after: Change::Text(id, after),
    });
    e.touch();
    invalidate(book, page..page + 1, cx);
}
impl WorkspaceWindow {
    /// 只保护真正接收文字的编辑框，不妨碍在 PDF 页面上使用自定义单键。
    pub(crate) fn pdf_input_active(&self, cx: &App) -> bool {
        self.editing_pdf(cx)
            .and_then(|book| session(cx, book).active.as_ref())
            .is_some_and(|a| Some(a.owner) == self.nav.reading())
    }
    pub fn editing_pdf(&self, cx: &App) -> Option<DocumentId> {
        let s = app(cx).sessions.get(&self.nav.reading()?)?.pdf()?;
        (!s.source.active && app(cx).notes.edits.contains_key(&s.meta.id)).then_some(s.meta.id)
    }
    pub fn start_pdf_edit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else { return };
        if !self.supports(Cmd::PdfEdit, cx) || self.editing_pdf(cx).is_some() {
            return;
        }
        use asakoview_pdf::Restriction::*;
        let Some(engine) = &app(cx).engine else {
            return;
        };
        match engine.check_edit(doc(cx, id).meta.id) {
            Ok(None) => {}
            Ok(Some(reason)) => {
                return self.notify(
                    match reason {
                        Encrypted => tr("不能编辑加密 PDF"),
                        ReadOnly => tr("文档禁止修改"),
                        Signed => tr("不能修改已签名文档"),
                    },
                    cx,
                );
            }
            Err(err) => return self.notify(save::failure(&err), cx),
        }
        let meta = doc(cx, id).meta.clone();
        let book = meta.id;
        let a = app(cx);
        if a.notes.saving.contains(&meta.path)
            || a.notes.error.is_some()
            || a.notes.edits.values().any(|e| e.original.path == meta.path)
        {
            return self.notify(
                a.notes
                    .error
                    .clone()
                    .unwrap_or_else(|| tr("请先完成 PDF 编辑").into()),
                cx,
            );
        }
        if let Some((&tab, _)) = a.sessions.iter().find(|(_, t)| {
            t.pdf()
                .is_some_and(|s| s.meta.path == meta.path && s.note_draft.is_some())
        }) {
            if self.nav.tabs.contains(&tab) {
                self.activate(tab, w, cx)
            }
            return self.notify(tr("请先完成备注输入"), cx);
        }
        let stamp = match storage::version(&meta.path) {
            Ok(Some(stamp)) => stamp,
            _ => return self.notify(tr("文件不存在或无法读取"), cx),
        };
        let mut e = PdfEditSession::new(meta, stamp, &a.notes);
        for (&i, t) in &a.sessions {
            if let Some(s) = t.pdf().filter(|s| s.meta.id == book) {
                e.turns.insert(i, s.layout.rotation(0));
            }
        }
        let old = e.snapshot.clone();
        font_index::load(cx);
        self.clean = false;
        self.frame.bare = false;
        self.pen = false;
        self.hand = false;
        if prefs(cx).paper_preset != PaperChoice::Original {
            self.notify(tr("编辑 PDF 时暂用原色"), cx);
        }
        state(cx).notes.edits.insert(book, e);
        discover_headers(book, cx);
        project(book, &old, None, false, cx);
        self.modal = Modal::None;
        self.list_page = None;
        w.focus(&self.focus, cx);
        cx.notify();
    }
    pub fn finish_pdf_edit(&mut self, book: DocumentId, w: &mut Window, cx: &mut Context<Self>) {
        if !app(cx).notes.edits.contains_key(&book) {
            return;
        }
        let old = session(cx, book).snapshot.clone();
        project(book, &old, None, true, cx);
        state(cx).notes.edits.remove(&book);
        self.list_page = None;
        self.modal = Modal::None;
        w.focus(&self.focus, cx);
        cx.refresh_windows();
    }
    fn history_pdf(&mut self, book: DocumentId, redo: bool, cx: &mut Context<Self>) {
        let e = session_mut(cx, book);
        if let Some(a) = &mut e.active
            && a.undo(redo)
        {
            input::preview(book, cx);
            return;
        }
        if e.active.is_some() {
            accept(book, false, cx);
        }
        let e = session_mut(cx, book);
        let Some(change) = (if redo {
            e.history.redo()
        } else {
            e.history.undo()
        }) else {
            return;
        };
        e.touch();
        match change.after {
            Change::HeaderFooter(mode) => {
                Arc::make_mut(&mut e.snapshot).header_footer = mode;
                invalidate(book, 0..usize::MAX, cx);
            }
            Change::Text(id, changes) => {
                let page = e.page(id).unwrap();
                let s = Arc::make_mut(&mut e.snapshot);
                if let Some(c) = changes {
                    s.changes.insert(id, c);
                } else {
                    s.changes.remove(&id);
                }
                invalidate(book, page..page + 1, cx);
                if let Some(i) = self.nav.reading()
                    && !doc(cx, i).pages(&doc(cx, i).view).contains(&page)
                {
                    edit(cx, i).jump(page);
                }
            }
            Change::Move {
                page_id,
                index,
                focus_id,
            } => {
                let old = e.snapshot.clone();
                let mut s = (*old).clone();
                let from = e.page(page_id).expect("回放已验证的移动");
                s.move_to_gap(from, index + usize::from(index > from))
                    .expect("回放有效间隙");
                s.remap_marks(app(cx).notes.original(&session(cx, book).original))
                    .expect("回放有效页表");
                let target = s.pages.iter().position(|p| p.id == focus_id).unwrap();
                session_mut(cx, book).snapshot = Arc::new(s);
                project(
                    book,
                    &old,
                    self.nav.reading().map(|id| (id, target)),
                    false,
                    cx,
                );
            }
            Change::Pages(span) => {
                let Change::Pages(previous) = change.before else {
                    unreachable!()
                };
                let target = span.focus;
                let old = e.snapshot.clone();
                let mut s = (*old).clone();
                span.restore(&mut s, previous.slots.len());
                s.remap_marks(app(cx).notes.original(&session(cx, book).original))
                    .expect("只回放已验证的页表");
                session_mut(cx, book).snapshot = Arc::new(s);
                project(
                    book,
                    &old,
                    self.nav.reading().map(|id| (id, target)),
                    false,
                    cx,
                );
                self.list_page = None;
            }
        }
    }
    pub(crate) fn can_drag_page(&self, book: DocumentId, cx: &App) -> bool {
        self.editing_pdf(cx) == Some(book)
            && self.modal == Modal::None
            && self.closing.is_none()
            && !app(cx).blocked()
            && !session(cx, book).busy()
            && !session(cx, book)
                .active
                .as_ref()
                .is_some_and(Active::composing)
    }
    /// 先排除 no-op 才接受活动框。拖拽期间不碰快照，松手后只投影一次。
    pub(crate) fn move_pdf_gap(
        &mut self,
        book: DocumentId,
        page_id: PageId,
        gap: usize,
        cx: &mut Context<Self>,
    ) {
        if !self.can_drag_page(book, cx) {
            return;
        }
        let tab = self.nav.reading().unwrap();
        let e = session(cx, book);
        let Some(from) = e.page(page_id) else { return };
        if gap == from || gap == from + 1 || gap > e.snapshot.pages.len() {
            return;
        }
        let focus_id = e.snapshot.pages[doc(cx, tab).current()].id;
        accept(book, false, cx);
        let old = session(cx, book).snapshot.clone();
        let mut next = (*old).clone();
        let Some(index) = next.move_to_gap(from, gap) else {
            return;
        };
        if let Err(err) = next.remap_marks(app(cx).notes.original(&session(cx, book).original)) {
            return self.notify(err.to_string(), cx);
        }
        let e = session_mut(cx, book);
        e.snapshot = Arc::new(next);
        e.history.record(Edit {
            before: Change::Move {
                page_id,
                index: from,
                focus_id,
            },
            after: Change::Move {
                page_id,
                index,
                focus_id: page_id,
            },
        });
        e.touch();
        project(book, &old, Some((tab, index)), false, cx);
    }
    fn pages_pdf(
        &mut self,
        book: DocumentId,
        action: Action,
        insert: Vec<PageSlot>,
        imported: Option<HeaderFooterSpec>,
        cx: &mut Context<Self>,
    ) {
        let id = self.nav.reading().unwrap();
        let page = doc(cx, id).current();
        if let Action::Move(step) = action {
            let page_id = session(cx, book).snapshot.pages[page].id;
            return self.move_pdf_gap(
                book,
                page_id,
                if step < 0 {
                    page.saturating_sub(1)
                } else {
                    page + 2
                },
                cx,
            );
        }
        accept(book, false, cx);
        let old = session(cx, book).snapshot.clone();
        let mut s = (*old).clone();
        let next = PageId(revision() + (1 << 40));
        let mut target = page;
        use Action::*;
        match action {
            Blank(kind) => {
                let slot = if kind == 0 {
                    PageSlot::blank(next, s.pages[page].size())
                } else {
                    PageSlot::a4(next, kind == 2)
                };
                target += 1;
                s.pages.insert(target, slot);
            }
            Import(_) => {
                if insert.is_empty() {
                    return;
                }
                target += 1;
                // 空白文档规则可接纳一套外部规则，成员范围平移到插入位置，编号按本书重算。
                // 已有规则的冲突在文件选择回调中由用户确认；整笔导入只落一个可逆历史节点。
                if let Some(mut rule) = imported
                    && s.header_footer == HeaderFooter::Keep
                {
                    let n = insert.len();
                    let mut ranges = vec![];
                    for i in 0..n {
                        if rule.number(i, n).is_some() {
                            push_member(&mut ranges, target + i)
                        }
                    }
                    rule.ranges = ranges;
                    rule.skip_first = false;
                    rule.fixed = Default::default();
                    s.header_footer = HeaderFooter::Set(Arc::new(rule));
                }
                s.pages.splice(target..target, insert);
            }
            Duplicate => {
                if let Err(err) = s.duplicate(page, next) {
                    return self.notify(err.to_string(), cx);
                }
                target += 1;
            }
            Turn => {
                let slot = &mut s.pages[page];
                use Rotation::*;
                slot.turn = match slot.turn {
                    R0 => R90,
                    R90 => R180,
                    R180 => R270,
                    R270 => R0,
                };
            }
            Remove if s.pages.len() > 1 => {
                let p = s.pages.remove(page);
                s.changes.remove(&p.id);
                s.clone_sources.remove(&p.id);
                target = page.min(s.pages.len() - 1);
            }
            _ => return,
        }
        if let Err(err) = s.remap_marks(app(cx).notes.original(&session(cx, book).original)) {
            return self.notify(err.to_string(), cx);
        }
        let e = session_mut(cx, book);
        e.snapshot = Arc::new(s);
        let (start, end, new_end) = affected(&old.pages, &e.snapshot.pages);
        let with_headers = old.header_footer != e.snapshot.header_footer;
        e.history.record(Edit {
            before: Span::capture(&old, start, end, page, with_headers),
            after: Span::capture(&e.snapshot, start, new_end, target, with_headers),
        });
        e.touch();
        self.list_page = None;
        project(book, &old, Some((id, target)), false, cx);
    }
}

#[test]
fn split_numbers_thaw_on_move_and_restore_on_undo() {
    // 模拟第 9、3 页乱序拆成两张，普通旋转不改变页码，换页后必须按两页新书展开。
    let mut meta = test_session().meta;
    Arc::make_mut(&mut meta).pages.truncate(2);
    let mut e = PdfEditSession::new(meta, (0, std::time::UNIX_EPOCH), &Default::default());
    let mut rule = HeaderFooterSpec::default();
    rule.slots[4] = "{page}/{pages}".into();
    let mode = HeaderFooter::Set(Arc::new(rule)).selection(10, &[8, 2], false);
    let HeaderFooter::Set(source) = mode else {
        panic!("应有两页编号")
    };
    e.source_rule = Some(source.clone());
    let s = Arc::make_mut(&mut e.snapshot);
    s.header_footer = HeaderFooter::Set(source.clone());
    s.pages[0].turn = Rotation::R90;
    e.reconcile_numbers();
    let first = |e: &PdfEditSession| {
        e.snapshot
            .header_footer
            .rule()
            .unwrap()
            .number(0, 2)
            .unwrap()
    };
    assert_eq!(first(&e).page, 9);
    assert_eq!(Arc::make_mut(&mut e.snapshot).move_to_gap(0, 2), Some(1));
    e.reconcile_numbers();
    assert_eq!(
        first(&e),
        HeaderNumber {
            page: 1,
            pages: 2,
            count: 2
        }
    );
    assert_eq!(Arc::make_mut(&mut e.snapshot).move_to_gap(1, 0), Some(0));
    e.reconcile_numbers();
    assert_eq!(
        first(&e),
        HeaderNumber {
            page: 9,
            pages: 10,
            count: 10
        }
    );
    assert!(Arc::ptr_eq(
        &source.fixed,
        &e.snapshot.header_footer.rule().unwrap().fixed
    ));
}
