//! 单行输入共用系统 IME 桥。GPUI / Windows 报 UTF-16 偏移，Rust 切片用 UTF-8 字节。
//! 组合串只替换带标记的区间，回车在候选词确认期间不能同时触发命令。
use super::*;
use gpui::{ClipboardItem, ElementInputHandler, EntityInputHandler, TextRun, UTF16Selection, fill};
use std::ops::Range;

// 隐藏窗测试注入文本，不碰系统剪贴板，也不绕过 Ctrl+V 的按键路由。
#[cfg(test)]
pub(crate) struct TestClipboard(pub String);
#[cfg(test)]
impl gpui::Global for TestClipboard {}

/// 真窗回归只替换最后的系统写入端，不污染用户剪贴板，命令、序号和 GPUI 载荷照常执行。
pub(crate) fn copy_text(cx: &mut App, text: String) {
    state(cx).next_copy();
    let item = ClipboardItem::new_string(text);
    #[cfg(test)]
    if cx.try_global::<TestClipboard>().is_some() {
        cx.set_global(TestClipboard(item.text().unwrap()));
        return;
    }
    cx.write_to_clipboard(item);
}

pub(crate) fn clipboard_text(cx: &App) -> Option<String> {
    #[cfg(test)]
    if let Some(value) = cx.try_global::<TestClipboard>() {
        return Some(value.0.clone());
    }
    cx.read_from_clipboard().and_then(|item| item.text())
}

#[derive(Default)]
pub struct Field {
    pub value: String,
    pub(crate) selected: Range<usize>,
    /// 区间始终升序，保留活动端以便向左拖选、Shift 扩选和跟随滚动。
    pub(crate) reversed: bool,
    offset: Pixels,
    pub(crate) marked: Option<Range<usize>>,
    line: Option<(gpui::ShapedLine, Point<Pixels>)>,
}
pub(crate) fn byte(text: &str, n: usize) -> usize {
    let mut pos = 0;
    for (i, ch) in text.char_indices() {
        if pos >= n {
            return i;
        }
        pos += ch.len_utf16();
    }
    text.len()
}
impl Field {
    /// 冒烟使用本帧真正排出的文字坐标，而非猜输入框相对于窗口的固定位置。
    #[cfg(any(test, feature = "smoke"))]
    pub fn field_point(&self, byte: usize) -> Option<Point<Pixels>> {
        let (line, origin) = self.line.as_ref()?;
        Some(*origin + point(line.x_for_index(byte), px(11.)))
    }
    pub(crate) fn select(&mut self, anchor: usize, head: usize) {
        self.selected = self.clamped(anchor.min(head)..anchor.max(head));
        self.reversed = head < anchor;
    }
    pub(crate) fn head(&self) -> usize {
        if self.reversed {
            self.selected.start
        } else {
            self.selected.end
        }
    }
    pub(crate) fn anchor(&self) -> usize {
        if self.reversed {
            self.selected.end
        } else {
            self.selected.start
        }
    }
    pub(crate) fn at(&self, p: Point<Pixels>) -> Option<usize> {
        let (line, origin) = self.line.as_ref()?;
        Some(
            self.value
                .floor_char_boundary(line.closest_index_for_x(p.x - origin.x)),
        )
    }
    pub fn is_composing(&self) -> bool {
        self.marked.is_some()
    }
    pub(crate) fn index(&self, r: Range<usize>) -> Range<usize> {
        self.clamped(byte(&self.value, r.start)..byte(&self.value, r.end))
    }
    fn clamped(&self, r: Range<usize>) -> Range<usize> {
        let start = self.value.floor_char_boundary(r.start);
        start..self.value.floor_char_boundary(r.end).max(start)
    }
    pub(crate) fn units(&self, r: Range<usize>) -> Range<usize> {
        let r = self.clamped(r);
        self.value[..r.start].encode_utf16().count()..self.value[..r.end].encode_utf16().count()
    }
    pub fn set(&mut self, text: &str) {
        self.value = text.to_owned();
        self.marked = None;
        self.select(0, text.len());
    }
    pub(crate) fn insert(&mut self, r: Option<Range<usize>>, text: &str) -> usize {
        let range = r
            .map(|r| self.index(r))
            .or_else(|| self.marked.take())
            .unwrap_or(self.selected.clone());
        let range = self.clamped(range);
        let start = range.start;
        self.value.replace_range(range, text);
        let end = start + text.len();
        self.select(end, end);
        self.marked = None;
        start
    }
}
impl Field {
    pub(crate) fn edit(&mut self, key: &str, ctrl: bool, w: &Window, cx: &mut App) -> bool {
        let sel = self.clamped(self.selected.clone());
        let text = &self.value;
        let prev = text[..sel.start]
            .char_indices()
            .next_back()
            .map_or(0, |p| p.0);
        let next = text[sel.end..]
            .chars()
            .next()
            .map_or(sel.end, |c| sel.end + c.len_utf8());
        match key {
            "a" if ctrl => self.select(0, text.len()),
            "c" | "x" if ctrl => {
                state(cx).next_copy();
                cx.write_to_clipboard(ClipboardItem::new_string(text[sel].to_string()));
                if key == "x" {
                    self.insert(None, "");
                }
            }
            "v" if ctrl => {
                if let Some(s) = clipboard_text(cx) {
                    self.insert(None, &s.replace(['\n', '\r'], ""));
                }
            }
            "left" | "right" | "home" | "end" => {
                let extend = w.modifiers().shift;
                let pos = text.floor_char_boundary(self.head());
                let n = match key {
                    "left" if !extend && !sel.is_empty() => sel.start,
                    "right" if !extend && !sel.is_empty() => sel.end,
                    "left" => text[..pos].char_indices().next_back().map_or(0, |(i, _)| i),
                    "right" => text[pos..]
                        .chars()
                        .next()
                        .map_or(pos, |ch| pos + ch.len_utf8()),
                    "home" => 0,
                    _ => text.len(),
                };
                self.select(if extend { self.anchor() } else { n }, n);
            }
            "backspace" | "delete" => {
                if sel.is_empty() {
                    self.selected = if key == "backspace" {
                        prev..sel.start
                    } else {
                        sel.end..next
                    };
                }
                self.insert(None, "");
            }
            _ => return false,
        }
        true
    }
}
impl WorkspaceWindow {
    pub fn typing(&self) -> bool {
        if self.modal == Modal::Export {
            return self.output.has_range();
        }
        self.brush.is_some()
            || self.studio_typing()
            || self.paper_typing()
            || (self.modal == Modal::Settings
                && self.settings_page == SettingsPage::Workbench
                && self.bench.naming.is_some())
            || self.market_visible()
            || self.font_picker.is_some()
            || matches!(
                self.modal,
                Modal::Rename
                    | Modal::Favorites
                    | Modal::Workspaces
                    | Modal::Page
                    | Modal::AllTabs
                    | Modal::Group(_)
                    | Modal::Palette
                    | Modal::Search
                    | Modal::PdfPanel(pdf_edit::Menu::Export | pdf_edit::Menu::Header)
                    | Modal::Note(_)
                    | Modal::FlowNote(_)
                    | Modal::PictureParam
                    | Modal::PictureMenu(picture::Tool::Slides | picture::Tool::FreeRotate, _)
                    | Modal::Syntax(Some(_))
                    | Modal::BatchName(_)
            )
    }
    pub fn editor(&self, placeholder: &'static str, cx: &Context<Self>) -> Div {
        // 调色时底层图片文字框只显示原草稿，不与色值输入争用 IME 或选区。
        if let Some(d) = &self.brush {
            return self.field_editor(placeholder, &d.previous, false, cx);
        }
        self.field_editor(placeholder, &self.field, self.typing(), cx)
    }
    pub(crate) fn field_editor(
        &self,
        placeholder: &'static str,
        field: &Field,
        active: bool,
        cx: &Context<Self>,
    ) -> Div {
        self.single_line(
            placeholder,
            field,
            active && self.searches.active.is_none(),
            None,
            cx,
        )
    }
    /// 绘制、横向滚动、拖选和系统输入共用一个端点；只写回本次绘制所对应的字段。
    pub(crate) fn single_line(
        &self,
        placeholder: &'static str,
        field: &Field,
        active: bool,
        target: Option<SearchTarget>,
        cx: &Context<Self>,
    ) -> Div {
        let entity = cx.entity();
        let focus = self.input_focus(target).clone();
        let head = field.head();
        let offset = field.offset;
        let selected = field.selected.clone();
        let text = field.value.clone();
        let t = theme(cx);
        div()
            .flex_1()
            .min_w_0()
            .h(px(25.))
            .overflow_hidden()
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &gpui::MouseDownEvent, w, cx| {
                    if let Some(key) = target {
                        this.focus_search(key, w, cx);
                    } else if !this.typing() && this.find_open(cx) {
                        this.finish_block(cx);
                        this.modal = Modal::Search;
                    }
                    w.focus(this.input_focus(target), cx);
                    let field = this.input_field_mut(target);
                    if !field.is_composing()
                        && let Some(pos) = field.at(e.position)
                    {
                        if e.click_count >= 2 {
                            field.select(0, field.value.len());
                        } else {
                            let anchor = if e.modifiers.shift {
                                field.anchor()
                            } else {
                                pos
                            };
                            field.select(anchor, pos);
                            this.drag = Some(Drag::Field(anchor));
                        }
                        w.notify_text_selection_changed(this.input_focus(target));
                    }
                    cx.notify();
                    cx.stop_propagation();
                }),
            )
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |b, _, w, cx| {
                        if active {
                            w.handle_input(&focus, ElementInputHandler::new(b, entity.clone()), cx);
                        }
                        let empty = text.is_empty();
                        let display = if empty { placeholder.to_string() } else { text };
                        let run = TextRun {
                            len: display.len(),
                            font: w.text_style().font(),
                            color: if empty { t.muted } else { t.ink }.into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let line = w.text_system().shape_line(
                            display.into(),
                            px(13. * window_prefs(w, cx).ui_font_scale),
                            &[run],
                            None,
                        );
                        let end = line.x_for_index(selected.end);
                        let start = line.x_for_index(selected.start);
                        let caret = line.x_for_index(head);
                        // 横向长词只在光标走出可视范围时滚动。若每帧强制把光标贴到右边，
                        // 向左拖选时整行会突然回跳，使鼠标下的字不断变化。
                        let offset = if active {
                            let width = (b.size.width - px(2.)).max(px(0.));
                            offset
                                .max(caret - width)
                                .min(caret)
                                .min(line.width - width)
                                .max(px(0.))
                        } else {
                            px(0.)
                        };
                        let origin = b.origin - point(offset, px(0.));
                        if active && !selected.is_empty() {
                            w.paint_quad(fill(
                                Bounds::new(
                                    origin + point(start, px(2.)),
                                    size(end - start, px(21.)),
                                ),
                                mix(t.soft, t.accent, 0.28),
                            ));
                        }
                        let _ = line.paint(origin, px(25.), gpui::TextAlign::Left, None, w, cx);
                        if active {
                            w.paint_quad(fill(
                                Bounds::new(origin + point(caret, px(4.)), size(px(1.5), px(17.))),
                                t.accent,
                            ));
                        }
                        if target.is_some() || active || entity.read(cx).brush.is_none() {
                            entity.update(cx, |this, _| {
                                let field = this.input_field_mut(target);
                                field.offset = offset;
                                field.line = Some((line, origin));
                            });
                        }
                    },
                )
                .size_full(),
            )
    }
    pub fn drag_field(&mut self, anchor: usize, pos: Point<Pixels>, w: &mut Window) {
        let target = self.searches.active;
        if target.is_some() || self.typing() {
            let field = self.input_field_mut(target);
            if let Some(head) = field.at(pos) {
                field.select(field.value.floor_char_boundary(anchor), head);
                w.notify_text_selection_changed(self.input_focus(target));
            }
        }
    }
    pub fn edit_key(&mut self, key: &str, ctrl: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.field.marked.is_some() {
            return;
        }
        match key {
            "up" | "down" | "left" | "right" | "enter"
                if matches!(self.modal, Modal::PictureMenu(picture::Tool::FreeRotate, _)) =>
            {
                self.rotation_key(key, w.modifiers().shift, cx);
            }
            _ if self.field.edit(key, ctrl, w, cx) => {
                if matches!(key, "backspace" | "delete") {
                    self.choice = 0;
                    if self.modal == Modal::AllTabs {
                        self.tab_ui.results.set_offset(Default::default());
                    }
                }
            }
            "enter" | "up" | "down" if matches!(self.modal, Modal::AllTabs | Modal::Group(_)) => {
                self.tab_panel_key(key, w, cx)
            }
            "enter" if self.market_visible() => self.explore(cx),
            "enter" if matches!(self.modal, Modal::PictureMenu(picture::Tool::Slides, _)) => {
                self.apply_slides(false, cx)
            }
            "enter" if matches!(self.modal, Modal::Syntax(Some(_))) => self.apply_syntax_color(cx),
            "enter" if self.modal == Modal::Workspaces => self.save_workspace_name(cx),
            "enter" if self.modal == Modal::Favorites => self.save_group(cx),
            "enter" if matches!(self.modal, Modal::FlowNote(_)) => {
                self.act(Cmd::Flow(flow_notes::Action::Save), w, cx)
            }
            "enter" if matches!(self.modal, Modal::Note(_)) => {
                self.act(Cmd::Mark(annotations::Annotate::Save), w, cx)
            }
            "enter" if self.modal == Modal::Page => self.submit_page(w, cx),
            "enter" if self.modal == Modal::Search => {
                self.act(Cmd::NextHit(w.modifiers().shift), w, cx)
            }
            "enter" | "up" | "down" if self.modal == Modal::Palette => {
                let commands = self.commands(cx);
                let n = commands.len();
                if n != 0 {
                    if key == "enter" {
                        self.act(commands[self.choice.min(n - 1)].0, w, cx);
                    } else {
                        self.choice = (self.choice + if key == "up" { n - 1 } else { 1 }) % n;
                    }
                }
            }
            _ => return,
        }
        self.invalidate_draft(cx);
        w.notify_text_input_changed(&self.focus);
        cx.notify();
        cx.stop_propagation();
    }
    /// 三条编辑通道（按键、粘贴/提交、IME 组合串）共用这条失效路径。
    /// 确认输入时清掉旧高亮并安排检索；输入法仍在组词时不搜索未提交的拼音。
    fn commit_input(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.searches.active {
            self.search_changed(key, cx);
        } else {
            self.invalidate_draft(cx);
        }
    }
    fn invalidate_draft(&mut self, cx: &mut Context<Self>) {
        if self.modal == Modal::Rename
            && let Some(d) = &mut self.rename
        {
            d.error = None;
            return;
        }
        if self.brush.is_some() {
            return self.brush_input();
        }
        if self.paper_typing() {
            return self.paper_input();
        }
        self.studio_input(cx);
        self.stage_note(cx);
        self.stage_flow(cx);
        if self.font_picker.is_some() {
            self.scroll_motion = None;
            self.fonts_scroll.set_offset(Default::default());
        }
        if self.modal == Modal::Search && !self.field.is_composing() {
            self.update_find(cx);
        }
    }
}
impl DocumentSession {
    pub(crate) fn accepts_search(
        &self,
        owner: gpui::EntityId,
        book: DocumentId,
        generation: u64,
    ) -> bool {
        self.visible
            && self.owner == owner
            && self.meta.id == book
            && self.search.pending
            && self.search_generation == generation
    }
    pub(crate) fn show_hit(&mut self) {
        let start = self.displayed();
        let Some(hit) = self.search.hits.get(self.search.index) else {
            return;
        };
        // 搜索命中的页可能不在当前对开，先切行再按字框定位。
        let page = hit.page;
        let rect = hit.rects.first().copied().filter(|r| r.valid());
        let Some(r) = rect.filter(|_| page < self.meta.pages.len() && self.valid_viewport()) else {
            self.source.target = None;
            self.jump(page);
            return;
        };
        if self.source.active {
            let first = self.search.hits.partition_point(|h| h.page < page);
            self.source.target = Some((page, self.search.index.saturating_sub(first)));
            self.source.destination = Some(page);
            self.source.flow.scroll(page);
            self.jump(page);
            return;
        }
        self.focus_page(page);
        let z = self.view.zoom();
        let p = self.layout.page_rect(page, z);
        let r = self.layout.rotation(page).rect(r, self.meta.pages[page]);
        let y = p.y + r.y * z - self.dimensions.1 * 0.28;
        let x = p.x + (r.x + r.width / 2.) * z - self.dimensions.0 / 2.;
        if !x.is_finite() || !y.is_finite() {
            self.jump(page);
            return;
        }
        self.view.scroll_y = y;
        self.view.scroll_x = x;
        self.constrain();
        self.animate_to(start);
        self.advance();
    }
}

impl EntityInputHandler for WorkspaceWindow {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.current_field().index(r);
        *actual = Some(self.current_field().units(range.clone()));
        self.current_field().value.get(range).map(Into::into)
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self
                .current_field()
                .units(self.current_field().selected.clone()),
            reversed: self.current_field().reversed,
        })
    }
    fn set_selected_text_range(&mut self, r: Range<usize>, w: &mut Window, cx: &mut Context<Self>) {
        let r = self.current_field().index(r);
        self.current_field_mut().selected = r;
        self.current_field_mut().reversed = false;
        w.notify_text_selection_changed(self.input_focus(self.searches.active));
        cx.notify();
    }
    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.current_field().value.encode_utf16().count())
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.current_field()
            .marked
            .clone()
            .map(|r| self.current_field().units(r))
    }
    fn unmark_text(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.current_field_mut().marked = None;
        self.commit_input(cx);
        w.notify_text_input_changed(self.input_focus(self.searches.active));
        cx.notify();
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if app(cx).blocked() || !self.input_live(w) {
            return;
        }
        self.current_field_mut()
            .insert(r, &text.replace(['\n', '\r'], ""));
        if self.searches.active.is_none() {
            self.choice = 0;
            if self.modal == Modal::AllTabs {
                self.tab_ui.results.set_offset(Default::default());
            }
        }
        self.commit_input(cx);
        w.notify_text_input_changed(self.input_focus(self.searches.active));
        cx.notify();
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if app(cx).blocked() || !self.input_live(w) {
            return;
        }
        let start = self.current_field_mut().insert(r, text);
        self.current_field_mut().marked = (!text.is_empty()).then_some(start..start + text.len());
        if let Some(r) = selection {
            self.current_field_mut()
                .select(start + byte(text, r.start), start + byte(text, r.end));
        }
        if self.searches.active.is_none() {
            self.choice = 0;
            if self.modal == Modal::AllTabs {
                self.tab_ui.results.set_offset(Default::default());
            }
        }
        self.commit_input(cx);
        w.notify_text_input_changed(self.input_focus(self.searches.active));
        cx.notify();
    }
    fn bounds_for_range(
        &mut self,
        r: Range<usize>,
        b: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (line, origin) = self.current_field().line.as_ref()?;
        let r = self.current_field().index(r);
        Some(Bounds::new(
            *origin + point(line.x_for_index(r.start), px(0.)),
            size(px(1.), b.size.height),
        ))
    }
    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let (line, origin) = self.current_field().line.as_ref()?;
        let n = line
            .closest_index_for_x(p.x - origin.x)
            .min(self.current_field().value.len());
        Some(self.current_field().units(0..n).end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reverse_selection_replaces_only_the_dragged_range() {
        let mut field = Field::default();
        field.set("一📚二");
        field.select(7, 3);
        assert_eq!(field.head(), 3);
        assert_eq!(field.anchor(), 7);
        assert_eq!(field.units(field.selected.clone()), 1..3);
        field.insert(None, "三");
        assert_eq!(field.value, "一三二");
    }
    #[test]
    fn find_ime_and_invalid_pdf_geometry() {
        let mut f = Field::default();
        f.set("中📚");
        assert_eq!(f.units(2..usize::MAX), 0..3);
        f.marked = Some(5..usize::MAX);
        f.insert(None, "文");
        assert_eq!(f.value, "中文");
        let mut s = test_session();
        for (page, x, w) in [
            (usize::MAX, 0., 400.),
            (1, f64::NAN, 400.),
            (0, 0., f64::INFINITY),
            (1, 0., 0.),
        ] {
            s.dimensions.0 = w;
            s.search.hits = vec![SearchMatch {
                page,
                rects: vec![TextRect {
                    x,
                    y: 0.,
                    width: 2.,
                    height: 1.,
                }],
            }];
            s.show_hit();
            assert!(s.view.scroll_x.is_finite() && s.view.scroll_y.is_finite());
        }
    }
    #[test]
    fn stale_answer_cannot_move_new_search() {
        let mut s = test_session();
        let owner = s.owner;
        s.search.pending = true;
        s.search_generation = 3;
        assert!(s.accepts_search(owner, DocumentId(1), 3));
        assert!(!s.accepts_search(owner, DocumentId(1), 2));
        assert!(!s.accepts_search(owner, DocumentId(2), 3));
        assert!(!s.accepts_search(2u64.into(), DocumentId(1), 3));
        s.visible = false;
        assert!(!s.accepts_search(owner, DocumentId(1), 3));
        s.visible = true;
        s.search = Search::default();
        assert!(!s.accepts_search(owner, DocumentId(1), 3));
    }
    #[test]
    fn ime_replaces_only_the_marked_span() {
        let mut f = Field::default();
        f.insert(None, "书📚页ma");
        assert_eq!(f.units(0..f.value.len()), 0..6);
        f.marked = Some(f.index(4..6));
        f.insert(None, "码");
        assert_eq!(f.value, "书📚页码");
    }
}
