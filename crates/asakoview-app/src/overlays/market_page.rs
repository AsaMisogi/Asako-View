//! 插件页共用一个固定导航、一个滚动视口和一个操作栏。查找和筛选不联网；
//! 仅用户点「探索发现」或回车时请求 GitHub。分页切换不重建目录，也不取消下载。
use super::*;

#[derive(Default)]
pub(crate) struct PanelUi {
    pub(super) tab: anim::Tween,
    import: anim::Tween,
    prompt: anim::Tween,
    result: anim::Tween,
    started: Option<Instant>,
    sweep: f32,
    other_y: Pixels,
    pub(crate) query: String,
    target: Option<(String, gpui::ScrollAnchor)>,
    highlight: anim::Tween,
}

fn button(label: &'static str, live: bool, primary: bool, t: Theme) -> Stateful<Div> {
    row()
        .id(label)
        .flex_none()
        .justify_center()
        .px(px(11.))
        .h(px(32.))
        .rounded(px(8.))
        .text_color(t.accent)
        .when(primary, |b| b.bg(t.soft).font_weight(FontWeight::MEDIUM))
        .child(label)
        .when(live, |r| {
            r.cursor_pointer()
                .hover(move |s| s.bg(t.line))
                .active(move |s| s.opacity(0.75))
        })
}

fn dismiss(live: bool, t: Theme) -> Stateful<Div> {
    row()
        .id("plugin-dismiss")
        .flex_none()
        .size(px(29.))
        .justify_center()
        .rounded_md()
        .child(icon("close", 14.).text_color(t.muted))
        .when(live, |r| r.cursor_pointer().hover(move |s| s.bg(t.chrome)))
}

impl market::Panel {
    fn dismiss_choices(&mut self) -> bool {
        let visible = self.import_open || self.confirm.is_some() || self.removing.is_some();
        self.import_open = false;
        self.confirm = None;
        self.removing = None;
        visible
    }

    fn dismiss_result(&mut self) {
        if !self.busy {
            self.note.clear();
            self.completed = None;
            self.failed = false;
        }
    }
}

impl WorkspaceWindow {
    /// 复用宿主的动画时钟。只有正在显示的插件页会申请帧；无网络、无任务时保持静止。
    pub(crate) fn animate_market(&mut self, frame: &mut anim::Frame, w: &mut Window, cx: &mut Cx) {
        let m = &mut self.market;
        let ui = &mut m.ui;
        ui.tab.to(f32::from(m.open), 185, frame);
        ui.import.enter(m.import_open, 145, frame);
        ui.prompt
            .enter(m.confirm.is_some() || m.removing.is_some(), 160, frame);
        ui.result.enter(!m.busy && !m.note.is_empty(), 240, frame);
        // 等待系统文件选择器时还没有 I/O，不为被遮住的窗口持续请求动画帧。
        if m.busy && !m.note.is_empty() {
            ui.sweep = frame.sweep(*ui.started.get_or_insert(frame.now));
        } else {
            ui.started = None;
        }
        // 定位目标在切换后的第一帧才有排版坐标。让 GPUI 下帧按实际卡片位置滚动，
        // 而不是按固定行高估计；关闭动效时仍须完成这次定位。
        if let Some((_, anchor)) = &ui.target {
            let first = ui.highlight.value() == 0. && !ui.highlight.running();
            if first {
                anchor.scroll_to(w, cx);
                w.request_animation_frame();
            }
            if ui.highlight.to(1., 1350, frame) == 1. && !first {
                ui.target = None;
            }
        }
    }

    pub(super) fn plugin_target(&self, id: &str) -> (Option<gpui::ScrollAnchor>, f32) {
        let m = &self.market;
        if m.removing.as_deref() == Some(id) {
            return (None, 1.);
        }
        if let Some((name, anchor)) = &m.ui.target
            && name == id
        {
            return (Some(anchor.clone()), 1. - m.ui.highlight.value());
        }
        (None, 0.)
    }

    fn locate_plugin(&mut self, id: String, w: &mut Window, cx: &mut Cx) {
        if !app(cx)
            .mods
            .catalog
            .installed
            .iter()
            .any(|p| p.plugin.manifest.id == id)
        {
            return;
        }
        self.switch_market(false, w, cx);
        self.market.dismiss_result();
        self.scroll_motion = None;
        let handle = self.settings_scroll[SettingsPage::Mods as usize].clone();
        self.market.ui.target = Some((id, gpui::ScrollAnchor::for_handle(handle)));
        self.market.ui.highlight = Default::default();
        cx.notify();
    }

    fn switch_market(&mut self, market: bool, w: &mut Window, cx: &mut Cx) {
        let m = &mut self.market;
        if m.open == market {
            return;
        }
        // 不把本地列表的滚动惯性带入市场，也不让搜索文本混入其他设置输入框。
        self.scroll_motion = None;
        self.drag = None;
        let scroll = &self.settings_scroll[SettingsPage::Mods as usize];
        let y = std::mem::replace(&mut m.ui.other_y, scroll.offset().y);
        scroll.set_offset(point(px(0.), y));
        m.dismiss_choices();
        m.ui.target = None;
        m.open = market;
        if market {
            if m.items.is_empty() {
                m.items = market::examples();
            }
            self.field.set(&m.ui.query);
        } else {
            m.ui.query = std::mem::take(&mut self.field.value);
            self.field = Default::default();
        }
        w.focus(&self.focus, cx);
        cx.notify();
    }

    /// Esc 只退出当前一层：先取消确认/导入，再从市场回本地，最后才关闭设置。
    pub(crate) fn plugin_page_command(&mut self, cmd: Cmd, w: &mut Window, cx: &mut Cx) -> bool {
        if self.market.dismiss_choices() && cmd == Cmd::Cancel {
            cx.notify();
            return true;
        }
        if matches!(cmd, Cmd::Toggle(_) | Cmd::Reload) {
            self.market.dismiss_result();
        }
        if self.market.open && !matches!(cmd, Cmd::Reload | Cmd::Folder) {
            self.switch_market(false, w, cx);
            return cmd == Cmd::Cancel;
        }
        false
    }

    pub(super) fn plugin_header(&self, live: bool, width: Pixels, cx: &Cx) -> Div {
        let t = theme(cx);
        let m = &self.market;
        let a = app(cx);
        let ready = live && !m.busy && !a.safe_mode && !a.mods.loading && a.data_dir.is_some();
        let scale = prefs(cx).ui_font_scale;
        let compact = width < px(550. * scale);
        let step = px(match i18n::column() {
            2 => 116.,
            3 if compact => 127.,
            3 => 152.,
            _ => 96.,
        } * scale);
        let pos = m.ui.tab.value();
        let mut tabs = row().relative().flex_none().h_full().child(
            div()
                .absolute()
                .bottom_0()
                .rounded_full()
                .h(px(3.))
                .bg(t.accent)
                .left(step * pos + px(10.))
                .w(step - px(20.)),
        );
        for (market, name, label) in [
            (false, "puzzle", tr("本地插件")),
            (true, "web", tr("插件市场")),
        ] {
            let selected = market == m.open;
            let color = mix(t.muted, t.accent, if market { pos } else { 1. - pos });
            tabs = tabs.child(
                row()
                    .id(label)
                    .w(step)
                    .h(px(34.))
                    .justify_center()
                    .gap(px(6.))
                    .rounded_md()
                    .text_color(color)
                    .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .when(!compact, |d| d.child(icon(name, 16.).text_color(color)))
                    .child(label)
                    .when(live && !selected, |d| {
                        d.cursor_pointer().hover(move |s| s.bg(t.chrome)).on_click(
                            cx.listener(move |v, _, w, cx| v.switch_market(market, w, cx)),
                        )
                    }),
            );
        }
        let mut header = row()
            .flex_none()
            .h(px(54.))
            .px(px(16.))
            .gap(px(6.))
            .border_b_1()
            .border_color(t.line)
            .bg(t.surface)
            .child(tabs)
            .child(div().flex_1());
        if m.open {
            return header.child(button(tr("开发指南"), live, m.guide, t).when(live, |b| {
                b.on_click(cx.listener(|v, _, _, cx| {
                    v.market.guide = !v.market.guide;
                    v.scroll_motion = None;
                    v.settings_scroll[SettingsPage::Mods as usize].set_offset(Default::default());
                    cx.notify();
                }))
            }));
        }
        if m.import_open {
            let mut choices = row().gap(px(6.)).opacity(m.ui.import.value());
            for (folder, label) in [(true, tr("文件夹")), (false, "ZIP")] {
                choices = choices.child(button(label, ready, true, t).when(ready, |b| {
                    b.on_click(cx.listener(move |v, _, _, cx| v.import_plugin(folder, cx)))
                }));
            }
            return header.child(choices.child(dismiss(live, t).when(live, |b| {
                b.on_click(cx.listener(|v, _, _, cx| {
                    v.market.import_open = false;
                    cx.notify();
                }))
            })));
        }
        if !compact {
            let installed = &a.mods.catalog.installed;
            header = header.child(
                div()
                    .min_w_0()
                    .truncate()
                    .mr_2()
                    .text_size(ui_size(12.))
                    .text_color(t.muted)
                    .child(trf!(
                        "已启用 {} / {}",
                        installed.iter().filter(|p| p.plugin.enabled).count(),
                        installed.len()
                    )),
            );
        }
        header.child(
            button(tr("导入插件"), ready, true, t)
                .gap(px(4.))
                .child(icon("down", 14.).text_color(t.accent))
                .when(!ready, |b| b.opacity(0.55))
                .when(ready, |b| {
                    b.on_click(cx.listener(|v, _, _, cx| {
                        v.market.dismiss_choices();
                        v.market.dismiss_result();
                        v.market.import_open = true;
                        cx.notify();
                    }))
                }),
        )
    }

    pub(super) fn plugin_source(&self, index: usize, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let mods = &app(cx).mods;
        let generation = mods.generation;
        let directory = mods.catalog.installed[index].plugin.directory.clone();
        let path = directory.display().to_string();
        let ready = live && !self.market.busy && !mods.loading;
        let removable = market::removable(index, cx);
        row()
            .gap_2()
            .text_size(ui_size(12.))
            .text_color(t.muted)
            .child(
                div()
                    .id(("source", index))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(path.clone())
                    .when(live, |d| {
                        d.cursor_pointer()
                            .hover(move |d| d.text_color(t.accent))
                            .tooltip(move |_, cx| cx.new(|_| Tip::text(path.clone())).into())
                            .on_click(move |_, _, cx| cx.reveal_path(&directory))
                    }),
            )
            .when(removable, |d| {
                d.child(
                    button(tr("卸载"), ready, false, t)
                        .id(("remove", index))
                        .text_color(t.muted)
                        .h(px(28.))
                        .when(ready, |b| {
                            b.on_click(cx.listener(move |v, _, _, cx| {
                                if app(cx).mods.generation == generation && !app(cx).mods.loading {
                                    // 卡片按钮永远只展示确认，连击它不会触发真正的删除。
                                    v.market.dismiss_choices();
                                    v.market.dismiss_result();
                                    v.uninstall_plugin(index, cx);
                                }
                            }))
                        }),
                )
            })
            .when(!removable, |d| d.child(tr("外部目录")))
    }

    /// 固定操作栏让确认与后续进度始终在屏幕内。确认键不和卡片按钮重合，
    /// 即使连续双击，也不会跳过信任说明或直接删除。没有可靠的总量时只画往返指示。
    pub(super) fn plugin_feedback(&self, live: bool, cx: &Cx) -> Option<Div> {
        let t = theme(cx);
        let m = &self.market;
        let mods = &app(cx).mods;
        let danger = mix(t.ink, rgb(0xcf5644), 0.75);
        let entry = row().w_full().gap(px(10.)).py(px(9.));
        let remove = m.removing.as_ref().and_then(|id| {
            mods.catalog
                .installed
                .iter()
                .enumerate()
                .find(|(_, p)| &p.plugin.manifest.id == id)
        });
        let install = m.confirm.and_then(|i| m.items.get(i).map(|item| (i, item)));
        if let Some((index, title, hint, confirm)) = remove
            .map(|(i, p)| {
                (
                    i,
                    format!(
                        "{}   ·   {}",
                        p.plugin.manifest.name,
                        p.plugin.directory.display()
                    ),
                    tr("将删除整个插件文件夹，保留单独存放的插件数据。"),
                    tr("确认卸载"),
                )
            })
            .or_else(|| {
                install.map(|(i, item)| {
                    (
                        i,
                        format!("{}   ·   {}", item.name, item.repo),
                        if item.script {
                            tr("安装后默认停用。脚本启用后可读写文件、执行命令。请先核对来源。")
                        } else if item.views {
                            tr("安装后默认停用。交互视图可联网，请先核对来源。")
                        } else {
                            tr("安装后默认停用，请先核对来源。")
                        },
                        tr("确认安装"),
                    )
                })
            })
        {
            let uninstall = remove.is_some();
            let color = if uninstall { danger } else { t.accent };
            let generation = mods.generation;
            let enabled = live && !m.busy && !mods.loading;
            let progress = m.ui.prompt.value();
            return Some(
                entry
                    .relative()
                    .top(px(4. * (1. - progress)))
                    .opacity(progress)
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .gap(px(3.))
                            .child(
                                div()
                                    .id("plugin-confirm-subject")
                                    .truncate()
                                    .text_color(color)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title.clone())
                                    .when(live, |d| {
                                        d.tooltip(move |_, cx| {
                                            cx.new(|_| Tip::text(title.clone())).into()
                                        })
                                    }),
                            )
                            .child(caption(t, hint)),
                    )
                    .child(button(tr("取消"), live, false, t).when(live, |b| {
                        b.on_click(cx.listener(|v, _, _, cx| {
                            v.market.dismiss_choices();
                            cx.notify();
                        }))
                    }))
                    .child(
                        button(confirm, enabled, true, t)
                            .when(uninstall, |b| {
                                b.bg(mix(t.elevated, color, 0.14)).text_color(color)
                            })
                            .when(!enabled, |b| b.opacity(0.5))
                            .when(enabled, |b| {
                                b.on_click(cx.listener(
                                    move |v, event: &gpui::ClickEvent, _, cx| {
                                        if event.click_count() > 1
                                            || app(cx).mods.loading
                                            || app(cx).mods.generation != generation
                                        {
                                            return;
                                        }
                                        if uninstall {
                                            v.uninstall_plugin(index, cx);
                                        } else if v.market.confirm == Some(index) {
                                            v.install_item(index, cx);
                                        }
                                    },
                                ))
                            }),
                    ),
            );
        }
        if m.note.is_empty() {
            return None;
        }
        if m.busy {
            return Some(
                entry.child(
                    col()
                        .flex_1()
                        .gap(px(7.))
                        .child(div().text_color(t.accent).child(m.note.clone()))
                        .child(
                            div().relative().h(px(3.)).rounded_full().bg(t.line).child(
                                div()
                                    .absolute()
                                    .h_full()
                                    .rounded_full()
                                    .bg(t.accent)
                                    .left(gpui::relative(0.72 * m.ui.sweep))
                                    .w(gpui::relative(0.28)),
                            ),
                        ),
                ),
            );
        }
        let color = if m.failed { danger } else { t.accent };
        let progress = m.ui.result.value();
        let status = entry
            .relative()
            .top(px(5. * (1. - progress)))
            .opacity(progress)
            .child(icon(if m.failed { "details" } else { "check" }, 17.).text_color(color))
            .child(
                div()
                    .id("plugin-status")
                    .min_w_0()
                    .flex_1()
                    .text_color(color)
                    .text_size(ui_size(13.))
                    .truncate()
                    .child(m.note.clone())
                    .when(live, |d| {
                        let text = m.note.clone();
                        d.tooltip(move |_, cx| cx.new(|_| Tip::text(text.clone())).into())
                    }),
            )
            .when_some(
                m.completed.as_ref().filter(|id| {
                    !mods.loading
                        && mods
                            .catalog
                            .installed
                            .iter()
                            .any(|p| p.plugin.manifest.id == **id)
                }),
                |d, id| {
                    let id = id.clone();
                    d.child(button(tr("定位插件"), live, true, t).when(live, |b| {
                        b.on_click(
                            cx.listener(move |v, _, w, cx| v.locate_plugin(id.clone(), w, cx)),
                        )
                    }))
                },
            )
            .child(dismiss(live, t).when(live, |b| {
                b.on_click(cx.listener(|v, _, _, cx| {
                    v.market.dismiss_result();
                    cx.notify();
                }))
            }));
        Some(status)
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
        let mut count = 0;
        for (i, item) in m
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.matches(&self.field.value))
        {
            count += 1;
            let url = item.url();
            let local = app(cx)
                .mods
                .catalog
                .installed
                .iter()
                .find(|p| p.plugin.manifest.id.eq_ignore_ascii_case(&item.id));
            let installed = local.is_some();
            let installing = m.installing == Some(i);
            let confirm = m.confirm == Some(i);
            let active = enabled
                && !app(cx).safe_mode
                && !app(cx).mods.loading
                && app(cx).data_dir.is_some();
            let label = if installed {
                tr("已安装")
            } else if installing {
                tr("安装中…")
            } else {
                tr("安装")
            };
            let id = local.map_or(&item.id, |p| &p.plugin.manifest.id).clone();
            let card = section(t)
                .py_3()
                .gap_2()
                .when(confirm || installing, |d| d.border_color(t.accent))
                .when(m.completed.as_ref() == Some(&item.id), |d| {
                    d.border_color(mix(t.accent, t.line, m.ui.result.value()))
                })
                .child(
                    row()
                        .gap_2()
                        .child(
                            row()
                                .flex_none()
                                .size(px(34.))
                                .rounded(px(10.))
                                .bg(t.soft)
                                .justify_center()
                                .child(if let Some(path) = &item.icon {
                                    gpui::svg()
                                        .data(&extensions::bar::icon_mask(path))
                                        .size(px(19.))
                                        .text_color(t.accent)
                                        .into_any_element()
                                } else {
                                    let glyph = if item.script || item.views {
                                        "puzzle"
                                    } else {
                                        "theme"
                                    };
                                    icon(glyph, 18.).text_color(t.accent).into_any_element()
                                }),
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
                        .child(
                            button(label, active && !confirm, !installed, t)
                                .id(("market-install", i))
                                .when(!active && !installing, |b| b.opacity(0.6))
                                .when(installed, |b| {
                                    b.gap_1().child(icon("check", 15.).text_color(t.accent))
                                })
                                .when(active && !confirm, |b| {
                                    b.on_click(cx.listener(move |v, _, w, cx| {
                                        if installed {
                                            v.locate_plugin(id.clone(), w, cx);
                                        } else if !v.market.busy
                                            && v.market.confirm != Some(i)
                                            && v.market
                                                .items
                                                .get(i)
                                                .is_some_and(|entry| entry.id == id)
                                        {
                                            v.market.dismiss_result();
                                            v.install_item(i, cx);
                                        }
                                    }))
                                }),
                        ),
                )
                .child(div().child(item.description.clone()))
                .child(
                    row()
                        .gap_2()
                        .text_size(ui_size(12.))
                        .text_color(t.muted)
                        .child(
                            caption(
                                t,
                                if item.script {
                                    tr("脚本")
                                } else if item.views {
                                    tr("交互视图")
                                } else {
                                    tr("主题")
                                },
                            )
                            .flex_none(),
                        )
                        .child(line(t))
                        .child(div().min_w_0().truncate().child(item.author.clone()))
                        .child(
                            div()
                                .id(("repo", i))
                                .min_w_0()
                                .truncate()
                                .text_color(t.accent)
                                .child(format!("{} ↗", item.repo))
                                .when(live, |r| {
                                    r.cursor_pointer()
                                        .on_click(move |_, _, cx| cx.open_url(&url))
                                }),
                        ),
                );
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
