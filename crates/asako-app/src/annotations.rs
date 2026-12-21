//! 划词、标注与撤销以文档为单位共享；会话只持有自己的选择区，拆窗时浮条跟着选区走。
//! 只写应用数据目录里的 annotations.toml，不打开原 PDF 的写句柄。
use super::*;
use asako_core::annotation::{Annotation, Color, Edit, LocalMark, Mark, Notebook, UndoRedoStack};
use gpui::Rgba;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Annotate {
    Highlight(Color),
    Underline,
    Strike,
    Note(Option<u64>),
    Save,
    Delete(u64),
    Undo,
    Redo,
    Locate(u64),
}
#[derive(Default)]
struct History {
    stack: UndoRedoStack,
    // 删除后仍可撤销恢复摘录，但删除的数据不再随标注文件落盘。
    removed: HashMap<u64, String>,
    next: u64,
}
#[derive(Default)]
pub struct Notes {
    path: Option<PathBuf>,
    notebook: Notebook,
    histories: HashMap<DocumentId, History>,
    error: Option<String>,
}
impl Notes {
    pub fn load(path: PathBuf) -> Self {
        match Notebook::load(&path) {
            Ok(notebook) => Self {
                path: Some(path),
                notebook,
                ..Default::default()
            },
            Err(e) => Self {
                error: Some(format!("本地标注读取失败，未覆盖原文件：{e}")),
                ..Default::default()
            },
        }
    }
    pub fn close(&mut self, id: DocumentId) {
        self.histories.remove(&id);
    }
    pub fn list(&self, meta: &DocumentMetadata) -> &[LocalMark] {
        self.notebook
            .books
            .get(&meta.path)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
    fn commit(
        &mut self,
        s: &DocumentSession,
        action: Annotate,
        note: Option<(Option<u64>, String)>,
    ) -> anyhow::Result<()> {
        use Annotate::*;
        if let Some(e) = &self.error {
            anyhow::bail!("{e}");
        }
        let items = self.notebook.books.entry(s.meta.path.clone()).or_default();
        let h = self.histories.entry(s.meta.id).or_default();
        let get = |id| {
            items
                .iter()
                .find(|m| m.annotation.id == id)
                .map(|m| m.annotation.clone())
                .ok_or_else(|| anyhow::anyhow!("标注已被删除"))
        };
        let edit = match action {
            Undo => h.stack.undo(),
            Redo => h.stack.redo(),
            Delete(id) => Some(Edit {
                before: Some(get(id)?),
                after: None,
            }),
            Save if matches!(note, Some((Some(_), _))) => {
                let Some((Some(id), text)) = note else {
                    unreachable!()
                };
                let old = get(id)?;
                let mut new = old.clone();
                if let Mark::Note { text: body, .. } = &mut new.mark {
                    *body = text;
                }
                Some(Edit {
                    before: Some(old),
                    after: Some(new),
                })
            }
            _ => {
                let sel = &s.selection;
                let Some((page, text)) = &sel.text else {
                    return Ok(());
                };
                let lines = &sel.lines;
                let Some(b) = lines.first() else {
                    return Ok(());
                };
                let (color, mark) = match action {
                    Highlight(c) => (c, Mark::Highlight(lines.clone())),
                    Underline => (Color::Sky, Mark::Underline(lines.clone())),
                    Strike => (Color::Rose, Mark::Strikeout(lines.clone())),
                    Save => (
                        Color::Amber,
                        Mark::Note {
                            position: (b.x, b.y),
                            text: note.unwrap().1,
                        },
                    ),
                    _ => return Ok(()),
                };
                h.next = 1 + h
                    .next
                    .max(items.iter().map(|m| m.annotation.id).max().unwrap_or(0));
                let excerpt = text.chars[sel.range.clone()]
                    .iter()
                    .map(|c| c.ch)
                    .filter(|c| !c.is_control())
                    .take(100)
                    .collect();
                h.removed.insert(h.next, excerpt);
                Some(Edit {
                    before: None,
                    after: Some(Annotation {
                        id: h.next,
                        page: *page,
                        color,
                        mark,
                    }),
                })
            }
        };
        let Some(edit) = edit else { return Ok(()) };
        if !matches!(action, Undo | Redo) {
            h.stack.record(edit.clone());
        }
        if let Some(before) = edit.before
            && let Some(i) = items.iter().position(|m| m.annotation.id == before.id)
        {
            h.removed.insert(before.id, items.remove(i).excerpt);
        }
        if let Some(annotation) = edit.after {
            let excerpt = h.removed.remove(&annotation.id).unwrap_or_default();
            items.push(LocalMark {
                annotation,
                excerpt,
            });
            items.sort_by_key(|m| (m.annotation.page, m.annotation.id));
        }
        // 仅在一次编辑完成后原子替换；拖选、缩放和键入备注期间绝不写盘。
        if let Some(path) = &self.path {
            self.notebook.save(path)?;
        }
        Ok(())
    }
}

fn tint(color: Color, alpha: u8) -> u32 {
    let ([r, g, b], _) = color.rgba();
    u32::from_be_bytes([r, g, b, alpha])
}
pub fn paint_marks(
    items: &[LocalMark],
    pages: std::ops::Range<usize>,
    z: f64,
    mut add: impl FnMut(usize, TextRect, u32),
) {
    let start = items.partition_point(|m| m.annotation.page < pages.start);
    for item in items[start..]
        .iter()
        .take_while(|m| m.annotation.page < pages.end)
    {
        let a = &item.annotation;
        match &a.mark {
            Mark::Highlight(lines) => {
                for &r in lines {
                    add(a.page, r, tint(a.color, (a.color.rgba().1 * 255.) as u8));
                }
            }
            Mark::Underline(lines) | Mark::Strikeout(lines) => {
                for &r in lines {
                    let y = r.y
                        + if matches!(a.mark, Mark::Underline(_)) {
                            r.height
                        } else {
                            r.height / 2.
                        };
                    add(
                        a.page,
                        TextRect {
                            y,
                            height: (1.7 / z).max(r.height * 0.04),
                            ..r
                        },
                        tint(a.color, 243),
                    );
                }
            }
            // 备注是可交互的页边图钉，在 note_pins 中用 GPUI 元素呈现。
            Mark::Note { .. } | Mark::Ink { .. } => {}
        }
    }
}

impl WorkspaceWindow {
    pub fn note_pins(&self, id: TabId, cx: &Context<Self>) -> Vec<impl IntoElement> {
        let s = doc(cx, id);
        let view = s.displayed();
        let z = view.zoom();
        let (width, height, _) = s.dimensions;
        let pages = s.layout.visible(view.scroll_y, height, z);
        let marks = app(cx).notes.list(&s.meta);
        let start = marks.partition_point(|m| m.annotation.page < pages.start);
        let mut pins = vec![];
        for m in marks[start..]
            .iter()
            .take_while(|m| m.annotation.page < pages.end)
        {
            let a = &m.annotation;
            let Mark::Note {
                position: (x, y),
                text,
            } = &a.mark
            else {
                continue;
            };
            let p = s.layout.page_rect(a.page, z);
            let b = s.layout.rotation(a.page).rect(
                TextRect {
                    x: *x,
                    y: *y,
                    width: 0.,
                    height: 0.,
                },
                s.meta.pages[a.page],
            );
            let x = p.x + b.x * z - view.scroll_x;
            let y = p.y + b.y * z - view.scroll_y;
            if x < 0. || x > width || y < 0. || y > height {
                continue;
            }
            let text = text.clone();
            let key = a.id;
            pins.push(
                row()
                    .id(("pin", key as usize))
                    .absolute()
                    .left(px((x - 25.).max(0.) as f32))
                    .top(px((y - 4.) as f32))
                    .justify_center()
                    .size(px(19.))
                    .rounded(px(6.))
                    .shadow_sm()
                    .bg(rgba(tint(a.color, 250)))
                    .cursor_pointer()
                    .hover(|r| r.bg(rgb(0xffdd7e)))
                    .child(icon("note", 14.).text_color(rgb(0x49331d)))
                    .tooltip(move |_, cx| cx.new(|_| Tip(text.clone())).into())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.act(Cmd::Mark(Annotate::Note(Some(key))), w, cx)
                    })),
            );
        }
        pins
    }
    pub fn annotate(
        &mut self,
        action: Annotate,
        previous: Modal,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use Annotate::*;
        let Some(id) = self.active else { return };
        let s = doc(cx, id);
        let marks = app(cx).notes.list(&s.meta);
        match action {
            Note(existing) => {
                self.field = Default::default();
                if let Some(key) = existing
                    && let Some(m) = marks.iter().find(|m| m.annotation.id == key)
                    && let Mark::Note { text, .. } = &m.annotation.mark
                {
                    self.field.set(text);
                }
                self.modal = Modal::Note(existing);
                w.focus(&self.focus, cx);
            }
            Locate(key) => {
                let Some(m) = marks.iter().find(|m| m.annotation.id == key) else {
                    return;
                };
                let page = m.annotation.page;
                if page >= s.meta.pages.len() {
                    return;
                }
                let anchor = match &m.annotation.mark {
                    Mark::Note {
                        position: (x, y), ..
                    } => Some(TextRect {
                        x: *x,
                        y: *y,
                        width: 0.,
                        height: 0.,
                    }),
                    Mark::Highlight(r) | Mark::Underline(r) | Mark::Strikeout(r) => {
                        r.first().copied()
                    }
                    _ => None,
                };
                let s = edit(cx, id);
                s.jump(page);
                if let Some(r) = anchor {
                    let z = s.view.zoom();
                    let p = s.layout.page_rect(page, z);
                    let b = s.layout.rotation(page).rect(r, s.meta.pages[page]);
                    s.view.scroll_y = p.y + b.y * z - s.dimensions.1 * 0.3;
                    s.view.scroll_x = p.x + b.x * z - s.dimensions.0 * 0.2;
                    s.constrain();
                }
                s.motion = None;
                s.advance();
                s.selection.clear();
                state(cx).remember(id);
                self.pulse_hud(cx);
            }
            _ => {
                let note = if let Modal::Note(key) = previous {
                    let body = self.field.value.trim().to_owned();
                    if action == Save && body.is_empty() {
                        self.modal = previous;
                        cx.notify();
                        return;
                    }
                    Some((key, body))
                } else {
                    None
                };
                let a = state(cx);
                let s = &a.sessions[&id];
                let result = a.notes.commit(s, action, note);
                let document = s.meta.id;
                for s in a.sessions.values_mut().filter(|s| s.meta.id == document) {
                    s.dirty = result.is_err();
                }
                if let Err(e) = result {
                    self.message = Some(format!("标注未保存：{e:#}"));
                } else {
                    edit(cx, id).selection.clear();
                }
                cx.refresh_windows();
            }
        }
        cx.notify();
    }
    /// 选区跨多行时以最上方可见行定位，优先放在上方；贴近顶栏时让位到下方。
    pub fn selection_tools(&self, id: TabId, w: &Window, cx: &Context<Self>) -> Option<Div> {
        use Annotate::*;
        let s = doc(cx, id);
        let t = theme(cx);
        let note = matches!(self.modal, Modal::Note(_));
        let editing = matches!(self.modal, Modal::Note(Some(_)));
        if (!note && self.modal != Modal::None) || self.drag.is_some() {
            return None;
        }
        let left = self.sidebar_width() + 8.;
        let top = self.header(cx) + 6.;
        let width = if note { 336. } else { 248. };
        let screen = w.viewport_size();
        let (x, y) = if editing {
            (left + 8., top + 8.)
        } else {
            let (page, _) = s.selection.text.as_ref()?;
            let z = s.view.zoom();
            let p = s.layout.page_rect(*page, z);
            let mut visible = s.selection.lines.iter().filter_map(|&r| {
                let b = s.layout.rotation(*page).rect(r, s.meta.pages[*page]);
                let x = p.x + b.x * z - s.view.scroll_x;
                let y = p.y + b.y * z - s.view.scroll_y;
                let (vw, vh, _) = s.dimensions;
                if x >= vw || x + b.width * z < 0. || y >= vh || y + b.height * z < 0. {
                    return None;
                }
                Some((
                    ((x.max(0.) + (x + b.width * z).min(vw)) / 2.) as f32 + self.sidebar_width(),
                    y as f32 + self.header(cx),
                    (y + b.height * z) as f32 + self.header(cx),
                ))
            });
            let (x, y, bottom) = visible.next()?;
            let end = visible.fold(bottom, |b, r| b.max(r.2));
            (
                x - width / 2.,
                if y - 54. >= top { y - 54. } else { end + 8. },
            )
        };
        let mut tools = row()
            .absolute()
            .occlude()
            .left(px(x.clamp(left, f32::from(screen.width) - width - 8.)))
            .top(px(y.clamp(top, f32::from(screen.height) - 53.)))
            .h(px(43.))
            .w(px(width))
            .px(px(7.))
            .justify_center()
            .rounded(px(12.))
            .border_1()
            .border_color(t.line)
            .bg(t.elevated)
            .shadow_lg();
        if note {
            tools = tools
                .gap_2()
                .child(icon("note", 16.).text_color(t.accent))
                .child(self.editor("添加本地备注…", cx))
                .child(button("check", "保存备注|Enter", Cmd::Mark(Save), true, cx))
                .child(button("close", "取消备注|Esc", Cmd::Cancel, false, cx));
        } else {
            tools = tools
                .child(button("copy", "复制|Ctrl+C", Cmd::Copy, false, cx))
                .child(line(t));
            for (i, (color, name)) in [
                (Color::Amber, "琥珀金"),
                (Color::Sage, "青苔绿"),
                (Color::Sky, "晴空蓝"),
                (Color::Rose, "珊瑚粉"),
            ]
            .into_iter()
            .enumerate()
            {
                let fill: Rgba = rgba(tint(color, 255));
                tools = tools.child(
                    row()
                        .id(("swatch", i))
                        .justify_center()
                        .size(px(23.))
                        .rounded_full()
                        .cursor_pointer()
                        .hover(move |s| s.bg(t.canvas))
                        .active(move |s| s.bg(t.line))
                        .child(div().size(px(14.)).bg(fill).rounded_full())
                        .tooltip(move |_, cx| cx.new(|_| Tip(format!("高亮 · {name}"))).into())
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.act(Cmd::Mark(Highlight(color)), w, cx)
                        })),
                );
            }
            tools = tools
                .child(line(t))
                .child(button(
                    "underline",
                    "下划线",
                    Cmd::Mark(Underline),
                    false,
                    cx,
                ))
                .child(button("strike", "删除线", Cmd::Mark(Strike), false, cx))
                .child(button("note", "添加备注", Cmd::Mark(Note(None)), false, cx));
        }
        Some(tools)
    }

    pub fn marks_panel(&self, id: TabId, cx: &Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let mut list = col()
            .id("marks")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_2();
        for item in app(cx).notes.list(&doc(cx, id).meta) {
            let a = &item.annotation;
            let key = a.id;
            let (label, text) = match &a.mark {
                Mark::Highlight(_) => ("高亮", &item.excerpt),
                Mark::Underline(_) => ("下划线", &item.excerpt),
                Mark::Strikeout(_) => ("删除线", &item.excerpt),
                Mark::Note { text, .. } => ("备注", text),
                Mark::Ink { .. } => ("墨迹", &item.excerpt),
            };
            let mut head = row()
                .gap_2()
                .child(
                    div()
                        .size(px(8.))
                        .rounded_full()
                        .bg(rgba(tint(a.color, 255))),
                )
                .child(
                    div()
                        .flex_1()
                        .text_color(t.muted)
                        .text_size(px(12.))
                        .child(format!("{label}   ·   第 {} 页", a.page + 1)),
                );
            if matches!(a.mark, Mark::Note { .. }) {
                head = head.child(button(
                    "ink",
                    "编辑备注",
                    Cmd::Mark(Annotate::Note(Some(key))),
                    false,
                    cx,
                ));
            }
            head = head.child(button(
                "close",
                "删除标注",
                Cmd::Mark(Annotate::Delete(key)),
                false,
                cx,
            ));
            let text = text.clone();
            list = list.child(
                col()
                    .id(("mark", key as usize))
                    .flex_none()
                    .px_2()
                    .py_1()
                    .mb_1()
                    .rounded_md()
                    .hover(move |s| s.bg(t.chrome))
                    .child(head)
                    .child(
                        div()
                            .id(("excerpt", key as usize))
                            .cursor_pointer()
                            .w_full()
                            .pb_2()
                            .truncate()
                            .child(text.clone())
                            .tooltip(move |_, cx| cx.new(|_| Tip(text.clone())).into())
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.act(Cmd::Mark(Annotate::Locate(key)), w, cx)
                            })),
                    ),
            );
        }
        list
    }
}
