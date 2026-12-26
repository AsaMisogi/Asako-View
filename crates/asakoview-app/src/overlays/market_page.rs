//! 市场与本地管理共用插件页。输入只过滤内存结果；按 Enter 或主动点击才访问 GitHub。
use super::*;

fn button(label: &'static str, live: bool, primary: bool, t: Theme) -> Stateful<Div> {
    row()
        .id(label)
        .flex_none()
        .justify_center()
        .px_2()
        .h(px(31.))
        .rounded_md()
        .text_color(t.accent)
        .when(primary, |b| b.bg(t.soft))
        .child(label)
        .when(live, |r| r.cursor_pointer().hover(move |s| s.bg(t.line)))
}

impl WorkspaceWindow {
    pub(super) fn market_link(&self, live: bool, cx: &Cx) -> Stateful<Div> {
        button(tr("插件市场"), live, true, theme(cx))
            .ml_3()
            .when(live, |b| {
                b.on_click(cx.listener(|v, _, w, cx| {
                    v.market.open = true;
                    if v.market.items.is_empty() {
                        v.market.items = market::examples();
                    }
                    v.field = Default::default();
                    v.settings_scroll[SettingsPage::Mods as usize].set_offset(Default::default());
                    w.focus(&v.focus, cx);
                    cx.notify();
                }))
            })
    }

    pub(super) fn market_panel(&self, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let m = &self.market;
        let enabled = live && !m.busy;
        let direct = market::repository(&self.field.value).is_some();
        let mut list = col()
            .flex_none()
            .p(px(16.))
            .gap_3()
            .child(
                row()
                    .gap_2()
                    .child(button(tr("本地插件"), live, false, t).when(live, |b| {
                        b.on_click(cx.listener(|v, _, w, cx| v.act(Cmd::Cancel, w, cx)))
                    }))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(ui_size(17.))
                            .child(tr("插件市场")),
                    )
                    .child(div().flex_1())
                    .child(button(tr("开发指南"), live, m.guide, t).when(live, |b| {
                        b.on_click(cx.listener(|v, _, _, cx| {
                            v.market.guide = !v.market.guide;
                            cx.notify();
                        }))
                    })),
            )
            .child(
                row()
                    .gap_2()
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .bg(t.elevated)
                            .border_1()
                            .border_color(t.line)
                            .rounded_md()
                            .px_3()
                            .h(px(36.))
                            .child(icon("search", 16.).text_color(t.muted))
                            .child(self.editor(tr("搜索名称、作者或粘贴 GitHub 仓库地址"), cx)),
                    )
                    .child(
                        button(
                            if direct {
                                tr("识别仓库")
                            } else {
                                tr("探索发现")
                            },
                            enabled,
                            true,
                            t,
                        )
                        .when(enabled, |b| {
                            b.on_click(cx.listener(|v, _, _, cx| v.explore(cx)))
                        }),
                    ),
            )
            .child(caption(
                t,
                tr("按名称筛选已加载的插件。点击探索发现，从 GitHub 获取社区插件。"),
            ));
        if m.guide {
            list=list.child(section(t).gap_2().py_3()
                .child(tr("把 plugin.toml 放在 GitHub 公开仓库根目录，提交所有入口文件。先用仓库地址识别，再添加主题 asakoview-plugin 供市场发现。"))
                .child(row().gap_2()
                    .child(button(tr("打开开发指南"),live,true,t).when(live,|b|b.on_click(cx.listener(|v,_,w,cx|{
                        v.open_guide(w,cx);
                    }))))
                    .child(button(tr("查看示例"),live,false,t).when(live,|b|b.on_click(|_,_,cx|cx.open_url("https://github.com/AsaMisogi/Asako-View/tree/main/plugins"))))));
        }
        if !m.note.is_empty() {
            list = list.child(
                div()
                    .text_color(t.accent)
                    .text_size(ui_size(12.))
                    .child(m.note.clone()),
            );
        }
        let mut count = 0;
        for (i, item) in m
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.matches(&self.field.value))
        {
            count += 1;
            let url = item.url();
            let installed = app(cx)
                .mods
                .catalog
                .installed
                .iter()
                .any(|p| p.plugin.manifest.id == item.id);
            let confirm = m.confirm == Some(i);
            let active = enabled && !installed && !app(cx).safe_mode && !app(cx).mods.loading;
            let label = if installed {
                tr("已安装")
            } else if confirm {
                tr("确认安装")
            } else {
                tr("安装")
            };
            let mut card = section(t)
                .py_3()
                .gap_2()
                .child(
                    row()
                        .gap_2()
                        .child(
                            icon(
                                if item.script || item.views {
                                    "puzzle"
                                } else {
                                    "theme"
                                },
                                18.,
                            )
                            .text_color(t.accent),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(item.name.clone()),
                        )
                        .child(
                            div()
                                .text_color(t.muted)
                                .truncate()
                                .child(format!("v{}", item.version)),
                        )
                        .child(div().flex_1())
                        .child(caption(
                            t,
                            if item.script {
                                tr("脚本")
                            } else if item.views {
                                tr("交互视图")
                            } else {
                                tr("主题")
                            },
                        ))
                        .child(
                            button(label, active, active, t)
                                .id(("market-install", i))
                                .when(!active, |b| b.opacity(0.6))
                                .when(active, |b| {
                                    b.on_click(
                                        cx.listener(move |v, _, _, cx| v.install_item(i, cx)),
                                    )
                                }),
                        ),
                )
                .child(div().truncate().child(item.description.clone()))
                .child(
                    row()
                        .gap_2()
                        .text_size(ui_size(12.))
                        .text_color(t.muted)
                        .child(div().min_w_0().truncate().child(item.author.clone()))
                        .child(
                            div()
                                .id(("repo", i))
                                .truncate()
                                .text_color(t.accent)
                                .child(format!("{} ↗", item.repo))
                                .when(live, |r| {
                                    r.cursor_pointer()
                                        .on_click(move |_, _, cx| cx.open_url(&url))
                                }),
                        ),
                );
            if confirm && !installed {
                card = card.child(
                    row()
                        .gap_1()
                        .bg(t.soft)
                        .rounded_md()
                        .p_2()
                        .child(div().flex_1().min_w_0().text_size(ui_size(12.)).child(tr(
                            "安装后默认停用。脚本启用后可读写文件、执行命令。请先核对来源。",
                        )))
                        .child(button(tr("取消"), live, false, t).when(live, |b| {
                            b.on_click(cx.listener(|v, _, _, cx| {
                                v.market.confirm = None;
                                cx.notify();
                            }))
                        })),
                );
            }
            list = list.child(card);
        }
        if count == 0 && !m.busy {
            list = list.child(caption(
                t,
                if direct {
                    tr("按 Enter 检查仓库的 plugin.toml")
                } else {
                    tr("无结果")
                },
            ));
        }
        list
    }

    // 将随客户端发布的指南放进用户数据目录，私有仓库和离线状态也能读。
    fn open_guide(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = app(cx).data_dir.clone() else {
            return;
        };
        let path = folder.join(concat!(
            "AsakoView-Plugins-",
            env!("CARGO_PKG_VERSION"),
            ".md"
        ));
        let result = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .and_then(|mut f| {
                std::io::Write::write_all(&mut f, include_bytes!("../../../../docs/PLUGINS.md"))
            });
        match result {
            Ok(()) => {
                if self.settings_only {
                    app(cx).routing.request(vec![path], None);
                } else {
                    self.load_tabs(vec![path], None, w, cx);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if self.settings_only {
                    app(cx).routing.request(vec![path], None);
                } else {
                    self.load_tabs(vec![path], None, w, cx);
                }
            }
            Err(e) => self.notify(e.to_string(), cx),
        }
    }
}
