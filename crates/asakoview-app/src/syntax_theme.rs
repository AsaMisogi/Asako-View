//! 不依赖主题名称。先按实际昼夜面选取色相，再向当前墨色收敛，
//! 让用户主题也保有自己的色温；词法状态由 asakoview-text 跨行维护。
use super::*;
use asakoview_text::{HighlightState, SyntaxLang, TokenKind};
use gpui::{Rgba, TextRun};
pub fn pigment(t: Theme, kind: TokenKind) -> Rgba {
    use TokenKind::*;
    let slot = match kind {
        Keyword | Markup => 0,
        String | Code => 1,
        Comment => 2,
        Key | Function | Heading | Tag => 3,
        Number | Constant => 4,
        Type | Link => 5,
        Operator | Punctuation => 6,
        Plain => 7,
    };
    if let Some(value) = t.syntax[slot].checked_sub(1) {
        return rgb(value & 0xffffff);
    }
    let dark = t.is_dark;
    let (a, b) = match kind {
        Keyword | Markup => (0x91416d, 0xf2a8ca),
        String | Code => (0x38704e, 0x99d4a9),
        Comment => return t.muted,
        Key | Function | Heading | Tag => (0x175f95, 0x8acbff),
        Number | Constant => (0x995323, 0xf2bc7d),
        Type | Link => (0x007471, 0x80dccc),
        Operator | Punctuation => return mix(t.muted, t.ink, 0.5),
        Plain => return t.ink,
    };
    mix(rgb(if dark { b } else { a }), t.ink, 0.14)
}
pub fn run(family: &gpui::SharedString, len: usize, color: Rgba) -> TextRun {
    TextRun {
        len,
        font: gpui::font(family.clone()),
        color: color.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}
/// Markdown 源码仍然逐字显示。语义色先走主题/用户词法槽，再以实际纸色
/// （包括焦点行底纹）检查对比度。只改字重与墨色，不插入字形、背景盒或额外行高。
pub(crate) fn markdown_source(
    text: &str,
    state: &mut HighlightState,
    font: &gpui::SharedString,
    t: Theme,
    bg: Rgba,
) -> Vec<TextRun> {
    use TokenKind::*;
    if text.len() > 32768 {
        return vec![run(font, text.len(), theme::readable(t.ink, bg))];
    }
    let mut runs = vec![];
    for token in state.line(SyntaxLang::Markdown, text) {
        let color = match token.kind {
            Markup => t.muted,
            Heading => mix(pigment(t, Heading), t.accent, 0.54),
            Link => mix(pigment(t, Link), t.accent, 0.32),
            k => pigment(t, k),
        };
        let mut r = run(font, token.range.len(), theme::readable(color, bg));
        if token.kind == Heading {
            r.font.weight = FontWeight::BOLD;
        } else if token.kind == Link {
            r.font.weight = FontWeight::MEDIUM;
        }
        runs.push(r);
    }
    runs
}

pub fn syntax(
    text: &str,
    lang: SyntaxLang,
    state: &mut HighlightState,
    font: &gpui::SharedString,
    t: Theme,
) -> Vec<TextRun> {
    // 超长行仍然保留全文、选择和编辑；不为数十万个标点分别分配 TextRun。
    if text.len() > 32768 {
        return vec![run(font, text.len(), t.ink)];
    }
    let mut runs = vec![];
    let mut end = 0;
    for token in state.line(lang, text) {
        if token.range.start > end {
            runs.push(run(font, token.range.start - end, t.ink));
        }
        let mut r = run(font, token.range.len(), pigment(t, token.kind));
        if matches!(token.kind, TokenKind::Heading | TokenKind::Keyword) {
            r.font.weight = FontWeight::SEMIBOLD;
        }
        runs.push(r);
        end = token.range.end;
    }
    if end < text.len() {
        runs.push(run(font, text.len() - end, t.ink));
    }
    runs
}

const LANGUAGES: [SyntaxLang; 16] = {
    use SyntaxLang::*;
    [
        Plain, Markdown, Json, Python, Js, Ts, Rust, C, Java, Go, Html, Css, Sql, Shell, Toml, Yaml,
    ]
};
pub fn label(lang: SyntaxLang) -> &'static str {
    use SyntaxLang::*;
    match lang {
        Plain => tr("纯文本"),
        Markdown => "Markdown",
        Json => "JSON",
        Python => "Python",
        Js => "JavaScript",
        Ts => "TypeScript",
        Rust => "Rust",
        C => "C / C++ / C#",
        Java => "Java",
        Go => "Go",
        Html => "HTML / XML",
        Css => "CSS",
        Sql => "SQL",
        Shell => "Shell",
        Toml => "TOML",
        Yaml => "YAML",
    }
}

fn hex(c: Rgba) -> String {
    let byte = |v: f32| (v * 255.).round() as u8;
    format!("#{:02X}{:02X}{:02X}", byte(c.r), byte(c.g), byte(c.b))
}

impl WorkspaceWindow {
    pub fn apply_syntax_color(&mut self, cx: &mut Context<Self>) {
        let Modal::Syntax(Some(slot)) = self.modal else {
            return;
        };
        let input = self.field.value.trim();
        let value = input.strip_prefix('#').unwrap_or(input);
        let Some(rgb) = u32::from_str_radix(value, 16)
            .ok()
            .filter(|_| value.len() == 6 && value.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            self.notify(tr("请输入六位色值，例如 #38704E"), cx);
            return;
        };
        let id = active_theme(cx, prefs(cx)).syntax_key().to_owned();
        set_pref_leaf(cx, &format!("syntax_colors.{id}.{slot}"), rgb + 1);
        self.modal = Modal::Syntax(None);
        app(cx).save();
        cx.refresh_windows();
    }

    pub fn syntax_menu(&self, editing: Option<usize>, w: &Window, cx: &Context<Self>) -> Div {
        let Some((id, session)) = self
            .nav
            .reading()
            .and_then(|i| tab(cx, i).text().map(|s| (i, s)))
        else {
            return div();
        };
        let t = theme(cx);
        let selected = session.file.borrow().manual_lang;
        let width =
            px(486. * prefs(cx).ui_font_scale.max(1.)).min(w.viewport_size().width - px(20.));
        let top = px(self.header(cx) + 5.);
        let mut languages = row().flex_wrap().gap_1();
        for lang in std::iter::once(None).chain(LANGUAGES.map(Some)) {
            let name = lang.map_or(tr("自动识别"), label);
            languages = languages.child(
                row()
                    .id(name)
                    .h(px(28.))
                    .px_2()
                    .rounded_md()
                    .cursor_pointer()
                    .when(selected == lang, |s| {
                        s.bg(t.soft)
                            .text_color(t.accent)
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .hover(move |s| s.bg(t.chrome))
                    .child(name)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let file = tab(cx, id).text().unwrap().file.clone();
                        {
                            let mut f = file.borrow_mut();
                            f.manual_lang = lang;
                            f.lang = lang.unwrap_or_else(|| {
                                SyntaxLang::detect(
                                    f.path.as_deref().unwrap_or(Path::new(&f.title())),
                                    f.buf.text(),
                                )
                            });
                        }
                        this.modal = Modal::None;
                        text_editor::rebuild(&file, cx);
                        text_editor::notify_file(&file, cx);
                    })),
            );
        }
        let mut colors = col().gap_1();
        use TokenKind::*;
        for (slot, (token, name)) in [
            (Keyword, tr("关键字")),
            (String, tr("字符串")),
            (Comment, tr("注释")),
            (Function, tr("函数与键")),
            (Number, tr("数字与常量")),
            (Type, tr("类型与链接")),
            (Operator, tr("运算符")),
            (Plain, tr("普通标识符")),
        ]
        .into_iter()
        .enumerate()
        {
            let c = pigment(t, token);
            let value = hex(c);
            let mut line = row()
                .h(px(30.))
                .gap_2()
                .px_2()
                .rounded_md()
                .child(
                    div()
                        .size(px(14.))
                        .rounded(px(4.))
                        .bg(c)
                        .border_1()
                        .border_color(t.line),
                )
                .child(div().flex_1().child(name));
            if editing == Some(slot) {
                line = line
                    .bg(t.soft)
                    .child(row().w(px(110.)).child(self.editor("#RRGGBB", cx)))
                    .child(
                        row()
                            .id("save-syntax-color")
                            .cursor_pointer()
                            .text_color(t.accent)
                            .child(tr("应用"))
                            .on_click(cx.listener(|this, _, _, cx| this.apply_syntax_color(cx))),
                    );
                colors = colors.child(line);
            } else {
                colors = colors.child(
                    line.id(("color", slot))
                        .cursor_pointer()
                        .hover(move |s| s.bg(t.chrome))
                        .child(mono(cx).text_color(t.muted).child(value.clone()))
                        .child(icon("ink", 14.))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.field.set(&value);
                            this.modal = Modal::Syntax(Some(slot));
                            w.focus(&this.focus, cx);
                            cx.notify();
                        })),
                );
            }
        }
        panel(t)
            .absolute()
            .top(top)
            .left(px(10.))
            .w(width)
            .occlude()
            .child(
                col()
                    .id("syntax-content")
                    .p_3()
                    .gap_2()
                    .text_size(ui_size(13.))
                    .max_h((w.viewport_size().height - top - px(12.)).max(px(60.)))
                    .overflow_y_scroll()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("代码语言与配色")),
                    )
                    .child(languages)
                    .child(div().h(px(1.)).bg(t.line))
                    .child(
                        row().justify_between().child(tr("当前主题")).child(
                            row()
                                .id("reset-syntax")
                                .cursor_pointer()
                                .text_color(t.accent)
                                .child(tr("恢复默认配色"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let id = active_theme(cx, prefs(cx)).syntax_key().to_owned();
                                    let entity = cx.entity_id();
                                    let a = state(cx);
                                    if let Some(name) = a.routing.scope(entity) {
                                        if let Err(e) = a.config.revert_section(
                                            Some(name),
                                            &format!("syntax_colors.{id}"),
                                        ) {
                                            this.notify(e.to_string(), cx);
                                        }
                                    } else {
                                        set_pref_leaf(
                                            cx,
                                            &format!("syntax_colors.{id}.*"),
                                            Vec::<u32>::new(),
                                        );
                                    }
                                    this.modal = Modal::Syntax(None);
                                    app(cx).save();
                                    cx.refresh_windows();
                                })),
                        ),
                    )
                    .child(colors),
            )
    }
}
