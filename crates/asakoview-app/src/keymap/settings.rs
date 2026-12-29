//! 设置页沿用原有外框和滚动容器。按组只创建当前十余行，不在阅读帧构造键位表。
use super::*;
type Cx<'a> = Context<'a, WorkspaceWindow>;

#[derive(Default)]
pub(crate) struct ShortcutUi {
    group: usize,
    recording: Option<&'static Binding>,
    error: Option<String>,
}
impl ShortcutUi {
    pub(crate) fn cancel(&mut self) {
        self.recording = None;
        self.error = None;
    }
}

fn conflict(config: &AppConfig, target: &Binding, key: &str) -> Option<&'static str> {
    if key.is_empty() {
        return None;
    }
    if let Some(other) = bindings()
        .find(|b| b.id != target.id && b.scope & target.scope != 0 && b.value(config) == key)
    {
        return Some(tr(other.label));
    }
    // 普通窗口和每个工作区都用全局命令，不能覆盖另一个工作区的图片翻页键。
    if target.scope & PHOTO != 0
        && std::iter::once(&config.ordinary)
            .chain(config.workspaces.iter().map(|w| &w.prefs))
            .any(|p| p.pictures.keys.iter().any(|s| s == key))
    {
        return Some(tr("图片翻页"));
    }
    None
}

impl WorkspaceWindow {
    fn set_shortcut(&mut self, target: &'static Binding, key: String, cx: &mut Cx) {
        if let Some(usage) = conflict(&app(cx).config, target, &key) {
            self.shortcut_ui.recording = Some(target);
            self.picture_binding = None;
            self.shortcut_ui.error = Some(trf!(
                "{} 已用于「{usage}」，请换一个键",
                [usage],
                display(&key)
            ));
            cx.notify();
            return;
        }
        let a = state(cx);
        if key == target.default {
            a.config.shortcuts.remove(target.id);
        } else {
            a.config.shortcuts.insert(target.id.into(), key);
        }
        self.shortcut_ui.cancel();
        self.picture_binding = None;
        sync(&a.config);
        a.save();
        cx.refresh_windows();
    }

    pub(crate) fn capture_shortcut(&mut self, e: &KeyDownEvent, cx: &mut Cx) -> bool {
        if self.modal != Modal::Settings || self.settings_page != SettingsPage::Shortcuts {
            return false;
        }
        let Some(target) = self.shortcut_ui.recording else {
            return false;
        };
        let k = &e.keystroke;
        if e.is_held
            || matches!(
                k.key.as_str(),
                "" | "control" | "shift" | "alt" | "platform"
            )
        {
            return true;
        }
        let key = chord(&k.modifiers, &k.key);
        match key.as_str() {
            "escape" => self.shortcut_ui.cancel(),
            "backspace" => self.set_shortcut(target, String::new(), cx),
            // Enter / Tab 是表单操作，不应在搜索、改名、保存确认时变成文档命令。
            "enter" | "tab" | "shift+tab" | "alt+f4" | "alt+tab" | "alt+space" | "ctrl+escape"
            | "ctrl+shift+escape" | "ctrl+alt+delete" => {
                self.shortcut_ui.error = Some(tr("这是系统或输入保留键，请换一个组合。").into());
            }
            _ if k.modifiers.platform || e.prefer_character_input => {
                self.shortcut_ui.error = Some(tr("这是系统或输入保留键，请换一个组合。").into());
            }
            _ => self.set_shortcut(target, key, cx),
        }
        cx.notify();
        true
    }
    fn reset_shortcuts(&mut self, w: &mut Window, cx: &mut Cx) {
        self.shortcut_ui.cancel();
        self.picture_binding = None;
        let answer = w.prompt(
            gpui::PromptLevel::Warning,
            tr("还原全部命令快捷键？"),
            Some(tr("各工作区的图片翻页键和滚轮设置将保留。")),
            &[tr("取消"), tr("还原")],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(1) {
                let _ = this.update(cx, |_, cx| {
                    let a = state(cx);
                    a.config.shortcuts.clear();
                    sync(&a.config);
                    a.save();
                    cx.refresh_windows();
                });
            }
        })
        .detach();
    }

    pub(crate) fn shortcut_page(&self, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let ui = &self.shortcut_ui;
        let config = &app(cx).config;
        let mut groups = row().flex_wrap().gap_1();
        for (i, (name, _)) in GROUPS.iter().enumerate() {
            let active = ui.group == i;
            groups = groups.child(
                row()
                    .id(("shortcut-group", i))
                    .px_2()
                    .h(px(29.))
                    .rounded(px(7.))
                    .text_size(ui_size(12.))
                    .text_color(if active { t.accent } else { t.muted })
                    .when(active, |r| r.bg(t.soft).font_weight(FontWeight::SEMIBOLD))
                    .when(live, |r| {
                        r.cursor_pointer()
                            .hover(move |s| s.bg(t.chrome).text_color(t.accent))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.shortcut_ui = ShortcutUi {
                                    group: i,
                                    ..Default::default()
                                };
                                v.picture_binding = None;
                                cx.notify();
                            }))
                    })
                    .child(tr(name)),
            );
        }
        let mut card = col()
            .flex_none()
            .rounded(px(12.))
            .border_1()
            .border_color(t.line)
            .bg(t.elevated)
            .px_3();
        if GROUPS[ui.group].1.first().is_some_and(|b| b.scope == PHOTO) {
            card = card.child(
                self.picture_bindings(live, cx)
                    .py_2()
                    .border_b_1()
                    .border_color(t.line),
            );
        }
        for (i, b) in GROUPS[ui.group].1.iter().enumerate() {
            if b.id == "remove" {
                // 两处 Delete 的作用完全不同，必须在视觉上隔开。
                card = card.child(
                    row()
                        .h(px(36.))
                        .border_t_1()
                        .border_color(t.line)
                        .text_size(ui_size(12.))
                        .text_color(t.accent)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tr("批量编辑")),
                );
            }
            let value = b.value(config);
            let changed = value != b.default;
            let active = ui.recording.is_some_and(|item| item.id == b.id);
            let key = if active {
                tr("请按键…").into()
            } else if value.is_empty() {
                tr("未设置").into()
            } else {
                display(value)
            };
            let mut line = row()
                .flex_none()
                .min_h(px(43.))
                .gap_2()
                .py_1()
                .when(i > 0, |r| r.border_t_1().border_color(t.line))
                .child(div().flex_1().min_w_0().child(tr(b.label)))
                .child(
                    row()
                        .id(("shortcut-key", i))
                        .min_w(px(108.))
                        .min_h(px(29.))
                        .px_2()
                        .justify_center()
                        .rounded(px(7.))
                        .border_1()
                        .border_color(if active { t.accent } else { t.line })
                        .bg(if active || changed { t.soft } else { t.surface })
                        .text_color(if active || changed { t.accent } else { t.ink })
                        .text_size(ui_size(12.))
                        .when(live, |r| {
                            r.cursor_pointer()
                                .hover(move |s| s.border_color(t.accent))
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.picture_binding = None;
                                    v.shortcut_ui.cancel();
                                    v.shortcut_ui.recording = (!active).then_some(b);
                                    w.focus(&v.focus, cx);
                                    cx.notify();
                                }))
                        })
                        .child(key),
                )
                .child(
                    row()
                        .id(("shortcut-reset", i))
                        .justify_center()
                        .min_w(px(56.))
                        .min_h(px(28.))
                        .text_size(ui_size(12.))
                        .text_color(t.muted)
                        .rounded(px(6.))
                        .when(changed, |r| {
                            r.child(tr("还原")).when(live, |r| {
                                r.cursor_pointer()
                                    .hover(move |s| s.bg(t.soft).text_color(t.accent))
                                    .tooltip(move |_, cx| {
                                        cx.new(|_| Tip::text(display(b.default))).into()
                                    })
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.set_shortcut(b, b.default.into(), cx)
                                    }))
                            })
                        }),
                );
            if active && let Some(error) = &ui.error {
                line = line.flex_wrap().child(
                    div()
                        .w_full()
                        .text_size(ui_size(12.))
                        .text_color(t.accent)
                        .child(error.clone()),
                );
            }
            card = card.child(line);
        }
        col().px_4().pt_3().gap_2().flex_none()
            .child(row().gap_2().justify_between()
                .child(div().flex_1().min_w_0().text_size(ui_size(12.)).text_color(t.muted)
                    .child(tr("点击键位后按新组合，退格清空，Esc 取消。命令快捷键在所有窗口生效。")))
                .child(row().id("reset-shortcuts").px_2().min_h(px(28.)).rounded(px(6.)).text_size(ui_size(12.))
                    .text_color(t.muted).child(tr("全部还原"))
                    .when(config.shortcuts.is_empty(), |r| r.opacity(0.5))
                    .when(live && !config.shortcuts.is_empty(), |r| r.cursor_pointer()
                        .hover(move |s| s.bg(t.soft).text_color(t.accent))
                        .on_click(cx.listener(|v, _, w, cx| v.reset_shortcuts(w, cx))))))
            .child(groups).child(card)
    }
}

/// 使用已存在的隐藏 GPUI 真窗，验证录制优先于旧命令，冲突不会覆盖原设置。
#[cfg(all(test, windows))]
pub(crate) fn exercise(
    panel: &gpui::Entity<WorkspaceWindow>,
    w: &mut Window,
    cx: &mut App,
) -> anyhow::Result<()> {
    use anyhow::ensure;
    let print = bindings().find(|b| b.id == "print").unwrap();
    panel.update(cx, |v, cx| {
        v.act(Cmd::Shortcuts, w, cx);
        v.shortcut_ui.recording = Some(print);
        w.focus(&v.focus, cx);
    });
    test_input::draw(w, cx);
    test_input::shortcut(w, cx, "ctrl-o");
    ensure!(panel.read(cx).shortcut_ui.error.is_some());
    ensure!(print.value(&app(cx).config) == "ctrl+p");
    test_input::shortcut(w, cx, "ctrl-shift-p");
    ensure!(print.value(&app(cx).config) == "ctrl+shift+p");
    ensure!(hint("Ctrl+P").as_ref() == "Ctrl+Shift+P");
    panel.update(cx, |v, _| v.shortcut_ui.recording = Some(print));
    test_input::shortcut(w, cx, "escape");
    ensure!(
        panel.read(cx).modal == Modal::Settings && panel.read(cx).shortcut_ui.recording.is_none()
    );
    panel.update(cx, |v, cx| v.set_shortcut(print, print.default.into(), cx));
    ensure!(!app(cx).config.shortcuts.contains_key("print"));
    Ok(())
}

#[test]
fn f2_is_local_to_the_focused_cell() {
    let file = bindings().find(|b| b.id == "rename_file").unwrap();
    let cell = bindings().find(|b| b.id == "edit_cell").unwrap();
    assert_eq!((file.default, cell.default), ("f2", "f2"));
    assert_eq!(file.scope & cell.scope, 0);
    let mut c = AppConfig::default();
    c.shortcuts.insert(file.id.into(), "ctrl+r".into());
    sync(&c);
    for scope in [FILE_DOC, PHOTO, EDITOR, BATCH] {
        assert_eq!(lookup("f2", scope), None);
        assert_eq!(lookup("ctrl+r", scope), Some("f2"));
    }
    assert_eq!(lookup("f2", CELL), Some("f2"));
    sync(&AppConfig::default());
}

#[test]
fn defaults_are_unique_in_each_context() {
    let mut ids = HashSet::new();
    let config = AppConfig::default();
    for b in bindings() {
        assert!(ids.insert(b.id));
        let k = stroke(b.default);
        assert_eq!(chord(&k.modifiers, &k.key), b.default);
        assert_eq!(conflict(&config, b, b.default), None, "{}", b.id);
    }
}

#[test]
fn picture_conflicts_include_other_workspaces_but_not_batch_or_keyboard_navigation() {
    let mut config = AppConfig::default();
    config.add_workspace("漫画", vec![]);
    config
        .set_leaf(Some("漫画"), "pictures.keys.2", "ctrl+j")
        .unwrap();
    let item = |id: &str| bindings().find(|b| b.id == id).unwrap();
    assert!(conflict(&config, item("print"), "ctrl+j").is_some());
    assert!(conflict(&config, item("recycle"), "ctrl+s").is_some());
    assert_eq!(conflict(&config, item("recycle"), "delete"), None);
    assert_eq!(conflict(&config, item("up"), "ctrl+j"), None);
}
