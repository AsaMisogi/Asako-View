//! 组件只展示安装状态：Windows 商店扩展由系统决定可用性，不能凭文件后缀断言未安装。
use super::*;
use crate::components::State;

impl WorkspaceWindow {
    pub(super) fn components_page(&self, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let link = |label: &'static str, url: &'static str| {
            row()
                .id(url)
                .h(px(30.))
                .px_2()
                .rounded_md()
                .text_color(t.accent)
                .when(live, |r| {
                    r.cursor_pointer()
                        .hover(move |r| r.bg(t.soft))
                        .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                        .on_click(move |_, _, cx| cx.open_url(url))
                })
                .child(label)
        };
        let status = &app(cx).components;
        let mut book = section(t)
            .py_4()
            .gap_3()
            .child(self.ebook_choice(live, cx))
            .child(divider(t));
        let next = self
            .retry_books
            .first()
            .or_else(|| self.pending_reader(cx)?.read(cx).ok()?.retry_books.first());
        if let Some((path, _)) = next {
            book = book.child(
                div()
                    .bg(t.soft)
                    .rounded_md()
                    .px_3()
                    .py_2()
                    .text_color(t.accent)
                    .truncate()
                    .child(trf!("安装后继续打开：{}", filename(path))),
            );
        }
        book = book
            .child(
                row()
                    .gap_2()
                    .child(icon("book", 18.).text_color(t.accent))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("电子书排版器")),
                    )
                    .child(div().flex_1())
                    .child(caption(t, "Calibre · EPUB / MOBI / AZW3 / FB2")),
            )
            .child(caption(
                t,
                tr("在本机生成分页副本，不上传原书。普通 JPEG 漫画和已有副本无需安装。"),
            ));
        let mut controls = row().gap_2().flex_wrap();
        let primary = |label: &'static str| {
            row()
                .id("calibre-action")
                .h(px(32.))
                .px_3()
                .rounded_md()
                .bg(t.accent)
                .text_color(t.on_accent())
                .child(label)
        };
        match status {
            State::Available => {
                controls = controls.child(div().text_color(t.accent).child(tr("✓ 已就绪")));
                if next.is_some() {
                    controls = controls.child(primary(tr("继续打开")).when(live, |r| {
                        r.cursor_pointer()
                            .hover(|s| s.opacity(0.88))
                            .active(|s| s.opacity(0.68))
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.retry_books(config::EbookEngine::Calibre, w, cx)
                            }))
                    }));
                }
            }
            State::Installing => controls = controls.child(tr("正在下载并验证安装包，请稍候…")),
            State::Unknown => controls = controls.child(tr("正在检查…")),
            State::Failed(_) | State::Missing => {
                book = book.child(caption(
                    t,
                    tr("便携版 9.21.0 · 265 MB · 安装到当前用户目录，不改文件关联"),
                ));
                controls = controls.child(primary(tr("下载并安装")).when(live, |r| {
                    r.cursor_pointer()
                        .hover(|s| s.opacity(0.88))
                        .active(|s| s.opacity(0.68))
                        .on_click(|_, _, cx| components::start(cx))
                }));
            }
        }
        if next.is_some_and(|(path, _)| ebook::native::supports(path)) {
            controls = controls.child(
                primary(tr("使用原生引擎立即阅读"))
                    .id("native-read-now")
                    .bg(t.soft)
                    .text_color(t.accent)
                    .when(live, |r| {
                        r.cursor_pointer()
                            .hover(|s| s.bg(t.accent).text_color(t.on_accent()))
                            .active(|s| s.opacity(0.75))
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.retry_books(config::EbookEngine::Native, w, cx)
                            }))
                    }),
            );
        }
        if !matches!(status, State::Installing) {
            controls = controls.child(action(live, tr("重新检测"), Cmd::Components, false, cx));
        }
        book = book.child(controls.child(div().flex_1()).child(link(
            tr("官网下载"),
            "https://calibre-ebook.com/download_windows",
        )));
        if let State::Failed(message) = status {
            book = book.child(div().text_color(t.muted).child(message.clone()));
        }
        let mut codecs = section(t)
            .py_4()
            .gap_2()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr("Windows 图像扩展")),
            )
            .child(caption(t, tr("已内置 HEIC、HEIF、AVIF 和 JPEG XL 解码器。只有少数编码变体需要 Windows 扩展。")))
            .child(caption(
                t,
                tr("在 Microsoft Store 查看兼容性和价格。安装后回到图片，按 F5 重试。"),
            ));
        for (label, url) in [
            (
                "HEIF / HEIC",
                "https://apps.microsoft.com/detail/9pmmsr1cgpwg",
            ),
            (
                "HEVC · HEIC",
                "https://apps.microsoft.com/detail/9nmzlz57r3t7",
            ),
            (
                "AV1 · AVIF",
                "https://apps.microsoft.com/detail/9mvzqvxjbq9v",
            ),
            (
                "RAW · DNG / CR3 / NEF / ARW",
                "https://apps.microsoft.com/detail/9nctdw2w1bh8",
            ),
            (
                "JPEG XL · JXL",
                "https://apps.microsoft.com/search?query=JPEG%20XL",
            ),
            (
                "JPEG 2000 · JP2 / J2K",
                "https://apps.microsoft.com/search?query=JPEG%202000",
            ),
        ] {
            codecs = codecs.child(
                row()
                    .justify_between()
                    .child(label)
                    .child(link(tr("打开商店"), url)),
            );
        }
        col()
            .p(px(16.))
            .flex_none()
            .gap_3()
            .child(book)
            .child(presentation::components(cx))
            .child(codecs)
            .child(
                section(t)
                    .gap_2()
                    .py_3()
                    .child(
                        row()
                            .justify_between()
                            .child("Microsoft Office · .doc / .xls")
                            .child(link(
                                tr("获取 Office"),
                                "https://www.microsoft.com/microsoft-365/download-office",
                            )),
                    )
                    .child(caption(
                        t,
                        tr("仅旧格式需要本机 Office 转换器，也可先另存为 .docx 或 .xlsx。"),
                    )),
            )
    }
}
