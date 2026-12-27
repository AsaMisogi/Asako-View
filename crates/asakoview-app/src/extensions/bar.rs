//! 浏览器式图标栏。主入口在目录变化时解析一次；绘制只遍历当前页的少数按钮。
//! 只分配一条竖栏，折叠柄固定在窗口边缘，不影响独立扩展内容面板。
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
    use asakoview_plugin::ContributionTarget::*;
    catalog
        .bar_entries()
        .filter_map(|(i, target)| {
            let m = &catalog.installed[i].plugin.manifest;
            let command = match target {
                View(id) => Cmd::OpenView(i, m.views.iter().position(|v| v.id == id)?),
                Command(id) => Cmd::Run(i, m.commands.iter().position(|v| v.id == id)?),
            };
            Some(Launcher {
                index: i,
                command,
                mask: m.icon.as_deref().map(icon_mask),
            })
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

    /// 折叠时留下边缘可命中的整条窄轨，Hover 模式移入任意高度即可唤醒。
    pub fn launcher_span(&mut self, cx: &Cx) -> f32 {
        let a = app(cx);
        let immersive = self.immersive_view(cx);
        let bar = &mut self.extensions.bar;
        bar.sync(prefs(cx).extension_bar);
        if !bar.shown(a.mods.launchers.len())
            || a.safe_mode
            || self.frame.bare
            || self.frame.tiny
            || immersive
        {
            return 0.;
        }
        if bar.open() { 38. } else { 14. }
    }
    pub fn extension_bar(&mut self, cx: &Cx) -> Option<Div> {
        let b = self.chrome.launcher?;
        let mods = &app(cx).mods;
        let bar = &mut self.extensions.bar;
        let count = mods.launchers.len();
        let open = bar.open();
        let t = theme(cx);
        let left = prefs(cx).extension_bar_side == config::DockSide::Left;
        let capacity = (((b.h - 42.) / 34.).floor() as usize).max(1);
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
        let mut strip = col()
            .absolute()
            .top(px(b.y))
            .left(px(b.x))
            .w(px(b.w))
            .h(px(b.h))
            .id("extension-strip")
            .items_center()
            .occlude()
            .overflow_hidden()
            .py(px(4.))
            .gap(px(4.))
            .bg(if open { t.surface } else { t.chrome })
            .when(left, |d| d.border_r_1())
            .when(!left, |d| d.border_l_1())
            .border_color(t.line)
            .on_hover(cx.listener(|v, hover: &bool, _, cx| v.bar_hover(*hover, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|v, _, w, cx| {
                    cx.stop_propagation();
                    v.act(Cmd::Mods, w, cx)
                }),
            );
        if open && count == 0 {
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
                let i = item.index;
                let plugin = &mods.catalog.installed[i];
                let m = &plugin.plugin.manifest;
                let command = item.command;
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
                strip = strip.child(
                    row()
                        .id("more-extensions")
                        .size(px(30.))
                        .justify_center()
                        .cursor_pointer()
                        .rounded_md()
                        .hover(move |r| r.bg(t.line))
                        .active(move |r| r.bg(mix(t.accent, t.line, 0.6)))
                        .child(icon("down", 14.))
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
        strip = strip.child(div().flex_1()).child(
            self.button_in(
                anim::IconId("extensions", if open != left { "next" } else { "prev" }, 0),
                if open {
                    tr("收起扩展栏 · 右键管理")
                } else {
                    tr("展开扩展栏 · 右键管理")
                },
                Cmd::FoldExtensions,
                open,
                cx,
            )
            .w(px(b.w.min(30.)))
            .when(app(cx).extensions_test, |b| {
                b.relative().child(self.probe_exact(crate::smoke::FOLD))
            }),
        );
        Some(div().absolute().inset_0().child(strip))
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

/// 用仓库中真正的清单校验入口解析；可用 ASAKO_EHENTAI_MANIFEST 追加外部插件，仅读取清单。
#[test]
fn installed_launchers_follow_activation_and_manifest() -> anyhow::Result<()> {
    let mut catalog = Catalog::discover(
        &[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")],
        &[],
    );
    for i in &mut catalog.installed {
        i.plugin.enabled = true;
        i.plugin.pending = false;
    }
    let ids = launchers(&catalog)
        .iter()
        .map(|l| catalog.installed[l.index].plugin.manifest.id.clone())
        .collect::<Vec<_>>();
    for id in ["orbit", "pulse", "draft"] {
        assert!(ids.iter().any(|v| v == id), "{ids:?}");
    }
    assert!(
        catalog
            .installed
            .iter()
            .any(|i| i.plugin.manifest.id == "matcha-paper-theme")
    );
    assert!(!ids.iter().any(|v| v == "matcha-paper-theme"));
    for i in &mut catalog.installed {
        i.plugin.pending = true;
    }
    assert!(launchers(&catalog).is_empty());
    for i in &mut catalog.installed {
        i.plugin.pending = false;
        i.plugin.enabled = false;
    }
    assert!(launchers(&catalog).is_empty());
    if let Some(file) = std::env::var_os("ASAKO_EHENTAI_MANIFEST") {
        let m = toml::from_str::<asakoview_plugin::manifest::Manifest>(&std::fs::read_to_string(
            file,
        )?)?;
        assert!(
            matches!(asakoview_plugin::manifest::resolve_bar_entry(&m), Some(asakoview_plugin::ContributionTarget::View(id)) if id=="library")
        );
    }
    Ok(())
}
