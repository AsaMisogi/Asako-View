//! 一份 SharedFile 只有一套已提交标注和历史；选区、命中框和草稿属于各自标签。
use super::*;
use asakoview_core::flow::{Book, Index, Kind, Mark};
use std::{
    cell::RefCell,
    time::{SystemTime, UNIX_EPOCH},
};
mod paint;
mod ui;
mod writer;
pub use writer::{Failure, Writer};

pub fn source(path: &Path) -> anyhow::Result<(u64, u64)> {
    let meta = path.metadata()?;
    Ok((
        meta.len(),
        meta.modified()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64,
    ))
}
type Change = (Option<Mark>, Option<Mark>);
pub struct Layer {
    pub book: Arc<Book>,
    // 重定位只改内存锚点，首次真正写入仍须以磁盘原始坐标作三方比较。
    baseline: Option<Arc<Book>>,
    pub index: Index,
    pub error: Option<String>,
    undo: Vec<Change>,
    redo: Vec<Change>,
    generation: u64,
}
fn generation() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
impl Layer {
    pub fn load(root: &Path, file: &TextFile, source: (u64, u64)) -> Box<Self> {
        let mut error = None;
        let mut baseline = None;
        let mut book = Book::empty(&file.key, source);
        match Book::load(root, &file.key) {
            Ok(Some(stored)) => {
                book = stored.clone();
                book.resolve(file.buf.text(), source);
                if book != stored {
                    baseline = Some(Arc::new(stored))
                }
            }
            Ok(None) => {}
            Err(e) => error = Some(trf!("本地标注读取失败，未覆盖原文件：{e}", [e])),
        }
        let index = if book.marks.is_empty() {
            Index::default()
        } else {
            Index::build(&book.marks)
        };
        Box::new(Self {
            book: Arc::new(book),
            baseline,
            index,
            error,
            undo: vec![],
            redo: vec![],
            generation: generation(),
        })
    }
    pub fn rename(&mut self, key: &Path) {
        Arc::make_mut(&mut self.book).file_key = key.into();
        if let Some(base) = &mut self.baseline {
            Arc::make_mut(base).file_key = key.into()
        }
        self.generation = generation();
    }
    fn get(&self, id: u64) -> Option<&Mark> {
        self.book.marks.iter().find(|m| m.id == id)
    }
    fn change(&mut self, action: Operation, writer: &Writer) -> Result<(), String> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        let change = match &action {
            Operation::Undo => self
                .undo
                .last()
                .map(|(a, b)| (b.clone(), a.clone()))
                .ok_or(tr("本次打开后没有可撤销的标注"))?,
            Operation::Redo => self.redo.last().cloned().ok_or(tr("没有可重做的标注"))?,
            Operation::Set(c) => c.clone(),
        };
        let (before, after) = &change;
        if before == after {
            return Ok(());
        }
        let id = before.as_ref().or(after.as_ref()).unwrap().id;
        if self.get(id) != before.as_ref() {
            return Err(tr("另一副本改动了同一条标注，请导出保留当前版本").into());
        }
        let mut next = (*self.book).clone();
        next.marks.retain(|m| m.id != id);
        if let Some(m) = after {
            let i = next
                .marks
                .partition_point(|v| (v.start, v.id) < (m.start, m.id));
            next.marks.insert(i, m.clone());
        }
        let next = Arc::new(next);
        writer.enqueue(
            self.baseline.as_ref().unwrap_or(&self.book).clone(),
            next.clone(),
        )?;
        self.baseline = None;
        self.index = Index::build(&next.marks);
        self.book = next;
        match action {
            Operation::Undo => self.redo.push(self.undo.pop().unwrap()),
            Operation::Redo => self.undo.push(self.redo.pop().unwrap()),
            Operation::Set(_) => {
                self.redo.clear();
                if self.undo.len() >= 256 {
                    self.undo.remove(0);
                }
                self.undo.push(change);
            }
        }
        Ok(())
    }
}
enum Operation {
    Set(Change),
    Undo,
    Redo,
}

#[derive(Default)]
pub struct View {
    pub hits: RefCell<Vec<(Bounds<Pixels>, u64)>>,
    dots: RefCell<Vec<(Pixels, Pixels, gpui::Rgba, u64)>>,
    draft: Option<Box<Draft>>,
    pub flash: Option<(u64, Instant)>,
}
struct Draft {
    original: Option<Mark>,
    mark: Mark,
    composing: bool,
    choices: Vec<u64>,
    anchor: Point<Pixels>,
    generation: u64,
}
impl View {
    pub fn dirty(&self) -> bool {
        self.draft.as_ref().is_some_and(|d| {
            d.composing
                || d.original
                    .as_ref()
                    .map_or(d.mark.note.is_some(), |m| m != &d.mark)
        })
    }
    pub fn at(&self, p: Point<Pixels>) -> Vec<u64> {
        let mut ids = vec![];
        for &(b, id) in self.hits.borrow().iter().rev() {
            if b.contains(&p) && !ids.contains(&id) {
                ids.push(id)
            }
        }
        ids
    }
}
impl TabEntry {
    pub fn flow_annotations(&self) -> bool {
        self.text()
            .is_some_and(|s| s.mode == ViewMode::Reading && s.file.borrow().flow_notes.is_some())
    }
    pub fn flow_dirty(&self) -> bool {
        self.text().is_some_and(|s| s.marks.dirty())
    }
}

/// 自定义色板和浮条跨帧存活；标签、书代次、半开区间必须同时吻合。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    id: TabId,
    generation: u64,
    start: usize,
    end: usize,
    edit: Option<u64>,
}
impl Target {
    pub fn capture(id: TabId, cx: &App) -> Option<Self> {
        let s = app(cx).sessions.get(&id)?.text()?;
        let f = s.file.borrow();
        let layer = f.flow_notes.as_ref()?;
        let r = s.flow.range();
        if r.is_empty() || s.flow.marked.is_some() || s.mode != ViewMode::Reading {
            return None;
        }
        Some(Self {
            id,
            generation: layer.generation,
            start: r.start,
            end: r.end,
            edit: None,
        })
    }
    pub fn valid(self, v: &WorkspaceWindow, cx: &App) -> bool {
        if v.nav.reading() != Some(self.id) {
            return false;
        }
        let Some(entry) = app(cx).sessions.get(&self.id) else {
            return false;
        };
        if entry.owner != v.entity_id {
            return false;
        }
        if let Some(key) = self.edit {
            if !entry.text().is_some_and(|s| {
                s.file
                    .borrow()
                    .flow_notes
                    .as_ref()
                    .is_some_and(|l| l.generation == self.generation)
            }) {
                return false;
            }

            return v.modal == Modal::FlowNote(self.id)
                && entry
                    .text()
                    .and_then(|s| s.marks.draft.as_ref())
                    .is_some_and(|d| d.mark.id == key && d.generation == self.generation);
        }
        Self::capture(self.id, cx) == Some(self)
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Add(Target, Kind, u32),
    Custom(Target),
    Edit(u64),
    Locate(u64),
    Delete(u64),
    Save,
    Discard,
    Next,
}
impl AppState {
    pub fn restore_flow(&mut self) {
        let Some(root) = &self.data_dir else { return };
        let mut seen = HashSet::new();
        for s in self.sessions.values_mut().filter_map(TabEntry::text_mut) {
            s.marks = View::default();
            if !seen.insert(std::rc::Rc::as_ptr(&s.file)) {
                continue;
            }
            let mut f = s.file.borrow_mut();
            if let Some(layer) = &f.flow_notes {
                let stamp = (layer.book.source_size, layer.book.modified_ns);
                f.flow_notes = Some(Layer::load(root, &f, stamp));
            }
        }
    }
}
impl WorkspaceWindow {
    pub fn stage_flow(&self, cx: &mut App) {
        if let Modal::FlowNote(id) = self.modal
            && self.nav.reading() == Some(id)
            && self.brush.is_none()
            && let Some(d) = state(cx)
                .sessions
                .get_mut(&id)
                .and_then(TabEntry::text_mut)
                .and_then(|s| s.marks.draft.as_mut())
        {
            d.mark.note = (!self.field.value.is_empty()).then(|| self.field.value.clone());
            d.composing = self.field.is_composing();
        }
    }
    pub fn restore_flow_draft(&mut self, id: TabId, cx: &App) {
        if let Some(s) = tab(cx, id).text()
            && s.marks.dirty()
            && let Some(d) = &s.marks.draft
        {
            self.modal = Modal::FlowNote(id);
            self.field = Default::default();
            self.field.set(d.mark.note.as_deref().unwrap_or(""));
        }
    }
    pub fn open_flow_mark(
        &mut self,
        id: TabId,
        choices: Vec<u64>,
        anchor: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.nav.reading() != Some(id) || app(cx).blocked() {
            return;
        }
        let Some(s) = tab(cx, id).text() else { return };
        if s.marks.dirty() {
            return self.protect_flow(id, w, cx);
        }
        let Some((mark, generation)) = s
            .file
            .borrow()
            .flow_notes
            .as_ref()
            .and_then(|l| Some((l.get(*choices.first()?)?.clone(), l.generation)))
        else {
            return;
        };
        self.edit_flow(
            id,
            Draft {
                original: Some(mark.clone()),
                mark,
                choices,
                composing: false,
                anchor,
                generation,
            },
            w,
            cx,
        );
    }
    fn edit_flow(&mut self, id: TabId, d: Draft, w: &mut Window, cx: &mut Context<Self>) {
        self.blur_search(w, cx);
        self.modal = Modal::FlowNote(id);
        self.field = Default::default();
        self.field.set(d.mark.note.as_deref().unwrap_or(""));
        tab_mut(cx, id).text_mut().unwrap().marks.draft = Some(Box::new(d));
        w.focus(&self.focus, cx);
        w.notify_text_input_changed(&self.focus);
        cx.notify();
    }
    pub fn protect_flow(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        if self.nav.tabs.contains(&id) {
            if self.nav.reading() != Some(id) {
                self.activate(id, w, cx);
            }
            if self.modal != Modal::FlowNote(id) {
                self.restore_flow_draft(id, cx);
            }
        }
        self.notify(tr("请先保存或放弃电子书备注草稿"), cx);
    }
    pub fn flush_flow(&mut self, cx: &mut Context<Self>) -> bool {
        if let Err(e) = app(cx).flow_writer.flush() {
            self.notify(e.to_string(), cx);
            false
        } else {
            true
        }
    }
    pub fn flow_action(&mut self, cmd: Cmd, w: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = self.try_flow_action(cmd, w, cx) {
            self.notify(e, cx)
        }
    }
    fn try_flow_action(
        &mut self,
        cmd: Cmd,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        use Action::*;
        let Some(id) = self.nav.reading() else {
            return Ok(());
        };
        if !tab(cx, id).flow_annotations()
            || tab(cx, id).owner != self.entity_id
            || app(cx).blocked()
        {
            return Ok(());
        }
        let s = tab(cx, id).text().unwrap();
        let file = s.file.clone();
        let dirty = s.marks.dirty();
        if dirty
            && !matches!(
                cmd,
                Cmd::Flow(Save | Discard | Custom(_) | Add(Target { edit: Some(_), .. }, _, _))
            )
        {
            self.protect_flow(id, w, cx);
            return Ok(());
        }
        let operation = match cmd {
            Cmd::Undo(true) => Operation::Redo,
            Cmd::Undo(false) => Operation::Undo,
            Cmd::Flow(action) => match action {
                Custom(target) => {
                    if target.valid(self, cx) {
                        self.open_brush(overlays::brush::Target::Flow(target), w, cx);
                    }
                    return Ok(());
                }
                Add(target, kind, rgb) => {
                    if !target.valid(self, cx) {
                        return Ok(());
                    }
                    if target.edit.is_some() {
                        let s = tab_mut(cx, id).text_mut().unwrap();
                        let d = s.marks.draft.as_mut().unwrap();
                        d.mark.rgb = rgb;
                        if d.original.is_none() {
                            d.mark.kind = Kind::Highlight;
                        }
                        cx.notify();
                        return Ok(());
                    }
                    let uid = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos() as u64;
                    let Some(mark) = Mark::capture(
                        file.borrow().buf.text(),
                        target.start..target.end,
                        uid,
                        kind,
                        rgb,
                    ) else {
                        return Err(tr("请选择正文文字").into());
                    };
                    if kind == Kind::Note {
                        let anchor = s
                            .flow
                            .caret(s.flow.head)
                            .map_or(w.mouse_position(), |b| b.origin);
                        self.edit_flow(
                            id,
                            Draft {
                                original: None,
                                mark,
                                anchor,
                                generation: target.generation,
                                composing: false,
                                choices: vec![],
                            },
                            w,
                            cx,
                        );
                        return Ok(());
                    }
                    Operation::Set((None, Some(mark)))
                }
                Save => {
                    if self.modal == Modal::FlowNote(id) {
                        self.stage_flow(cx)
                    }
                    let s = tab(cx, id).text().unwrap();
                    let Some(d) = &s.marks.draft else {
                        return Ok(());
                    };
                    if d.composing
                        || (d.original.is_none() || d.mark.kind == Kind::Note)
                            && d.mark.note.as_deref().is_none_or(|v| v.trim().is_empty())
                    {
                        return Err(tr("请先完成备注输入").into());
                    }
                    if file.borrow().flow_notes.as_ref().unwrap().generation != d.generation {
                        return Err(tr("文件已更改，请重新打开后再试").into());
                    }
                    Operation::Set((d.original.clone(), Some(d.mark.clone())))
                }
                Discard => {
                    tab_mut(cx, id).text_mut().unwrap().marks.draft = None;
                    self.modal = Modal::None;
                    cx.notify();
                    return Ok(());
                }
                Edit(key) => {
                    self.open_flow_mark(
                        id,
                        vec![key],
                        s.flow.list.viewport_bounds().center(),
                        w,
                        cx,
                    );
                    return Ok(());
                }
                Next => {
                    if let Some(d) = &s.marks.draft
                        && d.choices.len() > 1
                    {
                        let mut choices = d.choices.clone();
                        choices.rotate_left(1);
                        self.open_flow_mark(id, choices, d.anchor, w, cx)
                    }
                    return Ok(());
                }
                Locate(key) => {
                    let f = file.borrow();
                    let Some(mark) = f.flow_notes.as_ref().unwrap().get(key) else {
                        return Ok(());
                    };
                    if mark.detached {
                        return Err(tr("待重新定位").into());
                    }
                    let s = tab_mut(cx, id).text_mut().unwrap();
                    s.flow.brake();
                    s.locate(mark.start);
                    s.flow.reveal = false;
                    s.flow.book_line = None;
                    s.flow.book_seek = Some((mark.start, 0));
                    s.marks.flash = Some((key, Instant::now()));
                    self.modal = Modal::None;
                    cx.notify();
                    return Ok(());
                }
                Delete(key) => {
                    let mark = file
                        .borrow()
                        .flow_notes
                        .as_ref()
                        .unwrap()
                        .get(key)
                        .cloned()
                        .ok_or(tr("标注已被删除"))?;
                    if self.modal == Modal::FlowNote(id)
                        && s.marks
                            .draft
                            .as_ref()
                            .is_some_and(|d| d.original.as_ref() != Some(&mark))
                    {
                        return Err(tr("另一副本改动了同一条标注，请导出保留当前版本").into());
                    }
                    Operation::Set((Some(mark), None))
                }
            },
            _ => return Ok(()),
        };
        Writer::start(cx)?;
        file.borrow_mut()
            .flow_notes
            .as_mut()
            .unwrap()
            .change(operation, &app(cx).flow_writer)?;
        let s = tab_mut(cx, id).text_mut().unwrap();
        s.flow.anchor = s.flow.head;
        s.marks.draft = None;
        self.modal = Modal::None;
        if matches!(cmd, Cmd::Flow(Save)) && self.flush_flow(cx) {
            self.notify(tr("电子书标注已保存到本地"), cx)
        }
        cx.refresh_windows();
        Ok(())
    }
}

#[cfg(all(test, windows))]
thread_local! {static PROBES:RefCell<HashMap<usize,Point<Pixels>>>=RefCell::default();}
#[cfg(all(test, windows))]
pub fn probe(button: gpui::Stateful<Div>, i: usize) -> gpui::Stateful<Div> {
    button.relative().child(
        gpui::canvas(
            |_, _, _| (),
            move |b, _, _, _| {
                PROBES.with_borrow_mut(|p| p.insert(i, b.center()));
            },
        )
        .absolute()
        .inset_0(),
    )
}
#[cfg(all(test, windows))]
pub fn probe_at(i: usize) -> Option<Point<Pixels>> {
    PROBES.with_borrow(|p| p.get(&i).copied())
}
