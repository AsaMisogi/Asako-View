//! 备注属于标签，不复用便签、正文缓冲或侧栏。按本页的实际排版命中 UTF-8 边界。
use super::*;
use gpui::{HighlightStyle, StyledText};
type Cx<'a> = Context<'a, WorkspaceWindow>;
const BAR: f32 = 34.;
const NOTES: f32 = 134.;
fn warning(reader: &Reader, page: usize) -> Option<&'static str> {
    if reader.busy {
        return Some(tr("正在生成原版式…"));
    }
    if reader.copy.mode != Mode::Native {
        return None;
    }
    let deck = &reader.copy.info;
    let slide = &deck.slides[page];
    if let Some(w) = slide.warnings.first() {
        return Some(match w {
            Warning::Image => tr("部分图片无法显示"),
            Warning::Object => tr("部分对象仅显示占位框"),
            Warning::Damaged => tr("本页部分内容无法读取"),
            Warning::Glyph => tr("系统字体缺少部分字符"),
            Warning::Limit => tr("部分内容超出读取上限"),
        });
    }
    deck.legacy.then(|| tr("旧版演示文稿 · 基础预览"))
}
impl WorkspaceWindow {
    pub(crate) fn toggle_notes(&mut self, id: TabId, cx: &mut Cx) {
        // 源文字或沉浸全屏不承载备注，不把临时隐藏当成关闭。
        if self.app_fullscreen() || self.deck_bar(id, cx).is_none() {
            return;
        }
        if let Some(deck) = edit(cx, id).deck.as_mut() {
            let open = !deck.open;
            deck.restore_notes(open);
            self.remember_panel("presentation_notes_open", open, cx);
            cx.notify();
        }
    }
    fn deck_bar<'a>(&self, id: TabId, cx: &'a App) -> Option<&'a Reader> {
        if self.clean {
            return None;
        }
        let s = app(cx).sessions.get(&id)?.pdf()?;
        s.deck.as_ref().filter(|_| !s.source.active)
    }
    // 普通窗口的政策尺寸供 ChromeSpec 反求；命中与绘制均消费原生提交的同一进度。
    pub(crate) fn deck_insets(&self, id: TabId, cx: &App) -> (f32, f32) {
        if self.app_fullscreen() {
            return (0., 0.);
        }
        self.deck_bar(id, cx).map_or((0., 0.), |r| {
            let s = doc(cx, id);
            let top = if warning(r, s.current_at(&s.displayed())).is_some() {
                BAR
            } else {
                0.
            };
            (top, BAR + if r.open { NOTES } else { 0. })
        })
    }
    pub fn deck_top(&self, id: TabId, cx: &App) -> f32 {
        self.deck_insets(id, cx).0 * self.frame.open()
    }
    pub(crate) fn deck_bottom(&self, id: TabId, cx: &App) -> f32 {
        self.deck_insets(id, cx).1 * self.frame.open()
    }
    pub fn deck_height(&self, id: TabId, cx: &App) -> f32 {
        let (top, bottom) = self.deck_insets(id, cx);
        (top + bottom) * self.frame.open()
    }
    fn deck_actions(&self, id: TabId, reader: &Reader, cx: &Cx) -> Div {
        let t = theme(cx);
        let mut buttons = row().gap_1().min_w_0().overflow_hidden();
        for (mode, available) in [
            (Mode::Native, true),
            (Mode::PowerPoint, reader.ppt),
            (Mode::LibreOffice, reader.lo),
        ] {
            if !available || reader.busy || reader.copy.mode == mode {
                continue;
            }
            buttons = buttons.child(
                row()
                    .id((mode.label(), id))
                    .min_w_0()
                    .truncate()
                    .h(px(26.))
                    .px_2()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(t.accent)
                    .hover(move |d| d.bg(t.soft))
                    .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                    .child(mode.label())
                    .on_click(cx.listener(move |this, _, w, cx| this.enhance(id, mode, w, cx))),
            );
        }
        buttons
    }
    pub fn deck_reader(
        &self,
        id: TabId,
        v: &ViewportState,
        w: &Window,
        cx: &Cx,
    ) -> gpui::AnyElement {
        let s = doc(cx, id);
        let page = s.current_at(v);
        let count = s.meta.pages.len();
        let progress = format!("{} / {count}", page + 1);
        let mut paper = self.reader(id, v, w, cx);
        if self.app_fullscreen() {
            return paper.into_any_element();
        }
        // 备注栏折叠、隐藏或分屏时也能对照课件页码。浮条占用底边时才让开，
        // 没有额外命中层，拖动画布经过读数不会被截断。
        if s.deck.is_some() && !s.source.active {
            let rise = self.hud_for(id).opacity() * 64.;
            paper = paper.child(
                row()
                    .absolute()
                    .bottom(px(12. + rise))
                    .right(px(14.))
                    .h(px(24.))
                    .px(px(9.))
                    .rounded_full()
                    .bg(rgba(0x18202bc4))
                    .font_family(mono_family(cx))
                    .text_size(ui_size(12.))
                    .text_color(rgb(0xffffff))
                    .whitespace_nowrap()
                    .child(progress.clone()),
            );
        }
        let open = self.frame.open();
        if open == 0. {
            return paper.into_any_element();
        }
        let Some(reader) = self.deck_bar(id, cx) else {
            return paper.into_any_element();
        };
        let t = theme(cx);
        let slide = &reader.copy.info.slides[page];
        let message = warning(reader, page);
        // 警告、纸面与备注共用本栏已扣除导航轨的实际宽度，不让长备注把轨道挤到栏外。
        let mut content = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(s.dimensions.0 as f32))
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .text_size(ui_size(12.))
            .text_color(t.muted);
        if let Some(msg) = message {
            content = content.child(
                row()
                    .px_3()
                    .h(px(BAR * open))
                    .overflow_hidden()
                    .opacity(open)
                    .flex_none()
                    .gap_2()
                    .bg(t.surface)
                    .border_b_1()
                    .border_color(t.line)
                    .child(icon("presentation", 16.).text_color(t.accent))
                    .child(div().flex_1().truncate().child(msg))
                    .child(self.deck_actions(id, reader, cx)),
            );
        }
        let notes = &slide.notes;
        let has = !notes.is_empty();
        let nav = |cmd, glyph, hint, enabled: bool| {
            row()
                .id((glyph, id))
                .size(px(24.))
                .flex_none()
                .rounded_md()
                .justify_center()
                .child(icon(glyph, 14.))
                .aria_label(hint)
                .when(!enabled, |r| r.opacity(0.35))
                .when(enabled, |r| {
                    r.cursor_pointer()
                        .hover(move |d| d.bg(t.soft))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.focus_pane(id, w, cx);
                            if this.nav.reading() == Some(id) {
                                this.act(cmd, w, cx);
                            }
                        }))
                })
        };
        let mut bar = row()
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu))
            .px_2()
            .h(px(BAR * open))
            .overflow_hidden()
            .opacity(open)
            .flex_none()
            .border_t_1()
            .border_color(t.line)
            .bg(t.surface)
            .gap_2()
            .child(
                row()
                    .flex_none()
                    .text_color(t.ink)
                    .child(nav(Cmd::Prev, "prev", tr("上一页|PageUp"), page > 0))
                    .child(
                        row()
                            .id(("deck-page", id))
                            .h(px(24.))
                            .px_1()
                            .rounded_md()
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .font_family(mono_family(cx))
                            .text_size(ui_size(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.accent)
                            .hover(move |d| d.bg(t.soft))
                            .child(progress)
                            .tooltip(|_, cx| {
                                cx.new(|_| Tip::text(format!("{} · Ctrl+G", tr("跳页"))))
                                    .into()
                            })
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.focus_pane(id, w, cx);
                                if this.nav.reading() == Some(id) {
                                    this.act(Cmd::Go, w, cx);
                                }
                            })),
                    )
                    .child(nav(
                        Cmd::Next,
                        "next",
                        tr("下一页|PageDown"),
                        page + 1 < count,
                    )),
            )
            .child(
                row()
                    .id(("speaker", id))
                    .map(|b| {
                        #[cfg(all(test, windows))]
                        let b = book_position::probe(b, book_position::Probe::Speaker);
                        b
                    })
                    .relative()
                    .map(smoke_ui!(app(cx).isolated(), |r| r
                        .child(self.probe_exact(smoke::SPEAKER))))
                    .gap_2()
                    .h(px(26.))
                    .px_2()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(move |d| d.bg(t.soft))
                    .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                    .text_color(if reader.open { t.accent } else { t.ink })
                    .child(div().rounded_full().size(px(6.)).bg(if has {
                        t.accent
                    } else {
                        t.line
                    }))
                    .min_w_0()
                    .child(div().truncate().child(tr("演讲者备注")))
                    .child(if reader.open { "⌄" } else { "⌃" })
                    .on_click(cx.listener(move |v, _, _, cx| v.toggle_notes(id, cx))),
            )
            .child(div().flex_1().truncate().child(if slide.hidden {
                tr("隐藏页")
            } else if !has && !reader.open {
                tr("本页无备注")
            } else {
                ""
            }));
        if message.is_none() {
            bar = bar.child(self.deck_actions(id, reader, cx))
        }
        if reader.open && has {
            bar = bar.child(
                row()
                    .id(("copy-notes", id))
                    .cursor_pointer()
                    .px_2()
                    .child(tr("复制"))
                    .hover(move |r| r.text_color(t.accent))
                    .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let d = doc(cx, id).deck.as_ref().unwrap();
                        let text = d
                            .selected(page)
                            .unwrap_or_else(|| d.copy.info.slides[page].notes.clone());
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                        this.notify(tr("已复制选中文字"), cx);
                    })),
            )
        }
        content = content
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .overflow_hidden()
                    .child(paper),
            )
            .child(bar);
        let t = reading_theme(cx);
        if reader.open && !has {
            return content
                .child(
                    div()
                        .h(px(NOTES * open))
                        .opacity(open)
                        .flex_none()
                        .bg(t.surface)
                        .px_4()
                        .py_2()
                        .child(tr("本页无备注")),
                )
                .into_any_element();
        }
        if reader.open {
            let Selection {
                page: p,
                anchor: a,
                head: b,
                ..
            } = reader.selection;
            let range = a.min(b)..a.max(b);
            let selected = p == page && a != b && notes.get(range.clone()).is_some();
            let text = StyledText::new(notes.clone()).with_highlights(
                selected.then_some((
                    range,
                    HighlightStyle {
                        background_color: Some(
                            t.reading
                                .map_or(mix(t.surface, t.accent, 0.28), |p| p.selection)
                                .into(),
                        ),
                        ..Default::default()
                    },
                )),
            );
            let layout = text.layout().clone();
            let hit = move |pt| layout.index_for_position(pt).unwrap_or_else(|i| i);
            content = content.child(
                div()
                    .id(("notes-scroll", id * 4096 + page))
                    .relative()
                    .map(smoke_ui!(app(cx).isolated(), |r| r
                        .child(self.probe_exact(smoke::NOTES))))
                    .h(px(NOTES * open))
                    .opacity(open)
                    .flex_none()
                    .bg(t.surface)
                    .overflow_y_scroll()
                    .px_4()
                    .pt_1()
                    .pb_3()
                    .text_color(t.ink)
                    .text_size(ui_size(14.))
                    .line_height(px(23.))
                    .cursor_text()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener({
                            let hit = hit.clone();
                            move |_, e: &gpui::MouseDownEvent, _, cx| {
                                let s = edit(cx, id);
                                s.selection.clear();
                                let d = s.deck.as_mut().unwrap();
                                let notes = &d.copy.info.slides[page].notes;
                                let index = notes.floor_char_boundary(hit(e.position));
                                let (anchor, head) = if e.click_count >= 2 {
                                    (0, notes.len())
                                } else {
                                    (index, index)
                                };
                                d.selection = Selection {
                                    page,
                                    anchor,
                                    head,
                                    focused: true,
                                };
                                cx.notify();
                                cx.stop_propagation()
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(move |_, e: &gpui::MouseMoveEvent, _, cx| {
                        if e.pressed_button == Some(MouseButton::Left) {
                            let d = edit(cx, id).deck.as_mut().unwrap();
                            if d.selection.page == page {
                                d.selection.head = d.copy.info.slides[page]
                                    .notes
                                    .floor_char_boundary(hit(e.position));
                                cx.notify()
                            }
                        }
                    }))
                    .child(text),
            )
        }
        content.into_any_element()
    }
}
