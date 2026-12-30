//! 横竖共用槽位和手势，只有横竖投影、顶底固定控件不同。细轨浮层
//! 不参与 ChromeLayout 的二次计算，因而不会在移入移出时反复重排正文。
use super::*;
use chrome_layout::Rect;
use config::TabAxis;
type Cx<'a> = Context<'a, WorkspaceWindow>;

impl WorkspaceWindow {
    pub(crate) fn tab_span(&self, cx: &App) -> f32 {
        let p = self.preferences(cx).tabs;
        if self.immersive_view(cx) || p.axis != TabAxis::Vertical {
            return 0.;
        }
        if let Some(width) = self.tab_ui.width {
            width.into()
        } else if p.pinned {
            p.width.into()
        } else {
            44.
        }
    }
    pub(crate) fn tab_preference(&mut self, cmd: Cmd, cx: &mut Cx) {
        let p = self.preferences(cx).tabs;
        match cmd {
            Cmd::ToggleVerticalTabs => set_pref_leaf(
                cx,
                "tabs.axis",
                if p.axis == TabAxis::Vertical {
                    TabAxis::Horizontal
                } else {
                    TabAxis::Vertical
                },
            ),
            Cmd::TabPin => set_pref_leaf(cx, "tabs.pinned", !p.pinned),
            Cmd::TabHover => set_pref_leaf(cx, "tabs.hover_expand", !p.hover_expand),
            Cmd::TabWidth(width) => set_pref_leaf(cx, "tabs.width", width.clamp(180, 360)),
            _ => return,
        }
        self.tab_ui.floating = false;
        self.tab_ui.hover += 1;
        self.reveal = true;
        app(cx).save();
        cx.refresh_windows();
    }
    pub(super) fn pin_width(&mut self, width: u16, cx: &mut Cx) {
        if !self.preferences(cx).tabs.pinned {
            set_pref_leaf(cx, "tabs.pinned", true);
        }
        self.tab_preference(Cmd::TabWidth(width), cx);
    }
    pub(super) fn vertical_switch(&self, cx: &Cx) -> gpui::Stateful<Div> {
        let t = theme(cx);
        let on = self.preferences(cx).tabs.axis == TabAxis::Vertical;
        let ink = if on { t.accent } else { t.ink };
        row()
            .id("tab-axis")
            .relative()
            .map(smoke_ui!(app(cx).isolated(), |r| r
                .child(self.probe_exact(smoke::TAB_AXIS))))
            .flex_none()
            .h(px(28.))
            .rounded_md()
            .justify_center()
            .cursor_pointer()
            .when(on, |r| r.bg(t.soft))
            .hover(move |r| r.bg(t.soft))
            .child(
                div()
                    .size(px(16.))
                    .h(px(14.))
                    .border_1()
                    .border_color(ink)
                    .rounded(px(3.))
                    .p(px(2.))
                    .child(div().w(px(4.)).h_full().rounded(px(1.)).bg(ink)),
            )
            .tooltip(|_, cx| {
                cx.new(|_| Tip::shortcut(tr("垂直标签页"), "Ctrl+Shift+,"))
                    .into()
            })
            .on_click(cx.listener(|v, _, w, cx| v.act(Cmd::ToggleVerticalTabs, w, cx)))
    }
    pub(super) fn vertical_title(&self, m: TitleMetrics, cx: &Cx) -> Div {
        let t = theme(cx);
        let mut title = row()
            .flex_1()
            .min_w_0()
            .h_full()
            .gap_2()
            .pl_2()
            .window_control_area(WindowControlArea::Drag);
        let id = self.nav.active;
        if let Some(id) = id {
            let entry = tab(cx, id);
            let look = self.tab_look(id, cx);
            title = title
                .child(look.icon(15., t.ink))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(ui_size(12.))
                        .child(look.title(entry)),
                )
                .children(look.badge(t, 64., false))
                .when(entry.dirty(&app(cx).notes), |d| {
                    d.child(self.dirty_dot(t).map(smoke_ui!(app(cx).isolated(), |d| {
                        d.child(self.probe_exact(smoke::ACTIVE_DOT))
                    })))
                });
        }
        row()
            .flex_none()
            .w(px(m.slots + m.key))
            .h_full()
            .child(title)
            .when_some(id, |r, id| r.child(self.close_button(id, true, cx)))
    }
    fn close_button(&self, id: TabId, active: bool, cx: &Cx) -> gpui::Stateful<Div> {
        let t = theme(cx);
        row()
            .id(("x", id))
            .flex_none()
            .size(px(19.))
            .rounded_md()
            .justify_center()
            .cursor_pointer()
            .when(!active, |r| {
                r.opacity(0.).group_hover("tab", |r| r.opacity(1.))
            })
            .hover(move |r| r.bg(t.soft))
            .active(move |r| r.bg(mix(t.soft, t.accent, 0.08)))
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
            .child(icon("close", 13.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |v, _, w, cx| {
                cx.stop_propagation();
                v.remove(id, false, w, cx)
            }))
    }
    pub(super) fn solve_strip(&mut self, view: Rect, vertical: bool) {
        let reveal = std::mem::take(&mut self.reveal) || vertical != self.strip.vertical;
        if vertical && let Some(s) = &self.split {
            self.strip = StripLayout::pane_strip(s, None, view, self.strip.offset, reveal);
            return;
        }
        self.strip = StripLayout::solve(
            &self.nav,
            view,
            vertical,
            self.strip.offset,
            reveal,
            self.tab_ui.preview,
        );
    }
    fn scroll_tabs(&mut self, pane: Option<usize>, delta: f32, cx: &mut Cx) {
        let strip = pane
            .and_then(|i| self.tab_ui.panes.get_mut(i))
            .unwrap_or(&mut self.strip);
        strip.offset = (strip.offset + delta).clamp(0., strip.max);
        self.tab_ui.tip = None;
        cx.notify();
    }
    pub(super) fn horizontal(&self, w: &Window, cx: &Cx) -> Div {
        let t = theme(cx);
        let arrow = |left: bool| {
            let enabled = if left {
                self.strip.offset > 0.
            } else {
                self.strip.offset < self.strip.max
            };
            row()
                .id(if left { "tab-left" } else { "tab-right" })
                .w(px(self.strip.view.x - self.title_metrics.left))
                .h_full()
                .flex_none()
                .justify_center()
                .when(!enabled, |r| r.opacity(0.32))
                .when(enabled, |r| {
                    r.cursor_pointer()
                        .hover(move |s| s.bg(t.soft))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.scroll_tabs(None, if left { -132. } else { 132. }, cx)
                        }))
                })
                .child(icon(if left { "prev" } else { "next" }, 14.))
        };
        let overflow = self.strip.max > 0.;
        row()
            .h_full()
            .flex_none()
            .when(overflow, |r| r.child(arrow(true)))
            .child(self.strip_view(None, w, cx))
            .when(overflow, |r| r.child(arrow(false)))
    }
    // 捕获按下时的 id 而非活动签；抬起前不切文档，允许第三签加入已有分栏。
    fn grab_tab(
        &mut self,
        id: TabId,
        bundle: Option<GroupId>,
        e: &MouseDownEvent,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if self.transferring.is_some() || self.closing.is_some() {
            return;
        }
        if bundle.is_none()
            && e.click_count == 2
            && prefs(cx).double_click_close
            && self.nav.active == Some(id)
        {
            self.remove(id, false, w, cx);
            return;
        }
        let left = self.tab_bounds(id).map_or(0., |r| f32::from(r.left()));
        self.tab_ui.tip = None;
        self.ui.detach = Default::default();
        self.ui.dock = Default::default();
        self.drag = Some(Drag::Tab(TabDrag {
            id,
            bundle,
            p: e.position,
            origin: e.position,
            grab_x: (f32::from(e.position.x) - left).clamp(0., 180.),
            started: false,
            detach: false,
        }));
    }
    /// 拖动起点和提示必须来自标签所在的条，而不是旧的全窗标题栏。
    pub(crate) fn tab_bounds(&self, id: TabId) -> Option<Bounds<Pixels>> {
        self.tab_ui
            .panes
            .iter()
            .find_map(|s| s.tab_bounds(id))
            .or_else(|| self.strip.tab_bounds(id))
    }
    /// 栏内加号先聚焦再新建；空白区单击只聚焦，不抢走标签的拖动捕获。
    pub(crate) fn pane_bar(&self, i: usize, w: &Window, cx: &Cx) -> Div {
        let t = theme(cx);
        let split = self.split.as_ref().unwrap();
        let id = split.panes[i].active;
        // 竖签挂载期间分栏头只保留裁剪后的背景，不挂第二套可拖动的列表。
        if self.chrome.tab_visual.is_some() {
            return row()
                .flex_none()
                .w_full()
                .h(px(split.bar))
                .overflow_hidden()
                .bg(t.chrome)
                .opacity(1. - self.ui.tab_rail.axis_mix.value())
                .child(
                    div()
                        .pl_2()
                        .truncate()
                        .child(self.tab_look(id, cx).title(tab(cx, id))),
                );
        }
        row()
            .flex_none()
            .w_full()
            .h(px(split.bar))
            .bg(t.chrome)
            .child(self.strip_view(Some(i), w, cx))
            .child(
                row()
                    .id(("pane-add", i))
                    .size(px(26.))
                    .mx(px(3.))
                    .rounded_md()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(t.muted)
                    .hover(move |r| r.bg(t.elevated).text_color(t.accent))
                    .child(icon("plus", 15.))
                    .tooltip(|_, cx| cx.new(|_| Tip::action(tr("新建主页标签|Ctrl+T"))).into())
                    .on_click(cx.listener(move |v, _, w, cx| {
                        if v.nav.active != Some(id) {
                            v.activate(id, w, cx);
                        }
                        v.act(Cmd::NewHome, w, cx);
                    })),
            )
    }
    fn strip_view(&self, pane: Option<usize>, w: &Window, cx: &Cx) -> Div {
        let strip = pane.map_or(&self.strip, |i| &self.tab_ui.panes[i]);
        let t = theme(cx);
        let target = app(cx).tab_dock.filter(|d| {
            d.column.is_none()
                && (strip.vertical || d.pane == pane)
                && d.target_window == w.window_handle().window_id()
        });
        // 命中始终使用未移动的基准几何。预排在副本上求解，不会在两个相邻插槽间振荡。
        let preview = target
            .filter(|d| self.split.is_none() && d.source_window == d.target_window)
            .map(|d| {
                let mut nav = self.nav.clone();
                nav.apply_drop(d);
                let mut view = strip.view;
                if !strip.vertical {
                    view.x = self.title_metrics.left;
                    view.w = self.title_metrics.slots;
                }
                let layout = StripLayout::solve(
                    &nav,
                    view,
                    strip.vertical,
                    strip.offset,
                    false,
                    self.tab_ui.preview,
                );
                (nav, layout)
            });
        let (nav, layout) = preview.as_ref().map_or((&self.nav, strip), |(n, l)| (n, l));
        let view = strip.view;
        let vertical = layout.vertical;
        let mut host = div()
            .id(("tabs", pane.unwrap_or(usize::MAX)))
            .relative()
            .w(px(view.w))
            .h(px(view.h))
            .flex_none()
            .overflow_hidden()
            .on_scroll(cx.listener(move |v, e: &gpui::ScrollEvent, _, cx| {
                let d = e.delta.pixel_delta(px(32.));
                let delta = if !vertical && d.x.abs() > d.y.abs() {
                    d.x
                } else {
                    d.y
                };
                v.scroll_tabs(pane, -f32::from(delta), cx);
                cx.stop_propagation();
            }));
        if let Some(i) = pane {
            let id = self.split.as_ref().unwrap().panes[i].active;
            host = host.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, w, cx| {
                    if v.drag.is_none() && v.nav.active != Some(id) {
                        v.activate(id, w, cx);
                    }
                }),
            );
        }
        // 窄标签原来直接在 GPUI 正文上绘制即时卡片。正文是原生子窗时，
        // 与宽标签共用 Tip；整条标签栏只在遇到第一个窄签时检查一次。
        let above_child = std::cell::OnceCell::new();
        for i in layout.visible() {
            let s = layout.slots[i];
            let pos = layout.position(i);
            let width = if vertical { view.w } else { s.length };
            let narrow = width < 64.;
            let reveal = ((width - 44.) / 66.).clamp(0., 1.);
            let close = ((width - 76.) / 42.).clamp(0., 1.);
            let base = row()
                .absolute()
                .overflow_hidden()
                .cursor_pointer()
                .gap(px(4.))
                .text_size(ui_size(12.))
                .when(vertical, |r| {
                    r.top(px(pos + 1.))
                        .left(px(3.))
                        .w(px((width - 7.).max(0.)))
                        .h(px(32.))
                        .rounded_md()
                })
                .when(!vertical, |r| {
                    r.top(px(if pane.is_some() { 3. } else { layout::TAB_TOP }))
                        .left(px(pos))
                        .w(px(width))
                        .h(px(if pane.is_some() {
                            29.
                        } else {
                            36. - layout::TAB_TOP
                        }))
                        .rounded_t(px(8.))
                })
                .when(narrow, |r| r.justify_center())
                .when(!vertical && !narrow, |r| {
                    r.px(px(if width >= 132. { 8. } else { 5. }))
                });
            match s.item {
                Item::Pane(index) => {
                    // 细轨仅显示编号，展开后显示完整栏名；两种状态均可点栏头切换焦点。
                    let split = self.split.as_ref().unwrap();
                    let id = split.panes[index].active;
                    let title = trf!("分栏 {}", index + 1);
                    host = host.child(
                        base.id(("pane-label", index))
                            .h(px(26.))
                            .text_color(if index == split.active {
                                t.accent
                            } else {
                                t.muted
                            })
                            .font_weight(FontWeight::SEMIBOLD)
                            .hover(move |r| r.bg(t.soft))
                            .child(if narrow {
                                (index + 1).to_string()
                            } else {
                                title.clone()
                            })
                            .tooltip(move |_, cx| cx.new(|_| Tip::text(title.clone())).into())
                            .on_click(cx.listener(move |v, _, w, cx| v.activate(id, w, cx))),
                    );
                }
                Item::Header(g) => {
                    let meta = &nav.groups.live.groups[&g];
                    let id = nav.tabs[s.index];
                    let paint = meta.paint(t);
                    let title = meta.title.clone();
                    let count = s.end - s.index;
                    let folded = meta.collapsed && self.tab_ui.preview != Some(g);
                    let marked = target.is_some_and(|d| d.join == Some(g));
                    host = host.child(
                        base.id(("group", g.0 as usize))
                            .text_color(t.ink)
                            .bg(mix(t.chrome, paint, if marked { 0.45 } else { 0.16 }))
                            .hover(move |r| r.bg(mix(t.chrome, paint, 0.28)))
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .w(px(3.))
                                    .h(px(22.))
                                    .bg(paint)
                                    .rounded_full(),
                            )
                            .child(icon(if folded { "next" } else { "down" }, 12.))
                            .when(!narrow, |r| {
                                r.child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(title.clone()),
                                )
                            })
                            .child(count.to_string())
                            .tooltip(move |_, cx| cx.new(|_| Tip::text(title.clone())).into())
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |v, e, w, cx| v.grab_tab(id, Some(g), e, w, cx)),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |v, e: &MouseDownEvent, w, cx| {
                                    v.edit_group(g, e.position, w, cx)
                                }),
                            ),
                    );
                }
                Item::Tab(id) => {
                    let entry = tab(cx, id);
                    let focused = nav.active == Some(id);
                    let active = focused
                        || self
                            .split
                            .as_ref()
                            .is_some_and(|s| s.visible_ids().any(|t| t == id));
                    let dirty = entry.dirty(&app(cx).notes);
                    let look = self.tab_look(id, cx);
                    let name = look.title(entry);
                    let group = nav.groups.of(id).and_then(|g| nav.groups.group(g));
                    let compact = width < 100.;
                    let hover = look.background(t.elevated);
                    let badge_width = (width * 0.25).min(72.);
                    let indicator = if self.split.is_some() && active {
                        if focused { t.accent } else { t.muted }
                    } else {
                        group.map_or(t.accent, |g| g.paint(t))
                    };
                    // 扩展活动签可自定义强调色；未激活的分组色和普通标签保持原样。
                    let accent = look.accent.filter(|_| active);
                    let mut item = base.id(("tab", id)).group("tab")
                        .bg(look.background(if active { t.surface } else { t.chrome }))
                        .text_color(if active { t.ink } else { t.muted })
                        .when(!active, |r| r.hover(move |r| r.bg(hover)))
                        // 图标中心固定在 x=22，标题从锚列右边渐显。宽度跨过 64/100 时
                        // 不卸载图标，也不让组缩进和关闭键参与锚列的伸缩。
                        .when(vertical, |r| r.justify_start().gap_0()
                            .child(row().flex_none().justify_center().w(px(38.))
                                .child(look.strip_icon(t, active, compact)))
                            .child(div().flex_1().min_w_0().truncate().opacity(reveal)
                                .when(group.is_some(), |d| d.pl(px(6.))).child(name.clone()))
                            .when(!compact, |r| r.children(look.badge(t, badge_width, false)
                                .map(|badge| badge.mx(px(4.)).opacity(reveal))))
                            .when(close > 0., |r| r.child(row().flex_none().w(px(25.)).opacity(close)
                                .child(self.close_button(id, active, cx)))))
                        .when(!vertical, |r| r
                            .when(narrow || !compact || matches!(entry.content, TabContent::Extension(_)),
                                |r| r.child(look.strip_icon(t, active, compact)))
                            .when(!narrow, |r| r.child(div().flex_1().min_w_0().truncate().child(short_label(&name, width))))
                            .when(!compact, |r| r.children(look.badge(t, badge_width, false))
                                .child(self.close_button(id, active, cx))))
                        .when(dirty,|r|{
                            let dot=self.dirty_dot(t).map(smoke_ui!(app(cx).isolated(), |d| d.child(self.probe_exact(if active{smoke::ACTIVE_DOT}else{smoke::INACTIVE_DOT}))));
                            r.child(if vertical{dot.absolute().left(px(28.)).top(px(3.))}else if narrow{dot.absolute().right(px(3.)).top(px(3.))}else{dot})
                        })
                        .when(active||group.is_some(),|r|r.child(div().absolute().rounded_full().bg(accent.unwrap_or(indicator))
                            .when(vertical,|d|d.left_0().w(px(3.)).h(px(22.)))
                            .when(!vertical,|d|d.left(px(5.)).right(px(5.)).h(px(2.))
                                .when(accent.is_some(), |d| d.bottom_0())
                                .when(accent.is_none(), |d| d.top_0()))))
                        .when(matches!(self.drag,Some(Drag::Tab(d)) if d.started&&(d.id==id||d.bundle.is_some()&&d.bundle==nav.groups.of(id))),|r|r.opacity(0.35))
                        .on_mouse_down(MouseButton::Left,cx.listener(move|v,e,w,cx|v.grab_tab(id,None,e,w,cx)))
                        .on_mouse_down(MouseButton::Middle,cx.listener(move|v,_,w,cx|v.remove(id,false,w,cx)))
                        .on_mouse_down(MouseButton::Right,cx.listener(move|v,e:&MouseDownEvent,_,cx|{
                            v.show_popup(overlays::context::Source::Tab(id),e.position,tab(cx,id).path(),None,cx);
                        }));
                    if narrow && !above_child.get_or_init(|| Tip::above_child(w)) {
                        item = item.on_hover(cx.listener(move |v, inside: &bool, _, cx| {
                            if *inside {
                                v.tab_ui.tip = Some(id);
                            } else if v.tab_ui.tip == Some(id) {
                                v.tab_ui.tip = None;
                            }
                            cx.notify();
                        }));
                    } else {
                        let info = tab_info(entry, &look, cx);
                        item = item
                            .tooltip(move |_, cx| cx.new(|_| Tip::text(info.clone())).into())
                            .when(narrow, |r| r.tooltip_show_delay(Duration::ZERO));
                    }
                    host = host.child(item);
                }
            }
        }
        for left in [true, false] {
            if !vertical
                && if left {
                    layout.offset > 0.
                } else {
                    layout.offset < layout.max
                }
            {
                let fade = gpui::linear_gradient(
                    if left { 90. } else { 270. },
                    gpui::linear_color_stop(t.chrome, 0.),
                    gpui::linear_color_stop(gpui::Rgba { a: 0., ..t.chrome }, 1.),
                );
                host = host.child(
                    div()
                        .absolute()
                        .top_0()
                        .h_full()
                        .w(px(8.))
                        .when(left, |r| r.left_0())
                        .when(!left, |r| r.right_0())
                        .bg(fade),
                );
            }
        }
        let mut wrap = div().relative().flex_none().child(host);
        if let Some(d) = target {
            let pos = d.pane.map_or_else(
                || strip.line(d.insert_index),
                |i| strip.pane_line(i, d.insert_index),
            );
            wrap = wrap.child(
                div()
                    .absolute()
                    .rounded_full()
                    .bg(d.accent.map_or(t.accent, rgba))
                    .when(vertical, |r| {
                        r.left(px(4.)).right(px(4.)).top(px(pos - 1.5)).h(px(3.))
                    })
                    .when(!vertical, |r| {
                        r.top(px(4.)).h(px(29.)).left(px(pos - 1.5)).w(px(3.))
                    })
                    .map(smoke_ui!(app(cx).isolated(), |r| {
                        r.child(self.probe_exact(smoke::DOCK_LINE))
                    })),
            );
        }
        wrap
    }
    fn hover_rail(&mut self, inside: bool, cx: &mut Cx) {
        self.tab_ui.hover += 1;
        let token = self.tab_ui.hover;
        if self.frame.bare || self.tab_span(cx) != 44. || !prefs(cx).tabs.hover_expand {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(if inside { 150 } else { 240 }))
                    .await;
                if !this
                    .update(cx, |v, cx| {
                        if token != v.tab_ui.hover
                            || v.frame.bare
                            || v.tab_span(cx) != 44.
                            || !v.preferences(cx).tabs.hover_expand
                        {
                            return false;
                        }
                        if v.searches.active == Some(SearchTarget::Tabs) {
                            return false;
                        }
                        if v.drag.is_some() || v.modal != Modal::None {
                            return !inside;
                        }
                        v.tab_ui.floating = inside;
                        v.tab_ui.tip = None;
                        cx.notify();
                        false
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
    }
    pub(crate) fn vertical_bar(&mut self, w: &Window, cx: &Cx) -> Div {
        let t = theme(cx);
        let rail = self.chrome.tab_visual.unwrap();
        let p = self.preferences(cx).tabs;
        let floating = self.chrome.tab_overlay_rect.is_some();
        let wide = rail.w > 44.;
        let reveal = ((rail.w - 44.) / 94.).clamp(0., 1.);
        const SEARCH_HEIGHT: f32 = 36.;
        let k = SearchTarget::Tabs;
        let query = self.searches.query(k).to_owned();
        let filtering = wide && !query.is_empty();
        // 搜索结果是独立列表，不让筛后的下标进入普通槽位拖放，也不移动原滚动条。
        self.solve_strip(
            Rect {
                y: rail.y + 36. + SEARCH_HEIGHT,
                h: (rail.h - 76. - SEARCH_HEIGHT).max(0.),
                ..rail
            },
            true,
        );
        let hits = filtering.then(|| self.match_tabs(&query, cx));
        let total = self.nav.tabs.len();
        let count = hits
            .as_ref()
            .map_or_else(|| total.to_string(), |v| format!("{} / {total}", v.len()));
        let pin = self.button_in(
            anim::IconId("rail-tabs", "pin", 0),
            if p.pinned {
                tr("收窄标签栏")
            } else {
                tr("固定展开")
            },
            Cmd::TabPin,
            p.pinned,
            cx,
        );
        let header = row()
            .flex_none()
            .h(px(36.))
            .overflow_hidden()
            .pl(px(7.))
            .child(pin)
            .when(wide, |r| {
                r.child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .opacity(reveal)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .pl_1()
                                .text_size(ui_size(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("{} · {count}", tr("标签页"))),
                        )
                        .child(self.button_in(
                            anim::IconId("rail-tabs", "workspace", 0),
                            tr("智能分组"),
                            Cmd::SmartTabs,
                            false,
                            cx,
                        ))
                        .child(self.button_in(
                            anim::IconId("rail-tabs", "down", 0),
                            tr("全部标签与整理"),
                            Cmd::AllTabs,
                            false,
                            cx,
                        )),
                )
            });
        let search = row()
            .h(px(SEARCH_HEIGHT))
            .flex_none()
            .px(px(7.))
            .justify_center()
            .when(wide, |r| r.child(self.search_box(k, cx)))
            .when(!wide, |r| {
                r.child(
                    row()
                        .id("find-vertical-tabs")
                        .size(px(28.))
                        .rounded_md()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(t.soft))
                        .child(icon("search", 16.))
                        .tooltip(|_, cx| {
                            cx.new(|_| Tip::text(tr("搜索标签、目录或分组").into()))
                                .into()
                        })
                        .on_click(cx.listener(move |v, _, w, cx| v.focus_search(k, w, cx))),
                )
            });
        let list = if let Some(hits) = hits {
            let input = self.searches.get(k);
            let mut results = col()
                .id("vertical-results")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&input.scroll);
            if hits.is_empty() {
                results = results.child(search_input::empty(t));
            }
            for (i, (id, title, detail)) in hits.into_iter().enumerate() {
                let entry = tab(cx, id);
                let look = self.tab_look(id, cx);
                let active = self.nav.active == Some(id);
                let detail = if let Some(p) = self
                    .split
                    .as_ref()
                    .and_then(|s| s.panes.iter().position(|p| p.tabs.contains(&id)))
                {
                    format!("{} · {detail}", trf!("分栏 {}", p + 1))
                } else {
                    detail
                };
                results = results.child(
                    row()
                        .id(("tab-result", id))
                        .group("tab")
                        .h(px(46.))
                        .px_1()
                        .gap_1()
                        .flex_none()
                        .cursor_pointer()
                        .when(active, |r| r.bg(t.surface))
                        .when(input.cursor == i && self.searches.active == Some(k), |r| {
                            r.bg(t.soft)
                        })
                        .hover(move |r| r.bg(t.soft))
                        .child(look.icon(16., t.muted))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .child(search_input::highlighted(title, &query, t)),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(ui_size(11.))
                                        .text_color(t.muted)
                                        .child(search_input::highlighted(detail, &query, t)),
                                ),
                        )
                        .when(entry.dirty(&app(cx).notes), |r| r.child(self.dirty_dot(t)))
                        .child(self.close_button(id, active, cx))
                        .on_mouse_down(
                            MouseButton::Middle,
                            cx.listener(move |v, _, w, cx| v.remove(id, false, w, cx)),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |v, e: &MouseDownEvent, _, cx| {
                                v.show_popup(
                                    overlays::context::Source::Tab(id),
                                    e.position,
                                    tab(cx, id).path(),
                                    None,
                                    cx,
                                );
                            }),
                        )
                        .on_click(cx.listener(move |v, _, w, cx| {
                            if v.nav.tabs.contains(&id) {
                                v.activate(id, w, cx)
                            }
                        })),
                );
            }
            results.into_any_element()
        } else {
            self.strip_view(None, w, cx).into_any_element()
        };
        let add = row()
            .id("rail-new")
            .flex_none()
            .h(px(40.))
            .border_t_1()
            .border_color(t.line)
            .overflow_hidden()
            .cursor_pointer()
            .hover(move |r| r.bg(t.soft))
            .child(
                row()
                    .w(px(44.))
                    .flex_none()
                    .justify_center()
                    .child(icon("plus", 16.)),
            )
            .when(wide, |r| {
                r.child(div().truncate().opacity(reveal).child(tr("新建标签页")))
            })
            .map(smoke_ui!(app(cx).isolated(), |r| {
                r.relative().child(self.probe(smoke::ADD_TAB))
            }))
            .on_click(cx.listener(|v, _, w, cx| v.act(Cmd::NewHome, w, cx)));
        let rail_body = col()
            .id("tab-rail")
            .relative()
            .size_full()
            .occlude()
            .bg(t.chrome)
            .border_r_1()
            .border_color(t.line)
            .on_hover(cx.listener(|v, inside: &bool, _, cx| v.hover_rail(*inside, cx)))
            .child(header)
            .child(search)
            .child(list)
            .child(add)
            .when(wide, |r| {
                r.child(
                    div()
                        .absolute()
                        .right_0()
                        .top_0()
                        .bottom_0()
                        .w(px(6.))
                        .cursor(CursorStyle::ResizeLeftRight)
                        .hover(move |r| r.bg(t.accent))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|v, e: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                if e.click_count >= 2 {
                                    v.pin_width(240, cx);
                                } else {
                                    v.drag = Some(Drag::TabWidth);
                                }
                            }),
                        ),
                )
            });
        rail.host()
            .when(floating, |r| r.shadow_lg())
            .child(rail_body)
    }
}
pub(super) fn tab_info(entry: &TabEntry, look: &extensions::TabLook, cx: &App) -> String {
    let mut name = look.title(entry);
    if let Some(badge) = &look.badge {
        name.push_str(" · ");
        name.push_str(badge);
    }
    if entry.dirty(&app(cx).notes) {
        name.push_str(" · ");
        name.push_str(tr("未保存"));
    }
    if let Some(path) = entry.path()
        && let Some(dir) = path.parent()
    {
        name.push('\n');
        name.push_str(&dir.to_string_lossy());
    }
    name
}
// 同系列保留尾部编号；按 Unicode 字符截取，避免切开多字节码点。
fn short_label(name: &str, width: f32) -> String {
    if width >= 145. || name.chars().count() <= 7 {
        return name.to_owned();
    }
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name);
    let tail = stem
        .chars()
        .count()
        .saturating_sub(if width < 100. { 4 } else { 3 });
    if tail <= 1 {
        return stem.to_owned();
    }
    format!(
        "{}…{}",
        stem.chars().next().unwrap(),
        &stem[stem.char_indices().nth(tail).unwrap().0..]
    )
}
