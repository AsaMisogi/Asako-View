//! 不依赖主题名称。先按纸面亮度选取色相，再向当前墨色收敛，
//! 让用户主题也保有自己的色温；词法状态由 asakoview-text 跨行维护。
use super::*;
use asakoview_text::{HighlightState, SyntaxLang, TokenKind};
use gpui::{Rgba, TextRun};
pub fn pigment(t: Theme, kind: TokenKind) -> Rgba {
    use TokenKind::*;
    let dark = t.surface.r * 0.213 + t.surface.g * 0.715 + t.surface.b * 0.072 < 0.48;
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
pub fn syntax(
    text: &str,
    lang: SyntaxLang,
    state: &mut HighlightState,
    font: &gpui::SharedString,
    t: Theme,
) -> Vec<TextRun> {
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
