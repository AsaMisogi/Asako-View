//! 看图专用键位优先于普通方向键，但只在浏览状态生效。
//! 修改按键时点击槽位后直接按键；切换与缩放若选中同一滚轮组合则互换。
use super::*;
use gpui::Stateful;
type Cx<'a> = Context<'a, WorkspaceWindow>;
pub(super) fn chord(m: &gpui::Modifiers, key: &str) -> String {
    let mut s = String::new();
    if m.control {
        s.push_str("ctrl+");
    }
    if m.alt {
        s.push_str("alt+");
    }
    if m.shift {
        s.push_str("shift+");
    }
    s.push_str(key);
    s
}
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
pub(super) fn chip(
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
        .active(move |s| s.bg(t.line))
        .child(label.into())
}
pub(super) fn set_pref(cx: &mut Cx, update: impl FnOnce(&mut PicturePrefs)) {
    update(&mut prefs_mut(cx).pictures);
    app(cx).save();
    cx.refresh_windows();
}
/// 录制和派发共用冲突表；旧配置即使已有冲突，也不抢走窗口命令。
fn reserved(key: &str) -> Option<&'static str> {
    Some(match key {
        "f10" => tr("切换无边框"),
        "f11" | "ctrl+shift+f" => tr("纯净阅读"),
        "f5" => tr("重新加载图片与文件夹"),
        "space" => tr("播放或暂停动图"),
        "ctrl+k" => tr("命令面板"),
        "ctrl+n" => tr("新建 Markdown 草稿"),
        "ctrl+t" => tr("新建主页"),
        "ctrl+o" => tr("打开文件"),
        "ctrl+shift+o" => tr("在新窗口打开"),
        "ctrl+w" => tr("关闭标签页"),
        "ctrl+q" => tr("退出应用"),
        "ctrl+," | "ctrl+，" | "ctrl+comma" => tr("阅读设置"),
        "alt+home" => tr("切换主页"),
        "ctrl+tab" | "ctrl+shift+tab" => tr("切换标签页"),
        "ctrl+e" | "ctrl+s" | "ctrl+shift+s" => tr("编辑图片与导出"),
        "ctrl+c" => tr("复制图片"),
        "ctrl+d" => tr("收藏夹"),
        "ctrl+\\" | "ctrl+backslash" => tr("切换分栏"),
        "ctrl+shift+b" => tr("收起或展开工具栏与底栏"),
        "ctrl+shift+e" => tr("文件树"),
        "ctrl+g" => tr("跳转页码"),
        "ctrl+f" => tr("查找"),
        "ctrl++" | "ctrl+=" | "ctrl+shift++" | "ctrl+shift+=" | "ctrl+plus" | "ctrl+add" => {
            tr("放大")
        }
        "ctrl+-" | "ctrl+minus" | "ctrl+subtract" => tr("缩小"),
        "ctrl+0" => tr("实际大小"),
        "ctrl+1" => tr("适应宽度"),
        "ctrl+2" => tr("适应窗口"),
        _ => return None,
    })
}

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
    pub fn picture_key(&mut self, e: &gpui::KeyDownEvent, w: &mut Window, cx: &mut Cx) -> bool {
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
                } else if let Some(usage) = reserved(&key) {
                    self.notify(
                        trf!("{} 已用于「{usage}」，请换一个键", [usage], display(&key)),
                        cx,
                    );
                } else {
                    set_pref(cx, |p| {
                        bind(
                            p,
                            slot,
                            if name == "backspace" || name == "delete" {
                                String::new()
                            } else {
                                key
                            },
                        )
                    });
                }
            }
            cx.notify();
            return true;
        }
        if !matches!(
            self.modal,
            Modal::None | Modal::PictureText | Modal::BatchName(_)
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
        if reserved(&key).is_none()
            && let Some(i) = p.prefs.keys.iter().position(|binding| binding == &key)
        {
            self.act(if i % 2 == 0 { Cmd::Prev } else { Cmd::Next }, w, cx);
            return true;
        }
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
    pub fn picture_settings(&self, live: bool, cx: &Cx) -> Div {
        let p = &prefs(cx).pictures;
        let t = theme(cx);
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
                            .child(icon("picture", 17.))
                            .child(tr("图片浏览")),
                    )
                    .child(
                        chip("reset-picture", tr("恢复看图默认值"), false, t).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.picture_binding = None;
                                set_pref(cx, |p| *p = PicturePrefs::default());
                            }),
                        ),
                    ),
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
        card = card.child(
            row().justify_between().child(tr("图片底栏")).child(
                row()
                    .gap_1()
                    .child(
                        chip("picture-floating", tr("悬浮"), !p.classic_bar, t).on_click(
                            cx.listener(|_, _, _, cx| set_pref(cx, |p| p.classic_bar = false)),
                        ),
                    )
                    .child(
                        chip("picture-classic", tr("经典"), p.classic_bar, t).on_click(
                            cx.listener(|_, _, _, cx| set_pref(cx, |p| p.classic_bar = true)),
                        ),
                    ),
            ),
        );
        for (title, pref, enabled) in [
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
                            this.picture_binding = (!active).then_some(slot);
                            w.focus(&this.focus, cx);
                            cx.notify();
                        })),
                );
            }
            bindings = bindings.child(keys);
        }
        card = card.child(bindings);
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
    pub(crate) fn picture_toolbar(&self, id: TabId, width: f32, cx: &Cx) -> Div {
        let p = pic(cx, id);
        let online = p.online();
        let t = theme(cx);
        let width = width / prefs(cx).ui_font_scale.max(1.);
        let mut tools = row()
            .flex_none()
            .w_full()
            .h(px(42.))
            .bg(t.surface)
            .border_b_1()
            .border_color(t.line)
            .px(px(10.))
            .gap(px(3.))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu))
            .when(!online, |b| b.child(self.tree_button(cx)))
            .child(self.button("open", tr("打开文件|Ctrl+O"), Cmd::Open, false, cx))
            .child(line(t));
        use Cmd::PictureTool as Action;
        // 在线图集顺序由扩展给定。用原本的排序区标识只读状态，窄窗也保留重试入口。
        if online {
            if width > 520. {
                tools = tools.child(
                    row()
                        .gap_1()
                        .px_1()
                        .text_size(ui_size(12.))
                        .text_color(t.muted)
                        .child(icon("web", 15.))
                        .child(if width > 900. {
                            tr("在线图集 · 只读")
                        } else {
                            tr("只读")
                        }),
                );
            }
        } else {
            let label = sorts()
                .into_iter()
                .find(|(v, _)| v == &p.prefs.sort)
                .unwrap()
                .1;
            tools = tools
                .child(
                    chip("bar-sort", label, false, t)
                        .gap_1()
                        .child(icon("down", 13.))
                        .on_click(
                            cx.listener(|this, _, w, cx| this.act(Action(Tool::Sort), w, cx)),
                        ),
                )
                .child(self.button(
                    if p.prefs.descending {
                        "sort-desc"
                    } else {
                        "sort-asc"
                    },
                    if p.prefs.descending {
                        tr("降序 ↓")
                    } else {
                        tr("升序 ↑")
                    },
                    Action(Tool::Reverse),
                    false,
                    cx,
                ));
        }
        if online || width > 930. {
            tools = tools.child(self.button(
                "refresh",
                if online {
                    tr("重新加载当前页|F5")
                } else {
                    tr("重新读取文件夹与原图|F5")
                },
                Cmd::PictureReload,
                false,
                cx,
            ));
        }
        if width > 720. {
            tools = tools.child(line(t));
            for (mode, label) in [
                (PageLayoutMode::Single, tr("单页")),
                (PageLayoutMode::Double, tr("双页")),
            ] {
                tools = tools.child(
                    chip(
                        format!("pic-view-{label}"),
                        label,
                        p.prefs.layout == mode,
                        t,
                    )
                    .on_click(
                        cx.listener(move |this, _, w, cx| this.act(Cmd::Layout(mode), w, cx)),
                    ),
                );
            }
        }
        if p.double() && width > 830. {
            let rtl = p.prefs.order == SpreadOrder::RightToLeft;
            tools = tools.child(
                chip(
                    "pic-side",
                    if rtl {
                        tr("右 → 左")
                    } else {
                        tr("左 → 右")
                    },
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.act(
                        Cmd::Order(if rtl {
                            SpreadOrder::LeftToRight
                        } else {
                            SpreadOrder::RightToLeft
                        }),
                        w,
                        cx,
                    )
                })),
            );
        }
        tools = tools
            .child(line(t))
            .child(self.button(
                if p.slides.playing { "pause" } else { "slides" },
                tr("连续播放"),
                Action(Tool::Slides),
                p.slides.playing,
                cx,
            ))
            .child(self.button(
                "mirror-x",
                tr("水平翻转"),
                Action(Tool::FlipX),
                p.orientation.mirror_x,
                cx,
            ))
            .child(self.button(
                "mirror-y",
                tr("垂直翻转"),
                Action(Tool::FlipY),
                p.orientation.mirror_y,
                cx,
            ))
            .child(self.button("ground", tr("图片背景"), Action(Tool::Ground), false, cx))
            .child(self.button(
                "pan-lock",
                tr("限制移动范围"),
                Action(Tool::Confine),
                p.prefs.confined,
                cx,
            ));
        if !online {
            tools = tools.child(self.button(
                "details",
                tr("图片信息"),
                Action(Tool::Details),
                false,
                cx,
            ));
        }
        if width > 680. {
            tools = tools.child(self.button(
                "minimap",
                tr("放大时显示定位小窗"),
                Cmd::Minimap,
                p.prefs.minimap,
                cx,
            ));
        }
        tools = tools.child(div().flex_1());
        if !online {
            tools = tools.child(
                chip(
                    "pic-edit",
                    if width > 740. {
                        tr("编辑与导出")
                    } else {
                        tr("编辑")
                    },
                    true,
                    t,
                )
                .gap_1()
                .child(icon("ink", 15.))
                .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::PictureEdit, w, cx))),
            );
        }
        if width > 610. {
            tools = tools.child(line(t)).child(self.theme_button(cx));
        }
        let tools = tools.child(self.bare_button(cx)).child(self.button(
            "settings",
            tr("阅读与编辑设置|Ctrl+,"),
            Cmd::Settings,
            false,
            cx,
        ));
        self.fit_tools(tools, cx)
    }

    pub(crate) fn floating_picture_hud(&self, id: TabId, width: f32, cx: &Cx) -> Div {
        let (left, right) = self.extensions.insets;
        let width = width - left - right;
        let span = (width - 18.).clamp(200., 628.);
        row()
            .absolute()
            .left(px(self.sidebar_width() + left))
            .right(px(right))
            .justify_center()
            .child(self.picture_hud(id, span, (width - span) / 2., cx))
    }
    pub(super) fn picture_hud(&self, id: TabId, width: f32, offset: f32, cx: &Cx) -> Div {
        let p = pic(cx, id);
        let t = theme(cx);
        let span = width;
        let classic = p.prefs.classic_bar;
        let n = p.files.len();
        let r = p.index as f32 / n.saturating_sub(1).max(1) as f32;
        let rtl = p.right_to_left();
        let left = self.sidebar_width() + self.extensions.insets.0 + offset;
        let margin = 18.;
        let travel = (width - 2. * margin).max(1.);
        let strip = div()
            .relative()
            .w_full()
            .h(px(16.))
            .flex_none()
            .cursor_pointer()
            .child(
                div()
                    .absolute()
                    .left(px(margin))
                    .right(px(margin))
                    .top(px(7.))
                    .h(px(3.))
                    .rounded_full()
                    .bg(t.line)
                    .child(
                        div()
                            .absolute()
                            .when(rtl, |bar| bar.right_0())
                            .h_full()
                            .rounded_full()
                            .w(px(travel * r))
                            .bg(t.accent),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .left(px(margin + travel * strip_fraction(r, rtl) - 6.))
                    .top(px(2.5))
                    .size(px(12.))
                    .rounded_full()
                    .bg(t.accent)
                    .border_1()
                    .border_color(t.surface),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, w, cx| {
                    let grab = Grab::Strip(id, left + margin, travel);
                    this.drag = Some(Drag::Picture(grab));
                    this.picture_drag(grab, e.position, w, cx);
                    cx.stop_propagation();
                }),
            );
        let index = if p.visible().len() == 2 {
            format!("{}–{} / {n}", p.index + 1, p.index + 2)
        } else {
            format!("{} / {n}", p.index + 1)
        };
        // 两侧各占剩余宽度的一半。无论尺寸标签、缩放按钮是否可见，
        // 中间翻页组的几何中心始终对准内容视口（不含文件树）。
        let navigation = row()
            .flex_none()
            .gap_1()
            .bg(t.soft)
            .rounded(px(14.))
            .child(if rtl {
                self.button("prev", tr("下一张"), Cmd::Next, false, cx)
            } else {
                self.button("prev", tr("上一张"), Cmd::Prev, false, cx)
            })
            .child(
                self.page_counter(
                    id,
                    chip("pic-index", index, false, t)
                        .font_family(mono_family(cx))
                        .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::Go, w, cx))),
                    cx,
                ),
            )
            .child(if rtl {
                self.button("next", tr("上一张"), Cmd::Prev, false, cx)
            } else {
                self.button("next", tr("下一张"), Cmd::Next, false, cx)
            });
        let width = width / prefs(cx).ui_font_scale.max(1.);
        let mut left = row()
            .flex_1()
            .min_w_0()
            .gap(px(3.))
            .when(width > 330., |b| {
                b.child(self.button(
                    "turn-left",
                    tr("逆时针旋转视图"),
                    Cmd::PictureTool(Tool::Left),
                    false,
                    cx,
                ))
                .child(self.button(
                    "rotate",
                    tr("顺时针旋转视图"),
                    Cmd::Rotate,
                    false,
                    cx,
                ))
            });
        if width > 840.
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
            .when(width > 410., |b| {
                b.child(line(t)).child(self.button(
                    "fit",
                    tr("适应窗口|Ctrl+2"),
                    Cmd::Fit(false),
                    false,
                    cx,
                ))
            })
            .when(width > 495., |b| {
                b.child(self.button("width", tr("适应宽度|Ctrl+1"), Cmd::Fit(true), false, cx))
            })
            .when(width > 555., |b| {
                b.child(self.button(
                    "actual",
                    tr("实际大小|Ctrl+0"),
                    Cmd::Zoom(1.),
                    p.camera.zoom == 1.,
                    cx,
                ))
            });
        let zoom = if p.camera.zoom > 0. {
            format!("{:.1}%", p.zoom_percent())
        } else {
            "—".into()
        };
        let steps = width >= if classic { 580. } else { 613. };
        let mut right = row()
            .flex_1()
            .min_w_0()
            .justify_end()
            .gap(px(2.))
            .when(steps, |b| {
                b.child(self.button("minus", tr("缩小|Ctrl+-"), Cmd::Scale(0.8), false, cx))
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
                b.child(self.button("plus", tr("放大|Ctrl+="), Cmd::Scale(1.25), false, cx))
            });
        if !classic {
            let pinned = p.prefs.pinned_bar;
            right = right.child(self.button(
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
        right = right.child(self.button("collapse", tr("收起底栏"), Cmd::DismissHud, false, cx));
        let bar = row()
            .w_full()
            .flex_none()
            .h(px(34.))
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
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu))
            })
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
