//! 文字浮条、编辑栏、右键共用同一张命令表。菜单捕获有方向的选区和修订，
//! 不在用户确认插表前改写任何内容；提交只经过现有 replace 和历史栈。
use super::*;
use asakoview_text::format::{Format as F, plan};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Choice {
    Apply(F),
    Headings,
    More,
    Grid,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Target {
    id: TabId,
    revision: u64,
    epoch: u64,
    mode: ViewMode,
    anchor: usize,
    head: usize,
}
impl Target {
    pub fn capture(id: TabId, cx: &App) -> Option<Self> {
        let s = app(cx).sessions.get(&id)?.text()?;
        let f = s.file.borrow();
        if f.preview.md.is_none()
            || f.format.lossy
            || f.block.is_some()
            || s.flow.marked.is_some()
            || s.reading.viewing()
        {
            return None;
        }
        Some(Self {
            id,
            revision: f.buf.revision(),
            epoch: f.preview.media_epoch,
            mode: s.mode,
            anchor: s.flow.anchor,
            head: s.flow.head,
        })
    }
}
pub(super) struct Menu {
    target: Target,
    panel: Choice,
    hover: (usize, usize),
}
pub fn items() -> Vec<(&'static str, &'static str, Choice)> {
    use Choice::*;
    vec![
        ("H ▾", tr("标题"), Headings),
        ("B", tr("粗体"), Apply(F::Bold)),
        ("I", tr("斜体"), Apply(F::Italic)),
        ("<>", tr("行内代码"), Apply(F::InlineCode)),
        ("↗", tr("链接"), Apply(F::Link)),
        ("• ≡", tr("无序列表"), Apply(F::Bullet)),
        ("☑", tr("任务列表"), Apply(F::Task)),
        ("1.", tr("有序列表"), Apply(F::Ordered)),
        ("S", tr("删除线"), Apply(F::Strike)),
        ("=", tr("高亮"), Apply(F::Highlight)),
        ("❝", tr("引用"), Apply(F::Quote)),
        ("▦", tr("插入表格"), Grid),
        ("{ }", tr("代码块"), Apply(F::CodeBlock)),
        ("ƒ", tr("行内公式"), Apply(F::InlineMath)),
        ("∑", tr("块级公式"), Apply(F::DisplayMath)),
        ("¹", tr("脚注"), Apply(F::Footnote)),
    ]
}
impl WorkspaceWindow {
    pub fn format_markdown(
        &mut self,
        target: Target,
        choice: Choice,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = target.id;
        if self.nav.reading() != Some(id)
            || self.modal != Modal::None
            || self.closing.is_some()
            || app(cx).blocked()
            || Target::capture(id, cx) != Some(target)
        {
            return;
        }
        let s = tab_mut(cx, id).text_mut().unwrap();
        let file = s.file.clone();
        let Choice::Apply(op) = choice else {
            s.reading.menu = Some(Menu {
                target,
                panel: choice,
                hover: (2, 2),
            });
            cx.notify();
            return;
        };
        let edit = {
            let f = file.borrow();
            let Some(edit) = plan(f.buf.text(), target.anchor, target.head, op) else {
                self.notify(tr("所选内容超出表格范围"), cx);
                return;
            };
            if f.buf.text().get(edit.range.clone()) == Some(edit.replacement.as_str()) {
                return;
            }
            edit
        };
        if !text_editor::replace(id, edit.range, &edit.replacement, false, cx) {
            return;
        }
        let f = file.borrow();
        if f.buf.revision() == target.revision {
            return;
        }
        let s = tab_mut(cx, id).text_mut().unwrap();
        s.flow.move_to(edit.head, false);
        s.flow.anchor = edit.anchor;
        s.bind_inline(&f);
        s.flow.reveal = true;
        drop(f);
        w.focus(&self.focus, cx);
        w.notify_text_input_changed(&self.focus);
        w.notify_text_selection_changed(&self.focus);
        cx.notify();
    }
    pub(super) fn format_button(
        &self,
        target: Target,
        label: impl Into<String>,
        tooltip: &'static str,
        choice: Choice,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = theme(cx);
        row()
            .id(gpui::SharedString::from(format!("md-format-{choice:?}")))
            .cursor_pointer()
            .min_w(px(28.))
            .h(px(28.))
            .justify_center()
            .px_1()
            .rounded_md()
            .text_size(ui_size(13.))
            .text_color(t.ink)
            .when(choice == Choice::Apply(F::Bold), |d| {
                d.font_weight(FontWeight::BOLD)
            })
            .when(choice == Choice::Apply(F::Italic), |d| d.italic())
            .hover(move |d| d.bg(t.soft).text_color(t.accent))
            .child(label.into())
            .tooltip(move |_, cx| cx.new(|_| Tip::text(tooltip.into())).into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(
                cx.listener(move |this, _, w, cx| this.format_markdown(target, choice, w, cx)),
            )
    }
    pub(super) fn format_bar(&self, id: TabId, cx: &Context<Self>) -> Option<Div> {
        let target = Target::capture(id, cx)?;
        let s = tab(cx, id).text()?;
        if self.nav.reading() != Some(id) || !s.editable() || self.frame.bare {
            return None;
        }
        let t = theme(cx);
        Some(
            row()
                .w_full()
                .flex_none()
                .py_1()
                .gap_1()
                .flex_wrap()
                .justify_center()
                .border_t_1()
                .border_color(t.line)
                .children(
                    items()
                        .into_iter()
                        .take(7)
                        .map(|(label, tip, cmd)| self.format_button(target, label, tip, cmd, cx)),
                )
                .child(self.format_button(target, "•••", tr("更多"), Choice::More, cx)),
        )
    }
    pub(super) fn format_panel(&self, id: TabId, cx: &Context<Self>) -> Option<Div> {
        let target = Target::capture(id, cx)?;
        let s = tab(cx, id).text()?;
        let menu = s.reading.menu.as_ref()?;
        if menu.target != target || self.nav.reading() != Some(id) || self.modal != Modal::None {
            return None;
        }
        let t = theme(cx);
        let mut panel = col()
            .p_2()
            .gap_1()
            .w(px(244.))
            .max_w_full()
            .bg(t.elevated)
            .rounded_lg()
            .shadow_md()
            .border_1()
            .border_color(t.line)
            .occlude();
        match menu.panel {
            Choice::Grid => {
                let (r, c) = menu.hover;
                panel = panel.child(
                    div()
                        .text_size(ui_size(13.))
                        .text_color(t.muted)
                        .child(format!("{}    {r} × {c}", tr("插入表格"))),
                );
                for rows in 1..=8 {
                    panel = panel.child(row().gap_1().children((1..=10).map(|columns| {
                        div()
                            .id(("table-grid", rows * 10 + columns))
                            .size(px(18.))
                            .rounded(px(3.))
                            .border_1()
                            .border_color(t.line)
                            .when(rows <= r && columns <= c, |d| {
                                d.bg(t.soft).border_color(t.accent)
                            })
                            .cursor_pointer()
                            .on_hover(cx.listener(move |_, over: &bool, _, cx| {
                                if *over
                                    && let Some(s) = tab_mut(cx, id).text_mut()
                                    && let Some(menu) = &mut s.reading.menu
                                    && menu.hover != (rows, columns)
                                {
                                    menu.hover = (rows, columns);
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.format_markdown(
                                    target,
                                    Choice::Apply(F::Table { rows, columns }),
                                    w,
                                    cx,
                                )
                            }))
                    })));
                }
            }
            Choice::Headings => {
                panel = panel.child(row().justify_between().children((1..=6).map(|n| {
                    self.format_button(
                        target,
                        format!("H{n}"),
                        tr("标题"),
                        Choice::Apply(F::Heading(n)),
                        cx,
                    )
                })))
            }
            _ => {
                panel = panel.child(
                    row().flex_wrap().children(
                        items()
                            .into_iter()
                            .skip(if s.editable() { 7 } else { 0 })
                            .map(|(_, label, choice)| {
                                self.format_button(target, label, label, choice, cx)
                                    .w(px(110.))
                            }),
                    ),
                )
            }
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_end()
                .justify_center()
                .pb_2()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_, _, _, cx| {
                        if let Some(s) = tab_mut(cx, id).text_mut() {
                            s.reading.menu = None;
                        }
                        cx.notify();
                        cx.stop_propagation();
                    }),
                )
                .child(panel.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())),
        )
    }
}
