//! 插件页共用一个固定导航、一个滚动视口和一个操作栏。查找和筛选不联网；
//! 自动刷新仅在进入市场时触发；重绘、输入和本地过滤不联网。
use super::*;
use market::{SortBy, SortOrder, UpdateStatus, version_text};

#[derive(Clone, Copy, Default, PartialEq)]
enum Filter {
    #[default]
    All,
    Views,
    Scripts,
    Themes,
    Installed,
    Updates,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum LocalFilter {
    #[default]
    All,
    Enabled,
    Disabled,
    Updates,
}

#[derive(Default)]
pub(crate) struct PanelUi {
    pub(super) tab: anim::Tween,
    sort: anim::Tween,
    focused: bool,
    pub(super) updates: usize,
    filter: Filter,
    pub(super) local_filter: LocalFilter,
    samples_collapsed: bool,
    import: anim::Tween,
    prompt: anim::Tween,
    result: anim::Tween,
    started: Option<Instant>,
    sweep: f32,
    other_y: Pixels,
    pub(crate) query: String,
    show_skipped: bool,
    target: Option<(String, gpui::ScrollAnchor)>,
    highlight: anim::Tween,
}

pub(super) fn badge(label: impl Into<gpui::SharedString>, t: Theme) -> Div {
    div()
        .flex_none()
        .rounded_full()
        .px(px(8.))
        .py(px(2.))
        .text_size(ui_size(11.5))
        .bg(t.chrome)
        .text_color(t.muted)
        .child(label.into())
}

fn amber(t: Theme) -> gpui::Rgba {
    // 警告和错误沿用各自色相，在自定义底色上也保留正文反差。
    readable(mix(t.ink, rgb(0xd48b19), 0.60), t.elevated)
}

pub(super) fn plugin_icon(svg: Option<&str>, theme_only: bool, t: Theme) -> Div {
    row()
        .flex_none()
        .size(px(38.))
        .rounded(px(11.))
        .bg(t.soft)
        .justify_center()
        .child(if let Some(d) = svg {
            gpui::svg()
                .data(&extensions::bar::icon_mask(d))
                .size(px(20.))
                .text_color(t.accent)
                .into_any_element()
        } else {
            icon(if theme_only { "theme" } else { "puzzle" }, 19.)
                .text_color(t.accent)
                .into_any_element()
        })
}

pub(super) fn filter_pill(
    label: &'static str,
    selected: bool,
    updates: Option<usize>,
    live: bool,
    t: Theme,
) -> Stateful<Div> {
    row()
        .id(label)
        .flex_none()
        .h(px(29.))
        .rounded_full()
        .px(px(9.))
        .text_size(ui_size(12.))
        .text_color(t.muted)
        .when(updates.is_some(), |r| r.bg(t.soft).text_color(t.accent))
        .when(selected, |r| {
            r.bg(t.accent)
                .text_color(t.on_accent())
                .font_weight(FontWeight::MEDIUM)
        })
        .when(live && !selected, |r| {
            r.cursor_pointer()
                .hover(move |s| s.bg(mix(t.soft, t.accent, 0.09)).text_color(t.accent))
                .active(|s| s.opacity(0.75))
        })
        .child(label)
        .when_some(updates, |r, n| r.child(format!(" ({n})")))
}

fn repo_link(
    id: (&'static str, usize),
    repo: &str,
    url: String,
    live: bool,
    t: Theme,
) -> Stateful<Div> {
    div()
        .id(id)
        .min_w_0()
        .truncate()
        .text_color(t.accent)
        .child(format!("{repo} ↗"))
        .when(live, |d| {
            let tip = url.clone();
            d.cursor_pointer()
                .hover(|s| s.underline())
                .active(move |s| s.text_color(t.ink))
                .tooltip(move |_, cx| cx.new(|_| Tip::text(tip.clone())).into())
                .on_click(move |_, _, cx| cx.open_url(&url))
        })
}

fn section_title(title: &'static str, hits: usize, total: usize, filtered: bool, t: Theme) -> Div {
    let count = if filtered {
        format!("{hits} / {total}")
    } else {
        total.to_string()
    };
    row()
        .flex_none()
        .gap_2()
        .min_h(px(28.))
        .child(
            div()
                .text_size(ui_size(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(badge(count, t).bg(t.soft).text_color(t.accent))
}

fn item_date(item: &market::Item, by: SortBy, now: i64) -> Option<(String, String)> {
    let published = item.created_at.as_ref().map(|s| trf!("发布于 {}", s));
    let updated = item.updated_at.as_ref().map(|s| trf!("更新于 {}", s));
    let tip = [published, updated]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    // 网页降级时可能只有其中一个时间，始终用实际字段的名称，不拿更新日冒充发布日。
    let use_updated =
        item.updated_ts.is_some() && (by == SortBy::Updated || item.created_ts.is_none());
    let stamp = if use_updated {
        item.updated_ts
    } else {
        item.created_ts
    }?;
    let days = (now - stamp) / 86400;
    let date = if days == 1 {
        tr("1 天前").to_owned()
    } else if (2..7).contains(&days) {
        trf!("{} 天前", days)
    } else {
        time::OffsetDateTime::from_unix_timestamp(stamp)
            .ok()?
            .date()
            .to_string()
    };
    let label = if use_updated {
        trf!("更新于 {}", date)
    } else {
        trf!("发布于 {}", date)
    };
    Some((label, tip))
}

#[test]
fn market_dates_use_the_selected_metric_and_keep_exact_times() {
    let mut item = market::examples().remove(0);
    assert!(item_date(&item, SortBy::Newest, 0).is_none());
    item.created_at = Some("2026-01-01T00:00:00Z".into());
    item.created_ts = Some(1767225600);
    item.updated_at = Some("2026-01-09T00:00:00Z".into());
    item.updated_ts = Some(1767916800);
    let now = 1768176000;
    let (label, tip) = item_date(&item, SortBy::Newest, now).unwrap();
    assert_eq!(label, trf!("发布于 {}", "2026-01-01"));
    assert!(tip.contains("2026-01-01T00:00:00Z") && tip.contains("2026-01-09T00:00:00Z"));
    let (label, _) = item_date(&item, SortBy::Updated, now).unwrap();
    assert_eq!(label, trf!("更新于 {}", trf!("{} 天前", 3)));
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
                .hover(move |s| s.bg(mix(t.soft, t.accent, if primary { 0.11 } else { 0. })))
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
        .when(live, |r| {
            r.cursor_pointer()
                .hover(move |s| s.bg(t.chrome))
                .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
        })
}

impl market::Panel {
    pub(crate) fn dismiss_result(&mut self) {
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
        let confirming = m.awaiting_confirmation();
        // 标签角标和两个筛选条共用本帧统计；检查期间的短暂归零不打断筛选。
        let updates = m.update_count(cx);
        let checking = m.checking();
        let ui = &mut m.ui;
        ui.updates = updates;
        if updates == 0 && !checking {
            if ui.filter == Filter::Updates {
                ui.filter = Filter::All;
            }
            if ui.local_filter == LocalFilter::Updates {
                ui.local_filter = LocalFilter::All;
            }
        }
        ui.tab.to(f32::from(m.open), 185, frame);
        if m.open {
            ui.focused = self.focus.is_focused(w);
            ui.sort.to(m.sort_by as usize as f32, 210, frame);
        }
        ui.import.enter(m.import_open, 145, frame);
        ui.prompt.enter(confirming, 160, frame);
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
        self.market.ui.local_filter = LocalFilter::All;
        self.market.dismiss_result();
        self.scroll_motion = None;
        let handle = self.settings_scroll[SettingsPage::Mods as usize].clone();
        self.market.ui.target = Some((id, gpui::ScrollAnchor::for_handle(handle)));
        self.market.ui.highlight = Default::default();
        cx.notify();
    }

    pub(crate) fn switch_market(&mut self, market: bool, w: &mut Window, cx: &mut Cx) {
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
            return self.enter_market(w, cx);
        }
        self.stash_market(w, cx);
        w.focus(&self.focus, cx);
        cx.notify();
    }

    pub(crate) fn enter_market(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.market.items.is_empty() {
            self.market.items = market::examples();
        }
        self.field.set(&self.market.ui.query);
        w.focus(&self.focus, cx);
        w.notify_text_input_changed(&self.focus);
        self.auto_refresh_market(cx);
        cx.notify();
    }

    fn stash_market(&mut self, w: &mut Window, cx: &mut Cx) {
        self.market.ui.query = std::mem::take(&mut self.field).value;
        self.scroll_motion = None;
        self.drag = None;
        w.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    /// Esc 只退出当前一层：先取消确认/导入，再从市场回本地，最后才关闭设置。
    pub(crate) fn plugin_page_command(&mut self, cmd: Cmd, w: &mut Window, cx: &mut Cx) -> bool {
        if self.market.open && cmd == Cmd::Mods {
            return true;
        }
        if self.market.dismiss_choices() && cmd == Cmd::Cancel {
            cx.notify();
            return true;
        }
        if matches!(cmd, Cmd::Toggle(_) | Cmd::Reload) {
            self.market.dismiss_result();
        }
        if self.market.open && !matches!(cmd, Cmd::Reload | Cmd::Folder) {
            // 切大页只收起编辑器，保留子页与滚动位置；显式返回本地才交换两页的滚动条。
            if matches!(
                cmd,
                Cmd::Appearance
                    | Cmd::Reading
                    | Cmd::Settings
                    | Cmd::System
                    | Cmd::Components
                    | Cmd::About
                    | Cmd::Associations
                    | Cmd::Workbench(_)
            ) {
                self.stash_market(w, cx);
                return false;
            }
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
        let updates = m.ui.updates;
        // 窄窗将整批检查收成图标。日文标签较长，按界面字号给按钮留足空间。
        let compact = width < px(if i18n::column() >= 2 { 680. } else { 555. } * scale);
        let minimal = width < px(if i18n::column() >= 2 { 530. } else { 420. } * scale);
        let step = px(match i18n::column() {
            2 if compact => 112.,
            2 => 140.,
            3 if compact => 136.,
            3 => 158.,
            _ if compact => 85.,
            _ => 110.,
        } * scale)
        .min((width - px(if minimal { 121. } else { 171. })) / 2.);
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
                    .child(if compact && !market && i18n::column() >= 2 {
                        tr("本地")
                    } else {
                        label
                    })
                    .when(!market && updates > 0, |r| {
                        r.child(
                            badge(updates.to_string(), t)
                                .px(px(6.))
                                .py_0()
                                .bg(t.accent)
                                .text_color(t.on_accent()),
                        )
                    })
                    .when(live && !selected, |d| {
                        d.cursor_pointer()
                            .hover(move |s| s.bg(t.chrome))
                            .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                            .on_click(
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
        if m.import_open && m.import_target().is_none() {
            return header.child(self.import_choices(live, ready, cx));
        }
        let installed = &a.mods.catalog.installed;
        let check = live
            && m.can_check()
            && !installed.is_empty()
            && !a.safe_mode
            && !a.mods.loading
            && a.data_dir.is_some();
        let label = tr("检查全部更新");
        header = header.child(
            button(if compact { "" } else { label }, check, false, t)
                .id("check-all-plugins")
                .gap_1()
                .when(compact, |b| b.px_0().w(px(32.)))
                .child(icon("refresh", 15.).text_color(t.accent))
                .when(!check, |b| b.opacity(0.55))
                .when(live && compact, |b| {
                    b.tooltip(move |_, cx| cx.new(|_| Tip::text(label.into())).into())
                })
                .when(check, |b| {
                    b.on_click(cx.listener(|v, _, _, cx| {
                        v.market.dismiss_choices();
                        v.check_plugins(None, cx);
                    }))
                }),
        );
        if m.open {
            return header.child(
                button(if minimal { "" } else { tr("开发指南") }, live, m.guide, t)
                    .id("market-guide")
                    .when(minimal, |b| {
                        b.px_0()
                            .w(px(32.))
                            .child(icon("book", 16.))
                            .tooltip(|_, cx| cx.new(|_| Tip::text(tr("开发指南").into())).into())
                    })
                    .when(live, |b| {
                        b.on_click(cx.listener(|v, _, _, cx| {
                            v.market.guide = !v.market.guide;
                            v.scroll_motion = None;
                            v.settings_scroll[SettingsPage::Mods as usize]
                                .set_offset(Default::default());
                            cx.notify();
                        }))
                    }),
            );
        }
        header.child(
            button(if minimal { "" } else { tr("导入插件") }, ready, true, t)
                .id("import-plugins")
                .when(minimal, |b| {
                    b.px_0()
                        .w(px(32.))
                        .tooltip(|_, cx| cx.new(|_| Tip::text(tr("导入插件").into())).into())
                })
                .gap(px(4.))
                .child(icon(if minimal { "plus" } else { "down" }, 15.).text_color(t.accent))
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

    fn import_choices(&self, live: bool, ready: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let mut choices = row()
            .flex_none()
            .gap(px(6.))
            .opacity(self.market.ui.import.value());
        for (folder, label) in [(true, tr("文件夹")), (false, "ZIP")] {
            choices = choices.child(button(label, ready, true, t).when(ready, |b| {
                b.on_click(cx.listener(move |v, _, _, cx| v.import_plugin(folder, cx)))
            }));
        }
        choices.child(dismiss(live, t).when(live, |b| {
            b.on_click(cx.listener(|v, _, _, cx| {
                v.market.dismiss_choices();
                cx.notify();
            }))
        }))
    }

    /// 两页都从同一个已安装条目读状态。检查只读，更新才进入确认；已是最新版也能再查。
    /// 本地包没有可轮询的源，单查与更新都先选包，不能偷偷用同 ID 的市场仓库代替。
    fn update_controls(&self, index: usize, market_card: bool, live: bool, cx: &Cx) -> Div {
        use market::UpdateStatus::*;
        let t = theme(cx);
        let a = app(cx);
        let generation = a.mods.generation;
        let available = live && !a.safe_mode && !a.mods.loading && a.data_dir.is_some();
        let status = self.market.update_status(index, cx);
        let mut actions = row()
            .flex_wrap()
            .gap_1()
            .text_size(ui_size(12.))
            .text_color(t.muted);
        match status {
            External => return actions.child(tr("外部目录")),
            Checking => return actions.child(tr("正在检查…")),
            Current => actions = actions.child(tr("已是最新版本")),
            Ahead => actions = actions.child(tr("本地版本较新")),
            Failed(error) => {
                actions = actions.child(
                    div()
                        .id(("check-error", index))
                        .text_color(readable(mix(t.ink, rgb(0xcf5644), 0.75), t.elevated))
                        .child(tr("检查失败"))
                        .when(live, |d| {
                            let error = error.to_owned();
                            d.tooltip(move |_, cx| cx.new(|_| Tip::text(error.clone())).into())
                        }),
                );
            }
            Unknown | Local | Available(_) => {}
        }
        let action = |update: bool, label, primary| {
            let check_only = !update && !matches!(status, Local);
            let ready = available
                && if check_only {
                    self.market.can_check()
                } else {
                    !self.market.busy
                };
            button(label, ready, primary, t)
                .id((
                    if update {
                        "update-plugin"
                    } else {
                        "check-plugin"
                    },
                    index,
                ))
                .px(px(8.))
                .h(px(28.))
                .when(!ready, |b| b.opacity(0.55))
                .when(ready, |b| {
                    b.on_click(cx.listener(move |v, _, _, cx| {
                        // 索引只对绘制这张卡时的目录有效；切换、卸载或重扫后不能误操作相邻项。
                        if app(cx).mods.generation != generation
                            || app(cx).mods.loading
                            || (v.market.busy && !(check_only && v.market.can_check()))
                        {
                            return;
                        }
                        v.market.dismiss_choices();
                        if update {
                            v.update_plugin(index, cx);
                        } else {
                            v.check_plugins(Some(index), cx);
                        }
                    }))
                })
        };
        actions = actions.child(action(false, tr("检查更新"), false).when(
            live && matches!(status, Local),
            |b| {
                b.tooltip(|_, cx| {
                    cx.new(|_| Tip::text(tr("选择新版插件文件夹或 ZIP").into()))
                        .into()
                })
            },
        ));
        // 市场卡的更新操作在标题行，底栏只显示检查状态与单卡检查。
        if market_card {
            return actions;
        }
        match status {
            Local => actions.child(
                action(true, tr("导入更新"), false)
                    .gap_1()
                    .child(icon("down", 13.)),
            ),
            Unknown => actions.child(action(true, tr("更新"), false)),
            Available(version) => {
                let version = version_text(version);
                let label = trf!("可更新至 v{}", version);
                actions.child(
                    action(true, tr("更新"), true)
                        .gap_1()
                        .child(
                            div()
                                .max_w(px(120.))
                                .truncate()
                                .child(format!("v{version}")),
                        )
                        .when(live, |b| {
                            b.tooltip(move |_, cx| cx.new(|_| Tip::text(label.clone())).into())
                        }),
                )
            }
            _ => actions,
        }
    }

    pub(super) fn plugin_source(&self, index: usize, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let mods = &app(cx).mods;
        let generation = mods.generation;
        let directory = mods.catalog.installed[index].plugin.directory.clone();
        let path = directory.display().to_string();
        let ready = live && !self.market.busy && !mods.loading && mods.cleaning.is_empty();
        let removable = market::removable(index, cx);
        row()
            .flex_wrap()
            .gap_2()
            .text_size(ui_size(12.))
            .text_color(t.muted)
            .child(
                div()
                    .id(("source", index))
                    .rounded_md()
                    .flex_1()
                    .min_w(px(125.))
                    .truncate()
                    .child(path.clone())
                    .when(live, |d| {
                        d.cursor_pointer()
                            .hover(move |d| d.text_color(t.accent))
                            .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                            .tooltip(move |_, cx| cx.new(|_| Tip::text(path.clone())).into())
                            .on_click(move |_, _, cx| cx.reveal_path(&directory))
                    }),
            )
            .child(self.update_controls(index, false, live, cx))
            .when(
                mods.catalog.installed[index].plugin.manifest.api == 2
                    && app(cx).data_dir.is_some(),
                |d| {
                    d.child(
                        button(tr("清理插件数据"), ready, false, t)
                            .id(("clear-data", index))
                            .h(px(28.))
                            .text_color(t.muted)
                            .when(ready, |b| {
                                b.on_click(cx.listener(move |v, _, _, cx| {
                                    if app(cx).mods.generation == generation {
                                        v.market.dismiss_choices();
                                        v.clear_plugin_data(index, cx);
                                    }
                                }))
                            }),
                    )
                },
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
    }

    /// 固定操作栏让确认与后续进度始终在屏幕内。确认键不和卡片按钮重合，
    /// 即使连续双击，也不会跳过信任说明或直接删除。没有可靠的总量时只画往返指示。
    pub(super) fn plugin_feedback(&self, live: bool, cx: &Cx) -> Option<Div> {
        #[derive(Clone, Copy)]
        enum Confirm {
            Install(usize),
            Upgrade,
            Remove(usize),
            Clear(usize),
        }
        let t = theme(cx);
        let m = &self.market;
        let mods = &app(cx).mods;
        let danger = readable(mix(t.ink, rgb(0xcf5644), 0.75), t.elevated);
        let entry = row().w_full().gap(px(10.)).py(px(9.));
        // 指定插件时选包入口跟随底栏，明确这一次要更新谁；市场中也不必跳回本地页。
        if m.import_open
            && let Some(index) = m.import_target()
            && let Some(item) = mods.catalog.installed.get(index)
        {
            let ready = live && !m.busy && !mods.loading && !app(cx).safe_mode;
            return Some(
                entry
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .gap_1()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(item.plugin.manifest.name.clone()),
                            )
                            .child(caption(t, tr("选择新版插件文件夹或 ZIP"))),
                    )
                    .child(self.import_choices(live, ready, cx)),
            );
        }
        let remove = m.removing.as_ref().and_then(|id| {
            mods.catalog
                .installed
                .iter()
                .enumerate()
                .find(|(_, p)| &p.plugin.manifest.id == id)
        });
        let install = m.confirm.and_then(|i| m.items.get(i).map(|item| (i, item)));
        let clear = m.clearing.and_then(|i| {
            mods.catalog.installed.get(i).map(|item| {
                (
                    Confirm::Clear(i),
                    format!(
                        "{}   ·   {}",
                        item.plugin.manifest.name, item.plugin.manifest.id
                    ),
                    tr("停用插件，永久删除其私有文件、缓存和登录状态。保留插件本体。"),
                    tr("确认清理"),
                )
            })
        });
        if let Some((op, title, hint, confirm)) = clear
            .or_else(|| {
                remove.map(|(i, p)| {
                    (
                        Confirm::Remove(i),
                        format!(
                            "{}   ·   {}",
                            p.plugin.manifest.name,
                            p.plugin.directory.display()
                        ),
                        tr("将删除整个插件文件夹，保留单独存放的插件数据。"),
                        tr("确认卸载"),
                    )
                })
            })
            .or_else(|| {
                m.upgrade.as_ref().map(|upgrade| {
                    (
                        Confirm::Upgrade,
                        upgrade.title.clone(),
                        upgrade.hint,
                        tr("确认更新"),
                    )
                })
            })
            .or_else(|| {
                install.map(|(i, item)| {
                    (
                        Confirm::Install(i),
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
            let uninstall = matches!(op, Confirm::Remove(_) | Confirm::Clear(_));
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
                                // 卸载键有独立的红色衬底，不能直接沿用白底上的字色。
                                let fill = mix(t.elevated, color, 0.14);
                                b.bg(fill).text_color(readable(color, fill))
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
                                        match op {
                                            Confirm::Clear(index)
                                                if v.market.clearing == Some(index) =>
                                            {
                                                v.clear_plugin_data(index, cx)
                                            }
                                            Confirm::Remove(index) => v.uninstall_plugin(index, cx),
                                            Confirm::Install(index)
                                                if v.market.confirm == Some(index) =>
                                            {
                                                v.install_item(index, cx);
                                            }
                                            Confirm::Upgrade => v.confirm_upgrade(cx),
                                            _ => {}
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
                entry
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .gap(px(7.))
                            .child(div().truncate().text_color(t.accent).child(m.note.clone()))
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
                    )
                    .when(m.discovering, |d| {
                        d.child(button(tr("取消探索"), live, false, t).when(live, |b| {
                            b.on_click(cx.listener(|v, _, _, cx| v.cancel_explore(cx)))
                        }))
                    })
                    .when(m.checking(), |d| {
                        d.child(button(tr("取消检查"), live, false, t).when(live, |b| {
                            b.on_click(cx.listener(|v, _, _, cx| v.cancel_plugin_check(cx)))
                        }))
                    }),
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

    /// 市场中的本地版本是一个定位入口：点名称或版本即可回到管理页，再按原路径启用或卸载。
    fn installed_link(&self, index: usize, compact: bool, live: bool, cx: &Cx) -> Stateful<Div> {
        let t = theme(cx);
        let p = &app(cx).mods.catalog.installed[index].plugin;
        let id = p.manifest.id.clone();
        let version = version_text(&p.manifest.version);
        let label = if compact {
            format!("{}   ·   v{version}", p.manifest.name)
        } else {
            trf!("已安装 v{}", version)
        };
        row()
            .id(("installed-plugin", index))
            .rounded_md()
            .min_w_0()
            .h(px(28.))
            .gap_1()
            .text_color(t.accent)
            .child(icon("check", 15.).text_color(t.accent))
            .child(div().min_w_0().truncate().child(label))
            .when(live, |r| {
                let source = p.origin.as_deref().unwrap_or(tr("本地插件"));
                let tip = format!("{}   ·   {source}", tr("定位插件"));
                r.cursor_pointer()
                    .hover(move |s| s.text_color(t.ink))
                    .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(tip.clone())).into())
                    .on_click(cx.listener(move |v, _, w, cx| v.locate_plugin(id.clone(), w, cx)))
            })
    }

    fn clear_market_query(&mut self, w: &mut Window, cx: &mut Cx) {
        self.field = Default::default();
        self.market.ui.query.clear();
        w.focus(&self.focus, cx);
        w.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn market_search(&self, direct: bool, live: bool, width: Pixels, cx: &Cx) -> Div {
        let m = &self.market;
        let t = theme(cx);
        let ready = live && m.can_explore();
        let scale = prefs(cx).ui_font_scale;
        let hint = if m.discovering && width < px(570. * scale) {
            tr("搜索插件")
        } else if width < px((if i18n::column() >= 2 { 665. } else { 500. }) * scale)
            || m.discovering
        {
            tr("搜索插件或粘贴 GitHub 地址")
        } else {
            tr("搜索名称、作者、仓库，或粘贴 GitHub 仓库地址")
        };
        let search = row()
            .flex_1()
            .min_w_0()
            .gap_2()
            .h(px(40.))
            .px(px(12.))
            .rounded(px(12.))
            .bg(t.elevated)
            .border_1()
            .border_color(if m.ui.focused { t.accent } else { t.line })
            .when(live, |d| {
                // 图标和留白也属于输入框，文字区自己的拖选处理优先。
                d.cursor_text().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|v, _, w, cx| {
                        w.focus(&v.focus, cx);
                        w.notify_text_selection_changed(&v.focus);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
            })
            .child(icon("search", 17.).text_color(if m.ui.focused { t.accent } else { t.muted }))
            .child(self.editor(hint, cx))
            .when(!self.field.value.is_empty(), |d| {
                d.child(
                    dismiss(live, t)
                        .id("market-clear")
                        .rounded_full()
                        .when(live, |b| {
                            b.tooltip(|_, cx| cx.new(|_| Tip::text(tr("清空").into())).into())
                                .on_click(cx.listener(|v, _, w, cx| v.clear_market_query(w, cx)))
                        }),
                )
            });
        let label = if m.discovering {
            tr("探索中…")
        } else if direct {
            tr("识别仓库")
        } else {
            tr("探索发现")
        };
        row()
            .gap_2()
            .child(search)
            .child(
                button(label, false, true, t)
                    .id("market-discover")
                    .h(px(40.))
                    .px(px(16.))
                    .rounded(px(11.))
                    .when(ready, |b| {
                        b.bg(t.accent)
                            .text_color(t.on_accent())
                            .cursor_pointer()
                            .active(|s| s.opacity(0.82))
                            .hover(move |s| s.bg(mix(t.accent, t.ink, 0.13)))
                            .on_click(cx.listener(|v, _, _, cx| v.explore(cx)))
                    })
                    .when(!ready && !m.discovering, |b| b.opacity(0.55)),
            )
            .when(m.discovering, |r| {
                r.child(
                    button(tr("取消"), live, false, t)
                        .id("cancel-market-search")
                        .when(live, |b| {
                            b.on_click(cx.listener(|v, _, _, cx| v.cancel_explore(cx)))
                        }),
                )
            })
    }

    fn market_filters(&self, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let m = &self.market;
        let mut filters = row().gap(px(3.)).flex_wrap();
        for (key, label) in [
            (Filter::All, tr("全部")),
            (Filter::Views, tr("视图")),
            (Filter::Scripts, tr("脚本")),
            (Filter::Themes, tr("主题")),
            (Filter::Installed, tr("已安装")),
            (Filter::Updates, tr("可更新")),
        ] {
            let count = (key == Filter::Updates).then_some(m.ui.updates);
            let selected = m.ui.filter == key;
            if count == Some(0) && !selected {
                continue;
            }
            filters = filters.child(filter_pill(label, selected, count, live, t).when(
                live && !selected,
                |b| {
                    b.on_click(cx.listener(move |v, _, w, cx| {
                        v.market.ui.filter = key;
                        if key == Filter::Updates {
                            // 数字表示全部待更新项，不让旧搜索词或收起的分区把它们藏起来。
                            v.market.ui.samples_collapsed = false;
                            v.clear_market_query(w, cx);
                        }
                        cx.notify();
                    }))
                },
            ));
        }
        // 分段整组换行；指示块和三个点击区使用同一个步长。
        let step = match i18n::column() {
            2 => 72.,
            3 => 80.,
            _ => 64.,
        } * prefs(cx).ui_font_scale;
        let pos = m.ui.sort.value();
        let mut segment = row()
            .relative()
            .flex_none()
            .rounded_full()
            .bg(t.chrome)
            .p(px(3.))
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(px(3. + step * pos))
                    .h(px(28.))
                    .w(px(step))
                    .rounded_full()
                    .bg(t.elevated)
                    .shadow_sm(),
            );
        for (key, label) in [
            (SortBy::Newest, tr("最新发布")),
            (SortBy::Updated, tr("最近更新")),
            (SortBy::Popular, tr("最热门")),
        ] {
            let active = key == m.sort_by;
            let weight = (1. - (key as usize as f32 - pos).abs()).max(0.);
            segment = segment.child(
                row()
                    .id(label)
                    .w(px(step))
                    .h(px(28.))
                    .justify_center()
                    .text_color(mix(t.muted, t.accent, weight))
                    .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(label)
                    .when(live && !active, |b| {
                        b.cursor_pointer()
                            .hover(move |s| s.text_color(t.ink))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.market.sort_by = key;
                                cx.notify();
                            }))
                    }),
            );
        }
        let desc = m.sort_order == SortOrder::Desc;
        let label = if desc {
            tr("↓ 降序")
        } else {
            tr("↑ 升序")
        };
        let ordering = button(label, live, false, t)
            .id("market-direction")
            .px(px(8.))
            .rounded_full()
            .text_color(t.ink)
            .when(live, |b| {
                b.on_click(cx.listener(move |v, _, _, cx| {
                    v.market.sort_order = if desc {
                        SortOrder::Asc
                    } else {
                        SortOrder::Desc
                    };
                    cx.notify();
                }))
            });
        row()
            .flex_wrap()
            .gap_2()
            .justify_between()
            .child(filters)
            .child(
                row()
                    .flex_none()
                    .gap_1()
                    .text_size(ui_size(12.))
                    .child(segment)
                    .child(ordering),
            )
    }

    fn market_preferences(&self, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let m = &self.market;
        let auto = app(cx).config.market_auto_refresh;
        let checkbox = row()
            .id("market-auto-refresh")
            .gap_2()
            .min_h(px(25.))
            .child(
                row()
                    .justify_center()
                    .size(px(15.))
                    .flex_none()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(t.muted)
                    .when(auto, |d| {
                        d.bg(t.accent)
                            .border_color(t.accent)
                            .child(icon("check", 13.).text_color(t.on_accent()))
                    }),
            )
            .child(tr("进入市场时自动探索与检查更新"))
            .when(live, |d| {
                d.cursor_pointer()
                    .hover(move |s| s.text_color(t.ink))
                    .on_click(cx.listener(|_, _, _, cx| {
                        let a = state(cx);
                        a.config.market_auto_refresh = !a.config.market_auto_refresh;
                        a.save();
                        cx.refresh_windows();
                    }))
            });
        let n = m.skipped.len();
        row()
            .flex_wrap()
            .gap_2()
            .text_size(ui_size(12.))
            .text_color(t.muted)
            .child(checkbox)
            .child(div().flex_1())
            .when(m.rate_limited, |r| {
                r.child(
                    badge(tr("GitHub 接口限流，已改用网页发现"), t)
                        .id("market-rate-limit")
                        .py_1()
                        .text_color(amber(t))
                        .bg(mix(t.surface, amber(t), 0.1))
                        .when(live, |d| {
                            d.tooltip(|_, cx| {
                                cx.new(|_| Tip::text(tr("部分仓库的星标数和时间可能暂缺。").into()))
                                    .into()
                            })
                        }),
                )
            })
            .when(n > 0, |r| {
                let label = if m.ui.show_skipped {
                    trf!("跳过 {} 个仓库 · 收起原因 ▴", n)
                } else {
                    trf!("跳过 {} 个仓库 · 查看原因 ▾", n)
                };
                r.child(
                    button("", live, true, t)
                        .id("market-skipped")
                        .rounded_full()
                        .h(px(27.))
                        .child(label)
                        .when(live, |b| {
                            b.on_click(cx.listener(|v, _, _, cx| {
                                v.market.ui.show_skipped = !v.market.ui.show_skipped;
                                cx.notify();
                            }))
                        }),
                )
            })
    }

    fn market_diagnostics(&self, live: bool, cx: &Cx) -> Div {
        use market::SkipReason;
        let m = &self.market;
        let t = theme(cx);
        let retry = m.skipped.iter().filter(|s| s.retryable).count();
        let ready = live && m.can_explore();
        let mut panel = section(t).gap_2().py_3().text_size(ui_size(12.)).child(
            row()
                .flex_wrap()
                .gap_2()
                .justify_between()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tr("跳过详情")),
                )
                .when(retry > 0, |r| {
                    r.child(
                        button("", ready, true, t)
                            .id("retry-skipped")
                            .h(px(28.))
                            .child(trf!("重试网络失败项 ({})", retry))
                            .when(!ready, |d| d.opacity(0.55))
                            .when(ready, |b| {
                                b.on_click(cx.listener(|v, _, _, cx| v.retry_skipped(cx)))
                            }),
                    )
                }),
        );
        for (i, skip) in m.skipped.iter().enumerate() {
            let transient = matches!(skip.reason, SkipReason::Network | SkipReason::RateLimited);
            let reason = badge(skip.reason.label(), t).when(transient, |d| {
                d.bg(mix(t.elevated, amber(t), 0.12)).text_color(amber(t))
            });
            let url = format!("https://github.com/{}", skip.repo);
            panel = panel.child(divider(t)).child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(repo_link(("skipped-repo", i), &skip.repo, url, live, t).max_w_full())
                    .child(reason)
                    .when(!skip.detail.is_empty(), |r| {
                        r.child(div().min_w_0().text_color(t.ink).child(skip.detail.clone()))
                    }),
            );
        }
        panel
    }

    fn market_guide(&self, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let guide = button(tr("打开开发指南"), live, true, t).when(live, |b| {
            b.on_click(cx.listener(|v, _, w, cx| v.open_guide(w, cx)))
        });
        let samples = button(tr("查看示例"), live, false, t).when(live, |b| {
            b.on_click(|_, _, cx| {
                cx.open_url("https://github.com/AsaMisogi/Asako-View/tree/main/plugins")
            })
        });
        let hint = tr(
            "把 plugin.toml 放在 GitHub 公开仓库根目录，提交所有入口文件。先用仓库地址识别，再添加主题 asakoview-plugin 供市场发现。",
        );
        section(t)
            .gap_2()
            .py_3()
            .child(hint)
            .child(row().gap_2().flex_wrap().child(guide).child(samples))
    }

    fn market_empty(&self, filtered: bool, direct: bool, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let m = &self.market;
        let ready = live && m.can_explore();
        let card = section(t).py(px(15.)).gap_2().text_color(t.muted);
        if m.discovering {
            return card.child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap_2()
                    .child(tr("正在连接 GitHub 探索社区插件…"))
                    .child(
                        button(tr("取消"), live, false, t)
                            .id("cancel-empty-search")
                            .when(live, |b| {
                                b.on_click(cx.listener(|v, _, _, cx| v.cancel_explore(cx)))
                            }),
                    ),
            );
        }
        let error = m.discovery_error(&self.field.value);
        let label = if error.is_some() {
            tr("重试")
        } else if direct {
            tr("识别仓库")
        } else if filtered {
            tr("清空筛选")
        } else {
            tr("探索发现")
        };
        let clear = filtered && !direct && error.is_none();
        let action = button(label, live && (clear || ready), true, t)
            .id("market-empty-action")
            .when(live && clear, |b| {
                b.on_click(cx.listener(|v, _, w, cx| {
                    v.market.ui.filter = Filter::All;
                    v.clear_market_query(w, cx);
                }))
            })
            .when(!clear && ready, |b| {
                b.on_click(cx.listener(|v, _, _, cx| v.explore(cx)))
            })
            .when(!clear && !ready, |b| b.opacity(0.55));
        if let Some(error) = error {
            return card
                .child(
                    row()
                        .justify_between()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(amber(t))
                                .child(tr("探索未完成")),
                        )
                        .child(action),
                )
                .child(div().text_size(ui_size(12.)).child(error.to_owned()));
        }
        let text = if direct {
            tr("按 Enter 识别仓库")
        } else if filtered {
            tr("没有匹配的社区插件")
        } else {
            tr("暂无社区插件，可探索 GitHub 或试用下方离线示例。")
        };
        card.child(
            row()
                .gap_2()
                .justify_between()
                .child(div().min_w_0().child(text))
                .child(action),
        )
    }

    fn market_card(
        &self,
        i: usize,
        local: Option<usize>,
        now: i64,
        live: bool,
        cx: &Cx,
    ) -> Stateful<Div> {
        let t = theme(cx);
        let m = &self.market;
        let item = &m.items[i];
        let a = app(cx);
        let generation = a.mods.generation;
        let same = local.filter(|&j| m.matches_source(j, item, cx));
        let update = same.and_then(|j| m.available(j, cx));
        // 换源必须是同一个 ID、可管理目录及更高版本，不能把另一个仓库算作普通更新。
        let switch = same.is_none()
            && local.is_some_and(|j| {
                let manifest = &a.mods.catalog.installed[j].plugin.manifest;
                manifest.id == item.id
                    && market::removable(j, cx)
                    && market::newer(&manifest.version, &item.version)
            });
        let installing = m.installing == Some(i);
        let confirm = m.confirm == Some(i);
        let ready =
            live && !m.busy && !a.safe_mode && !a.mods.loading && a.data_dir.is_some() && !confirm;
        let primary = if let Some(j) = local
            && !switch
            && update.is_none()
        {
            let id = a.mods.catalog.installed[j].plugin.manifest.id.clone();
            button(tr("定位管理"), live, false, t)
                .id(("manage-market", i))
                .when(live, |b| {
                    b.on_click(cx.listener(move |v, _, w, cx| v.locate_plugin(id.clone(), w, cx)))
                })
        } else {
            let label = if installing {
                tr("安装中…")
            } else if switch {
                tr("改用此来源")
            } else if update.is_some() {
                tr("更新")
            } else {
                tr("安装")
            };
            let is_update = update.is_some();
            button(label, ready, true, t)
                .id(("market-install", i))
                .when(!ready && !installing && !confirm, |b| b.opacity(0.55))
                .when(ready, |b| {
                    let id = item.id.clone();
                    let repo = item.repo.clone();
                    b.on_click(cx.listener(move |v, _, _, cx| {
                        if v.market.busy
                            || app(cx).mods.generation != generation
                            || app(cx).mods.loading
                            || v.market.confirm == Some(i)
                            || !v
                                .market
                                .items
                                .get(i)
                                .is_some_and(|entry| entry.id == id && entry.repo == repo)
                        {
                            return;
                        }
                        v.market.dismiss_choices();
                        v.market.dismiss_result();
                        if is_update && let Some(index) = same {
                            // 独立检查的清单可能比探索快照更新，确认和下载都使用该检查结果。
                            v.update_plugin(index, cx);
                        } else {
                            v.install_item(i, cx);
                        }
                    }))
                })
        };
        let mut title = row()
            .flex_1()
            .min_w_0()
            .flex_wrap()
            .gap(px(6.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(ui_size(14.))
                    .child(item.name.clone()),
            )
            .child(
                badge(format!("v{}", version_text(&item.version)), t)
                    .max_w(px(132.))
                    .truncate(),
            );
        for (show, label) in [
            (item.views, tr("交互视图")),
            (item.script, tr("脚本")),
            (item.theme, tr("主题")),
            (item.archived && !item.is_sample(), tr("已归档")),
        ] {
            if show {
                title = title.child(badge(label, t));
            }
        }
        if item.is_sample() {
            title = title.child(badge(tr("内置示例"), t).bg(t.soft).text_color(t.accent));
        }
        if let Some(version) = update {
            title = title.child(
                badge(trf!("可更新 v{}", version_text(version)), t)
                    .max_w(px(185.))
                    .truncate()
                    .bg(t.accent)
                    .text_color(t.on_accent()),
            );
        } else if local.is_some() {
            title = title.child(badge(tr("已安装"), t).bg(t.soft).text_color(t.accent));
        }
        let mut meta = row()
            .gap_2()
            .flex_wrap()
            .text_size(ui_size(12.))
            .text_color(t.muted)
            .when(!item.author.is_empty(), |r| {
                r.child(div().truncate().child(item.author.clone()))
                    .child("·")
            })
            .child(repo_link(("repo", i), &item.repo, item.url(), live, t).max_w_full());
        if !item.is_sample() {
            if let Some(stars) = item.stars {
                meta = meta.child("·").child(format!("★ {stars}"));
            }
            if let Some((date, tip)) = item_date(item, m.sort_by, now) {
                meta = meta.child("·").child(
                    div().id(("market-date", i)).child(date).when(live, |d| {
                        d.tooltip(move |_, cx| cx.new(|_| Tip::text(tip.clone())).into())
                    }),
                );
            }
        }
        let mut card = section(t)
            .id(("market-item", i))
            .py_3()
            .gap_2()
            .when(item.is_sample(), |d| d.bg(mix(t.elevated, t.chrome, 0.34)))
            .when(m.completed.as_ref() == Some(&item.id), |d| {
                d.border_color(mix(t.accent, t.line, m.ui.result.value()))
            })
            .when(confirm || installing, |d| d.border_color(t.accent))
            .child(
                row()
                    .gap_2()
                    .child(plugin_icon(
                        item.icon.as_deref(),
                        !item.views && !item.script,
                        t,
                    ))
                    .child(title)
                    .child(primary),
            )
            .when(!item.description.trim().is_empty(), |d| {
                d.child(div().child(item.description.clone()))
            })
            .child(meta);
        if let Some(j) = same
            && !matches!(
                m.update_status(j, cx),
                UpdateStatus::External | UpdateStatus::Local | UpdateStatus::Unknown
            )
        {
            card = card.child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .justify_between()
                    .border_t_1()
                    .border_color(t.line)
                    .pt_2()
                    .text_size(ui_size(12.))
                    .child(self.installed_link(j, false, live, cx))
                    .child(self.update_controls(j, true, live, cx)),
            );
        }
        card
    }

    pub(super) fn market_panel(&self, live: bool, width: Pixels, cx: &Cx) -> Div {
        let t = theme(cx);
        let m = &self.market;
        let installed = &app(cx).mods.catalog.installed;
        let query = self.field.value.trim();
        let repo = market::repository(query);
        let term = repo.as_deref().unwrap_or(query);
        let filter = m.ui.filter;
        let filtered = filter != Filter::All || !term.is_empty();
        let mut list = col()
            .flex_none()
            .p(px(16.))
            .gap(px(11.))
            .child(self.market_search(repo.is_some(), live, width, cx))
            .child(self.market_filters(live, cx))
            .child(self.market_preferences(live, cx))
            .when(m.ui.show_skipped && !m.skipped.is_empty(), |d| {
                d.child(self.market_diagnostics(live, cx))
            })
            .when(m.guide, |d| d.child(self.market_guide(live, cx)));

        // 一次关联本地目录。仅更新筛选要求来源也一致；未被市场收录的原来源放在末尾。
        let ids: HashMap<_, _> = installed
            .iter()
            .enumerate()
            .map(|(i, p)| (p.plugin.manifest.id.to_ascii_lowercase(), i))
            .collect();
        let mut listed = HashSet::new();
        let mut local = Vec::with_capacity(m.items.len());
        let mut community = Vec::new();
        let mut samples = Vec::new();
        let mut sample_count = 0;
        for (i, item) in m.items.iter().enumerate() {
            sample_count += usize::from(item.is_sample());
            let index = ids.get(&item.id.to_ascii_lowercase()).copied();
            local.push(index);
            let matching =
                index.filter(|&j| filter != Filter::Updates || m.matches_source(j, item, cx));
            if let Some(j) = matching {
                listed.insert(j);
            }
            let include = match filter {
                Filter::All => true,
                Filter::Views => item.views,
                Filter::Scripts => item.script,
                Filter::Themes => item.theme,
                Filter::Installed => index.is_some(),
                Filter::Updates => matching.is_some_and(|j| m.available(j, cx).is_some()),
            };
            if include && item.matches(term) {
                if item.is_sample() {
                    samples.push(i);
                } else {
                    community.push(i);
                }
            }
        }
        m.sort_indices(&mut community);
        let total = m.items.len() - sample_count;
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let heading = section_title(tr("社区插件"), community.len(), total, filtered, t).when(
            m.discovering,
            |r| {
                r.child(
                    div()
                        .w(px(64.))
                        .h(px(3.))
                        .relative()
                        .rounded_full()
                        .bg(t.line)
                        .child(
                            div()
                                .absolute()
                                .h_full()
                                .w(px(20.))
                                .left(px(m.ui.sweep * 44.))
                                .bg(t.accent)
                                .rounded_full(),
                        ),
                )
            },
        );
        list = list.child(heading);
        if community.is_empty() {
            list = list.child(self.market_empty(filtered, repo.is_some(), live, cx));
        } else {
            list = list.children(
                community
                    .into_iter()
                    .map(|i| self.market_card(i, local[i], now, live, cx)),
            );
        }

        let collapsed = m.ui.samples_collapsed;
        list = list.child(
            row()
                .mt_1()
                .gap_2()
                .flex_wrap()
                .justify_between()
                .child(
                    row()
                        .gap_2()
                        .flex_wrap()
                        .child(section_title(
                            tr("内置离线示例"),
                            samples.len(),
                            sample_count,
                            filtered,
                            t,
                        ))
                        .child(caption(t, tr("随软件自带 · 无需联网即可体验"))),
                )
                .child(
                    button(
                        if collapsed {
                            tr("展开 ▸")
                        } else {
                            tr("收起 ▾")
                        },
                        live,
                        false,
                        t,
                    )
                    .id("toggle-samples")
                    .text_size(ui_size(12.))
                    .when(live, |b| {
                        b.on_click(cx.listener(|v, _, _, cx| {
                            v.market.ui.samples_collapsed = !v.market.ui.samples_collapsed;
                            cx.notify();
                        }))
                    }),
                ),
        );
        if !collapsed {
            list = list.children(
                samples
                    .into_iter()
                    .map(|i| self.market_card(i, local[i], now, live, cx)),
            );
        }

        if matches!(filter, Filter::Installed | Filter::Updates) {
            let search = term.to_lowercase();
            let mut extra = section(t).gap_1();
            let mut count = 0;
            for (i, plugin) in installed.iter().enumerate() {
                if listed.contains(&i)
                    || (filter == Filter::Updates && m.available(i, cx).is_none())
                {
                    continue;
                }
                let p = &plugin.plugin;
                let manifest = &p.manifest;
                if !search.is_empty() {
                    let text = [
                        manifest.name.as_str(),
                        &manifest.id,
                        &manifest.description,
                        &manifest.author,
                        p.origin.as_deref().unwrap_or_default(),
                    ]
                    .join(" ")
                    .to_lowercase();
                    if !search.split_whitespace().all(|word| text.contains(word)) {
                        continue;
                    }
                }
                if count != 0 {
                    extra = extra.child(divider(t));
                }
                extra = extra.child(
                    row()
                        .gap_2()
                        .flex_wrap()
                        .justify_between()
                        .text_size(ui_size(13.))
                        .child(self.installed_link(i, true, live, cx))
                        .child(self.update_controls(i, false, live, cx)),
                );
                count += 1;
            }
            if count > 0 {
                list = list
                    .child(section_title(tr("其他已安装插件"), count, count, false, t))
                    .child(extra);
            }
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
