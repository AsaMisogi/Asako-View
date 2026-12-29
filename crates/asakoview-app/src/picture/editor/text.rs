//! 独立的画布文字输入端点。Field 只负责 UTF-16/UTF-8 边界和选择状态；
//! 点击、排版、IME、最终栅格化共用文档文字层的 TextLayout，没有顶部镜像输入框。
use super::*;
use crate::input::{Field, byte, clipboard_text};
use engine::typography::TextLayout;
use gpui::{
    ClipboardItem, ElementInputHandler, Entity, EntityInputHandler, FocusHandle, UTF16Selection,
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

pub(super) struct Draft {
    pub field: Field,
    pub layer: LayerId,
    pub object: TextObject,
    original: Option<TextObject>,
    pub input: Entity<PictureTextInput>,
    at: Instant,
    blink: Option<gpui::Task<()>>,
    undo: Vec<String>,
    redo: Vec<String>,
    composition: Option<String>,
}
impl Draft {
    pub fn reset_caret(&mut self) {
        self.at = Instant::now();
        self.blink = None;
    }
    pub fn changed(&self) -> bool {
        self.original.as_ref().map_or_else(
            || !self.field.value.trim().is_empty(),
            |old| old != &self.object,
        )
    }
    fn record(&mut self, before: String) {
        if self.field.value != before {
            self.undo.push(before);
            self.redo.clear();
        }
    }
    fn replace(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        marked: bool,
        sel: Option<Range<usize>>,
    ) {
        let before = self
            .composition
            .take()
            .unwrap_or_else(|| self.field.value.clone());
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let start = self.field.insert(r, &text);
        if marked && !text.is_empty() {
            self.composition = Some(before);
            self.field.marked = Some(start..start + text.len());
            if let Some(r) = sel {
                self.field
                    .select(start + byte(&text, r.start), start + byte(&text, r.end));
            }
        } else {
            self.record(before);
        }
    }
}
pub(super) struct PictureTextInput {
    owner: gpui::WeakEntity<WorkspaceWindow>,
    id: TabId,
    focus: FocusHandle,
}
impl PictureTextInput {
    fn get<'a>(&self, cx: &'a Context<Self>) -> Option<&'a Draft> {
        app(cx)
            .sessions
            .get(&self.id)?
            .picture()?
            .editor
            .text
            .as_deref()
            .filter(|t| t.input.entity_id() == cx.entity_id())
    }
    fn edit<'a>(&self, cx: &'a mut Context<Self>) -> Option<&'a mut Draft> {
        self.get(cx)?;
        if app(cx).blocked() {
            return None;
        }
        let view = self.owner.upgrade()?.read(cx);
        if view.nav.reading() != Some(self.id)
            || view.modal != Modal::None
            || view.closing.is_some()
            || view.brush.is_some()
        {
            return None;
        }
        pic_mut(cx, self.id).editor.text.as_deref_mut()
    }
    fn changed(&self, w: &mut Window, cx: &mut Context<Self>) {
        let e = &mut pic_mut(cx, self.id).editor;
        if let Err(err) = e.update_text() {
            e.notice = diagnostics::reason(&err);
        }
        w.notify_text_input_changed(&self.focus);
        let owner = tab(cx, self.id).owner;
        gpui::App::notify(cx, owner);
    }
}
impl Editor {
    fn layout(&self) -> Result<&TextLayout> {
        self.draft
            .as_ref()
            .context(tr("请先完成当前操作"))?
            .layer(self.text.as_ref().unwrap().layer)?
            .text_layout()
    }
    fn text_rect(&self) -> Option<Area> {
        self.text.as_ref()?;
        self.stage.transform?;
        let mut r = self.layout().ok()?.bounds.expand(3. / self.stage.scale());
        r.w = r.w.max(12. / self.stage.scale());
        Some(r)
    }
    pub(super) fn grip(&self) -> Option<Bounds<Pixels>> {
        let s = &self.stage;
        let r = s.transform?.forward.bounds(self.text_rect()?);
        let b = s.box_at(r);
        let x = b.center().x.clamp(
            s.view.left() + px(38.),
            (s.view.right() - px(38.)).max(s.view.left() + px(38.)),
        );
        let y = (b.top() - px(16.)).max(s.view.top() + px(13.));
        Some(Bounds::centered_at(point(x, y), size(px(72.), px(24.))))
    }
    pub(super) fn grab_text(&self, pos: Point<Pixels>) -> bool {
        let Some(r) = self.text_rect() else {
            return false;
        };
        let p = self.stage.inverse(pos);
        let pad = 1. / self.stage.scale();
        self.grip().is_some_and(|b| b.contains(&pos))
            || gestures::inside(r.expand(10. * pad), p) && !gestures::inside(r.expand(-4. * pad), p)
    }
    pub fn text_hit(&self, p: XY) -> Result<usize> {
        Ok(self.layout()?.hit_test(p.0, p.1))
    }
    pub fn update_text(&mut self) -> Result<()> {
        let Some(t) = self.text.as_mut() else {
            return Ok(());
        };
        t.reset_caret();
        t.object.text.clone_from(&t.field.value);
        let mut d = self.draft.as_ref().unwrap().clone();
        d.replace_object(t.layer, LayerKind::Text(t.object.clone()))?;
        d.layer(t.layer)?.text_layout()?;
        self.set_draft(d);
        Ok(())
    }
    pub fn style_text(&mut self) -> Result<()> {
        if let Some(t) = &mut self.text {
            let pos = t.object.position;
            t.object = self.options.font.clone();
            t.object.position = pos;
            self.update_text()?;
        }
        Ok(())
    }
    fn caret(&self, i: usize) -> Option<Bounds<Pixels>> {
        let l = self.layout().ok()?;
        let rect = l.caret_rect(i);
        let r = self
            .stage
            .transform?
            .forward
            .bounds(l.local_to_doc.bounds(rect));
        let mut b = self.stage.box_at(r);
        b.size.width = b.size.width.max(px(1.));
        b.size.height = b.size.height.max(px(1.));
        Some(b)
    }
    fn text_key(
        &mut self,
        key: &str,
        ctrl: bool,
        shift: bool,
        clip: Option<String>,
    ) -> Result<bool> {
        let t = self.text.as_ref().unwrap();
        if t.field.is_composing() {
            return Ok(false);
        }
        if key == "escape" {
            self.abort();
            return Ok(true);
        }
        if ctrl && key == "enter" {
            self.accept()?;
            return Ok(true);
        }
        let f = &t.field;
        let (head, anchor) = (f.head(), f.anchor());
        let sel = f.selected.clone();
        let left = f.value[..head]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i);
        let right = f.value[head..]
            .graphemes(true)
            .next()
            .map_or(head, |s| head + s.len());
        let next = match key {
            "left" if !shift && !sel.is_empty() => Some(sel.start),
            "right" if !shift && !sel.is_empty() => Some(sel.end),
            "left" => Some(left),
            "right" => Some(right),
            "home" if ctrl => Some(0),
            "end" if ctrl => Some(f.value.len()),
            "home" | "end" | "up" | "down" => {
                let l = self.layout()?;
                let row = l
                    .lines
                    .iter()
                    .rev()
                    .find(|r| r.bytes.start <= head)
                    .unwrap();
                let r = l.caret_rect(head);
                let (x, y) = l
                    .local_to_doc
                    .map((r.x, r.y + r.h * if key == "up" { -0.5 } else { 1.5 }));
                Some(match key {
                    "home" => row.bytes.start,
                    "end" => row.bytes.end,
                    _ => l.hit_test(x, y),
                })
            }
            _ => None,
        };
        let t = self.text.as_mut().unwrap();
        if let Some(i) = next {
            t.field.select(if shift { anchor } else { i }, i);
            t.reset_caret();
            return Ok(true);
        }
        match (ctrl, key) {
            (true, "a") => {
                t.field.select(0, t.field.value.len());
                return Ok(true);
            }
            (true, "c") => return Ok(true),
            (true, "v") => {
                if let Some(s) = clip {
                    t.replace(None, &s, false, None)
                }
            }
            (true, "x") | (false, "backspace" | "delete") => {
                if sel.is_empty() {
                    if key == "x" {
                        return Ok(true);
                    }
                    t.field
                        .select(head, if key == "delete" { right } else { left });
                }
                t.replace(None, "", false, None);
            }
            (true, "z" | "y") => {
                let (from, to) = if shift || key == "y" {
                    (&mut t.redo, &mut t.undo)
                } else {
                    (&mut t.undo, &mut t.redo)
                };
                if let Some(old) = from.pop() {
                    to.push(std::mem::take(&mut t.field.value));
                    t.field.set(&old);
                    t.field.select(old.len(), old.len());
                }
            }
            (false, "enter") => t.replace(None, "\n", false, None),
            _ => return Ok(false),
        }
        self.update_text()?;
        Ok(true)
    }
}
impl WorkspaceWindow {
    pub(super) fn begin_text(&self, id: TabId, p: XY, extend: bool, cx: &mut Cx) -> Result<()> {
        let e = &mut pic_mut(cx, id).editor;
        if let Some(t) = &e.text {
            if e.grab_text(e.stage.project(p)) {
                e.gesture = Some(Gesture::MoveText(p, t.object.position));
                return Ok(());
            }
            if gestures::inside(e.layout()?.bounds, p) {
                let at = e.text_hit(p)?;
                let anchor = if extend { t.field.anchor() } else { at };
                let t = e.text.as_mut().unwrap();
                t.field.select(anchor, at);
                t.reset_caret();
                e.gesture = Some(Gesture::SelectText(anchor));
                return Ok(());
            }
            e.accept()?;
        }
        let mut d = e.base.clone().unwrap();
        let hit = d.layers().iter().rev().find_map(|l| {
            if let LayerKind::Text(obj) = l.kind()
                && l.visible()
                && !l.locked()
            {
                let layout = l.text_layout().ok()?;
                if gestures::inside(layout.bounds, p) {
                    return Some((l.id(), obj.clone(), layout.hit_test(p.0, p.1)));
                }
            }
            None
        });
        let (layer, object, at, original) = if let Some((layer, obj, at)) = hit {
            d.select(layer)?;
            (layer, obj.clone(), at, Some(obj))
        } else {
            let object = TextObject {
                position: p,
                text: String::new(),
                ..e.options.font.clone()
            };
            let layer = d.add(tr("文字"), LayerKind::Text(object.clone()));
            (layer, object, 0, None)
        };
        d.layer(layer)?.text_layout()?;
        e.options.font = object.clone();
        e.options.font.text.clear();
        e.options.color = object.color;
        let mut field = Field::default();
        field.set(&object.text);
        field.select(at, at);
        let owner = cx.weak_entity();
        let focus = self.focus.clone();
        let input = cx.new(|_| PictureTextInput { owner, id, focus });
        let e = &mut pic_mut(cx, id).editor;
        e.text = Some(Box::new(Draft {
            field,
            object,
            original,
            layer,
            input,
            at: Instant::now(),
            blink: None,
            undo: vec![],
            redo: vec![],
            composition: None,
        }));
        e.gesture = Some(Gesture::SelectText(at));
        e.set_draft(d);
        Ok(())
    }
    pub(super) fn inline_key(
        &mut self,
        id: TabId,
        ev: &gpui::KeyDownEvent,
        w: &mut Window,
        cx: &mut Cx,
    ) -> bool {
        let k = &ev.keystroke;
        let ctrl = k.modifiers.control && !k.modifiers.alt;
        let key = k.key.as_str();
        let f = &pic(cx, id).editor.text.as_ref().unwrap().field;
        if f.is_composing() {
            return false;
        }
        if ctrl && key == "s" {
            self.notify(tr("请先确认或取消文字编辑"), cx);
            return true;
        }
        if ctrl && matches!(key, "c" | "x") && !f.selected.is_empty() {
            let text = f.value[f.selected.clone()].to_string();
            state(cx).next_copy();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        let clip = (ctrl && key == "v").then(|| clipboard_text(cx)).flatten();
        let e = &mut pic_mut(cx, id).editor;
        let rev = e.revision;
        let result = e.text_key(key, ctrl, k.modifiers.shift, clip);
        if matches!(result, Ok(false)) {
            return false;
        }
        finish(id, rev, result.map(|_| ()), cx);
        w.notify_text_input_changed(&self.focus);
        true
    }
    /// 跨窗后更换 IME 端点，旧窗口迟到的预编辑消息不能修改新草稿。
    pub(super) fn prepare_text(&self, id: TabId, w: &Window, cx: &mut Cx) {
        let Some(t) = &pic(cx, id).editor.text else {
            return;
        };
        if t.input.read(cx).owner.entity_id() != cx.entity_id() {
            let owner = cx.weak_entity();
            let focus = self.focus.clone();
            let input = cx.new(|_| PictureTextInput { owner, id, focus });
            pic_mut(cx, id).editor.text.as_mut().unwrap().input = input;
        }
        let animate = self.modal == Modal::None
            && self.closing.is_none()
            && w.is_window_active()
            && w.is_visible()
            && !cx.reduce_motion()
            && !prefs(cx).reduce_motion;
        let t = pic_mut(cx, id).editor.text.as_mut().unwrap();
        if !animate || !t.field.selected.is_empty() || t.field.is_composing() {
            t.blink = None;
            return;
        }
        if t.blink.is_none() {
            let remaining = 530 - t.at.elapsed().as_millis() as u64 % 530;
            let task = cx.spawn(async move |_, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(remaining))
                    .await;
                cx.update(|cx| {
                    if let Some(t) = state(cx)
                        .sessions
                        .get_mut(&id)
                        .and_then(TabEntry::picture_mut)
                        .and_then(|p| p.editor.text.as_mut())
                    {
                        t.blink = None;
                        cx.notify(tab(cx, id).owner);
                    }
                });
            });
            pic_mut(cx, id).editor.text.as_mut().unwrap().blink = Some(task);
        }
    }
}
pub(super) fn paint(
    id: TabId,
    b: Bounds<Pixels>,
    focus: &FocusHandle,
    w: &mut Window,
    cx: &mut App,
) {
    let e = &pic(cx, id).editor;
    let Some(t) = &e.text else { return };
    let Ok(l) = e.layout() else { return };
    let s = &e.stage;
    let Some(r) = e.text_rect() else { return };
    stage::contour(w, &r.corners().map(|p| s.project(p)), true, true);
    let project = |p| s.project(l.local_to_doc.map(p));
    let f = &t.field;
    for rect in l.selection_rects(f.selected.clone()) {
        let mut path = gpui::PathBuilder::fill();
        let [a, b, c, d] = rect.corners().map(project);
        path.move_to(a);
        path.line_to(b);
        path.line_to(c);
        path.line_to(d);
        path.close();
        if let Ok(path) = path.build() {
            w.paint_path(path, rgba(0x3486ff70));
        }
    }
    if let Some(marked) = &f.marked {
        for rect in l.selection_rects(marked.clone()) {
            stage::contour(
                w,
                &[
                    project((rect.x, rect.bottom())),
                    project((rect.right(), rect.bottom())),
                ],
                false,
                false,
            );
        }
    }
    if f.selected.is_empty()
        && (t.blink.is_none() || (t.at.elapsed().as_millis() / 530).is_multiple_of(2))
    {
        let rect = l.caret_rect(f.head());
        stage::contour(
            w,
            &[project((rect.x, rect.y)), project((rect.x, rect.bottom()))],
            false,
            false,
        );
    }
    let input = t.input.clone();
    if input.read(cx).owner.upgrade().is_some_and(|v| {
        let v = v.read(cx);
        v.modal == Modal::None
            && v.closing.is_none()
            && v.brush.is_none()
            && v.nav.reading() == Some(id)
    }) {
        w.handle_input(focus, ElementInputHandler::new(b, input), cx);
    }
}
impl EntityInputHandler for PictureTextInput {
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
        pic(cx, self.id).editor.caret(i)
    }
    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let a = self.get(cx)?;
        let e = &pic(cx, self.id).editor;
        let i = e.text_hit(e.stage.inverse(p)).ok()?;
        Some(a.field.units(0..i).end)
    }
}
