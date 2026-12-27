//! 浏览器式图标栏。主入口在目录变化时解析一次；绘制只遍历当前页的少数按钮。
//! 紧靠右侧固定的折叠柄向左展开，鼠标不必追逐移动目标，也不改变正文高度。
use super::*;
use asakoview_core::config::ExtensionBar;
use asakoview_plugin::Catalog;

pub struct Launcher {
    index: usize,
    command: Cmd,
    mask: Option<Vec<u8>>,
}
pub fn icon_mask(d: &str) -> Vec<u8> {
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="{d}" stroke="black" stroke-width="1.8" fill="none" stroke-linecap="round" stroke-linejoin="round"/></svg>"#).into_bytes()
}
pub fn launchers(catalog: &Catalog) -> Vec<Launcher> {
    catalog
        .installed
        .iter()
        .enumerate()
        .filter(|(_, p)| p.plugin.enabled)
        .map(|(i, p)| {
            let m = &p.plugin.manifest;
            let target = m.launcher.as_deref();
            let command = if let Some(j) = m
                .views
                .iter()
                .position(|v| target.is_none_or(|s| s.strip_prefix("view:") == Some(&v.id)))
            {
                Cmd::OpenView(i, j)
            } else if let Some(j) = m
                .commands
                .iter()
                .position(|c| target.is_none_or(|s| s.strip_prefix("command:") == Some(&c.id)))
            {
                Cmd::Run(i, j)
            } else {
                Cmd::Mods
            };
            let mask = m.icon.as_deref().map(icon_mask);
            Launcher {
                index: i,
                command,
                mask,
            }
        })
        .collect()
}

#[derive(Default)]
pub struct Bar {
    // 手动展开、折叠只影响本窗，不改写全局策略。换策略时清理旧的临时状态。
    policy: ExtensionBar,
    expanded: Option<bool>,
    inside: bool,
    offset: usize,
    hide: Option<gpui::Task<()>>,
}
impl Bar {
    fn sync(&mut self, mode: ExtensionBar) {
        if self.policy != mode {
            *self = Self {
                policy: mode,
                ..Default::default()
            };
        }
    }
    pub fn toggle(&mut self, mode: ExtensionBar) {
        self.sync(mode);
        self.expanded = Some(!self.open());
        self.offset = 0;
    }
    pub(super) fn open(&self) -> bool {
        self.expanded.unwrap_or(match self.policy {
            ExtensionBar::Always | ExtensionBar::WhenAvailable => true,
            ExtensionBar::Hidden => false,
            ExtensionBar::Hover => self.inside,
        })
    }
    fn shown(&self, count: usize) -> bool {
        if self.policy == ExtensionBar::Hidden {
            return self.open();
        }
        count > 0 || self.policy == ExtensionBar::Always
    }
}
impl WorkspaceWindow {
    fn bar_hover(&mut self, inside: bool, cx: &mut Cx) {
        let bar = &mut self.extensions.bar;
        if bar.policy != ExtensionBar::Hover {
            return;
        }
        bar.hide = None;
        if inside {
            bar.inside = true;
        } else {
            // 短暂离开（例如越过按钮间隙）不折叠；慢速滑向左端图标也能稳定命中。
            bar.hide = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(230))
                    .await;
                let _ = this.update(cx, |v, cx| {
                    let bar = &mut v.extensions.bar;
                    bar.inside = false;
                    bar.expanded = None;
                    cx.notify();
                });
            }));
        }
        cx.notify();
    }

    pub fn extension_bar(&mut self, available: f32, cx: &Cx) -> (Option<Div>, f32) {
        let mods = &app(cx).mods;
        let bar = &mut self.extensions.bar;
        bar.sync(app(cx).config.extension_bar);
        let count = mods.launchers.len();
        // 固定柄 30 + 右间隔 8，至少再容纳一个主按钮；多包时另留一个翻页键。
        let minimum = if count > 1 { 98. } else { 68. };
        if !bar.shown(count) || app(cx).safe_mode || available < minimum {
            return (None, 0.);
        }
        let open = bar.open();
        let t = theme(cx);
        // 每格 30px。超出容量整体翻页，不创建上百个离屏图标和事件处理器。
        let capacity = (((available - 38.) / 30.).floor() as usize).clamp(1, 6);
        let multiple = count > capacity;
        let page = if multiple {
            capacity.saturating_sub(1).max(1)
        } else {
            capacity
        };
        if bar.offset >= count || !multiple {
            bar.offset = 0;
        }
        bar.offset = bar.offset / page * page;
        let offset = bar.offset;
        let mut strip = row()
            .id("extension-strip")
            .flex_none()
            .h(px(30.))
            .rounded(px(9.))
            .bg(if open { t.surface } else { t.chrome })
            .on_hover(cx.listener(|v, hover: &bool, _, cx| v.bar_hover(*hover, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|v, _, w, cx| {
                    cx.stop_propagation();
                    v.act(Cmd::Mods, w, cx)
                }),
            );
        let mut n = 1;
        if open && count == 0 {
            n += 1;
            strip = strip.child(self.button_in(
                anim::IconId("extensions", "plus", 0),
                tr("插件与 Mod"),
                Cmd::Mods,
                false,
                cx,
            ));
        }
        if open {
            let generation = mods.generation;
            for item in mods.launchers.iter().skip(offset).take(page) {
                n += 1;
                let i = item.index;
                let plugin = &mods.catalog.installed[i];
                let m = &plugin.plugin.manifest;
                let mut command = item.command;
                let mut active = false;
                let mut available = true;
                let hint = match command {
                    Cmd::OpenView(_, j) => {
                        let view = &m.views[j];
                        let key = format!("{}/{}", m.id, view.id);
                        active = self.main_surface(cx).is_some_and(|(_, k)| k == key)
                            || self.extensions.side.as_ref() == Some(&key);
                        &view.title
                    }
                    Cmd::Run(_, j) => {
                        let c = &m.commands[j];
                        available = self.nav.reading().is_some() || !m.requires_document(c);
                        &c.title
                    }
                    _ if plugin.theme().is_some() => {
                        let swatch = plugin.theme().unwrap();
                        command = theme_command(&swatch.id, cx);
                        active = active_theme(cx, prefs(cx)).id == swatch.id;
                        &swatch.name
                    }
                    _ => &m.name,
                };
                let hint = if !available {
                    format!("{} · {}", hint, tr("请先打开文档"))
                } else if hint == &m.name {
                    hint.clone()
                } else {
                    format!("{} · {hint}", m.name)
                };
                let mut button = row()
                    .id(("extension-launch", i))
                    .size(px(30.))
                    .flex_none()
                    .justify_center()
                    .rounded(px(7.))
                    .when(active, |r| r.bg(t.soft))
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(hint.clone())).into())
                    .when(!available, |r| r.opacity(0.44))
                    .when(available, |r| {
                        r.cursor_pointer()
                            .hover(move |r| r.bg(t.line))
                            .active(move |r| r.bg(mix(t.accent, t.line, 0.6)))
                            .on_click(cx.listener(move |v, _, w, cx| {
                                if app(cx).mods.generation == generation {
                                    v.act(command, w, cx);
                                }
                            }))
                    });
                let color = if active { t.accent } else { t.ink };
                if let Some(mask) = &item.mask {
                    button = button.child(gpui::svg().data(mask).size(px(18.)).text_color(color));
                } else if let Some(swatch) =
                    plugin.theme().filter(|_| matches!(command, Cmd::Theme(_)))
                {
                    button = button.child(
                        row()
                            .size(px(16.))
                            .child(
                                div()
                                    .w(px(8.))
                                    .h_full()
                                    .rounded_l_full()
                                    .bg(rgb(swatch.colors[7])),
                            )
                            .child(
                                div()
                                    .w(px(8.))
                                    .h_full()
                                    .rounded_r_full()
                                    .bg(rgb(swatch.colors[0]))
                                    .border_1()
                                    .border_color(t.line),
                            ),
                    );
                } else {
                    let letter = m.name.trim().chars().next().unwrap_or('?').to_string();
                    button = button.child(
                        row()
                            .size(px(20.))
                            .rounded(px(6.))
                            .justify_center()
                            .bg(t.soft)
                            .text_color(t.accent)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.))
                            .child(letter),
                    );
                }
                if app(cx).extensions_test && i == 0 {
                    button = button
                        .relative()
                        .child(self.probe_exact(crate::smoke::LAUNCH));
                }
                strip = strip.child(button);
            }
            if multiple {
                n += 1;
                strip = strip.child(
                    row()
                        .id("more-extensions")
                        .size(px(30.))
                        .justify_center()
                        .cursor_pointer()
                        .rounded_md()
                        .hover(move |r| r.bg(t.line))
                        .active(move |r| r.bg(mix(t.accent, t.line, 0.6)))
                        .child(icon("next", 14.))
                        .tooltip(move |_, cx| {
                            cx.new(|_| {
                                Tip::text(format!(
                                    "{} · {} / {}",
                                    tr("更多扩展"),
                                    offset / page + 1,
                                    count.div_ceil(page)
                                ))
                            })
                            .into()
                        })
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.extensions.bar.offset = if offset + page >= count {
                                0
                            } else {
                                offset + page
                            };
                            cx.notify();
                        })),
                );
            }
        }
        strip = strip.child(
            self.button_in(
                anim::IconId("extensions", if open { "next" } else { "prev" }, 0),
                if open {
                    tr("收起扩展栏 · 右键管理")
                } else {
                    tr("展开扩展栏 · 右键管理")
                },
                Cmd::FoldExtensions,
                open,
                cx,
            )
            .when(app(cx).extensions_test, |b| {
                b.relative().child(self.probe_exact(crate::smoke::FOLD))
            }),
        );
        let width = if multiple && open {
            30. * (page + 2) as f32
        } else {
            30. * n as f32
        };
        (
            Some(
                row()
                    .flex_none()
                    .w(px(width + 8.))
                    .child(strip.w(px(width)).justify_end()),
            ),
            width + 8.,
        )
    }
}

#[test]
fn policy_and_temporary_fold() {
    let mut bar = Bar::default();
    assert!(!bar.shown(0) && bar.shown(1) && bar.open());
    bar.toggle(ExtensionBar::WhenAvailable);
    assert!(!bar.open() && bar.shown(1));
    bar.sync(ExtensionBar::Always);
    assert!(bar.shown(0) && bar.open());
    bar.sync(ExtensionBar::Hover);
    assert!(!bar.open());
    bar.inside = true;
    assert!(bar.open());
    bar.sync(ExtensionBar::Hidden);
    assert!(!bar.shown(2));
    bar.toggle(ExtensionBar::Hidden);
    assert!(bar.open() && bar.shown(2));
}
