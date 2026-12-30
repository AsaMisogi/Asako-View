//! 纸面草稿只画本地样卡，保存前不触发阅读页面重绘，也不借用全局主题预览。
use super::*;
use config::PictureGround;
use paper::{bytes, packed};
use studio::{Hsv, hex, parse_hex};

#[derive(Clone, Copy, PartialEq)]
enum Input {
    Name,
    Paper,
    Ink,
}
pub(crate) struct Draft {
    original: PaperPreset,
    creating: bool,
    value: PaperPreset,
    history: Vec<PaperPreset>,
    checkpoint: bool,
    ink: bool,
    hsv: Hsv,
    input: Option<Input>,
    invalid: bool,
    pub(crate) dragging: Option<bool>,
}
impl Draft {
    fn new(value: PaperPreset, creating: bool) -> Self {
        Self {
            original: value.clone(),
            creating,
            hsv: Hsv::from_rgb(packed(value.paper_color)),
            value,
            history: vec![],
            checkpoint: true,
            ink: false,
            input: None,
            invalid: false,
            dragging: None,
        }
    }
    fn color(&self, ink: bool) -> u32 {
        packed(if ink {
            self.value
                .text_color
                .unwrap_or_else(|| paper::automatic(self.value.paper_color))
        } else {
            self.value.paper_color
        })
    }
    fn select(&mut self, ink: bool) {
        self.ink = ink && !self.value.auto_text_color;
        self.hsv = Hsv::from_rgb(self.color(self.ink));
        self.input = None;
        self.checkpoint = true;
        self.invalid = false;
        self.dragging = None;
    }
    fn remember(&mut self) {
        if self.checkpoint {
            self.history.push(self.value.clone());
            self.checkpoint = false;
        }
    }
    fn change(&mut self) {
        let c = self.hsv.rgb();
        if c == self.color(self.ink) {
            return;
        }
        self.remember();
        if self.ink {
            self.value.text_color = Some(bytes(rgb(c)));
        } else {
            self.value.paper_color = bytes(rgb(c));
        }
    }
    pub(super) fn pick(&mut self, hue: bool, x: f32, y: f32, start: bool) {
        if start {
            self.input = None;
            self.checkpoint = true;
            self.invalid = false;
            self.dragging = Some(hue);
        }
        if self.dragging == Some(hue) {
            self.hsv.set(hue, x, y);
            self.change();
        }
    }
    fn toggle(&mut self) {
        self.checkpoint = true;
        self.remember();
        self.value.auto_text_color = !self.value.auto_text_color;
        if !self.value.auto_text_color && self.value.text_color.is_none() {
            self.value.text_color = Some(paper::automatic(self.value.paper_color));
        }
        self.select(!self.value.auto_text_color);
    }
    fn undo(&mut self) {
        if let Some(v) = self.history.pop() {
            self.value = v;
            self.select(self.ink);
        }
    }
    fn error(&self, c: &AppConfig) -> Option<&'static str> {
        let name = self.value.name.trim();
        if self.invalid {
            return Some(tr("请输入六位色值，例如 #38704E"));
        }
        if name.is_empty() || name.chars().any(char::is_control) {
            return Some(tr("请输入预设名称"));
        }
        if name.chars().count() > 40 {
            return Some(tr("预设名称不能超过 40 个字符"));
        }
        if c.papers()
            .any(|p| p.id != self.value.id && paper::name(&p).to_lowercase() == name.to_lowercase())
        {
            return Some(tr("预设名称已存在"));
        }
        if !paper::can_save(&self.value) {
            return Some(tr("对比度低于 1.5:1，请调整颜色。"));
        }
        None
    }
}
fn button(label: &'static str, t: Theme) -> Stateful<Div> {
    row()
        .id(label)
        .flex_none()
        .px_2()
        .h(px(29.))
        .rounded(px(7.))
        .text_size(ui_size(12.))
        .cursor_pointer()
        .hover(move |s| s.bg(t.soft).text_color(t.accent))
        .child(label)
}
impl WorkspaceWindow {
    pub(super) fn paper_shortcut(&self, live: bool, cx: &Cx) -> Div {
        let p = match prefs(cx).paper_preset {
            PaperChoice::Original => None,
            PaperChoice::Preset(id) => app(cx).config.paper(id),
        };
        row()
            .gap_1()
            .min_w_0()
            .when_some(p.as_ref(), |r, p| r.child(paper::dot(p, theme(cx))))
            .child(
                action(
                    live,
                    p.as_ref()
                        .map_or_else(|| tr("原始显示").into(), paper::name),
                    if self.modal == Modal::Settings {
                        Cmd::ManagePaper(false)
                    } else {
                        Cmd::PaperMenu
                    },
                    false,
                    cx,
                )
                .max_w(px(155.))
                .truncate(),
            )
    }
    pub(super) fn paper_entry(&self, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        row()
            .flex_wrap()
            .gap_2()
            .py_2()
            .child(div().flex_1().child(tr("纸面颜色")))
            .child(self.paper_shortcut(live, cx))
            .child(
                action(live, tr("管理纸面预设…"), Cmd::ManagePaper(false), true, cx)
                    .text_color(t.accent),
            )
    }
    pub(super) fn begin_paper(
        &mut self,
        source: Option<PaperId>,
        copy: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(mut value) = app(cx).config.paper(source.unwrap_or(PaperId::White)) else {
            return;
        };
        let creating = copy || value.id.builtin().is_some();
        if creating {
            value.name = if source.is_none() {
                tr("新建纸面预设").into()
            } else {
                format!(
                    "{} · {}",
                    paper::name(&value).chars().take(32).collect::<String>(),
                    tr("副本")
                )
            };
            value.id = PaperId::fresh();
        }
        self.paper_draft = Some(Draft::new(value, creating));
        self.scroll_motion = None;
        self.settings_scroll[SettingsPage::Appearance as usize].set_offset(Default::default());
        self.focus_paper(Input::Name, w, cx);
    }
    fn focus_paper(&mut self, field: Input, w: &mut Window, cx: &mut Cx) {
        let Some(d) = &mut self.paper_draft else {
            return;
        };
        d.select(field == Input::Ink);
        let text = if field == Input::Name {
            d.value.name.clone()
        } else {
            hex(d.color(d.ink))
        };
        self.field.set(&text);
        d.input = Some(field);
        w.focus(&self.focus, cx);
        w.notify_text_input_changed(&self.focus);
        cx.notify();
    }
    pub(crate) fn paper_typing(&self) -> bool {
        self.paper_draft.as_ref().is_some_and(|d| d.input.is_some())
    }
    pub(crate) fn paper_input(&mut self) {
        if self.field.is_composing() {
            return;
        }
        let Some(d) = &mut self.paper_draft else {
            return;
        };
        let text = &self.field.value;
        if d.input == Some(Input::Name) {
            d.remember();
            d.value.name.clone_from(text);
        } else if let Some(c) = parse_hex(text) {
            d.invalid = false;
            d.hsv = Hsv::from_rgb(c);
            d.change();
        } else {
            d.invalid = true;
        }
    }
    pub(crate) fn paper_key(&mut self, k: &gpui::Keystroke, w: &mut Window, cx: &mut Cx) -> bool {
        let Some(d) = &mut self.paper_draft else {
            return false;
        };
        match k.key.as_str() {
            "escape" => self.act(Cmd::Cancel, w, cx),
            "z" if k.modifiers.control => d.undo(),
            "s" if k.modifiers.control => self.commit_paper(false, cx),
            "enter" if !d.invalid => d.select(d.ink),
            "tab" => {
                let field = match d.input {
                    Some(Input::Name) => Input::Paper,
                    Some(Input::Paper) if !d.value.auto_text_color => Input::Ink,
                    _ => Input::Name,
                };
                self.focus_paper(field, w, cx);
            }
            _ => return false,
        }
        cx.notify();
        true
    }
    // 目录与当前范围选择一起发布。只操作一个候选副本，不回滚其它窗口刚写入的配置。
    fn publish_paper(&mut self, mut next: AppConfig, apply: Option<PaperChoice>, cx: &mut Cx) {
        if app(cx).blocked() {
            return;
        }
        if !app(cx).isolated() && !app(cx).writable() {
            return self.notify(tr("设置暂时无法写入"), cx);
        }
        let scope = app(cx).routing.scope(self.entity_id);
        let result = match apply {
            Some(choice) if self.paper_manager == Some(true) => {
                let ground = match choice {
                    PaperChoice::Preset(id) => PictureGround::Paper(id),
                    PaperChoice::Original => PictureGround::Transparent,
                };
                next.set_leaf(scope, "pictures.ground", ground)
            }
            Some(choice) => next.set_leaf(scope, "paper_preset", choice),
            None => next.normalize(),
        };
        if let Err(e) = result {
            return self.notify(e.to_string(), cx);
        }
        let a = state(cx);
        let previous = std::mem::replace(&mut a.config, next);
        a.sync_preferences(&previous);
        a.save();
        self.paper_draft = None;
        self.field = Default::default();
        cx.refresh_windows();
    }
    fn commit_paper(&mut self, apply: bool, cx: &mut Cx) {
        let Some(d) = &self.paper_draft else { return };
        if self.field.is_composing() {
            return self.notify(tr("请先确认输入法候选词"), cx);
        }
        let mut c = app(cx).config.clone();
        if let Some(error) = d.error(&c) {
            return self.notify(error, cx);
        }
        let mut value = d.value.clone();
        value.name = value.name.trim().into();
        let id = value.id;
        if d.creating && c.paper(id).is_none() {
            c.paper_presets.push(value);
        } else if !d.creating
            && let Some(old) = c.paper_presets.iter_mut().find(|p| **p == d.original)
        {
            *old = value;
        } else {
            return self.notify(tr("预设已更改，请重新打开。"), cx);
        }
        self.publish_paper(c, apply.then_some(PaperChoice::Preset(id)), cx);
    }
    fn delete_paper(&mut self, id: PaperId, w: &mut Window, cx: &mut Cx) {
        let Some(value) = app(cx).config.paper(id) else {
            return;
        };
        let name = &value.name;
        let prompt = w.prompt(
            gpui::PromptLevel::Warning,
            &trf!("删除纸面预设「{}」？", name),
            Some(tr("使用它的普通窗口将恢复默认，工作区将恢复继承。")),
            &[tr("取消"), tr("删除")],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if prompt.await != Ok(1) {
                return;
            }
            let _ = this.update(cx, move |v, cx| {
                let mut next = app(cx).config.clone();
                if next.paper(id).as_ref() != Some(&value) {
                    return v.notify(tr("预设已更改，请重新打开。"), cx);
                }
                if let Err(e) = next.remove_paper(id) {
                    return v.notify(e.to_string(), cx);
                }
                v.publish_paper(next, None, cx);
            });
        })
        .detach();
    }
    pub(super) fn paper_page(&self, picture: bool, _live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        if let Some(d) = &self.paper_draft {
            return self.paper_editor(d, cx);
        }
        let c = prefs(cx);
        let current = if picture {
            match c.pictures.ground {
                PictureGround::Paper(id) => PaperChoice::Preset(id),
                _ => PaperChoice::Original,
            }
        } else {
            c.paper_preset
        };
        let head = row()
            .flex_wrap()
            .gap_2()
            .child(
                button(tr("返回"), t)
                    .on_click(cx.listener(|v, _, w, cx| v.act(Cmd::Appearance, w, cx))),
            )
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr("纸面颜色预设")),
            )
            .child(
                button(tr("新建纸面预设"), t)
                    .bg(t.accent)
                    .text_color(on_color(t.accent))
                    .on_click(cx.listener(|v, _, w, cx| v.begin_paper(None, true, w, cx))),
            );
        let mut list = section(t).gap_1();
        if !picture {
            list = list
                .child(
                    button(tr("原始显示"), t)
                        .when(current == PaperChoice::Original, |b| {
                            b.bg(t.soft).child(icon("check", 16.).text_color(t.accent))
                        })
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.publish_paper(app(cx).config.clone(), Some(PaperChoice::Original), cx)
                        })),
                )
                .child(divider(t));
        }
        for (i, p) in app(cx).config.papers().enumerate() {
            let id = p.id;
            let active = current == PaperChoice::Preset(id);
            let builtin = id.builtin().is_some();
            let k = PaperKey::preset(&p);
            let sample = div()
                .flex_none()
                .w(px(50.))
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(t.line)
                .text_center()
                .bg(k.background(t.surface))
                .text_color(rgb(packed(paper::raw_ink(&p))))
                .child("Aa");
            let item = row()
                .id(("paper-item", i))
                .flex_wrap()
                .gap_1()
                .p_1()
                .rounded_md()
                .when(active, |d| d.bg(t.soft))
                .child(
                    row()
                        .id(("paper-choice", i))
                        .min_w(px(150.))
                        .flex_1()
                        .gap_2()
                        .cursor_pointer()
                        .child(sample)
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().child(paper::name(&p)))
                                .child(caption(t, hex(packed(p.paper_color)))),
                        )
                        .when(active, |d| d.child(icon("check", 16.).text_color(t.accent)))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if app(cx).config.paper(id).is_some() {
                                v.publish_paper(
                                    app(cx).config.clone(),
                                    Some(PaperChoice::Preset(id)),
                                    cx,
                                );
                            }
                        })),
                )
                .child(
                    button(
                        if builtin {
                            tr("复制后编辑")
                        } else {
                            tr("编辑")
                        },
                        t,
                    )
                    .on_click(
                        cx.listener(move |v, _, w, cx| v.begin_paper(Some(id), builtin, w, cx)),
                    ),
                )
                .when(!builtin, |d| {
                    d.child(button(tr("复制"), t).on_click(
                        cx.listener(move |v, _, w, cx| v.begin_paper(Some(id), true, w, cx)),
                    ))
                    .child(
                        button(tr("删除"), t)
                            .on_click(cx.listener(move |v, _, w, cx| v.delete_paper(id, w, cx))),
                    )
                });
            list = list.child(item);
        }
        col()
            .gap_2()
            .p_4()
            .flex_none()
            .child(head)
            .child(caption(
                t,
                if picture {
                    tr("只改变图片衬底，不改变原图。")
                } else {
                    tr("纸面预设由所有窗口共用。选择只对当前范围生效。")
                },
            ))
            .child(list)
    }
    fn paper_field(&self, d: &Draft, field: Input, cx: &Cx) -> Div {
        let t = theme(cx);
        let focus = d.input == Some(field);
        let label = match field {
            Input::Name => tr("名称"),
            Input::Ink => tr("文字颜色"),
            Input::Paper => tr("纸面颜色"),
        };
        let value = if field == Input::Name {
            d.value.name.clone()
        } else {
            hex(d.color(field == Input::Ink))
        };
        let control = row()
            .h(px(32.))
            .flex_1()
            .min_w_0()
            .px_2()
            .rounded_md()
            .border_1()
            .border_color(if focus { t.accent } else { t.line })
            .bg(t.surface);
        row()
            .gap_2()
            .child(div().w(px(130.)).child(label))
            .when(field != Input::Name, |r| {
                r.child(brush::dot(d.color(field == Input::Ink), false, 22., t))
            })
            .child(if focus {
                control.child(self.editor(label, cx))
            } else {
                control.child(
                    row()
                        .id(label)
                        .flex_1()
                        .h_full()
                        .cursor_text()
                        .child(div().truncate().child(value))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |v, _, w, cx| {
                                v.focus_paper(field, w, cx);
                                cx.stop_propagation();
                            }),
                        ),
                )
            })
    }
    fn paper_editor(&self, d: &Draft, cx: &Cx) -> Div {
        let t = theme(cx);
        let ratio = paper::ratio(&d.value);
        let auto = d.value.auto_text_color;
        let k = PaperKey::Map {
            paper: d.value.paper_color,
            ink: paper::raw_ink(&d.value),
        };
        let sample = paper::palette(t, k);
        let p = sample.reading.unwrap();
        let preview = col()
            .flex_none()
            .p_3()
            .gap_1()
            .rounded_lg()
            .bg(sample.surface)
            .text_color(sample.ink)
            .child(
                div()
                    .text_size(ui_size(17.))
                    .child(tr("纸上有风，书中有光。")),
            )
            .child(
                row()
                    .gap_3()
                    .child(tr("正文"))
                    .child(caption(sample, tr("次文")))
                    .child(
                        div()
                            .text_color(sample.accent)
                            .underline()
                            .child(tr("链接")),
                    )
                    .child(div().bg(p.selection).child(tr("选区"))),
            )
            .child(mono(cx).bg(p.code).child("let paper = true;"))
            .child(
                row()
                    .bg(p.stripe)
                    .justify_between()
                    .child(tr("表格"))
                    .child(hex(packed(d.value.paper_color))),
            );
        let tools = row()
            .flex_wrap()
            .gap_1()
            .child(button(tr("撤销"), t).on_click(cx.listener(|v, _, _, cx| {
                if let Some(d) = &mut v.paper_draft {
                    d.undo();
                    cx.notify();
                }
            })))
            .child(button(tr("重置"), t).on_click(cx.listener(|v, _, _, cx| {
                if let Some(d) = &mut v.paper_draft {
                    d.checkpoint = true;
                    d.remember();
                    d.value = d.original.clone();
                    d.select(false);
                    cx.notify();
                }
            })))
            .child(div().flex_1())
            .child(
                button(tr("取消"), t)
                    .on_click(cx.listener(|v, _, w, cx| v.act(Cmd::Cancel, w, cx))),
            )
            .child(
                button(tr("保存"), t)
                    .bg(t.soft)
                    .on_click(cx.listener(|v, _, _, cx| v.commit_paper(false, cx))),
            )
            .child(
                button(tr("保存并使用"), t)
                    .bg(t.accent)
                    .text_color(on_color(t.accent))
                    .on_click(cx.listener(|v, _, _, cx| v.commit_paper(true, cx))),
            );
        let toggle = || {
            cx.listener(|v, _, _, cx| {
                if let Some(d) = &mut v.paper_draft {
                    d.toggle();
                    cx.notify();
                }
            })
        };
        let warning = d
            .error(&app(cx).config)
            .or_else(|| (!auto && ratio < 4.5).then(|| tr("当前对比度偏低")));
        let controls = section(t)
            .gap_2()
            .child(self.paper_field(d, Input::Name, cx))
            .child(self.paper_field(d, Input::Paper, cx))
            .child(
                row()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        button(tr("自动文字颜色"), t)
                            .child(
                                div()
                                    .ml_2()
                                    .size(px(17.))
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(t.accent)
                                    .when(auto, |b| {
                                        b.bg(t.accent).child(
                                            icon("check", 14.).text_color(on_color(t.accent)),
                                        )
                                    }),
                            )
                            .on_click(toggle()),
                    )
                    .child(caption(t, format!("{}  {:.2}:1", tr("对比度"), ratio)))
                    .when(auto, |r| {
                        r.child(caption(t, hex(packed(paper::raw_ink(&d.value)))))
                    }),
            )
            .when(!auto, |r| r.child(self.paper_field(d, Input::Ink, cx)))
            .when_some(warning, |r, msg| {
                r.child(
                    row()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            div()
                                .text_color(readable(rgb(0xcf521e), t.elevated))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(msg),
                        )
                        .when(!auto && ratio < 4.5, |r| {
                            r.child(button(tr("改用自动配色"), t).bg(t.soft).on_click(toggle()))
                        }),
                )
            })
            .child(caption(
                t,
                if d.ink {
                    tr("文字颜色")
                } else {
                    tr("纸面颜色")
                },
            ))
            .child(self.color_plane(false, d.hsv, cx))
            .child(self.color_plane(true, d.hsv, cx));
        col()
            .flex_none()
            .p_3()
            .gap_2()
            .child(tools)
            .child(controls)
            .child(preview)
            .child(caption(t, tr("只改变阅读显示，不影响保存、导出或打印。")))
    }
}

#[cfg(all(test, windows))]
pub(crate) fn exercise(
    panel: &gpui::Entity<WorkspaceWindow>,
    w: &mut Window,
    cx: &mut App,
) -> anyhow::Result<()> {
    use anyhow::ensure;
    let before = app(cx).config.clone();
    panel.update(cx, |v, cx| {
        v.act(Cmd::ManagePaper(false), w, cx);
        v.begin_paper(Some(PaperId::Green), true, w, cx);
        v.focus_paper(Input::Paper, w, cx);
    });
    test_input::draw(w, cx);
    for key in ["1", "2", "a", "b", "3", "4"] {
        w.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx);
    }
    ensure!(
        panel
            .read(cx)
            .paper_draft
            .as_ref()
            .unwrap()
            .value
            .paper_color
            == [0x12, 0xab, 0x34]
    );
    ensure!(app(cx).config == before && app(cx).theme_preview.is_none());
    test_input::shortcut(w, cx, "ctrl-z");
    let id = panel.update(cx, |v, cx| {
        let d = v.paper_draft.as_mut().unwrap();
        assert_eq!(d.value.paper_color, [210, 227, 199]);
        let id = d.value.id;
        v.commit_paper(true, cx);
        id
    });
    ensure!(app(cx).config.paper_preset == PaperChoice::Preset(id));
    test_input::draw(w, cx);
    panel.update(cx, |v, cx| {
        v.act(Cmd::ManagePaper(true), w, cx);
        v.begin_paper(None, true, w, cx);
        let d = v.paper_draft.as_mut().unwrap();
        d.toggle();
        d.value.text_color = Some([255; 3]);
        v.commit_paper(true, cx);
        assert!(v.paper_draft.is_some());
        v.paper_draft.as_mut().unwrap().value.text_color = Some([128; 3]);
        v.commit_paper(true, cx);
    });
    ensure!(app(cx).config.paper_preset == PaperChoice::Preset(id));
    ensure!(matches!(app(cx).config.pictures.ground,PictureGround::Paper(i) if i!=id));
    mods::exercise_paper_access(id, w, cx)?;
    // 只保存目录也应同步更新两处引用；重命名不能导致选择失效。
    panel.update(cx, |v, cx| {
        v.begin_paper(Some(id), false, w, cx);
        let d = v.paper_draft.as_mut().unwrap();
        d.value.name = "苔青".into();
        d.value.paper_color = [197, 225, 191];
        v.commit_paper(false, cx);
    });
    let c = &app(cx).config;
    ensure!(
        c.paper_preset == PaperChoice::Preset(id) && c.pictures.ground == PictureGround::Paper(id)
    );
    ensure!(
        c.paper(id)
            .is_some_and(|p| p.name == "苔青" && p.paper_color == [197, 225, 191])
    );
    panel.update(cx, |v, cx| {
        v.act(Cmd::Appearance, w, cx);
        v.act(Cmd::ManagePaper(false), w, cx);
        v.begin_paper(Some(id), false, w, cx);
    });
    test_input::shortcut(w, cx, "escape");
    ensure!(panel.read(cx).paper_draft.is_none());
    panel.update(cx, |v, cx| v.act(Cmd::Appearance, w, cx));
    state(cx).config = before;
    Ok(())
}
