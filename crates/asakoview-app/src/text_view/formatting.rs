//! 文字浮条、编辑栏、右键共用同一张命令表。菜单捕获有方向的选区和修订，
//! 不在用户确认插表前改写任何内容；提交只经过现有 replace 和历史栈。
use super::*;
use asakoview_text::format::{Format as F, plan};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Choice {
    Apply(F),
    Headings,
    More,
    Overflow(usize),
    Syntax,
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
        Self::for_bar(id, cx).filter(|_| tab(cx, id).text().unwrap().flow.marked.is_none())
    }
    // 输入法组词期间只禁用命令，不卸载整条工具栏导致底部正文上下跳动。
    fn for_bar(id: TabId, cx: &App) -> Option<Self> {
        let s = app(cx).sessions.get(&id)?.text()?;
        let f = s.file.borrow();
        if f.preview.md.is_none() || f.format.lossy || f.block.is_some() || s.reading.viewing() {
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
        ("S", tr("删除线"), Apply(F::Strike)),
        ("高亮", tr("高亮"), Apply(F::Highlight)),
        ("</>", tr("行内代码"), Apply(F::InlineCode)),
        ("链接", tr("链接"), Apply(F::Link)),
        ("• ≡", tr("无序列表"), Apply(F::Bullet)),
        ("1. ≡", tr("有序列表"), Apply(F::Ordered)),
        ("☑", tr("任务列表"), Apply(F::Task)),
        ("❝", tr("引用"), Apply(F::Quote)),
        ("{ }", tr("代码块"), Apply(F::CodeBlock)),
        ("表格", tr("插入表格"), Grid),
        ("Σ", tr("块级公式"), Apply(F::DisplayMath)),
        ("脚注", tr("脚注"), Apply(F::Footnote)),
        ("ƒ", tr("行内公式"), Apply(F::InlineMath)),
    ]
}
/// 以实际分栏宽度排按钮。仅放不下时为「更多」预留一格，溢出菜单接着排尾项。
fn capacity(width: f32, scale: f32, syntax: bool, count: usize) -> usize {
    let slots = ((width / scale - 16. - if syntax { 92. } else { 0. }) / 40.).floor() as usize;
    if slots >= count {
        count
    } else {
        slots.saturating_sub(1)
    }
}

#[test]
fn toolbar_shows_all_when_room_and_reserves_overflow() {
    assert_eq!(capacity(880., 1., true, 16), 16);
    assert_eq!(capacity(640., 1., true, 16), 12);
    assert_eq!(capacity(640., 1., false, 16), 14);
    assert_eq!(capacity(160., 1.5, true, 16), 0);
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
        let previous = tab_mut(cx, id).text_mut().unwrap().reading.menu.take();
        if previous.is_some() {
            cx.notify();
        }
        let s = tab_mut(cx, id).text_mut().unwrap();
        if choice == Choice::Syntax {
            s.reading.show_syntax = !s.reading.show_syntax;
            if let Some(edit) = &s.inline {
                s.flow.list.remeasure_items(edit.index..edit.index + 1);
            }
            w.focus(&self.focus, cx);
            cx.notify();
            return;
        }
        let file = s.file.clone();
        let Choice::Apply(op) = choice else {
            if previous.is_some_and(|m| m.panel == choice && m.target == target) {
                return;
            }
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
        let reading = &tab(cx, target.id).text().unwrap().reading;
        let opened = reading
            .menu
            .as_ref()
            .is_some_and(|m| m.target == target && m.panel == choice);
        let enabled = choice == Choice::Syntax && reading.show_syntax;
        let panel = matches!(
            choice,
            Choice::Headings | Choice::More | Choice::Overflow(_) | Choice::Grid
        );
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
            .when(opened || enabled, |d| {
                d.bg(mix(t.surface, t.accent, 0.16))
                    .text_color(t.accent)
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(choice == Choice::Apply(F::Strike), |d| d.line_through())
            .when(choice == Choice::Apply(F::Bold), |d| {
                d.font_weight(FontWeight::BOLD)
            })
            .when(choice == Choice::Apply(F::Italic), |d| d.italic())
            .hover(move |d| d.bg(t.soft).text_color(t.accent))
            .child(label.into())
            .tooltip(move |_, cx| cx.new(|_| Tip::text(tooltip.into())).into())
            // 窗口捕获阶段已关闭外部弹层；以本帧按下前的状态判定，不能再在松手时打开。
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, w, cx| {
                    cx.stop_propagation();
                    if panel && !opened {
                        this.format_markdown(target, choice, w, cx);
                    }
                }),
            )
            .when(!panel, |d| {
                d.on_click(
                    cx.listener(move |this, _, w, cx| this.format_markdown(target, choice, w, cx)),
                )
            })
    }
    pub(super) fn format_bar(&self, id: TabId, width: f32, cx: &Context<Self>) -> Option<Div> {
        let target = Target::for_bar(id, cx)?;
        if self.nav.reading() != Some(id) || self.frame.bare {
            return None;
        }
        let s = tab(cx, id).text()?;
        let t = theme(cx);
        let scale = prefs(cx).ui_font_scale;
        let syntax = target.mode == ViewMode::Reading;
        let actions = items();
        let n = capacity(width, scale, syntax, actions.len());
        let slot = px(38. * scale);
        let mut bar = row()
            .w_full()
            .flex_none()
            .justify_center()
            .gap(px(2. * scale))
            .py(px(5.))
            .border_t_1()
            .border_color(t.line)
            .bg(mix(t.surface, t.chrome, 0.46))
            .when(s.flow.marked.is_some(), |d| d.opacity(0.52));
        if syntax {
            bar = bar
                .child(
                    self.format_button(
                        target,
                        if s.reading.show_syntax {
                            "✓ 显示语法"
                        } else {
                            tr("显示语法")
                        },
                        tr("显示语法"),
                        Choice::Syntax,
                        cx,
                    )
                    .w(px(84. * scale)),
                )
                .child(div().h(px(16.)).w(px(1.)).bg(t.line).mx(px(2.)));
        }
        for &(label, tip, cmd) in &actions[..n] {
            bar = bar.child(
                self.format_button(target, label, tip, cmd, cx)
                    .w(slot)
                    .px_0(),
            );
        }
        if n < actions.len() {
            bar = bar.child(
                self.format_button(target, tr("更多"), tr("更多"), Choice::Overflow(n), cx)
                    .w(slot)
                    .px_0(),
            );
        }
        Some(bar)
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
                            .skip(if let Choice::Overflow(n) = menu.panel {
                                n
                            } else {
                                0
                            })
                            .map(|(_, label, choice)| {
                                self.format_button(target, label, label, choice, cx)
                                    .w(px(110.))
                            }),
                    ),
                )
            }
        }
        // 监听全窗捕获而不是仅在阅读区铺遮罩：侧栏、底栏、窗口留白也能关。
        let panel = panel
            .id("md-format-panel")
            .on_mouse_down_out(cx.listener(move |_, _, _, cx| {
                if let Some(s) = tab_mut(cx, id).text_mut()
                    && s.reading.menu.take().is_some()
                {
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        Some(
            row()
                .absolute()
                .bottom_2()
                .w_full()
                .justify_center()
                .child(panel),
        )
    }
}
