//! 阅读控件只覆盖画布，不参与连续布局。工具切换、菜单与键盘最终都调用同一条命令。
use super::*;
use gpui::Stateful;
type Cx<'a> = Context<'a, WorkspaceWindow>;
/// 退场层只读最后一帧的内容。禁止给它注册命中、滚动、编辑器或提示。
#[derive(Clone, Copy, PartialEq)]
enum Paint {
    Live,
    ExitPaint,
}

pub struct PaletteSnapshot {
    text: String,
    rows: Vec<Action>,
    choice: usize,
}
pub fn settings_size(view: gpui::Size<Pixels>) -> gpui::Size<Pixels> {
    let side = |v: Pixels, max| (v - px(48.)).clamp(px(0.), px(max));
    size(side(view.width, 620.), side(view.height, 680.))
}
pub fn palette_top(height: Pixels) -> Pixels {
    (height * 0.13).max(px(84.))
}
type Action = (Cmd, String, &'static str, &'static str);
/// 默认底栏有三个唤醒源：短暂的页码反馈、鼠标靠近、正在操作的输入框/菜单。
/// 只在淡入淡出期间申请帧；静止阅读不轮询，也不留透明热区抢走滚轮与选词事件。
#[derive(Default)]
pub struct HudState {
    near: bool,
    pulse: Option<gpui::Task<()>>,
    until: Option<Instant>,
    badge: Option<TabId>,
    badge_alpha: anim::Tween,
    alpha: anim::Tween,
}
impl HudState {
    pub fn badge_opacity(&self) -> f32 {
        self.badge_alpha.value()
    }
    pub fn opacity(&self) -> f32 {
        self.alpha.value()
    }
}
/// 菜单项数由当前选区和启用的插件决定。先排出真实行高，再贴边翻转；
/// 小窗口或大量插件时允许内部滚动，底部操作不会掉出窗口。
struct Menu<'a> {
    owner: &'a WorkspaceWindow,
    items: Vec<gpui::AnyElement>,
    height: f32,
    theme: Theme,
}
impl<'a> Menu<'a> {
    fn new(owner: &'a WorkspaceWindow, t: Theme) -> Self {
        Self {
            owner,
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
    fn entry(&mut self, label: impl Into<String>, glyph: &'static str, cx: &Cx) -> Stateful<Div> {
        let id = self.items.len();
        self.height += 29.;
        row()
            .id(("context-row", id))
            .flex_none()
            .h(px(29.))
            .px(px(9.))
            .gap(px(10.))
            .rounded(px(6.))
            .map(|r| {
                self.owner
                    .icon_events(r, anim::IconId("menu", glyph, id), cx)
            })
            .child(self.owner.glyph(
                anim::IconId("menu", glyph, id),
                16.,
                match glyph {
                    "minimap" => app(cx).config.minimap_rail,
                    "selbar" => app(cx).config.show_selection_bar,
                    "focus" => self.owner.clean,
                    _ => false,
                },
                self.theme.muted,
                cx,
            ))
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
        if !self.owner.supports(cmd, cx) {
            return;
        }
        let t = self.theme;
        let item = self
            .entry(label, glyph, cx)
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
        let mut m = Menu::new(self, theme(cx));
        if self
            .nav
            .reading()
            .is_some_and(|id| !doc(cx, id).selection.lines.is_empty())
            && f32::from(p.y) >= self.header(cx)
        {
            m.item("复制选中文字", "copy", Copy, "Ctrl+C", cx);
            m.item("在文档中搜索所选词", "search", FindSelection, "", cx);
            if self.supports(Mark(Underline), cx) {
                m.divider();
                let colors = m
                    .entry("荧光高亮", "highlight", cx)
                    .child(annotations::swatches(cx));
                m.items.push(colors.into_any_element());
                m.item("添加下划线", "underline", Mark(Underline), "", cx);
                m.item("添加删除线", "strike", Mark(Strike), "", cx);
                m.item("添加便签批注…", "note", Mark(Note(None)), "", cx);
            }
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
            if self.supports(ViewMenu, cx) {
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
            }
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
                if self.header(cx) > 36. {
                    m.item("视图与缩放", "book", ViewMenu, "", cx);
                }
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
    /// 不向配置写入任何状态。保留 near，指针必须先离开再进入才能唤回。
    pub fn dismiss_hud(&mut self) {
        self.hud_state.near = true;
        self.hud_state.until = None;
        self.hud_state.pulse = None;
        self.hud_dismissed = true;
    }
    fn blocks_hud(&self) -> bool {
        matches!(
            self.modal,
            Modal::Settings | Modal::Palette | Modal::Note(_)
        )
    }
    pub fn track_hud_page(&mut self, id: TabId, page: usize, cx: &Context<Self>) {
        // 即使被遮住也记录基线，避免关闭设置时补弹一次旧翻页。
        let prev = self.last_hud_page.replace((id, page));
        let c = &app(cx).config;
        if prev.is_some_and(|(old, p)| old == id && p != page)
            && c.show_hud_on_page_change
            && c.hud != BarPolicy::Hidden
            && !self.clean
            && !self.blocks_hud()
        {
            self.pulse_hud(cx);
        }
    }
    pub fn pulse_hud(&mut self, cx: &Context<Self>) {
        self.hud_dismissed = false;
        if app(cx).config.hud != BarPolicy::Default || self.clean {
            return;
        }
        self.pulse_until(None, 1850, cx);
    }
    pub fn zoom_feedback(&mut self, id: TabId, cx: &Context<Self>) {
        self.hud_dismissed = false;
        if !app(cx).config.hud.visible(self.clean) {
            self.pulse_until(Some(id), 900, cx);
        } else {
            self.pulse_hud(cx);
        }
    }
    /// 事件只更新截止时间。每个窗口最多一个休眠任务，醒来若仍在捏合就
    /// 继续等剩余时间，不创建一串互相取消的计时器，也不让静止徽章空跑帧。
    fn pulse_until(&mut self, badge: Option<TabId>, ms: u64, cx: &Context<Self>) {
        let mut deadline = Instant::now() + Duration::from_millis(ms);
        // 从 1850ms 胶囊切到 900ms 徽章时换一次计时器，避免等到旧期限才醒来。
        if self.hud_state.badge != badge {
            self.hud_state.pulse = None;
        }
        self.hud_state.until = Some(deadline);
        self.hud_state.badge = badge;
        if self.hud_state.pulse.is_some() {
            return;
        }
        self.hud_state.pulse = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(deadline.saturating_duration_since(Instant::now()))
                    .await;
                let Ok(Some(next)) = this.update(cx, |this, cx| {
                    let h = &mut this.hud_state;
                    if let Some(until) = h.until
                        && until > Instant::now()
                    {
                        return Some(until);
                    }
                    h.until = None;
                    h.pulse = None;
                    cx.notify();
                    None
                }) else {
                    break;
                };
                deadline = next;
            }
        }));
    }
    /// 纯视觉读数，没有 occlude、交互 id 或监听器；不遮挡下方正文命中。
    pub fn zoom_badge(
        &mut self,
        id: TabId,
        v: &ViewportState,
        frame: &mut anim::Frame,
        cx: &App,
    ) -> Option<Div> {
        let h = &mut self.hud_state;
        if h.badge != Some(id) || app(cx).config.hud.visible(self.clean) {
            h.badge_alpha = Default::default();
            return None;
        }
        let alpha = h.badge_alpha.to(f32::from(h.until.is_some()), 140, frame);
        if alpha == 0. {
            return None;
        }
        let t = theme(cx);
        Some(
            mono()
                .absolute()
                .bottom(px(20.))
                .right(px(self.rail_width() + 20.))
                .text_size(px(14.))
                .text_color(t.surface)
                .bg(t.ink)
                .rounded(px(8.))
                .px(px(11.))
                .py(px(6.))
                .opacity(alpha * 0.9)
                .child(format!("{:.0}%", v.zoom() * 100.)),
        )
    }
    pub fn set_near(&mut self, near: bool, cx: &mut Context<Self>) {
        if self.hud_state.near != near {
            self.hud_state.near = near;
            if near {
                self.hud_dismissed = false;
            } else if !self.hud_dismissed {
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
            && (pos.x - center).abs() < px(320. + margin)
            && pos.y >= viewport.height - px(86. + margin);
        self.set_near(near, cx);
    }
    pub fn hud_opacity(&mut self, frame: &mut anim::Frame, cx: &App) -> f32 {
        let mode = app(cx).config.hud;
        let blocked = self.blocks_hud() || self.hud_dismissed;
        let h = &mut self.hud_state;
        // 显式隐藏时立即释放输入框，避免和独立 Ctrl+G 同时响应；
        // 临时遮挡则从当前透明度继续退场，常显策略也可被单次收起。
        if !mode.visible(self.clean) {
            h.alpha = Default::default();
            return 0.;
        }
        let show = !blocked
            && (mode == BarPolicy::Shown
                || h.near
                || (h.badge.is_none() && h.until.is_some())
                || matches!(self.modal, Modal::Page | Modal::Presets));
        h.alpha.to(f32::from(show), 180, frame)
    }
}
fn action(
    live: bool,
    label: impl Into<String>,
    cmd: Cmd,
    selected: bool,
    cx: &Cx,
) -> Stateful<Div> {
    let t = theme(cx);
    let label = label.into();
    row()
        .id(gpui::SharedString::from(format!("action-{label}")))
        .justify_center()
        .rounded(px(6.))
        .px_2()
        .h(px(28.))
        .when(selected, |s| s.bg(t.soft).text_color(t.accent))
        .child(label)
        .when(live, |r| {
            r.cursor_pointer()
                .hover(move |s| s.bg(t.canvas))
                .active(move |s| s.bg(t.line))
                .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)))
        })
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
    fn switch(&self, live: bool, cmd: Cmd, on: bool, cx: &Cx) -> Stateful<Div> {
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
            .when(live, |r| {
                r.cursor_pointer()
                    .hover(|s| s.opacity(0.88))
                    .active(|s| s.opacity(0.76))
                    .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)))
            })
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
    }
    fn compact_hud(&self, w: &Window) -> bool {
        f32::from(w.viewport_size().width) - self.sidebar_width() - self.rail_width() < 550.
    }
    pub fn hud(&self, id: TabId, v: &ViewportState, w: &Window, cx: &Cx) -> Div {
        use Cmd::*;
        let t = theme(cx);
        let s = doc(cx, id);
        let caps = s.capabilities();
        let pages = s.layout.spread_range(s.current_at(v));
        let page = if pages.len() == 2 {
            format!("{}–{}", pages.start + 1, pages.end)
        } else {
            (pages.start + 1).to_string()
        };
        // 在最窄的 306px 画布里按实际位数分配宽度，所有翻页、缩放和收起按钮仍可直接点击。
        let narrow = s.dimensions.0 < 365.;
        let slot = if narrow { 24. } else { 30. };
        let sep = || line(t).mx(px(if narrow { 2. } else { 6. }));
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
            .occlude();
        if caps.paginated {
            pill = pill.child(
                self.button_in(
                    anim::IconId("hud", "prev", 0),
                    "上一页|PageUp",
                    Prev,
                    false,
                    cx,
                )
                .w(px(slot)),
            );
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
                    action(true, page, Go, false, cx)
                        .id("hud-page")
                        .whitespace_nowrap()
                        .min_w(px(38.))
                        .px(px(if narrow {
                            2.
                        } else if compact {
                            4.
                        } else {
                            8.
                        }))
                        .font_family("Consolas")
                        .text_size(px(if narrow { 12. } else { 14. }))
                        .text_color(t.accent)
                        .tooltip(|_, cx| cx.new(|_| Tip("跳转页码|Ctrl+G".into())).into()),
                );
            }
            pill = pill.child(
                mono()
                    .whitespace_nowrap()
                    .text_size(px(if narrow { 12. } else { 14. }))
                    .text_color(t.muted)
                    .pr(px(if narrow { 2. } else { 5. }))
                    .child(format!("/ {}", s.meta.pages.len())),
            );
            pill = pill.child(
                self.button_in(
                    anim::IconId("hud", "next", 0),
                    "下一页|PageDown",
                    Next,
                    false,
                    cx,
                )
                .w(px(slot)),
            );
        }
        if caps.canvas_zoom {
            if caps.paginated {
                pill = pill.child(sep());
            }
            pill = pill.child(
                self.button_in(
                    anim::IconId("hud", "minus", 0),
                    "缩小|Ctrl+-",
                    Scale(0.8),
                    false,
                    cx,
                )
                .w(px(slot)),
            );
            pill = pill.child(
                action(
                    true,
                    format!("{:.0}%", v.zoom() * 100.),
                    Presets,
                    self.modal == Modal::Presets,
                    cx,
                )
                .id("hud-scale")
                .whitespace_nowrap()
                .w(px(if narrow { 46. } else { 65. }))
                .px(px(3.))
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
                .text_size(px(if narrow { 12. } else { 14. })),
            );
            pill = pill.child(
                self.button_in(
                    anim::IconId("hud", "plus", 0),
                    "放大|Ctrl++",
                    Scale(1.25),
                    false,
                    cx,
                )
                .w(px(slot)),
            );
        }
        if !compact {
            pill = pill.child(line(t));
            for (glyph, hint, cmd) in [
                ("width", "适配宽度|Ctrl+1", Fit(true)),
                ("fit", "适配整页|Ctrl+2", Fit(false)),
                ("actual", "实际大小|Ctrl+0", Zoom(1.)),
                (
                    "seam",
                    if gap == 0. {
                        "切换为卡片间距"
                    } else {
                        "无缝拼接"
                    },
                    Seam,
                ),
                ("rotate", "顺时针旋转", Rotate),
            ] {
                if cmd.supported(caps) {
                    pill = pill.child(self.button_in(
                        anim::IconId("hud", glyph, 0),
                        hint,
                        cmd,
                        matches!(cmd, Fit(w) if s.fitted == Some(w)) || (cmd == Seam && gap == 0.),
                        cx,
                    ));
                }
            }
        }
        pill = pill.child(sep()).child(
            self.button_in(
                anim::IconId("hud", "collapse", 0),
                "收起底栏",
                DismissHud,
                false,
                cx,
            )
            .w(px(slot))
            .when(app(cx).test, |r| {
                r.relative().child(self.probe(smoke::COLLAPSE))
            }),
        );
        row()
            .absolute()
            .left(px(self.sidebar_width()))
            .right(px(self.rail_width()))
            .bottom(px(20.))
            .justify_center()
            .child(pill)
    }
    /// 两处界面共用分段文案、状态及命令。设置的退场副本只画外观，不再接收点击。
    fn reading_choices(&self, live: bool, compact: bool, cx: &Cx) -> Div {
        use Cmd::*;
        let t = theme(cx);
        let c = &app(cx).config;
        let mut rows = col().flex_none();
        let choices = [
            (
                "页面排布",
                Layout(c.page_layout),
                [
                    (
                        if compact { "单页视图" } else { "单页" },
                        Layout(PageLayoutMode::Single),
                    ),
                    (
                        if compact { "双页对开" } else { "双页" },
                        Layout(PageLayoutMode::Double),
                    ),
                ],
                smoke::DOUBLE,
            ),
            (
                "双页顺序",
                Order(c.spread_order),
                [
                    ("左 1 右 2", Order(SpreadOrder::LeftToRight)),
                    ("左 2 右 1", Order(SpreadOrder::RightToLeft)),
                ],
                smoke::RTL,
            ),
            (
                "翻阅方式",
                Scroll(c.scroll_mode),
                [
                    ("连续滚动", Scroll(ScrollMode::Continuous)),
                    ("传统切页", Scroll(ScrollMode::Paged)),
                ],
                smoke::PAGED,
            ),
        ];
        let mut first = true;
        for (title, current, options, probe) in choices {
            if !self.supports(current, cx) {
                continue;
            }
            let mut segment = row().flex_none().rounded(px(9.)).bg(t.chrome).p(px(2.));
            for (index, (name, cmd)) in options.into_iter().enumerate() {
                let on = current == cmd;
                segment = segment.child(
                    action(live, name, cmd, on, cx)
                        .id(gpui::SharedString::from(format!(
                            "layout-{compact}-{cmd:?}"
                        )))
                        .w(px(if compact { 88. } else { 122. }))
                        .px(px(3.))
                        .text_size(px(12.))
                        .when(on, |r| {
                            r.bg(t.elevated)
                                .shadow_sm()
                                .text_color(t.accent)
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(compact && index == 1 && app(cx).test, |r| {
                            r.relative().child(self.probe(probe))
                        }),
                );
            }
            if !first && !compact {
                rows = rows.child(divider(t));
            }
            first = false;
            rows = rows.child(
                setting(title)
                    .flex_none()
                    .h(px(if compact { 40. } else { 48. }))
                    .child(segment),
            );
        }
        rows
    }
    /// 下拉锚定触发器中点。最大高度只限制滚动容器，窄窗和不同工具组合都能触达最后一项。
    fn view_menu(&self, id: TabId, w: &Window, cx: &Cx) -> Div {
        use Cmd::*;
        let t = theme(cx);
        let s = doc(cx, id);
        let c = &app(cx).config;
        let caps = s.capabilities();
        let anchor = self.view_anchor.get();
        let dims = w.viewport_size();
        let top = px(self.header(cx) + 5.);
        let left = (anchor.center().x - px(151.)).clamp(px(8.), dims.width - px(310.));
        let mut body = col()
            .id("view-controls")
            .max_h(dims.height - top - px(26.))
            .overflow_y_scroll();
        if caps.canvas_zoom {
            body = body.child(caption(t, "缩放与适配").pl(px(8.)).h(px(22.)).flex_none());
            for (label, glyph, key, cmd, on, probe) in [
                (
                    "适配宽度",
                    "width",
                    "Ctrl+1",
                    Fit(true),
                    s.fitted == Some(true),
                    Some(smoke::FIT_WIDTH),
                ),
                (
                    "适配整页",
                    "fit",
                    "Ctrl+2",
                    Fit(false),
                    s.fitted == Some(false),
                    None,
                ),
                (
                    "实际大小 100%",
                    "actual",
                    "Ctrl+0",
                    Zoom(1.),
                    s.fitted.is_none() && s.view.zoom() == 1.,
                    Some(smoke::ACTUAL),
                ),
            ] {
                let icon_id = anim::IconId("view", glyph, 0);
                let item = row()
                    .id(gpui::SharedString::from(format!("view-option-{glyph}")))
                    .flex_none()
                    .h(px(32.))
                    .px(px(8.))
                    .gap(px(9.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(move |d| d.bg(t.chrome))
                    .child(self.glyph(icon_id, 16., on, t.muted, cx))
                    .child(label)
                    .when(on, |r| {
                        r.text_color(t.accent)
                            .child(icon("check", 15.).text_color(t.accent))
                    })
                    .child(div().flex_1())
                    .child(
                        mono()
                            .text_size(px(12.))
                            .text_color(t.muted)
                            .rounded(px(5.))
                            .px(px(6.))
                            .bg(t.chrome)
                            .child(key),
                    )
                    .when_some(probe.filter(|_| app(cx).test), |r, i| {
                        r.relative().child(self.probe(i))
                    })
                    .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)));
                body = body.child(self.icon_events(item, icon_id, cx));
            }
            let mut presets = row().flex_none().h(px(38.)).gap(px(4.));
            for z in [75, 100, 125, 150, 200] {
                let scale = z as f64 / 100.;
                presets = presets.child(
                    action(true, format!("{z}%"), Zoom(scale), false, cx)
                        .id(("view-scale", z as usize))
                        .font_family("Consolas")
                        .flex_1()
                        .px(px(2.))
                        .bg(t.chrome)
                        .when(s.view.zoom() == scale, |d| {
                            d.bg(t.soft).text_color(t.accent)
                        }),
                );
            }
            body = body.child(presets);
        }
        if caps.paginated || caps.spread_layout {
            body = body
                .child(divider(t).my(px(6.)))
                .child(self.reading_choices(true, true, cx).px(px(8.)));
        }
        if caps.paginated {
            body = body.child(
                setting("无缝拼接")
                    .px(px(8.))
                    .flex_none()
                    .h(px(34.))
                    .child(self.switch(true, Seam, c.page_gap == 0., cx)),
            );
        }
        if caps.rotate {
            let glyph = anim::IconId("view", "rotate", 0);
            let rotate = row()
                .id("view-rotate")
                .flex_none()
                .h(px(32.))
                .px(px(8.))
                .gap(px(9.))
                .cursor_pointer()
                .rounded(px(7.))
                .hover(move |r| r.bg(t.chrome))
                .child(self.glyph(glyph, 16., false, t.muted, cx))
                .child("顺时针旋转 90°")
                .on_click(cx.listener(|this, _, w, cx| this.act(Rotate, w, cx)));
            body = body.child(self.icon_events(rotate, glyph, cx));
        }
        panel(t)
            .absolute()
            .top(top)
            .left(left)
            .w(px(302.))
            .p(px(9.))
            .child(body)
    }
    fn settings(&self, dims: gpui::Size<Pixels>, mode: Paint, cx: &Cx) -> Div {
        let live = mode == Paint::Live;
        let t = theme(cx);
        let index = self.settings_page as usize;
        let sheets = &self.ui.sheets;
        // 两侧各 16，关闭键 30，间隔 16，外框边线 2。三个热区不随文字宽度改变。
        let step = ((dims.width - px(80.)) / 3.).max(px(0.));
        let mut tabs = row()
            .relative()
            .h(px(34.))
            .rounded_full()
            .bg(t.chrome)
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(px(3.) + step * sheets.tab.value())
                    .w((step - px(6.)).max(px(0.)))
                    .h(px(28.))
                    .bg(t.elevated)
                    .shadow_sm()
                    .rounded_full(),
            );
        for (i, (label, cmd)) in [
            ("外观与阅读", Cmd::Reading),
            ("启动与系统", Cmd::System),
            ("插件与 Mod", Cmd::Mods),
        ]
        .into_iter()
        .enumerate()
        {
            tabs = tabs.child(
                row()
                    .id(("settings-section", i))
                    .flex_none()
                    .w(step)
                    .h_full()
                    .justify_center()
                    .text_color(if index == i { t.accent } else { t.muted })
                    .when(index == i, |r| r.font_weight(FontWeight::SEMIBOLD))
                    .when(live, |r| {
                        r.cursor_pointer()
                            .hover(move |s| s.text_color(t.ink))
                            .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)))
                    })
                    .child(label),
            );
        }
        let close = self
            .settings_button(live, "close", "关闭设置|Esc", Cmd::Cancel, cx)
            .when(app(cx).test, |r| {
                r.relative().child(self.probe(smoke::CLOSE))
            });
        let header = row()
            .flex_none()
            .px(px(16.))
            .gap(px(16.))
            .h(px(60.))
            .border_b_1()
            .border_color(t.line)
            .bg(t.elevated)
            .rounded_t(px(13.))
            .child(tabs)
            .child(close);
        let handle = &self.settings_scroll[index];
        let body = match self.settings_page {
            SettingsPage::Reading => self.reading_settings(live, cx),
            SettingsPage::System => self.system_settings(live, cx),
            SettingsPage::Mods => self.mod_manager(live, cx),
        };
        // GPUI 在 prepaint 按内容重新夹紧 track_scroll 的 offset。退出时不挂载
        // ScrollHandle，只在相同的矩形裁剪区内复现最后已夹紧的负偏移。
        let progress = sheets.content.value();
        let offset = if live { px(0.) } else { handle.offset().y };
        let content = body
            .relative()
            .top(offset + px(3. * (1. - progress)))
            .opacity(progress)
            .pb(px(24.));
        let viewport = col().relative().flex_1().min_h_0().overflow_hidden();
        let viewport = if live {
            viewport
                .id(("settings-scroll", index))
                .overflow_y_scroll()
                .track_scroll(handle)
                .child(content)
                .into_any_element()
        } else {
            viewport.child(content).into_any_element()
        };
        let mut shell = sheet_panel(t, live)
            .w(dims.width)
            .h(dims.height)
            .flex_none()
            .bg(t.surface)
            .when(app(cx).test, |r| r.child(self.probe(smoke::SETTINGS)))
            .child(header)
            .child(viewport);
        if self.settings_page == SettingsPage::Mods {
            let mut footer = row()
                .flex_none()
                .justify_between()
                .px(px(20.))
                .h(px(58.))
                .border_t_1()
                .border_color(t.line)
                .bg(t.elevated)
                .rounded_b(px(13.))
                .opacity(progress);
            for (name, label, cmd) in [
                ("open", "打开插件目录", Cmd::Folder),
                (
                    "refresh",
                    if app(cx).mods.loading {
                        "正在扫描…"
                    } else {
                        "重新扫描"
                    },
                    Cmd::Reload,
                ),
            ] {
                let id = anim::IconId("settings", name, 0);
                let b = row()
                    .id(name)
                    .rounded(px(8.))
                    .h(px(32.))
                    .px_3()
                    .gap_2()
                    .text_color(t.accent)
                    .when(cmd == Cmd::Reload, |r| r.bg(t.soft));
                footer = footer.child(
                    if live {
                        self.icon_events(b, id, cx)
                            .cursor_pointer()
                            .hover(move |r| r.bg(t.chrome))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                if cmd == Cmd::Reload {
                                    this.ui.icons.get_mut().kick(id);
                                }
                                this.act(cmd, w, cx)
                            }))
                            .child(self.glyph(id, 16., false, t.accent, cx))
                    } else {
                        b.child(icon(name, 16.).text_color(t.accent))
                    }
                    .child(label),
                );
            }
            shell = shell.child(footer);
        }
        shell
    }
    fn settings_button(
        &self,
        live: bool,
        name: &'static str,
        hint: &'static str,
        cmd: Cmd,
        cx: &Cx,
    ) -> Stateful<Div> {
        if live {
            self.button_in(anim::IconId("settings", name, 0), hint, cmd, false, cx)
        } else {
            row()
                .id(name)
                .flex_none()
                .justify_center()
                .w(px(30.))
                .h(px(28.))
                .child(icon(name, 17.))
        }
    }
    fn reading_settings(&self, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let c = &app(cx).config;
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
            let check_id = anim::IconId("theme-card", "check", i);
            let check = if live {
                self.glyph(check_id, 12., selected, t.elevated, cx)
            } else {
                icon("check", 12.).text_color(t.elevated)
            };
            cards = cards.child(
                col()
                    .id(("theme", i))
                    .relative()
                    .flex_none()
                    .w(px(101.))
                    .p(px(4.))
                    .border_1()
                    .rounded(px(10.))
                    .border_color(if selected { t.accent } else { t.line })
                    .when(selected, |r| r.bg(t.soft).text_color(t.accent))
                    .when(live, |r| {
                        self.icon_events(r, check_id, cx)
                            .cursor_pointer()
                            .hover(move |s| s.border_color(t.accent).shadow_sm())
                            .active(move |s| s.bg(t.canvas))
                            .tooltip(move |_, cx| cx.new(|_| Tip(title.clone())).into())
                            .on_click(
                                cx.listener(move |this, _, w, cx| this.act(Cmd::Theme(i), w, cx)),
                            )
                    })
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
                                .child(check),
                        )
                    }),
            );
        }
        let gap = c.page_gap;
        let mut budget = row().gap_1();
        for mb in [128, 256, 512, 768, 1024] {
            budget = budget.child(
                action(
                    live,
                    mb.to_string(),
                    Cmd::Budget(mb),
                    mb == c.cache_limit_mb,
                    cx,
                )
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
                    action(live, name, cmd(policy), mode == policy, cx)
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
        col()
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
            .when(self.supports(Cmd::AutoHud, cx), |d| {
                d.child(section(t).child(self.reading_choices(live, false, cx)))
            })
            .child(
                section(t)
                    .child(setting("减弱界面动效").child(self.switch(
                        live,
                        Cmd::Prefer(Preference::ReduceMotion),
                        c.reduce_motion,
                        cx,
                    )))
                    .child(divider(t))
                    .child(policies("顶部工具栏", c.toolbar, Cmd::Toolbar))
                    .child(divider(t))
                    .when(self.supports(Cmd::ViewMenu, cx), |d| {
                        d.child(policies("底部阅读栏", c.hud, Cmd::Hud))
                    })
                    .when(self.supports(Cmd::AutoHud, cx), |d| {
                        d.child(divider(t)).child(
                            row()
                                .justify_between()
                                .h(px(60.))
                                .child(col().gap(px(3.)).child("翻页时自动显示底部栏").child(
                                    caption(
                                        t,
                                        "默认模式下短暂显示页码。纯净阅读或始终隐藏时不弹出。",
                                    ),
                                ))
                                .child(self.switch(
                                    live,
                                    Cmd::AutoHud,
                                    c.show_hud_on_page_change,
                                    cx,
                                )),
                        )
                    }),
            )
            .child(
                section(t)
                    .when(self.supports(Cmd::Invert, cx), |d| {
                        d.child(setting("夜间纸面").child(self.switch(
                            live,
                            Cmd::Invert,
                            c.dark_invert,
                            cx,
                        )))
                        .child(divider(t))
                    })
                    .when(self.supports(Cmd::Swap, cx), |d| {
                        d.child(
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
                                .child(self.switch(live, Cmd::Swap, c.swap_wheel_zoom, cx)),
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
                                .child(self.switch(live, Cmd::FreeAnchor, c.free_zoom_anchor, cx)),
                        )
                        .child(divider(t))
                    })
                    .when(self.supports(Cmd::Seam, cx), |d| {
                        d.child(
                            setting("页间距").child(
                                row()
                                    .gap_1()
                                    .child(action(live, "无缝", Cmd::Gap(0.), gap == 0., cx))
                                    .child(self.settings_button(
                                        live,
                                        "minus",
                                        "减小间距",
                                        Cmd::Gap((gap - 1.).max(0.)),
                                        cx,
                                    ))
                                    .child(
                                        mono()
                                            .w(px(46.))
                                            .text_center()
                                            .child(format!("{gap:.0} px")),
                                    )
                                    .child(self.settings_button(
                                        live,
                                        "plus",
                                        "增大间距",
                                        Cmd::Gap((gap + 1.).min(24.)),
                                        cx,
                                    )),
                            ),
                        )
                        .child(divider(t))
                    })
                    .child(setting("纹理缓存上限  ·  MB").child(budget)),
            )
    }
    fn system_settings(&self, live: bool, cx: &Cx) -> Div {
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
            let id = anim::IconId(label, "check", 0);
            let check = if live && enabled {
                self.glyph(id, 13., on, t.elevated, cx)
            } else {
                icon("check", 13.).text_color(t.elevated)
            };
            row()
                .id(label)
                .h(px(37.))
                .gap(px(10.))
                .px_2()
                .rounded_md()
                .when(nested, |r| r.ml(px(26.)))
                .when(!enabled, |r| r.text_color(t.muted).opacity(0.65))
                .when(enabled && live, |r| {
                    self.icon_events(r, id, cx)
                        .cursor_pointer()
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
                        .when(on, |d| d.bg(t.accent).child(check)),
                )
                .child(label)
        };
        let mut choices = row().p(px(3.)).rounded(px(9.)).bg(t.chrome);
        for (new, label) in [(false, "标签页内打开"), (true, "新窗口独立打开")] {
            let selected = new == c.open_in_new_window;
            choices = choices.child(
                action(live, label, Cmd::Prefer(OpenWindow(new)), selected, cx)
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
                .child(self.switch(live, Cmd::Prefer(pref), on, cx))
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
    fn mod_manager(&self, live: bool, cx: &Cx) -> Div {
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
                    .child(head.child(self.switch(live, Cmd::Toggle(i), p.enabled, cx)))
                    .child(m.description.clone())
                    .child(
                        caption()
                            .id(("source", i))
                            .truncate()
                            .child(path.clone())
                            .when(live, |r| {
                                r.tooltip(move |_, cx| cx.new(|_| Tip(path.clone())).into())
                            }),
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
                list.child(card().child("把包含 plugin.toml 的文件夹放进插件目录，再点重新扫描。"));
        }
        list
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
                (
                    Layout(PageLayoutMode::Single),
                    "单页视图",
                    "single page",
                    "",
                ),
                (
                    Layout(PageLayoutMode::Double),
                    "双页对开",
                    "double spread",
                    "",
                ),
                (
                    Order(SpreadOrder::LeftToRight),
                    "双页顺序 · 左 1 右 2",
                    "ltr order",
                    "",
                ),
                (
                    Order(SpreadOrder::RightToLeft),
                    "双页顺序 · 左 2 右 1",
                    "rtl order",
                    "",
                ),
                (Scroll(ScrollMode::Continuous), "连续滚动", "continuous", ""),
                (Scroll(ScrollMode::Paged), "传统切页", "paged", ""),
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
            .filter(|(cmd, ..)| self.supports(*cmd, cx))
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
    fn palette(&self, snapshot: &PaletteSnapshot, mode: Paint, cx: &Cx) -> Div {
        let t = theme(cx);
        let live = mode == Paint::Live;
        let mut list = sheet_panel(t, live)
            .when(app(cx).test, |r| r.child(self.probe(smoke::PALETTE)))
            .w(px(508.))
            .p(px(7.))
            .child(
                row()
                    .gap_3()
                    .px(px(10.))
                    .h(px(42.))
                    .child(icon("search", 17.).text_color(t.muted))
                    .child(if live {
                        self.editor("输入命令名称或关键词…", cx)
                    } else {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(snapshot.text.is_empty(), |r| r.text_color(t.muted))
                            .child(if snapshot.text.is_empty() {
                                "输入命令名称或关键词…".to_owned()
                            } else {
                                snapshot.text.clone()
                            })
                    })
                    .child(mono().text_size(px(12.)).text_color(t.muted).child("Esc")),
            )
            .child(div().h(px(1.)).mb_1().bg(t.line));
        let entries = &snapshot.rows;
        let n = entries.len();
        let first = snapshot.choice.saturating_sub(6);
        for (i, (cmd, name, _, key)) in entries.iter().cloned().enumerate().skip(first).take(7) {
            list = list.child(
                row()
                    .id(("cmd", i))
                    .rounded(px(6.))
                    .px_3()
                    .h(px(36.))
                    .justify_between()
                    .when(snapshot.choice == i, |r| r.bg(t.soft).text_color(t.accent))
                    .when(live, |r| {
                        r.cursor_pointer()
                            .hover(move |s| s.bg(t.canvas))
                            .active(move |s| s.bg(t.line))
                            .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)))
                    })
                    .child(div().min_w_0().truncate().child(name))
                    .child(
                        mono()
                            .text_size(px(12.))
                            .text_color(t.muted)
                            .when(key == "Mod", |d| {
                                d.bg(t.soft).text_color(t.accent).px_2().py_1().rounded_md()
                            })
                            .child(key),
                    ),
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
                        .child(format!("{} / {n}", (snapshot.choice + 1).min(n))),
                ),
        )
    }
    pub fn decorate(&mut self, mut root: Div, w: &Window, cx: &Cx, frame: &mut anim::Frame) -> Div {
        let alpha = self.ui.overlay.value();
        let rise = px(6. * (1. - alpha));
        let t = theme(cx);
        let dims = w.viewport_size();
        let sheets = &self.ui.sheets;
        let dark = matches!(self.modal, Modal::Settings | Modal::Palette);
        let settings_live = self.modal == Modal::Settings;
        let palette_live = self.modal == Modal::Palette;
        if dark || sheets.shade.value() > 0. {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(rgba(0x10141a59))
                    .opacity(sheets.shade.value()),
            );
        }
        if dark
            || matches!(
                self.modal,
                Modal::Tab(..) | Modal::Bars(_) | Modal::Presets | Modal::ViewMenu
            )
        {
            root = root.child(div().absolute().inset_0().occlude().on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, w, cx| {
                    let dismiss = if matches!(this.modal, Modal::Bars(_)) {
                        Cmd::Deselect
                    } else {
                        Cmd::Cancel
                    };
                    this.act(dismiss, w, cx);
                }),
            ));
        }
        let dims_settings = settings_size(dims);
        if palette_live {
            self.palette_exit = Some(PaletteSnapshot {
                text: self.field.value.clone(),
                rows: self.commands(cx),
                choice: self.choice,
            });
        } else if sheets.palette.alpha.value() == 0. {
            self.palette_exit = None;
        }
        // 同时可见时先画旧面板，保证新输入框第一帧就处在最上层。
        for mode in [Paint::ExitPaint, Paint::Live] {
            if settings_live == (mode == Paint::Live)
                && (settings_live || sheets.settings.alpha.value() > 0.)
            {
                root = root.child(
                    self.settings(dims_settings, mode, cx)
                        .absolute()
                        .left((dims.width - dims_settings.width) / 2.)
                        .top(
                            (dims.height - dims_settings.height) / 2.
                                + px(sheets.settings.y.value()),
                        )
                        .opacity(sheets.settings.alpha.value()),
                );
            }
            if palette_live == (mode == Paint::Live)
                && let Some(snapshot) = &self.palette_exit
            {
                root = root.child(
                    self.palette(snapshot, mode, cx)
                        .absolute()
                        .left((dims.width - px(508.)) / 2.)
                        .top(palette_top(dims.height) + px(sheets.palette.y.value()))
                        .opacity(sheets.palette.alpha.value()),
                );
            }
        }
        match self.modal {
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
            Modal::ViewMenu => {
                if let Some(id) = self.nav.reading() {
                    root = root.child(self.view_menu(id, w, cx).opacity(alpha).mt(-rise));
                }
            }
            Modal::Presets => {
                let compact = self.compact_hud(w);
                let mut menu = panel(t).w(px(if compact { 172. } else { 118. })).p(px(6.));
                if compact {
                    let mut strip = row().justify_center();
                    for (name, label, cmd) in [
                        ("width", "适配宽度|Ctrl+1", Cmd::Fit(true)),
                        ("fit", "适配整页|Ctrl+2", Cmd::Fit(false)),
                        ("actual", "实际大小|Ctrl+0", Cmd::Zoom(1.)),
                        ("seam", "切换无缝拼接", Cmd::Seam),
                        ("rotate", "顺时针旋转", Cmd::Rotate),
                    ] {
                        if self.supports(cmd, cx) {
                            strip = strip.child(self.button_in(
                                anim::IconId("presets", name, 0),
                                label,
                                cmd,
                                cmd == Cmd::Seam && app(cx).config.page_gap == 0.,
                                cx,
                            ));
                        }
                    }
                    menu = menu.child(strip).child(divider(t).my(px(5.)));
                }
                for z in [50, 75, 100, 125, 150, 200, 400, 800, 1600] {
                    menu = menu.child(
                        action(true, format!("{z}%"), Cmd::Zoom(z as f64 / 100.), false, cx)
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
                    let count = if self.field.value.trim() != s.query {
                        if self.field.value.trim().is_empty() {
                            String::new()
                        } else {
                            "回车搜索".into()
                        }
                    } else if s.pending {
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
                                    .child(self.button_in(
                                        anim::IconId("search", "up", 0),
                                        "上一个|Shift+Enter",
                                        Cmd::NextHit(true),
                                        false,
                                        cx,
                                    ))
                                    .child(self.button_in(
                                        anim::IconId("search", "down", 0),
                                        "下一个|Enter",
                                        Cmd::NextHit(false),
                                        false,
                                        cx,
                                    ))
                                    .child(self.button_in(
                                        anim::IconId("search", "close", 0),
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
        let message = app(cx)
            .notes
            .write_error
            .clone()
            .or_else(|| self.message.clone())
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

#[cfg(test)]
mod geometry {
    use super::*;
    #[test]
    fn sheets_fit_and_palette_top_is_independent_of_results() {
        for (w, h, width, height, top) in [
            (660., 470., 612., 422., 84.),
            (1160., 850., 620., 680., 110.5),
            (0., 12., 0., 0., 84.),
        ] {
            assert_eq!(
                settings_size(size(px(w), px(h))),
                size(px(width), px(height))
            );
            assert!((f32::from(palette_top(px(h))) - top).abs() < 0.001);
        }
    }
}
