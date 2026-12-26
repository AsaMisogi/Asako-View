//! 拖动使用 GPUI 的窗口级捕获，而非只监听标签命中区。Windows 的鼠标捕获可在窗口外收到松键。
use super::*;
use gpui::{MouseDownEvent, MouseMoveEvent, MouseUpEvent, WindowControlArea};
mod dock;
pub use dock::{TabDockTarget, window_closed};
const TAB: f32 = 226.;
// 狭窄时一格正好占满滚动视口。绘制、拖拽、跨窗命中必须用同一个步长。
fn tab_span(width: f32) -> f32 {
    width.clamp(104., TAB)
}
pub const SETTINGS_TITLE: f32 = 36.;
const LEFT: f32 = 45.;
const MODE: f32 = 34.;
fn group(t: Theme) -> Div {
    row()
        .flex_none()
        .p(px(2.))
        .gap(px(1.))
        .bg(t.chrome)
        .rounded(px(11.))
}
fn outside(p: Point<Pixels>, w: &Window) -> bool {
    p.y > px(36. + 36.) || p.y < px(0.) || p.x < px(0.) || p.x > w.viewport_size().width
}
#[derive(Clone, Copy)]
pub struct TabDrag {
    pub id: TabId,
    origin: Point<Pixels>,
    p: Point<Pixels>,
    original: usize,
    grab_x: f32,
    pub started: bool,
    pub detach: bool,
}
impl WorkspaceWindow {
    // 只移动被抓取的一项，取消时还原原下标；期间新增的标签不能被旧快照覆盖。
    pub fn cancel_tab_drag(&mut self, cx: &mut App) -> bool {
        let Some(Drag::Tab(d)) = self.drag else {
            return false;
        };
        dock::set_target(None, cx);
        self.drag = None;
        if let Some(i) = self.nav.tabs.iter().position(|&id| id == d.id) {
            self.nav.tabs.remove(i);
            self.nav
                .tabs
                .insert(d.original.min(self.nav.tabs.len()), d.id);
        }
        self.reveal = true;
        true
    }
    fn dirty_dot(&self, t: Theme, probe: usize, cx: &App) -> Div {
        div()
            .relative()
            .flex_none()
            .size(px(7.))
            .rounded_full()
            .bg(t.accent)
            .when(app(cx).test, |d| d.child(self.probe_exact(probe)))
    }
    pub fn tab_ghost(
        &mut self,
        d: TabDrag,
        dims: gpui::Size<Pixels>,
        cx: &App,
        frame: &mut anim::Frame,
    ) -> Div {
        let t = colors(cx, self.preferences(cx));
        let tab = tab(cx, d.id);
        let v = self.ui.detach.to(f32::from(d.detach), 125, frame);
        let target = app(cx).tab_dock.filter(|target| target.tab_id == d.id);
        let column = target.and_then(|t| t.column);
        let docking = target.is_some();
        let blend = self.ui.dock.to(f32::from(docking), 110, frame);
        let x = (d.p.x - px(d.grab_x)).clamp(px(4.), (dims.width - px(TAB + 4.)).max(px(4.)));
        let y = (d.p.y - px(14.)).clamp(px(4.), (dims.height - px(76.)).max(px(4.)));
        col()
            .absolute()
            .left(x)
            .top(px(5.) + (y - px(5.)) * v)
            .w(px(TAB))
            .h(px(if column.is_some() { 34. } else { 34. + 32. * v }))
            .bg(t.elevated)
            .border_1()
            .border_color(mix(t.line, t.accent, 0.7))
            .rounded(px(9.))
            .shadow_lg()
            .opacity(0.96)
            .overflow_hidden()
            .child(
                row()
                    .flex_none()
                    .h(px(32.))
                    .px(px(12.))
                    .gap(px(8.))
                    .child(icon(tab.icon(), 16.).text_color(t.accent))
                    .child(div().flex_1().min_w_0().truncate().child(tab.title()))
                    .when(tab.dirty(&app(cx).notes), |row| {
                        row.child(self.dirty_dot(t, smoke::GHOST_DOT, cx))
                    }),
            )
            .when(v > 0. && column.is_none(), |d| {
                let hint = |glyph, text: &'static str, opacity: f32| {
                    row()
                        .absolute()
                        .inset_0()
                        .justify_center()
                        .gap(px(6.))
                        .text_size(px((12. * self.preferences(cx).ui_font_scale).min(16.)))
                        .opacity(opacity)
                        .child(icon(glyph, 15.).text_color(t.accent))
                        .child(text)
                };
                d.child(
                    div()
                        .relative()
                        .flex_none()
                        .h(px(32.))
                        .bg(t.soft)
                        .text_color(t.accent)
                        .opacity(v)
                        .child(hint("tear", tr("松开以移到独立窗口"), 1. - blend))
                        .child(hint("plus", tr("松开以合并到此窗口标签栏"), blend)),
                )
            })
    }
    pub fn theme_button(&self, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let anchor = self.theme_anchor.clone();
        self.button(
            "theme",
            tr("切换主题"),
            Cmd::ThemeMenu,
            self.modal == Modal::ThemeMenu,
            cx,
        )
        .relative()
        .child(
            gpui::canvas(move |b, _, _| anchor.set(b), |_, _, _, _| {})
                .absolute()
                .inset_0(),
        )
    }

    pub fn tear(&mut self, id: TabId, pos: Point<Pixels>, w: &mut Window, cx: &mut Context<Self>) {
        if self.transferring.is_some() {
            return;
        }
        let mut b = w.bounds();
        b.origin += pos - point(px(76.), px(18.));
        if let Some(d) = w.display(cx) {
            let work = d.visible_bounds();
            b.size.width = b.size.width.min(work.size.width * 0.9);
            b.size.height = b.size.height.min(work.size.height * 0.9);
            // 即使拖到屏幕边缘，也至少让新窗口的标题栏留在工作区。
            b.origin.x = b.origin.x.clamp(work.left(), work.right() - px(200.));
            b.origin.y = b.origin.y.clamp(work.top(), work.bottom() - px(100.));
        }
        self.transferring = Some(id);
        let opened = open_window(Some(b), Some(id), false, cx);
        cx.spawn_in(w, async move |this, cx| {
            let result = opened.await;
            let _ = this.update_in(cx, |this, w, cx| {
                this.transferring = None;
                match result {
                    Ok(_) => this.remove(id, true, w, cx),
                    Err(e) => {
                        this.message = Some(trf!("无法拆分窗口：{e}", [e]));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
    pub fn capture(&self, cx: &Context<Self>) -> impl IntoElement {
        let entity = cx.weak_entity();
        // 在最上层绘制阶段设置全窗光标，跨过文字、菜单、滚动轨也不会变回箭头。
        // GPUI 每一帧重新采集光标；松手、Esc、取消拖动后无需手动恢复。
        let grabbing = self
            .drag
            .is_some_and(|d| !matches!(d, Drag::Tab(t) if !t.started))
            || self.picture_editor_dragging(cx);
        gpui::canvas(
            |_, _, _| (),
            move |_, _, w, _| {
                if grabbing {
                    w.set_window_cursor_style(CursorStyle::ClosedHand);
                }
                let brake = entity.clone();
                w.on_mouse_event(move |_: &gpui::MouseDownEvent, phase, _, cx| {
                    if phase.capture() {
                        let _ = brake.update(cx, |this, cx| {
                            // 前一次抬键可能发生在别的窗口；新一次按下不能覆盖未入栈的笔迹。
                            this.finish_ink(cx);
                            if this.cancel_tab_drag(cx) {
                                cx.notify();
                            }
                            this.brake_flow(cx);
                        });
                    }
                });
                let view = entity.clone();
                w.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                    if !phase.capture() {
                        return;
                    }
                    let _ = view.update(cx, |this, cx| {
                        if e.pressed_button != Some(MouseButton::Left) && this.cancel_tab_drag(cx) {
                            cx.notify();
                        }
                        if e.pressed_button.is_none() {
                            // 捕获丢失后鼠标回到窗口时不补画悬空的最后一段。
                            this.finish_ink(cx);
                            this.hud_pointer(e.position, w, cx);
                            return;
                        }
                        let Some(drag) = this.drag else { return };
                        let p = e.position;
                        match drag {
                            Drag::Split(index) => {
                                if let Some(split) = &mut this.split {
                                    split.resize_at(index, e.position);
                                }
                            }
                            Drag::Field(anchor) => this.drag_field(anchor, p, w),
                            Drag::FindScroll(id, offset) => find::drag_list(id, p, offset, cx),
                            Drag::Picture(grab) => this.picture_drag(grab, p, w, cx),
                            Drag::Text(id, start, _) => {
                                this.drag_text(id, start, p, cx);
                            }
                            Drag::Margin(b) => this.drag_margin(b, p, cx),
                            Drag::FlowPan(id, last) => this.pan_flow(id, last, p, cx),
                            Drag::FlowRail(g) => g.drag(p, cx),
                            Drag::Scroll(g) => this.drag_scroll(g, p),
                            Drag::Rail(grab) => this.drag_rail(grab, p, cx),
                            Drag::Pan(start) => {
                                if let Some(id) = this.nav.reading() {
                                    let s = edit(cx, id);
                                    let now = Instant::now();
                                    s.direct(
                                        (
                                            f32::from(start.x - p.x) as f64,
                                            f32::from(start.y - p.y) as f64,
                                        ),
                                        now,
                                    );
                                    this.pan_samples
                                        .push(now, (s.view.scroll_x, s.view.scroll_y));
                                    // 拖动中只改视口；抬手（含甩动尾程）再提交一次书签。
                                    this.drag = Some(Drag::Pan(p));
                                }
                            }
                            Drag::Select(origin) => this.selecting(origin, p, cx),
                            Drag::Ink(id) => this.extend_ink(id, p, cx),
                            Drag::Tab(mut d) => {
                                let diff = p - d.origin;
                                if !d.started && f32::from(diff.x).hypot(f32::from(diff.y)) < 5. {
                                    return;
                                }
                                d.started = true;
                                d.p = p;
                                let id = d.id;
                                let detach = outside(p, w);
                                let target = if detach {
                                    dock::hit(this, id, p, w, cx)
                                } else {
                                    None
                                };
                                dock::set_target(target, cx);
                                if !detach
                                    && let Some(from) = this.nav.tabs.iter().position(|t| *t == id)
                                {
                                    let to = ((f32::from(p.x - this.tab_scroll.offset().x)
                                        - this.tabs_left(cx))
                                        / this.last_tab_span())
                                        as usize;
                                    let to = to.min(this.nav.tabs.len() - 1);
                                    if from != to {
                                        this.nav.tabs.remove(from);
                                        this.nav.tabs.insert(to, id);
                                    }
                                }
                                d.detach = detach;
                                this.drag = Some(Drag::Tab(d));
                            }
                        }
                        cx.notify();
                    });
                });
                w.on_mouse_event(move |e: &MouseUpEvent, phase, w, cx| {
                    if !phase.capture() {
                        return;
                    }
                    let _ = entity.update(cx, |this, cx| {
                        if this.ui.icons.get_mut().release() {
                            cx.notify();
                        }
                        if let Some(Drag::Ink(id)) = this.drag {
                            if e.button == MouseButton::Left && this.nav.reading() == Some(id) {
                                this.extend_ink(id, e.position, cx);
                            }
                            this.finish_ink(cx);
                            return;
                        }
                        let Some(drag) = this.drag.take() else {
                            return;
                        };
                        if let Drag::FindScroll(id, offset) = drag {
                            find::drag_list(id, e.position, offset, cx);
                        }
                        if let Drag::Picture(grab) = drag {
                            this.picture_drag(grab, e.position, w, cx);
                            cx.notify();
                        }
                        if let Drag::Text(id, start, single) = drag {
                            this.end_text_drag(id, start, e.position, single, w, cx);
                        }
                        if let Drag::FlowRail(g) = drag {
                            g.drag(e.position, cx);
                            state(cx).remember(g.id);
                        }
                        if let Drag::FlowPan(id, last) = drag {
                            this.pan_flow(id, last, e.position, cx);
                            this.drag = None;
                            state(cx).remember(id);
                        }
                        if let Drag::Margin(b) = drag {
                            this.drag_margin(b, e.position, cx);
                        }
                        if let Drag::Rail(grab) = drag {
                            this.drag_rail(grab, e.position, cx);
                            if let Some(id) = this.nav.reading() {
                                state(cx).remember(id);
                            }
                        }
                        if let Drag::Select(origin) = drag {
                            this.selecting(origin, e.position, cx);
                            if let Some(id) = this.nav.reading()
                                && doc(cx, id).selection.end.is_none()
                            {
                                // 单击没有形成选区，也不能把临时按下页传给下一次插件命令。
                                edit(cx, id).selection.clear();
                            }
                        }
                        if let Drag::Pan(last) = drag
                            && let Some(id) = this.nav.reading()
                        {
                            let now = Instant::now();
                            let s = edit(cx, id);
                            if last != e.position {
                                s.direct(
                                    (
                                        f32::from(last.x - e.position.x) as f64,
                                        f32::from(last.y - e.position.y) as f64,
                                    ),
                                    now,
                                );
                            }
                            s.release(now);
                            state(cx).remember(id);
                        }
                        if let Drag::Tab(d) = drag {
                            dock::set_target(None, cx);
                            if d.started && e.button == MouseButton::Left && outside(e.position, w)
                            {
                                // 松键有自己的坐标；不能把最后一次 Move 的目标当作承诺。
                                if let Some(target) = dock::hit(this, d.id, e.position, w, cx) {
                                    if target.source_window == target.target_window {
                                        if let Some(slot) = target.column {
                                            this.insert_column(d.id, slot, w, cx);
                                        }
                                    } else {
                                        this.merge_tab(target, w, cx);
                                    }
                                } else if this.nav.tabs.len() > 1 {
                                    this.tear(d.id, e.position, w, cx);
                                }
                            } else if e.button == MouseButton::Left
                                && this.nav.reading() != Some(d.id)
                            {
                                this.activate(d.id, w, cx);
                            }
                        }
                        cx.notify();
                    });
                });
            },
        )
        .absolute()
        .size_0()
    }
    // 工具栏被 F11 或偏好隐藏时，把唯一的主页入口移到标题栏；拖拽索引共用同一原点。
    fn last_tab_span(&self) -> f32 {
        tab_span(f32::from(self.tab_scroll.bounds().size.width))
    }
    fn tabs_left(&self, cx: &App) -> f32 {
        LEFT + if self.header(cx) == 36. { 36. } else { 0. }
            + if self.workspace_badge { 120. } else { 48. }
    }
    fn home_button(&self, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let hint = if self.nav.home && self.nav.active.is_some() {
            tr("返回阅读|Alt+Home")
        } else {
            tr("回到主页|Alt+Home")
        };
        self.button("home", hint, Cmd::Desk, self.nav.home, cx)
    }
    /// 设置与正文共用窗口控件；标题区交给原生命中测试，保留拖动、双击和贴边布局。
    pub fn settings_titlebar(&self, w: &Window, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let bar = row()
            .flex_none()
            .w_full()
            .h(px(SETTINGS_TITLE))
            .bg(t.chrome)
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag)
                    .child(row().w(px(LEFT)).justify_center().child(logo(25.)))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(tr("设置")))
                    .when_some(app(cx).routing.name(w), |r, name| {
                        r.child(
                            div()
                                .ml_2()
                                .min_w_0()
                                .truncate()
                                .text_color(t.muted)
                                .child(format!("·  {name}")),
                        )
                    }),
            );
        self.window_controls(bar, w, cx)
    }

    fn window_controls(&self, mut bar: Div, w: &Window, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let settings = self.settings_only;
        let width = f32::from(w.viewport_size().width);
        for name in [
            "minus",
            if w.is_maximized() { "restore" } else { "max" },
            "close",
        ] {
            // 极窄的竖图退出后至少留出放大与关闭，避免窗口只能靠快捷键找回。
            if width < 130. && name == "minus" {
                continue;
            }
            bar = bar.child(
                row()
                    .id(gpui::SharedString::from(format!("win-{name}")))
                    .h_full()
                    .w(px(if width < 330. { 32. } else { 46. }))
                    .justify_center()
                    .hover(move |s| {
                        if name == "close" {
                            s.bg(rgb(0xe99990)).text_color(rgb(0x451d1a))
                        } else {
                            s.bg(t.line)
                        }
                    })
                    .active(move |s| s.bg(t.canvas))
                    .tooltip(move |_, cx| {
                        let hint = match name {
                            "minus" => tr("最小化"),
                            #[cfg(windows)]
                            "close" if !settings && tray::will_hide(cx, true) => {
                                tr("隐藏到托盘|Ctrl+Q 完全退出")
                            }
                            "close" => tr("关闭窗口|Alt+F4"),
                            "restore" => tr("还原"),
                            _ => tr("最大化"),
                        };
                        cx.new(|_| Tip::action(hint)).into()
                    })
                    .map(|r| self.icon_events(r, anim::IconId("system", name, 0), cx))
                    .child(self.glyph(anim::IconId("system", name, 0), 15., false, t.ink, cx))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        #[cfg(windows)]
                        if !settings && name == "minus" && tray::hide(w, cx, false) {
                            return;
                        }
                        match name {
                            "minus" => w.minimize_window(),
                            "close" if settings => w.remove_window(),
                            "close" => this.close_plan(save::Target::Window, w, cx),
                            _ if !this.frame.locked => w.zoom_window(),
                            _ => {}
                        }
                    })),
            );
        }
        bar
    }
    /// 小于工作台最小宽度时，原有标签区有可能只剩十几个像素。
    /// 显示当前文件名和未保存状态，保留拖窗、切换标签和系统窗口按钮。
    fn compact_title(&mut self, w: &Window, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let width = f32::from(w.viewport_size().width);
        let mut bar = row().flex_none().w_full().h(px(36.)).bg(t.chrome);
        if width >= 200. {
            bar = bar.child(
                row()
                    .id("compact-file")
                    .w(px(40.))
                    .justify_center()
                    .cursor_pointer()
                    .child(logo(23.))
                    .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::FileMenu, w, cx))),
            );
        }
        let mut name = row()
            .flex_1()
            .min_w_0()
            .h_full()
            .window_control_area(WindowControlArea::Drag);
        if let Some(id) = self.nav.active {
            let s = tab(cx, id);
            name = name.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(ui_size(12.))
                    .child(s.title()),
            );
            if s.dirty(&app(cx).notes) {
                name = name.child(self.dirty_dot(t, smoke::ACTIVE_DOT, cx));
            }
        }
        bar = bar.child(name);
        if self.nav.tabs.len() > 1 && width >= 300. {
            for (icon, back) in [("prev", true), ("next", false)] {
                bar = bar.child(self.button_in(
                    anim::IconId("tab", icon, 0),
                    tr("切换标签页"),
                    Cmd::NextTab(back),
                    false,
                    cx,
                ));
            }
        }
        // 给文件名与窗口控件留足空间后，紧凑模式也可快速召回扩展。
        let (extensions, _) = self.extension_bar(width - 396., cx);
        bar = bar.children(extensions);
        // 紧凑栏通过提示显示版本及实际动作。
        if let Some((_, tip)) = app(cx).updates.reminder() {
            bar = bar.child(
                row()
                    .id("update-available-compact")
                    .flex_none()
                    .h(px(24.))
                    .px(px(7.))
                    .mr(px(4.))
                    .rounded_full()
                    .gap(px(4.))
                    .bg(t.soft)
                    .border_1()
                    .border_color(mix(t.accent, t.line, 0.45))
                    .text_color(t.accent)
                    .hover(move |r| r.bg(t.elevated).border_color(t.accent))
                    .active(move |r| r.bg(t.line))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(div().size(px(6.)).rounded_full().bg(t.accent))
                    .child(icon("refresh", 13.))
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(tip.clone())).into())
                    .on_click(cx.listener(|this, _, w, cx| this.view_update(w, cx))),
            );
        }
        self.window_controls(bar, w, cx)
    }

    /// 只在退出贴图后仍小于正常下限时做水平滚动。GPUI 原生支持滚轮映射到
    /// 唯一的可滚轴，箭头让没有滚轮的用户也能到达两端，不缩小点击目标。
    pub(crate) fn fit_tools(&self, tools: Div, cx: &Context<Self>) -> Div {
        let Some(scroll) = &self.frame.tool_scroll else {
            return tools;
        };
        let t = theme(cx);
        let arrow = |forward: bool| {
            let handle = scroll.clone();
            let glyph = if forward { "next" } else { "prev" };
            row()
                .id(("scroll-tools", usize::from(forward)))
                .w(px(26.))
                .h_full()
                .flex_none()
                .justify_center()
                .cursor_pointer()
                .text_color(t.accent)
                .hover(move |r| r.bg(t.soft))
                .child(icon(glyph, 15.))
                .on_click(cx.listener(move |_, _, _, cx| {
                    let step = (handle.bounds().size.width - px(46.)).max(px(30.));
                    let dx = if forward { -step } else { step };
                    let x = (handle.offset().x + dx).clamp(-handle.max_offset().x, px(0.));
                    handle.set_offset(point(x, px(0.)));
                    cx.notify();
                }))
        };
        row()
            .flex_none()
            .w_full()
            .h(px(42.))
            .bg(t.surface)
            .child(arrow(false))
            .child(
                row()
                    .id("narrow-tools")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_x_scroll()
                    .track_scroll(scroll)
                    // 由内容决定滚动范围。翻译、字号和扩展按钮都会改变实际宽度。
                    .child(tools.w(gpui::auto()).min_w(px(660.))),
            )
            .child(arrow(true))
    }

    pub fn tabbar(&mut self, w: &Window, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        if w.viewport_size().width < px(580.) {
            self.reveal = true;
            return self.compact_title(w, cx);
        }
        let group = app(cx).routing.name(w);
        self.workspace_badge = group.is_some();
        let trial = self.trial_label(cx);
        let update = app(cx).updates.reminder();
        let reserve = if trial.is_some() { 100. } else { 0. }
            + if self.split.is_some() { 60. } else { 0. }
            + if update.is_some() { 116. } else { 0. };
        // 从可拖动留白开始让位，窄窗仍保留标签和窗口控制键。
        let available = f32::from(w.viewport_size().width) - self.tabs_left(cx) - 330. - reserve;
        // 无标签时直接使用留白。有标签时优先保证一格可读；若再窄就用紧凑标题，
        // 而不是保留一截看不到修改点和关闭键的文件名。
        let occupied = !self.nav.tabs.is_empty();
        if occupied && available < 104. {
            self.reveal = true;
            return self.compact_title(w, cx);
        }
        let budget = if occupied {
            (available - 136.).max((available - 104.).min(98.))
        } else {
            available
        };
        let (extension_bar, bar_width) = self.extension_bar(budget, cx);
        let width = (available - bar_width)
            .max(0.)
            .min(TAB * self.nav.tabs.len() as f32);
        // 缩窄窗口时也让活动标签的右端（修改标记和关闭键）留在可见区域。
        let span = tab_span(width);
        if self.reveal
            || span != self.last_tab_span()
            || px(width) < self.tab_scroll.bounds().size.width
        {
            self.reveal = false;
            if let Some(i) = self
                .nav
                .tabs
                .iter()
                .position(|&id| Some(id) == self.nav.active)
            {
                let x = f32::from(self.tab_scroll.offset().x);
                let offset = x.min(width - (i + 1) as f32 * span).max(-(i as f32) * span);
                self.tab_scroll.set_offset(point(px(offset), px(0.)));
            }
        }
        let mut tabs = row()
            .id("tabs")
            .h_full()
            .w(px(width))
            .overflow_x_scroll()
            .track_scroll(&self.tab_scroll)
            .on_scroll(cx.listener(|this, e: &gpui::ScrollEvent, _, cx| {
                let d = e.delta.pixel_delta(px(28.));
                if d.x == px(0.) {
                    let x = this.tab_scroll.offset().x + d.y;
                    this.tab_scroll.set_offset(point(x.min(px(0.)), px(0.)));
                    cx.notify();
                }
            }));
        for &id in &self.nav.tabs {
            let s = tab(cx, id);
            let active =
                self.nav.reading() == Some(id) || self.nav.active == Some(id) && s.is_surface();
            let glyph = s.icon();
            if matches!(self.drag,Some(Drag::Tab(d)) if d.id==id && d.started) {
                tabs = tabs.child(
                    row()
                        .flex_none()
                        .relative()
                        .w(px(span))
                        .h_full()
                        .child(
                            div()
                                .absolute()
                                .inset(px(4.))
                                .rounded(px(7.))
                                .border_1()
                                .border_dashed()
                                .border_color(mix(t.line, t.accent, 0.55))
                                .bg(mix(t.canvas, t.soft, 0.42)),
                        )
                        .child(
                            div()
                                .absolute()
                                .top(px(4.))
                                .bottom(px(4.))
                                .w(px(2.))
                                .bg(t.accent)
                                .rounded_full(),
                        ),
                );
                continue;
            }
            let name = s.title();
            let dirty = s.dirty(&app(cx).notes);
            let tab = row()
                .id(("tab", id))
                .group("tab")
                .relative()
                .flex_none()
                .w(px(span))
                .mt(px(4.))
                .h(px(32.))
                .px(px(9.))
                .gap(px(7.))
                .rounded_t(px(8.))
                .text_size(ui_size(12.))
                .text_color(t.muted)
                .cursor_pointer()
                .when(active, |r| {
                    r.bg(t.surface)
                        .text_color(t.ink)
                        .border_x_1()
                        .border_t_1()
                        .border_color(t.line)
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left(px(12.))
                                .right(px(12.))
                                .h(px(2.))
                                .rounded_full()
                                .bg(t.accent),
                        )
                })
                .when(!active, |r| r.hover(move |s| s.bg(t.elevated)))
                .active(move |s| s.bg(t.line))
                .map(|r| self.icon_events(r, anim::IconId("tab", glyph, id), cx))
                .child(self.glyph(
                    anim::IconId("tab", glyph, id),
                    14.,
                    active,
                    if active { t.accent } else { t.muted },
                    cx,
                ))
                .child(div().min_w_0().flex_1().truncate().child(name))
                .when(dirty, |r| {
                    let probe = if active {
                        smoke::ACTIVE_DOT
                    } else {
                        smoke::INACTIVE_DOT
                    };
                    r.child(self.dirty_dot(t, probe, cx))
                })
                .child(
                    row()
                        .id(("x", id))
                        .flex_none()
                        .size(px(19.))
                        .rounded_md()
                        .justify_center()
                        .when(!active, |x| {
                            x.opacity(0.).group_hover("tab", |s| s.opacity(1.))
                        })
                        .hover(move |s| s.bg(t.line))
                        .active(move |s| s.bg(t.canvas))
                        .tooltip(move |_, cx| {
                            cx.new(|_| {
                                Tip::action(if active {
                                    tr("关闭标签页|Ctrl+W")
                                } else {
                                    tr("关闭标签页")
                                })
                            })
                            .into()
                        })
                        .map(|r| self.icon_events(r, anim::IconId("tab", "close", id), cx))
                        .child(self.glyph(
                            anim::IconId("tab", "close", id),
                            13.,
                            false,
                            t.muted,
                            cx,
                        ))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, w, cx| this.remove(id, false, w, cx))),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseDownEvent, w, cx| {
                        if e.click_count == 2
                            && prefs(cx).double_click_close
                            && this.nav.active == Some(id)
                        {
                            cx.stop_propagation();
                            this.remove(id, false, w, cx);
                            return;
                        }
                        let Some(original) = this.nav.tabs.iter().position(|&i| i == id) else {
                            return;
                        };
                        let left = this.tabs_left(cx)
                            + original as f32 * this.last_tab_span()
                            + f32::from(this.tab_scroll.offset().x);
                        // 先保留当前正文。否则一按下第三个标签，原有两栏已经被切走，
                        // 无法再把它拖入原来的布局。普通单击在抬键时完成切换。
                        // 主页没有可比较的正文；先像原来一样返回对应标签，拆走后
                        // 另一份文档才会在旧窗口可见，支持从独立窗口拖回来并排。
                        if this.nav.home {
                            this.activate(id, w, cx);
                        }
                        this.reveal = false;
                        this.ui.detach = Default::default();
                        this.ui.dock = Default::default();
                        this.drag = Some(Drag::Tab(TabDrag {
                            id,
                            original,
                            p: e.position,
                            origin: e.position,
                            grab_x: f32::from(e.position.x) - left,
                            started: false,
                            detach: false,
                        }));
                    }),
                )
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, w, cx| this.remove(id, false, w, cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                        this.modal =
                            Modal::Tab(id, f32::from(e.position.x), f32::from(e.position.y));
                        cx.notify();
                    }),
                );
            tabs = tabs.child(tab);
        }
        let mut bar = row()
            .relative()
            .flex_none()
            .w_full()
            .h(px(36.))
            .bg(t.chrome)
            .child(
                row().w(px(LEFT)).h_full().justify_center().child(
                    row()
                        .id("file-menu")
                        .size(px(30.))
                        .justify_center()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .when(self.modal == Modal::FileMenu, |r| {
                            r.bg(t.soft).border_1().border_color(t.accent)
                        })
                        .hover(move |r| r.bg(t.elevated).shadow_sm())
                        .active(move |r| r.bg(t.line))
                        .child(logo(25.))
                        .tooltip(|_, cx| cx.new(|_| Tip::text(tr("文件").into())).into())
                        .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::FileMenu, w, cx))),
                ),
            )
            .when(self.header(cx) == 36., |b| {
                b.child(row().w(px(36.)).child(self.home_button(cx)))
            })
            .child(
                row()
                    .w(px(if group.is_some() { 120. } else { 48. }))
                    .flex_none()
                    .child(
                        row()
                            .id("workspace-badge")
                            .h(px(28.))
                            .max_w_full()
                            .px_1()
                            .rounded_md()
                            .gap_1()
                            .cursor_pointer()
                            .text_color(t.muted)
                            .when(group.is_some() || self.modal == Modal::WorkspaceMenu, |r| {
                                r.bg(t.soft).text_color(t.accent)
                            })
                            .hover(move |r| r.bg(t.line).text_color(t.accent))
                            .child(icon("workspace", 17.))
                            .when_some(group, |r, name| {
                                r.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(ui_size(12.))
                                        .child(name.to_owned()),
                                )
                            })
                            .child(icon("down", 11.))
                            .when(self.modal != Modal::WorkspaceMenu, |r| {
                                r.tooltip(|_, cx| {
                                    cx.new(|_| Tip::text(tr("切换工作区").into())).into()
                                })
                            })
                            .on_click(
                                cx.listener(|this, _, w, cx| this.act(Cmd::WorkspaceMenu, w, cx)),
                            ),
                    ),
            )
            .child(tabs)
            .child(
                div()
                    .id("add-tab")
                    .when(app(cx).test, |r| {
                        r.relative().child(self.probe(smoke::ADD_TAB))
                    })
                    .mx(px(5.))
                    .child(self.button_in(
                        anim::IconId("tab", "plus", 0),
                        tr("新建主页标签|Ctrl+T"),
                        Cmd::NewHome,
                        false,
                        cx,
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            );
        if let Some((label, tip)) = update {
            bar = bar.child(
                row()
                    .id("update-available")
                    .flex_none()
                    .h(px(26.))
                    .px(px(9.))
                    .mr(px(4.))
                    .rounded_full()
                    .gap(px(5.))
                    .bg(t.soft)
                    .border_1()
                    .border_color(mix(t.accent, t.line, 0.45))
                    .text_color(t.accent)
                    .hover(move |r| r.bg(t.elevated).border_color(t.accent))
                    .active(move |r| r.bg(t.line))
                    .cursor_pointer()
                    .text_size(ui_size(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(div().size(px(6.)).rounded_full().bg(t.accent))
                    .child(label)
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(tip.clone())).into())
                    .on_click(cx.listener(|this, _, w, cx| this.view_update(w, cx))),
            );
        }
        bar = bar.children(extension_bar).child(self.button_in(
            anim::IconId("tab", "star", 0),
            tr("收藏夹|Ctrl+D"),
            Cmd::Favorites,
            self.modal == Modal::Favorites,
            cx,
        ));
        if let Some(label) = trial {
            bar = bar.child(
                row()
                    .id("trial-open")
                    .h(px(26.))
                    .px_2()
                    .rounded_md()
                    .gap_1()
                    .bg(t.soft)
                    .text_color(t.accent)
                    .cursor_pointer()
                    .text_size(ui_size(12.))
                    .child(label)
                    .child(icon("down", 13.))
                    .tooltip(|_, cx| cx.new(|_| Tip::text(tr("尝试重新打开").into())).into())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.modal = Modal::Trial;
                        cx.notify();
                    })),
            );
        }
        if let Some(s) = &self.split {
            bar = bar
                .child(self.button_in(
                    anim::IconId("tab", "sync-scroll", 0),
                    tr("同步滚动与移动"),
                    Cmd::LinkPanes,
                    s.linked,
                    cx,
                ))
                .child(self.button_in(
                    anim::IconId("tab", "rows", 0),
                    if s.stacked {
                        tr("左右分栏")
                    } else {
                        tr("上下分栏")
                    },
                    Cmd::StackPanes,
                    s.stacked,
                    cx,
                ));
        }
        if self.supports(Cmd::Split(None), cx) {
            bar = bar.child(self.button_in(
                anim::IconId("tab", "pair", 0),
                if self.split.is_some() {
                    tr("退出分栏|Ctrl+\\")
                } else {
                    tr("分栏对照 · 可拖标签到正文两侧|Ctrl+\\")
                },
                Cmd::Split(None),
                self.split.is_some(),
                cx,
            ));
        }
        let collapsed = prefs(cx).bars_collapsed;
        bar = bar.child(
            self.button_in(
                anim::IconId("tab", if collapsed { "expand" } else { "bars" }, 0),
                if collapsed {
                    tr("展开工具栏与底栏|Ctrl+Shift+B")
                } else {
                    tr("收起工具栏与底栏|Ctrl+Shift+B")
                },
                Cmd::BarsToggle,
                collapsed,
                cx,
            )
            .when(app(cx).test, |r| {
                r.relative().child(self.probe(smoke::BARS))
            })
            .mr(px(6.)),
        );
        bar = self.window_controls(bar, w, cx);
        if let Some(d) = app(cx).tab_dock
            && d.column.is_none()
            && d.target_window == w.window_handle().window_id()
        {
            // 放在滚动裁剪区外；空栏也有槽，末端、滚出视口的插槽贴住可见边缘。
            let left = self.tabs_left(cx);
            let x = left
                + (d.insert_index as f32 * span + f32::from(self.tab_scroll.offset().x))
                    .clamp(0., width.max(0.));
            bar = bar.child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(px(x - 8.))
                    .w(px(16.))
                    .h(px(31.))
                    .rounded(px(6.))
                    .bg(gpui::Rgba {
                        a: 0.18,
                        ..t.accent
                    })
                    .child(
                        div()
                            .absolute()
                            .top(px(1.))
                            .bottom(px(1.))
                            .left(px(6.5))
                            .w(px(3.))
                            .rounded_full()
                            .bg(t.accent)
                            .when(app(cx).test, |d| {
                                d.child(self.probe_exact(smoke::DOCK_LINE))
                            }),
                    ),
            );
        }
        bar
    }

    pub fn inline_ink(&self, w: &Window, cx: &App) -> bool {
        self.header(cx) > 36. && w.viewport_size().width >= px(1040.)
    }

    pub fn toolbar(&self, w: &Window, cx: &Context<Self>) -> Div {
        self.fit_tools(self.document_tools(w, cx), cx)
    }
    fn document_tools(&self, w: &Window, cx: &Context<Self>) -> Div {
        use Cmd::*;
        let t = theme(cx);
        let c = prefs(cx);
        // 最小窗口缩短组间空白和图标槽，保留工具与实际倍率；笔盒仍可浮在画布上。
        let narrow = w.viewport_size().width < px(790.);
        let slot = if narrow { 26. } else { 30. };
        let tool = |name, hint, cmd, on, cx: &Context<Self>| {
            self.button(name, hint, cmd, on, cx).w(px(slot))
        };
        let mut left = row()
            .flex_none()
            .gap(px(if narrow { 0. } else { 3. }))
            .child(self.home_button(cx).w(px(slot)));
        let mut middle = row().gap(px(8.)).flex_none();
        let mut right = row().gap(px(if narrow { 0. } else { 2. })).flex_none();
        let reading = self.nav.reading();
        if reading.is_some() && self.supports(Side, cx) {
            left = left
                .child(tool(
                    "side",
                    tr("文档侧边栏"),
                    Side,
                    self.side && !self.clean && self.drawer != tree::DRAWER,
                    cx,
                ))
                .when(self.supports(Tree, cx), |l| {
                    l.child(self.tree_button(cx).w(px(slot)))
                })
                .child(line(t));
        }
        left = left
            .child(tool("open", tr("打开文档|Ctrl+O"), Open, false, cx))
            .child(tool(
                "tear",
                tr("在新窗口打开|Ctrl+Shift+O"),
                OpenSeparate,
                false,
                cx,
            ));
        if let Some(id) = reading
            && tab(cx, id).flow().is_some()
        {
            return self.flow_toolbar(id, left, w, cx);
        }
        if let Some(id) = reading {
            middle = middle.child(self.mode_pill(id, cx));
            let s = doc(cx, id);
            let caps = s.capabilities();
            if caps.save_back {
                left = left.child(tool(
                    "save",
                    if s.meta.kind == DocumentKind::Epub {
                        tr("保存标注到阅读副本|Ctrl+S")
                    } else {
                        tr("写回保存到 PDF|Ctrl+S")
                    },
                    SavePdf(false),
                    false,
                    cx,
                ));
            }
            // 背板在最底层独立移动，三个热区在过渡中始终不变。
            let mut modes = row()
                .relative()
                .flex_none()
                .p(px(2.))
                .bg(t.chrome)
                .rounded(px(11.))
                .child(
                    div()
                        .absolute()
                        .top(px(2.))
                        .left(px(2. + self.ui.mode.value() * MODE))
                        .h(px(28.))
                        .w(px(MODE))
                        .bg(t.elevated)
                        .border_1()
                        .border_color(t.line)
                        .rounded(px(9.))
                        .shadow_sm(),
                );
            for (name, hint, cmd, active) in [
                (
                    "select",
                    tr("划词选择|V"),
                    Hand(false),
                    !self.hand && !self.pen,
                ),
                ("hand", tr("抓手平移|H"), Hand(true), self.hand),
                ("ink", tr("手绘墨迹|P"), Pen, self.pen),
            ] {
                if !cmd.supported(caps) {
                    continue;
                }
                modes = modes.child(tool(name, hint, cmd, active, cx).w(px(MODE)));
            }
            if caps.text_selection || caps.canvas_annotations {
                middle = middle.child(modes);
            }
            // 窄窗用画布上的独立笔盒，保证色宽与主要工具都能直接点到。
            if self.pen && self.inline_ink(w, cx) {
                middle = middle.child(self.ink_tools(cx).opacity(self.ui.tool_pop.value()));
            } else if !self.pen
                && caps.text_selection
                && caps.canvas_annotations
                && w.viewport_size().width >= px(880.)
            {
                use annotations::Annotate::*;
                let selected = !doc(cx, id).selection.lines.is_empty();
                let mut marks = row();
                for (name, hint, op) in [
                    ("highlight", tr("高亮"), Highlight(annotation::Color::Amber)),
                    ("underline", tr("下划线"), Underline),
                    ("note", tr("添加批注"), Note(None)),
                ] {
                    if selected {
                        marks = marks.child(tool(name, hint, Mark(op), false, cx));
                    } else {
                        marks = marks.child(
                            row()
                                .id(name)
                                .w(px(30.))
                                .h(px(28.))
                                .justify_center()
                                .opacity(0.70)
                                .hover(|s| s.opacity(1.))
                                .child(icon(name, 16.).text_color(t.muted))
                                .tooltip(move |_, cx| {
                                    cx.new(|_| Tip::text(trf!("{hint} · 请先选中文字", [hint])))
                                        .into()
                                }),
                        );
                    }
                }
                middle = middle.child(marks);
            }
            if w.viewport_size().width >= px(1040.) && !self.pen {
                right = right.child(
                    group(t)
                        .child(self.text_chip("A−", Font(-1), false, cx).tooltip(|_, cx| {
                            cx.new(|_| {
                                Tip::action(tr("纸面等比缩小 · 提取文字后可单独调字号|Ctrl+Alt+-"))
                            })
                            .into()
                        }))
                        .child(self.text_chip("A+", Font(1), false, cx).tooltip(|_, cx| {
                            cx.new(|_| {
                                Tip::action(tr("纸面等比放大 · 提取文字后可单独调字号|Ctrl+Alt+="))
                            })
                            .into()
                        })),
                );
            }
            if (caps.text_selection || caps.thumbnails) && w.viewport_size().width >= px(960.) {
                let mut group = group(t);
                if caps.text_selection {
                    group = group.child(tool(
                        "selbar",
                        if c.show_selection_bar {
                            tr("关闭划词悬浮条")
                        } else {
                            tr("开启划词悬浮条")
                        },
                        SelectionBar,
                        c.show_selection_bar,
                        cx,
                    ));
                }
                if caps.thumbnails {
                    group = group.child(tool(
                        "minimap",
                        if c.minimap_rail {
                            tr("切回常规滚动条")
                        } else {
                            tr("显示右侧缩略图条")
                        },
                        Minimap,
                        c.minimap_rail,
                        cx,
                    ));
                }
                right = right.child(group);
            }
            if ViewMenu.supported(caps) {
                let active = self.modal == Modal::ViewMenu;
                let glyph = anim::IconId("toolbar", "book", 0);
                let anchor = self.view_anchor.clone();
                // 记录真实槽位而非按右侧图标数量猜坐标，插件和不同格式增删工具都不影响锚点。
                let button = row()
                    .id("view-menu-trigger")
                    .relative()
                    .flex_none()
                    .h(px(29.))
                    .px(px(if narrow { 6. } else { 10. }))
                    .mx(px(if narrow { 2. } else { 5. }))
                    .justify_center()
                    .gap(px(4.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if active { t.soft } else { t.chrome })
                    .text_color(if active { t.accent } else { t.ink })
                    .hover(move |r| r.bg(t.soft).text_color(t.accent))
                    .when(w.viewport_size().width >= px(960.), |r| {
                        r.child(self.glyph(glyph, 16., active, t.muted, cx))
                    })
                    .child(div().text_size(ui_size(12.)).child(if narrow {
                        tr("布局")
                    } else {
                        tr("页面布局")
                    }))
                    .child(
                        mono(cx)
                            .text_size(ui_size(12.))
                            .child(format!("{:.0}%", s.displayed().zoom() * 100.)),
                    )
                    .child(icon("down", 12.).text_color(t.muted))
                    .child(
                        gpui::canvas(move |b, _, _| anchor.set(b), |_, _, _, _| {})
                            .absolute()
                            .inset_0(),
                    )
                    .tooltip(|_, cx| {
                        cx.new(|_| Tip::text(tr("页面布局、双页顺序与缩放").into()))
                            .into()
                    })
                    .on_click(cx.listener(|this, _, w, cx| this.act(ViewMenu, w, cx)));
                right = right.child(self.icon_events(button, glyph, cx));
            }
            if caps.text_search {
                right = right.child(tool(
                    "search",
                    tr("全文搜索|Ctrl+F"),
                    Search,
                    self.find_open(cx),
                    cx,
                ));
            }
            if app(cx)
                .mods
                .catalog
                .commands(asakoview_plugin::Placement::Toolbar)
                .next()
                .is_some()
            {
                right = right.child(tool(
                    "down",
                    tr("工具栏 Mod 命令"),
                    Extensions(asakoview_plugin::Placement::Toolbar),
                    false,
                    cx,
                ));
            }
        }
        right = right
            .child(tool(
                "keys",
                tr("命令面板|Ctrl+K"),
                Palette,
                self.modal == Modal::Palette,
                cx,
            ))
            .child(line(t))
            .child(self.theme_button(cx))
            .when(self.supports(Invert, cx), |r| {
                r.child(tool("night", tr("夜间纸面"), Invert, c.dark_invert, cx))
            })
            .child(tool(
                "puzzle",
                tr("插件与 Mod"),
                Mods,
                self.settings_page == SettingsPage::Mods && self.modal == Modal::Settings,
                cx,
            ))
            .child(tool(
                "settings",
                tr("阅读设置|Ctrl+,"),
                Settings,
                self.modal == Modal::Settings && self.settings_page != SettingsPage::Mods,
                cx,
            ));
        if reading.is_some() {
            right = right.child(self.bare_button(cx)).child(tool(
                "focus",
                tr("纯净阅读|F11"),
                Clean,
                self.clean,
                cx,
            ));
        }
        row()
            .flex_none()
            .w_full()
            .h(px(42.))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu))
            .px(px(if narrow { 6. } else { 10. }))
            .gap(px(if narrow { 4. } else { 8. }))
            .bg(t.surface)
            .border_b_1()
            .border_color(t.line)
            .child(left)
            .child(div().flex_1())
            .child(middle)
            .child(div().flex_1())
            .child(right)
    }
}
