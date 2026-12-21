//! 颜色顺序与 DESIGN_SYSTEM 表格逐行对齐。排版、图标线宽、提示和点击热区在这里统一。
use super::*;
use gpui::{Rgba, Stateful, Svg, svg};
#[derive(Clone, Copy)]
pub struct Theme {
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
            "Paper",
            [
                0xece9e2, 0xf4f2ec, 0xfaf9f5, 0xffffff, 0xe2ddd2, 0x1e1d1a, 0x6a655d, 0x2b627a,
                0xe3eef3,
            ],
        ),
        tokens(
            "sepia",
            "Sepia",
            [
                0xe6dec8, 0xefe8d7, 0xf7f2e6, 0xfcf9f0, 0xd9cfb9, 0x2c241b, 0x6e614e, 0x8c5327,
                0xefe2d1,
            ],
        ),
        tokens(
            "obsidian",
            "Obsidian",
            [
                0x131417, 0x191b20, 0x1f2229, 0x262a33, 0x2b2f3a, 0xecebe6, 0x9298a6, 0x5b9ec2,
                0x213340,
            ],
        ),
        tokens(
            "midnight",
            "Midnight",
            [
                0x090a0c, 0x101115, 0x15171c, 0x1c1f26, 0x232731, 0xf0efea, 0x858b99, 0x6aaed4,
                0x1b2b36,
            ],
        ),
    ]
}
pub fn theme(cx: &App) -> Theme {
    let id = &app(cx).config.theme_id;
    let list = &app(cx).mods.themes;
    list.iter().find(|t| &t.id == id).unwrap_or(&list[0]).colors
}
pub fn row() -> Div {
    div().flex().items_center()
}
pub fn col() -> Div {
    div().flex().flex_col()
}
pub fn mono() -> Div {
    div().font_family("Consolas").text_size(px(14.))
}
pub fn line(t: Theme) -> Div {
    div().flex_none().w(px(1.)).h(px(16.)).mx(px(6.)).bg(t.line)
}
pub fn panel(t: Theme) -> Div {
    col()
        .bg(t.elevated)
        .border_1()
        .border_color(t.line)
        .rounded(px(13.))
        .shadow_lg()
        .occlude()
}
/// GPUI 的 Svg 是单色蒙版。把品牌图形拆为四层等比矢量，不靠系统字体，
/// 不读外部文件，也不必为每种 DPI 准备一份图标位图。
pub fn logo(n: f32) -> Div {
    let layer = |d: &str, color| {
        let data = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256"><path d="{d}"/></svg>"#
        );
        svg()
            .data(data.as_bytes())
            .absolute()
            .inset_0()
            .size(px(n))
            .text_color(rgb(color))
    };
    div()
        .relative()
        .flex_none()
        .size(px(n))
        .rounded(px(n * 0.23))
        .bg(rgb(0x24536a))
        .child(layer("M42 60H164V217H60Q42 217 42 199Z", 0x628697))
        .child(layer(
            "M74 36H160L213 89V190Q213 207 196 207H74Q59 207 59 192V51Q59 36 74 36Z",
            0xfaf9f4,
        ))
        .child(layer("M160 36L213 89H171Q160 89 160 78Z", 0xb8d4e0))
        .child(layer("M87 36H115V96L101 84L87 96Z", 0xeeac40))
        .child(layer("M88 123H181V136H88ZM88 152H153V165H88Z", 0x48758a))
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
/// 同一 24 单位网格手绘单色图标，避免字符字体回退成彩色 emoji 或缺字方块。
pub fn icon(name: &str, n: f32) -> Svg {
    state_icon(name, n, false)
}
fn state_icon(name: &str, n: f32, on: bool) -> Svg {
    let d = match name {
        "home" => "M2 11L12 3L22 11M5 9V20H10V14H14V20H19V9",
        "delete" => "M3 6H21M9 6V3H15V6M6 6L7 21H17L18 6M10 10V17M14 10V17",
        "seam" if on => "M5 3H19V21H5ZM5 12H19",
        "selbar" if !on => {
            "M3 3L21 21M8 4H20Q22 4 22 6V10L21 12M15 13H4Q2 13 2 11V6L4 4M5 17V21M5 19H14"
        }
        "minimap" if !on => "M5 3H19Q21 3 21 5V19Q21 21 19 21H5Q3 21 3 19V5Q3 3 5 3ZM17 3V21",
        "night" if on => "M20.5 14A9 9 0 0 1 10 3.5A9 9 0 1 0 20.5 14Z",
        "minimap" => {
            "M5 3H19Q21 3 21 5V19Q21 21 19 21H5Q3 21 3 19V5Q3 3 5 3ZM14 3V21M17 7H18M17 11H18M17 15H18"
        }
        "selbar" => {
            "M4 3H20Q22 3 22 5V10Q22 12 20 12H4Q2 12 2 10V5Q2 3 4 3ZM6 7.5H7M11.5 7.5H12.5M17 7.5H18M5 16V21M19 16V21M5 18.5H19"
        }
        "side" => "M5 4H19Q21 4 21 6V18Q21 20 19 20H5Q3 20 3 18V6Q3 4 5 4ZM9 4V20",
        "open" => "M3 18V6Q3 4 5 4H10L13 7H19Q21 7 21 9M3 19L6 11H22L19 19Z",
        "select" => "M8 4Q12 4 12 7Q12 4 16 4M12 7V17Q12 20 8 20M12 17Q12 20 16 20M9 12H15",
        "hand" => {
            "M7 13V6a1.6 1.6 0 0 1 3.2 0V11V4a1.6 1.6 0 0 1 3.2 0V11V5a1.6 1.6 0 0 1 3.2 0V12V8a1.6 1.6 0 0 1 3.2 0V15Q19 22 13 22Q9 22 6 18L2 12Q3 9 7 13Z"
        }
        "highlight" => "M5 15L16 4L21 9L10 20ZM6 16L3 20H9M14 20H21",
        "strike" => {
            "M18 6Q16 3 12 3Q6 3 6 7Q6 9 10 11M15 13Q19 15 18 18Q17 21 12 21Q8 21 6 18M3 12H21"
        }
        "underline" => "M6 4V11a6 6 0 0 0 12 0V4M4 21H20",
        "ink" => "M4 17L17 4Q18 3 19 4L21 6L7 20L3 21ZM14 7L18 11M13 20H21",
        "note" => "M5 4H19Q21 4 21 6V16Q21 18 19 18H10L5 22V18Q3 18 3 16V6Q3 4 5 4ZM7 9H17M7 13H14",
        "search" => "M17 10a7 7 0 1 1-14 0a7 7 0 1 1 14 0ZM15 15L21 21",
        "theme" => "M21 12a9 9 0 1 1-18 0a9 9 0 1 1 18 0ZM12 3V21M15 5V19M18 7V17",
        "night" => "M20.5 14A9 9 0 0 1 10 3.5A9 9 0 1 0 20.5 14ZM17 3V9M14 6H20",
        "settings" => {
            "M9 4L10 2H14L15 4L17 5L19 5L21 8L20 11V13L21 16L19 19H17L15 20L14 22H10L9 20L7 19H5L3 16L4 13V11L3 8L5 5H7ZM15.5 12a3.5 3.5 0 1 1-7 0a3.5 3.5 0 1 1 7 0"
        }
        "focus" => "M4 9V4H9M15 4H20V9M4 15V20H9M15 20H20V15",
        "prev" => "M15 5L8 12L15 19",
        "next" => "M9 5L16 12L9 19",
        "up" => "M5 15L12 8L19 15",
        "down" => "M5 9L12 16L19 9",
        "minus" => "M5 12H19",
        "plus" => "M5 12H19M12 5V19",
        "width" => "M3 5V19M21 5V19M6 12H18M9 9L6 12L9 15M15 9L18 12L15 15",
        "fit" => "M6 3H18V21H6ZM12 7V17M9 10L12 7L15 10M9 14L12 17L15 14",
        "actual" => "M3 10L6 8V16M12 10V10.5M12 14V14.5M16 10L19 8V16",
        "seam" => "M5 3H19V10H5ZM5 14H19V21H5Z",
        "rotate" => "M20 11A8 8 0 1 0 18 18M20 5V11H14",
        "close" => "M5 5L19 19M19 5L5 19",
        "max" => "M4 4H20V20H4Z",
        "restore" => "M8 7V4H20V16H17M4 8H16V20H4Z",
        "tear" => "M20 13V20H4V4H11M12 12L21 3M15 3H21V9",
        "book" => "M12 6Q8 3 2 5V19Q8 17 12 20Q16 17 22 19V5Q16 3 12 6V20",
        "file" => "M5 3H14L19 8V21H5ZM14 3V8H19M9 12H15M9 16H13",
        "keys" => "M3 5H21V19H3ZM7 10H7.2M12 10H12.2M17 10H17.2M8 14H16",
        "check" => "M4 12L10 18L20 6",
        "save" => "M4 4H16L21 9V19Q21 21 19 21H5Q3 21 3 19V5Q3 4 4 4ZM8 4V10H16V4M8 21V14H16V21",
        "puzzle" => {
            "M4 5H9V4a3 3 0 0 1 6 0V5H20V10H19a3 3 0 0 0 0 6H20V21H14V20a2.5 2.5 0 0 0-5 0V21H4V15H5a2.5 2.5 0 0 0 0-5H4Z"
        }
        "refresh" => {
            "M4 10A8.5 8.5 0 0 1 19 7L21 10M21 5V10H16M20 14A8.5 8.5 0 0 1 5 17L3 14M3 19V14H8"
        }
        "copy" => "M9 9H20V21H9ZM5 16H4V3H15V5",
        _ => unreachable!("未注册的图标 {name}"),
    };
    // 局部填充只改变固定路径的 alpha，图集仅缓存两种形态；不逐帧生成新 SVG。
    let (fill, alpha) = match (name, on) {
        ("home", true) => ("M2 11L12 3L22 11Z", 1.),
        ("side", true) => ("M3 4H9V20H3Z", 0.88),
        ("minimap", true) => ("M14 3H21V21H14Z", 0.48),
        ("selbar", true) => ("M3 4H21V12H3ZM10 12H14L12 15Z", 0.46),
        ("night", true) => (
            "M20.5 14A9 9 0 0 1 10 3.5A9 9 0 1 0 20.5 14ZM17 1L18.4 5L22 6L18.4 7L17 11L15.6 7L12 6L15.6 5Z",
            0.9,
        ),
        ("seam", true) => ("M5 10H19V14H5Z", 0.4),
        ("select", true) => ("M6 6H18V18H6Z", 0.24),
        ("hand", true) => (d, 0.28),
        ("ink", true) => ("M4 17L17 4L21 6L7 20L3 21Z", 0.38),
        _ => ("", 0.),
    };
    let stroke = if on && matches!(name, "select" | "hand" | "ink") {
        2.15
    } else {
        1.75
    };
    let data = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path d="{fill}" opacity="{alpha}"/><path d="{d}" fill="none" stroke="black" stroke-width="{stroke}" stroke-linejoin="round" stroke-linecap="round"/></svg>"#
    );
    svg().data(data.as_bytes()).size(px(n)).flex_none()
}
pub struct Tip(pub String);
impl Render for Tip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let (name, key) = self.0.split_once('|').unwrap_or((&self.0, ""));
        row()
            .gap_2()
            .bg(t.ink)
            .text_color(t.surface)
            .rounded_md()
            .px_2()
            .py_1()
            .text_size(px(12.))
            .font_family("Microsoft YaHei UI")
            .child(name.to_owned())
            .when(!key.is_empty(), |r| {
                r.child(
                    mono()
                        .text_size(px(12.))
                        .border_1()
                        .border_color(t.muted)
                        .px_1()
                        .rounded_sm()
                        .child(key.to_owned()),
                )
            })
    }
}
impl WorkspaceWindow {
    pub fn button(
        &self,
        name: &'static str,
        hint: &'static str,
        cmd: Cmd,
        selected: bool,
        cx: &Context<WorkspaceWindow>,
    ) -> Stateful<Div> {
        let t = theme(cx);
        let tool = matches!(cmd, Cmd::Hand(_) | Cmd::Pen) && name != "check";
        let hover = if self.ui.hot == Some((name, cmd)) {
            self.ui.hover.value()
        } else {
            0.
        };
        let pop = if selected && tool {
            anim::ease_out_back(self.ui.tool_pop.value())
        } else {
            1.
        };
        // 只变换已光栅化的图标，不改变按钮布局或热区。
        let scale = 1. + 0.055 * hover + 0.14 * (pop - 1.);
        let pose = gpui::Transformation::scale(size(scale, scale))
            .with_translation(point(px(0.), px((1. - pop) * 2. - hover * 0.7)));
        let color = if selected {
            t.accent
        } else {
            mix(t.ink, t.accent, hover)
        };
        row()
            .id(name)
            .flex_none()
            .justify_center()
            .w(px(30.))
            .h(px(28.))
            .rounded(px(8.))
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .when(selected && !tool, |r| r.bg(t.soft))
            .hover(move |s| {
                s.bg(mix(t.chrome, t.soft, 0.55))
                    .border_color(mix(t.line, t.accent, 0.22))
            })
            .active(move |s| s.bg(t.line).pt(px(3.)))
            .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                this.ui.hover(name, cmd, *inside);
                cx.notify();
            }))
            .child(
                state_icon(name, 17., selected)
                    .text_color(color)
                    .with_transformation(pose),
            )
            .tooltip(move |_, cx| cx.new(|_| Tip(hint.into())).into())
            .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)))
    }
}
