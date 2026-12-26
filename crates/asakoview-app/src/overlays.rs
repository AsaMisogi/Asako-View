//! 阅读控件只覆盖画布，不参与连续布局。工具切换、菜单与键盘最终都调用同一条命令。
use super::*;
mod about;
mod components_page;
pub(crate) mod market_page;
mod settings;
use gpui::Stateful;
type Cx<'a> = Context<'a, WorkspaceWindow>;
/// 退场层只读最后一帧的内容。禁止给它注册命中、滚动、编辑器或提示。
#[derive(Clone, Copy, PartialEq)]
enum Paint {
    Live,
    ExitPaint,
}

pub struct PaletteSnapshot {
    text: String,
    rows: Vec<Action>,
    choice: usize,
}
pub fn settings_size(view: gpui::Size<Pixels>) -> gpui::Size<Pixels> {
    let side = |v: Pixels, max| (v - px(48.)).clamp(px(0.), px(max));
    size(side(view.width, 680.), side(view.height, 700.))
}
pub fn palette_top(height: Pixels) -> Pixels {
    (height * 0.13).max(px(84.))
}
type Action = (Cmd, String, &'static str, &'static str);
/// 默认底栏有三个唤醒源：短暂的页码反馈、鼠标靠近、正在操作的输入框/菜单。
/// 只在淡入淡出期间申请帧；静止阅读不轮询，也不留透明热区抢走滚轮与选词事件。
#[derive(Default)]
pub struct HudState {
    near: bool,
    counter_wheel: CounterWheel,
    pulse: Option<gpui::Task<()>>,
    until: Option<Instant>,
    badge: Option<TabId>,
    badge_alpha: anim::Tween,
    alpha: anim::Tween,
}

/// 底栏只收自己的滚动余量，不借用画布的滚轮/缩放惯性。随窗口创建、切签时清空。
/// 正数前进，负数后退；一个合并包可以跨多组，但只调用一次跳转。
#[derive(Default)]
struct CounterWheel {
    last: Option<Instant>,
    fraction: f64,
    precise: bool,
}
impl CounterWheel {
    fn steps(&mut self, e: &gpui::ScrollEvent, now: Instant) -> isize {
        use gpui::{ScrollDelta, TouchPhase};
        if e.modifiers.modified() || e.touch_phase == TouchPhase::Cancelled {
            *self = Self::default();
            return 0;
        }
        let delta = match e.delta {
            ScrollDelta::Lines(d) => -motion::notches(d.y, false),
            // 不让触控板水平滑动的轻微纵向抖动触发翻页。门槛与纸面切页一致。
            ScrollDelta::Pixels(d) if d.y.abs() > d.x.abs() => -f64::from(f32::from(d.y)) / 96.,
            _ => 0.,
        };
        let precise = e.delta.precise();
        if self.precise != precise
            || self.fraction * delta < 0.
            || e.touch_phase == TouchPhase::Started
            || self.last.is_some_and(|last| {
                now.saturating_duration_since(last) > Duration::from_millis(250)
            })
        {
            self.fraction = 0.;
        }
        self.last = Some(now);
        self.precise = precise;
        self.fraction += delta;
        // 高精度滚轮可能把一格拆成多个 f32 小数；允许末位误差，不丢掉最后一格。
        let steps = (self.fraction.abs() + 1e-6).floor().copysign(self.fraction);
        self.fraction -= steps;
        if self.fraction.abs() < 1e-6 || e.touch_phase == TouchPhase::Ended {
            self.fraction = 0.;
        }
        steps as isize
    }
}
impl HudState {
    pub fn zooming(&self, id: TabId) -> bool {
        self.badge == Some(id) && self.until.is_some()
    }
    pub fn badge_opacity(&self) -> f32 {
        self.badge_alpha.value()
    }
    pub fn opacity(&self) -> f32 {
        self.alpha.value()
    }
}
/// 菜单项数由当前选区和启用的插件决定。先排出真实行高，再贴边翻转；
/// 小窗口或大量插件时允许内部滚动，底部操作不会掉出窗口。
struct Menu<'a> {
    owner: &'a WorkspaceWindow,
    items: Vec<gpui::AnyElement>,
    height: f32,
    theme: Theme,
}
impl<'a> Menu<'a> {
    fn new(owner: &'a WorkspaceWindow, t: Theme) -> Self {
        Self {
            owner,
            items: vec![],
            height: 0.,
            theme: t,
        }
    }
    fn divider(&mut self) {
        let d = div()
            .flex_none()
            .h(px(1.))
            .mx(px(8.))
            .my(px(4.))
            .bg(self.theme.line);
        self.items.push(d.into_any_element());
        self.height += 9.;
    }
    fn entry(&mut self, label: impl Into<String>, glyph: &'static str, cx: &Cx) -> Stateful<Div> {
        let id = self.items.len();
        self.height += 29.;
        row()
            .id(("context-row", id))
            .flex_none()
            .h(px(29.))
            .px(px(9.))
            .gap(px(10.))
            .rounded(px(6.))
            .map(|r| {
                self.owner
                    .icon_events(r, anim::IconId("menu", glyph, id), cx)
            })
            .child(self.owner.glyph(
                anim::IconId("menu", glyph, id),
                16.,
                match glyph {
                    "minimap" => prefs(cx).minimap_rail,
                    "selbar" => prefs(cx).show_selection_bar,
                    "focus" => self.owner.clean,
                    _ => false,
                },
                self.theme.muted,
                cx,
            ))
            .child(div().flex_1().min_w_0().truncate().child(label.into()))
    }
    fn item(
        &mut self,
        label: impl Into<String>,
        glyph: &'static str,
        cmd: Cmd,
        key: &'static str,
        cx: &Cx,
    ) {
        if !self.owner.supports(cmd, cx) {
            return;
        }
        let t = self.theme;
        let item = self
            .entry(label, glyph, cx)
            .when(
                app(cx).test && matches!(cmd, Cmd::Hud(_) | Cmd::FindSelection),
                |r| {
                    r.relative()
                        .child(self.owner.probe_exact(if cmd == Cmd::FindSelection {
                            smoke::MENU_FIND
                        } else {
                            smoke::MENU_HUD
                        }))
                },
            )
            .cursor_pointer()
            .hover(move |d| d.bg(t.soft).text_color(t.accent))
            .active(move |d| d.bg(t.line))
            .child(
                mono(cx)
                    .text_color(t.muted)
                    .text_size(ui_size(12.))
                    .child(key),
            )
            .on_click(cx.listener(catalog_click(cmd, cx)));
        self.items.push(item.into_any_element());
    }
    fn panel(self, p: Point<Pixels>, w: &Window) -> Div {
        let dims = w.viewport_size();
        let h = self.height.min((f32::from(dims.height) - 30.).max(1.));
        panel(self.theme)
            .absolute()
            .w(px(262.).min((dims.width - px(16.)).max(px(1.))))
            .p(px(6.))
            .left(p.x.min(dims.width - px(270.)).max(px(8.)))
            .top(p.y.min(dims.height - px(h + 22.)).max(px(8.)))
            .child(
                col()
                    .children(self.items)
                    .id("context-options")
                    .max_h(px(h))
                    .overflow_y_scroll(),
            )
    }
}
impl WorkspaceWindow {
    fn file_menu(&self, w: &Window, cx: &Cx) -> Div {
        use Cmd::*;
        let t = theme(cx);
        let mut m = Menu::new(self, t);
        m.item(tr("打开文件…"), "open", Open, "Ctrl+O", cx);
        m.item(tr("管理工作区"), "workspace", Workspaces, "", cx);
        m.item(tr("收藏夹"), "star", Favorites, "Ctrl+D", cx);
        m.item(tr("打开文件夹…"), "tree", OpenDirectory, "", cx);
        m.item(
            tr("在新窗口打开…"),
            "tear",
            OpenSeparate,
            "Ctrl+Shift+O",
            cx,
        );
        m.item(
            tr("新建 Markdown"),
            "markdown",
            NewDraft("md"),
            "Ctrl+N",
            cx,
        );
        m.item(tr("新建其他格式…"), "home", NewHome, "Ctrl+T", cx);
        let recent = &app(cx).config.recent_files;
        if !recent.is_empty() {
            m.divider();
            m.items.push(
                div()
                    .flex_none()
                    .h(px(24.))
                    .px(px(9.))
                    .text_size(ui_size(11.))
                    .text_color(t.muted)
                    .child(tr("最近打开"))
                    .into_any_element(),
            );
            m.height += 24.;
            for path in recent.iter().take(5) {
                let target = path.clone();
                let hint = path.display().to_string();
                let entry = m
                    .entry(
                        path.file_name().unwrap_or_default().to_string_lossy(),
                        icons::path_icon(path),
                        cx,
                    )
                    .cursor_pointer()
                    .hover(move |r| r.bg(t.soft).text_color(t.accent))
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(hint.clone())).into())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.modal = Modal::None;
                        this.open_files(vec![target.clone()], false, w, cx);
                    }));
                m.items.push(entry.into_any_element());
            }
        }
        if let Some(id) = self.nav.reading() {
            m.divider();
            if tab(cx, id).picture().is_some_and(|p| p.online()) {
                m.item(tr("重新加载当前页"), "refresh", PictureReload, "F5", cx);
            }
            let (builtin, external) = picture::edit_keys(cx);
            m.item(tr("编辑与批量导出…"), "ink", PictureEdit, builtin, cx);
            m.item(
                tr("用外部编辑器打开原图"),
                "tear",
                PictureExternal,
                external,
                cx,
            );
            let save = if tab(cx, id).text().is_some() {
                SaveText
            } else {
                SavePdf
            };
            if let Some(s) = tab(cx, id).pdf().filter(|s| s.deck.is_some()) {
                let path = s.meta.path.clone();
                let text = m
                    .entry(tr("以文本打开"), "file", cx)
                    .cursor_pointer()
                    .hover(move |r| r.bg(t.soft).text_color(t.accent))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.load_at(vec![path.clone()], None, tree::OpenAt::ExplicitText, w, cx)
                    }));
                m.items.push(text.into_any_element());
            }
            m.item(tr("保存"), "save", save(false), "Ctrl+S", cx);
            m.item(
                if tab(cx, id).pdf().is_some_and(|s| s.deck.is_some()) {
                    tr("另存为 PDF 副本")
                } else {
                    tr("另存为…")
                },
                "copy",
                save(true),
                "Ctrl+Shift+S",
                cx,
            );
            m.item(
                tr("编码与换行符…"),
                "keys",
                Encoding(EncodingMode::Convert),
                "",
                cx,
            );
            m.item(
                tr("以指定编码另存为…"),
                "copy",
                Encoding(EncodingMode::Copy),
                "",
                cx,
            );
            m.item(tr("导出纯文本…"), "file", ExportText, "", cx);
            if tab(cx, id).path().is_some() {
                m.item(tr("文件树"), "tree", Tree, "Ctrl+Shift+E", cx);
                m.item(tr("打开文件所在目录"), "open", Reveal(id), "", cx);
            }
        }
        m.divider();
        m.item(tr("导出用户数据备份…"), "up", Backup(false), "", cx);
        m.item(tr("导入用户数据备份…"), "down", Backup(true), "", cx);
        m.divider();
        m.item(tr("阅读设置"), "settings", Reading, "Ctrl+,", cx);
        if self.nav.active.is_some_and(
            |id| matches!(&tab(cx,id).content,TabContent::Extension(p) if p.path.is_some()),
        ) {
            m.item(tr("用内置阅读器打开"), "book", UseNative, "", cx);
        }
        if !app(cx).mods.launchers.is_empty() {
            m.item(tr("展开 / 收起扩展栏"), "puzzle", FoldExtensions, "", cx);
        }
        let catalog = &app(cx).mods.catalog;
        if catalog.views().next().is_some()
            || catalog
                .commands(asakoview_plugin::Placement::Toolbar)
                .any(|(i, _, c)| {
                    self.nav.reading().is_some()
                        || !catalog.installed[i].plugin.manifest.requires_document(c)
                })
        {
            m.item(
                tr("扩展命令与视图"),
                "puzzle",
                Extensions(asakoview_plugin::Placement::Toolbar),
                "",
                cx,
            );
        }
        m.item(tr("插件与 Mod"), "puzzle", Mods, "", cx);
        m.item(tr("关于 AsakoView（朝禊ASOGI）"), "book", About, "", cx);
        m.divider();
        if self.nav.reading().is_some()
            || self.nav.active.is_some_and(|id| tab(cx, id).is_surface())
        {
            m.item(tr("关闭当前标签页"), "close", Close, "Ctrl+W", cx);
        }
        m.item(tr("退出 AsakoView"), "collapse", Quit, "Ctrl+Q", cx);
        let max = w.viewport_size().height - px(62.);
        panel(t)
            .absolute()
            .left(px(8.))
            .top(px(36.))
            .w(px(310. * prefs(cx).ui_font_scale.max(1.)))
            .p(px(6.))
            .child(
                col()
                    .id("file-options")
                    .max_h(max)
                    .overflow_y_scroll()
                    .children(m.items),
            )
    }
    fn theme_menu(&self, w: &Window, cx: &Cx) -> Div {
        let t = theme(cx);
        let c = prefs(cx);
        let a = self.theme_anchor.get();
        let dims = w.viewport_size();
        let width = px(264. * c.ui_font_scale.max(1.));
        let top = if self.header(cx) > 36. {
            a.bottom() + px(7.)
        } else {
            px(38.)
        };
        let x = if self.header(cx) > 36. {
            a.center().x - width * 0.5
        } else {
            dims.width - width - px(14.)
        };
        let current = active_theme(cx, c);
        let mut list = col()
            .id("theme-options")
            .max_h(dims.height - top - px(82.))
            .overflow_y_scroll()
            .child(
                setting(tr("跟随系统主题"))
                    .px(px(10.))
                    .flex_none()
                    .h(px(38.))
                    .child(
                        self.switch(true, Cmd::FollowSystemTheme, c.follow_system_theme, cx)
                            .when(app(cx).test, |r| r.child(self.probe(smoke::SYSTEM_THEME))),
                    ),
            )
            .child(divider(t).mb(px(4.)));
        for (i, swatch) in app(cx).mods.themes.iter().enumerate() {
            let cmd = theme_command(&swatch.id, cx);
            let selected = current.id == swatch.id;
            let colors = swatch.colors;
            let dots = [colors.canvas, colors.surface, colors.accent].map(|color| {
                div()
                    .size(px(13.))
                    .ml(px(-2.))
                    .bg(color)
                    .rounded_full()
                    .border_1()
                    .border_color(mix(color, t.ink, 0.2))
            });
            list = list.child(
                row()
                    .id(("choose-theme", i))
                    .when(app(cx).test && swatch.id == "sepia", |r| {
                        r.relative().child(self.probe(smoke::SEPIA))
                    })
                    .h(px(38.))
                    .flex_none()
                    .gap(px(9.))
                    .px(px(10.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .when(selected, |r| r.bg(t.soft).text_color(t.accent))
                    .hover(move |r| r.bg(t.chrome))
                    .child(row().children(dots))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(swatch.name.clone()),
                    )
                    .when(i >= 4, |r| {
                        r.child(
                            mono(cx)
                                .text_size(ui_size(11.))
                                .text_color(t.accent)
                                .rounded_md()
                                .bg(t.soft)
                                .px(px(5.))
                                .child("Mod"),
                        )
                    })
                    .when(selected, |r| {
                        r.child(icon("check", 15.).text_color(t.accent))
                    })
                    .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx))),
            );
        }
        panel(t)
            .absolute()
            .w(width)
            .left(x.clamp(px(8.), (dims.width - width - px(8.)).max(px(8.))))
            .top(top)
            .p(px(6.))
            .child(list)
            .when(
                self.nav.reading().is_some() && self.supports(Cmd::Invert, cx),
                |d| {
                    d.child(divider(t).mt(px(5.))).child(
                        setting(tr("夜间纸面反色"))
                            .px(px(10.))
                            .h(px(40.))
                            .child(self.switch(true, Cmd::Invert, c.dark_invert, cx)),
                    )
                },
            )
    }
    fn context_menu(&self, p: Point<Pixels>, w: &Window, cx: &Cx) -> Div {
        use Cmd::*;
        use annotations::Annotate::*;
        let c = prefs(cx);
        let mut m = Menu::new(self, theme(cx));
        let body = p.y >= px(self.header(cx));
        let picture = self.nav.reading().and_then(|id| tab(cx, id).picture());
        let selected = self.nav.reading().is_some_and(|id| {
            let e = tab(cx, id);
            e.flow().map_or_else(
                || e.pdf().is_some_and(|s| !s.selection.lines.is_empty()),
                |f| !f.range().is_empty(),
            )
        });
        if selected {
            m.item(tr("复制"), "copy", Copy, "Ctrl+C", cx);
            m.item(tr("在文档中查找所选文字"), "search", FindSelection, "", cx);
            if self.supports(Mark(Underline), cx) {
                m.divider();
                let colors = m
                    .entry(tr("荧光高亮"), "highlight", cx)
                    .child(annotations::swatches(self, cx));
                m.items.push(colors.into_any_element());
                m.item(tr("添加下划线"), "underline", Mark(Underline), "", cx);
                m.item(tr("添加删除线"), "strike", Mark(Strike), "", cx);
                m.item(tr("添加便签批注…"), "note", Mark(Note(None)), "", cx);
            }
            m.divider();
            m.item(tr("用 Bing 搜索所选文字 ↗"), "web", WebSearch, "", cx);
            m.divider();
        }
        if body
            && let Some(s) = self.nav.reading().and_then(|id| tab(cx, id).pdf())
            && !s.source.active
        {
            let undo = app(cx).notes.can_history(s.meta.id, false);
            let redo = app(cx).notes.can_history(s.meta.id, true);
            if undo {
                m.item(
                    tr("撤销标注"),
                    "turn-left",
                    Mark(annotations::Annotate::Undo),
                    "Ctrl+Z",
                    cx,
                );
            }
            if redo {
                m.item(tr("重做标注"), "rotate", Mark(Redo), "Ctrl+Y", cx);
            }
            if undo || redo {
                m.divider();
            }
        }
        if self.frame.bare {
            m.item(tr("退出无边框"), "bare", Borderless, "Esc", cx);
        }
        if body && let Some(pic) = picture {
            m.item(tr("复制图片"), "copy", Copy, "Ctrl+C", cx);
            if pic.online() {
                m.item(tr("重新加载当前页"), "refresh", PictureReload, "F5", cx);
            }
        }
        if !self.frame.bare {
            m.item(tr("无边框"), "bare", Borderless, "F10", cx);
        }
        m.item(
            if self.split.is_some() {
                tr("退出分栏")
            } else {
                tr("左右分栏对照")
            },
            "pair",
            Split(None),
            "Ctrl+\\",
            cx,
        );
        if let Some(id) = self.nav.reading() {
            m.item(tab(cx, id).mode_command(), "book", Mode, "Ctrl+E", cx);
        }
        m.item(tr("管理工作区"), "workspace", Workspaces, "", cx);
        m.item(tr("收藏夹"), "star", Favorites, "Ctrl+D", cx);
        m.item(
            if self.frame.locked {
                tr("解除固定")
            } else {
                tr("固定窗口位置")
            },
            "pin",
            LockWindow,
            "",
            cx,
        );
        m.item(
            if self.frame.top {
                tr("取消置顶")
            } else {
                tr("窗口置顶")
            },
            "top",
            Topmost,
            "",
            cx,
        );
        m.divider();
        if self
            .nav
            .reading()
            .is_some_and(|id| tab(cx, id).flow().is_some())
            && body
        {
            if !selected {
                m.item(tr("复制"), "copy", Copy, "Ctrl+C", cx);
                m.item(tr("查找…"), "search", Search, "Ctrl+F", cx);
            }
            m.item(tr("剪切"), "select", Cut, "Ctrl+X", cx);
            m.item(tr("粘贴"), "note", Paste, "Ctrl+V", cx);
            m.item(tr("全选"), "select", All, "Ctrl+A", cx);
            m.item(
                if c.show_selection_bar {
                    tr("关闭划词悬浮工具条")
                } else {
                    tr("开启划词悬浮工具条")
                },
                "selbar",
                SelectionBar,
                "",
                cx,
            );
            m.item(tr("预览 SVG 图片"), "picture", SvgPreview, "", cx);
            m.divider();
            m.item(tr("自动换行"), "keys", Wrap, "Alt+Z", cx);
            m.item(tr("保存"), "save", SaveText(false), "Ctrl+S", cx);
            m.item(tr("另存为…"), "save", SaveText(true), "Ctrl+Shift+S", cx);
            m.item(tr("导出纯文本…"), "save", ExportText, "", cx);
            for (i, j, command) in app(cx)
                .mods
                .catalog
                .commands(asakoview_plugin::Placement::Selection)
            {
                m.item(command.title.clone(), "puzzle", Run(i, j), "Mod", cx);
            }
        } else if selected && body {
            m.item(tr("取消选择"), "close", Deselect, "", cx);
            for (i, j, command) in app(cx)
                .mods
                .catalog
                .commands(asakoview_plugin::Placement::Selection)
            {
                m.item(command.title.clone(), "puzzle", Run(i, j), "Mod", cx);
            }
        } else {
            if self.supports(PictureEdit, cx) && body {
                let (builtin, external) = picture::edit_keys(cx);
                m.item(tr("图片编辑"), "ink", PictureEdit, builtin, cx);
                m.item(
                    tr("用外部编辑器打开原图"),
                    "tear",
                    PictureExternal,
                    external,
                    cx,
                );
                m.item(tr("批量处理…"), "save", PictureBatch, "", cx);
                m.divider();
            }
            m.item(
                if c.toolbar.visible(self.clean && !self.nav.home) {
                    tr("隐藏顶部工具栏")
                } else {
                    tr("显示顶部工具栏")
                },
                "keys",
                Toolbar(c.toolbar.toggle(self.clean && !self.nav.home)),
                "",
                cx,
            );
            if self.supports(ViewMenu, cx)
                || picture.is_some()
                || self
                    .nav
                    .reading()
                    .is_some_and(|id| tab(cx, id).flow().is_some())
            {
                m.item(
                    if c.hud.visible(self.clean) {
                        tr("隐藏底部阅读栏")
                    } else {
                        tr("显示底部阅读栏")
                    },
                    "seam",
                    Hud(c.hud.toggle(self.clean)),
                    "",
                    cx,
                );
            }
            if self.nav.reading().is_some() {
                m.item(
                    if picture.is_some() {
                        if c.pictures.minimap {
                            tr("隐藏定位小窗")
                        } else {
                            tr("显示定位小窗")
                        }
                    } else if c.minimap_rail {
                        tr("切回常规滚动条")
                    } else {
                        tr("显示右侧缩略图条")
                    },
                    "minimap",
                    Minimap,
                    "",
                    cx,
                );
                m.item(
                    if c.show_selection_bar {
                        tr("关闭划词悬浮工具条")
                    } else {
                        tr("开启划词悬浮工具条")
                    },
                    "selbar",
                    SelectionBar,
                    "",
                    cx,
                );
                m.item(
                    if self.clean {
                        tr("退出纯净模式")
                    } else {
                        tr("纯净阅读")
                    },
                    "focus",
                    Clean,
                    "F11",
                    cx,
                );
                m.divider();
                if self.header(cx) > 36. {
                    m.item(tr("视图与缩放"), "book", ViewMenu, "", cx);
                }
                m.item(tr("适应宽度"), "width", Fit(true), "Ctrl+1", cx);
                m.item(tr("适应整页"), "fit", Fit(false), "Ctrl+2", cx);
                m.item(tr("实际大小 · 100%"), "actual", Zoom(1.), "Ctrl+0", cx);
                m.item(tr("顺时针旋转"), "rotate", Rotate, "", cx);
                m.divider();
                m.item(tr("查找…"), "search", Search, "Ctrl+F", cx);
                m.item(tr("快速跳页"), "book", Go, "Ctrl+G", cx);
            }
            m.divider();
            m.item(tr("打开文档…"), "open", Open, "Ctrl+O", cx);
            m.item(
                tr("在新窗口打开…"),
                "tear",
                OpenSeparate,
                "Ctrl+Shift+O",
                cx,
            );
            m.item(tr("阅读设置"), "settings", Settings, "Ctrl+,", cx);
        }
        m.panel(p, w)
    }
}

impl WorkspaceWindow {
    /// 只给数字区域注册滚轮。命中后包括碎格、文档边界在内都不向下传给画布，
    /// 避免翻页的同时又触发看图缩放或 PDF 连续滚动。点击仍使用 Ctrl+G 的原入口。
    pub(crate) fn page_counter(&self, id: TabId, control: Stateful<Div>, cx: &Cx) -> Stateful<Div> {
        control
            .when(app(cx).test, |r| {
                r.relative().child(self.probe_exact(smoke::HUD_COUNTER))
            })
            .tooltip(|_, cx| {
                cx.new(|_| Tip::action(tr("点击页码跳转，滚轮翻页|Ctrl+G")))
                    .into()
            })
            .on_hover(cx.listener(|this, inside: &bool, _, _| {
                if !inside {
                    this.hud_state.counter_wheel = Default::default();
                }
            }))
            .on_scroll(cx.listener(move |this, e, w, cx| {
                cx.stop_propagation();
                if this.nav.reading() != Some(id)
                    || this.modal != Modal::None
                    || this.drag.is_some()
                    || this.closing.is_some()
                    || app(cx).blocked()
                    || !this.hud_visible(cx)
                {
                    this.hud_state.counter_wheel = Default::default();
                    return;
                }
                let steps = this.hud_state.counter_wheel.steps(e, Instant::now());
                if steps == 0 {
                    return;
                }
                if let Some(p) = tab(cx, id).picture() {
                    let to = p.neighbour(steps > 0, steps.unsigned_abs());
                    this.act(Cmd::Jump(to), w, cx);
                } else if let Some(s) = tab_mut(cx, id).pdf_mut() {
                    // 连续滚动时从目标页累加，不要从还在播放过渡的显示帧重新起步。
                    let start = s.displayed();
                    if s.step_pages(steps) {
                        s.animate_to(start);
                        s.advance();
                        AppState::remember_soon(id, cx);
                        cx.notify();
                    }
                }
            }))
    }
    /// 不向配置写入任何状态。保留 near，指针必须先离开再进入才能唤回。
    pub fn dismiss_hud(&mut self) {
        self.hud_state.near = true;
        self.hud_state.until = None;
        self.hud_state.pulse = None;
        self.hud_dismissed = true;
    }
    fn blocks_hud(&self) -> bool {
        matches!(
            self.modal,
            Modal::Settings | Modal::Palette | Modal::Note(_)
        )
    }
    pub fn track_hud_page(&mut self, id: TabId, page: usize, cx: &Context<Self>) {
        // 即使被遮住也记录基线，避免关闭设置时补弹一次旧翻页。
        let prev = self.last_hud_page.replace((id, page));
        let c = prefs(cx);
        if prev.is_some_and(|(old, p)| old == id && p != page)
            && c.show_hud_on_page_change
            && self.hud_visible(cx)
            && !self.clean
            && !self.blocks_hud()
        {
            self.pulse_hud(cx);
        }
    }
    pub fn pulse_hud(&mut self, cx: &Context<Self>) {
        self.hud_dismissed = false;
        if !self.hud_visible(cx) || prefs(cx).hud != BarPolicy::Default || self.clean {
            return;
        }
        self.pulse_until(None, 1850, cx);
    }
    pub fn zoom_feedback(&mut self, id: TabId, cx: &Context<Self>) {
        self.hud_dismissed = false;
        if tab(cx, id).flow().is_some() || !self.hud_visible(cx) {
            self.pulse_until(Some(id), 900, cx);
        } else {
            self.pulse_hud(cx);
        }
    }
    /// 事件只更新截止时间。每个窗口最多一个休眠任务，醒来若仍在捏合就
    /// 继续等剩余时间，不创建一串互相取消的计时器，也不让静止徽章空跑帧。
    fn pulse_until(&mut self, badge: Option<TabId>, ms: u64, cx: &Context<Self>) {
        let mut deadline = Instant::now() + Duration::from_millis(ms);
        // 从 1850ms 胶囊切到 900ms 徽章时换一次计时器，避免等到旧期限才醒来。
        if self.hud_state.badge != badge {
            self.hud_state.pulse = None;
        }
        self.hud_state.until = Some(deadline);
        self.hud_state.badge = badge;
        if self.hud_state.pulse.is_some() {
            return;
        }
        self.hud_state.pulse = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(deadline.saturating_duration_since(Instant::now()))
                    .await;
                let Ok(Some(next)) = this.update(cx, |this, cx| {
                    let h = &mut this.hud_state;
                    if let Some(until) = h.until
                        && until > Instant::now()
                    {
                        return Some(until);
                    }
                    h.until = None;
                    h.pulse = None;
                    cx.notify();
                    None
                }) else {
                    break;
                };
                deadline = next;
            }
        }));
    }
    /// 纯视觉读数，没有 occlude、交互 id 或监听器；不遮挡下方正文命中。
    pub fn zoom_badge(
        &mut self,
        id: TabId,
        v: &ViewportState,
        frame: &mut anim::Frame,
        cx: &App,
    ) -> Option<Div> {
        let visible = self.hud_visible(cx);
        let h = &mut self.hud_state;
        if h.badge != Some(id) || visible {
            h.badge_alpha = Default::default();
            return None;
        }
        let alpha = h.badge_alpha.to(f32::from(h.until.is_some()), 140, frame);
        if alpha == 0. {
            return None;
        }
        let t = colors(cx, self.preferences(cx));
        Some(
            div()
                .font_family(text_view::family(
                    &self.preferences(cx).fonts.mono_font,
                    "Consolas",
                ))
                .absolute()
                .bottom(px(20.))
                .right(px(self.rail_width() + self.find_width + 20.))
                .text_size(ui_size(14.))
                .text_color(t.surface)
                .bg(t.ink)
                .rounded(px(8.))
                .px(px(11.))
                .py(px(6.))
                .opacity(alpha * 0.9)
                .child(format!("{:.0}%", v.zoom() * 100.)),
        )
    }
    pub fn set_near(&mut self, near: bool, cx: &mut Context<Self>) {
        if self.hud_state.near != near {
            self.hud_state.near = near;
            if near {
                self.hud_dismissed = false;
            } else if !self.hud_dismissed {
                self.pulse_hud(cx);
            }
            cx.notify();
        }
    }
    pub fn hud_pointer(&mut self, pos: Point<Pixels>, w: &Window, cx: &mut Context<Self>) {
        if self.nav.reading().is_none() {
            return;
        }
        let viewport = w.viewport_size();
        let center =
            (viewport.width + px(self.sidebar_width() - self.rail_width() - self.find_width)) / 2.;
        // 进入与离开用不同阈值。允许沿下沿横移，防止在按钮边缘来回闪烁。
        let margin = if self.hud_state.near { 32. } else { 0. };
        let near = pos.x >= px(self.sidebar_width())
            && (pos.x - center).abs() < px(320. + margin)
            && pos.y >= viewport.height - px(86. + margin);
        self.set_near(near, cx);
    }
    pub fn hud_opacity(&mut self, frame: &mut anim::Frame, cx: &App) -> f32 {
        let mode = self.preferences(cx).hud;
        let collapsed = self.preferences(cx).bars_collapsed;
        let blocked = self.blocks_hud() || self.hud_dismissed;
        let pinned = self
            .nav
            .reading()
            .is_some_and(|id| tab(cx, id).picture().is_some())
            && (self.preferences(cx).pictures.pinned_bar
                || matches!(self.drag, Some(Drag::Picture(picture::Grab::Strip(..)))));
        let h = &mut self.hud_state;
        // 显式隐藏时立即释放输入框，避免和独立 Ctrl+G 同时响应；
        // 临时遮挡则从当前透明度继续退场，常显策略也可被单次收起。
        if self.frame.bare || collapsed || !mode.visible(self.clean) {
            h.alpha = Default::default();
            return 0.;
        }
        let show = !blocked
            && (pinned
                || mode == BarPolicy::Shown
                || h.near
                || (h.badge.is_none() && h.until.is_some())
                || matches!(self.modal, Modal::Page | Modal::Presets));
        h.alpha.to(f32::from(show), 180, frame)
    }
}
/// 设置页、菜单和命令面板在按下与松开之间都可能收到另一个窗口的卸载结果。
/// 只有依赖目录下标的命令需要检查代次；普通设置不必等待插件扫描。
pub(crate) fn catalog_click(
    cmd: Cmd,
    cx: &Cx,
) -> impl Fn(&mut WorkspaceWindow, &gpui::ClickEvent, &mut Window, &mut Cx) + use<> {
    let generation = app(cx).mods.generation;
    move |this, _, w, cx| {
        if matches!(
            cmd,
            Cmd::Toggle(_)
                | Cmd::OpenView(..)
                | Cmd::ViewHome(..)
                | Cmd::ViewDefault(..)
                | Cmd::Run(..)
        ) && (app(cx).mods.loading || app(cx).mods.generation != generation)
        {
            return;
        }
        this.act(cmd, w, cx)
    }
}
fn action(
    live: bool,
    label: impl Into<String>,
    cmd: Cmd,
    selected: bool,
    cx: &Cx,
) -> Stateful<Div> {
    let t = theme(cx);
    let label = label.into();
    row()
        .id(gpui::SharedString::from(format!("action-{label}")))
        .justify_center()
        .rounded(px(6.))
        .px_2()
        .h(px(28.))
        .when(selected, |s| s.bg(t.soft).text_color(t.accent))
        .child(label)
        .when(live, |r| {
            r.cursor_pointer()
                .hover(move |s| s.bg(t.canvas))
                .active(move |s| s.bg(t.line))
                .on_click(cx.listener(catalog_click(cmd, cx)))
        })
}
fn setting(name: &'static str) -> Div {
    row().h(px(48.)).justify_between().child(name)
}
fn section(t: Theme) -> Div {
    col()
        .flex_none()
        .px(px(15.))
        .py(px(8.))
        .rounded(px(14.))
        .border_1()
        .border_color(t.line)
        .bg(t.elevated)
}
fn divider(t: Theme) -> Div {
    div().h(px(1.)).flex_none().bg(t.line)
}
fn caption(t: Theme, label: &'static str) -> Div {
    div()
        .text_size(ui_size(12.))
        .text_color(t.muted)
        .child(label)
}
impl WorkspaceWindow {
    pub(crate) fn switch(&self, live: bool, cmd: Cmd, on: bool, cx: &Cx) -> Stateful<Div> {
        let t = theme(cx);
        let v = self.ui.switch(cmd, on);
        row()
            .relative()
            .flex_none()
            .id(gpui::SharedString::from(format!("switch-{cmd:?}")))
            .w(px(36.))
            .h(px(21.))
            .rounded_full()
            .bg(mix(mix(t.line, t.muted, 0.46), t.accent, v))
            .when(live, |r| {
                r.cursor_pointer()
                    .hover(|s| s.opacity(0.88))
                    .active(|s| s.opacity(0.76))
                    .on_click(cx.listener(catalog_click(cmd, cx)))
            })
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(px(3. + 15. * v))
                    .size(px(15.))
                    .rounded_full()
                    .bg(rgb(0xffffff))
                    .shadow_sm(),
            )
    }
    fn compact_hud(&self, w: &Window) -> bool {
        f32::from(w.viewport_size().width)
            - self.sidebar_width()
            - self.rail_width()
            - self.find_width
            < 550.
    }
    pub fn hud(&self, id: TabId, v: &ViewportState, w: &Window, cx: &Cx) -> Div {
        use Cmd::*;
        let t = theme(cx);
        let s = doc(cx, id);
        let caps = s.capabilities();
        let pages = s.layout.spread_range(s.current_at(v));
        let page = if pages.len() == 2 {
            format!("{}–{}", pages.start + 1, pages.end)
        } else {
            (pages.start + 1).to_string()
        };
        // 在最窄的 306px 画布里按实际位数分配宽度，所有翻页、缩放和收起按钮仍可直接点击。
        let narrow = s.dimensions.0 < 365.;
        let slot = if narrow { 24. } else { 30. };
        let sep = || line(t).mx(px(if narrow { 2. } else { 6. }));
        let gap = prefs(cx).page_gap;
        let compact = self.compact_hud(w);
        let mut pill = row()
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu))
            .bg(t.elevated)
            .border_1()
            .border_color(t.line)
            .rounded_full()
            .shadow_lg()
            .h(px(46.))
            .px(px(if compact { 5. } else { 11. }))
            .occlude();
        if caps.paginated {
            pill = pill.child(
                self.button_in(
                    anim::IconId("hud", "prev", 0),
                    tr("上一页|PageUp"),
                    Prev,
                    false,
                    cx,
                )
                .w(px(slot)),
            );
            let mut counter = row().id("hud-counter");
            if self.modal == Modal::Page {
                counter = counter.child(
                    row()
                        .w(px(58.))
                        .px_1()
                        .rounded_md()
                        .border_1()
                        .border_color(t.accent)
                        .opacity(self.ui.overlay.value())
                        .mt(px(6. * (1. - self.ui.overlay.value())))
                        .child(self.editor(tr("页码"), cx)),
                );
            } else {
                counter = counter.child(
                    action(true, page, Go, false, cx)
                        .id("hud-page")
                        .whitespace_nowrap()
                        .min_w(px(38.))
                        .px(px(if narrow {
                            2.
                        } else if compact {
                            4.
                        } else {
                            8.
                        }))
                        .font_family(mono_family(cx))
                        .text_size(ui_size(if narrow { 12. } else { 14. }))
                        .text_color(t.accent),
                );
            }
            counter = counter.child(
                mono(cx)
                    .whitespace_nowrap()
                    .text_size(ui_size(if narrow { 12. } else { 14. }))
                    .text_color(t.muted)
                    .pr(px(if narrow { 2. } else { 5. }))
                    .child(format!("/ {}", s.meta.pages.len())),
            );
            // 当前页与总页数之间不留死区；输入页码时则把整个区域交回编辑器。
            pill = pill.child(if self.modal == Modal::Page {
                counter
            } else {
                self.page_counter(id, counter, cx)
            });
            pill = pill.child(
                self.button_in(
                    anim::IconId("hud", "next", 0),
                    tr("下一页|PageDown"),
                    Next,
                    false,
                    cx,
                )
                .w(px(slot)),
            );
        }
        if caps.canvas_zoom {
            if caps.paginated {
                pill = pill.child(sep());
            }
            pill = pill.child(
                self.button_in(
                    anim::IconId("hud", "minus", 0),
                    tr("缩小|Ctrl+-"),
                    Scale(0.8),
                    false,
                    cx,
                )
                .w(px(slot)),
            );
            pill = pill.child(
                action(
                    true,
                    format!("{:.0}%", v.zoom() * 100.),
                    Presets,
                    self.modal == Modal::Presets,
                    cx,
                )
                .id("hud-scale")
                .whitespace_nowrap()
                .w(px(if narrow { 46. } else { 65. }))
                .px(px(3.))
                .tooltip(move |_, cx| {
                    cx.new(|_| {
                        Tip::text(
                            if compact {
                                tr("缩放与页面工具")
                            } else {
                                tr("选择缩放比例")
                            }
                            .into(),
                        )
                    })
                    .into()
                })
                .font_family(mono_family(cx))
                .text_size(ui_size(if narrow { 12. } else { 14. })),
            );
            pill = pill.child(
                self.button_in(
                    anim::IconId("hud", "plus", 0),
                    tr("放大|Ctrl++"),
                    Scale(1.25),
                    false,
                    cx,
                )
                .w(px(slot)),
            );
        }
        if !compact {
            pill = pill.child(line(t));
            for (glyph, hint, cmd) in [
                ("width", tr("适配宽度|Ctrl+1"), Fit(true)),
                ("fit", tr("适配整页|Ctrl+2"), Fit(false)),
                ("actual", tr("实际大小|Ctrl+0"), Zoom(1.)),
                (
                    "seam",
                    if gap == 0. {
                        tr("切换为卡片间距")
                    } else {
                        tr("无缝拼接")
                    },
                    Seam,
                ),
                ("rotate", tr("顺时针旋转"), Rotate),
            ] {
                if cmd.supported(caps) {
                    pill = pill.child(self.button_in(
                        anim::IconId("hud", glyph, 0),
                        hint,
                        cmd,
                        matches!(cmd, Fit(w) if s.fitted == Some(w)) || (cmd == Seam && gap == 0.),
                        cx,
                    ));
                }
            }
        }
        pill = pill.child(sep()).child(
            self.button_in(
                anim::IconId("hud", "collapse", 0),
                tr("收起底栏"),
                DismissHud,
                false,
                cx,
            )
            .w(px(slot))
            .when(app(cx).test, |r| {
                r.relative().child(self.probe(smoke::COLLAPSE))
            }),
        );
        row()
            .absolute()
            .left(px(self.sidebar_width()))
            .right(px(self.rail_width() + self.find_width))
            .bottom(px(20.))
            .justify_center()
            .child(pill)
    }
    /// 两处界面共用分段文案、状态及命令。设置的退场副本只画外观，不再接收点击。
    fn reading_choices(&self, live: bool, compact: bool, cx: &Cx) -> Div {
        use Cmd::*;
        let t = theme(cx);
        let c = prefs(cx);
        let mut rows = col().flex_none();
        let choices = [
            (
                if compact {
                    tr("页面排布")
                } else {
                    tr("PDF / 电子书排布")
                },
                Layout(c.page_layout),
                [
                    (
                        if compact {
                            tr("单页视图")
                        } else {
                            tr("单页")
                        },
                        Layout(PageLayoutMode::Single),
                    ),
                    (
                        if compact {
                            tr("双页对开")
                        } else {
                            tr("双页")
                        },
                        Layout(PageLayoutMode::Double),
                    ),
                ],
                smoke::DOUBLE,
            ),
            (
                tr("双页顺序"),
                Order(c.spread_order),
                [
                    (tr("左 1 右 2"), Order(SpreadOrder::LeftToRight)),
                    (tr("左 2 右 1"), Order(SpreadOrder::RightToLeft)),
                ],
                smoke::RTL,
            ),
            (
                tr("翻阅方式"),
                Scroll(c.scroll_mode),
                [
                    (tr("连续滚动"), Scroll(ScrollMode::Continuous)),
                    (tr("传统切页"), Scroll(ScrollMode::Paged)),
                ],
                smoke::PAGED,
            ),
        ];
        let mut first = true;
        for (title, current, options, probe) in choices {
            if compact && !self.supports(current, cx) {
                continue;
            }
            let mut segment = row().flex_none().rounded(px(9.)).bg(t.chrome).p(px(2.));
            for (index, (name, cmd)) in options.into_iter().enumerate() {
                let on = current == cmd;
                // 紧凑菜单只有 88 px；英文完整说明留在提示里，以免两侧按钮互相遮挡。
                let short = i18n::column() == 2 && (compact || c.ui_font_scale > 1.1);
                let label = match cmd {
                    Order(SpreadOrder::LeftToRight) if short => tr("首页在左"),
                    Order(SpreadOrder::RightToLeft) if short => tr("首页在右"),
                    _ => name,
                };
                segment = segment.child(
                    action(live, label, cmd, on, cx)
                        .when(live && label != name, |r| {
                            r.tooltip(move |_, cx| cx.new(|_| Tip::text(name.into())).into())
                        })
                        .id(gpui::SharedString::from(format!(
                            "layout-{compact}-{cmd:?}"
                        )))
                        .w(px(if compact { 88. } else { 122. }))
                        .px(px(3.))
                        .text_size(ui_size(12.))
                        .when(on, |r| {
                            r.bg(t.elevated)
                                .shadow_sm()
                                .text_color(t.accent)
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(compact && index == 1 && app(cx).test, |r| {
                            r.relative().child(self.probe(probe))
                        }),
                );
            }
            if !first && !compact {
                rows = rows.child(divider(t));
            }
            first = false;
            rows = rows.child(
                setting(title)
                    .flex_none()
                    .h(px(if compact { 40. } else { 48. }))
                    .child(segment),
            );
        }
        rows
    }
    /// 下拉锚定触发器中点。最大高度只限制滚动容器，窄窗和不同工具组合都能触达最后一项。
    fn view_menu(&self, id: TabId, w: &Window, cx: &Cx) -> Div {
        use Cmd::*;
        let t = theme(cx);
        let s = doc(cx, id);
        let c = prefs(cx);
        let caps = s.capabilities();
        let anchor = self.view_anchor.get();
        let dims = w.viewport_size();
        let top = px(self.header(cx) + 5.);
        let left =
            (anchor.center().x - px(151.)).clamp(px(8.), (dims.width - px(310.)).max(px(8.)));
        let mut body = col()
            .id("view-controls")
            .max_h(dims.height - top - px(26.))
            .overflow_y_scroll();
        if caps.canvas_zoom {
            body = body.child(
                caption(t, tr("缩放与适配"))
                    .pl(px(8.))
                    .h(px(22.))
                    .flex_none(),
            );
            for (label, glyph, key, cmd, on, probe) in [
                (
                    tr("适配宽度"),
                    "width",
                    "Ctrl+1",
                    Fit(true),
                    s.fitted == Some(true),
                    Some(smoke::FIT_WIDTH),
                ),
                (
                    tr("适配整页"),
                    "fit",
                    "Ctrl+2",
                    Fit(false),
                    s.fitted == Some(false),
                    None,
                ),
                (
                    tr("实际大小 100%"),
                    "actual",
                    "Ctrl+0",
                    Zoom(1.),
                    s.fitted.is_none() && s.view.zoom() == 1.,
                    Some(smoke::ACTUAL),
                ),
            ] {
                let icon_id = anim::IconId("view", glyph, 0);
                let item = row()
                    .id(gpui::SharedString::from(format!("view-option-{glyph}")))
                    .flex_none()
                    .h(px(32.))
                    .px(px(8.))
                    .gap(px(9.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(move |d| d.bg(t.chrome))
                    .child(self.glyph(icon_id, 16., on, t.muted, cx))
                    .child(label)
                    .when(on, |r| {
                        r.text_color(t.accent)
                            .child(icon("check", 15.).text_color(t.accent))
                    })
                    .child(div().flex_1())
                    .child(
                        mono(cx)
                            .text_size(ui_size(12.))
                            .text_color(t.muted)
                            .rounded(px(5.))
                            .px(px(6.))
                            .bg(t.chrome)
                            .child(key),
                    )
                    .when_some(probe.filter(|_| app(cx).test), |r, i| {
                        r.relative().child(self.probe(i))
                    })
                    .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)));
                body = body.child(self.icon_events(item, icon_id, cx));
            }
            let mut presets = row().flex_none().h(px(38.)).gap(px(4.));
            for z in [75, 100, 125, 150, 200] {
                let scale = z as f64 / 100.;
                presets = presets.child(
                    action(true, format!("{z}%"), Zoom(scale), false, cx)
                        .id(("view-scale", z as usize))
                        .font_family(mono_family(cx))
                        .flex_1()
                        .px(px(2.))
                        .bg(t.chrome)
                        .when(s.view.zoom() == scale, |d| {
                            d.bg(t.soft).text_color(t.accent)
                        }),
                );
            }
            body = body.child(presets);
        }
        if caps.paginated || caps.spread_layout {
            body = body
                .child(divider(t).my(px(6.)))
                .child(self.reading_choices(true, true, cx).px(px(8.)));
        }
        if caps.spread_layout && c.page_layout == PageLayoutMode::Double {
            body = body.child(
                setting(tr("首页独立成页"))
                    .px(px(8.))
                    .flex_none()
                    .h(px(34.))
                    .child(self.switch(true, CoverPage, c.double_cover_page, cx)),
            );
        }
        if caps.paginated {
            body = body.child(
                setting(tr("无缝拼接"))
                    .px(px(8.))
                    .flex_none()
                    .h(px(34.))
                    .child(self.switch(true, Seam, c.page_gap == 0., cx)),
            );
        }
        if caps.rotate {
            let glyph = anim::IconId("view", "rotate", 0);
            let rotate = row()
                .id("view-rotate")
                .flex_none()
                .h(px(32.))
                .px(px(8.))
                .gap(px(9.))
                .cursor_pointer()
                .rounded(px(7.))
                .hover(move |r| r.bg(t.chrome))
                .child(self.glyph(glyph, 16., false, t.muted, cx))
                .child(tr("顺时针旋转 90°"))
                .on_click(cx.listener(|this, _, w, cx| this.act(Rotate, w, cx)));
            body = body.child(self.icon_events(rotate, glyph, cx));
        }
        panel(t)
            .absolute()
            .top(top)
            .left(left)
            .w(px(302.))
            .p(px(9.))
            .child(body)
    }
    pub fn commands(&self, cx: &App) -> Vec<Action> {
        use Cmd::*;
        let mut items = vec![
            (Workspaces, tr("管理工作区"), "workspace", ""),
            (Favorites, tr("收藏夹"), "favorites", "Ctrl+D"),
            (Borderless, tr("切换无边框"), "borderless", "F10"),
            (Split(None), tr("切换分栏对照"), "split", "Ctrl+\\"),
            (LockWindow, tr("切换固定窗口位置"), "lock", ""),
            (Topmost, tr("切换窗口置顶"), "topmost", ""),
            (SvgPreview, tr("预览 SVG 图片"), "svg preview", ""),
            (WebSearch, tr("用 Bing 搜索所选文字 ↗"), "web search", ""),
            (
                NewDraft("md"),
                tr("新建 Markdown 草稿"),
                "new markdown",
                "Ctrl+N",
            ),
            (NewDraft("txt"), tr("新建纯文本"), "new txt", ""),
            (NewDraft("docx"), tr("新建 Word 文档"), "new word docx", ""),
            (
                NewDraft("xlsx"),
                tr("新建 Excel 工作簿"),
                "new excel xlsx",
                "",
            ),
            (NewDraft("csv"), tr("新建 CSV"), "new csv", ""),
            (NewDraft("json"), tr("新建 JSON"), "new json", ""),
            (NewDraft("html"), tr("新建 HTML"), "new html", ""),
            (NewDraft("py"), tr("新建 Python 脚本"), "new python py", ""),
            (NewHome, tr("新建主页"), "new tab", "Ctrl+T"),
            (UiFont(1), tr("放大界面字号"), "ui font up", ""),
            (UiFont(-1), tr("缩小界面字号"), "ui font down", ""),
            (UiFont(0), tr("还原界面字号"), "ui font reset", ""),
            (Open, tr("打开文档"), "open file", "Ctrl+O"),
            (
                OpenSeparate,
                tr("在新独立窗口打开…"),
                "new window open",
                "Ctrl+Shift+O",
            ),
            (
                Desk,
                if self.nav.home && self.nav.active.is_some() {
                    tr("返回阅读 · 主页")
                } else {
                    tr("回到主页")
                },
                "home desk",
                "Alt+Home",
            ),
            (
                System,
                tr("系统与数据"),
                tr("启动与系统 备份 startup tray system backup"),
                "",
            ),
            (Components, tr("组件"), "calibre ebook codecs", ""),
            (
                Appearance,
                tr("外观与字体"),
                tr("appearance fonts 字体"),
                "",
            ),
            (ThemeMenu, tr("切换主题"), "theme", ""),
            (
                FollowSystemTheme,
                if self.preferences(cx).follow_system_theme {
                    tr("恢复手动主题")
                } else {
                    tr("跟随系统主题")
                },
                "theme system auto",
                "",
            ),
            (
                BarsToggle,
                tr("收起 / 展开工具栏与底栏"),
                "bars",
                "Ctrl+Shift+B",
            ),
            (Swap, tr("反转滚轮行为"), "swap wheel zoom", ""),
            (Mods, tr("管理插件 / Mod"), "plugin manager", ""),
            (FoldExtensions, tr("展开 / 收起扩展栏"), "extension bar", ""),
            (Settings, tr("阅读设置"), "settings preferences", "Ctrl+,"),
            (Invert, tr("切换夜间纸面"), "night invert", ""),
            (Seam, tr("切换无缝拼接"), "gap seamless", ""),
        ];
        let mode;
        if let Some(id) = self.nav.reading() {
            mode = tab(cx, id).mode_command();
            let (builtin, external) = picture::edit_keys(cx);
            items.extend([
                (
                    PictureEdit,
                    tr("编辑图片与批量导出"),
                    "image edit webp crop",
                    builtin,
                ),
                (
                    PictureExternal,
                    tr("用外部编辑器打开原图"),
                    "external image editor",
                    external,
                ),
                (
                    PictureReload,
                    if tab(cx, id).picture().is_some_and(|p| p.online()) {
                        tr("重新加载当前页")
                    } else {
                        tr("重新加载图片与文件夹")
                    },
                    "image refresh",
                    "F5",
                ),
                (
                    Layout(PageLayoutMode::Single),
                    tr("单页视图"),
                    "single page",
                    "",
                ),
                (
                    Layout(PageLayoutMode::Double),
                    tr("双页对开"),
                    "double spread",
                    "",
                ),
                (
                    Order(SpreadOrder::LeftToRight),
                    tr("双页顺序 · 左 1 右 2"),
                    "ltr order",
                    "",
                ),
                (
                    Order(SpreadOrder::RightToLeft),
                    tr("双页顺序 · 左 2 右 1"),
                    "rtl order",
                    "",
                ),
                (
                    CoverPage,
                    tr("双页首页独立成页"),
                    "double cover page first",
                    "",
                ),
                (
                    Scroll(ScrollMode::Continuous),
                    tr("连续滚动"),
                    "continuous",
                    "",
                ),
                (Scroll(ScrollMode::Paged), tr("传统切页"), "paged", ""),
                (Mode, mode.as_str(), "toggle_mode", "Ctrl+E"),
                (SaveText(false), tr("保存文档"), "save", "Ctrl+S"),
                (SaveText(true), tr("另存为…"), "save_as", "Ctrl+Shift+S"),
                (ExportText, tr("导出纯文本…"), "export_text", ""),
                (
                    Encoding(EncodingMode::Convert),
                    tr("编码与换行符…"),
                    "encoding utf gbk lf crlf",
                    "",
                ),
                (
                    Encoding(EncodingMode::Reopen),
                    tr("以编码重新打开…"),
                    "reopen encoding",
                    "",
                ),
                (
                    Encoding(EncodingMode::Copy),
                    tr("以指定编码另存为…"),
                    "copy encoding",
                    "",
                ),
                (
                    LineNumbers,
                    tr("切换阅览模式显示行号"),
                    "reading line numbers",
                    "",
                ),
                (Wrap, tr("切换源码自动换行"), "word_wrap", "Alt+Z"),
                (Font(1), tr("放大字号"), "font_up", "Ctrl+Alt+="),
                (Font(-1), tr("缩小字号"), "font_down", "Ctrl+Alt+-"),
                (Font(0), tr("重置字号"), "font_reset", "Ctrl+Alt+0"),
                (SavePdf(false), tr("保存到 PDF"), "save", "Ctrl+S"),
                (
                    SavePdf(true),
                    if self
                        .nav
                        .reading()
                        .is_some_and(|id| tab(cx, id).pdf().is_some_and(|s| s.deck.is_some()))
                    {
                        tr("另存为 PDF 副本")
                    } else {
                        tr("另存带标注副本")
                    },
                    "save as export",
                    "Ctrl+Shift+S",
                ),
                (Pen, tr("手绘墨迹"), "ink pen", "P"),
                (
                    Mark(annotations::Annotate::Undo),
                    tr("撤销标注"),
                    "undo",
                    "Ctrl+Z",
                ),
                (
                    Mark(annotations::Annotate::Redo),
                    tr("重做标注"),
                    "redo",
                    "Ctrl+Y",
                ),
                (Fit(true), tr("适配宽度"), "fit width", "Ctrl+1"),
                (Fit(false), tr("适配整页"), "fit page", "Ctrl+2"),
                (Zoom(1.), tr("实际大小"), "actual size", "Ctrl+0"),
                (Tear, tr("移到独立窗口"), "tear off detach window", ""),
                (Rotate, tr("顺时针旋转"), "rotate", ""),
                (Go, tr("跳转页码"), "go to page", "Ctrl+G"),
                (Search, tr("全文搜索"), "search find", "Ctrl+F"),
                (Minimap, tr("切换缩略图导航"), "minimap rail scrollbar", ""),
                (
                    SelectionBar,
                    tr("切换划词悬浮工具条"),
                    "selection toolbar",
                    "",
                ),
                (Side, tr("切换侧边栏"), "sidebar", ""),
                (Clean, tr("纯净阅读"), "focus", "F11"),
                (Hand(true), tr("抓手平移"), "hand", "H"),
                (Hand(false), tr("划词选择"), "select", "V"),
            ]);
        }
        let mut items: Vec<Action> = items
            .into_iter()
            .filter(|(cmd, ..)| self.supports(*cmd, cx))
            .map(|(cmd, label, tag, key)| (cmd, label.to_string(), tag, key))
            .collect();
        for (i, t) in app(cx).mods.themes.iter().enumerate() {
            items.push((
                theme_command(&t.id, cx),
                t.name.clone(),
                tr("主题 theme asakoview"),
                if i >= 4 { "Mod" } else { "" },
            ));
        }
        if self.placement.is_some() {
            items.clear();
        }
        let placement = self
            .placement
            .unwrap_or(asakoview_plugin::Placement::Palette);
        let catalog = &app(cx).mods.catalog;
        for (i, j, c) in catalog.commands(placement) {
            if self.nav.reading().is_some()
                || !catalog.installed[i].plugin.manifest.requires_document(c)
            {
                items.push((Run(i, j), c.title.clone(), tr("插件 mod"), "Mod"));
            }
        }
        if placement != asakoview_plugin::Placement::Selection {
            for (i, j, view) in catalog.views() {
                let key = if view.location == asakoview_plugin::Location::Sidebar {
                    tr("侧边栏")
                } else {
                    tr("交互视图")
                };
                items.push((OpenView(i, j), view.title.clone(), tr("插件 mod"), key));
            }
        }
        let q = self.field.value.to_lowercase();
        items.retain(|(_, name, en, key)| {
            format!("{name} {en} {key}")
                .to_lowercase()
                .contains(q.trim())
        });
        items
    }
    fn palette(&self, snapshot: &PaletteSnapshot, mode: Paint, cx: &Cx) -> Div {
        let t = theme(cx);
        let live = mode == Paint::Live;
        let mut list = sheet_panel(t, live)
            .when(app(cx).test, |r| r.child(self.probe(smoke::PALETTE)))
            .w(px(508.))
            .p(px(7.))
            .child(
                row()
                    .gap_3()
                    .px(px(10.))
                    .h(px(42.))
                    .child(icon("search", 17.).text_color(t.muted))
                    .child(if live {
                        self.editor(tr("输入命令名称或关键词…"), cx)
                    } else {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(snapshot.text.is_empty(), |r| r.text_color(t.muted))
                            .child(if snapshot.text.is_empty() {
                                tr("输入命令名称或关键词…").to_owned()
                            } else {
                                snapshot.text.clone()
                            })
                    })
                    .child(
                        mono(cx)
                            .text_size(ui_size(12.))
                            .text_color(t.muted)
                            .child("Esc"),
                    ),
            )
            .child(div().h(px(1.)).mb_1().bg(t.line));
        let entries = &snapshot.rows;
        let n = entries.len();
        let first = snapshot.choice.saturating_sub(6);
        for (i, (cmd, name, _, key)) in entries.iter().cloned().enumerate().skip(first).take(7) {
            list = list.child(
                row()
                    .id(("cmd", i))
                    .rounded(px(6.))
                    .px_3()
                    .h(px(36.))
                    .justify_between()
                    .when(snapshot.choice == i, |r| r.bg(t.soft).text_color(t.accent))
                    .when(live, |r| {
                        r.cursor_pointer()
                            .hover(move |s| s.bg(t.canvas))
                            .active(move |s| s.bg(t.line))
                            .on_click(cx.listener(catalog_click(cmd, cx)))
                    })
                    .child(div().min_w_0().truncate().child(name))
                    .child(
                        mono(cx)
                            .text_size(ui_size(12.))
                            .text_color(t.muted)
                            .when(key == "Mod", |d| {
                                d.bg(t.soft).text_color(t.accent).px_2().py_1().rounded_md()
                            })
                            .child(key),
                    ),
            );
        }
        if n == 0 {
            list = list.child(
                div()
                    .p_4()
                    .text_center()
                    .text_color(t.muted)
                    .child(tr("没有匹配的命令")),
            );
        }
        list.child(
            row()
                .justify_between()
                .px_3()
                .pt_2()
                .pb_1()
                .text_color(t.muted)
                .text_size(ui_size(12.))
                .child(tr("↑ ↓  选择      Enter  执行"))
                .child(
                    mono(cx)
                        .text_size(ui_size(12.))
                        .child(format!("{} / {n}", (snapshot.choice + 1).min(n))),
                ),
        )
    }
    pub fn decorate(&mut self, mut root: Div, w: &Window, cx: &Cx, frame: &mut anim::Frame) -> Div {
        let alpha = self.ui.overlay.value();
        let rise = px(6. * (1. - alpha));
        let t = theme(cx);
        let dims = w.viewport_size();
        if self.settings_only {
            let body = size(
                dims.width,
                (dims.height - px(tabbar::SETTINGS_TITLE)).max(px(0.)),
            );
            return root
                .child(self.settings_titlebar(w, cx))
                .child(self.settings(body, dims.width, Paint::Live, cx));
        }
        let sheets = &self.ui.sheets;
        let dark = matches!(
            self.modal,
            Modal::Settings | Modal::Palette | Modal::Favorites | Modal::Workspaces
        );
        let settings_live = self.modal == Modal::Settings;
        let palette_live = self.modal == Modal::Palette;
        if dark || sheets.shade.value() > 0. {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(rgba(0x10141a59))
                    .opacity(sheets.shade.value()),
            );
        }
        if dark
            || matches!(
                self.modal,
                Modal::Tab(..)
                    | Modal::Bars(_)
                    | Modal::Recent(_)
                    | Modal::Presets
                    | Modal::ViewMenu
                    | Modal::EncodingMenu(_)
                    | Modal::Syntax(_)
                    | Modal::Trial
                    | Modal::PictureMenu(..)
                    | Modal::ThemeMenu
                    | Modal::FileMenu
                    | Modal::WorkspaceMenu
            )
        {
            // 关闭菜单是窗口动作，不应走 Deselect：图片、空白页和扫描件无选区，
            // 有文字选区时也不能因为点了一次菜单外部就丢掉用户选中的内容。
            let mut backdrop = div().absolute().inset_0().occlude();
            for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
                backdrop = backdrop.on_mouse_down(
                    button,
                    cx.listener(|this, _, w, cx| {
                        cx.stop_propagation();
                        if matches!(
                            this.modal,
                            Modal::Bars(_) | Modal::Recent(_) | Modal::Tab(..)
                        ) {
                            this.modal = Modal::None;
                            cx.notify();
                        } else {
                            this.act(Cmd::Cancel, w, cx);
                        }
                    }),
                );
            }
            root = root.child(backdrop);
        }
        let dims_settings = settings_size(dims);
        if palette_live {
            self.palette_exit = Some(PaletteSnapshot {
                text: self.field.value.clone(),
                rows: self.commands(cx),
                choice: self.choice,
            });
        } else if sheets.palette.alpha.value() == 0. {
            self.palette_exit = None;
        }
        // 同时可见时先画旧面板，保证新输入框第一帧就处在最上层。
        for mode in [Paint::ExitPaint, Paint::Live] {
            if settings_live == (mode == Paint::Live)
                && (settings_live || sheets.settings.alpha.value() > 0.)
            {
                root = root.child(
                    self.settings(dims_settings, dims.width, mode, cx)
                        .absolute()
                        .left((dims.width - dims_settings.width) / 2.)
                        .top(
                            (dims.height - dims_settings.height) / 2.
                                + px(sheets.settings.y.value()),
                        )
                        .opacity(sheets.settings.alpha.value()),
                );
            }
            if palette_live == (mode == Paint::Live)
                && let Some(snapshot) = &self.palette_exit
            {
                root = root.child(
                    self.palette(snapshot, mode, cx)
                        .absolute()
                        .left((dims.width - px(508.)) / 2.)
                        .top(palette_top(dims.height) + px(sheets.palette.y.value()))
                        .opacity(sheets.palette.alpha.value()),
                );
            }
        }
        match self.modal {
            Modal::EncodingMenu(mode) => {
                root = root.child(self.encoding_menu(mode, w, cx).opacity(alpha).mt(rise))
            }
            Modal::FileMenu => root = root.child(self.file_menu(w, cx).opacity(alpha).mt(rise)),
            Modal::Syntax(editing) => {
                root = root.child(self.syntax_menu(editing, w, cx).opacity(alpha).mt(rise))
            }
            Modal::Trial => root = root.child(self.trial_menu(w, cx).opacity(alpha).mt(rise)),
            Modal::PictureMenu(tool, x) => {
                if let Some(id) = self.nav.reading()
                    && self.supports(Cmd::PictureTool(tool), cx)
                {
                    root = root.child(
                        self.picture_menu(id, tool, x, w, cx)
                            .opacity(alpha)
                            .mt(rise),
                    );
                }
            }
            Modal::ThemeMenu => root = root.child(self.theme_menu(w, cx).opacity(alpha).mt(rise)),
            Modal::WorkspaceMenu => {
                root = root.child(self.workspace_menu(w, cx).opacity(alpha).mt(rise))
            }
            Modal::Workspaces => root = root.child(self.workspace_panel(w, cx)),
            Modal::Favorites => root = root.child(self.shelf_panel(w, cx)),
            Modal::Recent(p) => {
                root = root.child(self.recent_menu(p, w, cx).opacity(alpha).mt(rise))
            }
            Modal::Bars(p) => {
                root = root.child(self.context_menu(p, w, cx).opacity(alpha).mt(rise))
            }
            Modal::Tab(id, x, y) => {
                let width = px(192. * prefs(cx).ui_font_scale.max(1.));
                let mut menu = panel(t)
                    .absolute()
                    .left(px(x).min(dims.width - width - px(8.)))
                    .top(px(y) + rise)
                    .opacity(alpha)
                    .w(width)
                    .p(px(5.));
                // 仅同窗重名时按需显示位置；平时不为标签悬停构造路径。
                let path = app(cx).sessions.get(&id).and_then(TabEntry::path);
                if let Some(path) = &path
                    && let Some(dir) = path.parent()
                    && self.nav.tabs.iter().any(|&other| {
                        id != other
                            && tab(cx, other)
                                .path()
                                .is_some_and(|p| p.file_name() == path.file_name() && p != *path)
                    })
                {
                    menu = menu
                        .child(
                            div()
                                .px_3()
                                .py_1()
                                .text_size(ui_size(12.))
                                .text_color(t.muted)
                                .truncate()
                                .child(
                                    dir.file_name()
                                        .unwrap_or(dir.as_os_str())
                                        .to_string_lossy()
                                        .into_owned(),
                                ),
                        )
                        .child(divider(t));
                }
                if self.supports(Cmd::Split(None), cx) && self.can_pair(id, cx) {
                    let label = if self.split.as_ref().is_some_and(|s| s.ids.contains(&id)) {
                        tr("退出分栏")
                    } else if self.nav.reading() == Some(id) {
                        tr("与相邻标签并排")
                    } else {
                        tr("与当前标签并排")
                    };
                    menu = menu.child(
                        row()
                            .id("split-tab")
                            .h(px(33.))
                            .rounded_md()
                            .px_3()
                            .gap_2()
                            .cursor_pointer()
                            .hover(move |s| s.bg(t.soft))
                            .child(icon("pair", 16.))
                            .child(label)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.act(Cmd::Split(Some(id)), w, cx)
                            })),
                    );
                }
                let destination = self.merge_destination(id, w, cx);
                for (i, name) in [
                    tr("移到独立窗口"),
                    tr("关闭"),
                    tr("关闭其他标签页"),
                    tr("关闭右侧标签页"),
                ]
                .into_iter()
                .chain(destination.map(|_| tr("合并到其他窗口")))
                .enumerate()
                {
                    if i == 2 && self.nav.tabs.len() <= 1
                        || i == 3 && self.nav.tabs.last() == Some(&id)
                    {
                        continue;
                    }
                    menu = menu.child(
                        row()
                            .id(("context", i))
                            .when(i == 4 && app(cx).test, |r| {
                                r.relative().child(self.probe_exact(smoke::MERGE_TAB))
                            })
                            .h(px(33.))
                            .rounded_md()
                            .px_3()
                            .cursor_pointer()
                            .hover(move |s| s.bg(t.soft))
                            .active(move |s| s.bg(t.line))
                            .child(name)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.modal = Modal::None;
                                match i {
                                    0 => this.tear(id, point(px(x), px(y + 55.)), w, cx),
                                    1 => this.remove(id, false, w, cx),
                                    4 => {
                                        if let Some(d) = destination {
                                            this.merge_tab(d, w, cx);
                                        }
                                    }
                                    _ => {
                                        let tabs = this
                                            .nav
                                            .tabs
                                            .iter()
                                            .copied()
                                            .skip_while(|&t| i != 2 && t != id)
                                            .filter(|&t| t != id)
                                            .collect();
                                        this.close_plan(save::Target::Tabs(tabs), w, cx);
                                    }
                                }
                                cx.notify();
                            })),
                    );
                }
                if path.is_some() {
                    menu = menu.child(divider(t));
                    for (i, (name, cmd)) in [
                        (tr("打开文件所在目录"), Cmd::Reveal(id)),
                        (tr("复制文件路径"), Cmd::CopyPath(id)),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        menu = menu.child(
                            row()
                                .id(("path-action", i))
                                .h(px(33.))
                                .rounded_md()
                                .px_3()
                                .cursor_pointer()
                                .hover(move |s| s.bg(t.soft))
                                .active(move |s| s.bg(t.line))
                                .child(name)
                                .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx))),
                        );
                    }
                }
                root = root.child(menu);
            }
            Modal::ViewMenu => {
                if let Some(id) = self.nav.reading() {
                    root = root.child(self.view_menu(id, w, cx).opacity(alpha).mt(-rise));
                }
            }
            Modal::Presets => {
                let compact = self.compact_hud(w);
                let mut menu = panel(t).w(px(if compact { 172. } else { 118. })).p(px(6.));
                if compact {
                    let mut strip = row().justify_center();
                    for (name, label, cmd) in [
                        ("width", tr("适配宽度|Ctrl+1"), Cmd::Fit(true)),
                        ("fit", tr("适配整页|Ctrl+2"), Cmd::Fit(false)),
                        ("actual", tr("实际大小|Ctrl+0"), Cmd::Zoom(1.)),
                        ("seam", tr("切换无缝拼接"), Cmd::Seam),
                        ("rotate", tr("顺时针旋转"), Cmd::Rotate),
                    ] {
                        if self.supports(cmd, cx) {
                            strip = strip.child(self.button_in(
                                anim::IconId("presets", name, 0),
                                label,
                                cmd,
                                cmd == Cmd::Seam && prefs(cx).page_gap == 0.,
                                cx,
                            ));
                        }
                    }
                    menu = menu.child(strip).child(divider(t).my(px(5.)));
                }
                for z in [50, 75, 100, 125, 150, 200, 400, 800, 1600] {
                    menu = menu.child(
                        action(true, format!("{z}%"), Cmd::Zoom(z as f64 / 100.), false, cx)
                            .font_family(mono_family(cx)),
                    );
                }
                root = root.child(
                    row()
                        .absolute()
                        .left(px(self.sidebar_width()))
                        .right(px(self.rail_width() + self.find_width))
                        .bottom(px(74.) - rise)
                        .opacity(alpha)
                        .justify_center()
                        .child(menu),
                );
            }
            Modal::Page
                if !self.hud_visible(cx)
                    || self.nav.reading().is_some_and(|id| {
                        tab(cx, id).flow().is_some() || tab(cx, id).picture().is_some()
                    }) =>
            {
                if let Some(id) = self.nav.reading() {
                    // 隐藏阅读栏后 Ctrl+G 仍可用，单独弹输入框而不是临时覆盖用户的常驻偏好。
                    root = root.child(
                        row()
                            .absolute()
                            .left(px(self.sidebar_width()))
                            .right(px(self.rail_width() + self.find_width))
                            .bottom(px(20.) - rise)
                            .opacity(alpha)
                            .justify_center()
                            .child(
                                panel(t).w(px(200.)).px_3().py_2().child(
                                    row()
                                        .gap_2()
                                        .child(tr("跳至"))
                                        .child(self.editor(tr("页码"), cx))
                                        .child(
                                            mono(cx)
                                                .text_color(t.muted)
                                                .child(format!("/ {}", tab(cx, id).page_count())),
                                        ),
                                ),
                            ),
                    );
                }
            }
            _ => {}
        }
        if let Some(Drag::Tab(d)) = self.drag
            && d.started
        {
            root = root.child(self.tab_ghost(d, dims, cx, frame));
        }
        let message = match (&app(cx).notes.write_error, &app(cx).settings_error) {
            (Some(notes), Some(settings)) => Some(format!("{notes}\n{settings}")),
            (notes, settings) => notes.as_ref().or(settings.as_ref()).cloned(),
        }
        .or_else(|| self.message.clone())
        .or_else(|| {
            self.nav
                .reading()
                .and_then(|id| tab(cx, id).pdf().and_then(|s| s.error.clone()))
        })
        .or_else(|| {
            (self.loading > 0 && !self.opening.visible()).then(|| tr("正在打开…").to_string())
        });
        let show = self.ui.notice.enter(message.is_some(), 150, frame);
        if let Some(msg) = message {
            root = root.child(
                row()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(85. - 6. * (1. - show)))
                    .opacity(show)
                    .justify_center()
                    .child(
                        panel(t)
                            .max_w(px(500.))
                            .px_3()
                            .py_2()
                            .child(msg.clone())
                            .when_some(
                                self.failed_deck
                                    .as_ref()
                                    .filter(|(_, m)| *m == msg)
                                    .map(|(p, _)| p.clone()),
                                |d, path| {
                                    d.child(
                                        row()
                                            .id("deck-as-text")
                                            .cursor_pointer()
                                            .text_color(t.accent)
                                            .child(tr("以文本打开"))
                                            .on_click(cx.listener(move |this, _, w, cx| {
                                                this.load_at(
                                                    vec![path.clone()],
                                                    None,
                                                    tree::OpenAt::ExplicitText,
                                                    w,
                                                    cx,
                                                )
                                            })),
                                    )
                                },
                            ),
                    ),
            );
        }
        root
    }
}

#[cfg(test)]
#[test]
fn counter_wheel_distinguishes_gestures_and_preserves_fast_steps() {
    use gpui::{ScrollDelta, ScrollEvent, TouchPhase};
    let mut wheel = CounterWheel::default();
    let start = Instant::now();
    let mut scroll = |dy: f32, phase, ms| {
        wheel.steps(
            &ScrollEvent {
                delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                touch_phase: phase,
                ..Default::default()
            },
            start + Duration::from_millis(ms),
        )
    };
    assert_eq!(scroll(-80., TouchPhase::Started, 0), 0);
    assert_eq!(scroll(-16., TouchPhase::Moved, 8), 1);
    assert_eq!(scroll(-192., TouchPhase::Moved, 9), 2);
    assert_eq!(scroll(80., TouchPhase::Moved, 15), 0);
    assert_eq!(scroll(-96., TouchPhase::Moved, 16), 1);
    assert_eq!(scroll(64., TouchPhase::Moved, 23), 0);
    assert_eq!(scroll(64., TouchPhase::Moved, 600), 0);
    assert_eq!(scroll(96., TouchPhase::Cancelled, 610), 0);
    assert_eq!(scroll(32., TouchPhase::Moved, 620), 0);
    assert_eq!(scroll(64., TouchPhase::Ended, 621), -1);
}

#[cfg(test)]
mod geometry {
    use super::*;
    #[test]
    fn sheets_fit_and_palette_top_is_independent_of_results() {
        for (w, h, width, height, top) in [
            (660., 470., 612., 422., 84.),
            (1160., 850., 680., 700., 110.5),
            (0., 12., 0., 0., 84.),
        ] {
            assert_eq!(
                settings_size(size(px(w), px(h))),
                size(px(width), px(height))
            );
            assert!((f32::from(palette_top(px(h))) - top).abs() < 0.001);
        }
    }
}
