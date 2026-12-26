//! 关于页只加载随程序打包的原始赞赏码。更新状态跨窗口共享，上传、下载均不由渲染触发。
use super::*;
use asakoview_core::config::UpdateSource;
use updates::Action::*;
fn mb(n: u64) -> String {
    format!("{:.1} MB", n as f64 / 1_000_000.)
}
impl WorkspaceWindow {
    pub(super) fn about_page(&self, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let u = &app(cx).updates;
        let config = &app(cx).config;
        let mut options = row().p(px(3.)).gap_1().bg(t.chrome).rounded_md();
        for (source, label) in [
            (UpdateSource::Auto, tr("国内优先")),
            (UpdateSource::Mirror, tr("仅国内镜像")),
            (UpdateSource::GitHub, tr("仅 GitHub")),
        ] {
            let selected = config.update_source == source;
            options = options.child(
                action(
                    live && !u.busy(),
                    label,
                    Cmd::Update(Source(source)),
                    selected,
                    cx,
                )
                .when(selected, |b| b.bg(t.elevated).shadow_sm()),
            );
        }
        let button = |s: &str, op, primary| {
            action(live && !u.restarting, s, Cmd::Update(op), primary, cx)
                .px_3()
                .h(px(32.))
                .when(primary, |b| b.font_weight(FontWeight::SEMIBOLD))
        };
        let mut block = section(t)
            .py_3()
            .gap_2()
            .child(
                row()
                    .h(px(34.))
                    .gap_2()
                    .child(icon("refresh", 16.).text_color(t.accent))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("软件更新")),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_color(t.muted)
                            .text_size(ui_size(12.))
                            .child(tr("启动时检查更新")),
                    )
                    .child(self.switch(live, Cmd::Update(AutoCheck), config.check_updates, cx)),
            )
            .child(row().justify_between().child(tr("下载源")).child(options))
            .child(caption(
                t,
                if asakoview_update::SIGNED {
                    tr("国内优先使用 gh-proxy.org，失败时切换到 GitHub。安装前会验证签名。")
                } else {
                    tr("开发版通过 GitHub 核对公开发行包，下载后不会覆盖开发目录。")
                },
            ))
            .child(divider(t));
        let mut controls = row().gap_2().min_h(px(34.));
        if let Some(r) = &u.ready {
            controls = controls
                .child(div().flex_1().child(tr("已下载并校验")))
                .child(button(tr("打开目录"), Open, !r.can_install));
            if r.can_install {
                controls = controls.child(button(tr("重启安装"), Restart, true));
            }
        } else if let Some((got, total)) = u.transfer {
            let progress = if total == 0 {
                0.
            } else {
                (got as f32 / total as f32).clamp(0., 1.)
            };
            controls = controls
                .child(
                    col()
                        .flex_1()
                        .gap_1()
                        .child(mono(cx).child(format!(
                            "{} / {}   {:.0}%",
                            mb(got),
                            mb(total),
                            progress * 100.
                        )))
                        .child(
                            div().h(px(4.)).rounded_full().bg(t.line).child(
                                div()
                                    .h_full()
                                    .w(gpui::relative(progress))
                                    .rounded_full()
                                    .bg(t.accent),
                            ),
                        ),
                )
                .child(button(tr("取消"), Cancel, false));
        } else if let Some(o) = &u.offer {
            block = block.child(
                div()
                    .text_color(t.accent)
                    .child(trf!("可更新至 v{}", o.version)),
            );
            if let Some(n) = o.patch_size {
                controls =
                    controls.child(button(&trf!("增量更新 · {}", mb(n)), Download(false), true));
            }
            controls = controls.child(button(
                &trf!("完整包 · {}", mb(o.full_size)),
                Download(true),
                o.patch_size.is_none(),
            ));
        } else {
            controls = controls.child(div().flex_1().text_color(t.muted).child(if u.checking {
                tr("正在检查…")
            } else {
                tr("仅在确认后下载")
            }));
            if !u.checking {
                controls = controls.child(button(tr("检查更新"), Check, true));
            }
        }
        if !u.busy() && u.ready.is_none() {
            controls = controls.child(
                row()
                    .id("releases")
                    .cursor_pointer()
                    .text_color(t.accent)
                    .px_2()
                    .h(px(32.))
                    .child(tr("发行记录"))
                    .when(live, |r| {
                        r.on_click(|_, _, cx| cx.open_url(asakoview_update::RELEASES))
                    }),
            );
        }
        block = block.child(controls);
        if let Some(note) = u.note() {
            block = block.child(
                div()
                    .text_size(ui_size(12.))
                    .text_color(t.muted)
                    .child(note),
            );
        }
        col().p(px(16.)).flex_none().gap_3()
            .child(section(t).py_4().gap_3().child(welcome::signature(live,true,cx))
                .child(caption(t,tr("本地阅读与编辑工具 · 图片、PDF、电子书、Markdown 和 Office 文档")))
                .child(caption(t,"Rust  ·  GPUI  ·  PDFium     /     Windows x64")))
            .child(block)
            .child(section(t).py_3().child(row().gap_4()
                .child(col().flex_1().min_w_0().gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_size(ui_size(15.)).child(tr("支持朝禊 ASOGI")))
                    .child(caption(t,tr("如果 AsakoView 让你的阅读更轻松，欢迎用微信扫一扫，支持后续开发。")))
                    .child(div().text_color(t.muted).text_size(ui_size(12.)).child(tr("微信赞赏  ·  自愿支持"))))
                .child(div().flex_none().p(px(6.)).bg(rgb(0xffffff)).rounded(px(12.))
                    .child(gpui::img("wechat-appreciation.png").w(px(185.)).h(px(169.))
                        .object_fit(gpui::ObjectFit::Contain)))))
    }
}
