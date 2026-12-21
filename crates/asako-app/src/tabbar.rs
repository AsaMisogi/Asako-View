//! 拖动使用 GPUI 的窗口级捕获，而非只监听标签命中区。Windows 的鼠标捕获可在窗口外收到松键。
use super::*;
use gpui::{MouseDownEvent, MouseMoveEvent, MouseUpEvent, WindowControlArea};
const TAB: f32 = 226.;
const LEFT: f32 = 45.;
fn outside(p: Point<Pixels>, w: &Window) -> bool {
    p.y > px(36. + 36.) || p.y < px(0.) || p.x < px(0.) || p.x > w.viewport_size().width
}
impl WorkspaceWindow {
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
                        this.message = Some(format!("无法拆分窗口：{e}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
    pub fn capture(&self, cx: &Context<Self>) -> impl IntoElement {
        let entity = cx.weak_entity();
        gpui::canvas(
            |_, _, _| (),
            move |_, _, w, _| {
                let view = entity.clone();
                w.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                    if !phase.capture() {
                        return;
                    }
                    let _ = view.update(cx, |this, cx| {
                        if e.pressed_button.is_none() {
                            this.hud_pointer(e.position, w, cx);
                            return;
                        }
                        let Some(drag) = this.drag else { return };
                        let p = e.position;
                        match drag {
                            Drag::Rail(grab) => this.drag_rail(grab, p, cx),
                            Drag::Pan(start) => {
                                if let Some(id) = this.active {
                                    let s = edit(cx, id);
                                    s.direct(
                                        (
                                            f32::from(start.x - p.x) as f64,
                                            f32::from(start.y - p.y) as f64,
                                        ),
                                        Instant::now(),
                                    );
                                    s.advance();
                                    // 拖动中只改视口；抬手（含甩动尾程）再提交一次书签。
                                    this.drag = Some(Drag::Pan(p));
                                }
                            }
                            Drag::Select(origin) => this.selecting(origin, p, cx),
                            Drag::Ink(id) => this.extend_ink(id, p, cx),
                            Drag::Tab(id, _, _) => {
                                let detach = outside(p, w);
                                if !detach
                                    && let Some(from) = this.tabs.iter().position(|t| *t == id)
                                {
                                    let to = ((f32::from(p.x - this.tab_scroll.offset().x) - LEFT)
                                        / TAB)
                                        as usize;
                                    let to = to.min(this.tabs.len() - 1);
                                    if from != to {
                                        this.tabs.remove(from);
                                        this.tabs.insert(to, id);
                                    }
                                }
                                this.drag = Some(Drag::Tab(id, p, detach));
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
                        let Some(drag) = this.drag.take() else {
                            return;
                        };
                        if let Drag::Rail(grab) = drag {
                            this.drag_rail(grab, e.position, cx);
                            if let Some(id) = this.active {
                                state(cx).remember(id);
                            }
                        }
                        if let Drag::Select(origin) = drag {
                            this.selecting(origin, e.position, cx);
                            if let Some(id) = this.active
                                && doc(cx, id).selection.end.is_none()
                            {
                                // 单击没有形成选区，也不能把临时按下页传给下一次插件命令。
                                edit(cx, id).selection.clear();
                            }
                        }
                        if let Drag::Pan(last) = drag
                            && let Some(id) = this.active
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
                            s.release(now, false);
                            s.advance();
                            state(cx).remember(id);
                        }
                        if let Drag::Ink(id) = drag
                            && this.active == Some(id)
                        {
                            this.extend_ink(id, e.position, cx);
                            this.finish_ink(id, cx);
                        }
                        if let Drag::Tab(id, ..) = drag
                            && outside(e.position, w)
                        {
                            this.tear(id, e.position, w, cx);
                        }
                        cx.notify();
                    });
                });
            },
        )
        .absolute()
        .size_0()
    }
    pub fn tabbar(&mut self, w: &Window, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let width =
            (f32::from(w.viewport_size().width) - LEFT - 230.).min(TAB * self.tabs.len() as f32);
        if self.reveal {
            self.reveal = false;
            if let Some(i) = self.tabs.iter().position(|&id| Some(id) == self.active) {
                let x = f32::from(self.tab_scroll.offset().x);
                let offset = x.min(width - (i + 1) as f32 * TAB).max(-(i as f32) * TAB);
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
        for &id in &self.tabs {
            let s = doc(cx, id);
            let active = self.active == Some(id);
            let name = filename(&s.meta.path);
            let path = s.meta.path.display().to_string();
            let tab = row()
                .id(("tab", id))
                .group("tab")
                .relative()
                .flex_none()
                .w(px(TAB))
                .mt(px(4.))
                .h(px(32.))
                .px(px(9.))
                .gap(px(7.))
                .rounded_t(px(8.))
                .text_size(px(12.))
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
                .when(!active, |r| r.hover(move |s| s.bg(t.canvas)))
                .child(icon("file", 14.).text_color(if active { t.accent } else { t.muted }))
                .child(div().min_w_0().flex_1().truncate().child(name))
                .when(app(cx).notes.dirty(&s.meta.path), |r| {
                    r.child(div().rounded_full().size(px(6.)).bg(t.accent))
                })
                .child(
                    row()
                        .id(("x", id))
                        .size(px(19.))
                        .rounded_md()
                        .justify_center()
                        .when(!active, |x| {
                            x.opacity(0.).group_hover("tab", |s| s.opacity(1.))
                        })
                        .hover(move |s| s.bg(t.line))
                        .child(icon("close", 13.).text_color(t.muted))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, w, cx| this.remove(id, false, w, cx))),
                )
                .tooltip(move |_, cx| cx.new(|_| Tip(path.clone())).into())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseDownEvent, w, cx| {
                        this.activate(id, w, cx);
                        this.drag = Some(Drag::Tab(id, e.position, false));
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
            .flex_none()
            .w_full()
            .h(px(36.))
            .bg(t.chrome)
            .child(
                row()
                    .w(px(LEFT))
                    .h_full()
                    .justify_center()
                    .window_control_area(WindowControlArea::Drag)
                    .child(logo(t, 21.)),
            )
            .child(tabs)
            .child(
                div()
                    .mx(px(5.))
                    .child(button("plus", "打开 PDF|Ctrl+O", Cmd::Open, false, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            );
        for name in [
            "minus",
            if w.is_maximized() { "restore" } else { "max" },
            "close",
        ] {
            bar = bar.child(
                row()
                    .id(gpui::SharedString::from(format!("win-{name}")))
                    .h_full()
                    .w(px(46.))
                    .justify_center()
                    .hover(move |s| {
                        if name == "close" {
                            s.bg(rgb(0xe99990)).text_color(rgb(0x451d1a))
                        } else {
                            s.bg(t.line)
                        }
                    })
                    .active(move |s| s.bg(t.canvas))
                    .child(icon(name, 15.).text_color(t.ink))
                    .on_click(move |_, w, cx| {
                        #[cfg(windows)]
                        if matches!(name, "minus" | "close") && tray::hide(w, cx, name == "close") {
                            return;
                        }
                        match name {
                            "minus" => w.minimize_window(),
                            "close" => w.remove_window(),
                            _ => w.zoom_window(),
                        }
                    }),
            );
        }
        bar
    }

    pub fn toolbar(&self, w: &Window, cx: &Context<Self>) -> Div {
        use Cmd::*;
        let compact = w.viewport_size().width < px(785.);
        let t = theme(cx);
        let mut bar = row()
            .flex_none()
            .w_full()
            .h(px(38.))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu))
            .px(px(9.))
            .gap(px(2.))
            .bg(t.surface)
            .border_b_1()
            .border_color(t.line);
        if let Some(id) = self.active {
            let selected = !doc(cx, id).selection.lines.is_empty();
            bar = bar
                .child(button("side", "侧边栏", Side, self.side, cx))
                .child(button("open", "打开 PDF|Ctrl+O", Open, false, cx))
                .child(button(
                    "tear",
                    "在新独立窗口打开…|Ctrl+Shift+O",
                    OpenSeparate,
                    false,
                    cx,
                ))
                .child(button(
                    "save",
                    "保存到 PDF|Ctrl+S",
                    SavePdf(false),
                    false,
                    cx,
                ))
                .child(line(t))
                .child(
                    row()
                        .rounded(px(7.))
                        .bg(t.chrome)
                        .child(button(
                            "select",
                            "划词选择|V",
                            Hand(false),
                            !self.hand && !self.pen,
                            cx,
                        ))
                        .child(button("hand", "抓手平移|H", Hand(true), self.hand, cx)),
                )
                .child(line(t));
            for (name, hint) in [
                ("highlight", "高亮"),
                ("underline", "下划线"),
                ("ink", "手绘墨迹"),
                ("note", "批注"),
            ] {
                if name == "ink" {
                    bar = bar.child(button("ink", "手绘墨迹|P", Pen, self.pen, cx));
                    continue;
                }
                // 小窗优先保留输入模式和两个快速开关；选区标注仍可从浮条/右键使用。
                if compact {
                    continue;
                }
                if selected {
                    use annotations::Annotate::*;
                    let op = match name {
                        "highlight" => Highlight(asako_core::annotation::Color::Amber),
                        "underline" => Underline,
                        _ => Note(None),
                    };
                    bar = bar.child(button(name, hint, Cmd::Mark(op), false, cx));
                    continue;
                }
                bar = bar.child(
                    row()
                        .id(name)
                        .w(px(28.))
                        .h(px(28.))
                        .rounded_md()
                        .justify_center()
                        .text_color(t.muted)
                        .opacity(0.55)
                        .hover(move |s| s.bg(t.chrome).opacity(1.))
                        .child(icon(name, 16.).text_color(t.muted))
                        .tooltip(move |_, cx| {
                            cx.new(|_| Tip(format!("{hint} · 请先选中文字"))).into()
                        }),
                );
            }
            let c = &app(cx).config;
            bar = bar
                .child(button(
                    "float",
                    "划词悬浮工具条",
                    SelectionBar,
                    c.show_selection_bar,
                    cx,
                ))
                .child(div().flex_1())
                .child(button(
                    "rail",
                    if c.minimap_rail {
                        "切回常规滚动条"
                    } else {
                        "显示右侧缩略图条"
                    },
                    Minimap,
                    c.minimap_rail,
                    cx,
                ))
                .child(button(
                    "search",
                    "全文搜索|Ctrl+F",
                    Search,
                    self.modal == Modal::Search,
                    cx,
                ));
        } else {
            bar = bar.child(div().flex_1());
        }
        if app(cx)
            .mods
            .catalog
            .commands(asako_plugin::Placement::Toolbar)
            .next()
            .is_some()
        {
            bar = bar.child(button(
                "down",
                "工具栏 Mod 命令",
                Extensions(asako_plugin::Placement::Toolbar),
                false,
                cx,
            ));
        }
        bar.child(button(
            "keys",
            "命令面板|Ctrl+K",
            Palette,
            self.modal == Modal::Palette,
            cx,
        ))
        .child(line(t))
        .child(button("theme", "切换主题", Cycle, false, cx))
        .child(button(
            "night",
            "夜间纸面",
            Invert,
            app(cx).config.dark_invert,
            cx,
        ))
        .child(button(
            "puzzle",
            "管理插件 / Mod",
            Mods,
            self.settings_page == SettingsPage::Mods && self.modal == Modal::Settings,
            cx,
        ))
        .child(button(
            "settings",
            "阅读设置|Ctrl+,",
            Settings,
            self.modal == Modal::Settings,
            cx,
        ))
        .child(button("focus", "纯净阅读|F11", Clean, false, cx))
    }
}
