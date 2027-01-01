//! 固定外框和设置分页。Live 与 ExitPaint 共用一套排版；悬停、滚动、命中只装在 Live。
use super::*;
impl WorkspaceWindow {
    pub(super) fn settings(
        &self,
        dims: gpui::Size<Pixels>,
        screen: Pixels,
        mode: Paint,
        cx: &Cx,
    ) -> Div {
        let live = mode == Paint::Live;
        let t = theme(cx);
        if live && let Some(role) = self.font_picker {
            return sheet_panel(t, true)
                .w(dims.width)
                .h(dims.height)
                .bg(t.surface)
                .child(self.font_sheet(role, dims, cx));
        }
        let index = self.settings_page as usize;
        let sheets = &self.ui.sheets;
        // 等宽热区；窄窗和大字号优先缩短标题而非缩小点击面积。
        let step = ((dims.width - px(if self.settings_only { 32. } else { 80. }))
            / self.settings_scroll.len() as f32)
            .max(px(0.));
        let compact = i18n::column() >= 2 || step < px(85. * prefs(cx).ui_font_scale);
        // 极窄或大字号下，各页签保留原热区和完整提示，避免相邻标题互相遮挡。
        let icon_tabs = step
            < px(match i18n::column() {
                2 => 68.,
                3 => 78.,
                _ => 42.,
            } * prefs(cx).ui_font_scale);
        let glyphs = [
            "theme", "book", "settings", "puzzle", "file", "bars", "details", "rows", "keys",
        ];
        let mut tabs = row()
            .relative()
            .h(px(34.))
            .rounded_full()
            .bg(t.chrome)
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(px(3.) + step * sheets.tab.value())
                    .w((step - px(6.)).max(px(0.)))
                    .h(px(28.))
                    .bg(t.elevated)
                    .shadow_sm()
                    .rounded_full(),
            );
        for (i, (label, cmd)) in [
            (
                if compact {
                    tr("外观")
                } else {
                    tr("外观与字体")
                },
                Cmd::Appearance,
            ),
            (
                if compact {
                    tr("阅读")
                } else {
                    tr("阅读与编辑")
                },
                Cmd::Reading,
            ),
            (
                if compact {
                    tr("系统")
                } else {
                    tr("系统与数据")
                },
                Cmd::System,
            ),
            (
                if compact {
                    tr("插件")
                } else {
                    tr("插件与 Mod")
                },
                Cmd::Mods,
            ),
            (
                if compact {
                    tr("关联")
                } else {
                    tr("文件关联")
                },
                Cmd::Associations,
            ),
            (tr("组件"), Cmd::Components),
            (tr("关于"), Cmd::About),
            (tr("自定义菜单"), Cmd::Workbench(self.bench.surface)),
            (tr("快捷键"), Cmd::Shortcuts),
        ]
        .into_iter()
        .enumerate()
        {
            tabs = tabs.child(
                row()
                    .id(("settings-section", i))
                    .flex_none()
                    .mx(px(3.))
                    .w((step - px(6.)).max(px(0.)))
                    .h(px(28.))
                    .rounded_full()
                    .justify_center()
                    .text_color(if index == i { t.accent } else { t.muted })
                    .when(index == i, |r| r.font_weight(FontWeight::SEMIBOLD))
                    .when(index == i && cmd == Cmd::Mods, |r| {
                        r.bg(mix(
                            t.elevated,
                            t.accent,
                            0.26 * (1. - self.ui.mods_entry.value()),
                        ))
                    })
                    .when(live && compact, |r| {
                        let full = match cmd {
                            Cmd::Appearance => tr("外观与字体"),
                            Cmd::Reading => tr("阅读与编辑"),
                            Cmd::System => tr("系统与数据"),
                            Cmd::Mods => tr("插件与 Mod"),
                            Cmd::Associations => tr("文件关联"),
                            _ => label,
                        };
                        r.tooltip(move |_, cx| cx.new(|_| Tip::text(full.into())).into())
                    })
                    .when(live, |r| {
                        r.cursor_pointer()
                            .when(index != i, |r| {
                                r.hover(move |s| s.bg(t.soft).text_color(t.ink))
                            })
                            .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                            .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)))
                    })
                    .when(icon_tabs, |r| {
                        r.child(icon(glyphs[i], 16.).text_color(if index == i {
                            t.accent
                        } else {
                            t.muted
                        }))
                    })
                    .when(!icon_tabs, |r| {
                        r.child(if compact && matches!(cmd, Cmd::Workbench(_)) {
                            tr("菜单")
                        } else {
                            label
                        })
                    }),
            );
        }
        let close = self
            .settings_button(live, "close", tr("关闭设置|Esc"), Cmd::Cancel, cx)
            .map(smoke_ui!(app(cx).isolated(), |r| {
                r.relative().child(self.probe(smoke::CLOSE))
            }));
        let header = row()
            .flex_none()
            .px(px(16.))
            .gap(px(16.))
            .h(px(60.))
            .border_b_1()
            .border_color(t.line)
            .bg(t.elevated)
            .child(tabs)
            .when(!self.settings_only, |r| r.rounded_t(px(13.)).child(close));
        let handle = &self.settings_scroll[index];
        let body = match self.settings_page {
            SettingsPage::Appearance => self.appearance(live, cx),
            SettingsPage::Reading => self.reading_settings(
                live,
                if self.settings_only {
                    f32::from(screen)
                } else {
                    self.chrome.content.w
                },
                cx,
            ),
            SettingsPage::System => self.system_settings(live, cx),
            SettingsPage::Mods => self.mod_manager(live, dims.width, cx),
            SettingsPage::Associations => self.association_page(live, cx),
            SettingsPage::Components => self.components_page(live, cx),
            SettingsPage::About => self.about_page(live, cx),
            SettingsPage::Workbench => self.workbench_page(live, cx),
            SettingsPage::Shortcuts => self.shortcut_page(live, cx),
        };
        // GPUI 在 prepaint 按内容重新夹紧 track_scroll 的 offset。退出时不挂载
        // ScrollHandle，只在相同的矩形裁剪区内复现最后已夹紧的负偏移。
        let progress = sheets.content.value()
            * if self.settings_page == SettingsPage::Mods {
                0.64 + 0.36 * self.ui.mods_entry.value()
            } else {
                1.
            };
        let offset = if live { px(0.) } else { handle.offset().y };
        // 本地与市场只绘制目标列表，方向跟随指示线；不会同时挂两套输入与滚动热区。
        let shift = if self.settings_page == SettingsPage::Mods {
            f32::from(self.market.open) - self.market.ui.tab.value()
        } else {
            0.
        };
        let body = if live
            && self.studio.is_none()
            && self.paper_draft.is_none()
            && app(cx).routing.scope(self.entity_id).is_some()
            && matches!(
                self.settings_page,
                SettingsPage::Reading
                    | SettingsPage::Components
                    | SettingsPage::System
                    | SettingsPage::Appearance
                    | SettingsPage::Mods
            )
            && !self.market_visible()
        {
            col().flex_none().child(self.variant_fields(cx)).child(body)
        } else {
            body
        };
        let content = body
            .relative()
            .top(offset + px(3. * (1. - progress)))
            .left(px(12. * shift))
            .opacity(progress * (1. - shift.abs()))
            .pb(px(14.));
        let viewport = col().relative().flex_1().min_h_0().overflow_hidden();
        let viewport = if live {
            self.scroll_box(scroll::Area::Settings(index), content, cx)
        } else {
            viewport.child(content)
        };
        let mut shell = if self.settings_only {
            col()
        } else {
            sheet_panel(t, live)
        }
        .w(dims.width)
        .h(dims.height)
        .flex_none()
        .bg(t.surface)
        .map(smoke_ui!(app(cx).isolated(), |r| r.child(self.probe(smoke::SETTINGS))))
        .child(header)
        .when(
            self.studio.is_none()
                && self.paper_draft.is_none()
                && matches!(
                    self.settings_page,
                    SettingsPage::Appearance
                        | SettingsPage::Reading
                        | SettingsPage::Components
                        | SettingsPage::System
                        | SettingsPage::Mods
                        | SettingsPage::Workbench
                ),
            |r| r.child(self.scope_picker(live, cx)),
        )
        .when(self.settings_page == SettingsPage::Mods, |r| {
            r.child(self.plugin_header(live, dims.width, cx).opacity(progress))
        })
        .child(viewport);
        if self.settings_page == SettingsPage::Mods {
            let mut footer = row()
                .flex_none()
                .justify_between()
                .px(px(20.))
                .min_h(px(58.))
                .border_t_1()
                .border_color(t.line)
                .bg(t.elevated)
                .rounded_b(px(13.))
                .opacity(progress);
            if let Some(feedback) = self.plugin_feedback(live, cx) {
                return shell.child(footer.child(feedback));
            }
            for (name, label, cmd) in [
                ("open", tr("打开插件目录"), Cmd::Folder),
                (
                    "refresh",
                    if app(cx).mods.loading {
                        tr("正在扫描…")
                    } else {
                        tr("重新扫描")
                    },
                    Cmd::Reload,
                ),
            ] {
                if cmd == Cmd::Folder && !self.market.open {
                    // 目录入口在本地筛选条上；底部留给常驻统计和重扫。
                    let installed = &app(cx).mods.catalog.installed;
                    footer = footer.child(div().text_color(t.muted).text_size(ui_size(12.)).child(
                        trf!(
                            "已启用 {} / {}",
                            installed.iter().filter(|p| p.plugin.enabled).count(),
                            installed.len()
                        ),
                    ));
                    continue;
                }
                let id = anim::IconId("settings", name, 0);
                let b = row()
                    .id(name)
                    .rounded(px(8.))
                    .h(px(32.))
                    .px_3()
                    .gap_2()
                    .text_color(t.accent)
                    .when(cmd == Cmd::Reload, |r| r.bg(t.soft));
                footer =
                    footer.child(
                        if live
                            && (cmd == Cmd::Folder || !app(cx).safe_mode && !app(cx).mods.loading)
                        {
                            self.icon_events(b, id, cx)
                                .cursor_pointer()
                                .hover(move |r| r.bg(t.chrome))
                                .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    if cmd == Cmd::Reload {
                                        this.ui.icons.get_mut().kick(id);
                                    }
                                    this.act(cmd, w, cx)
                                }))
                                .child(self.glyph(id, 16., false, t.accent, cx))
                        } else {
                            b.child(icon(name, 16.).text_color(t.accent))
                                .when(live, |b| b.opacity(0.6))
                        }
                        .child(label),
                    );
            }
            shell = shell.child(footer);
        }
        shell
    }
    fn settings_button(
        &self,
        live: bool,
        name: &'static str,
        hint: &'static str,
        cmd: Cmd,
        cx: &Cx,
    ) -> Stateful<Div> {
        if live {
            self.button_in(anim::IconId("settings", name, 0), hint, cmd, false, cx)
        } else {
            row()
                .id(name)
                .flex_none()
                .justify_center()
                .w(px(30.))
                .h(px(28.))
                .child(icon(name, 17.))
        }
    }
    fn stepper(&self, live: bool, cmd: fn(i8) -> Cmd, text: String, cx: &Cx) -> Div {
        let t = theme(cx);
        let control = |delta, label: &'static str| {
            let size = prefs(cx).content_font_size;
            let disabled = matches!(cmd(delta), Cmd::DefaultSize(_))
                && delta != 0
                && reading_size(size, delta) == size;
            action(live && !disabled, label, cmd(delta), false, cx)
                .when(disabled, |b| b.opacity(0.4))
                .id(gpui::SharedString::from(format!("step-{:?}", cmd(delta))))
                .px(px(8.))
                .text_color(t.accent)
        };
        row()
            .gap(px(4.))
            .child(
                row()
                    .p(px(2.))
                    .rounded(px(9.))
                    .bg(t.chrome)
                    .child(control(-1, "−"))
                    .child(mono(cx).text_center().w(px(76.)).child(text))
                    .child(control(1, "＋")),
            )
            .child(control(0, tr("重置")))
    }
    fn appearance(&self, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let c = prefs(cx);
        if let Some(picture) = self.paper_manager {
            return self.paper_page(picture, live, cx);
        }
        if let Some(draft) = &self.studio {
            return self.studio_editor(draft, cx);
        }
        let mut roles = section(t);
        for (i, role) in font_index::Role::ALL.into_iter().enumerate() {
            let name = role.resolved(c);
            let choose =
                action(live, tr("选择字体"), Cmd::PickFont(role), true, cx).id(("choose-font", i));
            let reset = action(live, tr("恢复默认"), Cmd::ResetFont(role), false, cx)
                .id(("reset-font", i))
                .text_color(t.muted);
            roles = roles.when(i != 0, |r| r.child(divider(t))).child(
                row()
                    .h(px(71.))
                    .gap(px(6.))
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .gap(px(4.))
                            .child(
                                row()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .flex_none()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(role.title()),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(t.muted)
                                            .text_size(ui_size(12.))
                                            .child(name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .font_family(name)
                                    .text_size(ui_size(15.))
                                    .child(if i == 3 {
                                        "Aa  0123   { let x = 42; }"
                                    } else {
                                        tr("朝禊  ·  山色入窗来   Aa 123")
                                    }),
                            ),
                    )
                    .child(choose)
                    .child(reset),
            );
        }
        use asakoview_core::config::Language::*;
        let mut languages = row().flex_wrap().gap_1();
        for (lang, label) in [
            (System, tr("跟随系统")),
            (ZhHans, "简体中文"),
            (ZhHant, "繁體中文"),
            (En, "English"),
            (Ja, "日本語"),
        ] {
            languages = languages.child(action(
                live,
                label,
                Cmd::Prefer(Preference::Language(lang)),
                app(cx).config.language == lang,
                cx,
            ));
        }
        col()
            .flex_none()
            .p(px(16.))
            .gap(px(12.))
            .child(
                section(t).child(
                    row()
                        .justify_between()
                        .flex_wrap()
                        .gap_1()
                        .child(tr("界面语言（全局）"))
                        .child(languages),
                ),
            )
            .child(section(t).child(self.paper_entry(live, cx)))
            .child(self.theme_gallery(live, cx))
            .child(roles)
            .child(
                section(t)
                    .child(setting(tr("界面字号缩放")).child(self.stepper(
                        live,
                        Cmd::UiFont,
                        format!("{:.0}%", 100. * c.ui_font_scale),
                        cx,
                    )))
                    .child(divider(t))
                    .child(setting(tr("无边框窗口阴影")).child(self.switch(
                        live,
                        Cmd::Prefer(Preference::WindowShadow),
                        c.window_shadow,
                        cx,
                    )))
                    .child(divider(t))
                    .child(setting(tr("减弱界面动效")).child(self.switch(
                        live,
                        Cmd::Prefer(Preference::ReduceMotion),
                        c.reduce_motion,
                        cx,
                    ))),
            )
    }
    pub fn commit_margin(&mut self, cx: &mut App) {
        if std::mem::take(&mut self.margin_dirty) {
            app(cx).save();
        }
    }
    pub fn drag_margin(
        &mut self,
        b: Bounds<Pixels>,
        p: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal != Modal::Settings {
            return;
        }
        let value = (((p.x - b.left()) / b.size.width).clamp(0., 1.) * 35.).round() as u8;
        if prefs(cx).reading_margin_pct != value {
            set_pref_leaf(cx, "reading_margin_pct", value);
            self.margin_dirty = true;
            cx.notify();
            // 本窗立即预览；同一帧的跨窗通知只发一次。松手或失焦再复制配置送写盘线程。
            if !self.margin_refresh {
                self.margin_refresh = true;
                cx.on_next_frame(w, |this, _, cx| {
                    this.margin_refresh = false;
                    cx.refresh_windows();
                });
            }
        }
    }
    fn margins(&self, live: bool, viewport: f32, cx: &Cx) -> Div {
        let t = theme(cx);
        let c = prefs(cx);
        let pct = c.reading_margin_pct;
        let width = text_view::column_width(
            viewport,
            pct,
            c.reading_line_numbers
                && self
                    .nav
                    .reading()
                    .is_some_and(|id| tab(cx, id).text().is_some()),
        );
        let view = cx.weak_entity();
        let pressed = matches!(self.drag, Some(Drag::Margin(_)));
        let slider = gpui::canvas(
            |b, w, _| w.insert_hitbox(b, gpui::HitboxBehavior::Normal),
            move |b, hit, w, _| {
                let center = b.center().y;
                let x = b.left() + b.size.width * (pct as f32 / 35.);
                for (end, ink) in [(b.right(), t.line), (x, t.accent)] {
                    w.paint_quad(
                        gpui::fill(
                            Bounds::new(
                                point(b.left(), center - px(2.)),
                                size(end - b.left(), px(4.)),
                            ),
                            ink,
                        )
                        .corner_radii(px(2.)),
                    );
                }
                let hot = live && hit.id.is_hovered(w);
                if live {
                    let box_id = hit.id;
                    w.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, w, _| {
                        if phase.capture()
                            && hot != (b.contains(&e.position) && box_id.is_hovered(w))
                        {
                            w.refresh();
                        }
                    });
                }
                let radius = if pressed {
                    10.
                } else if hot {
                    9.
                } else {
                    8.
                };
                for (r, color) in [
                    (radius, t.accent),
                    (if pressed { 3. } else { 4.5 }, t.on_accent()),
                ] {
                    w.paint_quad(
                        gpui::fill(
                            Bounds::new(
                                point(x - px(r), center - px(r)),
                                size(px(2. * r), px(2. * r)),
                            ),
                            color,
                        )
                        .corner_radii(px(r)),
                    );
                }
                if live {
                    w.on_mouse_event(move |e: &gpui::MouseDownEvent, phase, w, cx| {
                        if phase.capture()
                            && e.button == MouseButton::Left
                            && b.contains(&e.position)
                            && hit.id.is_hovered(w)
                        {
                            let _ = view.update(cx, |this, cx| {
                                this.scroll_motion = None;
                                this.drag = Some(Drag::Margin(b));
                                this.drag_margin(b, e.position, w, cx);
                                cx.notify();
                            });
                            cx.stop_propagation();
                        }
                    });
                }
            },
        )
        .h(px(30.))
        .w_full();
        let mut presets = row().gap_2().justify_between();
        for (label, n) in [
            (tr("铺满"), 0),
            (tr("宽幅"), 8),
            (tr("舒适"), 14),
            (tr("专注"), 24),
        ] {
            presets = presets.child(
                action(live, format!("{label}  {n}%"), Cmd::Margin(n), pct == n, cx)
                    .flex_1()
                    .rounded(px(8.))
                    .text_size(ui_size(12.))
                    .when(n != pct, |d| d.bg(t.chrome)),
            );
        }
        section(t)
            .py_3()
            .gap_2()
            .child(
                row().justify_between().child(tr("左右留白")).child(
                    div()
                        .text_color(t.accent)
                        .child(trf!("每侧 {pct}% · 正文宽约 {width:.0} px", [pct, width])),
                ),
            )
            .child(
                row()
                    .gap_4()
                    .child(
                        action(live, "−", Cmd::Margin(pct.saturating_sub(1)), false, cx)
                            .id("margin-dec"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .when(live, |d| d.cursor_pointer())
                            .child(slider)
                            .map(smoke_ui!(app(cx).isolated(), |d| {
                                d.relative().child(self.probe(smoke::MARGIN))
                            })),
                    )
                    .child(
                        action(live, "+", Cmd::Margin((pct + 1).min(35)), false, cx)
                            .id("margin-inc"),
                    ),
            )
            .child(presets)
            .child(caption(
                t,
                tr("适用于文本阅览和 PDF 提取文字　 Ctrl+Alt+[ / ] 微调")
                    .replace("Ctrl+Alt+[ / ]", &keymap::hint("Ctrl+Alt+[ / Ctrl+Alt+]")),
            ))
    }
    pub(super) fn ebook_choice(&self, live: bool, cx: &Cx) -> Div {
        use config::EbookEngine::*;
        let t = theme(cx);
        let c = prefs(cx);
        let phase = self.ui.ebook_choice.value();
        let width = 108. * c.ui_font_scale.max(1.);
        let mut choices = fixed_segment(width, phase, t);
        for (engine, label) in [
            (Auto, tr("自动")),
            (Native, tr("原生引擎")),
            (Calibre, tr("Calibre 排版")),
        ] {
            let i = engine as usize;
            let selected = engine == c.ebook_engine;
            choices = choices.child(
                row()
                    .id(("ebook-engine", i))
                    .flex_none()
                    .w(px(width))
                    .h(px(28.))
                    .justify_center()
                    .rounded(px(7.))
                    .text_size(ui_size(12.))
                    .text_color(mix(
                        t.ink,
                        t.accent,
                        (1. - (phase - i as f32).abs()).max(0.),
                    ))
                    .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(label)
                    .when(live && !selected, |d| {
                        d.cursor_pointer()
                            .hover(move |b| b.text_color(t.accent))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                set_pref_leaf(cx, "ebook_engine", engine);
                                state(cx).save();
                                cx.refresh_windows();
                            }))
                    }),
            );
        }
        col()
            .gap_2()
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .justify_between()
                    .child(tr("电子书引擎"))
                    .child(choices),
            )
            .child(caption(
                t,
                match c.ebook_engine {
                    Auto => tr("流式电子书优先用原生引擎，有分页批注的书继续用分页版。"),
                    Native => tr("无需安装，正文随窗口重排。支持目录、插图和全文查找。"),
                    Calibre => tr("固定分页，支持手绘和高亮。首次排版需要 Calibre。"),
                },
            ))
    }
    fn escape_choice(&self, live: bool, cx: &Cx) -> Div {
        use config::EscapeAction::*;
        let t = theme(cx);
        let phase = self.ui.escape_choice.value();
        // 两段随容器等分，长译文和放大的字号可换行，滑块跟随实际高度。
        let mut choices = row().relative().items_stretch().child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(gpui::relative(phase * 0.5))
                .w(gpui::relative(0.5))
                .rounded(px(7.))
                .bg(t.elevated)
                .shadow_sm(),
        );
        for (action, label) in [
            (
                CloseTabOrWindow,
                tr("关闭当前标签页，若为最后一个则关闭窗口"),
            ),
            (CloseWindow, tr("直接关闭整个窗口")),
        ] {
            let selected = prefs(cx).escape_action == action;
            let weight = if action == CloseWindow {
                phase
            } else {
                1. - phase
            };
            choices = choices.child(
                col()
                    .id(("escape-action", action as usize))
                    .map(|d| {
                        #[cfg(all(test, windows))]
                        let d = window::native_tests::immersive::reading::probe(
                            d,
                            usize::MAX - 1 - action as usize,
                        );
                        d
                    })
                    .flex_1()
                    .min_w_0()
                    .justify_center()
                    .p_2()
                    .rounded(px(7.))
                    .text_center()
                    .text_size(ui_size(13.))
                    .text_color(mix(t.ink, t.accent, weight))
                    .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(label)
                    .when(live && !selected, |d| {
                        d.cursor_pointer()
                            .hover(move |b| b.text_color(t.accent))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                set_pref_leaf(cx, "escape_action", action);
                                app(cx).save();
                                cx.refresh_windows();
                            }))
                    }),
            );
        }
        section(t).py_3().gap_2()
            .child(row().justify_between()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(tr("按 Esc 时的行为")))
                .when(live && app(cx).routing.scope(self.entity_id).is_some(), |r| {
                    r.child(Self::inherit_button("escape_action", cx))
                }))
            .child(div().rounded(px(9.)).p(px(3.)).bg(t.chrome).child(choices))
            .child(caption(t, tr("适用于所有文档、图片与插件标签页。有弹窗、查找、编辑、全屏或无边框时，先退出当前层。关闭窗口时仍会检查未保存内容，并遵循托盘设置。")))
    }
    fn reading_settings(&self, live: bool, viewport: f32, cx: &Cx) -> Div {
        let t = theme(cx);
        let c = prefs(cx);
        let gap = c.page_gap;
        let mut budget = row().gap_1();
        for mb in [128, 256, 512, 768, 1024] {
            budget = budget.child(
                action(
                    live,
                    mb.to_string(),
                    Cmd::Budget(mb),
                    mb == app(cx).config.cache_limit_mb,
                    cx,
                )
                .font_family(mono_family(cx))
                .px(px(6.)),
            );
        }
        let policies = |label, mode, cmd: fn(BarPolicy) -> Cmd| {
            let mut choices = row().bg(t.chrome).rounded(px(8.)).p(px(2.));
            for (name, policy) in [
                (tr("默认"), BarPolicy::Default),
                (tr("始终隐藏"), BarPolicy::Hidden),
                (tr("始终显示"), BarPolicy::Shown),
            ] {
                choices = choices.child(
                    action(live, name, cmd(policy), mode == policy, cx)
                        .id(gpui::SharedString::from(format!("{label}-{name}")))
                        .w(px(81. * c.ui_font_scale.max(1.)))
                        .px(px(4.))
                        .text_size(ui_size(12.))
                        .when(mode == policy, |r| r.bg(t.elevated).shadow_sm()),
                );
            }
            setting(label).child(choices)
        };
        col()
            .flex_none()
            .p(px(16.))
            .gap(px(12.))
            .child(self.escape_choice(live, cx))
            .child(
                section(t)
                    .child(
                        setting(keymap::inline(tr("源码模式超出宽度自动换行　 Alt+Z"), "Alt+Z")).child(self.switch(
                            live,
                            Cmd::Wrap,
                            c.source_word_wrap,
                            cx,
                        )),
                    )
                    .child(divider(t))
                    .child(setting(tr("阅览模式显示行号")).child(self.switch(
                        live,
                        Cmd::LineNumbers,
                        c.reading_line_numbers,
                        cx,
                    )))
                    .child(divider(t))
                    .child(
                        setting(tr("限制 Markdown 图片预览高度（38%）")).child(self.switch(
                            live,
                            Cmd::MarkdownLimitImages,
                            c.markdown_limit_images,
                            cx,
                        )),
                    )
                    .child(divider(t))
                    .child(row().justify_between().gap_3().py_2()
                        .child(col().flex_1().min_w_0().gap_1()
                            .child(tr("滚动条显示章节与大纲刻度"))
                            .child(caption(t, tr("默认关闭。适用于电子书、Markdown、文本、代码、Word 及 PDF/PPT 提取文字的流式滚动条。"))))
                        .child(div().pl(px(25.)).child(self.switch(
                            live, Cmd::Prefer(Preference::OutlineTicks), c.show_scrollbar_outline_ticks, cx,
                        ))))
                    .child(divider(t))
                    .child(caption(t,tr("阅读与缩放")))
                    .child(setting(tr("默认阅读字号")).child(self.stepper(
                        live,
                        Cmd::DefaultSize,
                        format!("{:.0} px", c.content_font_size),
                        cx,
                    )))
                    .child(self.document_zoom_settings(live,cx))
                    .child(row().justify_between().gap_2()
                        .child(tr("记住每个文件的缩放大小"))
                        .child(self.switch(live, Cmd::Prefer(Preference::RememberZoom),c.pictures.remember_file_zoom,cx)))
                    .child(div().text_color(t.muted).text_size(ui_size(12.)).child(tr(
                        "记住文档和图片上次手动调整的比例。选择适应窗口、适应宽度或实际大小会清除当前视图的手动比例。",
                    ))),
            )
            .child(self.margins(live, viewport, cx))
            .child(self.brush_settings(live, cx))
            .child(section(t).py_3().child(self.ebook_choice(live, cx)))
            // 与看图卡片内的其它开关使用同一个命令通道；独立设置窗也按所绑定的作用域写入。
            .child(
                self.picture_settings(
                    live,
                    col().gap_2().child(row().justify_between()
                        .child(tr("进度条悬停显示缩略图"))
                        .child(self.switch(live,Cmd::Prefer(Preference::HoverThumbnail),c.pictures.hover_thumbnail,cx)))
                    .child(row().justify_between().gap_2()
                        .child(tr("首尾图片边界提示"))
                        .child(self.switch(live,Cmd::Prefer(Preference::BoundaryHint),c.pictures.show_boundary_hint,cx)))
                    .child(row().justify_between().gap_2()
                        .child(tr("启用在线地图与地名"))
                        .child(self.switch(live,Cmd::Prefer(Preference::OnlineMap),c.pictures.map_online_enabled,cx)))
                    .child(div().text_color(t.muted).child(tr("开启后将向 OpenStreetMap 请求地图瓦片，并向 Nominatim 发送拍摄坐标查询地名。")))
                    .child(row().child(picture::chip("clear-map-cache",tr("清除地图缓存"),true,t)
                        .when(live,|b|b.on_click(cx.listener(|v,_,_,cx|v.clear_map_cache(cx))))))
                    .child(row()
                        .justify_between()
                        .child(tr("适应窗口或宽度时保留边缘留白"))
                        .child(self.switch(
                            live,
                            Cmd::Prefer(Preference::FitMargin),
                            c.pictures.fit_margin,
                            cx,
                        ))),
                    cx,
                ),
            )
            .child(section(t).child(self.reading_choices(live, None, cx))
                .child(divider(t))
                .child(setting(tr("双页首页独立成页")).child(self.switch(live, Cmd::CoverPage, c.double_cover_page, cx))))
            .child(
                section(t)
                    .child(policies(tr("顶部工具栏"), c.toolbar, Cmd::Toolbar))
                    .child(divider(t))
                    .child(row().justify_between().gap_3().py_2()
                        .child(col().flex_1().min_w_0().gap_1().child(tr("显示上方工具栏收起按钮"))
                            .child(caption(t, tr("关闭后隐藏顶部工具栏和 Markdown 格式栏的收起箭头。"))))
                        .child(self.switch(live, Cmd::Prefer(Preference::ToolbarCollapseButton), c.show_toolbar_collapse_button, cx)))
                    .child(divider(t))
                    .child(setting(tr("在顶部工具栏显示页码和翻页箭头")).child(self.switch(
                        live, Cmd::ToolbarCounter, c.show_toolbar_page_counter, cx,
                    )))
                    .child(divider(t))
                    .when(
                        self.supports(Cmd::ViewMenu, cx) || self.nav.reading().is_some(),
                        |d| d.child(policies(tr("底部阅读栏"), c.hud, Cmd::Hud)).child(divider(t)),
                    )
                    .child(row().justify_between().gap_3().py_2()
                        .child(col().flex_1().min_w_0().gap_1().child(tr("显示下方工具栏收起按钮"))
                            .child(caption(t, tr("关闭后隐藏底部阅读栏和图片栏的收起按钮。"))))
                        .child(self.switch(live, Cmd::Prefer(Preference::HudCollapseButton), c.show_hud_collapse_button, cx)))
                    .child(divider(t))
                    .child(setting(tr("沉浸全屏鼠标靠近底部浮现下方栏")).child(self.switch(
                        live, Cmd::Prefer(Preference::FullscreenHover), c.fullscreen_bottom_bar_hover, cx,
                    )))
                    .when(self.supports(Cmd::AutoHud, cx), |d| {
                        d.child(divider(t)).child(
                            row()
                                .justify_between()
                                .h(px(60.))
                                .child(col().gap(px(3.)).child(tr("翻页时自动显示底部栏")).child(
                                    caption(
                                        t,
                                        tr("默认模式下短暂显示页码。收起工具栏或始终隐藏时不弹出。"),
                                    ),
                                ))
                                .child(self.switch(
                                    live,
                                    Cmd::AutoHud,
                                    c.show_hud_on_page_change,
                                    cx,
                                )),
                        )
                    }),
            )
            .child(
                section(t)
                    .child(self.paper_entry(live,cx)).child(divider(t))
                    .when(self.supports(Cmd::Swap, cx), |d| {
                        d.child(
                            row()
                                .h(px(59.))
                                .justify_between()
                                .child(
                                    col()
                                        .gap(px(3.))
                                        .child(tr("文档滚轮行为反转（不含图片）"))
                                        .child(caption(
                                            t,
                                            if c.swap_wheel_zoom {
                                                tr("滚轮缩放，Ctrl + 滚轮滚动")
                                            } else {
                                                tr("滚轮滚动，Ctrl + 滚轮缩放")
                                            },
                                        )),
                                )
                                .child(self.switch(live, Cmd::Swap, c.swap_wheel_zoom, cx)),
                        )
                        .child(divider(t))
                        .child(
                            row()
                                .h(px(59.))
                                .justify_between()
                                .child(col().gap(px(3.)).child(tr("自由锚点缩放")).child(caption(
                                    t,
                                    tr("默认窄页居中。开启后，窄页也会跟随指针左右移动。"),
                                )))
                                .child(self.switch(live, Cmd::FreeAnchor, c.free_zoom_anchor, cx)),
                        )
                        .child(divider(t))
                    })
                    .when(self.supports(Cmd::Seam, cx), |d| {
                        d.child(
                            setting(tr("页间距")).child(
                                row()
                                    .gap_1()
                                    .child(action(live, tr("无缝"), Cmd::Gap(0.), gap == 0., cx))
                                    .child(self.settings_button(
                                        live,
                                        "minus",
                                        tr("减小间距"),
                                        Cmd::Gap((gap - 1.).max(0.)),
                                        cx,
                                    ))
                                    .child(
                                        mono(cx)
                                            .w(px(46. * c.ui_font_scale.max(1.)))
                                            .text_center()
                                            .child(format!("{gap:.0} px")),
                                    )
                                    .child(self.settings_button(
                                        live,
                                        "plus",
                                        tr("增大间距"),
                                        Cmd::Gap((gap + 1.).min(24.)),
                                        cx,
                                    )),
                            ),
                        )
                        .child(divider(t))
                    })
                    .child(setting(tr("PDF 与看图缓存预算（各自独立）· MiB")).child(budget))
.child(div().text_color(t.muted).child(tr("两个缓存分别使用此预算。Markdown 媒体单独管理。"))),
            )
    }
    fn external_image_settings(&self, live: bool, cx: &Cx) -> Div {
        let t = theme(cx);
        let editor = app(cx).config.external_image_editor.as_ref();
        let external = editor.is_some_and(|e| e.ctrl_e);
        let mut choices = row().p(px(3.)).rounded(px(9.)).bg(t.chrome);
        for (on, label) in [(false, tr("内置编辑器")), (true, tr("外部编辑器"))] {
            let enabled = !on || editor.is_some();
            let selected = on == external;
            choices = choices.child(
                action(
                    live && enabled,
                    label,
                    Cmd::Prefer(Preference::ExternalImageShortcut(on)),
                    selected,
                    cx,
                )
                .when(selected, |b| b.bg(t.elevated).shadow_sm())
                .when(!enabled, |b| b.opacity(0.5)),
            );
        }
        section(t)
            .child(setting(tr("外部图片编辑器（全局）")).px_2().child(action(
                live,
                tr("选择程序…"),
                Cmd::PickImageEditor,
                true,
                cx,
            )))
            .when_some(editor, |d, editor| {
                let path = editor.executable.display().to_string();
                d.child(
                    row()
                        .gap_2()
                        .px_2()
                        .pb_2()
                        .child(
                            div()
                                .id("image-editor-path")
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(ui_size(12.))
                                .text_color(t.muted)
                                .child(path.clone())
                                .when(live, |r| {
                                    r.tooltip(move |_, cx| {
                                        cx.new(|_| Tip::text(path.clone())).into()
                                    })
                                }),
                        )
                        .child(action(live, tr("移除"), Cmd::ClearImageEditor, false, cx)),
                )
            })
            .child(divider(t))
            .child(
                setting(keymap::inline(tr("看图时按 Ctrl+E"), "Ctrl+E"))
                    .px_2()
                    .child(choices),
            )
    }
    fn system_settings(&self, live: bool, cx: &Cx) -> Div {
        use Preference::*;
        let t = theme(cx);
        let c = prefs(cx);
        let data_path = app(cx).data_dir.as_ref().map_or_else(
            || tr("系统用户数据目录不可用").to_owned(),
            |p| p.display().to_string(),
        );
        let heading = |label: &'static str| {
            row()
                .mt(px(5.))
                .mb(px(5.))
                .gap_3()
                .text_color(t.muted)
                .text_size(ui_size(12.))
                .child(label)
                .child(div().flex_1().h(px(1.)).bg(t.line))
        };
        let check = |pref, label: &'static str, on: bool, nested: bool, enabled: bool| {
            let cmd = Cmd::Prefer(pref);
            let id = anim::IconId(label, "check", 0);
            let check = if live && enabled {
                self.glyph(id, 13., on, t.on_accent(), cx)
            } else {
                icon("check", 13.).text_color(t.on_accent())
            };
            row()
                .id(label)
                .h(px(37.))
                .gap(px(10.))
                .px_2()
                .rounded_md()
                .when(nested, |r| r.ml(px(26.)))
                .when(!enabled, |r| r.text_color(t.muted).opacity(0.65))
                .when(enabled && live, |r| {
                    self.icon_events(r, id, cx)
                        .cursor_pointer()
                        .hover(move |s| s.bg(t.chrome))
                        .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                        .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)))
                })
                .child(
                    row()
                        .size(px(16.))
                        .justify_center()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(if on { t.accent } else { t.muted })
                        .when(on, |d| d.bg(t.accent).child(check)),
                )
                .child(label)
        };
        let mut choices = row().p(px(3.)).rounded(px(9.)).bg(t.chrome);
        for (new, label) in [(false, tr("标签页内打开")), (true, tr("新窗口独立打开"))]
        {
            let selected = new == c.open_in_new_window;
            choices = choices.child(
                action(live, label, Cmd::Prefer(OpenWindow(new)), selected, cx)
                    .w(px(119. * c.ui_font_scale.max(1.)))
                    .px(px(4.))
                    .h(px(30.))
                    .when(selected, |s| s.bg(t.elevated).shadow_sm()),
            );
        }
        let toggle = |label: &'static str, pref, on| {
            row()
                .h(px(42.))
                .justify_between()
                .px_2()
                .child(label)
                .child(self.switch(live, Cmd::Prefer(pref), on, cx))
        };
        col()
            .flex_none()
            .p(px(16.))
            .gap(px(12.))
            .child(
                section(t)
                    .child(setting(tr("新打开文档的默认方式")).px_2().child(choices))
                    .child(divider(t))
                    .child(toggle(
                        tr("编辑当前图片时打开新窗口"),
                        EditImageWindow,
                        c.edit_image_in_new_window,
                    ))
                    .child(divider(t))
                    .child(toggle(tr("双击关闭标签页"),DoubleClickClose,c.double_click_close))
                    .child(heading(tr("标签页")))
                    .child(setting(tr("垂直标签页")).child(self.switch(live,Cmd::ToggleVerticalTabs,c.tabs.axis==config::TabAxis::Vertical,cx)))
                    .child(setting(tr("固定展开")).child(self.switch(live,Cmd::TabPin,c.tabs.pinned,cx)))
                    .child(setting(tr("悬停临时展开")).child(self.switch(live,Cmd::TabHover,c.tabs.hover_expand,cx)))
                    .child(setting(tr("标签栏宽度")).child(row().gap_2()
                        .child(action(live,"−",Cmd::TabWidth(c.tabs.width-10),false,cx))
                        .child(format!("{} px",c.tabs.width))
                        .child(action(live,"+",Cmd::TabWidth(c.tabs.width+10),false,cx))
                        .child(action(live,tr("还原"),Cmd::TabWidth(240),false,cx))))
                    .child(divider(t))
                    .child(toggle(
                        tr("自动在所属工作区打开文件（全局）"),
                        RouteWorkspaces,
                        app(cx).config.route_workspaces,
                    ))
                    .child(
                        caption(
                            t,
                            tr("点击顶栏工作区图标切换或管理。关闭自动分流后，双击文件使用普通窗口。"),
                        )
                        .px_2()
                        .pb_1(),
                    ),
            )
            .child(self.external_image_settings(live, cx))
            .child(
                section(t)
                    .child(heading(tr("启动时页面")))
                    .child(check(
                        Recent,
                        tr("主页显示最近打开的文件列表"),
                        c.show_recent_on_home,
                        false,
                        true,
                    ))
                    .child(check(
                        KeepFiles,
                        tr("保留之前打开的文件"),
                        c.keep_open_files,
                        false,
                        true,
                    ))
                    .child(check(
                        Restore,
                        tr("启动时加载之前关闭时正在浏览的文件"),
                        c.restore_last_session,
                        false,
                        c.keep_open_files,
                    ))
                    .child(
                        check(
                            Position,
                            tr("定位到之前阅读的位置"),
                            c.restore_reading_position,
                            false,
                            true,
                        )
                        .child(
                            div()
                                .text_size(ui_size(12.))
                                .text_color(t.muted)
                                .child(tr("手动打开时也生效")),
                        ),
                    ),
            )
            .child(
                section(t)
                    .child(check(
                        RememberWindowBounds,
                        tr("记住上次关闭时的窗口位置和大小"),
                        app(cx).config.remember_window_bounds,
                        false,
                        true,
                    ))
                    .child(caption(t, tr("关闭主阅读窗口时保存位置与大小，下次启动恢复；若原屏幕已断开则自动回到当前屏幕。"))
                        .ml(px(34.)).mr_2().mb_2()),
            )
            .child(
                section(t)
                    .child(heading(tr("系统托盘（全局）")))
                    .child(toggle(
                        tr("最小化时隐藏到右下角系统托盘"),
                        Minimize,
                        app(cx).config.minimize_to_tray,
                    ))
                    .child(toggle(
                        tr("关闭最后一个窗口后驻留托盘"),
                        Close,
                        app(cx).config.close_to_tray,
                    ))
                    .child(
                        div()
                            .px_2()
                            .text_color(t.muted)
                            .text_size(ui_size(12.))
                            .child(keymap::inline(tr("关闭会释放标签，按上方设置记忆会话。最小化保留全部标签。Ctrl+Q 完全退出。"), "Ctrl+Q")),
                    ),
            )
            .child(
                section(t)
                    .child(heading(tr("随 Windows 启动（全局）")))
                    .child(toggle(tr("开机自动启动 AsakoView"), Autostart, app(cx).config.autostart))
                    .child(check(
                        StartHidden,
                        tr("开机自启时最小化到托盘"),
                        app(cx).config.autostart_minimized,
                        true,
                        app(cx).config.autostart,
                    )),
            )
            .child(
                section(t)
                    .py(px(15.))
                    .gap(px(10.))
                    .child(row().justify_between().child(heading(tr("用户数据与备份"))).child(action(live,tr("还原全局设置"),Cmd::ResetPrefs(true),false,cx)))
                    .child(
                        div()
                            .truncate()
                            .text_size(ui_size(12.))
                            .text_color(t.muted)
                            .child(data_path.clone())
                            .id("data-path")
                            .when(live, |r| {
                                r.tooltip(move |_, cx| {
                                    cx.new(|_| Tip::text(data_path.clone())).into()
                                })
                            }),
                    )
                    .child(caption(
                        t,
                        tr("包含设置、阅读位置、标注与用户插件，不含文档原件。"),
                    ))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(action(live, tr("打开数据目录"), Cmd::DataFolder, false, cx))
                            .child(div().flex_1())
                            .child(action(live, tr("导出备份…"), Cmd::Backup(false), true, cx))
                            .child(
                                action(live, tr("导入备份…"), Cmd::Backup(true), false, cx)
                                    .border_1()
                                    .border_color(t.line),
                            ),
                    ),
            )
    }
    pub(crate) fn restore_preferences(&mut self, section: Option<&str>, cx: &mut Cx) {
        let a = state(cx);
        let scope = a.routing.scope(self.entity_id);
        let previous = a.config.clone();
        let result = if section == Some("pictures") {
            a.config.reset_picture_only(scope)
        } else if let Some(section) = section {
            a.config.revert_section(scope, section)
        } else {
            a.config.revert_all_overrides(scope)
        };
        if let Err(e) = result {
            return self.notify(e.to_string(), cx);
        }
        a.sync_preferences(&previous);
        a.save();
        cx.refresh_windows();
    }
    pub(crate) fn confirm_reset(&mut self, global: bool, w: &mut Window, cx: &mut Context<Self>) {
        let name = app(cx).routing.name(w).map(str::to_owned);
        let prompt = w.prompt(
            gpui::PromptLevel::Warning,
            if global {
                tr("还原全局设置？")
            } else {
                tr("还原当前窗口的偏好设置？")
            },
            Some(if global {
                tr("重置语言、自动分流、窗口记忆、托盘、缓存与更新偏好。不改变 Windows 集成或个人数据。")
            } else {
                tr("重置外观、阅读、看图和标签偏好。不删除收藏、文档、批注或阅读进度。")
            }),
            &[tr("取消"), tr("还原默认值")],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            if prompt.await != Ok(1) {
                return;
            }
            let _ = this.update_in(cx, |this, w, cx| {
                if app(cx).backup_busy || name.as_deref() != app(cx).routing.name(w) {
                    return;
                }
                let a = state(cx);
                if global {
                    let defaults = AppConfig::default();
                    a.config.route_workspaces = defaults.route_workspaces;
                    a.config.remember_window_bounds = defaults.remember_window_bounds;
                    a.config.last_window_bounds = None;
                    a.config.last_window_bounds_at = 0;
                    a.config.close_to_tray = defaults.close_to_tray;
                    a.config.minimize_to_tray = defaults.minimize_to_tray;
                    a.config.check_updates = defaults.check_updates;
                    a.config.market_auto_refresh = defaults.market_auto_refresh;
                    a.config.update_source = defaults.update_source;
                    a.config.cache_limit_mb = defaults.cache_limit_mb;
                    let refreshed = Preference::Language(defaults.language).apply(a, None);
                    TextureCache::resize(defaults.cache_limit_mb, w, cx);
                    if let Err(e) = refreshed {
                        cx.refresh_windows();
                        return this.notify(e.to_string(), cx);
                    }
                } else {
                    this.bench = Default::default();
                    let previous = a.config.clone();
                    let result = if let Some(name) = name {
                        a.config.revert_workspace(&name)
                    } else {
                        a.config.ordinary.reset(false);
                        a.config.normalize()
                    };
                    if let Err(err) = result {
                        return this.notify(err.to_string(), cx);
                    }
                    a.sync_preferences(&previous);
                    a.save();
                }
                this.notify(tr("已还原默认值"), cx);
                cx.refresh_windows();
            });
        })
        .detach();
    }
    fn extension_bar_settings(&self, live: bool, cx: &Cx) -> Div {
        use config::{DockSide, ExtensionBar::*};
        let t = theme(cx);
        let mut choices = row().flex_wrap().gap_1();
        for (label, mode) in [
            (tr("无扩展时隐藏"), WhenAvailable),
            (tr("保持显示"), Always),
            (tr("保持隐藏"), Hidden),
            (tr("隐藏，鼠标靠近时显示"), Hover),
        ] {
            let active = prefs(cx).extension_bar == mode;
            choices = choices.child(
                action(live, label, Cmd::ExtensionBar(mode), active, cx)
                    .rounded_full()
                    .flex_none()
                    .when(!active, |b| b.text_color(t.muted)),
            );
        }
        let mut side = row().flex_none().rounded_full().bg(t.chrome).p(px(2.));
        for (label, mode) in [(tr("左侧"), DockSide::Left), (tr("右侧"), DockSide::Right)] {
            let active = prefs(cx).extension_bar_side == mode;
            side = side.child(
                action(live, label, Cmd::BarSide(mode), active, cx)
                    .rounded_full()
                    .h(px(26.))
                    .when(active, |b| b.bg(t.elevated).shadow_sm())
                    .when(!active, |b| b.text_color(t.muted)),
            );
        }
        section(t)
            .mb_3()
            .gap_1()
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("扩展图标栏")),
                    )
                    .child(
                        row()
                            .gap_2()
                            .text_size(ui_size(12.))
                            .child(caption(t, tr("扩展栏位置")))
                            .child(side),
                    ),
            )
            .child(choices.text_size(ui_size(12.)))
    }

    fn local_plugin_tools(&self, live: bool, cx: &Cx) -> Div {
        use market_page::{LocalFilter::*, filter_pill};
        let t = theme(cx);
        let m = &self.market;
        let mut filters = row().gap_1().flex_wrap();
        for (key, label) in [
            (All, tr("全部")),
            (Enabled, tr("已启用")),
            (Disabled, tr("已停用")),
            (Updates, tr("可更新")),
        ] {
            let count = (key == Updates).then_some(m.ui.updates);
            let selected = m.ui.local_filter == key;
            if count == Some(0) && !selected {
                continue;
            }
            filters = filters.child(filter_pill(label, selected, count, live, t).when(
                live && !selected,
                |b| {
                    b.on_click(cx.listener(move |v, _, _, cx| {
                        v.market.ui.local_filter = key;
                        cx.notify();
                    }))
                },
            ));
        }
        row()
            .flex_wrap()
            .justify_between()
            .gap_2()
            .mb_3()
            .child(filters)
            .child(
                action(live, tr("打开插件目录"), Cmd::Folder, false, cx)
                    .flex_none()
                    .text_size(ui_size(12.))
                    .text_color(t.accent)
                    .gap_2()
                    .child(icon("open", 15.).text_color(t.accent)),
            )
    }

    fn mod_manager(&self, live: bool, width: Pixels, cx: &Cx) -> Div {
        use asakoview_plugin::Hook::*;
        use market_page::{LocalFilter, badge, plugin_icon};
        let t = theme(cx);
        let mods = &app(cx).mods;
        let catalog = &mods.catalog;
        if self.market.open {
            return self.market_panel(live, width, cx);
        }
        let warning = if app(cx).safe_mode {
            tr("安全模式 · 本次启动未加载插件。正常启动即可恢复。")
        } else {
            tr(
                "只启用信任的扩展。交互视图可联网，本机脚本能读写文件、执行命令。启动异常时用 --safe-mode 跳过扩展。",
            )
        };
        let mut list = col()
            .flex_none()
            .p(px(16.))
            .child(
                row()
                    .gap_2()
                    .mb_3()
                    .child(icon("details", 16.).text_color(t.accent))
                    .child(caption(t, warning).min_w_0().text_color(t.ink)),
            )
            .child(self.extension_bar_settings(live, cx))
            .child(self.local_plugin_tools(live, cx));
        let card = || {
            col()
                .flex_none()
                .rounded(px(11.))
                .border_1()
                .border_color(t.line)
                .bg(t.elevated)
                .p(px(15.))
                .mb_3()
                .gap_2()
        };
        let caption = || div().text_size(ui_size(12.)).text_color(t.muted);
        let mut shown = 0;
        for (i, item) in catalog.installed.iter().enumerate() {
            let p = &item.plugin;
            let m = &p.manifest;
            let available = self.market.available(i, cx);
            let visible = match self.market.ui.local_filter {
                LocalFilter::All => true,
                LocalFilter::Disabled => !p.enabled,
                LocalFilter::Enabled => p.enabled,
                LocalFilter::Updates => available.is_some(),
            };
            if !visible {
                continue;
            }
            shown += 1;
            let script = item.script();
            let hooks = [Load, OpenDocument, SaveDocument, Selection, ModeChange]
                .into_iter()
                .any(|h| m.hooks.entry(h).is_some());
            let badges = [
                (tr("交互视图"), !m.views.is_empty()),
                (tr("主题"), m.theme.is_some()),
                (tr("脚本"), m.scripted()),
                (tr("钩子"), hooks),
            ]
            .into_iter()
            .filter(|(_, show)| *show)
            .map(|(label, _)| badge(label, t));
            let mut head = row()
                .gap_2()
                .child(plugin_icon(
                    m.icon.as_deref(),
                    !m.scripted() && m.views.is_empty(),
                    t,
                ))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(ui_size(14.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(m.name.clone()),
                                )
                                .child(
                                    badge(market::source_label(i, cx), t)
                                        .bg(t.soft)
                                        .text_color(t.accent),
                                )
                                .children(badges)
                                .when(available.is_some(), |d| {
                                    d.child(
                                        badge(tr("可更新"), t)
                                            .bg(t.accent)
                                            .text_color(t.on_accent()),
                                    )
                                }),
                        )
                        .child(caption().truncate().child({
                            let version = market::version_text(&m.version);
                            if m.author.is_empty() {
                                format!("v{version}")
                            } else {
                                format!("v{version}   ·   {}", m.author)
                            }
                        })),
                );
            if let Some(theme) = item.theme() {
                for index in [0, 6, 7] {
                    head = head.child(div().size(px(12.)).rounded_full().bg(rgb(if t.is_dark {
                        theme.dark[index]
                    } else {
                        theme.light[index]
                    })));
                }
            }
            let (anchor, emphasis) = self.plugin_target(&m.id);
            list = list.child(
                card()
                    .id(gpui::SharedString::from(format!("plugin-card-{}", m.id)))
                    .anchor_scroll(anchor)
                    .border_color(mix(t.line, t.accent, emphasis))
                    .child(head.child(self.switch(
                        live && !mods.loading
                            && !self.market.uninstalling
                            && !mods.cleaning.contains(&m.id),
                        Cmd::Toggle(i),
                        p.enabled,
                        cx,
                    )))
                    .when(!m.description.is_empty(), |d| {
                        d.child(m.description.clone())
                    })
                    // 操作行紧随简介，不让多个视图、命令和控制台把更新入口推到屏外。
                    .child(self.plugin_source(i, live, cx))
                    .when(m.api == 2 || m.scripted(), |d| {
                        let mut permissions = vec![];
                        if !m.views.is_empty() {
                            permissions.push(tr("交互视图 · 可联网"));
                        }
                        if m.capabilities.iter().any(|s| s == "reader") {
                            permissions.push(tr("读取选区与控制阅读器"));
                        }
                        if !m.contributions.is_empty() {
                            permissions.push(tr("原生界面入口"));
                        }
                        if m.gallery_provider.is_some() {
                            permissions.push(tr("按需解析图集"));
                        }
                        if m.scripted() {
                            permissions.push(tr("本机脚本 · 完整用户权限"));
                        }
                        d.when(!permissions.is_empty(), |d| {
                            d.child(row().flex_wrap().gap(px(5.)).children(
                                permissions.into_iter().map(|label| {
                                    badge(label, t)
                                        .bg(mix(t.elevated, t.soft, 0.7))
                                        .text_color(t.accent)
                                }),
                            ))
                        })
                    })
                    .children(m.views.iter().enumerate().map(|(j, v)| {
                        let key = format!("{}/{}", m.id, v.id);
                        let selected = app(cx).config.extension_home.as_ref() == Some(&key);
                        let side = v.location == asakoview_plugin::Location::Sidebar;
                        let preferred = v.extensions.iter().all(|ext| {
                            app(cx)
                                .config
                                .extension_overrides
                                .get(&ext.to_ascii_lowercase())
                                == Some(&key)
                        });
                        let kind = if side {
                            tr("侧边栏")
                        } else {
                            tr("交互视图")
                        };
                        let details = if v.extensions.is_empty() {
                            kind.to_owned()
                        } else {
                            format!("{kind}   ·   .{}", v.extensions.join("   ."))
                        };
                        col()
                            .gap_1()
                            .border_t_1()
                            .border_color(t.line)
                            .pt_2()
                            .child(div().truncate().child(v.title.clone()))
                            .child(caption().child(details))
                            .when(p.enabled, |d| {
                                d.child(
                                    row()
                                        .flex_wrap()
                                        .gap_1()
                                        .when(!v.extensions.is_empty(), |r| {
                                            r.child(
                                                action(
                                                    live,
                                                    if preferred {
                                                        tr("恢复默认打开方式")
                                                    } else {
                                                        tr("优先用此视图打开")
                                                    },
                                                    Cmd::ViewDefault(i, j),
                                                    preferred,
                                                    cx,
                                                )
                                                .id(gpui::SharedString::from(format!(
                                                    "default-{key}"
                                                )))
                                                .text_size(ui_size(12.)),
                                            )
                                        })
                                        .when(p.enabled && !side, |r| {
                                            r.child(
                                                action(
                                                    live,
                                                    if selected {
                                                        tr("恢复原生主页")
                                                    } else {
                                                        tr("设为主页")
                                                    },
                                                    Cmd::ViewHome(i, j),
                                                    selected,
                                                    cx,
                                                )
                                                .id(gpui::SharedString::from(format!("home-{key}")))
                                                .text_size(ui_size(12.)),
                                            )
                                        })
                                        .when(p.enabled, |r| {
                                            r.child(
                                                action(
                                                    live,
                                                    tr("打开视图"),
                                                    Cmd::OpenView(i, j),
                                                    false,
                                                    cx,
                                                )
                                                .id(gpui::SharedString::from(format!("open-{key}")))
                                                .bg(t.soft)
                                                .text_color(t.accent)
                                                .text_size(ui_size(12.)),
                                            )
                                        }),
                                )
                            })
                    }))
                    .when_some(script, |d, script| {
                        let active = mods
                            .running
                            .values()
                            .filter(|r| r.plugin == m.id)
                            .map(|r| r.cancel.clone())
                            .collect::<Vec<_>>();
                        let open = self.console.as_ref() == Some(&m.id);
                        let id = m.id.clone();
                        let mut tools = row().flex_wrap().gap(px(6.));
                        for (n, label) in [
                            (
                                0,
                                if open {
                                    tr("收起 Console")
                                } else {
                                    tr("Console 日志")
                                },
                            ),
                            (1, tr("清空日志")),
                            (2, tr("停止运行")),
                        ] {
                            if n == 1 && !open || n == 2 && active.is_empty() {
                                continue;
                            }
                            if n == 2 {
                                tools = tools
                                    .child(div().flex_1())
                                    .child(div().text_color(t.accent).child(tr("●  运行中")));
                            }
                            let id = id.clone();
                            let script = script.clone();
                            let stops = active.clone();
                            tools = tools.child(
                                row()
                                    .id(("console", i * 3 + n))
                                    .rounded(px(7.))
                                    .h(px(29.))
                                    .px(px(9.))
                                    .bg(if n == 2 { t.soft } else { t.chrome })
                                    .text_color(t.accent)
                                    .text_size(ui_size(12.))
                                    .child(label)
                                    .when(live, |r| {
                                        r.cursor_pointer()
                                            .hover(move |r| r.bg(t.soft))
                                            .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                match n {
                                                    0 => this.console = (!open).then(|| id.clone()),
                                                    1 => {
                                                        script.drain_logs();
                                                    }
                                                    _ => {
                                                        for stop in &stops {
                                                            stop.stop();
                                                        }
                                                    }
                                                }
                                                cx.refresh_windows();
                                            }))
                                    }),
                            );
                        }
                        d.child(tools).when(open, |d| {
                            let logs = script.logs();
                            let mut output = col()
                                .flex_none()
                                .bg(t.chrome)
                                .rounded(px(8.))
                                .gap(px(5.))
                                .p(px(12.))
                                .text_size(ui_size(12.))
                                .font_family(mono_family(cx));
                            if logs.is_empty() {
                                output =
                                    output.child(div().text_color(t.muted).child(tr("暂无输出")));
                            }
                            for entry in logs.iter().rev() {
                                output =
                                    output.child(format!("[{:?}]  {}", entry.level, entry.message));
                            }
                            d.child(output)
                        })
                    }),
            );
        }
        if shown == 0 && self.market.ui.local_filter != LocalFilter::All {
            list = list.child(
                card().child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .gap_2()
                        .child(tr("没有符合筛选条件的本地插件"))
                        .child(
                            market_page::filter_pill(tr("清空筛选"), false, None, live, t)
                                .text_color(t.accent)
                                .bg(t.soft)
                                .when(live, |b| {
                                    b.on_click(cx.listener(|v, _, _, cx| {
                                        v.market.ui.local_filter = LocalFilter::All;
                                        cx.notify();
                                    }))
                                }),
                        ),
                ),
            );
        }
        for err in &catalog.errors {
            list = list.child(
                card()
                    .child(
                        div()
                            // 插件错误路径使用卡片实底校正，不能让浅红字融入浅纸。
                            .text_color(readable(rgb(0xc56651), t.elevated))
                            .child(trf!("异常  ·  {}", err.path.display())),
                    )
                    .child(caption().child(err.message.clone())),
            );
        }
        if self.market.ui.local_filter == LocalFilter::All
            && catalog.installed.is_empty()
            && catalog.errors.is_empty()
            && !app(cx).safe_mode
        {
            list = list.child(
                card()
                    .items_center()
                    .py(px(28.))
                    .child(icon("puzzle", 26.).text_color(t.accent))
                    .child(if mods.loading {
                        tr("正在扫描…")
                    } else {
                        tr("还没有本地插件")
                    })
                    .when(!mods.loading, |d| {
                        d.child(
                            caption()
                                .text_center()
                                .child(tr("可导入插件文件夹或 ZIP，也可在插件市场试用离线示例。")),
                        )
                    }),
            );
        }
        list
    }
}
