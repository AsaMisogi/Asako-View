//! 文字浮条、编辑栏、右键共用同一张命令表。菜单捕获有方向的选区和修订，
//! 不在用户确认插表前改写任何内容；提交只经过现有 replace 和历史栈。
use super::*;
use asakoview_text::format::{Active, Format as F, plan};
use chrome_layout::format_height;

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
        if !f.writing_markdown() || f.preview.md.is_none() {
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
/// 保留触发按钮的窗口坐标，二级选择沿用原按钮。浮条在下方空间不足时向上翻。
#[derive(Clone, Copy)]
struct Origin {
    bounds: Bounds<Pixels>,
    bar: bool,
}
pub(super) struct Menu {
    origin: Origin,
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
        ("ƒ", tr("行内公式"), Apply(F::InlineMath)),
        (tr("脚注"), tr("脚注"), Apply(F::Footnote)),
    ]
}
// H1–H6 共用固定宽度，光标换行不挤动后续按钮。分隔线和两端留白也计入装箱。
const SLOT: f32 = 34.;
fn gap(i: usize) -> f32 {
    if matches!(i, 1 | 7 | 11) { 13. } else { 0. }
}
fn slot(i: usize) -> f32 {
    if i == 0 { 50. } else { SLOT }
}
fn syntax_width(width: f32) -> f32 {
    if width >= 760. { 128. } else { SLOT }
}
fn capacity(width: f32, syntax: bool, fold: bool, count: usize) -> usize {
    let available = width
        - 16.
        // 关闭收起键时，完整归还末端的一个槽（宽度已折回逻辑单位）。
        - if fold { SLOT } else { 0. }
        - if syntax {
            syntax_width(width) + 13.
        } else {
            0.
        };
    let mut spent = 0.;
    for i in 0..count {
        spent += gap(i) + slot(i);
        if spent + if i + 1 < count { SLOT } else { 0. } > available {
            return i;
        }
    }
    count
}

#[test]
fn toolbar_reserves_groups_more_and_fold() {
    assert!(capacity(200., false, false, 16) > capacity(200., false, true, 16));
    for syntax in [true, false] {
        assert_eq!(capacity(880., syntax, true, 16), 16);
        for width in 135..890 {
            let n = capacity(width as f32, syntax, true, 16);
            assert!(capacity(width as f32, syntax, false, 16) >= n);
            let used = (0..n).map(|i| slot(i) + gap(i)).sum::<f32>()
                + SLOT
                + 16.
                + if n < 16 { SLOT } else { 0. }
                + if syntax {
                    syntax_width(width as f32) + 13.
                } else {
                    0.
                };
            assert!(used <= width as f32);
        }
    }
}

fn selected(a: Active, choice: Choice) -> bool {
    match choice {
        Choice::Headings => a.heading.is_some(),
        Choice::Apply(f) => match f {
            F::Heading(n) => a.heading == Some(n),
            F::Bold => a.bold,
            F::Italic => a.italic,
            F::Strike => a.strike,
            F::Highlight => a.highlight,
            F::Link => a.link,
            F::InlineCode => a.code,
            F::Quote => a.quote,
            F::CodeBlock => a.code_block,
            _ => a.list == Some(f),
        },
        _ => false,
    }
}
fn glyph(choice: Choice) -> Option<&'static str> {
    Some(match choice {
        Choice::Syntax => "eye",
        Choice::Apply(F::Italic) => "md-italic",
        Choice::Apply(F::Highlight) => "highlight",
        Choice::Apply(F::Link) => "md-link",
        Choice::Apply(F::Bullet) => "md-bullet",
        Choice::Apply(F::Ordered) => "md-ordered",
        Choice::Apply(F::Task) => "md-task",
        Choice::Apply(F::Quote) => "md-quote",
        Choice::Apply(F::CodeBlock) => "md-fence",
        Choice::Apply(F::Footnote) => "md-footnote",
        Choice::Grid => "md-table",
        Choice::Overflow(_) => "more",
        _ => return None,
    })
}

impl WorkspaceWindow {
    /// 在求 chrome 之前采样。全局隐藏只压低外层高度，不写个人折叠开关。
    pub(crate) fn sample_format_bars(&self, frame: &mut anim::Frame, cx: &mut Context<Self>) {
        let ids = self
            .nav
            .reading()
            .filter(|_| self.split.is_none())
            .into_iter()
            .chain(self.split.iter().flat_map(|s| s.visible_ids()));
        let live = self.bars_live(cx) && !self.frame.tiny;
        for id in ids {
            let Some(s) = tab_mut(cx, id).text_mut() else {
                continue;
            };
            if !s.file.borrow().writing_markdown() {
                continue;
            }
            s.format_open.to(
                f32::from(!s.format_folded),
                if s.format_folded { 135 } else { 175 },
                frame,
            );
            if (!live || s.format_folded) && s.reading.menu.as_ref().is_some_and(|m| m.origin.bar) {
                s.reading.menu = None;
            }
        }
    }

    pub(crate) fn format_handle(
        &self,
        id: TabId,
        expand: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = theme(cx);
        let name = if expand {
            tr("展开格式栏")
        } else {
            tr("收起格式栏")
        };
        let scale = prefs(cx).ui_font_scale;
        row()
            .id(("md-fold", id))
            .map(|b| {
                #[cfg(all(test, windows))]
                let b = book_position::probe(
                    b,
                    if expand {
                        book_position::Probe::FormatOpen
                    } else {
                        book_position::Probe::FormatFold
                    },
                );
                b
            })
            .role(gpui::Role::Button)
            .aria_label(name)
            .flex_none()
            .justify_center()
            .rounded_md()
            .h(px(26. * scale))
            .w(px(if expand { 84. } else { SLOT } * scale))
            .text_color(theme::readable(t.accent, t.surface))
            .text_size(ui_size(12.))
            .font_weight(FontWeight::MEDIUM)
            .when(expand, |d| d.bg(t.soft).child(format!("{} ▾", tr("格式"))))
            .when(!expand, |d| {
                d.child(icon("up", 16. * scale).text_color(t.muted))
            })
            .cursor_pointer()
            .hover(move |d| d.bg(mix(t.surface, t.accent, 0.14)))
            .active(move |d| d.bg(t.line))
            .tooltip(move |_, cx| cx.new(|_| Tip::action(name)).into())
            .on_click(cx.listener(move |this, _, w, cx| {
                cx.stop_propagation();
                this.focus_pane(id, w, cx);
                if this.nav.reading() != Some(id) || !this.bars_live(cx) {
                    return;
                }
                if let Some(s) = tab_mut(cx, id).text_mut() {
                    s.format_folded = !expand;
                    s.reading.menu = None;
                    this.remember_panel("markdown_format_folded", !expand, cx);
                    cx.notify();
                }
            }))
    }
    pub(crate) fn format_reopen(&self, id: TabId, cx: &App) -> bool {
        self.bars_live(cx)
            && !self.frame.tiny
            && !self.frame.moving()
            && tab(cx, id)
                .text()
                .is_some_and(|s| s.format_folded && s.file.borrow().writing_markdown())
    }
    pub fn format_markdown(
        &mut self,
        target: Target,
        choice: Choice,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_format(target, choice, None, w, cx)
    }

    fn dispatch_format(
        &mut self,
        target: Target,
        choice: Choice,
        origin: Option<Origin>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = target.id;
        // 点击未聚焦的 MD 分栏时先完成激活，再核对修订、模式和有方向的选区。
        if origin.is_some_and(|o| o.bar) {
            self.focus_pane(id, w, cx);
        }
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
            if previous
                .as_ref()
                .is_some_and(|m| m.panel == choice && m.target == target)
            {
                return;
            }
            let origin = origin
                .or_else(|| previous.map(|m| m.origin))
                .unwrap_or(Origin {
                    bounds: Bounds::new(w.mouse_position(), size(px(0.), px(0.))),
                    bar: false,
                });
            s.reading.menu = Some(Menu {
                origin,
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
        self.format_control(target, label.into(), name, choice, None, cx)
    }
    fn format_control(
        &self,
        target: Target,
        label: String,
        name: &'static str,
        choice: Choice,
        bar: Option<Active>,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = theme(cx);
        let scale = prefs(cx).ui_font_scale;
        let reading = &tab(cx, target.id).text().unwrap().reading;
        let opened = reading
            .menu
            .as_ref()
            .is_some_and(|m| m.target == target && m.panel == choice);
        let enabled = opened
            || choice == Choice::Syntax && reading.show_syntax
            || bar.is_some_and(|a| selected(a, choice));
        let panel = matches!(
            choice,
            Choice::Headings | Choice::Grid | Choice::More | Choice::Overflow(_)
        );
        let bounds = panel.then(|| Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default())));
        let top = bar.is_some();
        let glyph = bar.and_then(|_| glyph(choice));
        let color = if enabled {
            theme::readable(t.accent, t.soft)
        } else {
            t.ink
        };
        let mut button = row()
            .id(gpui::SharedString::from(format!(
                "md-format-{}-{top}-{choice:?}",
                target.id
            )))
            .role(gpui::Role::Button)
            .aria_label(name)
            .flex_none()
            .cursor_pointer()
            .relative()
            .h(px(if top { 26. } else { 30. } * scale))
            .justify_center()
            .rounded(px(6.))
            .text_size(ui_size(13.))
            .text_color(color)
            .when(!top, |d| d.min_w(px(32. * scale)).px_1())
            .when(enabled, |d| d.bg(t.soft).font_weight(FontWeight::SEMIBOLD))
            .when(top && choice == Choice::Apply(F::Strike), |d| {
                d.line_through()
            })
            .when(top && choice == Choice::Apply(F::Bold), |d| {
                d.font_weight(FontWeight::BOLD)
            })
            .hover(move |d| d.bg(mix(t.surface, t.accent, 0.11)).text_color(t.accent))
            .active(move |d| d.bg(t.line))
            .when_some(glyph, |d, key| {
                d.child(icon(key, 17. * scale).text_color(color))
            })
            .when(
                glyph.is_none() || choice == Choice::Syntax && !label.is_empty(),
                |d| d.gap_1().child(label),
            )
            .tooltip(move |_, cx| {
                cx.new(|_| match choice {
                    Choice::Apply(F::Bold) => Tip::shortcut(name, "Ctrl+B"),
                    Choice::Apply(F::Italic) => Tip::shortcut(name, "Ctrl+I"),
                    _ => Tip::action(name),
                })
                .into()
            });
        #[cfg(all(test, windows))]
        if top && choice == Choice::Apply(F::Bold) {
            button = crate::window::native_tests::immersive::reading::probe(button, target.id);
        }
        if let Some(anchor) = bounds.clone() {
            button = button.child(
                gpui::canvas(move |b, _, _| anchor.set(b), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            );
        }
        // 外部捕获会先关旧面板，按下时用绘制帧的 opened 防止同按钮松手又弹开。
        button
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, w, cx| {
                    cx.stop_propagation();
                    if let Some(bounds) = &bounds
                        && !opened
                    {
                        let origin = (top || choice == Choice::More).then(|| Origin {
                            bounds: bounds.get(),
                            bar: top,
                        });
                        this.dispatch_format(target, choice, origin, w, cx);
                    } else if top {
                        this.focus_pane(target.id, w, cx);
                    }
                }),
            )
            .when(!panel, |d| {
                d.on_click(
                    cx.listener(move |this, _, w, cx| this.format_markdown(target, choice, w, cx)),
                )
            })
    }
    pub(super) fn format_bar(
        &self,
        id: TabId,
        width: f32,
        height: f32,
        cx: &Context<Self>,
    ) -> Option<Div> {
        if height <= 0. {
            return None;
        }
        let target = Target::for_bar(id, cx)?;
        let s = tab(cx, id).text()?;
        let f = s.file.borrow();
        let active = Active::at(f.preview.md.as_ref()?, s.flow.range());
        let t = theme(cx);
        let scale = prefs(cx).ui_font_scale;
        let full = format_height(scale);
        let width = width / scale;
        let syntax = target.mode == ViewMode::Reading && width >= 135.;
        let actions = items();
        let fold = prefs(cx).show_toolbar_collapse_button;
        let n = capacity(width, syntax, fold, actions.len());
        let mut group = row().flex_none().whitespace_nowrap();
        if syntax {
            let label = if syntax_width(width) > SLOT {
                tr("显示标记")
            } else {
                ""
            };
            group = group
                .child(
                    self.format_control(
                        target,
                        label.into(),
                        tr("显示标记"),
                        Choice::Syntax,
                        Some(active),
                        cx,
                    )
                    .w(px(syntax_width(width) * scale)),
                )
                .child(line(t).mx(px(6. * scale)));
        }
        for (i, &(label, name, choice)) in actions.iter().take(n).enumerate() {
            if gap(i) > 0. {
                group = group.child(line(t).mx(px(6. * scale)));
            }
            let label = if choice == Choice::Headings {
                active
                    .heading
                    .map_or_else(|| label.to_owned(), |n| format!("H{n} ▾"))
            } else {
                label.to_owned()
            };
            group = group.child(
                self.format_control(target, label, name, choice, Some(active), cx)
                    .w(px(slot(i) * scale)),
            );
        }
        if n < actions.len() {
            group = group.child(
                self.format_control(
                    target,
                    "".into(),
                    tr("更多"),
                    Choice::Overflow(n),
                    Some(active),
                    cx,
                )
                .w(px(SLOT * scale)),
            );
        }
        let live = self.bars_live(cx)
            && !s.format_folded
            && !s.reading.viewing()
            && s.flow.marked.is_none();
        // 让外壳承担高度动画，内部单行不换行、不压缩；收起第一帧立即撤掉交互。
        Some(
            col()
                .relative()
                .w_full()
                .flex_none()
                .overflow_hidden()
                .h(px(height))
                .bg(mix(t.surface, t.chrome, 0.34))
                .child(
                    row()
                        .flex_none()
                        .w_full()
                        .h(px(full))
                        .px(px(8. * scale))
                        .border_b_1()
                        .border_color(mix(t.surface, t.line, 0.82))
                        .opacity((height / full).min(1.) * if live { 1. } else { 0.45 })
                        .child(div().flex_1())
                        .child(group)
                        .child(div().flex_1())
                        .when(fold, |r| r.child(self.format_handle(id, false, cx))),
                )
                .when(!live, |d| d.child(div().absolute().inset_0().occlude())),
        )
    }
    pub(crate) fn format_panel(&self, id: TabId, cx: &Context<Self>) -> Option<Div> {
        let target = Target::capture(id, cx)?;
        let s = tab(cx, id).text()?;
        let menu = s.reading.menu.as_ref()?;
        if menu.target != target || self.nav.reading() != Some(id) || self.modal != Modal::None {
            return None;
        }
        let t = theme(cx);
        let view = s.flow.list.viewport_bounds();
        let scale = prefs(cx).ui_font_scale;
        let b = menu.origin.bounds;
        let area = view.size;
        let available = (f32::from(area.width) - 8.).max(1.).min(264. * scale);
        let left =
            (b.left() - view.left()).clamp(px(0.), (area.width - px(available + 4.)).max(px(0.)));
        let below = if menu.origin.bar {
            px(4.)
        } else {
            (b.bottom() - view.top() + px(5.)).max(px(0.))
        };
        let above = (area.height - (b.top() - view.top()) + px(5.)).max(px(0.));
        let flip = !menu.origin.bar && below > above && area.height - below < px(320. * scale);
        let offset = (if flip { above } else { below }).min((area.height - px(1.)).max(px(0.)));
        let room = (area.height - offset - px(4.)).max(px(1.));
        let mut panel = col()
            .p_2()
            .gap_1()
            .w(px(available))
            .max_h(room)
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
                let side = ((available - 20. * scale - 36.) / 10.).clamp(3., 18. * scale);
                for rows in 1..=8 {
                    panel = panel.child(row().flex_none().gap(px(4.)).children((1..=10).map(
                        |columns| {
                            div()
                                .id(("table-grid", rows * 10 + columns))
                                .role(gpui::Role::Button)
                                .aria_label(trf!("{} 行 · {} 列", rows, columns))
                                .tooltip(move |_, cx| {
                                    cx.new(|_| Tip::text(trf!("{} 行 · {} 列", rows, columns)))
                                        .into()
                                })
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
                        let name = match (axis, plus) {
                            (0, false) => tr("减少行数"),
                            (0, true) => tr("增加行数"),
                            (_, false) => tr("减少列数"),
                            (_, true) => tr("增加列数"),
                        };
                        row()
                            .id(("md-grid-step", axis * 2 + usize::from(plus)))
                            .role(gpui::Role::Button)
                            .aria_label(name)
                            .tooltip(move |_, cx| cx.new(|_| Tip::action(name)).into())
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
                let level = s
                    .file
                    .borrow()
                    .preview
                    .md
                    .as_ref()
                    .and_then(|doc| Active::at(doc, s.flow.range()).heading);
                panel = panel.child(row().flex_wrap().justify_between().children((1..=6).map(
                    |n| {
                        self.format_button(
                            target,
                            format!("H{n}"),
                            [
                                tr("一级标题"),
                                tr("二级标题"),
                                tr("三级标题"),
                                tr("四级标题"),
                                tr("五级标题"),
                                tr("六级标题"),
                            ][n as usize - 1],
                            Choice::Apply(F::Heading(n)),
                            cx,
                        )
                        .when(level == Some(n), |d| {
                            d.bg(t.soft)
                                .text_color(t.accent)
                                .font_weight(FontWeight::BOLD)
                        })
                    },
                )))
            }
            _ => {
                // 极窄分栏连眼睛图标也放不下时，仅在该栏的溢出菜单补上标记开关。
                if matches!(menu.panel, Choice::Overflow(_))
                    && target.mode == ViewMode::Reading
                    && f32::from(area.width) / scale < 135.
                {
                    panel = panel.child(self.format_button(
                        target,
                        tr("显示标记"),
                        tr("显示标记"),
                        Choice::Syntax,
                        cx,
                    ));
                }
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
                                .w(px(
                                    if available < 250. * scale {
                                        (available - 20. * scale).max(1.)
                                    } else {
                                        120. * scale
                                    },
                                ))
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
                .left(left)
                .w(px(available))
                .max_h(room)
                .when(flip, |d| d.bottom(offset))
                .when(!flip, |d| d.top(offset))
                .child(panel),
        )
    }
}
