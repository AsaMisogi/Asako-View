//! 关于页只加载随程序打包的原始赞赏码。更新状态跨窗口共享，上传、下载均不由渲染触发。
use super::*;
use asakoview_core::config::UpdateSource;
use asakoview_update::DownloadChoice;
use updates::{Action::*, FullPackage, Plans};
fn mb(n: u64) -> String {
    if (1..50_000).contains(&n) {
        "<0.1 MB".to_owned()
    } else {
        format!("{:.1} MB", n as f64 / 1_000_000.)
    }
}
impl WorkspaceWindow {
    pub(super) fn about_page(&self, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let u = &app(cx).updates;
        let config = &app(cx).config;
        let mut options = row()
            .flex_wrap()
            .p(px(3.))
            .gap_1()
            .bg(t.chrome)
            .rounded_md();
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
                .flex_none()
                .when(selected, |b| b.bg(t.elevated).shadow_sm()),
            );
        }
        let button = |s: &str, op, primary| {
            let enabled = live
                && (!u.busy()
                    || op == Cancel && u.transfer.as_ref().is_some_and(|t| !t.cancelled()));
            action(enabled, s, Cmd::Update(op), primary, cx)
                .flex_none()
                .px_3()
                .h(px(32.))
                .when(primary, |b| b.font_weight(FontWeight::SEMIBOLD))
                .when(live && !enabled, |b| b.opacity(0.55))
        };
        let mut block = section(t)
            .py_3()
            .gap_2()
            .child(
                row()
                    .min_h(px(34.))
                    .flex_wrap()
                    .gap_2()
                    .child(icon("refresh", 16.).text_color(t.accent))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("软件更新")),
                    )
                    .child(
                        row()
                            .id("releases")
                            .flex_none()
                            .text_color(t.accent)
                            .text_size(ui_size(12.))
                            .px_2()
                            .h(px(30.))
                            .rounded(px(6.))
                            .child(tr("发行记录"))
                            .when(live, |r| {
                                r.cursor_pointer()
                                    .hover(move |s| s.underline().bg(t.soft))
                                    .active(move |s| s.text_color(t.ink).bg(t.line))
                                    .on_click(|_, _, cx| cx.open_url(asakoview_update::RELEASES))
                            }),
                    )
                    .child(div().flex_1())
                    .child(
                        row()
                            .gap_2()
                            .flex_none()
                            .text_color(t.muted)
                            .text_size(ui_size(12.))
                            .child(tr("启动时检查更新"))
                            .child(self.switch(
                                live,
                                Cmd::Update(AutoCheck),
                                config.check_updates,
                                cx,
                            )),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap_1()
                    .justify_between()
                    .child(tr("下载源"))
                    .child(options),
            )
            .when(!asakoview_update::SIGNED, |b| {
                b.child(caption(
                    t,
                    tr("开发版通过 GitHub 核对公开发行包，下载后不会覆盖开发目录。"),
                ))
            })
            .when(
                asakoview_update::SIGNED && config.update_source == UpdateSource::Auto,
                |b| {
                    b.child(caption(
                        t,
                        tr("国内优先使用 gh-proxy.org，失败时切换到 GitHub。安装前会验证签名。"),
                    ))
                },
            )
            .child(divider(t));
        // 大字号或长译文优先整颗按钮换行，不把操作挤到可视区域之外。
        let mut controls = row().flex_wrap().gap_2().min_h(px(34.));
        if let Some(o) = &u.offer {
            block = block.child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .text_color(t.accent)
                    .child(trf!("可更新至 v{}", o.version))
                    .when(u.ready.is_some(), |r| {
                        r.child(caption(t, tr("已下载并校验")))
                    }),
            );
        }
        if let Some(d) = &u.ready {
            if let Some(hint) = d.manual_hint() {
                block = block.child(caption(t, hint));
            }
            if let Some(file) = &d.artifact {
                // 只展示底座确认过的交付文件。长路径悬停可查看全名，点击定位另做复核。
                let path = file.display().to_string();
                block = block.child(
                    div()
                        .id("update-artifact")
                        .text_color(t.muted)
                        .text_size(ui_size(12.))
                        .truncate()
                        .text_ellipsis_start()
                        .child(path.clone())
                        .when(live, |v| {
                            v.tooltip(move |_, cx| cx.new(|_| Tip::text(path.clone())).into())
                        }),
                );
            }
            let restart = d.restart_label();
            if let Some(label) = restart {
                controls = controls.child(button(label, Restart, true));
            }
            if let Some(label) = d.reveal_label() {
                controls = controls.child(button(label, Reveal, restart.is_none()));
            }
            controls = controls
                .child(button(tr("重新下载"), Redownload, false))
                .child(button(tr("丢弃"), Discard, false));
        } else if let Some(transfer) = &u.transfer {
            let (got, total) = (transfer.got, transfer.total);
            let progress = if total == 0 {
                1.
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
            if got == total && !transfer.cancelled() {
                block = block.child(caption(t, tr("正在校验并准备更新文件…")));
            }
        } else if let Some(o) = &u.offer {
            let plans = Plans::for_offer(o);
            if let Some(n) = plans.incremental {
                controls = controls.child(button(
                    &trf!("增量更新 · {}", mb(n)),
                    Download(DownloadChoice::Recommended),
                    true,
                ));
            }
            let size = mb(plans.full_bytes);
            let label = match plans.full {
                FullPackage::Setup => trf!("完整安装包 · {}", size),
                FullPackage::Portable => trf!("完整便携包 · {}", size),
                FullPackage::Manual => {
                    block = block.child(caption(t, updates::manual_hint(o.kind)));
                    trf!("下载便携 ZIP · {}", size)
                }
            };
            controls = controls
                .child(button(
                    &label,
                    Download(DownloadChoice::Full),
                    plans.incremental.is_none(),
                ))
                .child(button(tr("重新检查"), Check, false));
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
            // 直接引用离线文本，保证 Release LTO 不会移除引擎和字体的声明。
            .child(section(t).py_3().gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(tr("开源许可")))
                .child(div().id("markdown-licenses").max_h(px(168.)).overflow_y_scroll()
                    .text_size(ui_size(12.)).text_color(t.muted)
                    .child(asakoview_text::render_svg::LICENSES)))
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
