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
        Self::for_bar(id, cx).filter(|_| {
            let s = tab(cx, id).text().unwrap();
            s.flow.marked.is_none() && !s.reading.viewing()
        })
    }
    // 输入法组词期间只禁用命令，不卸载整条工具栏导致底部正文上下跳动。
    fn for_bar(id: TabId, cx: &App) -> Option<Self> {
        let s = app(cx).sessions.get(&id)?.text()?;
        let f = s.file.borrow();
        if f.native_ebook() || f.preview.md.is_none() || f.format.lossy || f.block.is_some() {
            return None;
        }
        Some(Self {
            id,
            revision: f.buf.revision(),
            epoch: f.preview.media_epoch.id(),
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
        (tr("高亮"), tr("高亮"), Apply(F::Highlight)),
        ("</>", tr("行内代码"), Apply(F::InlineCode)),
        (tr("链接"), tr("链接"), Apply(F::Link)),
        ("• ≡", tr("无序列表"), Apply(F::Bullet)),
        ("1. ≡", tr("有序列表"), Apply(F::Ordered)),
        ("☑", tr("任务列表"), Apply(F::Task)),
        ("❝", tr("引用"), Apply(F::Quote)),
        ("{ }", tr("代码块"), Apply(F::CodeBlock)),
        (tr("表格"), tr("插入表格"), Grid),
        ("Σ", tr("块级公式"), Apply(F::DisplayMath)),
        (tr("脚注"), tr("脚注"), Apply(F::Footnote)),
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
        name: &'static str,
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
            .role(gpui::Role::Button)
            .aria_label(name)
            .active(move |d| d.bg(t.line))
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
        if self.nav.reading() != Some(id) || self.app_fullscreen() || self.frame.bare {
            return None;
        }
        let s = tab(cx, id).text()?;
        let t = theme(cx);
        let scale = prefs(cx).ui_font_scale;
        let syntax = target.mode == ViewMode::Reading;
        let compact = width / scale < 420.;
        let actions = items();
        // 显示语法这一组占的空间会改变可见按钮数。左右两端都按同一进度分配
        // 实际宽度，既不让“更多”突然挪位，也不把未退完的按钮挤到分栏外。
        let reading = capacity(width, scale, true, actions.len());
        let source = capacity(width, scale, false, actions.len());
        let n = if syntax { reading } else { source };
        let phase = self.ui.segment.value();
        let slot = |button: gpui::Stateful<Div>, alpha: f32, live: bool| {
            row()
                .relative()
                .flex_none()
                .w(px(40. * scale * alpha))
                .when(alpha < 1., |r| r.overflow_hidden().opacity(alpha))
                .child(button.flex_none().w(px(38. * scale)).px_0())
                .when(!live, |r| r.child(div().absolute().inset_0().occlude()))
        };
        let mut bar = row()
            .w_full()
            .flex_none()
            .justify_center()
            .py(px(5.))
            .border_t_1()
            .border_color(t.line)
            .bg(mix(t.surface, t.chrome, 0.46))
            .when(s.flow.marked.is_some(), |d| d.opacity(0.52));
        let fade = 1. - phase;
        if fade > 0. {
            let width = if compact { 38. } else { 92. } * scale;
            let syntax_group = row()
                .flex_none()
                .relative()
                .overflow_hidden()
                .opacity(fade)
                .w(px((width + 5. + 2. * scale) * fade))
                .child(
                    self.format_button(
                        target,
                        if compact {
                            "</>"
                        } else if s.reading.show_syntax {
                            tr("✓ 显示语法")
                        } else {
                            tr("显示语法")
                        },
                        tr("显示语法"),
                        Choice::Syntax,
                        cx,
                    )
                    .w(px(width))
                    .flex_none(),
                )
                .child(div().h(px(16.)).w(px(1.)).bg(t.line).mx(px(2.)))
                .when(!syntax, |d| d.child(div().absolute().inset_0().occlude()));
            bar = bar.child(syntax_group);
        }
        for (i, &(label, tip, cmd)) in actions[..source].iter().enumerate() {
            let alpha = if i < reading { 1. } else { phase };
            if alpha == 0. {
                break;
            }
            bar = bar.child(slot(
                self.format_button(
                    target,
                    match cmd {
                        Choice::Apply(F::Highlight) => "▰",
                        Choice::Apply(F::Link) => "↗",
                        Choice::Apply(F::Footnote) => "¹",
                        Choice::Grid => "▦",
                        _ => label,
                    },
                    tip,
                    cmd,
                    cx,
                ),
                alpha,
                i < n,
            ));
        }
        let more = if source < actions.len() { 1. } else { fade };
        if reading < actions.len() && more > 0. {
            bar = bar.child(slot(
                self.format_button(target, "…", tr("更多"), Choice::Overflow(n), cx),
                more,
                n < actions.len(),
            ));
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
        let area = s.flow.list.viewport_bounds().size;
        let available = f32::from(area.width).min(244.);
        let mut panel = col()
            .p_2()
            .gap_1()
            .w(px(available))
            .max_h((area.height - px(16.)).max(px(1.)))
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
                        .flex_none()
                        .text_size(ui_size(13.))
                        .text_color(t.muted)
                        .child(format!("{}    {r} × {c}", tr("插入表格"))),
                );
                let side = ((available - 20. - 36.) / 10.).min(18.).max(5.);
                for rows in 1..=8 {
                    panel = panel.child(row().flex_none().gap(px(4.)).children((1..=10).map(
                        |columns| {
                            div()
                                .id(("table-grid", rows * 10 + columns))
                                .size(px(side))
                                .flex_none()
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
                        },
                    )));
                }
                // 小网格用于快速选择；步进器覆盖格式引擎支持的完整 100 × 32 范围。
                for (axis, label, n, max) in [(0, tr("行"), r, 100), (1, tr("列"), c, 32)] {
                    let step = |plus: bool| {
                        row()
                            .id(("md-grid-step", axis * 2 + usize::from(plus)))
                            .cursor_pointer()
                            .w(px(28.))
                            .h(px(24.))
                            .justify_center()
                            .rounded_md()
                            .hover(move |d| d.bg(t.soft))
                            .active(move |d| d.bg(t.line))
                            .child(if plus { "+" } else { "−" })
                            .on_click(cx.listener(move |_, _, _, cx| {
                                if let Some(menu) = tab_mut(cx, id)
                                    .text_mut()
                                    .and_then(|s| s.reading.menu.as_mut())
                                {
                                    let value = if axis == 0 {
                                        &mut menu.hover.0
                                    } else {
                                        &mut menu.hover.1
                                    };
                                    *value = if plus {
                                        (*value + 1).min(max)
                                    } else {
                                        value.saturating_sub(1).max(1)
                                    };
                                    cx.notify();
                                }
                            }))
                    };
                    panel = panel.child(
                        row()
                            .justify_between()
                            .text_size(ui_size(12.))
                            .child(label)
                            .child(step(false))
                            .child(n.to_string())
                            .child(step(true)),
                    );
                }
                panel = panel.child(
                    self.format_button(
                        target,
                        tr("插入表格"),
                        tr("插入表格"),
                        Choice::Apply(F::Table {
                            rows: r,
                            columns: c,
                        }),
                        cx,
                    )
                    .bg(t.soft),
                );
            }
            Choice::Headings => {
                panel = panel.child(row().flex_wrap().justify_between().children((1..=6).map(
                    |n| {
                        self.format_button(
                            target,
                            format!("H{n}"),
                            tr("标题"),
                            Choice::Apply(F::Heading(n)),
                            cx,
                        )
                    },
                )))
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
                                let shortcut = match choice {
                                    Choice::Apply(F::Bold) => "Ctrl+B",
                                    Choice::Apply(F::Italic) => "Ctrl+I",
                                    _ => "",
                                };
                                self.format_button(
                                    target,
                                    format!("{label}  {}", keymap::hint(shortcut)),
                                    label,
                                    choice,
                                    cx,
                                )
                                .w(px(if available < 240. {
                                    (available - 20.).max(1.)
                                } else {
                                    110.
                                }))
                            }),
                    ),
                )
            }
        }
        // 监听全窗捕获而不是仅在阅读区铺遮罩：侧栏、底栏、窗口留白也能关。
        let panel = panel
            .id("md-format-panel")
            .overflow_y_scroll()
            .overflow_x_hidden()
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
