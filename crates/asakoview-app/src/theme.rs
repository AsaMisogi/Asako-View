//! 昼夜家族、实际色板与控件通用样式。九个颜色槽与插件及主题交换文件共用语义顺序。
use super::*;
use anim::IconId;
use config::CustomTheme;
use gpui::{Rgba, Stateful, WindowAppearance};
pub use icons::{icon, logo};
#[cfg(windows)]
mod native_tip;

#[derive(Clone, Copy)]
pub struct Theme {
    /// 只在正文副本中有值；全局主题、插件和工作室从不携带阅读色。
    pub reading: Option<paper::ReadingPalette>,
    pub is_dark: bool,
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

/// WCAG 使用线性光，不是直接对 sRGB 字节加权。工作室与按钮共用这一个判据。
fn luminance(c: Rgba) -> f32 {
    let linear = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}
pub fn contrast(a: Rgba, b: Rgba) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}
pub fn on_color(c: Rgba) -> Rgba {
    // 黑白对比度相等的分界点：(L+0.05)^2 = 0.05 * 1.05。
    if luminance(c) > 0.17912878 {
        rgb(0)
    } else {
        rgb(0xffffff)
    }
}

/// 仅在原色不够清楚时才向有足够反差的端点收敛。逐次折半找最小改动量；
/// 每一步都用实际写入 SVG 和 GPUI 的 8 位色检查，避免临界值取整后跌破目标。
pub(crate) fn tint_until(from: Rgba, to: Rgba, against: Rgba, minimum: f32) -> Rgba {
    if contrast(from, against) >= minimum {
        return from;
    }
    let (mut low, mut high, mut best) = (0., 1., to);
    for _ in 0..8 {
        let weight = (low + high) * 0.5;
        let color = rgb(u32::from(mix(from, to, weight)) >> 8);
        if contrast(color, against) >= minimum {
            high = weight;
            best = color;
        } else {
            low = weight;
        }
    }
    best
}

/// 状态文字和图标保留原本的红、绿色相；遇到近似底色时达到正文可读性。
pub(crate) fn readable(fg: Rgba, bg: Rgba) -> Rgba {
    tint_until(fg, on_color(bg), bg, 4.5)
}

impl Theme {
    /// 放大阅览独享的色板副本。先保纸色，只有纯黑或纯白墨水也不达标时，
    /// 才把纸面推向另一端。中灰纸或纸墨同色的自定义主题也能得到足够反差。
    pub(crate) fn media_paper(mut self) -> Self {
        // 留一点余量给 SVG 光栅化和 GPU 的通道取整；判据针对实色而非抗锯齿边缘。
        const MIN: f32 = 13.25;
        let ink = on_color(self.surface);
        self.surface = tint_until(self.surface, on_color(ink), ink, MIN);
        self.ink = tint_until(self.ink, ink, self.surface, MIN);
        // Mermaid 还会把文字画在节点、分组、说明和边标签上，不能只校正卡片外框。
        for bg in [
            &mut self.canvas,
            &mut self.chrome,
            &mut self.elevated,
            &mut self.soft,
        ] {
            *bg = tint_until(*bg, self.surface, self.ink, MIN);
        }
        self.accent = readable(self.accent, self.surface);
        self.muted = readable(self.muted, self.surface);
        self
    }

    pub fn from_palette(palette: [u32; 9], is_dark: bool) -> Self {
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
        ] = palette.map(rgb);
        Self {
            is_dark,
            reading: None,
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
        }
    }
    pub fn palette(self) -> [u32; 9] {
        [
            self.canvas,
            self.chrome,
            self.surface,
            self.elevated,
            self.line,
            self.ink,
            self.muted,
            self.accent,
            self.soft,
        ]
        .map(|c| u32::from(c) >> 8)
    }
    pub fn on_accent(self) -> Rgba {
        on_color(self.accent)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Builtin,
    Custom,
    Plugin,
}
pub struct ThemeFamily {
    pub id: String,
    pub name: String,
    pub origin: Origin,
    pub light: [u32; 9],
    pub dark: [u32; 9],
    original_dark: bool,
    // 原面继续读写旧版家族键；另一面独立存储。解析热路径不拼接字符串。
    other_key: String,
}
impl ThemeFamily {
    fn new(
        id: &str,
        name: &str,
        origin: Origin,
        light: [u32; 9],
        dark: [u32; 9],
        original_dark: bool,
    ) -> Self {
        let other_key = format!("{}@{}", id, if original_dark { "light" } else { "dark" });
        Self {
            id: id.into(),
            name: name.into(),
            origin,
            light,
            dark,
            original_dark,
            other_key,
        }
    }
    pub fn custom(t: &CustomTheme) -> Self {
        Self::new(&t.id, &t.name, Origin::Custom, t.light, t.dark, false)
    }
    pub fn face(&self, dark: bool) -> Theme {
        Theme::from_palette(if dark { self.dark } else { self.light }, dark)
    }
    fn key(&self, dark: bool) -> &str {
        if dark == self.original_dark {
            &self.id
        } else {
            &self.other_key
        }
    }
}

pub fn themes() -> [ThemeFamily; 4] {
    // 画布、顶栏、纸面、浮层、边框、正文、次文、强调、高亮。次文也须能在画布上阅读。
    [
        ThemeFamily::new(
            "paper",
            tr("宣纸 Paper"),
            Origin::Builtin,
            [
                0xece9e2, 0xf4f2ec, 0xfaf9f5, 0xffffff, 0xd7d2c8, 0x20221f, 0x605e55, 0x285f78,
                0xe0edf2,
            ],
            [
                0x191b1b, 0x202323, 0x242827, 0x2d3230, 0x424945, 0xe8e7dd, 0xb2b5ac, 0x8cc9dc,
                0x293e45,
            ],
            false,
        ),
        ThemeFamily::new(
            "sepia",
            tr("护眼纸感 Sepia"),
            Origin::Builtin,
            [
                0xe7dec9, 0xefe8d7, 0xf7f2e6, 0xfcf9f0, 0xd9cbb0, 0x302419, 0x64553c, 0x84471e,
                0xeee1cd,
            ],
            [
                0x1e1914, 0x28211b, 0x30271f, 0x392e24, 0x564637, 0xf0e3c9, 0xbfae97, 0xeab47f,
                0x493322,
            ],
            false,
        ),
        ThemeFamily::new(
            "obsidian",
            tr("曜石 Obsidian"),
            Origin::Builtin,
            [
                0xe3e8ee, 0xebf0f5, 0xf5f8fc, 0xffffff, 0xcbd4de, 0x192430, 0x4d5e71, 0x1f5b87,
                0xdceaf6,
            ],
            [
                0x131417, 0x191b20, 0x1f2229, 0x272b34, 0x3a414c, 0xecebe6, 0xa1aab9, 0x78b9e0,
                0x213340,
            ],
            true,
        ),
        ThemeFamily::new(
            "midnight",
            tr("深夜 Midnight"),
            Origin::Builtin,
            [
                0xe9e8f0, 0xf1f1f7, 0xfafaff, 0xffffff, 0xd5d6e2, 0x191c2e, 0x565d75, 0x414fa0,
                0xe5e8fa,
            ],
            [
                0x030406, 0x0b0d12, 0x10131a, 0x191d27, 0x2a3040, 0xf0f1f8, 0x9ea5bb, 0x9bb9ff,
                0x202c47,
            ],
            true,
        ),
    ]
}

/// 预览属于发起它的设置实体；它不会出现在 AppConfig、后台写队列或导出的备份中。
pub struct ThemePreview {
    pub owner: gpui::EntityId,
    pub family: ThemeFamily,
    pub dark: bool,
}
pub struct ResolvedTheme<'a> {
    pub family: &'a ThemeFamily,
    pub is_dark: bool,
    pub palette: [u32; 9],
    pub syntax: [u32; 8],
    pub revision: u64,
}
impl<'a> ResolvedTheme<'a> {
    pub fn variant(&self) -> &'static str {
        if self.is_dark { "dark" } else { "light" }
    }
    pub fn syntax_key(&self) -> &'a str {
        self.family.key(self.is_dark)
    }
    pub fn colors(&self) -> Theme {
        Theme {
            syntax: self.syntax,
            ..Theme::from_palette(self.palette, self.is_dark)
        }
    }
}

impl AppState {
    /// 启动、备份恢复、插件重扫和工作室提交共用目录。旧命令只根据稳定 ID 查找，
    /// 不会因中途删除/加入一张卡片而把点击发给另一套主题。
    pub fn refresh_themes(&mut self) -> bool {
        let mods = &mut self.mods;
        mods.themes = themes().into();
        mods.themes.extend(mods.catalog.themes().map(|t| {
            ThemeFamily::new(
                &t.id,
                &t.name,
                Origin::Plugin,
                t.light,
                t.dark,
                t.original_dark,
            )
        }));
        mods.themes
            .extend(self.config.custom_themes.iter().map(ThemeFamily::custom));
        for t in &mods.themes {
            if !mods.theme_ids.contains(&t.id) {
                mods.theme_ids.push(t.id.clone());
            }
        }
        self.theme_revision += 1;
        migrate_plugin_faces(&mut self.config, &mods.themes)
    }
}

/// 异步发现前先保留未知 ID；只有能取得作者原面时才完成旧插件迁移。
/// 先处理独立覆盖，再处理母版，否则会把母版的迁移误当作工作区的决定。
fn migrate_plugin_faces(config: &mut AppConfig, list: &[ThemeFamily]) -> bool {
    let names: Vec<_> = config
        .workspaces
        .iter()
        .filter(|w| config.is_overridden(Some(&w.name), "dark_mode"))
        .map(|w| w.name.clone())
        .collect();
    let mut changed = false;
    for scope in names.iter().map(|n| Some(n.as_str())).chain([None]) {
        let p = config.prefs(scope);
        if p.dark_mode.is_none()
            && let Some(t) = list.iter().find(|t| t.id == p.theme_id)
        {
            config
                .set_leaf(scope, "dark_mode", t.original_dark)
                .expect("明暗偏好");
            changed = true;
        }
    }
    changed
}

/// 入口只动家族，不把跟随或手动面固化成工作区覆盖。旧恢复点仅供插件缺席时
/// 临时着色，绝不把它记录的历史开关写回；选择新家族后旧记录即过期。
pub fn choose_theme(config: &mut AppConfig, scope: Option<&str>, id: &str) -> anyhow::Result<()> {
    let p = config.prefs(scope);
    if p.theme_id != id && p.theme_before_mod.is_some() {
        config.set_leaf(scope, "theme_before_mod", Option::<(String, bool)>::None)?;
    }
    config.set_leaf(scope, "theme_id", id)
}

/// 外观胶囊与命令面板共用。切回跟随不抹掉手动偏好，也不切换家族。
pub fn choose_mode(
    config: &mut AppConfig,
    scope: Option<&str>,
    dark: Option<bool>,
) -> anyhow::Result<()> {
    if let Some(dark) = dark {
        config.set_leaf(scope, "dark_mode", dark)?;
    }
    config.set_leaf(scope, "follow_system_theme", dark.is_none())
}
pub fn mode_index(p: &WindowPrefs) -> usize {
    if p.follow_system_theme {
        0
    } else if p.dark_mode == Some(true) {
        2
    } else {
        1
    }
}
pub fn window_prefs<'a>(w: &Window, cx: &'a App) -> &'a WindowPrefs {
    let a = app(cx);
    a.config.prefs(a.routing.name(w))
}
/// Windows 的窗口外观快照可能错过休眠/托盘期间的广播；激活时直接查询平台。
/// 只在缓存改变时通知全局，包含以 SettingsHost 挂载的面板和扩展宿主。
pub fn sample_system_theme(cx: &mut App) {
    let now = cx.window_appearance();
    if app(cx).system_appearance != now {
        let a = state(cx);
        a.system_appearance = now;
        a.theme_revision += 1;
        cx.refresh_windows();
    }
}
pub fn observe_system_theme(w: &mut Window, cx: &mut Context<WorkspaceWindow>) {
    sample_system_theme(cx);
    cx.observe_window_appearance(w, |_, _, cx| sample_system_theme(cx))
        .detach();
}
pub fn active_theme<'a>(cx: &'a App, prefs: &WindowPrefs) -> ResolvedTheme<'a> {
    resolve_theme(app(cx), prefs)
}
pub(crate) fn resolve_theme<'a>(a: &'a AppState, p: &WindowPrefs) -> ResolvedTheme<'a> {
    let list = &a.mods.themes;
    let (family, is_dark) = if let Some(preview) = &a.theme_preview {
        (&preview.family, preview.dark)
    } else {
        let family = list
            .iter()
            .find(|t| t.id == p.theme_id)
            .or_else(|| {
                p.theme_before_mod.as_ref().and_then(|(id, _)| {
                    list.iter()
                        .find(|t| t.origin != Origin::Plugin && t.id == *id)
                })
            })
            .or_else(|| list.iter().find(|t| t.id == config::DEFAULT_THEME_ID))
            .unwrap_or(&list[0]);
        let dark = if p.follow_system_theme {
            matches!(
                a.system_appearance,
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            )
        } else {
            p.dark_mode.unwrap_or(family.original_dark)
        };
        (family, dark)
    };
    ResolvedTheme {
        family,
        is_dark,
        palette: if is_dark { family.dark } else { family.light },
        syntax: p
            .syntax_colors
            .get(family.key(is_dark))
            .copied()
            .unwrap_or_default(),
        revision: a.theme_revision,
    }
}
pub fn colors(cx: &App, prefs: &WindowPrefs) -> Theme {
    active_theme(cx, prefs).colors()
}
pub fn theme(cx: &Context<WorkspaceWindow>) -> Theme {
    colors(cx, prefs(cx))
}

#[cfg(test)]
mod tests;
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
    #[cfg(windows)]
    popup: Option<native_tip::Popup>,
}

impl Tip {
    pub(crate) fn above_child(_w: &Window) -> bool {
        #[cfg(windows)]
        {
            native_tip::owner(_w).is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// 目录、备注、插件标题和路径都是原文，竖线不表示快捷键。
    pub fn text(label: String) -> Self {
        Self {
            label,
            key: None,
            #[cfg(windows)]
            popup: None,
        }
    }

    pub fn shortcut(label: impl Into<String>, key: &'static str) -> Self {
        Self {
            key: Some(key),
            ..Self::text(label.into())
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
        let key = self.key.map(keymap::hint).filter(|k| !k.is_empty());
        #[cfg(windows)]
        if let Some(owner) = native_tip::owner(w) {
            // 光标进入 WebView 时父窗只收到 WM_MOUSELEAVE，最后一次 GPUI 坐标
            // 仍可能落在标签上。此时撤掉提示，不能等下一次父窗 MouseMove。
            if !w.is_window_hovered() || !w.is_window_active() {
                self.popup = None;
                return div();
            }
            if self
                .popup
                .as_ref()
                .is_none_or(|p| !p.matches(owner, w.scale_factor(), t, key.as_deref()))
            {
                self.popup =
                    native_tip::Popup::new(owner, w.scale_factor(), t, &self.label, key.as_deref());
            }
            if self.popup.is_some() {
                // GPUI 会先测量候选提示，然后才核对命中。只在实际绘制时显示通过
                // 核对的那个，避免快速掠过相邻按钮时闪出上一项。
                let view = cx.weak_entity();
                return div().child(gpui::canvas(
                    |_, _, _| (),
                    move |_, _, w, cx| {
                        let _ = view.read_with(cx, |tip, _| {
                            if let Some(popup) = &tip.popup {
                                popup.show(w.mouse_position(), w.scale_factor());
                            }
                        });
                    },
                ));
            }
        } else {
            self.popup = None;
        }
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
            .when_some(key, |r, key| {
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
        self.paint_glyph(
            id,
            n,
            pose,
            color,
            colors(cx, self.preferences(cx)).accent,
            cx,
        )
    }
    pub fn paint_glyph(
        &self,
        id: IconId,
        n: f32,
        pose: anim::Pose,
        color: Rgba,
        accent: Rgba,
        cx: &App,
    ) -> Div {
        let pen = if id.1 == "ink" {
            rgb(app(cx).config.brushes.annotation_colors[self.pen_style.slot])
        } else {
            color
        };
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
            .child(self.paint_glyph(id, 17., pose, color, t.accent, cx))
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
