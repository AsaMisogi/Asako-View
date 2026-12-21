//! 阅读控件只覆盖画布，不参与连续布局。工具切换、菜单与键盘最终都调用同一条命令。
use super::*;
use gpui::Stateful;
type Cx<'a> = Context<'a, WorkspaceWindow>;
type Action = (Cmd, String, &'static str, &'static str);
/// 默认底栏有三个唤醒源：短暂的页码反馈、鼠标靠近、正在操作的输入框/菜单。
/// 只在淡入淡出期间申请帧；静止阅读不轮询，也不留透明热区抢走滚轮与选词事件。
#[derive(Default)]
pub struct HudState {
    near: bool,
    pulse: Option<gpui::Task<()>>,
    alpha: anim::Tween,
}
impl HudState {
    pub fn opacity(&self) -> f32 {
        self.alpha.value()
    }
}
/// 菜单项数由当前选区和启用的插件决定。先排出真实行高，再贴边翻转；
/// 小窗口或大量插件时允许内部滚动，底部操作不会掉出窗口。
struct Menu {
    items: Vec<gpui::AnyElement>,
    height: f32,
    theme: Theme,
}
impl Menu {
    fn new(t: Theme) -> Self {
        Self {
            items: vec![],
            height: 0.,
            theme: t,
        }
    }
    fn divider(&mut self) {
        let d = div()
            .flex_none()
            .h(px(1.))
            .mx(px(8.))
            .my(px(4.))
            .bg(self.theme.line);
        self.items.push(d.into_any_element());
        self.height += 9.;
    }
    fn entry(&mut self, label: impl Into<String>, glyph: &'static str) -> Stateful<Div> {
        let id = self.items.len();
        self.height += 29.;
        row()
            .id(("context-row", id))
            .flex_none()
            .h(px(29.))
            .px(px(9.))
            .gap(px(10.))
            .rounded(px(6.))
            .child(icon(glyph, 16.).text_color(self.theme.muted))
            .child(div().flex_1().min_w_0().truncate().child(label.into()))
    }
    fn item(
        &mut self,
        label: impl Into<String>,
        glyph: &'static str,
        cmd: Cmd,
        key: &'static str,
        cx: &Cx,
    ) {
        let t = self.theme;
        let item = self
            .entry(label, glyph)
            .cursor_pointer()
            .hover(move |d| d.bg(t.soft).text_color(t.accent))
            .active(move |d| d.bg(t.line))
            .child(mono().text_color(t.muted).text_size(px(12.)).child(key))
            .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)));
        self.items.push(item.into_any_element());
    }
    fn panel(self, p: Point<Pixels>, w: &Window) -> Div {
        let dims = w.viewport_size();
        let h = self.height.min(f32::from(dims.height) - 30.);
        panel(self.theme)
            .absolute()
            .w(px(262.))
            .p(px(6.))
            .left(p.x.min(dims.width - px(270.)).max(px(8.)))
            .top(p.y.min(dims.height - px(h + 22.)).max(px(8.)))
            .child(
                col()
                    .children(self.items)
                    .id("context-options")
                    .max_h(px(h))
                    .overflow_y_scroll(),
            )
    }
}
impl WorkspaceWindow {
    fn context_menu(&self, p: Point<Pixels>, w: &Window, cx: &Cx) -> Div {
        use Cmd::*;
        use annotations::Annotate::*;
        let c = &app(cx).config;
        let mut m = Menu::new(theme(cx));
        if self
            .nav
            .reading()
            .is_some_and(|id| !doc(cx, id).selection.lines.is_empty())
            && f32::from(p.y) >= self.header(cx)
        {
            m.item("复制选中文字", "copy", Copy, "Ctrl+C", cx);
            m.item("在文档中搜索所选词", "search", FindSelection, "", cx);
            m.divider();
            let colors = m
                .entry("荧光高亮", "highlight")
                .child(annotations::swatches(cx));
            m.items.push(colors.into_any_element());
            m.item("添加下划线", "underline", Mark(Underline), "", cx);
            m.item("添加删除线", "strike", Mark(Strike), "", cx);
            m.item("添加便签批注…", "note", Mark(Note(None)), "", cx);
            let extensions = app(cx)
                .mods
                .catalog
                .commands(asako_plugin::Placement::Selection);
            for (index, (i, j, command)) in extensions.enumerate() {
                if index == 0 {
                    m.divider();
                }
                m.item(command.title.clone(), "puzzle", Run(i, j), "Mod", cx);
            }
            m.divider();
            m.item("取消选择", "close", Deselect, "", cx);
        } else {
            m.item(
                if c.toolbar.visible(self.clean && !self.nav.home) {
                    "隐藏顶部工具栏"
                } else {
                    "显示顶部工具栏"
                },
                "keys",
                Toolbar(c.toolbar.toggle(self.clean && !self.nav.home)),
                "",
                cx,
            );
            m.item(
                if c.hud.visible(self.clean) {
                    "隐藏底部阅读栏"
                } else {
                    "显示底部阅读栏"
                },
                "seam",
                Hud(c.hud.toggle(self.clean)),
                "",
                cx,
            );
            if self.nav.reading().is_some() {
                m.item(
                    if c.minimap_rail {
                        "切回常规滚动条"
                    } else {
                        "显示右侧缩略图条"
                    },
                    "minimap",
                    Minimap,
                    "",
                    cx,
                );
                m.item(
                    if c.show_selection_bar {
                        "关闭划词悬浮工具条"
                    } else {
                        "开启划词悬浮工具条"
                    },
                    "selbar",
                    SelectionBar,
                    "",
                    cx,
                );
                m.item(
                    if self.clean {
                        "退出纯净模式"
                    } else {
                        "纯净阅读"
                    },
                    "focus",
                    Clean,
                    "F11",
                    cx,
                );
                m.divider();
                m.item("适应宽度", "width", Fit(true), "Ctrl+1", cx);
                m.item("适应整页", "fit", Fit(false), "Ctrl+2", cx);
                m.item("实际大小 · 100%", "actual", Zoom(1.), "Ctrl+0", cx);
                m.item("顺时针旋转", "rotate", Rotate, "", cx);
                m.divider();
                m.item("全文搜索", "search", Search, "Ctrl+F", cx);
                m.item("快速跳页", "book", Go, "Ctrl+G", cx);
            }
            m.divider();
            m.item("打开 PDF…", "open", Open, "Ctrl+O", cx);
            m.item("在新窗口打开…", "tear", OpenSeparate, "Ctrl+Shift+O", cx);
            m.item("阅读设置", "settings", Settings, "Ctrl+,", cx);
        }
        m.panel(p, w)
    }
}

impl WorkspaceWindow {
    pub fn pulse_hud(&mut self, cx: &Context<Self>) {
        if app(cx).config.hud != BarPolicy::Default || self.clean {
            return;
        }
        self.hud_state.pulse = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1850))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.hud_state.pulse = None;
                cx.notify();
            });
        }));
    }
    pub fn set_near(&mut self, near: bool, cx: &mut Context<Self>) {
        if self.hud_state.near != near {
            self.hud_state.near = near;
            if !near {
                self.pulse_hud(cx);
            }
            cx.notify();
        }
    }
    pub fn hud_pointer(&mut self, pos: Point<Pixels>, w: &Window, cx: &mut Context<Self>) {
        if self.nav.reading().is_none() {
            return;
        }
        let viewport = w.viewport_size();
        let center = (viewport.width + px(self.sidebar_width() - self.rail_width())) / 2.;
        // 进入与离开用不同阈值。允许沿下沿横移，防止在按钮边缘来回闪烁。
        let margin = if self.hud_state.near { 32. } else { 0. };
        let near = pos.x >= px(self.sidebar_width())
            && (pos.x - center).abs() < px(272. + margin)
            && pos.y >= viewport.height - px(86. + margin);
        self.set_near(near, cx);
    }
    pub fn hud_opacity(&mut self, frame: &mut anim::Frame, cx: &App) -> f32 {
        let h = &mut self.hud_state;
        // 居中大弹窗打开时暂时收起底部悬浮条，避免浮条边缘从弹窗下方探出。
        if matches!(
            self.modal,
            Modal::Settings | Modal::Palette | Modal::Note(_)
        ) {
            h.alpha = anim::Tween::at(0.);
            return 0.;
        }
        let mode = app(cx).config.hud;
        if mode != BarPolicy::Default || self.clean {
            // 强制隐藏时立即释放命中区，Ctrl+G 不会和旧输入框重复。
            h.alpha = anim::Tween::at(f32::from(mode.visible(self.clean)));
            return h.alpha.value();
        }
        let show =
            h.near || h.pulse.is_some() || matches!(self.modal, Modal::Page | Modal::Presets);
        h.alpha.to(f32::from(show), 180, frame)
    }
}
fn action(label: impl Into<String>, cmd: Cmd, selected: bool, cx: &Cx) -> Stateful<Div> {
    let t = theme(cx);
    let label = label.into();
    row()
        .id(gpui::SharedString::from(format!("action-{label}")))
        .justify_center()
        .rounded(px(6.))
        .px_2()
        .h(px(28.))
        .cursor_pointer()
        .when(selected, |s| s.bg(t.soft).text_color(t.accent))
        .hover(move |s| s.bg(t.canvas))
        .active(move |s| s.bg(t.line).pt(px(2.)))
        .child(label)
        .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)))
}
fn setting(name: &'static str) -> Div {
    row().h(px(48.)).justify_between().child(name)
}
fn section(t: Theme) -> Div {
    col()
        .flex_none()
        .px(px(15.))
        .py(px(8.))
        .rounded(px(14.))
        .border_1()
        .border_color(t.line)
        .bg(t.elevated)
}
fn divider(t: Theme) -> Div {
    div().h(px(1.)).flex_none().bg(t.line)
}
fn caption(t: Theme, label: &'static str) -> Div {
    div().text_size(px(12.)).text_color(t.muted).child(label)
}
impl WorkspaceWindow {
    fn switch(&self, cmd: Cmd, on: bool, cx: &Cx) -> Stateful<Div> {
        let t = theme(cx);
        let v = self.ui.switch(cmd, on);
        row()
            .relative()
            .flex_none()
            .id(gpui::SharedString::from(format!("switch-{cmd:?}")))
            .w(px(36.))
            .h(px(21.))
            .rounded_full()
            .bg(mix(mix(t.line, t.muted, 0.46), t.accent, v))
            .cursor_pointer()
            .hover(|s| s.opacity(0.88))
            .active(|s| s.opacity(0.76))
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(px(3. + 15. * v))
                    .size(px(15.))
                    .rounded_full()
                    .bg(rgb(0xffffff))
                    .shadow_sm(),
            )
            .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)))
    }
    fn compact_hud(&self, w: &Window) -> bool {
        f32::from(w.viewport_size().width) - self.sidebar_width() - self.rail_width() < 490.
    }
    pub fn hud(&self, id: TabId, w: &Window, cx: &Cx) -> Div {
        use Cmd::*;
        let t = theme(cx);
        let s = doc(cx, id);
        let page = s.current() + 1;
        let gap = app(cx).config.page_gap;
        let compact = self.compact_hud(w);
        let mut pill = row()
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu))
            .bg(t.elevated)
            .border_1()
            .border_color(t.line)
            .rounded_full()
            .shadow_lg()
            .h(px(46.))
            .px(px(if compact { 5. } else { 11. }))
            .occlude()
            .child(self.button("prev", "上一页|PageUp", Prev, false, cx));
        if self.modal == Modal::Page {
            pill = pill.child(
                row()
                    .w(px(58.))
                    .px_1()
                    .rounded_md()
                    .border_1()
                    .border_color(t.accent)
                    .opacity(self.ui.overlay.value())
                    .mt(px(6. * (1. - self.ui.overlay.value())))
                    .child(self.editor("页码", cx)),
            );
        } else {
            pill = pill.child(
                action(page.to_string(), Go, false, cx)
                    .min_w(px(38.))
                    .px(px(if compact { 4. } else { 8. }))
                    .font_family("Consolas")
                    .text_size(px(14.))
                    .text_color(t.accent)
                    .tooltip(|_, cx| cx.new(|_| Tip("跳转页码|Ctrl+G".into())).into()),
            );
        }
        // 双栏全开时最小画布只有 306 px，优先确保页码和倍率永远能点到。
        if !compact || (self.modal != Modal::Page && s.meta.pages.len() < 10000) {
            pill = pill.child(
                mono()
                    .text_color(t.muted)
                    .pr(px(5.))
                    .child(format!("/ {}", s.meta.pages.len())),
            );
        }
        pill = pill
            .child(self.button("next", "下一页|PageDown", Next, false, cx))
            .child(line(t))
            .child(self.button("minus", "缩小", Scale(0.8), false, cx))
            .child(
                action(
                    format!("{:.0}%", s.view.zoom() * 100.),
                    Presets,
                    self.modal == Modal::Presets,
                    cx,
                )
                .w(px(65.))
                .tooltip(move |_, cx| {
                    cx.new(|_| {
                        Tip(if compact {
                            "缩放与页面工具"
                        } else {
                            "选择缩放比例"
                        }
                        .into())
                    })
                    .into()
                })
                .font_family("Consolas")
                .text_size(px(14.)),
            )
            .child(self.button("plus", "放大", Scale(1.25), false, cx));
        if !compact {
            pill = pill
                .child(line(t))
                .child(self.button("width", "适配宽度|Ctrl+1", Fit(true), false, cx))
                .child(self.button("fit", "适配整页|Ctrl+2", Fit(false), false, cx));
            pill = pill.child(self.button("actual", "实际大小|Ctrl+0", Zoom(1.), false, cx));
            pill = pill
                .child(self.button(
                    "seam",
                    if gap == 0. {
                        "切换为卡片间距"
                    } else {
                        "无缝拼接"
                    },
                    Seam,
                    gap == 0.,
                    cx,
                ))
                .child(self.button("rotate", "顺时针旋转", Rotate, false, cx));
        }
        row()
            .absolute()
            .left(px(self.sidebar_width()))
            .right(px(self.rail_width()))
            .bottom(px(20.))
            .justify_center()
            .child(pill)
    }
    fn settings(&self, height: Pixels, cx: &Cx) -> Div {
        let t = theme(cx);
        let c = &app(cx).config;
        let tabs = row()
            .flex_none()
            .gap_2()
            .px(px(18.))
            .h(px(60.))
            .border_b_1()
            .border_color(t.line)
            .child(action(
                "外观与阅读",
                Cmd::Reading,
                self.settings_page == SettingsPage::Reading,
                cx,
            ))
            .child(action(
                "启动与系统",
                Cmd::System,
                self.settings_page == SettingsPage::System,
                cx,
            ))
            .child(action(
                "插件与 Mod",
                Cmd::Mods,
                self.settings_page == SettingsPage::Mods,
                cx,
            ))
            .child(div().flex_1())
            .child(self.button("close", "关闭设置|Esc", Cmd::Cancel, false, cx));
        let shared = |body: Div| {
            panel(t)
                .w(px(606.))
                .bg(t.surface)
                .child(tabs.bg(t.elevated).rounded_t(px(13.)))
                .child(
                    col()
                        .id(("settings-scroll", self.settings_page as usize))
                        .max_h(height - px(90.))
                        .overflow_y_scroll()
                        .child(body),
                )
        };
        if self.settings_page == SettingsPage::Mods {
            return shared(self.mod_manager(cx));
        }
        if self.settings_page == SettingsPage::System {
            return shared(self.system_settings(cx));
        }
        let all = &app(cx).mods.themes;
        let mut cards = row().flex_wrap().gap(px(8.)).mb(px(6.));
        for (i, entry) in all.iter().enumerate() {
            let swatch = entry.colors;
            let selected = c.theme_id == entry.id;
            let title = entry.name.clone();
            // 双语主题在卡面优先使用完整中文名；上方标题和悬停仍给出原名。
            let short = title
                .split_once(' ')
                .filter(|(name, _)| !name.is_ascii())
                .map_or(title.as_str(), |(name, _)| name)
                .to_owned();
            // 预览完全取自同一组 Theme token，插件不需要额外缩略图或特殊分支。
            let preview = col()
                .rounded(px(6.))
                .overflow_hidden()
                .h(px(62.))
                .bg(swatch.canvas)
                .child(
                    row()
                        .h(px(13.))
                        .bg(swatch.chrome)
                        .gap(px(4.))
                        .px(px(6.))
                        .child(div().size(px(5.)).rounded_full().bg(swatch.accent))
                        .child(div().h(px(3.)).w(px(24.)).rounded_full().bg(swatch.muted)),
                )
                .child(
                    row().flex_1().justify_center().child(
                        row()
                            .w(px(61.))
                            .h(px(36.))
                            .rounded(px(4.))
                            .bg(swatch.surface)
                            .justify_center()
                            .gap(px(5.))
                            .shadow_sm()
                            .child(
                                div()
                                    .font_family("Georgia")
                                    .text_size(px(18.))
                                    .text_color(swatch.ink)
                                    .child("Aa"),
                            )
                            .child(
                                col()
                                    .gap(px(4.))
                                    .child(div().w(px(17.)).h(px(2.)).bg(swatch.muted))
                                    .child(div().w(px(12.)).h(px(2.)).bg(swatch.accent)),
                            ),
                    ),
                );
            cards = cards.child(
                col()
                    .id(("theme", i))
                    .relative()
                    .flex_none()
                    .w(px(101.))
                    .p(px(4.))
                    .border_1()
                    .rounded(px(10.))
                    .cursor_pointer()
                    .border_color(if selected { t.accent } else { t.line })
                    .when(selected, |r| r.bg(t.soft).text_color(t.accent))
                    .hover(move |s| s.border_color(t.accent).shadow_sm())
                    .active(move |s| s.bg(t.canvas))
                    .child(preview)
                    .child(
                        row()
                            .justify_center()
                            .h(px(26.))
                            .text_size(px(12.))
                            .child(div().min_w_0().truncate().child(short)),
                    )
                    .when(selected, |r| {
                        r.child(
                            row()
                                .absolute()
                                .top(px(7.))
                                .right(px(7.))
                                .justify_center()
                                .size(px(17.))
                                .rounded_full()
                                .bg(t.accent)
                                .shadow_sm()
                                .child(icon("check", 12.).text_color(t.elevated)),
                        )
                    })
                    .tooltip(move |_, cx| cx.new(|_| Tip(title.clone())).into())
                    .on_click(cx.listener(move |this, _, w, cx| this.act(Cmd::Theme(i), w, cx))),
            );
        }
        let gap = c.page_gap;
        let mut budget = row().gap_1();
        for mb in [128, 256, 512, 768, 1024] {
            budget = budget.child(
                action(mb.to_string(), Cmd::Budget(mb), mb == c.cache_limit_mb, cx)
                    .font_family("Consolas"),
            );
        }
        let policies = |label, mode, cmd: fn(BarPolicy) -> Cmd| {
            let mut choices = row().bg(t.chrome).rounded(px(8.)).p(px(2.));
            for (name, policy) in [
                ("默认", BarPolicy::Default),
                ("始终隐藏", BarPolicy::Hidden),
                ("始终显示", BarPolicy::Shown),
            ] {
                choices = choices.child(
                    action(name, cmd(policy), mode == policy, cx)
                        .id(gpui::SharedString::from(format!("{label}-{name}")))
                        .w(px(81.))
                        .text_size(px(12.))
                        .when(mode == policy, |r| r.bg(t.elevated).shadow_sm()),
                );
            }
            setting(label).child(choices)
        };
        let current = all
            .iter()
            .find(|entry| entry.id == c.theme_id)
            .unwrap_or(&all[0]);
        let body = col()
            .flex_none()
            .p(px(16.))
            .gap(px(12.))
            .child(
                section(t)
                    .child(
                        row()
                            .h(px(33.))
                            .mb(px(6.))
                            .gap(px(10.))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("界面主题"))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.muted)
                                    .truncate()
                                    .child(current.name.clone()),
                            ),
                    )
                    .child(cards),
            )
            .child(
                section(t)
                    .child(policies("顶部工具栏", c.toolbar, Cmd::Toolbar))
                    .child(divider(t))
                    .child(policies("底部阅读栏", c.hud, Cmd::Hud))
                    .child(
                        caption(t, "默认随 F11 收起。底栏闲置时自动隐藏，移近下沿即可唤出。")
                            .mb(px(8.)),
                    ),
            )
            .child(
                section(t)
                    .child(setting("夜间纸面").child(self.switch(Cmd::Invert, c.dark_invert, cx)))
                    .child(divider(t))
                    .child(
                        row()
                            .h(px(59.))
                            .justify_between()
                            .child(col().gap(px(3.)).child("反转滚轮行为").child(caption(
                                t,
                                if c.swap_wheel_zoom {
                                    "滚轮缩放，Ctrl + 滚轮滚动"
                                } else {
                                    "滚轮滚动，Ctrl + 滚轮缩放"
                                },
                            )))
                            .child(self.switch(Cmd::Swap, c.swap_wheel_zoom, cx)),
                    )
                    .child(divider(t))
                    .child(
                        row()
                            .h(px(59.))
                            .justify_between()
                            .child(col().gap(px(3.)).child("自由锚点缩放").child(caption(
                                t,
                                "默认窄页居中。开启后，窄页也会跟随指针左右移动。",
                            )))
                            .child(self.switch(Cmd::FreeAnchor, c.free_zoom_anchor, cx)),
                    )
                    .child(divider(t))
                    .child(
                        setting("页间距").child(
                            row()
                                .gap_1()
                                .child(action("无缝", Cmd::Gap(0.), gap == 0., cx))
                                .child(self.button(
                                    "minus",
                                    "减小间距",
                                    Cmd::Gap((gap - 1.).max(0.)),
                                    false,
                                    cx,
                                ))
                                .child(
                                    mono()
                                        .w(px(46.))
                                        .text_center()
                                        .child(format!("{gap:.0} px")),
                                )
                                .child(self.button(
                                    "plus",
                                    "增大间距",
                                    Cmd::Gap((gap + 1.).min(24.)),
                                    false,
                                    cx,
                                )),
                        ),
                    )
                    .child(divider(t))
                    .child(setting("纹理缓存上限  ·  MB").child(budget)),
            );
        shared(body)
    }
    fn system_settings(&self, cx: &Cx) -> Div {
        use Preference::*;
        let t = theme(cx);
        let c = &app(cx).config;
        let heading = |label: &'static str| {
            row()
                .mt(px(5.))
                .mb(px(5.))
                .gap_3()
                .text_color(t.muted)
                .text_size(px(12.))
                .child(label)
                .child(div().flex_1().h(px(1.)).bg(t.line))
        };
        let check = |pref, label: &'static str, on: bool, nested: bool, enabled: bool| {
            let cmd = Cmd::Prefer(pref);
            row()
                .id(label)
                .h(px(37.))
                .gap(px(10.))
                .px_2()
                .rounded_md()
                .when(nested, |r| r.ml(px(26.)))
                .when(!enabled, |r| r.text_color(t.muted).opacity(0.65))
                .when(enabled, |r| {
                    r.cursor_pointer()
                        .hover(move |s| s.bg(t.chrome))
                        .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)))
                })
                .child(
                    row()
                        .size(px(16.))
                        .justify_center()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(if on { t.accent } else { t.muted })
                        .when(on, |d| {
                            d.bg(t.accent)
                                .child(icon("check", 13.).text_color(t.elevated))
                        }),
                )
                .child(label)
        };
        let mut choices = row().p(px(3.)).rounded(px(9.)).bg(t.chrome);
        for (new, label) in [(false, "标签页内打开"), (true, "新窗口独立打开")] {
            let selected = new == c.open_in_new_window;
            choices = choices.child(
                action(label, Cmd::Prefer(OpenWindow(new)), selected, cx)
                    .w(px(119.))
                    .h(px(30.))
                    .when(selected, |s| s.bg(t.elevated).shadow_sm()),
            );
        }
        let toggle = |label: &'static str, pref, on| {
            row()
                .h(px(42.))
                .justify_between()
                .px_2()
                .child(label)
                .child(self.switch(Cmd::Prefer(pref), on, cx))
        };
        col()
            .flex_none()
            .p(px(16.))
            .gap(px(12.))
            .child(section(t).child(setting("新打开文档的默认方式").px_2().child(choices)))
            .child(
                section(t)
                    .child(heading("启动时页面"))
                    .child(check(
                        Recent,
                        "主页显示最近打开的文件列表",
                        c.show_recent_on_home,
                        false,
                        true,
                    ))
                    .child(check(
                        KeepFiles,
                        "保留之前打开的文件",
                        c.keep_open_files,
                        false,
                        true,
                    ))
                    .child(check(
                        Restore,
                        "启动时加载之前关闭时正在浏览的文件",
                        c.restore_last_session,
                        false,
                        c.keep_open_files,
                    ))
                    .child(
                        check(
                            Position,
                            "定位到之前阅读的位置",
                            c.restore_reading_position,
                            true,
                            true,
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.muted)
                                .child("手动打开时也生效"),
                        ),
                    ),
            )
            .child(
                section(t)
                    .child(heading("系统托盘"))
                    .child(toggle(
                        "最小化时隐藏到右下角系统托盘",
                        Minimize,
                        c.minimize_to_tray,
                    ))
                    .child(toggle("点击关闭按钮时最小化到托盘", Close, c.close_to_tray))
                    .child(
                        row()
                            .px_2()
                            .text_color(t.muted)
                            .text_size(px(12.))
                            .child("仅最后一个窗口关闭时驻留，按 Ctrl+Q 完全退出。"),
                    ),
            )
            .child(
                section(t)
                    .child(heading("随 Windows 启动"))
                    .child(toggle("开机自动启动 AsakoView", Autostart, c.autostart))
                    .child(check(
                        StartHidden,
                        "开机自启时最小化到托盘",
                        c.autostart_minimized,
                        true,
                        c.autostart,
                    )),
            )
    }
    fn mod_manager(&self, cx: &Cx) -> Div {
        use asako_plugin::Kind;
        let t = theme(cx);
        let mods = &app(cx).mods;
        let catalog = &mods.catalog;
        let mut list = col().flex_none().p(px(20.)).child(
            row()
                .justify_between()
                .mb_3()
                .child(
                    div()
                        .text_size(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("本地插件"),
                )
                .child(div().text_size(px(12.)).text_color(t.muted).child(format!(
                        "已启用 {} / {}",
                        catalog
                            .installed
                            .iter()
                            .filter(|p| p.plugin.enabled)
                            .count(),
                        catalog.installed.len()
                    ))),
        );
        list = list.child(
            caption(
                t,
                "主题启用后可在「外观与阅读」中预览，脚本命令可在命令面板中查找。",
            )
            .mb_3(),
        );
        let card = || {
            col()
                .flex_none()
                .rounded(px(11.))
                .border_1()
                .border_color(t.line)
                .bg(t.elevated)
                .p(px(15.))
                .mb_3()
                .gap_2()
        };
        let caption = || div().text_size(px(12.)).text_color(t.muted);
        for (i, item) in catalog.installed.iter().enumerate() {
            let p = &item.plugin;
            let m = &p.manifest;
            let (kind, glyph) = match &item.kind {
                Kind::Theme(_) => ("主题", "theme"),
                Kind::Script(_) => ("脚本", "puzzle"),
            };
            let mut head = row()
                .gap_3()
                .child(
                    row()
                        .size(px(36.))
                        .bg(t.soft)
                        .rounded(px(10.))
                        .justify_center()
                        .child(icon(glyph, 19.).text_color(t.accent)),
                )
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            row()
                                .gap_2()
                                .child(
                                    div()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(m.name.clone()),
                                )
                                .child(
                                    div()
                                        .rounded_md()
                                        .bg(t.soft)
                                        .text_color(t.accent)
                                        .text_size(px(11.))
                                        .px_2()
                                        .child(kind),
                                ),
                        )
                        .child(
                            caption()
                                .truncate()
                                .child(format!("v{}   ·   {}", m.version, m.author)),
                        ),
                );
            if let Kind::Theme(theme) = &item.kind {
                for index in [0, 6, 7] {
                    head = head.child(
                        div()
                            .size(px(12.))
                            .rounded_full()
                            .bg(rgb(theme.colors[index])),
                    );
                }
            }
            let path = p.directory.display().to_string();
            list = list.child(
                card()
                    .child(head.child(self.switch(Cmd::Toggle(i), p.enabled, cx)))
                    .child(m.description.clone())
                    .child(
                        caption()
                            .id(("source", i))
                            .truncate()
                            .child(path.clone())
                            .tooltip(move |_, cx| cx.new(|_| Tip(path.clone())).into()),
                    ),
            );
        }
        for err in &catalog.errors {
            list = list.child(
                card()
                    .child(
                        div()
                            .text_color(rgb(0xc56651))
                            .child(format!("异常  ·  {}", err.path.display())),
                    )
                    .child(caption().child(err.message.clone())),
            );
        }
        if catalog.installed.is_empty() && catalog.errors.is_empty() {
            list =
                list.child(card().child("把包含 plugin.toml 的文件夹放进插件目录，再点热重载。"));
        }
        list.child(
            row()
                .mt_1()
                .justify_between()
                .child(
                    row()
                        .gap_1()
                        .child(icon("open", 16.).text_color(t.muted))
                        .child(action("打开插件目录", Cmd::Folder, false, cx)),
                )
                .child(
                    row()
                        .gap_1()
                        .child(icon("refresh", 16.).text_color(t.accent))
                        .child(action(
                            if mods.loading {
                                "正在重载…"
                            } else {
                                "热重载插件"
                            },
                            Cmd::Reload,
                            true,
                            cx,
                        )),
                ),
        )
    }
    pub fn commands(&self, cx: &App) -> Vec<Action> {
        use Cmd::*;
        let mut items = vec![
            (Open, "打开 PDF", "open file", "Ctrl+O"),
            (
                OpenSeparate,
                "在新独立窗口打开…",
                "new window open",
                "Ctrl+Shift+O",
            ),
            (
                Desk,
                if self.nav.home && self.nav.active.is_some() {
                    "返回阅读 · 主页"
                } else {
                    "回到主页"
                },
                "home desk",
                "Alt+Home",
            ),
            (System, "启动与系统", "startup tray system", ""),
            (Cycle, "切换主题", "theme cycle", ""),
            (Swap, "反转滚轮行为", "swap wheel zoom", ""),
            (Mods, "管理插件 / Mod", "plugin manager", ""),
            (Settings, "阅读设置", "settings preferences", "Ctrl+,"),
            (Invert, "切换夜间纸面", "night invert", ""),
            (Seam, "切换无缝拼接", "gap seamless", ""),
        ];
        if self.nav.reading().is_some() {
            items.extend([
                (SavePdf(false), "保存到 PDF", "save", "Ctrl+S"),
                (
                    SavePdf(true),
                    "另存带标注副本",
                    "save as export",
                    "Ctrl+Shift+S",
                ),
                (Pen, "手绘墨迹", "ink pen", "P"),
                (Fit(true), "适配宽度", "fit width", "Ctrl+1"),
                (Fit(false), "适配整页", "fit page", "Ctrl+2"),
                (Zoom(1.), "实际大小", "actual size", "Ctrl+0"),
                (Tear, "移到独立窗口", "tear off detach window", ""),
                (Rotate, "顺时针旋转", "rotate", ""),
                (Go, "跳转页码", "go to page", "Ctrl+G"),
                (Search, "全文搜索", "search find", "Ctrl+F"),
                (
                    Minimap,
                    "切换右侧缩略图条 / 常规滚动条",
                    "minimap rail scrollbar",
                    "",
                ),
                (SelectionBar, "切换划词悬浮工具条", "selection toolbar", ""),
                (Side, "切换侧边栏", "sidebar", ""),
                (Clean, "纯净阅读", "focus", "F11"),
                (Hand(true), "抓手平移", "hand", "H"),
                (Hand(false), "划词选择", "select", "V"),
            ]);
        }
        let mut items: Vec<Action> = items
            .into_iter()
            .map(|(cmd, label, tag, key)| (cmd, label.to_string(), tag, key))
            .collect();
        for (i, t) in app(cx).mods.themes.iter().enumerate() {
            items.push((
                Theme(i),
                t.name.clone(),
                "主题 theme asako",
                if i >= 4 { "Mod" } else { "" },
            ));
        }
        if self.placement.is_some() {
            items.clear();
        }
        let placement = self.placement.unwrap_or(asako_plugin::Placement::Palette);
        if self.nav.reading().is_some() {
            for (i, j, c) in app(cx).mods.catalog.commands(placement) {
                items.push((Run(i, j), c.title.clone(), "插件 mod", "Mod"));
            }
        }
        let q = self.field.value.to_lowercase();
        items.retain(|(_, name, en, key)| {
            format!("{name} {en} {key}")
                .to_lowercase()
                .contains(q.trim())
        });
        items
    }
    fn palette(&self, cx: &Cx) -> Div {
        let t = theme(cx);
        let mut list = panel(t)
            .w(px(508.))
            .p(px(7.))
            .child(
                row()
                    .gap_3()
                    .px(px(10.))
                    .h(px(42.))
                    .child(icon("search", 17.).text_color(t.muted))
                    .child(self.editor("输入命令名称或关键词…", cx))
                    .child(mono().text_size(px(12.)).text_color(t.muted).child("Esc")),
            )
            .child(div().h(px(1.)).mb_1().bg(t.line));
        let entries = self.commands(cx);
        let n = entries.len();
        let first = self.choice.saturating_sub(6);
        for (i, (cmd, name, _, key)) in entries.into_iter().enumerate().skip(first).take(7) {
            list = list.child(
                row()
                    .id(("cmd", i))
                    .rounded(px(6.))
                    .px_3()
                    .h(px(36.))
                    .justify_between()
                    .cursor_pointer()
                    .when(self.choice == i, |r| r.bg(t.soft).text_color(t.accent))
                    .hover(move |s| s.bg(t.canvas))
                    .active(move |s| s.bg(t.line))
                    .child(div().min_w_0().truncate().child(name))
                    .child(
                        mono()
                            .text_size(px(12.))
                            .text_color(t.muted)
                            .when(key == "Mod", |d| {
                                d.bg(t.soft).text_color(t.accent).px_2().py_1().rounded_md()
                            })
                            .child(key),
                    )
                    .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx))),
            );
        }
        if n == 0 {
            list = list.child(
                div()
                    .p_4()
                    .text_center()
                    .text_color(t.muted)
                    .child("没有匹配的命令"),
            );
        }
        list.child(
            row()
                .justify_between()
                .px_3()
                .pt_2()
                .pb_1()
                .text_color(t.muted)
                .text_size(px(12.))
                .child("↑ ↓  选择      Enter  执行")
                .child(
                    mono()
                        .text_size(px(12.))
                        .child(format!("{} / {n}", (self.choice + 1).min(n))),
                ),
        )
    }
    pub fn decorate(&mut self, mut root: Div, w: &Window, cx: &Cx, frame: &mut anim::Frame) -> Div {
        let alpha = self.ui.overlay.value();
        let rise = px(6. * (1. - alpha));
        let t = theme(cx);
        let dims = w.viewport_size();
        if matches!(
            self.modal,
            Modal::Settings | Modal::Palette | Modal::Tab(..) | Modal::Bars(_) | Modal::Presets
        ) {
            let blocker = div()
                .absolute()
                .inset_0()
                .opacity(alpha)
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, w, cx| {
                        let dismiss = if matches!(this.modal, Modal::Bars(_)) {
                            Cmd::Deselect
                        } else {
                            Cmd::Cancel
                        };
                        this.act(dismiss, w, cx);
                    }),
                );
            root = root.child(blocker.when(
                matches!(self.modal, Modal::Settings | Modal::Palette),
                |d| d.bg(rgba(0x10141a59)),
            ));
        }
        match self.modal {
            Modal::Settings | Modal::Palette => {
                root = root.child(
                    row()
                        .absolute()
                        .inset_0()
                        .opacity(alpha)
                        .pt(rise * 2.)
                        .justify_center()
                        .child(if self.modal == Modal::Settings {
                            self.settings(dims.height, cx)
                        } else {
                            self.palette(cx)
                        }),
                );
            }
            Modal::Bars(p) => {
                root = root.child(self.context_menu(p, w, cx).opacity(alpha).mt(rise))
            }
            Modal::Tab(id, x, y) => {
                let mut menu = panel(t)
                    .absolute()
                    .left(px(x).min(dims.width - px(193.)))
                    .top(px(y) + rise)
                    .opacity(alpha)
                    .w(px(185.))
                    .p(px(5.));
                for (i, name) in ["移到独立窗口", "关闭", "关闭其他标签页", "关闭右侧标签页"]
                    .into_iter()
                    .enumerate()
                {
                    menu = menu.child(
                        row()
                            .id(("context", i))
                            .h(px(33.))
                            .rounded_md()
                            .px_3()
                            .cursor_pointer()
                            .hover(move |s| s.bg(t.soft))
                            .active(move |s| s.bg(t.line))
                            .child(name)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.modal = Modal::None;
                                match i {
                                    0 => this.tear(id, point(px(x), px(y + 55.)), w, cx),
                                    1 => this.remove(id, false, w, cx),
                                    _ => {
                                        let tabs = this.nav.tabs.clone();
                                        let mut right = false;
                                        for other in tabs {
                                            if other == id {
                                                right = true;
                                            } else if i == 2 || right {
                                                this.remove(other, false, w, cx);
                                            }
                                        }
                                    }
                                }
                                cx.notify();
                            })),
                    );
                }
                root = root.child(menu);
            }
            Modal::Presets => {
                let compact = self.compact_hud(w);
                let mut menu = panel(t).w(px(if compact { 172. } else { 118. })).p(px(6.));
                if compact {
                    menu = menu
                        .child(
                            row()
                                .justify_center()
                                .child(self.button(
                                    "width",
                                    "适配宽度|Ctrl+1",
                                    Cmd::Fit(true),
                                    false,
                                    cx,
                                ))
                                .child(self.button(
                                    "fit",
                                    "适配整页|Ctrl+2",
                                    Cmd::Fit(false),
                                    false,
                                    cx,
                                ))
                                .child(self.button(
                                    "actual",
                                    "实际大小|Ctrl+0",
                                    Cmd::Zoom(1.),
                                    false,
                                    cx,
                                ))
                                .child(self.button(
                                    "seam",
                                    "切换无缝拼接",
                                    Cmd::Seam,
                                    app(cx).config.page_gap == 0.,
                                    cx,
                                ))
                                .child(self.button("rotate", "顺时针旋转", Cmd::Rotate, false, cx)),
                        )
                        .child(divider(t).my(px(5.)));
                }
                for z in [50, 75, 100, 125, 150, 200, 400, 800, 1600] {
                    menu = menu.child(
                        action(format!("{z}%"), Cmd::Zoom(z as f64 / 100.), false, cx)
                            .font_family("Consolas"),
                    );
                }
                root = root.child(
                    row()
                        .absolute()
                        .left(px(self.sidebar_width()))
                        .right(px(self.rail_width()))
                        .bottom(px(74.) - rise)
                        .opacity(alpha)
                        .justify_center()
                        .child(menu),
                );
            }
            Modal::Search => {
                if let Some(id) = self.nav.reading() {
                    let s = &doc(cx, id).search;
                    let count = if s.pending {
                        "搜索中".into()
                    } else if s.query.is_empty() {
                        String::new()
                    } else if s.hits.is_empty() {
                        "0 / 0".into()
                    } else {
                        format!("{} / {}", s.index + 1, s.hits.len())
                    };
                    root = root.child(
                        panel(t)
                            .absolute()
                            .top(px(self.header(cx) + 10.) + rise)
                            .opacity(alpha)
                            .right(px(15. + self.rail_width()))
                            .w(px(387.))
                            .p(px(7.))
                            .child(
                                row()
                                    .pl_2()
                                    .gap_1()
                                    .child(self.editor("查找文档内容…", cx))
                                    .child(
                                        mono().text_size(px(12.)).text_color(t.muted).child(count),
                                    )
                                    .child(self.button(
                                        "up",
                                        "上一个|Shift+Enter",
                                        Cmd::NextHit(true),
                                        false,
                                        cx,
                                    ))
                                    .child(self.button(
                                        "down",
                                        "下一个|Enter",
                                        Cmd::NextHit(false),
                                        false,
                                        cx,
                                    ))
                                    .child(self.button(
                                        "close",
                                        "关闭搜索|Esc",
                                        Cmd::Cancel,
                                        false,
                                        cx,
                                    )),
                            ),
                    );
                }
            }
            Modal::Page if !app(cx).config.hud.visible(self.clean) => {
                if let Some(id) = self.nav.reading() {
                    // 隐藏阅读栏后 Ctrl+G 仍可用，单独弹输入框而不是临时覆盖用户的常驻偏好。
                    root =
                        root.child(
                            row()
                                .absolute()
                                .left(px(self.sidebar_width()))
                                .right(px(self.rail_width()))
                                .bottom(px(20.) - rise)
                                .opacity(alpha)
                                .justify_center()
                                .child(
                                    panel(t).w(px(200.)).px_3().py_2().child(
                                        row()
                                            .gap_2()
                                            .child("跳至")
                                            .child(self.editor("页码", cx))
                                            .child(mono().text_color(t.muted).child(format!(
                                                "/ {}",
                                                doc(cx, id).meta.pages.len()
                                            ))),
                                    ),
                                ),
                        );
                }
            }
            _ => {}
        }
        if let Some(Drag::Tab(id, p, true)) = self.drag {
            root = root.child(
                panel(t)
                    .absolute()
                    .left(p.x.min(dims.width - px(230.)).max(px(8.)))
                    .top(p.y.min(dims.height - px(87.)).max(px(40.)))
                    .p_3()
                    .w(px(220.))
                    .gap_2()
                    .child(
                        row()
                            .gap_2()
                            .text_color(t.accent)
                            .child(icon("tear", 16.).text_color(t.accent))
                            .child("松开以移到独立窗口"),
                    )
                    .child(div().truncate().child(filename(&doc(cx, id).meta.path))),
            );
        }
        let message = self
            .message
            .clone()
            .or_else(|| self.nav.reading().and_then(|id| doc(cx, id).error.clone()))
            .or_else(|| (self.loading > 0).then(|| "正在打开…".to_string()));
        let show = self.ui.notice.enter(message.is_some(), 150, frame);
        if let Some(msg) = message {
            root = root.child(
                row()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(85. - 6. * (1. - show)))
                    .opacity(show)
                    .justify_center()
                    .child(panel(t).max_w(px(500.)).px_3().py_2().child(msg)),
            );
        }
        root
    }
}
