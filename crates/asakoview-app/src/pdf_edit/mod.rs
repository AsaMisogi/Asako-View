//! PDF 编辑只在点击「编辑」后分配，按后端 DocumentId 共享。原稿、投影和当前
//! 输入框分三层：按键不复制页表，笔记与书签只在收到提交凭据后才改变基线。
use super::*;
use asakoview_core::{
    annotation::{Edit, UndoRedoStack},
    pdf_edit::*,
};
use gpui::{Entity, FocusHandle, MouseDownEvent};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
mod input;
pub use bar::{KeyOutcome, Menu};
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
    Text(PageId, Option<PageChanges>),
    // 一次旋转只保留一行，一次交换只保留两行。大书的历史不会按总页数倍增。
    Pages(Span),
}
#[derive(Clone, PartialEq)]
struct Span {
    start: usize,
    focus: usize,
    slots: Vec<(PageSlot, Option<PageSource>, Option<PageChanges>)>,
}
impl Span {
    fn capture(s: &EditSnapshot, start: usize, end: usize, focus: usize) -> Change {
        Change::Pages(Self {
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
    pub fn render(&self, engine: &PdfEngine, key: &mut RasterKey) -> Option<Reply<Raster>> {
        let slot = self.snapshot.pages.get(key.page)?;
        if slot.turn == Rotation::R0
            && !self.snapshot.changes.contains_key(&slot.id)
            && let Ok(PageSource::Original { index }) = self.snapshot.source(slot)
        {
            key.page = *index;
            return None;
        }
        let region = key.layer.region(slot.size())?;
        Some(engine.preview_page(Arc::new(self.single(key.page)), slot.id, region))
    }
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
    let changed = if exit {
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
    if e.busy() || e.active.as_ref().is_some_and(Active::composing) {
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
    fn pages_pdf(
        &mut self,
        book: DocumentId,
        action: Action,
        insert: Vec<PageSlot>,
        cx: &mut Context<Self>,
    ) {
        let id = self.nav.reading().unwrap();
        let page = doc(cx, id).current();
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
            Move(step) => {
                target = page.saturating_add_signed(step).min(s.pages.len() - 1);
                if target == page {
                    return;
                }
                s.pages.swap(page, target);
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
        e.history.record(Edit {
            before: Span::capture(&old, start, end, page),
            after: Span::capture(&e.snapshot, start, new_end, target),
        });
        e.touch();
        self.list_page = None;
        project(book, &old, Some((id, target)), false, cx);
    }
}
