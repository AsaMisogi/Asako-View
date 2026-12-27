//! 独立的系统输入端点：位置计算用实际排版行，UTF-16 与 UTF-8 的转换
//! 沿用单行框的边界处理，不经过搜索框或正文的撤销栈。
use super::*;
use crate::input::{Field, byte};
use gpui::{ClipboardItem, ElementInputHandler, EntityInputHandler, TextRun, UTF16Selection, fill};
use std::{cell::RefCell, ops::Range};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, PartialEq)]
pub(super) struct Item {
    pub bx: PdfTextBox,
    pub anchor: Option<ObjectAnchor>,
    pub mode: PdfReplaceMode,
    pub safe: bool,
    pub existed: bool,
}
impl Item {
    fn from_box(bx: PdfTextBox, existed: bool) -> Self {
        Self {
            bx,
            anchor: None,
            mode: Default::default(),
            safe: true,
            existed,
        }
    }
    fn line(anchor: ObjectAnchor, safe: bool) -> Self {
        Self {
            bx: PdfTextBox {
                box_id: 0,
                page_id: anchor.page_id,
                rect: anchor.rect,
                style: anchor.style.clone(),
                text: anchor.original.clone(),
            },
            anchor: Some(anchor),
            mode: if safe {
                PdfReplaceMode::AutoSmart
            } else {
                PdfReplaceMode::OverlayCover {
                    fill_rgba: [255; 4],
                }
            },
            safe,
            existed: true,
        }
    }
}
struct Line {
    shape: gpui::ShapedLine,
    start: usize,
    origin: Point<Pixels>,
    height: Pixels,
}
pub(super) struct Active {
    pub item: Item,
    initial: Item,
    field: Field,
    lines: RefCell<Vec<Line>>,
    undo: UndoRedoStack<Item>,
    composition: Option<Item>,
    moving: Option<Item>,
    input: Entity<PdfBoxInput>,
    focus: FocusHandle,
    owner: TabId,
}
impl Active {
    pub fn changed(&self) -> bool {
        self.item != self.initial
            && (!self.item.bx.text.trim().is_empty() || !self.initial.bx.text.is_empty())
    }
    pub fn composing(&self) -> bool {
        self.field.is_composing()
    }
    pub fn update(&mut self, f: impl FnOnce(&mut Item)) {
        let before = self.item.clone();
        f(&mut self.item);
        self.record(before)
    }
    fn record(&mut self, before: Item) {
        self.undo.record(Edit {
            before,
            after: self.item.clone(),
        });
    }
    pub(super) fn can_undo(&self, redo: bool) -> bool {
        if redo {
            self.undo.can_redo()
        } else {
            self.undo.can_undo()
        }
    }
    pub fn undo(&mut self, redo: bool) -> bool {
        let change = if redo {
            self.undo.redo()
        } else {
            self.undo.undo()
        };
        let Some(c) = change else { return false };
        self.item = c.after;
        self.field.set(&self.item.bx.text);
        let n = self.field.value.len();
        self.field.select(n, n);
        true
    }
    fn at(&self, p: Point<Pixels>) -> Option<usize> {
        let rows = self.lines.borrow();
        let l = rows
            .iter()
            .find(|l| p.y < l.origin.y + l.height)
            .or_else(|| rows.last())?;
        let i = l.start + l.shape.closest_index_for_x(p.x - l.origin.x);
        Some(self.field.value.floor_char_boundary(i))
    }
    fn replace(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        marked: bool,
        sel: Option<Range<usize>>,
    ) {
        let text = text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\t', "    ");
        let before = self.composition.take().unwrap_or_else(|| self.item.clone());
        let start = self.field.insert(r, &text);
        self.item.bx.text.clone_from(&self.field.value);
        if marked && !text.is_empty() {
            self.composition = Some(before);
            self.field.marked = Some(start..start + text.len());
            if let Some(r) = sel {
                self.field
                    .select(start + byte(&text, r.start), start + byte(&text, r.end));
            }
        } else {
            self.record(before)
        }
    }
    // 先从同页差量中剔除该对象上一次的修改，再按 BoxID 或源锚点写回一次。
    pub fn apply(&self, s: &mut EditSnapshot, delete: bool) {
        let Item {
            bx,
            anchor,
            mode,
            safe,
            existed,
        } = &self.item;
        let remove = delete || bx.text.trim().is_empty();
        let c = s.changes.entry(bx.page_id).or_default();
        if let Some(a) = anchor {
            c.replacements.retain(|r| &r.anchor != a);
            if !remove {
                c.replacements.push(PdfTextReplace {
                    anchor: a.clone(),
                    text: bx.text.clone(),
                    style: bx.style.clone(),
                    mode: *mode,
                });
            } else if *safe && *mode == PdfReplaceMode::AutoSmart {
                c.deletions.push(a.clone());
            }
        } else {
            c.boxes.retain(|b| b.box_id != bx.box_id);
            if remove {
                if *existed {
                    c.deleted_boxes.push(bx.box_id);
                }
            } else {
                let mut b = bx.clone();
                b.rect.height = b
                    .rect
                    .height
                    .max(b.style.size_pt as f64 * 1.25 * b.text.split('\n').count() as f64);
                c.boxes.push(b);
            }
        }
        if *c == PageChanges::default() {
            s.changes.remove(&bx.page_id);
        }
    }
}
pub(super) fn preview(book: DocumentId, cx: &mut App) {
    clear_live(book, cx);
    let e = session_mut(cx, book);
    e.touch();
    let serial = e.revision;
    let a = e.active.as_ref().unwrap();
    let draw = a.changed() && !a.composing() && !a.item.bx.text.trim().is_empty();
    cx.refresh_windows();
    if !draw {
        return;
    }
    // 替换 Task 会关闭旧 Receiver，PDFium 在出队前就能跳过过期请求。
    let task = cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(120))
            .await;
        let Some(rx) = cx.update(|cx| {
            let e = app(cx)
                .notes
                .edits
                .get(&book)
                .filter(|e| e.revision == serial)?;
            let a = e.active.as_ref()?;
            let id = a.item.bx.page_id;
            let mut s = e.single(e.page(id)?);
            a.apply(&mut s, false);
            let metrics = s.pages[0].size();
            let owner = app(cx).sessions.get(&a.owner)?.pdf()?;
            let z = owner.view.zoom() * owner.dimensions.2;
            let scale = z.max(1.).min(2304. / metrics.width.max(metrics.height));
            let r = Region {
                scale,
                x: 0,
                y: 0,
                width: (metrics.width * scale).ceil() as u32,
                height: (metrics.height * scale).ceil() as u32,
            };
            Some(app(cx).engine.as_ref()?.preview_page(Arc::new(s), id, r))
        }) else {
            return;
        };
        let result = cx
            .background_spawn(async move { app_state::convert(rx.recv().await??, false) })
            .await;
        cx.update(|cx| {
            let Some(e) = state(cx)
                .notes
                .edits
                .get_mut(&book)
                .filter(|e| e.revision == serial)
            else {
                return;
            };
            match result {
                Ok(image) => e.preview = Some(image),
                Err(err) => e.error = Some(save::failure(&err)),
            }
            cx.refresh_windows()
        });
    });
    session_mut(cx, book).timer = Some(task);
}
pub(super) struct PdfBoxInput {
    owner: gpui::WeakEntity<WorkspaceWindow>,
    book: DocumentId,
    focus: FocusHandle,
}
impl PdfBoxInput {
    fn get<'a>(&self, cx: &'a Context<Self>) -> Option<&'a Active> {
        app(cx)
            .notes
            .edits
            .get(&self.book)?
            .active
            .as_ref()
            .filter(|a| a.input.entity_id() == cx.entity_id())
    }
    fn edit<'a>(&self, cx: &'a mut Context<Self>) -> Option<&'a mut Active> {
        let id = cx.entity_id();
        if app(cx).blocked() {
            return None;
        }
        state(cx)
            .notes
            .edits
            .get_mut(&self.book)
            .filter(|e| !e.busy())?
            .active
            .as_mut()
            .filter(|a| a.input.entity_id() == id)
    }
    fn changed(&self, w: &mut Window, cx: &mut Context<Self>) {
        preview(self.book, cx);
        w.notify_text_input_changed(&self.focus);
    }
}
impl EntityInputHandler for PdfBoxInput {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let f = &self.get(cx)?.field;
        let r = f.index(r);
        *actual = Some(f.units(r.clone()));
        Some(f.value[r].into())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let f = &self.get(cx)?.field;
        Some(UTF16Selection {
            range: f.units(f.selected.clone()),
            reversed: f.reversed,
        })
    }
    fn set_selected_text_range(&mut self, r: Range<usize>, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(a) = self.edit(cx) {
            let r = a.field.index(r);
            a.field.select(r.start, r.end);
            w.notify_text_selection_changed(&self.focus);
            cx.refresh_windows();
        }
    }
    fn text_length_utf16(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<usize> {
        Some(self.get(cx)?.field.value.encode_utf16().count())
    }
    fn marked_text_range(&self, _: &mut Window, cx: &mut Context<Self>) -> Option<Range<usize>> {
        let f = &self.get(cx)?.field;
        Some(f.units(f.marked.clone()?))
    }
    fn unmark_text(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(a) = self.edit(cx) {
            a.field.marked = None;
            if let Some(before) = a.composition.take() {
                a.record(before);
            }
            self.changed(w, cx);
        }
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        t: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(a) = self.edit(cx) {
            a.replace(r, t, false, None);
            self.changed(w, cx);
        }
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        t: &str,
        sel: Option<Range<usize>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(a) = self.edit(cx) {
            a.replace(r, t, true, sel);
            self.changed(w, cx);
        }
    }
    fn bounds_for_range(
        &mut self,
        r: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let a = self.get(cx)?;
        let i = a.field.index(r).start;
        let lines = a.lines.borrow();
        let l = lines.iter().rev().find(|l| l.start <= i)?;
        Some(Bounds::new(
            l.origin + point(l.shape.x_for_index(i - l.start), px(0.)),
            size(px(1.), l.height),
        ))
    }
    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let a = self.get(cx)?;
        Some(a.field.units(0..a.at(p)?).end)
    }
}
fn contains(r: TextRect, x: f64, y: f64) -> bool {
    x >= r.x - 2. && x <= r.x + r.width + 2. && y >= r.y - 2. && y <= r.y + r.height + 2.
}
fn source(slot: &PageSlot, x: f64, y: f64) -> (f64, f64) {
    let p = slot.base_size;
    match slot.turn {
        Rotation::R0 => (x, y),
        Rotation::R90 => (y, p.height - x),
        Rotation::R180 => (p.width - x, p.height - y),
        Rotation::R270 => (p.width - y, x),
    }
}
fn hit(e: &PdfEditSession, page: usize, x: f64, y: f64) -> Option<Item> {
    let slot = &e.snapshot.pages[page];
    let id = slot.id;
    let probe = e.probe.as_ref().filter(|p| p.page_id == id);
    let changes = e.snapshot.changes.get(&id);
    if !e.add {
        if let Some(c) = changes {
            if let Some(b) = c.boxes.iter().rev().find(|b| contains(b.rect, x, y)) {
                return Some(Item::from_box(
                    b.clone(),
                    probe.is_some_and(|p| p.boxes.iter().any(|v| v.box_id == b.box_id)),
                ));
            }
            if let Some(r) = c
                .replacements
                .iter()
                .rev()
                .find(|r| contains(r.anchor.rect, x, y))
            {
                let mut item = Item::line(
                    r.anchor.clone(),
                    probe.is_some_and(|p| {
                        p.lines.iter().any(|l| l.editable && l.anchor == r.anchor)
                    }),
                );
                item.mode = r.mode;
                item.bx.text.clone_from(&r.text);
                item.bx.style = r.style.clone();
                return Some(item);
            }
        }
        let p = probe?;
        if let Some(b) = p.boxes.iter().find(|b| {
            contains(b.rect, x, y)
                && !changes.is_some_and(|c| {
                    c.deleted_boxes.contains(&b.box_id)
                        || c.boxes.iter().any(|v| v.box_id == b.box_id)
                })
        }) {
            return Some(Item::from_box(b.clone(), true));
        }
        if let Some(l) = p.lines.iter().find(|l| {
            l.anchor.box_id.is_none()
                && contains(l.anchor.rect, x, y)
                && !changes.is_some_and(|c| c.deletions.contains(&l.anchor))
        }) {
            return Some(Item::line(l.anchor.clone(), l.editable));
        }
        if !p.overlay_recommended {
            return None;
        }
    }
    let r = TextRect {
        x,
        y,
        width: (slot.base_size.width - x).clamp(12., 180.),
        height: 18.,
    };
    if !e.add {
        return Some(Item::line(ObjectAnchor::area(id, r), false));
    }
    // BoxID 会写入 PDF，不能直接采用重启后从零计数的 UI 代次。
    let mut box_id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    while probe.is_some_and(|p| p.boxes.iter().any(|b| b.box_id == box_id))
        || changes.is_some_and(|c| c.boxes.iter().any(|b| b.box_id == box_id))
    {
        box_id += 1;
    }
    Some(Item::from_box(
        PdfTextBox {
            box_id,
            page_id: id,
            rect: r,
            text: String::new(),
            style: Default::default(),
        },
        false,
    ))
}
impl WorkspaceWindow {
    pub fn probe_pdf(&self, cx: &mut App) {
        let Some(book) = self.editing_pdf(cx) else {
            return;
        };
        let page = doc(cx, self.nav.reading().unwrap()).current();
        let e = session(cx, book);
        let id = e.snapshot.pages[page].id;
        if e.busy()
            || e.add
            || e.probe.as_ref().is_some_and(|p| p.page_id == id)
            || e.probing.as_ref().is_some_and(|p| p.0 == id)
        {
            return;
        }
        let rx = app(cx)
            .engine
            .as_ref()
            .unwrap()
            .probe_page(Arc::new(e.single(page)), id);
        let task = cx.spawn(async move |cx| {
            let result = rx.recv().await.map_err(anyhow::Error::from).and_then(|r| r);
            cx.update(|cx| {
                let Some(e) = state(cx)
                    .notes
                    .edits
                    .get_mut(&book)
                    .filter(|e| e.probing.as_ref().is_some_and(|p| p.0 == id))
                else {
                    return;
                };
                match result {
                    Ok(p) => e.probe = Some(p),
                    Err(err) => e.error = Some(save::failure(&err)),
                }
                cx.refresh_windows();
            })
        });
        session_mut(cx, book).probing = Some((id, task));
    }
    /// 拆窗沿用同一个草稿和撤销栈，但 IME 必须重新绑定新的窗口焦点。
    pub fn bind_pdf_input(&self, cx: &mut Context<Self>) {
        let Some(book) = self.editing_pdf(cx) else {
            return;
        };
        let Some(a) = session(cx, book).active.as_ref() else {
            return;
        };
        if Some(a.owner) != self.nav.reading()
            || a.input.read(cx).owner.entity_id() == cx.entity_id()
        {
            return;
        }
        let focus = self.focus.clone();
        let owner = cx.weak_entity();
        let input = cx.new(|_| PdfBoxInput {
            owner,
            book,
            focus: focus.clone(),
        });
        let a = session_mut(cx, book).active.as_mut().unwrap();
        a.input = input;
        a.focus = focus;
    }
    /// 只有编辑画布绑定。把鼠标换算回物理页，跨行才请求重绘。
    pub fn pdf_hover(
        &mut self,
        event: &gpui::MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag.is_some() || self.modal != Modal::None {
            return;
        }
        let Some(book) = self.editing_pdf(cx) else {
            return;
        };
        let e = session(cx, book);
        let Some(probe) = e.probe.as_ref().filter(|_| !e.add) else {
            return;
        };
        let tab = self.nav.reading().unwrap();
        let s = doc(cx, tab);
        let (x, y) = self.local(event.position, cx);
        let hover = s.hit_page(x, y).and_then(|i| {
            let slot = &e.snapshot.pages[i];
            if slot.id != probe.page_id {
                return None;
            }
            let r = canvas::relative(&s.layout, i, &s.view);
            let z = s.view.zoom();
            let (u, v) = source(slot, (x - r.x) / z, (y - r.y) / z);
            let line = probe
                .lines
                .iter()
                .position(|l| contains(l.anchor.rect, u, v))?;
            Some((tab, slot.id, line))
        });
        if hover != e.hover {
            session_mut(cx, book).hover = hover;
            cx.notify()
        }
    }
    pub fn pdf_press(
        &mut self,
        book: DocumentId,
        event: &MouseDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if session(cx, book).busy()
            || session(cx, book)
                .active
                .as_ref()
                .is_some_and(Active::composing)
        {
            return;
        }
        let tab = self.nav.reading().unwrap();
        let (x, y) = self.local(event.position, cx);
        let s = edit(cx, tab);
        s.freeze();
        let Some(i) = s.hit_page(x, y) else { return };
        s.focus_page(i);
        let r = canvas::relative(&s.layout, i, &s.view);
        let z = s.view.zoom();
        let e = session_mut(cx, book);

        let slot = &e.snapshot.pages[i];
        let (x, y) = source(slot, (x - r.x) / z, (y - r.y) / z);
        if let Some(a) = e.active.as_mut()
            && a.owner == tab
            && a.item.bx.page_id == slot.id
        {
            let mut b = a.item.bx.rect;
            b.height = b.height.max(
                a.item.bx.text.split('\n').count() as f64 * a.item.bx.style.size_pt as f64 * 1.25,
            );
            if contains(b, x, y)
                || a.item.anchor.is_none()
                    && x >= b.x
                    && x <= b.x + b.width
                    && (y - b.y).abs() < 7. / z
            {
                let drag = (y - b.y).abs() < 7. / z && y < b.y + 1. / z || event.modifiers.alt;
                if drag && a.item.anchor.is_none() {
                    self.drag = Some(Drag::Pdf(Grab::Move(event.position, b.x, b.y)));
                } else if let Some(n) = a.at(event.position) {
                    if event.click_count > 1 {
                        a.field.select(0, a.field.value.len())
                    } else {
                        let start = if event.modifiers.shift {
                            a.field.anchor()
                        } else {
                            n
                        };
                        a.field.select(start, n);
                        self.drag = Some(Drag::Pdf(Grab::Select(start)));
                    }
                }
                cx.notify();
                return;
            }
        }
        accept(book, false, cx);
        let e = session(cx, book);
        let item = hit(e, i, x, y);
        let pending = !e.add
            && e.probe
                .as_ref()
                .is_none_or(|p| p.page_id != e.snapshot.pages[i].id);
        let Some(item) = item else {
            self.probe_pdf(cx);
            if pending {
                self.notify(tr("正在识别本页文字…"), cx)
            }
            cx.notify();
            return;
        };
        let mut field = Field::default();
        field.set(&item.bx.text);
        if item.anchor.is_none() && !item.bx.text.is_empty() {
            self.drag = Some(Drag::Pdf(Grab::Move(
                event.position,
                item.bx.rect.x,
                item.bx.rect.y,
            )));
        }
        let focus = self.focus.clone();
        let owner = cx.weak_entity();
        let input = cx.new(|_| PdfBoxInput {
            owner,
            book,
            focus: focus.clone(),
        });
        // 一次放置后回到选择工具，下一次点中已加的框是二次编辑，不会叠出新框。
        let e = session_mut(cx, book);
        e.add = false;
        e.active = Some(Active {
            initial: item.clone(),
            item,
            owner: tab,
            input,
            focus,
            field,
            undo: Default::default(),
            lines: Default::default(),
            composition: None,
            moving: None,
        });
        w.focus(&self.focus, cx);
        w.notify_text_input_changed(&self.focus);
        cx.refresh_windows();
    }
    pub fn drag_pdf(&mut self, grab: Grab, p: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(book) = self.editing_pdf(cx) else {
            return;
        };
        let z = doc(cx, self.nav.reading().unwrap()).view.zoom();
        let e = session_mut(cx, book);
        if e.busy() {
            return;
        }
        let Some(a) = &mut e.active else { return };
        match grab {
            Grab::Select(i) => {
                if let Some(end) = a.at(p) {
                    a.field.select(a.field.value.floor_char_boundary(i), end)
                }
            }
            Grab::Move(start, x, y) => {
                let delta = p - start;
                if a.moving.is_none() && f32::from(delta.x).hypot(f32::from(delta.y)) < 3. {
                    return;
                }
                a.moving.get_or_insert_with(|| a.item.clone());
                let slot = e
                    .snapshot
                    .pages
                    .iter()
                    .find(|s| s.id == a.item.bx.page_id)
                    .unwrap();
                let (u, v) = source(
                    slot,
                    f32::from(delta.x) as f64 / z,
                    f32::from(delta.y) as f64 / z,
                );
                let (ox, oy) = source(slot, 0., 0.);
                let b = &mut a.item.bx.rect;
                b.x = (x + u - ox).clamp(0., slot.base_size.width);
                b.y = (y + v - oy).clamp(0., slot.base_size.height);
                preview(book, cx);
            }
        }
    }
    pub fn finish_pdf_drag(&self, cx: &mut App) {
        if let Some(book) = self.editing_pdf(cx)
            && let Some(a) = &mut session_mut(cx, book).active
            && let Some(before) = a.moving.take()
        {
            a.record(before)
        }
    }
    pub(super) fn box_key(
        &mut self,
        book: DocumentId,
        k: &gpui::Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(a) = session(cx, book)
            .active
            .as_ref()
            .filter(|a| Some(a.owner) == self.nav.reading())
        else {
            return false;
        };
        let f = &a.field;
        let s = &f.value;
        let range = f.selected.clone();
        let ctrl = k.modifiers.control;
        let shift = k.modifiers.shift;
        let key = k.key.as_str();
        let prev = |i| {
            s[..i]
                .grapheme_indices(true)
                .next_back()
                .map_or(0, |(i, _)| i)
        };
        let next = |i| s[i..].graphemes(true).next().map_or(i, |c| i + c.len());
        let pos = f.head();
        let mut select = None;
        let mut replace = None;
        match key {
            "a" if ctrl => select = Some((0, s.len())),
            "c" | "x" if ctrl => {
                let text = s[range.clone()].to_string();
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                if key == "x" {
                    replace = Some(String::new())
                }
            }
            "v" if ctrl => replace = cx.read_from_clipboard().and_then(|c| c.text()),
            "enter" => replace = Some("\n".into()),
            "delete" | "backspace" => {
                if range.is_empty() {
                    select = Some(if key == "delete" {
                        (pos, next(pos))
                    } else {
                        (prev(pos), pos)
                    });
                }
                replace = Some(String::new());
            }
            "left" | "right" | "home" | "end" | "up" | "down" => {
                let n = match key {
                    "left" if !range.is_empty() && !shift => range.start,
                    "right" if !range.is_empty() && !shift => range.end,
                    "left" => prev(pos),
                    "right" => next(pos),
                    "home" => s[..pos].rfind('\n').map_or(0, |i| i + 1),
                    "end" => s[pos..].find('\n').map_or(s.len(), |i| pos + i),
                    _ => {
                        let lines = a.lines.borrow();
                        let Some(l) = lines.iter().rev().find(|l| l.start <= pos) else {
                            return true;
                        };
                        let p = l.origin
                            + point(
                                l.shape.x_for_index(pos - l.start),
                                if key == "up" {
                                    -l.height / 2.
                                } else {
                                    l.height * 1.5
                                },
                            );
                        a.at(p).unwrap_or(pos)
                    }
                };
                select = Some((if shift { f.anchor() } else { n }, n));
            }
            _ => return !ctrl,
        }
        let a = session_mut(cx, book).active.as_mut().unwrap();
        if let Some((start, end)) = select {
            a.field.select(start, end)
        }
        if let Some(text) = replace {
            a.replace(None, &text, false, None);
            preview(book, cx);
            w.notify_text_input_changed(&self.focus)
        } else {
            w.notify_text_selection_changed(&self.focus);
            cx.notify();
        }
        true
    }
}
#[derive(Clone, Copy)]
pub enum Grab {
    Select(usize),
    Move(Point<Pixels>, f64, f64),
}

/// 文本框使用视口同一个页矩形；松手后的精预览盖在瓦片上、矢量标注下。
pub fn paint(tab: TabId, v: &ViewportState, area: Bounds<Pixels>, w: &mut Window, cx: &mut App) {
    let s = doc(cx, tab);
    let Some(e) = app(cx).notes.edits.get(&s.meta.id) else {
        return;
    };
    let z = v.zoom();
    let mut paint_lines = vec![];
    for i in s.pages(v) {
        let slot = &e.snapshot.pages[i];
        let r = canvas::relative(&s.layout, i, v);
        let screen = |b| {
            let b = slot.turn.rect(b, slot.base_size);
            canvas::bounds(
                TextRect {
                    x: r.x + b.x * z,
                    y: r.y + b.y * z,
                    width: b.width * z,
                    height: b.height * z,
                },
                area.origin,
            )
        };
        if !e.add
            && let Some((owner, id, index)) = e.hover
            && owner == tab
            && id == slot.id
            && let Some(line) = e
                .probe
                .as_ref()
                .filter(|p| p.page_id == id)
                .and_then(|p| p.lines.get(index))
        {
            let b = screen(line.anchor.rect);
            if b.contains(&w.mouse_position()) {
                w.paint_quad(fill(
                    b,
                    rgba(if line.editable {
                        0x378cff35
                    } else {
                        0xf5aa3838
                    }),
                ));
            }
        }
        let Some(a) = e.active.as_ref().filter(|a| a.item.bx.page_id == slot.id) else {
            continue;
        };
        let bx = &a.item.bx;
        let style = &bx.style;
        let mut b = screen(bx.rect);
        let h = px((style.size_pt * z as f32 * 1.25).max(1.));
        b.size.height = b.size.height.max(h * bx.text.split('\n').count() as f32);
        if let Some(image) = &e.preview {
            let page = canvas::bounds(r, area.origin);
            let _ = w.paint_image(page, page, Default::default(), image.clone(), 0, false);
        } else {
            let color = match a.item.mode {
                PdfReplaceMode::OverlayCover { fill_rgba } => rgba(u32::from_be_bytes(fill_rgba)),
                _ => rgb(0xffffff),
            };
            w.paint_quad(fill(b, color));
        }
        let accent = rgb(0x2878df);
        // PDF 视觉行的紧框可能比字面墨迹小，边线向外让开，不穿过汉字的首横。
        let border = b.dilate(px(4.));
        w.paint_quad(fill(
            Bounds::new(border.origin, size(border.size.width, px(1.5))),
            accent,
        ));
        w.paint_quad(fill(
            Bounds::new(border.bottom_left(), size(border.size.width, px(1.))),
            accent,
        ));
        for origin in [border.origin, border.top_right()] {
            w.paint_quad(fill(
                Bounds::new(origin, size(px(1.), border.size.height)),
                accent,
            ));
        }
        let f = &a.field;
        let mut lines = a.lines.borrow_mut();
        if a.owner == tab {
            lines.clear();
        }
        let mut start = 0;
        for (row, text) in bx.text.split('\n').enumerate() {
            let mut font = gpui::font(style.family.clone());
            if style.bold {
                font.weight = FontWeight::BOLD;
            }
            let run = TextRun {
                len: text.len(),
                font,
                color: rgba(u32::from_be_bytes(style.rgba)).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shape = w.text_system().shape_line(
                text.to_owned().into(),
                px(style.size_pt * z as f32),
                &[run],
                None,
            );
            let spare = b.size.width - shape.width;
            let dx = match style.align {
                PdfTextAlign::Center => spare / 2.,
                PdfTextAlign::Right => spare,
                _ => px(0.),
            };
            let origin = b.origin + point(dx, h * row as f32);
            let x = |i: usize| shape.x_for_index(i.saturating_sub(start).min(text.len()));
            let left = x(f.selected.start);
            let right = x(f.selected.end);
            if right > left {
                w.paint_quad(fill(
                    Bounds::new(origin + point(left, px(0.)), size(right - left, h)),
                    rgba(0x458bff55),
                ));
            }
            if e.preview.is_none() {
                paint_lines.push((shape.clone(), origin, h));
            }
            if (start..=start + text.len()).contains(&f.head()) {
                w.paint_quad(fill(
                    Bounds::new(origin + point(x(f.head()), px(0.)), size(px(1.5), h)),
                    accent,
                ));
            }
            if let Some(r) = &f.marked {
                w.paint_quad(fill(
                    Bounds::new(
                        origin + point(x(r.start), h - px(1.)),
                        size(x(r.end) - x(r.start), px(1.)),
                    ),
                    accent,
                ));
            }
            if a.owner == tab {
                lines.push(Line {
                    shape,
                    origin,
                    start,
                    height: h,
                });
            }
            start += text.len() + 1;
        }
        if a.owner == tab
            && !e.busy()
            && a.input.read(cx).owner.upgrade().is_some_and(|v| {
                let v = v.read(cx);
                v.modal == Modal::None && v.closing.is_none() && v.nav.reading() == Some(tab)
            })
        {
            w.handle_input(&a.focus, ElementInputHandler::new(b, a.input.clone()), cx);
        }
    }
    for (shape, origin, h) in paint_lines {
        let _ = shape.paint(origin, h, gpui::TextAlign::Left, None, w, cx);
    }
}
