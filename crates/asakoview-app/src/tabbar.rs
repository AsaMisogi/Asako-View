//! 拖动使用 GPUI 的窗口级捕获，而非只监听标签命中区。Windows 的鼠标捕获可在窗口外收到松键。
use super::*;
use gpui::{MouseDownEvent, MouseMoveEvent, MouseUpEvent, WindowControlArea};
mod dock;
pub(crate) mod model;
mod organize;
pub use dock::{TabDockTarget, window_closed};
use model::*;
mod layout;
mod panels;
mod vertical;
use layout::Item;
pub(crate) use layout::{StripLayout, TitleMetrics};
pub const SETTINGS_TITLE: f32 = 36.;
const LEFT: f32 = 45.;
const GHOST: f32 = 200.;

// 左右按钮组和系统键都按实际绘制范围保护，不把中间拖带算成按钮。
fn protect_buttons(bar: Div, _slot: usize) -> Div {
    #[cfg(windows)]
    let bar = bar.child(
        gpui::canvas(
            |_, _, _| (),
            move |b, _, w, _| frame::title_buttons(_slot, b, w),
        )
        .absolute()
        .inset_0(),
    );
    bar
}

impl extensions::TabLook {
    /// 只轻染当前状态的底色，保留主题原有的正文、悬停和选中对比。
    fn background(&self, base: gpui::Rgba) -> gpui::Rgba {
        self.tint.map_or(base, |tint| {
            let dark = gpui::Hsla::from(base).l < 0.5;
            mix(base, tint, if dark { 0.13 } else { 0.08 })
        })
    }

    /// 徽章只占分配给它的宽度。字形特别宽时由 GPUI 截断，不挤压关闭热区。
    fn badge(&self, t: Theme, width: f32, compact: bool) -> Option<Div> {
        let text = self.badge.as_ref()?;
        let accent = self.accent.unwrap_or(t.accent);
        let height = if compact { 12. } else { 16. };
        Some(
            row()
                .flex_none()
                .justify_center()
                .h(px(height))
                .max_w(px(width))
                .px(px(if compact { 3. } else { 4. }))
                .rounded(px(5.))
                .bg(mix(t.surface, accent, 0.16))
                .text_color(t.ink)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(if compact { 9. } else { 10. }))
                .line_height(px(height))
                .child(div().min_w_0().truncate().child(text.clone())),
        )
    }

    /// 44px 细轨和拥挤的横签将徽章移到图标正下方，右上角留给 6px 状态点。
    fn strip_icon(&self, t: Theme, active: bool, compact: bool) -> Div {
        let color = if active { t.accent } else { t.muted };
        if compact && let Some(badge) = self.badge(t, 30., true) {
            return col()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(30.))
                .gap(px(1.))
                .child(self.icon(13., color))
                .child(badge);
        }
        self.icon(15., color)
    }
}

#[derive(Default)]
pub struct TabUi {
    // 每个水平栏保留自己的滚动位置；竖签仍用窗口唯一的 strip。
    pub panes: Vec<StripLayout>,
    pub floating: bool,
    pub(crate) hover: u64,
    pub width: Option<u16>,
    pub preview: Option<GroupId>,
    pub workspace_fallback: Pixels,
    pub badge: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    pub anchor: Point<Pixels>,
    pub notice: Option<(usize, Instant)>,
    pub tip: Option<TabId>,
    pub include: bool,
    pub results: gpui::ScrollHandle,
    pub hovered: Option<(GroupId, Instant)>,
}
#[derive(Clone, Copy)]
pub struct TabDrag {
    pub id: TabId,
    origin: Point<Pixels>,
    p: Point<Pixels>,
    pub bundle: Option<GroupId>,
    grab_x: f32,
    pub started: bool,
    pub detach: bool,
}
impl split::Split {
    pub(crate) fn title_commands(&self) -> [(&'static str, &'static str, Cmd); 3] {
        [
            ("sync-scroll", tr("同步滚动"), Cmd::LinkPanes),
            if self.stacked {
                ("pair", tr("左右分栏"), Cmd::StackPanes)
            } else {
                ("rows", tr("上下分栏"), Cmd::StackPanes)
            },
            ("collapse", tr("退出分栏"), Cmd::Split(None)),
        ]
    }
}
impl WorkspaceWindow {
    // 拖动只归按下时的签所有。越过隔条不改目标；关闭、换签或切换阅读模式则丢弃旧坐标。
    pub(crate) fn validate_rail_drag(&mut self, cx: &App) {
        let (id, valid) = match self.drag {
            Some(Drag::Rail(g)) => (
                g.id,
                app(cx)
                    .sessions
                    .get(&g.id)
                    .is_some_and(|e| e.pdf().is_some_and(|s| !s.source.active)),
            ),
            Some(Drag::FlowRail(g)) => (
                g.id,
                app(cx).sessions.get(&g.id).is_some_and(|e| {
                    e.flow().is_some() && e.mode() == g.mode && e.visual_route().is_none()
                }),
            ),
            _ => return,
        };
        if !valid || self.nav.reading() != Some(id) || self.frame.bare {
            self.drag = None;
            self.drag_button = MouseButton::Left;
        }
    }
    /// 捕获丢失不等于在最后一个坐标松开：不补笔、不打开链接、不拆窗、
    /// 不甩出惯性。保留已形成的选择与已落下的笔迹；新拖动默认属于左键。
    pub fn cancel_interaction(&mut self, cx: &mut Context<Self>) {
        if self.drag.is_some() {
            self.paper_links.cancel();
        }
        if matches!(self.drag, Some(Drag::Picture(_))) {
            self.canvas_clicks = Default::default();
        }
        self.drag_button = MouseButton::Left;
        match self.drag {
            None => {
                if self.ui.icons.get_mut().release() {
                    cx.notify();
                }
                return;
            }
            Some(Drag::Ink(_)) => self.finish_ink(cx),
            Some(Drag::Tab(_)) => {
                self.cancel_tab_drag(cx);
            }
            Some(Drag::Margin(_)) => self.commit_margin(cx),
            Some(Drag::Pan(_) | Drag::Rail(_) | Drag::Select(_)) => {
                let target = if let Some(Drag::Rail(g)) = self.drag {
                    Some(g.id)
                } else {
                    self.nav.reading()
                };
                if let Some(id) = target
                    && let Some(book) = state(cx).sessions.get_mut(&id).and_then(TabEntry::pdf_mut)
                {
                    book.stop_input();
                    if book.selection.end.is_none() {
                        book.selection.clear();
                    }
                    state(cx).remember(id);
                }
            }
            Some(Drag::FlowPan(..)) => self.brake_flow(cx),
            Some(Drag::FlowRail(g)) => {
                if let Some(f) = state(cx)
                    .sessions
                    .get_mut(&g.id)
                    .and_then(TabEntry::flow_mut)
                {
                    f.brake();
                }
            }
            Some(Drag::TabWidth) => self.tab_ui.width = None,
            Some(Drag::MarkdownMedia(text_view::media::Grab::Pan { tab, at, .. })) => {
                if let Some(s) = state(cx)
                    .sessions
                    .get_mut(&tab)
                    .and_then(TabEntry::text_mut)
                {
                    s.reading.brake(at);
                }
            }
            Some(Drag::Text(id, ..)) => {
                if let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::text_mut) {
                    s.reading.cancel_image();
                }
            }
            Some(
                Drag::MarkdownMedia(_)
                | Drag::TreeWidth(_)
                | Drag::Grid(_)
                | Drag::Pdf(_)
                | Drag::Field(_)
                | Drag::SideScroll(..)
                | Drag::ThumbZoom(..)
                | Drag::ThumbPage(_)
                | Drag::FindScroll(..)
                | Drag::Scroll(_)
                | Drag::Picture(_)
                | Drag::Split(_),
            ) => {}
        }
        self.drag = None;
        self.ui.icons.get_mut().release();
        cx.notify();
    }
    // 拖动期间只投影预排，取消不需要写回历史顺序。
    pub fn cancel_tab_drag(&mut self, cx: &mut App) -> bool {
        if !matches!(self.drag, Some(Drag::Tab(_))) {
            return false;
        }
        self.drag = None;
        dock::set_target(None, cx);
        self.tab_ui.preview = None;
        self.tab_ui.hovered = None;
        self.reveal = true;
        true
    }
    fn dirty_dot(&self, t: Theme) -> Div {
        div()
            .relative()
            .flex_none()
            .size(px(7.))
            .rounded_full()
            .bg(t.accent)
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
        let look = self.tab_look(d.id, cx);
        let v = self.ui.detach.to(f32::from(d.detach), 125, frame);
        let target = app(cx).tab_dock.filter(|target| target.tab_id == d.id);
        let column = target.and_then(|t| t.column);
        let docking = target.is_some();
        let blend = self.ui.dock.to(f32::from(docking), 110, frame);
        let x = (d.p.x - px(d.grab_x)).clamp(px(4.), (dims.width - px(GHOST + 4.)).max(px(4.)));
        let y = (d.p.y - px(14.)).clamp(px(4.), (dims.height - px(76.)).max(px(4.)));
        col()
            .absolute()
            .left(x)
            .top(if self.strip.vertical || self.split.is_some() {
                y
            } else {
                px(5.) + (y - px(5.)) * v
            })
            .w(px(GHOST))
            .h(px(if column.is_some() { 34. } else { 34. + 32. * v }))
            .bg(look.background(t.elevated))
            .border_1()
            .border_color(mix(t.line, look.accent.unwrap_or(t.accent), 0.7))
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
                    .child(look.icon(16., t.accent))
                    .child(
                        div().flex_1().min_w_0().truncate().child(
                            d.bundle
                                .and_then(|g| self.nav.groups.group(g))
                                .map_or_else(|| look.title(tab), |g| g.title.clone()),
                        ),
                    )
                    .children(look.badge(t, 54., false))
                    .when(tab.dirty(&app(cx).notes), |row| {
                        row.child(self.dirty_dot(t).map(smoke_ui!(app(cx).isolated(), |d| {
                            d.child(self.probe_exact(smoke::GHOST_DOT))
                        })))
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
        let resizing_tree = matches!(self.drag, Some(Drag::TreeWidth(_)));
        gpui::canvas(
            |_, _, _| (),
            move |_, _, w, _| {
                if resizing_tree {
                    w.set_window_cursor_style(CursorStyle::ResizeLeftRight);
                } else if grabbing {
                    w.set_window_cursor_style(CursorStyle::ClosedHand);
                }
                let gesture = entity.clone();
                w.on_mouse_event(move |e: &gpui::ScrollEvent, phase, _, cx| {
                    if phase.capture() {
                        let _ = gesture.update(cx, |v, cx| {
                            v.cancel_reading_click();
                            v.paper_links.cancel();
                            v.thumb_wheel(e, cx);
                        });
                    }
                });
                let brake = entity.clone();
                w.on_mouse_event(move |e: &gpui::MouseDownEvent, phase, _, cx| {
                    if phase.capture() {
                        let _ = brake.update(cx, |this, cx| {
                            // 前一次抬键可能发生在别的窗口；新一次按下不能覆盖未入栈的笔迹。
                            if this.drag.is_some() && this.drag_button == e.button {
                                this.cancel_interaction(cx);
                            }
                            this.canvas_clicks.capture();
                            this.paper_links.cancel();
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
                        this.reading_move(e);
                        this.paper_links.travel(e.position);
                        if e.pressed_button.is_none() {
                            this.cancel_interaction(cx);
                            this.fullscreen_pointer(Some(e.position.y), cx);
                            this.hud_pointer(e.position, w, cx);
                            return;
                        }
                        this.validate_rail_drag(cx);
                        this.validate_tree_resize(cx);
                        let Some(drag) = this.drag else { return };
                        if e.pressed_button != Some(this.drag_button) {
                            return;
                        }
                        let p = e.position;
                        match drag {
                            Drag::TreeWidth(g) => {
                                // 跳过常规拖动末尾的无条件 notify，重复像素不重排窗口。
                                this.resize_tree(g, p.x, false, cx);
                                cx.stop_propagation();
                                return;
                            }
                            Drag::Split(index) => {
                                if let Some(split) = &mut this.split {
                                    split.resize_at(index, e.position);
                                }
                            }
                            Drag::SideScroll(..) | Drag::ThumbZoom(..) | Drag::ThumbPage(_) => {
                                this.side_motion(drag, p, false, w, cx);
                                cx.stop_propagation();
                                return;
                            }
                            Drag::Pdf(g) => this.drag_pdf(g, p, cx),
                            Drag::Field(anchor) => this.drag_field(anchor, p, w),
                            Drag::FindScroll(id, offset) => find::drag_list(id, p, offset, cx),
                            Drag::Picture(grab) => this.picture_drag(grab, p, w, cx),
                            Drag::Text(id, start, _) => {
                                this.drag_text(id, start, p, cx);
                            }
                            Drag::MarkdownMedia(grab) => grab.apply(p, cx),
                            Drag::Margin(b) => this.drag_margin(b, p, w, cx),
                            Drag::FlowPan(id, last) => this.pan_flow(id, last, p, cx),
                            Drag::FlowRail(g) => g.drag(p, cx),
                            Drag::Grid(g) => g.apply(p, cx),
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
                            Drag::TabWidth => {
                                this.tab_ui.width =
                                    Some((f32::from(p.x).round() as u16).clamp(180, 360))
                            }
                            Drag::Tab(mut d) => {
                                let diff = p - d.origin;
                                if !d.started && f32::from(diff.x).hypot(f32::from(diff.y)) < 5. {
                                    return;
                                }
                                if !d.started {
                                    this.drag_ticks(w, cx);
                                }
                                d.started = true;
                                d.p = p;
                                this.track_dock(d, w, cx);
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
                        this.reading_release(e, cx);
                        if this.drag.is_some() && e.button != this.drag_button {
                            return;
                        }
                        this.drag_button = MouseButton::Left;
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
                        this.validate_rail_drag(cx);
                        this.validate_tree_resize(cx);
                        let Some(drag) = this.drag.take() else {
                            return;
                        };
                        if matches!(
                            drag,
                            Drag::SideScroll(..) | Drag::ThumbZoom(..) | Drag::ThumbPage(_)
                        ) {
                            this.side_motion(drag, e.position, true, w, cx);
                            cx.stop_propagation();
                            return;
                        }
                        if let Drag::TreeWidth(g) = drag {
                            this.resize_tree(g, e.position.x, true, cx);
                            cx.stop_propagation();
                            return;
                        }
                        if let Drag::Pdf(_) = drag {
                            this.finish_pdf_drag(cx);
                        }
                        if let Drag::FindScroll(id, offset) = drag {
                            find::drag_list(id, e.position, offset, cx);
                        }
                        if let Drag::Picture(grab) = drag {
                            this.picture_drag(grab, e.position, w, cx);
                            if this.app_fullscreen() && matches!(grab, picture::Grab::Strip(..)) {
                                this.reading_pointer(Some(e.position), w, cx);
                            }
                            cx.notify();
                        }
                        if let Drag::Text(id, start, single) = drag {
                            this.end_text_drag(id, start, e.position, single, w, cx);
                        }
                        if let Drag::MarkdownMedia(grab) = drag {
                            grab.apply(e.position, cx);
                            if let text_view::media::Grab::Pan { tab, at, .. } = grab
                                && let Some(s) = state(cx)
                                    .sessions
                                    .get_mut(&tab)
                                    .and_then(TabEntry::text_mut)
                            {
                                s.reading.brake(at);
                            }
                            cx.notify();
                        }
                        if let Drag::Grid(g) = drag {
                            g.apply(e.position, cx);
                            cx.notify();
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
                            this.drag_margin(b, e.position, w, cx);
                            this.commit_margin(cx);
                        }
                        if let Drag::Rail(grab) = drag {
                            this.drag_rail(grab, e.position, cx);
                            state(cx).remember(grab.id);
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
                        // 先结算原有手势，再检查按下、抬起是否仍在同一链接且没有拖选。
                        if matches!(drag, Drag::Select(_) | Drag::Pan(_)) {
                            this.release_link(e, cx);
                        }
                        if let Drag::Tab(d) = drag {
                            this.drop_tab(d, e.position, w, cx);
                        }
                        if matches!(drag, Drag::TabWidth)
                            && let Some(width) = this.tab_ui.width.take()
                        {
                            this.pin_width(width, cx);
                        }
                        cx.notify();
                    });
                });
            },
        )
        .absolute()
        .size_0()
    }
    pub(crate) fn desk_returns(&self, cx: &App) -> bool {
        self.nav.home
            && !self
                .nav
                .active
                .is_some_and(|id| matches!(tab(cx, id).content, TabContent::Extension(_)))
            && self.nav.tabs.iter().any(|&id| !tab(cx, id).is_surface())
    }
    fn home_button(&self, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let hint = if self.desk_returns(cx) {
            tr("返回阅读|Alt+Home")
        } else {
            tr("回到主页|Alt+Home")
        };
        self.button_in(
            anim::IconId("tab", "home", 0),
            hint,
            Cmd::Desk,
            self.nav.home,
            cx,
        )
        .map(smoke_ui!(app(cx).isolated(), |r| {
            r.relative().child(self.probe_exact(smoke::DESK))
        }))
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

    fn window_controls(&self, bar: Div, w: &Window, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let settings = self.settings_only;
        let width = f32::from(w.viewport_size().width);
        let (count, system) = TitleMetrics::compact_system(width);
        // 以整组实绘边界保护三个自绘按钮，不猜测侧栏、标签和拖带分别占了多少宽。
        let mut buttons = row().relative().h_full().flex_none();
        for name in [
            "minus",
            if frame::maximized(w) {
                "restore"
            } else {
                "max"
            },
            "close",
        ] {
            // 极窄的竖图退出后至少留出放大与关闭，避免窗口只能靠快捷键找回。
            if count == 2 && name == "minus" {
                continue;
            }
            buttons = buttons.child(
                row()
                    .id(gpui::SharedString::from(format!("win-{name}")))
                    .h_full()
                    .flex_none()
                    .w(px(if width < 660. {
                        system
                    } else if self.settings_only {
                        46.
                    } else {
                        self.title_metrics.system
                    }))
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
                    .map(|button| {
                        // 只在真窗回归中记录实际绘制的图标与热区，不从 HWND 反推按钮状态。
                        #[cfg(all(test, windows))]
                        let button = window::native_tests::probe(button, name);
                        button
                    })
                    .on_click(cx.listener(move |this, _, w, cx| {
                        #[cfg(windows)]
                        if !settings && name == "minus" && tray::hide(w, cx, false) {
                            return;
                        }
                        match name {
                            "minus" => w.minimize_window(),
                            "close" if settings => w.remove_window(),
                            "close" => this.close_plan(save::Target::Window, w, cx),
                            // 系统双击、贴边和还原都可能发生在上次绘制之后，点击时重新取状态。
                            _ if !this.frame.locked && !this.frame.moving() => {
                                frame::toggle_maximized(w)
                            }
                            _ => {}
                        }
                    })),
            );
        }
        bar.child(protect_buttons(buttons, 0))
    }
    fn window_button(&self, cmd: Cmd, group: Option<&str>, cx: &Context<Self>) -> gpui::AnyElement {
        let m = &self.title_metrics;
        let key = m.key;
        match cmd {
            Cmd::Desk => self.home_button(cx).w(px(key)).into_any_element(),
            Cmd::WorkspaceMenu => {
                let t = theme(cx);
                let open = self.modal == Modal::WorkspaceMenu;
                let entity = self.entity_id;
                let anchor = self.tab_ui.badge.clone();
                let workspace_ink = if group.is_some() || self.modal == Modal::WorkspaceMenu {
                    t.accent
                } else {
                    t.muted
                };
                row()
                    .w(px(m.workspace))
                    .flex_none()
                    .child(
                        row()
                            .id("workspace-badge")
                            .relative()
                            .child(
                                gpui::canvas(
                                    |_, _, _| (),
                                    move |b, _, _, cx| {
                                        // 弹层先于 paint 构造，实测坐标变化后补一次定位。
                                        if anchor.replace(b) != b && open {
                                            cx.notify(entity);
                                        }
                                    },
                                )
                                .absolute()
                                .inset_0(),
                            )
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
                            .hover(move |r| r.bg(t.soft).text_color(t.accent))
                            .active(move |r| r.bg(t.soft))
                            .child(icon("workspace", 17.).text_color(workspace_ink))
                            .when_some(group.filter(|_| self.title_metrics.named), |r, name| {
                                r.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(ui_size(12.))
                                        .child(name.to_owned()),
                                )
                            })
                            .child(icon("down", 11.).text_color(workspace_ink))
                            .when(self.modal != Modal::WorkspaceMenu, |r| {
                                r.tooltip(|_, cx| {
                                    cx.new(|_| Tip::text(tr("切换工作区").into())).into()
                                })
                            })
                            .on_click(
                                cx.listener(|this, _, w, cx| this.act(Cmd::WorkspaceMenu, w, cx)),
                            ),
                    )
                    .into_any_element()
            }
            Cmd::ToggleVerticalTabs => self.vertical_switch(cx).w(px(key)).into_any_element(),
            Cmd::NewHome => self
                .button_in(
                    anim::IconId("tab", "plus", 0),
                    tr("新建主页标签|Ctrl+T"),
                    Cmd::NewHome,
                    false,
                    cx,
                )
                .w(px(m.key))
                .map(smoke_ui!(app(cx).isolated(), |r| {
                    r.relative().child(self.probe(smoke::ADD_TAB))
                }))
                .into_any_element(),
            Cmd::AllTabs => self
                .button_in(
                    anim::IconId("tab", "down", 0),
                    tr("全部标签与整理"),
                    Cmd::AllTabs,
                    false,
                    cx,
                )
                .w(px(m.key))
                .into_any_element(),
            Cmd::Favorites => self
                .button_in(
                    anim::IconId("tab", "star", 0),
                    tr("收藏夹|Ctrl+D"),
                    Cmd::Favorites,
                    self.modal == Modal::Favorites,
                    cx,
                )
                .w(px(m.key))
                .into_any_element(),
            Cmd::FoldExtensions => self
                .button_in(
                    anim::IconId("tab", "puzzle", 0),
                    if self.launcher_span(cx) > 0. {
                        tr("收起扩展栏 · 右键管理")
                    } else {
                        tr("展开扩展栏 · 右键管理")
                    },
                    Cmd::FoldExtensions,
                    self.launcher_span(cx) > 0.,
                    cx,
                )
                .w(px(key))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|v, _, w, cx| {
                        cx.stop_propagation();
                        v.ui.icons.get_mut().kick(anim::IconId("tab", "puzzle", 0));
                        v.act(Cmd::Mods, w, cx);
                    }),
                )
                .map(smoke_ui!(app(cx).testing_extensions(), |r| {
                    r.relative().child(self.probe_exact(smoke::FOLD))
                }))
                .map(smoke_ui!(app(cx).isolated(), |r| {
                    r.relative().child(self.probe_exact(smoke::MODS))
                }))
                .into_any_element(),
            Cmd::Settings => self
                .button_in(
                    anim::IconId("tab", "settings", 0),
                    tr("阅读设置|Ctrl+,"),
                    Cmd::Settings,
                    self.modal == Modal::Settings && self.settings_page != SettingsPage::Mods,
                    cx,
                )
                .w(px(key))
                .into_any_element(),
            Cmd::ImmersiveFullscreen => self.fullscreen_button(cx).w(px(key)).into_any_element(),
            Cmd::BarsToggle => {
                let collapsed = self.bars_collapsed(cx);
                self.button_in(
                    anim::IconId("tab", "bars", 0),
                    if collapsed {
                        tr("展开工具栏与底栏|Ctrl+Shift+B")
                    } else {
                        tr("收起工具栏与底栏|Ctrl+Shift+B")
                    },
                    Cmd::BarsToggle,
                    collapsed,
                    cx,
                )
                .w(px(key))
                .map(smoke_ui!(app(cx).isolated(), |r| {
                    r.relative().child(self.probe(smoke::BARS))
                }))
                .into_any_element()
            }
            _ => unreachable!("窗口栏只接受已注册命令"),
        }
    }

    fn compact_title(&self, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let mut name = row()
            .relative()
            .w(px(self.title_metrics.slots))
            .flex_none()
            .overflow_hidden()
            .h_full();
        let drag = div()
            .absolute()
            .inset_0()
            .occlude()
            .window_control_area(WindowControlArea::Drag);
        if let Some(id) = self.nav.active {
            let s = tab(cx, id);
            name = name.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(ui_size(12.))
                    .child(self.tab_look(id, cx).title(s)),
            );
            if s.dirty(&app(cx).notes) {
                name = name.child(self.dirty_dot(t).map(smoke_ui!(app(cx).isolated(), |d| {
                    d.child(self.probe_exact(smoke::ACTIVE_DOT))
                })));
            }
        }
        name.child(drag)
    }

    /// 标题栏只保留窗口级操作。两侧空白由系统处理拖窗、双击最大化和贴边。
    fn split_controls(&self, width: f32, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let split = self.split.as_ref().unwrap();
        let drag = || {
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .window_control_area(WindowControlArea::Drag)
        };
        let mut controls = row().flex_1().min_w_0().h_full().gap(px(3.)).child(drag());
        for (i, (glyph, label, cmd)) in split.title_commands().into_iter().enumerate() {
            let on = cmd == Cmd::LinkPanes && split.linked;
            let fill = if on {
                mix(t.chrome, t.accent, 0.15)
            } else {
                t.chrome
            };
            let show = width >= 300.
                || (width >= 234. && label.chars().count() <= 5)
                || (i == 0 && width >= 168.);
            controls = controls.child(
                row()
                    .id(("pane-command", i))
                    .min_w_0()
                    .h(px(26.))
                    .px(px(if width < 270. { 5. } else { 8. }))
                    .gap(px(4.))
                    .rounded_md()
                    .bg(fill)
                    .text_color(if on { t.accent } else { t.ink })
                    .hover(move |r| r.bg(mix(fill, t.accent, 0.1)))
                    .cursor_pointer()
                    .text_size(ui_size(12.))
                    .child(icon(glyph, 15.).text_color(if on { t.accent } else { t.ink }))
                    .when(show, |r| r.child(div().min_w_0().truncate().child(label)))
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(label.into())).into())
                    .on_click(cx.listener(move |v, _, w, cx| v.act(cmd, w, cx))),
            );
        }
        controls.child(drag())
    }
    /// 这里先生成所有栏的命中框。即使标题栏折叠，正文仍保留完整标签、加号和拖放目标。
    fn solve_pane_bars(&mut self) {
        let Some(split) = &self.split else { return };
        if split.bar == 0. || self.chrome.tab_visual.is_some() {
            self.tab_ui.panes.clear();
            return;
        }
        let reveal = std::mem::take(&mut self.reveal);
        self.strip = Default::default();
        self.tab_ui
            .panes
            .resize_with(split.panes.len(), Default::default);
        for (i, strip) in self.tab_ui.panes.iter_mut().enumerate() {
            let b = split.rects[i];
            let view = chrome_layout::Rect {
                x: b.left().into(),
                y: b.top().into(),
                w: (f32::from(b.size.width) - 32.).max(0.),
                h: split.bar,
            };
            *strip = StripLayout::pane_strip(
                split,
                Some(i),
                view,
                strip.offset,
                reveal || view.w != strip.view.w,
            );
        }
    }

    pub fn tabbar(&mut self, w: &Window, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let group = app(cx).routing.name(w);
        let trial = self.trial_label(cx);
        let update = app(cx).updates.reminder();
        let vertical = self.chrome.tab_visual.is_some();
        let split = self.split.is_some();
        self.solve_pane_bars();
        let nodes = self.surface_nodes(config::Surface::WindowBar, cx);
        let width = f32::from(w.viewport_size().width);
        self.title_metrics = TitleMetrics::measure(
            width,
            &nodes,
            group.is_some(),
            update.is_some(),
            trial.is_some(),
            split,
            vertical,
            self.nav.tabs.len() > 1,
            // 主页与独立扩展默认没有第二行；定制后改用实际的工作台工具栏。
            self.nav.home
                && !split
                && !self.toolbar_allowed(cx)
                && !self.immersive_view(cx)
                && !self
                    .preferences(cx)
                    .workbench
                    .surfaces
                    .contains_key(&self.doc_surface(true, cx)),
        );
        let slots = self.title_metrics.slots;
        let tabs = if split {
            if slots >= TitleMetrics::SPLIT_MIN {
                self.split_controls(slots, cx)
            } else {
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag)
            }
        } else if self.title_metrics.compact {
            if !vertical {
                self.strip = Default::default();
                self.reveal = true;
            }
            self.compact_title(cx)
        } else if vertical {
            self.vertical_title(cx)
        } else {
            self.solve_strip(
                chrome_layout::Rect {
                    x: self.title_metrics.left,
                    y: 0.,
                    w: slots,
                    h: 36.,
                },
                false,
            );
            self.horizontal(w, cx)
        };
        let m = &self.title_metrics;
        if !m.start.contains(&Cmd::WorkspaceMenu) && !m.end.contains(&Cmd::WorkspaceMenu) {
            // 隐藏原锚点时一起关闭旧弹层。由溢出菜单打开的工作区没有徽标，沿用本次菜单坐标。
            if self.tab_ui.badge.take().size.width > px(0.) && self.modal == Modal::WorkspaceMenu {
                self.modal = Modal::None;
            }
        }
        let mut left = row()
            .flex_none()
            .h_full()
            .relative()
            .when(m.logo > 0., |r| {
                r.child(
                    row()
                        .flex_none()
                        .w(px(m.logo))
                        .h_full()
                        .justify_center()
                        .child(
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
                                .active(move |r| r.bg(mix(t.soft, t.accent, 0.08)))
                                .child(logo(25.))
                                .tooltip(|_, cx| cx.new(|_| Tip::text(tr("文件").into())).into())
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.act(Cmd::FileMenu, w, cx)),
                                ),
                        ),
                )
            });
        for &cmd in &m.start {
            left = left.child(self.window_button(cmd, group, cx));
        }
        // 右区开头的标签工具跟随最后一签。移到其它命令之后时严格按用户顺序靠右。
        let adjacent = if !m.compact && !vertical && !split {
            m.end
                .iter()
                .take_while(|cmd| matches!(cmd, Cmd::NewHome | Cmd::AllTabs))
                .count()
        } else {
            0
        };
        let mut beside = row().flex_none().h_full().relative();
        for &cmd in &m.end[..adjacent] {
            beside = beside.child(self.window_button(cmd, group, cx));
        }
        let mut right = row().flex_none().h_full().relative();
        if m.arrows {
            for (icon, back) in [("prev", true), ("next", false)] {
                right = right.child(self.button_in(
                    anim::IconId("tab", icon, 0),
                    tr("切换标签页"),
                    Cmd::NextTab(back),
                    false,
                    cx,
                ));
            }
        }
        for &cmd in &m.end[adjacent..] {
            right = right.child(self.window_button(cmd, group, cx));
        }
        if m.more {
            right = right.child(
                row()
                    .id("window-overflow")
                    .flex_none()
                    .w(px(m.key))
                    .h(px(28.))
                    .justify_center()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(move |d| d.bg(t.soft))
                    .child(icon("more", 17.))
                    .tooltip(|_, cx| cx.new(|_| Tip::text(tr("更多").into())).into())
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.show_popup(
                            overlays::context::Source::WindowBar,
                            w.mouse_position(),
                            None,
                            None,
                            cx,
                        )
                    })),
            );
        }
        let drag_width = layout::DRAG_WIDTH
            .min((width - m.system * TitleMetrics::compact_system(width).0 as f32).max(0.));
        let mut bar = row()
            .relative()
            .flex_none()
            .w_full()
            .h(px(36.))
            .bg(t.chrome)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|v, e: &MouseDownEvent, _, cx| {
                    v.show_popup(
                        overlays::context::Source::WindowBar,
                        e.position,
                        None,
                        None,
                        cx,
                    );
                }),
            )
            .child(protect_buttons(left, 1))
            .child(tabs)
            .child(protect_buttons(beside, 3))
            .when(!split, |d| {
                d.child(
                    div()
                        .flex_1()
                        .h_full()
                        .window_control_area(WindowControlArea::Drag),
                )
            })
            .child(
                div()
                    .relative()
                    .flex_none()
                    .w(px(drag_width))
                    .h_full()
                    .window_control_area(WindowControlArea::Drag)
                    .map(smoke_ui!(app(cx).isolated(), |r| r
                        .child(self.probe_exact(smoke::TAB_DRAG)))),
            );
        if !vertical && !split && !m.compact {
            bar = bar.child(
                div()
                    .absolute()
                    .top(px(4.))
                    .left(px(self.strip.view.x))
                    .w(px(self.strip.view.w))
                    .h(px(layout::TAB_TOP - 4.))
                    .occlude()
                    .window_control_area(WindowControlArea::Drag),
            );
        }
        if let Some(label) = trial.filter(|_| m.badge > 0.) {
            bar = bar.child(
                row()
                    .id("trial-open")
                    .w(px(m.badge))
                    .flex_none()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .hover(move |r| r.bg(t.elevated))
                    .active(move |r| r.bg(mix(t.soft, t.accent, 0.08)))
                    .h(px(26.))
                    .px(px(if m.badge < 60. { 2. } else { 8. }))
                    .rounded_md()
                    .gap_1()
                    .bg(t.soft)
                    .text_color(t.accent)
                    .cursor_pointer()
                    .text_size(ui_size(12.))
                    .when(m.badge >= 60., |r| {
                        r.child(div().min_w_0().truncate().child(label))
                    })
                    .child(icon("down", 13.).text_color(t.accent))
                    .tooltip(|_, cx| cx.new(|_| Tip::text(tr("尝试重新打开").into())).into())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.modal = Modal::Trial;
                        cx.notify();
                    })),
            );
        }
        if let Some((label, tip)) = update.filter(|_| m.badge > 0.) {
            bar = bar.child(
                row()
                    .id("update-available")
                    .w(px(m.badge))
                    .justify_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .flex_none()
                    .h(px(26.))
                    .px(px(if m.badge < 60. { 2. } else { 8. }))
                    .rounded_full()
                    .gap(px(5.))
                    .bg(t.soft)
                    .border_1()
                    .border_color(mix(t.accent, t.line, 0.45))
                    .text_color(t.accent)
                    .hover(move |r| r.bg(t.elevated).border_color(t.accent))
                    .active(move |r| r.bg(mix(t.soft, t.accent, 0.08)))
                    .cursor_pointer()
                    .text_size(ui_size(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(div().size(px(6.)).rounded_full().bg(t.accent))
                    .when(m.badge >= 60., |r| {
                        r.child(div().min_w_0().truncate().child(label))
                    })
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(tip.clone())).into())
                    .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::About, w, cx))),
            );
        }
        self.window_controls(bar.child(protect_buttons(right, 2)), w, cx)
    }

    pub fn toolbar(&self, w: &Window, cx: &Context<Self>) -> Div {
        if let Some(book) = self.editing_pdf(cx) {
            return self.pdf_toolbar(book, w, cx);
        }
        self.build_tools(w.viewport_size().width.into(), Some(w), cx)
    }
}
