//! 欢迎页本身也是文件投放目标。路径只用于打开，书名与阅读进度分成两列，窄窗不挤掉页码。
use super::*;
impl WorkspaceWindow {
    pub fn welcome(&self, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let c = &app(cx).config;
        let mut card = col()
            .w(px(490.))
            .py(px(20.))
            .child(
                row().justify_center().gap_3().child(logo(t, 44.)).child(
                    div()
                        .font_family("Georgia")
                        .text_size(px(39.))
                        .child("AsakoView"),
                ),
            )
            .child(
                row()
                    .justify_center()
                    .text_color(t.muted)
                    .mt(px(6.))
                    .mb(px(26.))
                    .child("本地阅读，专注于每一页"),
            )
            .child(
                col()
                    .id("drop")
                    .flex_none()
                    .h(px(134.))
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .bg(t.surface)
                    .border_dashed()
                    .border_1()
                    .border_color(t.muted)
                    .rounded(px(16.))
                    .cursor_pointer()
                    .hover(move |s| s.border_color(t.accent).bg(t.soft))
                    .active(move |s| s.bg(t.chrome))
                    .child(icon("open", 27.).text_color(t.accent))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(15.))
                            .child("打开 PDF 或拖入文件"),
                    )
                    .child(
                        row()
                            .gap_2()
                            .text_color(t.muted)
                            .text_size(px(12.))
                            .child("可同时打开多本书")
                            .child(mono().text_size(px(12.)).child("Ctrl+O")),
                    )
                    .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::Open, w, cx))),
            )
            .child(
                row().justify_center().mt_2().child(
                    row()
                        .id("open-separate")
                        .gap_2()
                        .rounded_md()
                        .px_3()
                        .h(px(32.))
                        .text_color(t.muted)
                        .cursor_pointer()
                        .hover(move |s| s.bg(t.surface).text_color(t.accent))
                        .child(icon("tear", 15.).text_color(t.accent))
                        .child("在新独立窗口打开…")
                        .child(mono().text_size(px(12.)).child("Ctrl+Shift+O"))
                        .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::OpenSeparate, w, cx))),
                ),
            );
        if c.show_recent_on_home && !c.recent_files.is_empty() {
            let mut recent = col().id("recent").max_h(px(200.)).overflow_y_scroll();
            for (i, path) in c.recent_files.iter().enumerate() {
                let b = c.bookmarks.iter().find(|b| b.path == *path);
                let path = path.clone();
                recent = recent.child(
                    row()
                        .id(("recent", i))
                        .h(px(39.))
                        .flex_none()
                        .px_3()
                        .gap_3()
                        .rounded_md()
                        .cursor_pointer()
                        .hover(move |d| d.bg(t.surface))
                        .active(move |d| d.bg(t.line))
                        .child(icon("book", 16.).text_color(t.accent))
                        .child(div().min_w_0().flex_1().truncate().child(filename(&path)))
                        .when_some(b, |r, b| {
                            r.child(mono().text_size(px(12.)).text_color(t.muted).child(format!(
                                "p.{}    {:.0}%",
                                b.page + 1,
                                b.zoom * 100.
                            )))
                        })
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.open_files(vec![path.clone()], false, w, cx)
                        })),
                );
            }
            card = card
                .child(
                    div()
                        .mt(px(25.))
                        .mb(px(6.))
                        .px_3()
                        .text_size(px(12.))
                        .text_color(t.muted)
                        .child("最近阅读"),
                )
                .child(recent);
        }
        div().flex_1().min_h_0().child(
            col()
                .id("welcome")
                .size_full()
                .overflow_y_scroll()
                .items_center()
                .child(div().flex_1())
                .child(card.flex_none())
                .child(div().flex_1()),
        )
    }
}
