//! 窗口全屏只按所有权边界配对；GPUI 的 Windows toggle 在下一轮消息泵才生效。
//! App 可以容纳同一时刻的 DOM 请求。切签只撤销 DOM，不能撤销用户的窗口选择。
use super::*;
use extensions::Fullscreen as Dom;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    #[default]
    None,
    App(Option<Dom>),
    Extension(Dom),
}

#[derive(Default)]
pub(crate) struct Fullscreen {
    owner: Owner,
    pub(crate) restore_pending: bool,
    // 两种原生样式不能交叠。退出贴图等到 DWM 撤销约束，反向则等普通客户区重新布局。
    pub(super) after_paper: bool,
    pub(super) paper_after: Option<TabId>,
    edge: Edge,
}

impl Fullscreen {
    pub(super) fn clear_hint(&mut self) {
        self.edge.hint = false;
        self.edge.notice = Default::default();
    }
    pub(crate) fn dom(&self) -> Option<Dom> {
        match self.owner {
            Owner::None => None,
            Owner::App(dom) => dom,
            Owner::Extension(dom) => Some(dom),
        }
    }

    pub(crate) fn exit_command(&self, cmd: Cmd, old: Modal) -> bool {
        matches!(self.owner, Owner::Extension(_))
            && (cmd == Cmd::Borderless || cmd == Cmd::Cancel && old == Modal::None)
    }

    // true 对应恰好一次原生进入。隐藏时尚未归还的全屏可直接转交。
    fn acquire(&mut self, owner: Owner) -> bool {
        let enter = self.owner == Owner::None && !self.restore_pending;
        self.owner = owner;
        self.restore_pending = false;
        enter
    }

    pub(crate) fn acquire_app(&mut self) -> bool {
        self.acquire(Owner::App(self.dom()))
    }

    pub(crate) fn acquire_dom(&mut self, dom: Dom) -> bool {
        self.acquire(match self.owner {
            Owner::App(_) => Owner::App(Some(dom)),
            _ => Owner::Extension(dom),
        })
    }

    pub(crate) fn release_dom(&mut self) -> Option<Dom> {
        let dom = self.dom()?;
        if matches!(self.owner, Owner::App(_)) {
            self.owner = Owner::App(None);
        } else {
            self.release();
        }
        Some(dom)
    }

    fn release(&mut self) {
        if std::mem::take(&mut self.owner) != Owner::None {
            self.restore_pending = true;
        }
        self.edge = Edge::default();
    }

    pub(crate) fn take_restore(&mut self, visible: bool) -> bool {
        visible && std::mem::take(&mut self.restore_pending)
    }

    pub(super) fn protects_geometry(&self) -> bool {
        self.owner != Owner::None || self.restore_pending || self.after_paper
    }
}

fn visible(w: &Window) -> bool {
    #[cfg(windows)]
    {
        !tray::hidden(w)
    }
    #[cfg(not(windows))]
    {
        w.is_visible()
    }
}

impl WorkspaceWindow {
    pub(crate) fn app_fullscreen(&self) -> bool {
        matches!(self.fullscreen.owner, Owner::App(_))
    }

    pub(crate) fn restore_view_window(&mut self, w: &Window) {
        if self.fullscreen.restore_pending && self.fullscreen.take_restore(visible(w)) {
            w.toggle_fullscreen();
        }
    }

    pub(crate) fn enter_dom_fullscreen(&mut self, dom: Dom, w: &Window) {
        if self.fullscreen.acquire_dom(dom) {
            w.toggle_fullscreen();
        }
    }

    fn enter_app_fullscreen(&mut self, w: &Window, cx: &mut Context<Self>) {
        let fs = &mut self.fullscreen;
        fs.after_paper = false;
        if fs.acquire_app() {
            w.toggle_fullscreen();
        }
        fs.edge.hint = true;
        let deadline = Instant::now() + Duration::from_millis(1600);
        fs.edge.deadline = Some(deadline);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1600))
                .await;
            let _ = this.update(cx, |v, cx| {
                if v.fullscreen.edge.deadline == Some(deadline) {
                    v.fullscreen.edge.hint = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn leave_app_fullscreen(&mut self, w: &Window) {
        self.fullscreen.after_paper = false;
        if self.app_fullscreen() {
            self.leave_view_fullscreen(w);
            self.fullscreen.release();
            self.reset_reading_tools();
            self.restore_view_window(w);
        }
    }

    pub(super) fn toggle_app_fullscreen(&mut self, w: &Window, cx: &mut Context<Self>) {
        if self.app_fullscreen() || self.fullscreen.after_paper {
            self.leave_app_fullscreen(w);
            return;
        }
        self.fullscreen.paper_after = None;
        self.extensions.immersive = None;
        if self.frame.bare {
            self.toggle_window(Cmd::Borderless, w, cx);
        }
        if self.frame.ready_for_fullscreen(w) && visible(w) {
            self.enter_app_fullscreen(w, cx);
        } else {
            self.fullscreen.after_paper = true;
        }
    }

    pub(super) fn switch_to_paper(&mut self, w: &Window, cx: &App) {
        self.leave_app_fullscreen(w);
        if let Some((slot, _)) = self.main_surface(cx) {
            self.extensions.immersive = Some(slot);
        } else {
            self.fullscreen.paper_after = self.nav.reading();
        }
    }

    pub(super) fn sync_fullscreen(&mut self, w: &Window, cx: &mut Context<Self>) {
        if self.fullscreen.after_paper && visible(w) {
            if self.frame.ready_for_fullscreen(w) {
                self.enter_app_fullscreen(w, cx);
            } else {
                w.request_animation_frame();
            }
        }
        if let Some(id) = self.fullscreen.paper_after {
            if self.nav.reading() != Some(id) || !self.supports(Cmd::Borderless, cx) {
                self.fullscreen.paper_after = None;
            } else if visible(w) {
                if !w.is_fullscreen()
                    && !self.fullscreen.restore_pending
                    && self.chrome.title.h > 0.
                    && self.chrome.title.w == f32::from(w.viewport_size().width)
                {
                    self.fullscreen.paper_after = None;
                    self.toggle_window(Cmd::Borderless, w, cx);
                }
                w.request_animation_frame();
            }
        }
    }

    pub(crate) fn fullscreen_button(&self, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let on = self.app_fullscreen();
        let button = self.button(
            if on { "exit-fullscreen" } else { "fullscreen" },
            if on {
                tr("退出沉浸全屏")
            } else {
                tr("沉浸全屏")
            },
            Cmd::ImmersiveFullscreen,
            on,
            cx,
        );
        #[cfg(all(test, windows))]
        let button = super::native_tests::immersive::probe(button, false);
        button
    }
}

// 热区和原生子窗共用同一个上边界。只裁掉与上沿相交的部分，上下分栏不重复缩进。
const EDGE: f32 = 5.;
const BAND: f32 = 60.;

#[derive(Default)]
struct Edge {
    hint: bool,
    deadline: Option<Instant>,
    hover: bool,
    reveal: anim::Tween,
    notice: anim::Tween,
}

impl Edge {
    fn update(&mut self, y: Option<Pixels>) -> bool {
        let next = y.is_some_and(|y| y >= px(0.) && y < px(if self.hover { BAND } else { EDGE }));
        if next == self.hover {
            return false;
        }
        self.hover = next;
        if next {
            self.hint = false;
            self.notice = Default::default();
        }
        true
    }
}

impl WorkspaceWindow {
    pub(crate) fn fullscreen_pointer(&mut self, y: Option<Pixels>, cx: &mut Context<Self>) {
        if self.app_fullscreen()
            && self.fullscreen.edge.update(
                y.filter(|_| self.modal == Modal::None)
                    .map(|p| (p - px(if self.tools_visible() { 42. } else { 0. })).max(px(0.))),
            )
        {
            cx.notify();
        }
    }

    pub(crate) fn web_top(&self) -> f32 {
        let e = &self.fullscreen.edge;
        if !self.app_fullscreen() {
            return 0.;
        }
        let tools = if self.tools_visible() { 42. } else { 0. };
        if e.hover || e.hint || e.reveal.value() > 0. || e.notice.value() > 0. {
            tools + BAND
        } else {
            tools.max(EDGE)
        }
    }

    pub(super) fn fullscreen_overlay(
        &mut self,
        frame: &mut anim::Frame,
        cx: &Context<Self>,
    ) -> Option<Div> {
        if !self.app_fullscreen() {
            return None;
        }
        let t = theme(cx);
        let e = &mut self.fullscreen.edge;
        if self.modal != Modal::None || self.closing.is_some() || self.brush.is_some() {
            *e = Edge::default();
            return None;
        }
        let reveal = e.reveal.to(f32::from(e.hover), 140, frame);
        let notice = e.notice.to(f32::from(e.hint), 160, frame);
        let opacity = reveal.max(notice);
        if opacity == 0. {
            return None;
        }
        let mut pill = row()
            .rounded_full()
            .border_1()
            .border_color(t.line)
            .shadow_md()
            .bg(t.elevated)
            .gap_2()
            .h(px(42.))
            .pl(px(14.))
            .pr(px(5.))
            .text_size(px(13.))
            .whitespace_nowrap()
            .max_w(gpui::relative(0.96));
        if reveal > 0. {
            let title = self
                .nav
                .active
                .filter(|&id| !self.nav.home || tab(cx, id).is_surface())
                .map(|id| tab(cx, id).title())
                .unwrap_or_else(|| "AsakoView".into());
            pill = pill
                .occlude()
                .child(icon("fullscreen", 16.).text_color(t.muted))
                .child(div().min_w_0().max_w(px(180.)).truncate().child(title))
                .when(self.active_tools(cx), |p| {
                    p.child(self.toggle_tools_button(cx))
                })
                .child(
                    row()
                        .id("exit-immersive")
                        .cursor_pointer()
                        .flex_none()
                        .gap_2()
                        .rounded_full()
                        .px(px(12.))
                        .h(px(30.))
                        .ml_1()
                        .bg(t.accent)
                        .text_color(t.on_accent())
                        .hover(move |s| s.bg(mix(t.accent, t.ink, 0.12)))
                        .child(icon("exit-fullscreen", 16.).text_color(t.on_accent()))
                        .child(tr("退出沉浸全屏"))
                        .child(div().text_size(px(11.)).opacity(0.9).child("Esc"))
                        .map(|button| {
                            #[cfg(all(test, windows))]
                            let button = super::native_tests::immersive::probe(button, true);
                            button
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|v, _, w, cx| {
                            if v.app_fullscreen() {
                                v.leave_app_fullscreen(w);
                                cx.notify();
                            }
                        })),
                );
        } else {
            pill = pill
                .pr(px(14.))
                .child(icon("fullscreen", 16.).text_color(t.accent))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(tr("已进入沉浸全屏 · 按 Esc 或移至顶部退出")),
                );
        }
        Some(
            row()
                .absolute()
                .top(px(
                    9. + if self.tools_visible() { 42. } else { 0. } - 6. * (1. - opacity)
                ))
                .w_full()
                .justify_center()
                .child(pill.opacity(opacity)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rapid_toggles_and_hidden_handoff_pair_once() {
        let mut s = Fullscreen::default();
        for _ in 0..10 {
            assert!(s.acquire_app());
            assert!(s.protects_geometry());
            assert!(!s.acquire_app());
            s.release();
            s.release();
            assert!(!s.take_restore(false));
            assert!(s.protects_geometry());
            assert!(s.take_restore(true));
            assert!(!s.take_restore(true));
            assert!(!s.protects_geometry());
        }
        assert!(s.acquire_app());
        s.release();
        assert!(!s.acquire_app());
        assert!(!s.take_restore(true));
        s.release();
        assert!(s.take_restore(true));
    }

    #[test]
    fn edge_can_reach_exit_without_replaying_hint() {
        let mut edge = Edge {
            hint: true,
            ..Default::default()
        };
        assert!(!edge.update(Some(px(12.))));
        assert!(edge.update(Some(px(1.))));
        assert!(!edge.hint);
        assert!(!edge.update(Some(px(32.))));
        assert!(edge.hover);
        assert!(edge.update(None));
        assert!(!edge.hover && !edge.hint);
        assert!(edge.update(Some(px(0.))));
        assert!(edge.update(Some(px(BAND))));
        assert!(!edge.hover);
    }
}
