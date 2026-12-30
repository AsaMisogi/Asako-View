//! 外观工作室。草稿归设置窗口持有，全局只借用它的显示色；编辑期间不触碰配置。
//! 与共享偏好交互只有保存、确认删除两处，窗口销毁只释放预览，绝不回滚别的偏好。
use super::*;
use config::CustomTheme;
mod exchange;
mod picker;
pub(crate) use picker::Hsv;

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Name,
    Hex(usize),
}
#[derive(Clone, Copy)]
enum Start {
    New,
    Edit,
    Copy,
    Rename,
}

pub(crate) struct Draft {
    original: CustomTheme,
    value: CustomTheme,
    pub dark: bool,
    slot: usize,
    hsv: Hsv,
    input: Option<Field>,
    invalid: bool,
    history: Vec<(CustomTheme, bool, usize)>,
    // 一次按下到抬起只记一个撤销点；聚焦输入框到切换焦点同理。
    checkpoint: bool,
    dragging: Option<bool>,
}
impl Draft {
    fn new(value: CustomTheme, dark: bool) -> Self {
        let hsv = Hsv::from_rgb(if dark { value.dark[7] } else { value.light[7] });
        Self {
            original: value.clone(),
            value,
            dark,
            slot: 7,
            hsv,
            input: None,
            invalid: false,
            history: vec![],
            checkpoint: true,
            dragging: None,
        }
    }
    pub(crate) fn end_drag(&mut self) {
        self.dragging = None;
    }
    fn face(&self) -> [u32; 9] {
        if self.dark {
            self.value.dark
        } else {
            self.value.light
        }
    }
    fn face_mut(&mut self) -> &mut [u32; 9] {
        if self.dark {
            &mut self.value.dark
        } else {
            &mut self.value.light
        }
    }
    fn select(&mut self, slot: usize) {
        self.slot = slot;
        self.input = None;
        self.invalid = false;
        self.checkpoint = true;
        self.dragging = None;
        self.hsv = Hsv::from_rgb(self.face()[slot]);
    }
    fn remember(&mut self) {
        if self.checkpoint {
            self.history
                .push((self.value.clone(), self.dark, self.slot));
            self.checkpoint = false;
        }
    }
    fn change(&mut self, color: u32) {
        let i = self.slot;
        if color != self.face()[i] {
            self.remember();
            self.face_mut()[i] = color;
        }
    }
    fn undo(&mut self) {
        if let Some((value, dark, slot)) = self.history.pop() {
            self.value = value;
            self.dark = dark;
            self.select(slot);
        }
    }
    fn reset(&mut self, slot: Option<usize>) {
        self.select(slot.unwrap_or(self.slot));
        let initial = if self.dark {
            self.original.dark
        } else {
            self.original.light
        };
        if let Some(i) = slot {
            self.change(initial[i]);
        } else if self.face() != initial {
            self.remember();
            *self.face_mut() = initial;
        }
        self.select(self.slot);
    }
    fn type_text(&mut self, text: &str) {
        match self.input {
            Some(Field::Name) if self.value.name != text => {
                self.remember();
                self.value.name = text.to_owned();
            }
            Some(Field::Hex(_)) => {
                if let Some(color) = parse_hex(text) {
                    self.invalid = false;
                    self.hsv = Hsv::from_rgb(color);
                    self.change(color);
                } else {
                    self.invalid = true;
                }
            }
            _ => {}
        }
    }
}
pub(super) fn parse_hex(text: &str) -> Option<u32> {
    let text = text.trim();
    let digits = text.strip_prefix('#').unwrap_or(text);
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}
pub(super) fn hex(color: u32) -> String {
    format!("#{color:06X}")
}

/// 修改目录按 ID 处理；删除时只清除真正指向此 ID 的覆盖。继承者不要固定成宣纸。
fn remove_family(config: &mut AppConfig, id: &str) -> anyhow::Result<()> {
    config.custom_themes.retain(|v| v.id != id);
    let names: Vec<_> = config.workspaces.iter().map(|w| w.name.clone()).collect();
    for name in names {
        let scope = Some(name.as_str());
        if config.is_overridden(scope, "theme_id") && config.prefs(scope).theme_id == id {
            config.clear_override(scope, "theme_id")?;
        }
        for key in [id.to_string(), format!("{id}@dark")] {
            config.revert_section(scope, &format!("syntax_colors.{key}"))?;
        }
    }
    if config.theme_id == id {
        choose_theme(config, None, config::DEFAULT_THEME_ID)?;
    }
    config.syntax_colors.remove(id);
    config.syntax_colors.remove(&format!("{id}@dark"));
    config.normalize()
}
fn save_family(
    config: &mut AppConfig,
    scope: Option<&str>,
    value: CustomTheme,
) -> anyhow::Result<()> {
    anyhow::ensure!(value.valid(), tr("请填写主题名称"));
    let id = value.id.clone();
    if let Some(old) = config.custom_themes.iter_mut().find(|t| t.id == id) {
        // 编辑或重命名不等于选择：尤其不能将继承中的工作区意外钉住。
        *old = value;
        Ok(())
    } else {
        config.custom_themes.push(value);
        choose_theme(config, scope, &id)
    }
}

impl WorkspaceWindow {
    fn start_studio(&mut self, start: Start, key: &str, w: &mut Window, cx: &mut Cx) {
        if app(cx).theme_preview.is_some() {
            return self.notify(tr("请先保存或取消另一窗口中的主题草稿"), cx);
        }
        let resolved = active_theme(cx, prefs(cx));
        let dark = resolved.is_dark;
        let value = match start {
            Start::New => CustomTheme::new(
                tr("我的配色").into(),
                resolved.family.light,
                resolved.family.dark,
            ),
            _ => {
                let Some(t) = app(cx).config.custom_themes.iter().find(|t| t.id == key) else {
                    return;
                };
                if matches!(start, Start::Copy) {
                    CustomTheme::new(format!("{} · {}", t.name, tr("副本")), t.light, t.dark)
                } else {
                    t.clone()
                }
            }
        };
        state(cx).theme_revision += 1;
        state(cx).theme_preview = Some(ThemePreview {
            owner: self.entity_id,
            family: ThemeFamily::custom(&value),
            dark,
        });
        self.studio = Some(Draft::new(value, dark));
        self.ui.studio_face = anim::Tween::at(f32::from(dark));
        self.scroll_motion = None;
        self.settings_scroll[SettingsPage::Appearance as usize].set_offset(Default::default());
        if !matches!(start, Start::Edit) {
            self.focus_studio(Field::Name, w, cx);
        }
        self.preview_studio(cx);
    }

    /// 指针事件只搬运两个定长数组。GPUI 在下一帧前合并刷新请求，不排队保存、不重建目录。
    fn preview_studio(&self, cx: &mut Cx) {
        let Some(d) = &self.studio else { return };
        let a = state(cx);
        if let Some(p) = &mut a.theme_preview
            && p.owner == self.entity_id
        {
            if p.family.light != d.value.light || p.family.dark != d.value.dark || p.dark != d.dark
            {
                p.family.light = d.value.light;
                p.family.dark = d.value.dark;
                p.dark = d.dark;
                a.theme_revision += 1;
            }
            p.family.name.clone_from(&d.value.name);
            cx.refresh_windows();
        }
    }
    pub(crate) fn stop_studio(&mut self, cx: &mut App) {
        if self.studio.take().is_none() {
            return;
        }
        self.field = Default::default();
        let a = state(cx);
        if a.theme_preview
            .as_ref()
            .is_some_and(|p| p.owner == self.entity_id)
        {
            a.theme_preview = None;
            a.theme_revision += 1;
            cx.refresh_windows();
        }
    }
    pub(crate) fn studio_typing(&self) -> bool {
        self.studio.as_ref().is_some_and(|d| d.input.is_some())
    }
    pub(crate) fn studio_input(&mut self, cx: &mut Cx) {
        if self.field.is_composing() {
            return;
        }
        if let Some(d) = &mut self.studio
            && d.input.is_some()
        {
            d.type_text(&self.field.value);
            self.preview_studio(cx);
        }
    }
    fn focus_studio(&mut self, field: Field, w: &mut Window, cx: &mut Cx) {
        let Some(d) = &mut self.studio else { return };
        let text = match field {
            Field::Name => d.value.name.clone(),
            Field::Hex(slot) => {
                d.select(slot);
                hex(d.face()[slot])
            }
        };
        d.input = Some(field);
        d.invalid = false;
        d.checkpoint = true;
        self.field.set(&text);
        w.focus(&self.focus, cx);
        w.notify_text_input_changed(&self.focus);
        cx.notify();
    }
    pub(crate) fn studio_key(&mut self, k: &gpui::Keystroke, w: &mut Window, cx: &mut Cx) -> bool {
        let Some(d) = &mut self.studio else {
            return false;
        };
        match k.key.as_str() {
            "escape" => self.stop_studio(cx),
            "z" if k.modifiers.control => {
                d.undo();
                self.preview_studio(cx);
            }
            "s" if k.modifiers.control => self.commit_studio(cx),
            "enter" if d.invalid => self.notify(tr("请输入六位色值，例如 #38704E"), cx),
            "enter" => {
                d.select(d.slot);
                cx.notify();
            }
            "tab" => {
                let pos = match d.input {
                    Some(Field::Hex(i)) => i + 1,
                    _ => 0,
                };
                let next = (pos + if k.modifiers.shift { 9 } else { 1 }) % 10;
                self.focus_studio(
                    if next == 0 {
                        Field::Name
                    } else {
                        Field::Hex(next - 1)
                    },
                    w,
                    cx,
                );
            }
            _ => return false,
        }
        true
    }
    fn commit_studio(&mut self, cx: &mut Cx) {
        let Some(d) = &self.studio else { return };
        if d.invalid {
            return self.notify(tr("请输入六位色值，例如 #38704E"), cx);
        }
        if self.field.is_composing() || app(cx).blocked() {
            return;
        }
        if !app(cx).isolated() && !app(cx).writable() {
            return self.notify(tr("设置暂时无法写入，请先导出主题"), cx);
        }
        let mut value = d.value.clone();
        value.name = value.name.trim().to_owned();
        let a = state(cx);
        let mut next = a.config.clone();
        if let Err(e) = save_family(&mut next, a.routing.scope(self.entity_id), value) {
            return self.notify(e.to_string(), cx);
        }
        a.config = next;
        a.refresh_themes();
        a.save();
        self.stop_studio(cx);
        self.notify(tr("主题已保存"), cx);
    }
    fn confirm_delete_theme(&mut self, id: &str, w: &mut Window, cx: &mut Cx) {
        if !app(cx).isolated() && !app(cx).writable() {
            return self.notify(tr("设置暂时无法写入，请先导出主题"), cx);
        }
        let Some(value) = app(cx)
            .config
            .custom_themes
            .iter()
            .find(|v| v.id == id)
            .cloned()
        else {
            return;
        };
        let name = &value.name;
        let prompt = w.prompt(
            gpui::PromptLevel::Warning,
            &trf!("删除主题「{name}」？", [name]),
            Some(tr("使用它的工作区将恢复继承。")),
            &[tr("取消"), tr("删除")],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if prompt.await != Ok(1) {
                return;
            }
            let _ = this.update(cx, move |this, cx| {
                if app(cx).blocked() || !app(cx).config.custom_themes.contains(&value) {
                    return;
                }
                let a = state(cx);
                let mut config = a.config.clone();
                if let Err(e) = remove_family(&mut config, &value.id) {
                    return this.notify(e.to_string(), cx);
                }
                a.config = config;
                a.refresh_themes();
                a.save();
                cx.refresh_windows();
            });
        })
        .detach();
    }
}

/// 弹性滑块只负责画；标签始终占满自己的点击区域，连点不会追着动效移动。
fn capsule(width: f32, phase: f32, t: Theme) -> Div {
    row()
        .flex_none()
        .relative()
        .rounded_full()
        .bg(t.chrome)
        .p(px(3.))
        .child(
            div()
                .absolute()
                .top(px(3.))
                .left(px(3. + width * phase))
                .h(px(28.))
                .w(px(width))
                .bg(mix(
                    t.elevated,
                    t.accent,
                    if t.is_dark { 0.15 } else { 0.025 },
                ))
                .border_1()
                .border_color(mix(t.line, t.accent, 0.25))
                .rounded_full()
                .shadow_sm(),
        )
}
fn segment(label: &'static str, width: f32, on: bool, t: Theme) -> Stateful<Div> {
    row()
        .id(label)
        .h(px(28.))
        .w(px(width))
        .justify_center()
        .cursor_pointer()
        .text_size(ui_size(12.))
        .text_color(if on { t.accent } else { t.muted })
        .when(on, |r| r.font_weight(FontWeight::SEMIBOLD))
        .hover(move |s| s.text_color(t.accent))
        .child(label)
}
fn miniature(t: Theme) -> Div {
    col()
        .flex_1()
        .h_full()
        .bg(t.canvas)
        .child(
            row()
                .flex_none()
                .h(px(13.))
                .bg(t.chrome)
                .gap(px(4.))
                .px(px(7.))
                .child(div().size(px(5.)).rounded_full().bg(t.accent))
                .child(div().h(px(2.)).w(px(16.)).rounded_full().bg(t.muted)),
        )
        .child(
            row().flex_1().justify_center().child(
                col()
                    .w(gpui::relative(0.73))
                    .h(px(42.))
                    .rounded(px(5.))
                    .bg(t.surface)
                    .px(px(6.))
                    .justify_center()
                    .shadow_sm()
                    .child(
                        div()
                            .font_family("Georgia")
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(17.))
                            .text_color(t.ink)
                            .child("Aa"),
                    )
                    .child(
                        row()
                            .gap(px(3.))
                            .child(div().h(px(2.)).rounded_full().flex_1().bg(t.muted))
                            .child(div().h(px(3.)).w(px(9.)).rounded_full().bg(t.accent)),
                    ),
            ),
        )
}

impl WorkspaceWindow {
    pub(super) fn appearance_policy(&self, live: bool, compact: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let p = prefs(cx);
        let current = active_theme(cx, p);
        let width = 83. * p.ui_font_scale.max(1.);
        let mut modes = capsule(width, self.ui.appearance.value(), t);
        for (i, label) in [tr("跟随系统"), tr("浅色"), tr("深色")]
            .into_iter()
            .enumerate()
        {
            let cmd = Cmd::ThemeMode([None, Some(false), Some(true)][i]);
            modes = modes.child(
                segment(label, width, mode_index(p) == i, t)
                    .map(smoke_ui!(compact && app(cx).isolated() && i == 0, |r| r
                        .relative()
                        .child(self.probe(smoke::SYSTEM_THEME))))
                    .when(live, |r| {
                        r.on_click(cx.listener(move |v, _, w, cx| v.act(cmd, w, cx)))
                    }),
            );
        }
        let mut status = vec![
            current.family.name.as_str(),
            if current.is_dark {
                tr("深色")
            } else {
                tr("浅色")
            },
        ];
        if current.family.id != p.theme_id {
            status.push(if app(cx).theme_preview.is_some() {
                tr("预览")
            } else {
                tr("临时回退")
            });
        }
        let mut info = col().min_w_0().gap(px(3.)).child(
            div()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(status.join(" · ")),
        );
        let scope = app(cx).routing.scope(self.entity_id);
        if scope.is_some() {
            let fixed = |k| app(cx).config.is_overridden(scope, k);
            let inherited = |yes| if yes { tr("覆盖") } else { tr("继承") };
            info = info.child(
                div()
                    .text_size(ui_size(12.))
                    .text_color(t.muted)
                    .child(format!(
                        "{} · {}    {} · {}",
                        tr("主题"),
                        inherited(fixed("theme_id")),
                        tr("外观"),
                        inherited(
                            fixed("follow_system_theme")
                                || (!p.follow_system_theme && fixed("dark_mode"))
                        )
                    )),
            );
        }
        if compact {
            col()
                .flex_none()
                .p(px(5.))
                .gap(px(7.))
                .child(info)
                .child(modes)
        } else {
            row()
                .justify_between()
                .flex_wrap()
                .gap(px(6.))
                .child(info)
                .child(modes)
        }
    }

    pub(super) fn theme_gallery(&self, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let body = section(t)
            .py(px(14.))
            .gap(px(9.))
            .child(self.appearance_policy(live, false, cx));
        let mut cards = row().flex_wrap().mx(px(-4.));
        let mut personal = row().flex_wrap().mx(px(-4.));
        for (i, entry) in app(cx).mods.themes.iter().enumerate() {
            let custom = entry.origin == Origin::Custom;
            let selected = prefs(cx).theme_id == entry.id;
            let cmd = theme_command(&entry.id, cx);
            let title = entry.name.clone();
            let preview = row()
                .h(px(70.))
                .rounded(px(7.))
                .overflow_hidden()
                .child(miniature(entry.face(false)))
                .child(miniature(entry.face(true)));
            let card = col()
                .id(("theme", i))
                .relative()
                .p(px(4.))
                .border_1()
                .rounded(px(11.))
                .border_color(if selected { t.accent } else { t.line })
                .when(selected, |d| d.bg(t.soft).text_color(t.accent))
                .child(preview)
                .child(
                    row()
                        .justify_center()
                        .h(px(26.))
                        .gap_1()
                        .text_size(ui_size(12.))
                        .when(entry.origin == Origin::Plugin, |r| {
                            r.child(icon("puzzle", 12.).text_color(t.muted))
                        })
                        .child(div().min_w_0().truncate().child(title.clone())),
                )
                .when(selected, |d| {
                    d.child(
                        row()
                            .absolute()
                            .right(px(8.))
                            .top(px(8.))
                            .size(px(18.))
                            .rounded_full()
                            .bg(t.accent)
                            .justify_center()
                            .shadow_sm()
                            .child(icon("check", 12.).text_color(t.on_accent())),
                    )
                })
                .when(live, |d| {
                    d.cursor_pointer()
                        .hover(move |s| s.border_color(t.accent).shadow_sm())
                        .tooltip(move |_, cx| cx.new(|_| Tip::text(title.clone())).into())
                        .on_click(cx.listener(move |v, _, w, cx| v.act(cmd, w, cx)))
                });
            let mut block = col()
                .flex_none()
                .p(px(4.))
                .w(gpui::relative(if custom { 0.5 } else { 0.25 }))
                .child(card);
            if custom {
                let mut tools = row().justify_center().flex_wrap().pt(px(3.));
                for (j, (label, start)) in [
                    (tr("编辑"), Some(Start::Edit)),
                    (tr("复制"), Some(Start::Copy)),
                    (tr("重命名"), Some(Start::Rename)),
                    (tr("删除"), None),
                ]
                .into_iter()
                .enumerate()
                {
                    let id = entry.id.clone();
                    tools = tools.child(
                        row()
                            .id(("custom-action", i * 4 + j))
                            .text_size(ui_size(12.))
                            .px(px(8.))
                            .h(px(27.))
                            .rounded_md()
                            .text_color(if j == 0 { t.accent } else { t.muted })
                            .child(label)
                            .when(live, |r| {
                                r.cursor_pointer()
                                    .hover(move |s| s.bg(t.soft).text_color(t.accent))
                                    .on_click(cx.listener(move |v, _, w, cx| match start {
                                        Some(s) => v.start_studio(s, &id, w, cx),
                                        None => v.confirm_delete_theme(&id, w, cx),
                                    }))
                            }),
                    );
                }
                block = block.child(tools);
            }
            if custom {
                personal = personal.child(block);
            } else {
                cards = cards.child(block);
            }
        }
        let half = app(cx).config.custom_themes.len() % 2 == 1;
        let body = body.child(cards);
        let add = row()
            .id("new-custom-theme")
            .h(px(if half { 106. } else { 36. }))
            .rounded(px(8.))
            .justify_center()
            .gap_2()
            .bg(t.soft)
            .text_color(t.accent)
            .child(icon("plus", 15.))
            .child(tr("新建自定义主题"))
            .when(live, |r| {
                r.cursor_pointer()
                    .hover(move |s| s.bg(mix(t.soft, t.accent, 0.09)))
                    .on_click(cx.listener(|v, _, w, cx| v.start_studio(Start::New, "", w, cx)))
            });
        if half {
            body.child(personal.child(col().w(gpui::relative(0.5)).p(px(4.)).child(add)))
        } else {
            body.when(!app(cx).config.custom_themes.is_empty(), |b| {
                b.child(personal)
            })
            .child(add)
        }
    }
}

fn tool(label: &'static str, t: Theme) -> Stateful<Div> {
    row()
        .id(label)
        .h(px(30.))
        .flex_none()
        .px(px(9.))
        .rounded(px(8.))
        .text_size(ui_size(12.))
        .cursor_pointer()
        .hover(move |s| s.bg(t.chrome))
        .active(move |s| s.bg(t.soft))
        .child(label)
}

impl WorkspaceWindow {
    fn studio_field(&self, d: &Draft, field: Field, cx: &Cx) -> Div {
        let t = theme(cx);
        let focus = d.input == Some(field);
        let (id, value) = match field {
            Field::Name => (9, d.value.name.clone()),
            Field::Hex(i) => (i, hex(d.face()[i])),
        };
        let box_ui = row()
            .min_w_0()
            .h(px(30.))
            .px(px(7.))
            .border_1()
            .rounded(px(7.))
            .bg(t.surface)
            .border_color(if focus && d.invalid {
                rgb(0xd79529)
            } else if focus {
                t.accent
            } else {
                t.line
            })
            .when(field != Field::Name, |r| {
                r.font_family(mono_family(cx)).text_size(ui_size(12.))
            });
        if focus {
            box_ui.child(self.editor(
                if field == Field::Name {
                    tr("名称")
                } else {
                    "#RRGGBB"
                },
                cx,
            ))
        } else {
            box_ui.child(
                row()
                    .id(("studio-input", id))
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .cursor_text()
                    .child(div().truncate().child(value))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, _, w, cx| {
                            v.focus_studio(field, w, cx);
                            cx.stop_propagation();
                        }),
                    ),
            )
        }
    }

    pub(super) fn studio_editor(&self, d: &Draft, cx: &Cx) -> Div {
        let t = theme(cx);
        let scale = prefs(cx).ui_font_scale.max(1.);
        let actions = row()
            .gap(px(3.))
            .flex_wrap()
            .child(tool(tr("导入…"), t).on_click(cx.listener(|v, _, w, cx| v.import_theme(w, cx))))
            .child(
                tool(tr("导出…"), t)
                    .tooltip(|_, cx| {
                        cx.new(|_| Tip::action(tr("导出主题（JSON / TOML）")))
                            .into()
                    })
                    .on_click(cx.listener(|v, _, w, cx| v.export_theme(w, cx))),
            )
            .child(line(t))
            .child(
                tool(tr("撤销"), t)
                    .when(d.history.is_empty(), |b| b.opacity(0.45))
                    .on_click(cx.listener(|v, _, _, cx| {
                        if let Some(d) = &mut v.studio {
                            d.undo();
                            v.preview_studio(cx);
                        }
                    })),
            )
            .child(
                tool(tr("重置当前面"), t).on_click(cx.listener(|v, _, _, cx| {
                    if let Some(d) = &mut v.studio {
                        d.reset(None);
                        v.preview_studio(cx);
                    }
                })),
            )
            .child(line(t))
            .child(tool(tr("取消"), t).on_click(cx.listener(|v, _, _, cx| v.stop_studio(cx))))
            .child(
                row()
                    .id("save-theme")
                    .rounded(px(8.))
                    .h(px(31.))
                    .px(px(16.))
                    .bg(t.accent)
                    .text_color(t.on_accent())
                    .cursor_pointer()
                    .hover(move |s| s.bg(mix(t.accent, t.ink, 0.1)))
                    .child(tr("保存"))
                    .on_click(cx.listener(|v, _, _, cx| v.commit_studio(cx))),
            );
        let mut faces = capsule(96. * scale, self.ui.studio_face.value(), t);
        for (dark, label) in [(false, tr("日间配色")), (true, tr("夜间配色"))] {
            faces = faces.child(segment(label, 96. * scale, d.dark == dark, t).on_click(
                cx.listener(move |v, _, _, cx| {
                    if let Some(d) = &mut v.studio {
                        d.dark = dark;
                        d.select(d.slot);
                        v.preview_studio(cx);
                    }
                }),
            ));
        }
        let top = section(t)
            .gap(px(9.))
            .py(px(12.))
            .child(
                row()
                    .justify_between()
                    .gap_1()
                    .flex_wrap()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("主题工作室")),
                    )
                    .child(actions),
            )
            .child(
                row()
                    .gap_2()
                    .child(caption(t, tr("名称")))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(self.studio_field(d, Field::Name, cx)),
                    )
                    .child(faces),
            );
        let labels = [
            tr("画布"),
            tr("顶栏"),
            tr("纸面"),
            tr("浮层"),
            tr("边框"),
            tr("正文"),
            tr("次文"),
            tr("强调色"),
            tr("柔和高亮"),
        ];
        let mut slots = section(t).flex_1().min_w_0().px(px(9.)).gap(px(3.));
        for (i, label) in labels.into_iter().enumerate() {
            if i == 0 || i == 5 {
                slots = slots.child(
                    row()
                        .px(px(6.))
                        .gap_2()
                        .h(px(26.))
                        .child(caption(
                            t,
                            if i == 0 {
                                tr("背景层级")
                            } else {
                                tr("文字与强调")
                            },
                        ))
                        .child(div().flex_1().h(px(1.)).bg(t.line)),
                );
            }
            let color = rgb(d.face()[i]);
            slots = slots.child(
                row()
                    .gap(px(7.))
                    .h(px(42.))
                    .rounded(px(8.))
                    .px(px(6.))
                    .when(d.slot == i, |r| r.bg(t.soft))
                    .child(
                        row()
                            .id(("pick", i))
                            .flex_1()
                            .min_w_0()
                            .gap(px(9.))
                            .cursor_pointer()
                            .child(
                                div()
                                    .w(px(38.))
                                    .h(px(30.))
                                    .rounded(px(7.))
                                    .flex_none()
                                    .bg(color)
                                    .border_1()
                                    .border_color(mix(t.ink, color, 0.22)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(ui_size(12.))
                                    .child(label),
                            )
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if let Some(d) = &mut v.studio {
                                    d.select(i);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        div()
                            .w(px(91. * scale))
                            .flex_none()
                            .child(self.studio_field(d, Field::Hex(i), cx)),
                    )
                    .child(
                        row()
                            .id(("reset-color", i))
                            .size(px(24.))
                            .rounded_md()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(t.chrome))
                            .child(icon("refresh", 14.).text_color(t.muted))
                            .tooltip(|_, cx| cx.new(|_| Tip::action(tr("还原"))).into())
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if let Some(d) = &mut v.studio {
                                    d.reset(Some(i));
                                    v.preview_studio(cx);
                                }
                            })),
                    ),
            );
        }
        let color = rgb(d.face()[d.slot]);
        let pick = section(t)
            .py(px(12.))
            .gap(px(9.))
            .child(
                row()
                    .gap_2()
                    .child(
                        div()
                            .size(px(20.))
                            .rounded_full()
                            .border_1()
                            .border_color(t.line)
                            .bg(color),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(labels[d.slot]),
                    )
                    .child(div().flex_1())
                    .child(
                        mono(cx)
                            .text_size(ui_size(12.))
                            .text_color(t.muted)
                            .child(hex(d.face()[d.slot])),
                    ),
            )
            .child(self.picker(d, cx));
        let mut ratios = section(t).gap(px(4.)).child(
            row()
                .justify_between()
                .h(px(27.))
                .child(tr("对比度"))
                .child(caption(t, "WCAG AA · 4.5 : 1")),
        );
        for (fg, bg) in [(5, 2), (6, 2), (7, 2), (7, 8)] {
            let ratio = contrast(rgb(d.face()[fg]), rgb(d.face()[bg]));
            let ok = ratio >= 4.5;
            let (bg_color, ink) = match (ok, t.is_dark) {
                (true, false) => (0xe0f2e8, 0x196142),
                (true, true) => (0x183a31, 0x93e1b8),
                (false, false) => (0xffedc7, 0x7d4900),
                (false, true) => (0x4a3316, 0xffcf73),
            };
            ratios = ratios.child(
                row()
                    .justify_between()
                    .h(px(27.))
                    .text_size(ui_size(12.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(format!("{} / {}", labels[fg], labels[bg])),
                    )
                    .child(
                        row()
                            .h(px(23.))
                            .rounded_full()
                            .px(px(9.))
                            .bg(rgb(bg_color))
                            .text_color(rgb(ink))
                            .child(format!("{ratio:.2} : 1")),
                    ),
            );
        }
        col().flex_none().p(px(14.)).gap(px(11.)).child(top).child(
            div().flex().gap(px(11.)).child(slots).child(
                col()
                    .w(gpui::relative(0.445))
                    .gap(px(11.))
                    .child(pick)
                    .child(ratios),
            ),
        )
    }
}

#[test]
fn directory_operations_preserve_inheritance_and_dark_policy() -> anyhow::Result<()> {
    let mut c = AppConfig::default();
    c.add_workspace("A", vec![]);
    c.add_workspace("B", vec![]);
    let mut t = CustomTheme::new("自定".into(), themes()[0].light, themes()[2].dark);
    let id = t.id.clone();
    save_family(&mut c, None, t.clone())?;
    assert_eq!(c.prefs(Some("A")).theme_id, id);
    assert!(!c.is_overridden(Some("A"), "theme_id"));
    t.name = "改名".into();
    t.dark[1] = 1;
    save_family(&mut c, Some("B"), t.clone())?;
    assert!(!c.is_overridden(Some("B"), "theme_id"));
    choose_theme(&mut c, Some("B"), &id)?;
    assert_eq!(c.custom_themes, [t]);
    assert!(c.prefs(Some("B")).follow_system_theme);
    choose_mode(&mut c, Some("B"), Some(true))?;
    choose_theme(&mut c, None, "sepia")?;
    assert_eq!(c.prefs(Some("B")).theme_id, id);
    c.set_leaf(Some("B"), &format!("syntax_colors.{id}@dark.0"), 22)?;
    remove_family(&mut c, &id)?;
    assert!(c.custom_themes.is_empty());
    assert_eq!(c.prefs(Some("B")).theme_id, "sepia");
    assert_eq!(c.prefs(Some("B")).dark_mode, Some(true));
    assert!(c.prefs(Some("B")).syntax_colors.is_empty());
    assert!(!c.is_overridden(Some("B"), "theme_id"));
    Ok(())
}

#[test]
fn one_gesture_undo_and_face_reset() {
    let t = CustomTheme::new("配色".into(), themes()[0].light, themes()[0].dark);
    let mut d = Draft::new(t.clone(), false);
    for color in 1..600 {
        d.change(color);
    }
    assert_eq!(d.history.len(), 1);
    d.undo();
    assert_eq!(d.value, t);
    d.select(4);
    d.input = Some(Field::Hex(4));
    d.type_text("#fff");
    assert!(d.invalid);
    d.type_text("00aAbB");
    assert!(!d.invalid);
    assert_eq!(d.face()[4], 0x00aabb);
    d.select(5);
    d.change(0);
    d.reset(Some(4));
    assert_eq!(d.face()[4], t.light[4]);
    assert_eq!(d.face()[5], 0);
    assert_eq!(d.value.dark, t.dark);
    d.reset(None);
    assert_eq!(d.value, t);
}

#[cfg(all(test, windows))]
pub(crate) fn exercise(
    panel: &gpui::Entity<WorkspaceWindow>,
    w: &mut Window,
    cx: &mut App,
) -> anyhow::Result<()> {
    use anyhow::ensure;
    let original = app(cx).config.clone();
    panel.update(cx, |v, cx| {
        v.act(Cmd::Appearance, w, cx);
        v.act(theme_command("sepia", cx), w, cx);
    });
    ensure!(app(cx).config.follow_system_theme && app(cx).config.theme_id == "sepia");
    let unchanged = app(cx).config.clone();
    panel.update(cx, |v, cx| {
        v.start_studio(Start::New, "", w, cx);
        v.focus_studio(Field::Hex(7), w, cx);
    });
    test_input::draw(w, cx);
    for key in ["1", "2", "a", "b", "3", "4"] {
        w.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx);
    }
    ensure!(active_theme(cx, &app(cx).config).palette[7] == 0x12ab34);
    ensure!(app(cx).config == unchanged);
    // 模拟内嵌设置下输入框已失焦的状态，正文快捷键不能使草稿消失。
    panel.update(cx, |v, _| {
        v.settings_only = false;
        v.studio.as_mut().unwrap().input = None;
    });
    test_input::shortcut(w, cx, "ctrl-e");
    ensure!(panel.read(cx).modal == Modal::Settings && panel.read(cx).studio.is_some());
    panel.update(cx, |v, _| v.settings_only = true);
    test_input::shortcut(w, cx, "escape");
    ensure!(app(cx).theme_preview.is_none() && app(cx).config == unchanged);
    panel.update(cx, |v, cx| {
        v.start_studio(Start::New, "", w, cx);
        v.commit_studio(cx);
    });
    let id = app(cx).config.theme_id.clone();
    ensure!(id.starts_with("custom:") && app(cx).config.follow_system_theme);
    panel.update(cx, |v, cx| {
        // 命令面板、快捷菜单和卡片都按同一张稳定 ID 表派发。
        v.act(theme_command("midnight", cx), w, cx);
        v.field = Default::default();
        let cmd = v
            .commands(cx)
            .into_iter()
            .find(|(cmd, ..)| *cmd == theme_command(&id, cx))
            .unwrap()
            .0;
        v.act(cmd, w, cx);
    });
    ensure!(app(cx).config.follow_system_theme && app(cx).config.theme_id == id);
    state(cx).config = original;
    state(cx).refresh_themes();
    Ok(())
}
