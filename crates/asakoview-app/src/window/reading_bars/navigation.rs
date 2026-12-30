use super::*;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Step {
    Command(Cmd),
    Screen(bool),
    Image(isize),
}

fn direction(left: bool, rtl: bool) -> Cmd {
    if left == rtl { Cmd::Next } else { Cmd::Prev }
}

impl WorkspaceWindow {
    pub(crate) fn picture_edge(&self, id: TabId, left: bool, rtl: bool, cx: &Context<Self>) -> Div {
        self.edge_arrow(id, left, Step::Command(direction(left, rtl)), cx)
    }
    pub(crate) fn lightbox_edge(&self, id: TabId, left: bool, cx: &Context<Self>) -> Div {
        self.edge_arrow(id, left, Step::Image(if left { -1 } else { 1 }), cx)
    }
    fn edge_arrow(&self, id: TabId, left: bool, step: Step, cx: &Context<Self>) -> Div {
        let key = if left { "edge-left" } else { "edge-right" };
        row()
            .absolute()
            .top(gpui::relative(0.25))
            .h(gpui::relative(0.5))
            .when(left, |b| b.left_0())
            .when(!left, |b| b.right_0())
            .w(px(56.))
            .justify_center()
            .group(key)
            .child(
                row()
                    .id((key, id))
                    .size(px(34.))
                    .rounded_full()
                    .justify_center()
                    // SVG 不继承父级文字色。按压仍用深底，浅色强调色也不会吞掉白箭头。
                    .bg(rgba(0x111820b8))
                    .border_1()
                    .border_color(rgba(0xffffff28))
                    .opacity(0.)
                    .group_hover(key, |s| s.opacity(0.92))
                    .cursor_pointer()
                    .hover(|s| {
                        s.opacity(1.)
                            .bg(rgba(0x111820de))
                            .border_color(rgba(0xffffff42))
                    })
                    .active(|s| s.bg(rgba(0x080e16f5)).border_color(rgba(0xffffff70)))
                    .child(icon(if left { "prev" } else { "next" }, 19.).text_color(rgb(0xffffff)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, _, w, cx| {
                            v.focus_pane(id, w, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .on_click(cx.listener(move |v, _, w, cx| {
                        // 捕获和冒泡之间可能已切签、关栏或打开编辑器；按钮绝不借用新焦点。
                        v.focus_pane(id, w, cx);
                        if v.nav.reading() != Some(id)
                            || v.frame.bare
                            || v.drag.is_some()
                            || !matches!(v.modal, Modal::None | Modal::Search)
                            || v.closing.is_some()
                            || v.editing_pdf(cx).is_some()
                            || tab(cx, id).picture().is_some_and(|p| p.editor.active())
                        {
                            return;
                        }
                        match step {
                            Step::Command(cmd) => v.act(cmd, w, cx),
                            Step::Screen(forward) => {
                                if let Some(f) = tab_mut(cx, id).flow_mut() {
                                    f.brake();
                                    f.list.scroll_by(
                                        f.list.viewport_bounds().size.height
                                            * if forward { 0.85 } else { -0.85 },
                                    );
                                    state(cx).remember(id);
                                    cx.notify();
                                }
                            }
                            Step::Image(n) => {
                                text_view::media::change(cx, id, n);
                                cx.notify();
                            }
                        }
                    })),
            )
    }
    pub(super) fn navigation_edges(
        &self,
        id: TabId,
        r: Rect,
        out: &mut Vec<Div>,
        cx: &Context<Self>,
    ) {
        let e = tab(cx, id);
        if r.w <= 180.
            || r.h <= 110.
            || self.frame.bare
            || e.visual_route().is_some()
            || e.picture().is_some()
            || e.is_surface()
        {
            return;
        }
        let book = e.book_position();
        let mut host = r.host();
        let mut any = false;
        for left in [true, false] {
            let step = if let Some(s) = e.pdf() {
                let cmd = if s.source.active {
                    direction(left, false)
                } else {
                    direction(
                        left,
                        s.spread.mode == PageLayoutMode::Double
                            && s.spread.order == SpreadOrder::RightToLeft,
                    )
                };
                let forward = cmd == Cmd::Next;
                let can = if s.source.active {
                    if forward {
                        s.source.current() + 1 < s.meta.pages.len()
                    } else {
                        s.source.current() > 0
                    }
                } else {
                    s.layout
                        .offset_spread(s.current(), if forward { 1 } else { -1 })
                        .is_some()
                };
                if !can {
                    continue;
                }
                Step::Command(cmd)
            } else if let Some(pos) = book {
                if (left && pos.current <= 1) || (!left && pos.current >= pos.total) {
                    continue;
                }
                Step::Command(Cmd::BookStep(if left { -1 } else { 1 }))
            } else if let Some(f) = e.flow() {
                if !flow_rail::can_scroll(f, !left) {
                    continue;
                }
                Step::Screen(!left)
            } else {
                continue;
            };
            if self.edge_clear(id, r.h, left, cx) {
                any = true;
                host = host.child(self.edge_arrow(id, left, step, cx));
            }
        }
        if any {
            out.push(host);
        }
    }
    pub(crate) fn edge_clear(&self, id: TabId, h: f32, left: bool, cx: &App) -> bool {
        if !self.app_fullscreen() {
            return true;
        }
        let mid = h * 0.5;
        let find = tab(cx, id).find();
        // 按钮中心取正文净矩形；短的上下分栏宁可不画，也不遮住退出、查找和底栏。
        mid > 22. + (self.web_top() - self.pane_top(id, cx)).max(0.)
            && (self.full_bar_alpha(id) == 0. || mid > 105.)
            && (left || find.is_none_or(|f| !f.expanded && mid > 105.))
    }
}

#[test]
fn edge_command_obeys_spread_order() {
    assert_eq!(direction(true, false), Cmd::Prev);
    assert_eq!(direction(false, false), Cmd::Next);
    assert_eq!(direction(true, true), Cmd::Next);
    assert_eq!(direction(false, true), Cmd::Prev);
}
