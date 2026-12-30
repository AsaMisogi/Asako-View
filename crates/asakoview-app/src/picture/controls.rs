//! 看图专用键位优先于普通方向键，但只在浏览状态生效。
//! 修改按键时点击槽位后直接按键；切换与缩放若选中同一滚轮组合则互换。
use super::*;
use gpui::Stateful;
type Cx<'a> = Context<'a, WorkspaceWindow>;
pub(super) use crate::keymap::chord;
fn display(key: &str) -> String {
    match key {
        "" => tr("未设置").into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        _ => key.to_uppercase().replace("WHEEL", tr("滚轮")),
    }
}
pub(super) fn sorts() -> [(PictureSort, &'static str); 4] {
    [
        (PictureSort::Modified, tr("时间")),
        (PictureSort::Name, tr("名称")),
        (PictureSort::Size, tr("大小")),
        (PictureSort::Type, tr("类型")),
    ]
}
impl Picture {
    // 复用排序菜单的文案，不让按钮和下拉选项采用两套译名。
    pub(crate) fn sort_label(sort: PictureSort) -> &'static str {
        sorts()
            .into_iter()
            .find(|(value, _)| *value == sort)
            .expect("已注册的图片排序")
            .1
    }

    pub(crate) fn flipped(&self, horizontal: bool) -> bool {
        if horizontal {
            self.orientation.mirror_x
        } else {
            self.orientation.mirror_y
        }
    }
}
pub(crate) fn chip(
    key: impl Into<String>,
    label: impl Into<String>,
    selected: bool,
    t: Theme,
) -> Stateful<Div> {
    row()
        .id(gpui::SharedString::from(key.into()))
        .h(px(28.))
        .flex_none()
        .justify_center()
        .rounded(px(7.))
        .px(px(9.))
        .text_size(ui_size(12.))
        .cursor_pointer()
        .text_color(if selected { t.accent } else { t.ink })
        .when(selected, |b| b.bg(t.soft).font_weight(FontWeight::SEMIBOLD))
        .hover(move |s| s.bg(t.chrome).text_color(t.accent))
        .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
        .child(label.into())
}
pub(super) fn set_pref(cx: &mut Cx, update: impl FnOnce(&mut PicturePrefs)) {
    // 绑定新键会交换两项；只写变化的槽位，其余键继续跟随母版。
    let mut next = prefs(cx).pictures.clone();
    let before = serde_json::json!(&next);
    update(&mut next);
    let zoom_changed = next.default_zoom_mode != prefs(cx).pictures.default_zoom_mode
        || next.zoom_mode_scope != prefs(cx).pictures.zoom_mode_scope;
    for (key, value) in serde_json::json!(next).as_object().unwrap() {
        if value == &before[key] {
            continue;
        }
        if key == "keys" {
            for (i, v) in value.as_array().unwrap().iter().enumerate() {
                if v != &before[key][i] {
                    set_pref_leaf(cx, &format!("pictures.keys.{i}"), v);
                }
            }
        } else {
            set_pref_leaf(cx, &format!("pictures.{key}"), value);
        }
    }
    if zoom_changed {
        state(cx).sync_document_zoom();
    }
    app(cx).save();
    cx.refresh_windows();
}
/// 录制和派发共用冲突表；旧配置即使已有冲突，也不抢走窗口命令。
use crate::keymap::picture_reserved as reserved;
fn bind(prefs: &mut PicturePrefs, slot: usize, key: String) {
    for k in &mut prefs.keys {
        if *k == key {
            k.clear();
        }
    }
    prefs.keys[slot] = key;
}
/// 屏幕位置与文件序号互相换算共用镜像规则，单页不受双页方向设置影响。
pub(super) fn strip_fraction(r: f32, rtl: bool) -> f32 {
    if rtl { 1. - r } else { r }
}
impl WorkspaceWindow {
    pub fn picture_physical_key(
        &mut self,
        e: &gpui::KeyDownEvent,
        w: &mut Window,
        cx: &mut Cx,
    ) -> bool {
        let k = &e.keystroke;
        let name = k.key.as_str();
        if self.modal == Modal::Settings
            && self.font_picker.is_none()
            && let Some(slot) = self.picture_binding
        {
            self.picture_binding = None;
            if name != "escape" {
                let key = chord(&k.modifiers, name);
                if k.modifiers.platform {
                    self.notify(tr("系统快捷键不能用来翻页，请换一个"), cx);
                } else if matches!(key.as_str(), "backspace" | "delete") {
                    set_pref(cx, |p| bind(p, slot, String::new()));
                } else if let Some(usage) = reserved(&key) {
                    self.notify(
                        trf!("{} 已用于「{usage}」，请换一个键", [usage], display(&key)),
                        cx,
                    );
                } else {
                    set_pref(cx, |p| bind(p, slot, key));
                }
            }
            cx.notify();
            return true;
        }
        if self.modal == Modal::None
            && !k.modifiers.platform
            && let Some(id) = self.nav.reading()
            && let Some(p) = tab(cx, id).picture().filter(|p| !p.editor.active())
        {
            let key = chord(&k.modifiers, name);
            // 旧版允许把 Ctrl+P 设为翻页。升级不能突然把它变成打印：
            // 仅沿用已有的显式配置，移除该槽位后立即回到默认打印行为。
            if let Some(i) = p.prefs.keys.iter().position(|binding| binding == &key)
                && (reserved(&key).is_none() || key == "ctrl+p")
            {
                self.act(if i % 2 == 0 { Cmd::Prev } else { Cmd::Next }, w, cx);
                return true;
            }
        }
        false
    }
    pub fn picture_key(&mut self, e: &gpui::KeyDownEvent, w: &mut Window, cx: &mut Cx) -> bool {
        let k = &e.keystroke;
        let name = k.key.as_str();
        if !matches!(
            self.modal,
            Modal::None | Modal::PictureParam | Modal::BatchName(_)
        ) {
            return false;
        }
        let Some(id) = self.nav.reading() else {
            return false;
        };
        let Some(p) = tab(cx, id).picture() else {
            return false;
        };
        if p.editor.active() {
            return self.picture_editor_key(id, e, w, cx);
        }
        let key = chord(&k.modifiers, name);
        match key.as_str() {
            "ctrl+e" | "ctrl+s" | "ctrl+shift+s" => {
                if !e.is_held {
                    if p.online() {
                        self.notify(tr("在线图集为只读"), cx);
                    } else {
                        // 本地看图只委托 Ctrl+E；Ctrl+S 仍然进入内置编辑器。
                        self.act(external::edit_command(&key, &app(cx).config), w, cx);
                    }
                }
            }
            "delete" if self.modal == Modal::None && !k.modifiers.platform => {
                if !e.is_held {
                    self.delete_picture(w, cx);
                }
            }
            "f5" if !e.is_held => self.act(Cmd::PictureReload, w, cx),
            "space" => {
                let Some(slot) = p.first_animation() else {
                    return false;
                };
                if !e.is_held
                    && let Some(player) = pic_mut(cx, id).player_mut(slot)
                {
                    player.toggle();
                    cx.notify();
                }
            }
            _ => return false,
        }
        true
    }
    fn sort_choices(&self, prefix: &'static str, cx: &Cx) -> Div {
        let p = &prefs(cx).pictures;
        let t = theme(cx);
        let mut choices = row().gap(px(2.));
        for (sort, name) in sorts() {
            choices = choices.child(
                chip(format!("{prefix}-{name}"), name, p.sort == sort, t)
                    .on_click(cx.listener(move |_, _, _, cx| set_pref(cx, |p| p.sort = sort))),
            );
        }
        choices.child(
            chip(
                format!("{prefix}-reverse"),
                if p.descending {
                    tr("降序 ↓")
                } else {
                    tr("升序 ↑")
                },
                false,
                t,
            )
            .on_click(cx.listener(|_, _, _, cx| set_pref(cx, |p| p.descending = !p.descending))),
        )
    }
    pub(crate) fn picture_bindings(&self, live: bool, cx: &Cx) -> Div {
        let p = &prefs(cx).pictures;
        let t = theme(cx);
        let mut bindings = row().justify_between();
        for (i, label) in [tr("上一张"), tr("下一张")].into_iter().enumerate() {
            let mut keys = row().gap_1().child(label);
            for slot in [i, i + 2] {
                let active = self.picture_binding == Some(slot);
                let name = if active {
                    tr("请按键…").into()
                } else {
                    display(&p.keys[slot])
                };
                keys = keys.child(
                    chip(format!("pic-key-{slot}"), name, active, t)
                        .min_w(px(52.))
                        .max_w(px(108.))
                        .truncate()
                        .border_1()
                        .border_color(t.line)
                        .on_click(cx.listener(move |this, _, w, cx| {
                            if !live {
                                return;
                            }
                            this.shortcut_ui.cancel();
                            this.picture_binding = (!active).then_some(slot);
                            w.focus(&this.focus, cx);
                            cx.notify();
                        })),
                );
            }
            bindings = bindings.child(keys);
        }
        bindings
    }
    pub(crate) fn document_zoom_settings(&self, live: bool, cx: &Cx) -> Div {
        let p = &prefs(cx).pictures;
        let t = theme(cx);
        // 不另存选中下标：工具栏或另一扇窗口改动母版后，这里直接显示当前有效值。
        let mut zoom = row().flex_wrap().gap_1();
        for (mode, label) in [
            (PictureZoomMode::FitWindow, tr("适应窗口")),
            (PictureZoomMode::FitWidth, tr("适应宽度")),
            (PictureZoomMode::ActualSize, tr("实际大小")),
        ] {
            zoom = zoom.child(
                chip(
                    format!("zoom-{mode:?}"),
                    label,
                    p.default_zoom_mode == mode,
                    t,
                )
                .when(live, |b| {
                    b.on_click(cx.listener(move |_, _, _, cx| {
                        set_pref(cx, |p| p.default_zoom_mode = mode);
                    }))
                }),
            );
        }
        let mut scope = row().flex_wrap().gap_1();
        for (value, label) in [
            (PictureZoomScope::Global, tr("全局同步")),
            (PictureZoomScope::PerImage, tr("按文件记忆")),
        ] {
            scope = scope.child(
                chip(
                    format!("scope-{value:?}"),
                    label,
                    p.zoom_mode_scope == value,
                    t,
                )
                .when(live, |b| {
                    b.on_click(cx.listener(move |_, _, _, cx| {
                        set_pref(cx, |p| p.zoom_mode_scope = value);
                    }))
                }),
            );
        }
        col().gap_2()
            .child(row().flex_wrap().justify_between().child(tr("默认缩放模式")).child(zoom))
            .child(row().flex_wrap().justify_between().child(tr("缩放模式切换范围")).child(scope))
            .child(div().text_color(t.muted).text_size(ui_size(12.)).child(tr(
                "全局同步会更改默认模式，并更新跟随它的已打开文件。按文件记忆只记录当前文件，其他文件未设置时沿用默认模式。",
            )))
    }
    pub fn picture_settings(&self, live: bool, fit_margin: Div, cx: &Cx) -> Div {
        let p = &prefs(cx).pictures;
        let t = theme(cx);
        let mut returns = row().flex_wrap().gap_1().when(
            live && app(cx).routing.scope(self.entity_id).is_some(),
            |r| r.child(Self::inherit_button("pictures.double_click_return", cx)),
        );
        for (mode, label) in [
            (config::DoubleClickReturn::FitWindow, tr("适应窗口")),
            (config::DoubleClickReturn::Previous, tr("刚刚的缩放")),
            (config::DoubleClickReturn::FitWidth, tr("适应宽度")),
        ] {
            returns = returns.child(
                chip(
                    format!("return-{mode:?}"),
                    label,
                    p.double_click_return == mode,
                    t,
                )
                .when(live, |b| {
                    b.on_click(cx.listener(move |_, _, _, cx| {
                        set_pref(cx, |p| p.double_click_return = mode);
                    }))
                }),
            );
        }
        let mut card = col()
            .flex_none()
            .px(px(15.))
            .py_3()
            .rounded(px(14.))
            .border_1()
            .border_color(t.line)
            .bg(t.elevated)
            .gap_2()
            .child(
                row()
                    .justify_between()
                    .child(
                        row()
                            .gap_2()
                            .text_color(t.accent)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(icon("picture", 17.).text_color(t.accent))
                            .child(tr("图片浏览")),
                    )
                    .child(
                        chip("reset-picture", tr("恢复看图默认值"), false, t)
                            .when(
                                app(cx).routing.scope(cx.entity_id()).is_some()
                                    && !prefs(cx)
                                        .state
                                        .overrides
                                        .fields
                                        .keys()
                                        .any(|k| config::picture_only(k)),
                                |b| b.invisible(),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.picture_binding = None;
                                this.restore_preferences(Some("pictures"), cx);
                            })),
                    ),
            )
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .child(tr("从实际大小双击返回"))
                    .child(returns),
            )
            .child(
                row()
                    .justify_between()
                    .child(tr("文件夹排序"))
                    .child(self.sort_choices("config-sort", cx)),
            )
            .child(div().text_color(t.muted).text_size(ui_size(12.)).child(tr(
                "时间按修改日期。点击按键再按新组合，退格清空，Esc 取消。",
            )));
        // 只改新标签的默认排布。分段共用渲染和动画，点击仍经过设置继承逻辑。
        let mut margin = Some(fit_margin);
        let options = [
            (tr("图片底栏"), [tr("悬浮"), tr("经典")], p.classic_bar),
            (
                tr("图片布局"),
                [tr("单页"), tr("双页")],
                p.layout == PageLayoutMode::Double,
            ),
            (
                tr("双页顺序"),
                [tr("左 → 右"), tr("右 → 左")],
                p.order == SpreadOrder::RightToLeft,
            ),
            (
                tr("看图时按 Esc"),
                [tr("关标签，最后一个关窗"), tr("直接关闭窗口")],
                p.escape_action == config::EscapeAction::CloseWindow,
            ),
        ];
        for (i, (title, labels, second)) in options.into_iter().enumerate() {
            let phase = self.ui.image_choices[i].value();
            let width = if i == 3 { 192. } else { 96. };
            let mut segment = overlays::fixed_segment(width, phase, t);
            for (k, label) in labels.into_iter().enumerate() {
                let on = second == (k == 1);
                segment = segment.child(
                    row()
                        .id(("picture-pref", i * 2 + k))
                        .w(px(width))
                        .h(px(28.))
                        .flex_none()
                        .justify_center()
                        .rounded(px(7.))
                        .text_size(ui_size(12.))
                        .text_color(mix(
                            t.ink,
                            t.accent,
                            if k == 0 { 1. - phase } else { phase },
                        ))
                        .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(label)
                        .when(live && !on, |b| {
                            b.cursor_pointer()
                                .hover(move |d| d.text_color(t.accent))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    set_pref(cx, |p| match i {
                                        0 => p.classic_bar = k == 1,
                                        1 => {
                                            p.layout =
                                                [PageLayoutMode::Single, PageLayoutMode::Double][k]
                                        }
                                        3 => {
                                            p.escape_action = [
                                                config::EscapeAction::CloseTabOrWindow,
                                                config::EscapeAction::CloseWindow,
                                            ][k]
                                        }
                                        _ => {
                                            p.order =
                                                [SpreadOrder::LeftToRight, SpreadOrder::RightToLeft]
                                                    [k]
                                        }
                                    })
                                }))
                        }),
                );
            }
            card = card.child(
                row().justify_between().flex_wrap().child(title).child(
                    row()
                        .gap_1()
                        .when(
                            i == 3 && live && app(cx).routing.scope(self.entity_id).is_some(),
                            |r| r.child(Self::inherit_button("pictures.escape_action", cx)),
                        )
                        .child(segment),
                ),
            );
            if i == 3 {
                card = card.child(
                    div()
                        .text_color(t.muted)
                        .text_size(ui_size(12.))
                        .child(tr("关闭窗口时仍会检查未保存内容，并遵循关闭到托盘设置")),
                );
            }
            if i == 0 {
                card = card.children(margin.take());
            }
        }
        for (title, pref, enabled) in [
            (
                tr("双页首页独立成页"),
                Preference::PictureCover,
                p.cover_page,
            ),
            (
                tr("旋转时保持缩放"),
                Preference::RotationZoom,
                p.keep_rotation_zoom,
            ),
            (
                tr("切图与连续播放时保持缩放"),
                Preference::FileZoom,
                p.keep_file_zoom,
            ),
        ] {
            card = card.child(row().justify_between().child(title).child(self.switch(
                live,
                Cmd::Prefer(pref),
                enabled,
                cx,
            )));
        }
        let mut modes = row().gap_1().flex_wrap();
        for (mode, label) in sampling::choices() {
            modes = modes.child(
                chip(format!("mode-{mode:?}"), label, p.sampling == mode, t).when(live, |button| {
                    button.on_click(
                        cx.listener(move |_, _, _, cx| set_pref(cx, |p| p.sampling = mode)),
                    )
                }),
            );
        }
        card = card.child(col().gap_1().child(tr("缩放采样")).child(modes));
        let mut grips = row().gap_1();
        for (mode, label) in [
            (WindowGrip::Middle, tr("中键")),
            (WindowGrip::Left, tr("左键")),
            (WindowGrip::Off, tr("关闭")),
        ] {
            grips = grips.child(
                chip(format!("grip-{mode:?}"), label, mode == p.window_grip, t).on_click(
                    cx.listener(move |_, _, _, cx| set_pref(cx, |p| p.window_grip = mode)),
                ),
            );
        }
        card = card
            .child(
                row()
                    .justify_between()
                    .child(tr("按住拖动窗口"))
                    .child(grips),
            )
            .child(
                div()
                    .text_size(ui_size(12.))
                    .text_color(t.muted)
                    .child(tr("另一键平移图片，按住 Alt 可临时切回平移。")),
            );
        card = card.child(self.picture_bindings(live, cx));
        for (i, label) in [tr("切换图片"), tr("缩放图片")].into_iter().enumerate() {
            let mut buttons = row().gap_1();
            for key in ["wheel", "ctrl+wheel", "shift+wheel", "alt+wheel"] {
                let active = if i == 0 {
                    p.wheel == key
                } else {
                    p.zoom_wheel == key
                };
                buttons = buttons.child(
                    chip(format!("wheel-{i}-{key}"), display(key), active, t).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.picture_binding = None;
                            set_pref(cx, |p| {
                                let (a, b) = if i == 0 {
                                    (&mut p.wheel, &mut p.zoom_wheel)
                                } else {
                                    (&mut p.zoom_wheel, &mut p.wheel)
                                };
                                if b == key {
                                    std::mem::swap(a, b);
                                } else {
                                    *a = key.into();
                                }
                            });
                        }),
                    ),
                );
            }
            card = card.child(row().justify_between().child(label).child(buttons));
        }
        card.child(self.color_controls(cx))
    }
    pub(crate) fn floating_picture_hud(&self, id: TabId, width: f32, cx: &Cx) -> Div {
        let inset = if self.app_fullscreen() {
            0.
        } else if self.split.is_some() {
            pic(cx, id).layer_width(width, false)
        } else {
            self.chrome.reader.layers
        };
        let span = track::floating_span(width - inset);
        row()
            .absolute()
            .when(self.split.is_some(), |r| r.left_0().right(px(inset)))
            .when(self.split.is_none(), |r| {
                r.left(px(self.chrome.content.x))
                    .right(px(self.chrome.right() + inset))
            })
            .justify_center()
            .child(self.picture_hud(id, span, cx))
    }
    pub(super) fn picture_hud(&self, id: TabId, width: f32, cx: &Cx) -> Div {
        let p = pic(cx, id);
        let t = theme(cx);
        let span = width;
        let classic = !self.app_fullscreen() && p.prefs.classic_bar;
        let n = p.files.len();
        let indicated = p.indicator();
        let r = indicated as f32 / n.saturating_sub(1).max(1) as f32;
        let rtl = p.right_to_left();
        let strip = self.picture_track(id, 0, r, rtl, cx);
        let index = track::label(indicated, n, p.paired(indicated));
        let digits = n.ilog10() + 1;
        let chars = if p.double() {
            3 * digits + 4
        } else {
            2 * digits + 3
        };
        let chip_width = 18. + chars as f32 * 7.6 * prefs(cx).ui_font_scale;
        let width = width / prefs(cx).ui_font_scale.max(1.);
        let compact = span < chip_width + 170.;
        let arrows = span >= chip_width + 94.;
        // 两侧各占剩余宽度的一半。无论尺寸标签、缩放按钮是否可见，
        // 中间翻页组的几何中心始终对准内容视口（不含文件树）。
        let button = |glyph, hint, cmd, on, cx: &Cx| {
            let key = if self.split.is_some() {
                anim::IconId("picture-hud", glyph, id)
            } else {
                anim::IconId("toolbar", glyph, 0)
            };
            self.button_in(key, hint, cmd, on, cx)
        };
        let navigation = row()
            .flex_none()
            .gap_1()
            .bg(t.soft)
            .rounded(px(14.))
            .when(arrows, |b| {
                b.child(if rtl {
                    button("prev", tr("下一张"), Cmd::Next, false, cx)
                } else {
                    button("prev", tr("上一张"), Cmd::Prev, false, cx)
                })
            })
            .child(
                self.page_counter(
                    id,
                    chip(
                        "pic-index",
                        index,
                        false,
                        if p.counter_at.is_some() {
                            Theme {
                                chrome: mix(t.soft, t.accent, 0.22),
                                ..t
                            }
                        } else {
                            t
                        },
                    )
                    .min_w(px(chip_width.min((span - 22.).max(1.))))
                    .whitespace_nowrap()
                    .when(p.counter_at.is_some(), |d| {
                        d.bg(mix(t.soft, t.accent, 0.22))
                    })
                    .font_family(mono_family(cx))
                    .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::Go, w, cx))),
                    cx,
                ),
            )
            .when(arrows, |b| {
                b.child(if rtl {
                    button("next", tr("上一张"), Cmd::Prev, false, cx)
                } else {
                    button("next", tr("下一张"), Cmd::Next, false, cx)
                })
            });
        let mut left = row()
            .flex_1()
            .min_w_0()
            .gap(px(3.))
            .when(width > 330., |b| {
                b.child(button(
                    "turn-left",
                    tr("逆时针旋转视图"),
                    Cmd::PictureTool(Tool::Left),
                    false,
                    cx,
                ))
                .child(button(
                    "rotate",
                    tr("顺时针旋转视图"),
                    Cmd::Rotate,
                    false,
                    cx,
                ))
            })
            .when(width > 398., |b| {
                b.child(button(
                    "free-rotate",
                    tr("自由旋转"),
                    Cmd::PictureTool(Tool::FreeRotate),
                    p.free_angle_deg != 0.,
                    cx,
                ))
            });
        if width > 900.
            && let Some((iw, ih)) = p.assets.get(&p.path).and_then(|a| a.size)
        {
            left = left.child(line(t)).child(
                mono(cx)
                    .text_size(ui_size(12.))
                    .text_color(t.muted)
                    .child(format!("{iw} × {ih}")),
            );
        }
        left = left
            .when(width > 480., |b| {
                b.child(line(t)).child(button(
                    "fit",
                    tr("适应窗口|Ctrl+2"),
                    Cmd::Fit(false),
                    p.camera.active(Cmd::Fit(false)),
                    cx,
                ))
            })
            .when(width > 565., |b| {
                b.child(button(
                    "width",
                    tr("适应宽度|Ctrl+1"),
                    Cmd::Fit(true),
                    p.camera.active(Cmd::Fit(true)),
                    cx,
                ))
            })
            .when(width > 625., |b| {
                b.child(button(
                    "actual",
                    tr("实际大小|Ctrl+0"),
                    Cmd::Zoom(1.),
                    p.camera.active(Cmd::Zoom(1.)),
                    cx,
                ))
            });
        let zoom = if p.camera.zoom > 0. {
            format!("{:.1}%", p.zoom_percent())
        } else {
            "—".into()
        };
        // 悬浮栏最多 628px。状态入口只用空余宽度，优先保证翻页组几何中心；
        // 有贡献时缩放值仍可点击，收起两侧另有快捷键的加减按钮。
        let status = (width >= 580. && self.nav.reading() == Some(id))
            .then(|| self.status_action(id, cx))
            .flatten();
        let steps = width
            >= if status.is_some() {
                850.
            } else if classic {
                580.
            } else {
                613.
            };
        let mut right = row()
            .flex_1()
            .min_w_0()
            .justify_end()
            .gap(px(2.))
            .when(steps, |b| {
                b.child(button(
                    "minus",
                    tr("缩小|Ctrl+-"),
                    Cmd::Scale(0.8),
                    false,
                    cx,
                ))
            })
            .when(width > 490., |b| {
                b.child(
                    chip("pic-percent", zoom, false, t)
                        .w(px(72.))
                        .font_family(mono_family(cx))
                        .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::Zoom(1.), w, cx))),
                )
            })
            .when(steps, |b| {
                b.child(button(
                    "plus",
                    tr("放大|Ctrl+="),
                    Cmd::Scale(1.25),
                    false,
                    cx,
                ))
            });
        if let Some(action) = status {
            right = right.child(action);
        }
        if !classic && !compact && !self.app_fullscreen() {
            let pinned = p.prefs.pinned_bar;
            right = right.child(button(
                if pinned { "padlock" } else { "unlocked" },
                if pinned {
                    tr("解锁底栏")
                } else {
                    tr("锁定底栏")
                },
                Cmd::PictureTool(Tool::Pin),
                pinned,
                cx,
            ));
        }
        if !compact {
            right = right.child(button(
                "collapse",
                tr("收起底栏"),
                Cmd::DismissHud,
                false,
                cx,
            ));
        }
        let bar = row()
            .w_full()
            .flex_none()
            .h(px(32.))
            .px(px(10.))
            .child(left)
            .child(navigation)
            .child(right);
        col()
            .h(px(54.))
            .flex_none()
            .w_full()
            .bg(t.elevated)
            .when(classic, |b| b.border_t_1().border_color(t.line))
            .when(!classic, |b| {
                b.w(px(span))
                    .bg(t.elevated)
                    .rounded(px(20.))
                    .border_1()
                    .border_color(t.line)
                    .shadow_lg()
                    .occlude()
            })
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu))
            .child(strip)
            .child(bar)
    }
}

#[test]
fn folder_strip_endpoints_follow_reading_direction() {
    assert_eq!(strip_fraction(0., true), 1.);
    assert_eq!(strip_fraction(1., true), 0.);
    for rtl in [false, true] {
        let r = strip_fraction(0.25, rtl);
        assert_eq!(strip_fraction(r, rtl), 0.25);
    }
}
#[test]
fn binding_is_exclusive() {
    let mut p = PicturePrefs::default();
    bind(&mut p, 0, "right".into());
    assert_eq!(p.keys, ["right", "", "up", "down"]);
}

#[test]
fn core_shortcuts_keep_their_actions() {
    for key in [
        "f10",
        "f11",
        "f5",
        "space",
        "ctrl+k",
        "ctrl+n",
        "ctrl+t",
        "ctrl+o",
        "ctrl+shift+o",
        "ctrl+w",
        "ctrl+q",
        "ctrl+,",
        "ctrl+，",
        "ctrl+comma",
        "alt+home",
        "ctrl+tab",
        "ctrl+shift+tab",
        "ctrl+shift+s",
        "ctrl+d",
        "ctrl+backslash",
    ] {
        assert!(
            reserved(key).is_some_and(|usage| !usage.is_empty()),
            "{key}"
        );
    }
    assert_eq!(reserved("f5"), Some("重新加载图片与文件夹"));
    for key in ["left", "right", "up", "down", "j", "shift+k"] {
        assert_eq!(reserved(key), None);
    }
}
