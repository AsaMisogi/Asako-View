//! 独立的系统输入端点：位置计算用实际排版行，UTF-16 与 UTF-8 的转换
//! 沿用单行框的边界处理，不经过搜索框或正文的撤销栈。
use super::*;
use crate::input::{Field, byte};
use gpui::{ClipboardItem, ElementInputHandler, EntityInputHandler, TextRun, UTF16Selection, fill};
use std::{
    cell::{Cell, RefCell},
    ops::Range,
};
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
/// PDF 编辑画布指针提示，随悬停区域即时反馈给用户。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorHint {
    #[default]
    Default,
    IBeam,
    Move,
    ResizeEW,
}

pub fn cursor(cx: &App, book: DocumentId) -> CursorHint {
    app(cx)
        .notes
        .edits
        .get(&book)
        .map_or(CursorHint::Default, |e| {
            if e.add { CursorHint::IBeam } else { e.cursor }
        })
}

fn insertion(line: &gpui::ShapedLine, x: Pixels) -> usize {
    // closest_index_for_x 在最后一个多字节字形内直接返回行尾；按实际字形中点取最近端。
    line.index_for_x(x).map_or(line.len, |i| {
        let right = line.x_for_index(i + 1);
        if x * 2. < line.x_for_index(i) + right {
            i
        } else {
            line.index_for_x(right).unwrap_or(line.len)
        }
    })
}

pub(super) fn shape_text(
    text: &str,
    style: &PdfTextStyle,
    z: f64,
    system: &gpui::WindowTextSystem,
) -> gpui::ShapedLine {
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
    system.shape_line(
        text.to_owned().into(),
        px(style.size_pt * z as f32),
        &[run],
        None,
    )
}

fn alignment(style: &PdfTextStyle, spare: Pixels) -> Pixels {
    match style.align {
        PdfTextAlign::Center => spare / 2.,
        PdfTextAlign::Right => spare,
        _ => px(0.),
    }
}

fn word_bounds(s: &str, pos: usize) -> (usize, usize) {
    // 与正文、画布共用 ICU 分词，按 UTF-8 字节定位；行尾落在最后一个词上。
    let word = text_editor::word(s, pos.min(s.len().saturating_sub(1)));
    (word.start, word.end)
}

const BLINK_MS: u64 = 530;

/// 画、点、拖共用本帧的实际屏幕矩形，不能用原稿宽度去猜自动扩大的框。
#[derive(Clone, Copy)]
struct Handles {
    frame: Bounds<Pixels>,
    grip: Bounds<Pixels>,
    resize: Bounds<Pixels>,
    rect: TextRect,
}
impl Handles {
    fn hit(self, p: Point<Pixels>) -> CursorHint {
        if self.resize.dilate(px(5.)).contains(&p) {
            CursorHint::ResizeEW
        } else if self.grip.dilate(px(2.)).contains(&p)
            || (self.frame.dilate(px(3.)).contains(&p) && (p.y - self.frame.top()).abs() <= px(3.))
        {
            CursorHint::Move
        } else if self.frame.contains(&p) {
            CursorHint::IBeam
        } else {
            CursorHint::Default
        }
    }
}

pub(super) struct Active {
    pub item: Item,
    initial: Item,
    field: Field,
    lines: RefCell<Vec<Line>>,
    undo: UndoRedoStack<Item>,
    composition: Option<Item>,
    moving: Option<Item>,
    handles: Cell<Option<Handles>>,
    caret_at: Instant,
    blink: Option<gpui::Task<()>>,
    input: Entity<PdfBoxInput>,
    focus: FocusHandle,
    pub(super) owner: TabId,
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
    fn reset_caret(&mut self) {
        self.caret_at = Instant::now();
        self.blink = None;
    }
    fn at(&self, p: Point<Pixels>) -> Option<usize> {
        let rows = self.lines.borrow();
        let l = rows
            .iter()
            .find(|l| p.y < l.origin.y + l.height)
            .or_else(|| rows.last())?;
        let i = insertion(&l.shape, p.x - l.origin.x);
        Some(
            self.field
                .value
                .floor_char_boundary((l.start + i).min(self.field.value.len())),
        )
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
    /// 画布与提交共用同一套排版。输入后立刻 Ctrl+Enter 可能还没有下一帧，
    /// 所以不能拿上次绘制的把手位置反推要保存的尺寸。
    pub(super) fn layout(
        &self,
        page: PageMetrics,
        z: f64,
        system: &gpui::WindowTextSystem,
    ) -> (TextRect, Vec<(usize, usize, gpui::ShapedLine)>) {
        let bx = &self.item.bx;
        let mut shaped = Vec::new();
        let mut max_line_w = px(0.);
        let mut start = 0;
        for text in bx.text.split('\n') {
            let shape = shape_text(text, &bx.style, z, system);
            max_line_w = max_line_w.max(shape.width);
            shaped.push((start, text.len(), shape));
            start += text.len() + 1;
        }
        let rect = fit_box(
            bx.rect,
            f32::from(max_line_w) as f64 / z,
            shaped.len() as f64 * bx.style.size_pt as f64 * 1.25,
            page,
        );
        (rect, shaped)
    }
    // 先从同页差量中剔除该对象上一次的修改，再按 BoxID 或源锚点写回一次。
    pub fn apply(&self, s: &mut EditSnapshot, delete: bool, rect: TextRect) {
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
            if !remove && *mode == PdfReplaceMode::AutoSmart && bx.rect != a.rect {
                // 只有用户显式拖动原文才改写位置。PDFium 要求原锚点逐字段相等；
                // 用同一条可撤销的页差量移除旧对象、放置新框，绝不伪造锚点。
                c.deletions.push(a.clone());
                let mut b = bx.clone();
                b.box_id = new_box_id(Some(c), None);
                b.rect = rect;
                c.boxes.push(b);
            } else if !remove {
                let mut anchor = a.clone();
                if matches!(mode, PdfReplaceMode::OverlayCover { .. }) && bx.rect != a.rect {
                    anchor.rect = rect;
                }
                c.replacements.push(PdfTextReplace {
                    anchor,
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
                b.rect = rect;
                c.boxes.push(b);
            }
        }
        if *c == PageChanges::default() {
            s.changes.remove(&bx.page_id);
        }
    }
}
/// 活跃编辑框输入期间始终由 GPUI 高清矢量实时绘制，避免 120ms 整页光栅跳闪或盖住选区；
/// 确认离开框后即提交页草稿并触发 PDFium 精确渲染。
pub(super) fn preview(book: DocumentId, cx: &mut App) {
    let e = session_mut(cx, book);
    e.touch();
    if let Some(a) = &mut e.active {
        a.reset_caret();
    }
    cx.refresh_windows();
}

/// 光标仅在编辑窗口有焦点、无选区且没有组合串时唤醒。静止阶段睡到
/// 下一次明暗切换前 80ms，仅在最后一小段借动画帧，避免让所有窗口常驻刷新。
fn caret_alpha(a: &Active, w: &Window, reduced: bool) -> f32 {
    if !a.focus.is_focused(w) || !w.is_window_active() || !a.field.selected.is_empty() {
        return 0.;
    }
    if a.composing() || reduced {
        return 1.;
    }
    let ms = a.caret_at.elapsed().as_millis() as u64;
    let left = BLINK_MS - ms % BLINK_MS;
    let opacity = (left as f32 / 80.).min(1.);
    if left <= 80 {
        w.request_animation_frame();
    }
    if (ms / BLINK_MS).is_multiple_of(2) {
        opacity
    } else {
        1. - opacity
    }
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
            a.reset_caret();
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
fn fit_box(mut b: TextRect, width: f64, height: f64, page: PageMetrics) -> TextRect {
    b.width = b.width.max(width).min(page.width);
    b.height = b.height.max(height).min(page.height);
    b.x = b.x.clamp(0., page.width - b.width);
    b.y = b.y.clamp(0., page.height - b.height);
    b
}
/// 把手始终在屏幕右边。页旋转后这条边可能是原稿的上、左、下边，
/// 先在显示坐标中改宽度，再逆旋转回 PDF 坐标，拖动起点不漂移。
fn resize_right(rect: TextRect, turn: Rotation, page: PageMetrics, dx: f64) -> TextRect {
    let mut display = turn.rect(rect, page);
    let size = turn.size(page);
    let max = size.width - display.x;
    display.width = (display.width + dx).clamp(24_f64.min(max), max);
    let inverse = match turn {
        Rotation::R90 => Rotation::R270,
        Rotation::R270 => Rotation::R90,
        _ => turn,
    };
    inverse.rect(display, size)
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
    let r = fit_box(
        TextRect {
            x,
            y,
            width: (slot.base_size.width - x).clamp(48., 180.),
            height: 18.,
        },
        0.,
        0.,
        slot.base_size,
    );
    if !e.add {
        return Some(Item::line(ObjectAnchor::area(id, r), false));
    }
    Some(Item::from_box(
        PdfTextBox {
            box_id: new_box_id(changes, probe),
            page_id: id,
            rect: r,
            text: String::new(),
            style: Default::default(),
        },
        false,
    ))
}
fn new_box_id(changes: Option<&PageChanges>, probe: Option<&PdfEditProbe>) -> u64 {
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
    box_id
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
    pub fn bind_pdf_input(&self, w: &Window, cx: &mut Context<Self>) {
        let Some(book) = self.editing_pdf(cx) else {
            return;
        };
        let Some(a) = session(cx, book).active.as_ref() else {
            return;
        };
        if Some(a.owner) != self.nav.reading() {
            return;
        }
        let s = doc(cx, a.owner);
        let visible = s
            .pages(&s.displayed())
            .any(|i| session(cx, book).snapshot.pages[i].id == a.item.bx.page_id)
            && self.modal == Modal::None
            && self.closing.is_none()
            && self.focus.is_focused(w)
            && w.is_window_active()
            && w.is_visible()
            && !cx.reduce_motion()
            && !prefs(cx).reduce_motion;
        if a.input.read(cx).owner.entity_id() != cx.entity_id() {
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
            a.reset_caret();
        }
        let a = session_mut(cx, book).active.as_mut().unwrap();
        if !visible || !a.field.selected.is_empty() || a.composing() {
            a.blink = None;
            return;
        }
        let ms = a.caret_at.elapsed().as_millis() as u64;
        let remaining = BLINK_MS - ms % BLINK_MS;
        if a.blink.is_none() && remaining > 80 {
            let timer = cx.spawn(async move |window, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(remaining - 80))
                    .await;
                let _ = window.update(cx, |_, cx| {
                    if let Some(a) = state(cx)
                        .notes
                        .edits
                        .get_mut(&book)
                        .and_then(|e| e.active.as_mut())
                    {
                        a.blink = None;
                        cx.notify();
                    }
                });
            });
            session_mut(cx, book).active.as_mut().unwrap().blink = Some(timer);
        }
    }
    /// 只有编辑画布绑定。把鼠标换算回物理页，跨行或切换交互手柄时即时更新指针反馈。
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
        let tab = self.nav.reading().unwrap();
        let s = doc(cx, tab);
        let (x, y) = self.local(event.position, cx);
        let e = session(cx, book);
        let mut next_cursor = if e.add {
            CursorHint::IBeam
        } else {
            CursorHint::Default
        };
        let mut hover = None;
        if let Some(h) = e
            .active
            .as_ref()
            .filter(|a| a.owner == tab)
            .and_then(|a| a.handles.get())
            && h.hit(event.position) != CursorHint::Default
        {
            next_cursor = h.hit(event.position);
        } else if let Some(i) = s.hit_page(x, y) {
            let slot = &e.snapshot.pages[i];
            let r = canvas::relative(&s.layout, i, &s.view);
            let z = s.view.zoom();
            let (u, v) = source(slot, (x - r.x) / z, (y - r.y) / z);
            if next_cursor == CursorHint::Default
                && !e.add
                && let Some(probe) = e.probe.as_ref().filter(|p| p.page_id == slot.id)
                && let Some(line) = probe
                    .lines
                    .iter()
                    .position(|l| contains(l.anchor.rect, u, v))
            {
                hover = Some((tab, slot.id, line));
                next_cursor = CursorHint::IBeam;
            }
        }
        if hover != e.hover || next_cursor != e.cursor {
            let e = session_mut(cx, book);
            e.hover = hover;
            e.cursor = next_cursor;
            cx.notify();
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
        w.focus(&self.focus, cx);
        if let Some(a) = session_mut(cx, book).active.as_mut()
            && a.owner == tab
            && let Some(handles) = a.handles.get()
        {
            let b = handles.rect;
            let hit = handles.hit(event.position);
            if hit == CursorHint::Move || (hit == CursorHint::IBeam && event.modifiers.alt) {
                a.reset_caret();
                self.drag = Some(Drag::Pdf(Grab::Move(event.position, b.x, b.y)));
                cx.notify();
                return;
            }
            if hit == CursorHint::ResizeEW {
                a.reset_caret();
                self.drag = Some(Drag::Pdf(Grab::Resize(event.position, b)));
                cx.notify();
                return;
            }
            if hit == CursorHint::IBeam {
                a.reset_caret();
                if let Some(n) = a.at(event.position) {
                    if event.click_count >= 3 {
                        a.field.select(0, a.field.value.len());
                    } else if event.click_count == 2 {
                        let lines = a.lines.borrow();
                        let glyph = lines.iter().rev().find(|l| l.start <= n).and_then(|l| {
                            l.shape
                                .index_for_x(event.position.x - l.origin.x)
                                .map(|i| l.start + i)
                        });
                        let (ws, we) = word_bounds(&a.field.value, glyph.unwrap_or(n));
                        a.field.select(ws, we);
                    } else {
                        let start = if event.modifiers.shift {
                            a.field.anchor()
                        } else {
                            n
                        };
                        a.field.select(start, n);
                        self.drag = Some(Drag::Pdf(Grab::Select(start)));
                    }
                    w.notify_text_selection_changed(&self.focus);
                }
                cx.notify();
                return;
            }
        }
        let s = edit(cx, tab);
        let Some(i) = s.hit_page(x, y) else { return };
        s.focus_page(i);
        let r = canvas::relative(&s.layout, i, &s.view);
        let z = s.view.zoom();
        accept(book, false, cx);
        let e = session(cx, book);
        let slot = &e.snapshot.pages[i];
        let (x, y) = source(slot, (x - r.x) / z, (y - r.y) / z);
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
        // 第一次点击已有文字也按实际字宽落点，不把整段悄悄选中导致下一键误删。
        let bx = &item.bx;
        let row = ((y - bx.rect.y) / (bx.style.size_pt as f64 * 1.25)).max(0.) as usize;
        let mut start = 0;
        let mut lines = bx.text.split('\n');
        let mut text = lines.next().unwrap();
        for next in lines.take(row) {
            start += text.len() + 1;
            text = next;
        }
        let line = shape_text(text, &bx.style, z, w.text_system());
        let dx = alignment(
            &bx.style,
            (px((bx.rect.width * z) as f32) - line.width).max(px(0.)),
        );
        let x = px(((x - bx.rect.x) * z) as f32) - dx;
        let n = start + insertion(&line, x);
        if event.click_count == 2 {
            let (l, r) = word_bounds(
                &field.value,
                start + line.index_for_x(x).unwrap_or(line.len),
            );
            field.select(l, r);
        } else if event.click_count == 1 {
            field.select(n, n);
            if !field.value.is_empty() {
                self.drag = Some(Drag::Pdf(Grab::Select(n)));
            }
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
        e.hover = None;
        e.cursor = CursorHint::IBeam;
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
            handles: Cell::new(None),
            caret_at: Instant::now(),
            blink: None,
        });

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
                    a.field.select(a.field.value.floor_char_boundary(i), end);
                    a.reset_caret();
                    cx.notify();
                }
            }
            Grab::Move(start, x, y) => {
                let delta = p - start;
                if a.moving.is_none() && f32::from(delta.x).hypot(f32::from(delta.y)) < 2. {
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
                let max_x = (slot.base_size.width - b.width.min(slot.base_size.width)).max(0.);
                let max_y = (slot.base_size.height - b.height.min(slot.base_size.height)).max(0.);
                b.x = (x + u - ox).clamp(0., max_x);
                b.y = (y + v - oy).clamp(0., max_y);
                preview(book, cx);
            }
            Grab::Resize(start, rect) => {
                let delta = p - start;
                if a.moving.is_none() && f32::from(delta.x).abs() < 2. {
                    return;
                }
                a.moving.get_or_insert_with(|| a.item.clone());
                let slot = e
                    .snapshot
                    .pages
                    .iter()
                    .find(|s| s.id == a.item.bx.page_id)
                    .unwrap();
                a.item.bx.rect = resize_right(
                    rect,
                    slot.turn,
                    slot.base_size,
                    f32::from(delta.x) as f64 / z,
                );
                preview(book, cx);
            }
        }
    }
    pub fn finish_pdf_drag(&self, cx: &mut App) {
        if let Some(book) = self.editing_pdf(cx)
            && let Some(a) = &mut session_mut(cx, book).active
        {
            if let Some(before) = a.moving.take() {
                a.record(before);
            }
        }
    }
    pub(super) fn edit_box_key(
        &mut self,
        book: DocumentId,
        k: &gpui::Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bar::KeyOutcome {
        let Some(a) = session(cx, book)
            .active
            .as_ref()
            .filter(|a| Some(a.owner) == self.nav.reading())
        else {
            return bar::KeyOutcome::Ignored;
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
            "enter" if !ctrl => replace = Some("\n".into()),
            "tab" if !ctrl => replace = Some("    ".into()),
            "delete" | "backspace" if !ctrl => {
                if range.is_empty() {
                    select = Some(if key == "delete" {
                        (pos, next(pos))
                    } else {
                        (prev(pos), pos)
                    });
                }
                replace = Some(String::new());
            }
            "left" | "right" | "home" | "end" | "up" | "down" if !ctrl => {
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
                            return bar::KeyOutcome::Consumed;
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
            _ => return bar::KeyOutcome::Ignored,
        }
        let a = session_mut(cx, book).active.as_mut().unwrap();
        a.reset_caret();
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
        bar::KeyOutcome::Consumed
    }
}
#[derive(Clone, Copy)]
pub enum Grab {
    Select(usize),
    Move(Point<Pixels>, f64, f64),
    Resize(Point<Pixels>, TextRect),
}

/// 文本框使用视口同一个页矩形；活跃框使用高清矢量实时绘制并配可见抓手与闪烁光标。
pub fn paint(tab: TabId, v: &ViewportState, area: Bounds<Pixels>, w: &mut Window, cx: &mut App) {
    let s = doc(cx, tab);
    let Some(e) = app(cx).notes.edits.get(&s.meta.id) else {
        return;
    };
    if s.header_preview.is_some() || e.snapshot.header_footer.rule().is_some() {
        for i in s.pages(v) {
            let r = canvas::relative(&doc(cx, tab).layout, i, v);
            header::paint(tab, i, canvas::bounds(r, area.origin), w, cx);
        }
    }
    let s = doc(cx, tab);
    let e = session(cx, s.meta.id);
    let z = v.zoom();
    // 输入端点随拥有者窗口注册，不能依赖活动页刚好在可见区域。否则滚动到页外时，
    // 键盘虽然放行，系统却找不到接收者。菜单/导出框接管焦点时只保留它自己的端点。
    let owner = e.active.as_ref().filter(|a| a.owner == tab);
    // 页面滚出视口就失去旧命中区，仍保留系统输入端点；再次露出时按新坐标重建。
    if let Some(a) = owner {
        a.handles.set(None);
        a.lines.borrow_mut().clear();
    }
    let ready = owner.filter(|a| {
        !e.busy()
            && a.input.read(cx).owner.upgrade().is_some_and(|v| {
                let v = v.read(cx);
                v.modal == Modal::None && v.closing.is_none() && v.nav.reading() == Some(tab)
            })
    });
    if let Some(a) = ready {
        w.handle_input(
            &a.focus,
            ElementInputHandler::new(area, a.input.clone()),
            cx,
        );
    }
    let reduced = cx.reduce_motion() || window_prefs(w, cx).reduce_motion;
    let mut paint_lines = vec![];
    let mut clip = None;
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
            let b = screen(line.anchor.rect).dilate(px(2.));
            if b.dilate(px(4.)).contains(&w.mouse_position()) {
                let (bg, bd) = if line.editable {
                    (rgba(0x2878df1c), rgba(0x2878df88))
                } else {
                    (rgba(0xe5952020), rgba(0xe5952099))
                };
                w.paint_quad(gpui::quad(
                    b,
                    px(4.),
                    bg,
                    px(1.),
                    bd,
                    gpui::BorderStyle::Solid,
                ));
            }
        }
        let Some(a) = e.active.as_ref().filter(|a| a.item.bx.page_id == slot.id) else {
            continue;
        };
        let bx = &a.item.bx;
        let style = &bx.style;
        let h = px((style.size_pt * z as f32 * 1.25).max(1.));
        let f = &a.field;
        let (rect, shaped) = a.layout(slot.base_size, z, w.text_system());
        let b = screen(rect);
        // 旧瓦片里的原字要整块遮掉，即使改成更短的文字、移位或缩框，也不露出旧字尾。
        if !a.initial.bx.text.is_empty()
            && (a.item.anchor.is_none() || a.item.mode == PdfReplaceMode::AutoSmart)
        {
            w.paint_quad(fill(
                screen(a.initial.bx.rect).dilate(px(1.)),
                rgb(0xffffff),
            ));
        }
        let accent = rgb(0x2878df);
        let border = b.dilate(px(5.));
        let halo = border.dilate(px(2.5));
        let bg = match a.item.mode {
            PdfReplaceMode::OverlayCover { fill_rgba } => rgba(u32::from_be_bytes(fill_rgba)),
            _ => rgb(0xffffff),
        };
        // 柔和外晕 + 圆角纸面衬底 + 清晰 1.5px 边框
        w.paint_quad(gpui::quad(
            halo,
            px(7.),
            rgba(0x2878df1a),
            px(0.),
            rgba(0),
            gpui::BorderStyle::Solid,
        ));
        w.paint_quad(gpui::quad(
            border,
            px(5.),
            bg,
            px(1.5),
            accent,
            gpui::BorderStyle::Solid,
        ));
        // 靠近页顶时吸附到视口内，避免把手画在可见区外却只能在那里拖动。
        let pill = Bounds::new(
            point(
                border.left().max(area.left()).min(border.right() - px(34.)),
                (border.top() - px(17.))
                    .max(area.top())
                    .min(border.bottom() - px(16.)),
            ),
            size(px(34.), px(16.)),
        );
        let r_handle = Bounds::new(
            point(
                border.right().min(area.right() - px(4.)) - px(3.5),
                border.center().y - px(10.),
            ),
            size(px(7.), px(20.)),
        );
        if a.owner == tab && border.intersects(&area) {
            a.handles.set(Some(Handles {
                frame: border,
                grip: pill,
                resize: r_handle,
                rect,
            }));
            let grip_color = if e.cursor == CursorHint::Move {
                rgb(0x1256b4)
            } else {
                accent
            };
            w.paint_quad(gpui::quad(
                pill,
                px(4.),
                grip_color,
                px(0.),
                rgba(0),
                gpui::BorderStyle::Solid,
            ));
            for col in 0..3 {
                for row in 0..2 {
                    let dot = Bounds::new(
                        pill.origin + point(px(9. + col as f32 * 6.), px(4. + row as f32 * 5.)),
                        size(px(2.5), px(2.5)),
                    );
                    w.paint_quad(gpui::quad(
                        dot,
                        px(1.5),
                        rgba(0xffffffe8),
                        px(0.),
                        rgba(0),
                        gpui::BorderStyle::Solid,
                    ));
                }
            }
            let knob = if e.cursor == CursorHint::ResizeEW {
                accent
            } else {
                rgb(0xffffff)
            };
            w.paint_quad(gpui::quad(
                r_handle,
                px(3.5),
                knob,
                px(1.5),
                accent,
                gpui::BorderStyle::Solid,
            ));
        }

        let mut lines = a.lines.borrow_mut();
        let alpha = ready.map_or(0., |a| caret_alpha(a, w, reduced));
        // 整页都容不下的长行仍允许输入，在框内跟随光标；遮罩同时约束选区、候选下划线与字形。
        let head = f.head();
        let head_row = shaped.iter().rposition(|(i, _, _)| *i <= head).unwrap_or(0);
        let dy = (h * (head_row + 1) as f32 - b.size.height).max(px(0.));
        clip = Some(gpui::ContentMask {
            bounds: b.dilate(px(2.)),
        });
        w.with_content_mask(clip, |w| {
            if bx.text.is_empty() && !f.is_composing() {
                let placeholder = tr("输入文字…");
                let ph_run = TextRun {
                    len: placeholder.len(),
                    font: gpui::font(style.family.clone()),
                    color: rgba(0x8892a4cc).into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let ph_shape = w.text_system().shape_line(
                    placeholder.into(),
                    px((style.size_pt * z as f32).max(11.)),
                    &[ph_run],
                    None,
                );
                paint_lines.push((ph_shape, b.origin, h));
            }
            for (row, (start, len, shape)) in shaped.into_iter().enumerate() {
                let spare = b.size.width - shape.width;
                let dx = if spare < px(0.) {
                    (b.size.width - shape.x_for_index(head.saturating_sub(start).min(len)))
                        .min(px(0.))
                } else {
                    alignment(style, spare)
                };
                let origin = b.origin + point(dx, h * row as f32 - dy);
                let x = |i: usize| shape.x_for_index(i.saturating_sub(start).min(len));
                let left = x(f.selected.start);
                let right = x(f.selected.end);
                if right > left {
                    w.paint_quad(gpui::quad(
                        Bounds::new(origin + point(left, px(0.)), size(right - left, h)),
                        px(2.5),
                        rgba(0x2878df40),
                        px(0.),
                        rgba(0),
                        gpui::BorderStyle::Solid,
                    ));
                }
                paint_lines.push((shape.clone(), origin, h));
                if alpha > 0. && (start..=start + len).contains(&f.head()) {
                    w.paint_quad(fill(
                        Bounds::new(
                            origin + point(x(f.head()), px(1.)),
                            size(px(1.8), (h - px(2.)).max(px(1.))),
                        ),
                        gpui::Rgba { a: alpha, ..accent },
                    ));
                }
                if let Some(r) = &f.marked {
                    w.paint_quad(fill(
                        Bounds::new(
                            origin + point(x(r.start), h - px(1.5)),
                            size(x(r.end) - x(r.start), px(1.5)),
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
            }
        });
    }
    if clip.is_some() {
        w.with_content_mask(clip, |w| {
            for (shape, origin, h) in paint_lines {
                let _ = shape.paint(origin, h, gpui::TextAlign::Left, None, w, cx);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn box_key_only_system_inserts_printable_characters() {
        let mut field = Field::default();
        for c in "aZvph09+-.,! 1-3,5".chars() {
            let mut k = gpui::Keystroke {
                key: if c == ' ' {
                    "space".into()
                } else {
                    c.to_string()
                },
                key_char: Some(c.to_string()),
                modifiers: Default::default(),
            };
            k.modifiers.shift = c.is_uppercase() || c == '!';
            assert_eq!(bar::box_key(&k, false), KeyOutcome::PassToIme);
            field.insert(None, &c.to_string()); // 唯一的 WM_CHAR 提交
        }
        assert_eq!(field.value, "aZvph09+-.,! 1-3,5");
        for key in ["numpad1", "decimal", "space", "enter", "escape"] {
            let k = gpui::Keystroke {
                key: key.into(),
                key_char: None,
                modifiers: Default::default(),
            };
            assert_eq!(
                bar::box_key(&k, false),
                if matches!(key, "enter" | "escape") {
                    KeyOutcome::Consumed
                } else {
                    KeyOutcome::PassToIme
                }
            );
            assert_eq!(bar::box_key(&k, true), KeyOutcome::PassToIme);
        }
        let start = field.insert(None, "zhong");
        field.marked = Some(start..start + 5);
        field.insert(None, "中");
        assert_eq!(field.value, "aZvph09+-.,! 1-3,5中");
    }

    #[test]
    fn expanded_box_fits_page_and_words_follow_utf8() {
        let page = PageMetrics {
            width: 600.,
            height: 800.,
        };
        let r = fit_box(
            TextRect {
                x: 590.,
                y: 788.,
                width: 48.,
                height: 18.,
            },
            230.,
            44.,
            page,
        );
        assert_eq!((r.x, r.y, r.width, r.height), (370., 756., 230., 44.));
        assert_eq!(word_bounds("中 café!", 6), (4, 9));
    }

    #[test]
    fn right_grip_stays_on_the_right_after_rotation() {
        let page = PageMetrics {
            width: 600.,
            height: 800.,
        };
        let rect = TextRect {
            x: 120.,
            y: 90.,
            width: 110.,
            height: 36.,
        };
        for turn in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
            let before = turn.rect(rect, page);
            let after = turn.rect(resize_right(rect, turn, page, 45.), page);
            assert_eq!(
                after,
                TextRect {
                    width: before.width + 45.,
                    ..before
                }
            );
        }
    }
}
