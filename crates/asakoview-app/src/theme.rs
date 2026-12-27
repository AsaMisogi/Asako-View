//! 颜色顺序与 DESIGN_SYSTEM 表格逐行对齐。排版、图标线宽、提示和点击热区在这里统一。
use super::*;
use anim::IconId;
use gpui::{Rgba, Stateful, WindowAppearance};
pub use icons::{icon, logo};
#[derive(Clone, Copy)]
pub struct Theme {
    pub syntax: [u32; 8],
    pub canvas: Rgba,
    pub chrome: Rgba,
    pub surface: Rgba,
    pub elevated: Rgba,
    pub line: Rgba,
    pub ink: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub soft: Rgba,
}
pub struct Swatch {
    pub id: String,
    pub name: String,
    pub colors: Theme,
}
pub fn tokens(id: &str, name: &str, colors: [u32; 9]) -> Swatch {
    let [
        canvas,
        chrome,
        surface,
        elevated,
        line,
        ink,
        muted,
        accent,
        soft,
    ] = colors.map(rgb);
    Swatch {
        id: id.into(),
        name: name.into(),
        colors: Theme {
            syntax: [0; 8],
            canvas,
            chrome,
            surface,
            elevated,
            line,
            ink,
            muted,
            accent,
            soft,
        },
    }
}
pub fn themes() -> [Swatch; 4] {
    [
        tokens(
            "paper",
            tr("宣纸 Paper"),
            [
                0xece9e2, 0xf4f2ec, 0xfaf9f5, 0xffffff, 0xe2ddd2, 0x1e1d1a, 0x6a655d, 0x2b627a,
                0xe3eef3,
            ],
        ),
        tokens(
            "sepia",
            tr("护眼纸感 Sepia"),
            [
                0xe6dec8, 0xefe8d7, 0xf7f2e6, 0xfcf9f0, 0xd9cfb9, 0x2c241b, 0x6e614e, 0x8c5327,
                0xefe2d1,
            ],
        ),
        tokens(
            "obsidian",
            tr("曜石暗色"),
            [
                0x131417, 0x191b20, 0x1f2229, 0x262a33, 0x2b2f3a, 0xecebe6, 0x9298a6, 0x5b9ec2,
                0x213340,
            ],
        ),
        tokens(
            "midnight",
            tr("深夜 OLED Midnight"),
            [
                0x090a0c, 0x101115, 0x15171c, 0x1c1f26, 0x232731, 0xf0efea, 0x858b99, 0x6aaed4,
                0x1b2b36,
            ],
        ),
    ]
}
pub fn theme(cx: &Context<WorkspaceWindow>) -> Theme {
    colors(cx, prefs(cx))
}

/// 主题列表始终以内置配色开头。只有显式选择扩展主题时建立恢复点，
/// 之后若用户改用内置配色或主动跟随系统，以用户最后一次选择为准。
pub fn choose_theme(prefs: &mut WindowPrefs, id: &str, list: &[Swatch]) {
    let builtin = |name: &str| list.iter().take(4).any(|t| t.id == name);
    if builtin(id) {
        prefs.theme_before_mod = None;
    } else if builtin(&prefs.theme_id) {
        prefs.theme_before_mod = Some((prefs.theme_id.clone(), prefs.follow_system_theme));
    }
    prefs.follow_system_theme = false;
    prefs.theme_id = id.to_owned();
}

pub fn restore_missing_themes(config: &mut AppConfig, list: &[Swatch]) -> bool {
    let mut changed = false;
    // 先修复母版，未指定独立主题的变体会随之刷新，不能在回退时被固化。
    let names: Vec<_> = config
        .workspaces
        .iter()
        .filter(|g| config.is_overridden(Some(&g.name), "theme_id"))
        .map(|g| g.name.clone())
        .collect();
    for scope in std::iter::once(None).chain(names.iter().map(|s| Some(s.as_str()))) {
        let prefs = config.prefs(scope);
        if list.iter().any(|t| t.id == prefs.theme_id) {
            continue;
        }
        let (id, follow) = prefs
            .theme_before_mod
            .clone()
            .filter(|(id, _)| list.iter().take(4).any(|t| t.id == *id))
            .unwrap_or_else(|| ("paper".into(), false));
        let enable = follow && !prefs.follow_system_theme;
        config.set_leaf(scope, "theme_id", id).expect("内置主题");
        config
            .set_leaf(scope, "theme_before_mod", Option::<(String, bool)>::None)
            .expect("清理主题恢复点");
        if enable {
            config
                .set_leaf(scope, "follow_system_theme", true)
                .expect("恢复系统主题");
        }
        changed = true;
    }
    changed
}

#[test]
fn mod_theme_restores_the_original_choice_across_restarts() -> anyhow::Result<()> {
    let mut c = AppConfig::default();
    let mut list = Vec::from(themes());
    list.push(tokens("a", "A", [0; 9]));
    list.push(tokens("b", "B", [0; 9]));
    for system in [false, true] {
        choose_theme(&mut c, "midnight", &list);
        c.follow_system_theme = system;
        choose_theme(&mut c, "a", &list);
        choose_theme(&mut c, "b", &list);
        c = toml::from_str(&toml::to_string(&c)?)?;
        assert!(!restore_missing_themes(&mut c, &list));
        assert!(restore_missing_themes(&mut c, &themes()));
        assert_eq!(c.theme_id, "midnight");
        assert_eq!(c.follow_system_theme, system);
        assert!(c.theme_before_mod.is_none());
    }
    Ok(())
}
pub fn window_prefs<'a>(w: &Window, cx: &'a App) -> &'a WindowPrefs {
    let a = app(cx);
    a.config.prefs(a.routing.name(w))
}
/// Windows 已由 GPUI 监听 WM_SETTINGCHANGE。每个窗口用自己的初始外观启动，
/// 后续随系统通知更新，避免绘制每个图标时都去查询 Windows UISettings。
pub fn observe_system_theme(w: &mut Window, cx: &mut Context<WorkspaceWindow>) {
    state(cx).system_appearance = w.appearance();
    cx.observe_window_appearance(w, |_, w, cx| {
        state(cx).system_appearance = w.appearance();
        // 同一轮系统广播会送达各个窗口，只重绘跟随系统的窗口和设置页。
        if prefs(cx).follow_system_theme {
            cx.notify();
        }
    })
    .detach();
}

/// 始终解析到可用的具体主题：语法色、扩展上下文与预览都与当前画面一致。
/// 系统主题不占用扩展的 ID，也不与独立的 PDF 纸面反色开关联动。
pub fn active_theme<'a>(cx: &'a App, prefs: &WindowPrefs) -> &'a Swatch {
    resolve_theme(app(cx), prefs)
}
fn resolve_theme<'a>(a: &'a AppState, prefs: &WindowPrefs) -> &'a Swatch {
    let id = if prefs.follow_system_theme {
        match a.system_appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => "obsidian",
            WindowAppearance::Light | WindowAppearance::VibrantLight => "paper",
        }
    } else {
        &prefs.theme_id
    };
    let list = &a.mods.themes;
    list.iter().find(|t| t.id == id).unwrap_or(&list[0])
}
pub fn colors(cx: &App, prefs: &WindowPrefs) -> Theme {
    let swatch = active_theme(cx, prefs);
    let mut theme = swatch.colors;
    if let Some(palette) = prefs.syntax_colors.get(&swatch.id) {
        theme.syntax = *palette;
    }
    theme
}

#[test]
fn following_system_preserves_manual_theme_and_inversion() {
    use WindowAppearance::*;
    let mut a = AppState::new(true);
    a.mods.themes.push(tokens("user-theme", "测试", [0; 9]));
    a.config.theme_id = "user-theme".into();
    a.config.dark_invert = true;
    let mut pinned = WindowPrefs::workspace();
    pinned.theme_id = "midnight".into();
    pinned.follow_system_theme = false;
    for (appearance, expected) in [
        (Light, "paper"),
        (Dark, "obsidian"),
        (VibrantDark, "obsidian"),
        (VibrantLight, "paper"),
    ] {
        a.system_appearance = appearance;
        assert_eq!(resolve_theme(&a, &a.config).id, expected);
        assert_eq!(resolve_theme(&a, &pinned).id, "midnight");
    }
    a.config.follow_system_theme = false;
    assert_eq!(resolve_theme(&a, &a.config).id, "user-theme");
    assert!(a.config.dark_invert);
    a.mods.themes.pop();
    assert_eq!(resolve_theme(&a, &a.config).id, "paper");
}
pub fn row() -> Div {
    div().flex().items_center()
}
pub fn col() -> Div {
    div().flex().flex_col()
}
/// 界面字号使用 rem，正文保留按角色计算的逻辑像素；两者缩放互不叠乘。
pub fn ui_size(base: f32) -> gpui::Rems {
    gpui::rems(base / 16.)
}
pub fn mono_family(cx: &Context<WorkspaceWindow>) -> String {
    text_view::family(&prefs(cx).fonts.mono_font, "Consolas")
}
pub fn ui_family(cx: &Context<WorkspaceWindow>) -> String {
    text_view::family(&prefs(cx).fonts.ui_font, "Microsoft YaHei UI")
}
pub fn mono(cx: &Context<WorkspaceWindow>) -> Div {
    div().font_family(mono_family(cx)).text_size(ui_size(14.))
}
pub fn line(t: Theme) -> Div {
    div().flex_none().w(px(1.)).h(px(16.)).mx(px(6.)).bg(t.line)
}
pub fn panel(t: Theme) -> Div {
    sheet_panel(t, true)
}
pub fn sheet_panel(t: Theme, live: bool) -> Div {
    col()
        .bg(t.elevated)
        .border_1()
        .border_color(t.line)
        .rounded(px(13.))
        .shadow_lg()
        .when(live, |d| d.occlude())
}
pub fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let blend = |x: f32, y: f32| x + (y - x) * t;
    Rgba {
        r: blend(a.r, b.r),
        g: blend(a.g, b.g),
        b: blend(a.b, b.b),
        a: blend(a.a, b.a),
    }
}
pub struct Tip {
    label: String,
    key: Option<&'static str>,
}

impl Tip {
    /// 目录、备注、插件标题和路径都是原文，竖线不表示快捷键。
    pub fn text(label: String) -> Self {
        Self { label, key: None }
    }

    pub fn shortcut(label: impl Into<String>, key: &'static str) -> Self {
        Self {
            label: label.into(),
            key: Some(key),
        }
    }

    /// 仅静态按钮文案沿用「动作|快捷键」简写。
    pub fn action(hint: &'static str) -> Self {
        match hint.split_once('|') {
            Some((label, key)) => Self::shortcut(label, key),
            None => Self::text(hint.into()),
        }
    }
}

#[test]
fn only_actions_split_shortcuts() {
    let title = Tip::text("第一卷 | 第二章 | Ctrl+S".into());
    assert_eq!(title.label, "第一卷 | 第二章 | Ctrl+S");
    assert_eq!(title.key, None);
    let action = Tip::action("关闭标签页|Ctrl+W");
    assert_eq!(action.label, "关闭标签页");
    assert_eq!(action.key, Some("Ctrl+W"));
}

impl Render for Tip {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = window_prefs(w, cx);
        let t = colors(cx, c);
        row()
            .max_w(px(360.))
            .gap_2()
            .bg(t.ink)
            .text_color(t.surface)
            .rounded_md()
            .px_2()
            .py_1()
            .text_size(ui_size(12.))
            .font_family(text_view::family(&c.fonts.ui_font, "Microsoft YaHei UI"))
            .child(div().min_w_0().child(self.label.clone()))
            .when_some(self.key, |r, key| {
                r.child(
                    div()
                        .font_family(text_view::family(&c.fonts.mono_font, "Consolas"))
                        .flex_none()
                        .text_size(ui_size(12.))
                        .border_1()
                        .border_color(t.muted)
                        .px_1()
                        .rounded_sm()
                        .child(key),
                )
            })
    }
}
/// GPUI 命中与动效槽共享完整实例键，不能让两个区域的同名图标共用悬停状态。
fn button_id(id: IconId) -> gpui::SharedString {
    format!("icon-{}-{}-{}", id.0, id.1, id.2).into()
}
#[test]
fn instance_keys_include_region_glyph_and_index() {
    let id = button_id(IconId("hud", "rotate", 0));
    for other in [
        IconId("view", "rotate", 0),
        IconId("hud", "fit", 0),
        IconId("hud", "rotate", 1),
    ] {
        assert_ne!(id, button_id(other));
    }
}

impl WorkspaceWindow {
    /// 监听器只装在固定热区上，不让内部多个零件各自抢事件。
    pub fn icon_events(
        &self,
        button: Stateful<Div>,
        id: IconId,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        button
            .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                this.ui.icons.get_mut().hover(id, *inside);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.ui.icons.get_mut().press(id);
                    cx.notify();
                }),
            )
    }
    pub fn glyph(&self, id: IconId, n: f32, on: bool, color: Rgba, cx: &App) -> Div {
        let pose = self.ui.icons.borrow_mut().pose(id, on);
        self.paint_glyph(id, n, pose, color, colors(cx, self.preferences(cx)).accent)
    }
    pub fn paint_glyph(
        &self,
        id: IconId,
        n: f32,
        pose: anim::Pose,
        color: Rgba,
        accent: Rgba,
    ) -> Div {
        let pen = rgba(annotations::tint(self.pen_style.color, 255));
        icons::paint(id.1, n, pose, id.0 == "system", color, accent, pen)
    }
    pub fn button(
        &self,
        name: &'static str,
        hint: &'static str,
        cmd: Cmd,
        selected: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        self.button_in(IconId("toolbar", name, 0), hint, cmd, selected, cx)
    }
    pub fn button_in(
        &self,
        id: IconId,
        hint: &'static str,
        cmd: Cmd,
        selected: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let t = theme(cx);
        let name = id.1;
        let tool = matches!(cmd, Cmd::Hand(_) | Cmd::Pen) && name != "check";
        let mut pose = self.ui.icons.borrow_mut().pose(id, selected);
        if id == IconId("tab", "bars", 0) {
            pose.active = 1. - self.ui.bars_open.value();
        }
        let color = mix(t.ink, t.accent, pose.active.max(pose.hover));
        let button = row()
            .id(button_id(id))
            .flex_none()
            .justify_center()
            .w(px(30.))
            .h(px(28.))
            .rounded(px(8.))
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .when(!tool && pose.active > 0., |r| {
                r.bg(Rgba {
                    a: pose.active,
                    ..t.soft
                })
            })
            .hover(move |s| {
                s.bg(mix(t.chrome, t.soft, 0.55))
                    .border_color(mix(t.line, t.accent, 0.22))
            })
            .active(move |s| s.bg(t.line));
        self.icon_events(button, id, cx)
            .child(self.paint_glyph(id, 17., pose, color, t.accent))
            .role(gpui::Role::Button)
            .aria_label(hint)
            .when(id.0 != "selection", |d| {
                d.tooltip(move |_, cx| cx.new(|_| Tip::action(hint)).into())
            })
            .on_click(cx.listener(move |this, _, w, cx| {
                if matches!(name, "rotate" | "theme") {
                    this.ui.icons.get_mut().kick(id);
                }
                this.act(cmd, w, cx)
            }))
    }
}

pub fn theme_command(id: &str, cx: &App) -> Cmd {
    Cmd::Theme(
        app(cx)
            .mods
            .theme_ids
            .iter()
            .position(|key| key == id)
            .expect("已发布主题必须有稳定 ID"),
    )
}
