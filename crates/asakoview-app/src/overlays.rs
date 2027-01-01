//! 阅读控件只覆盖画布，不参与连续布局。工具切换、菜单与键盘最终都调用同一条命令。
use super::*;
mod about;
pub(crate) mod brush;
mod components_page;
#[path = "tabbar/context.rs"]
pub(crate) mod context;
pub(crate) mod market_page;
pub(crate) mod papers;
mod settings;
pub(crate) mod studio;
pub(crate) mod workbench;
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
    pub(crate) page: Option<(TabId, usize)>,
    pub(crate) dismissed: bool,
    near: bool,
    // 编辑和倍率菜单以自身保活。结束帧撤销旧反馈，避免选中倍率又启动整栏短显。
    held: bool,
    counter_wheel: CounterWheel,
    toolbar_wheel: CounterWheel,
    // 悬浮栏与倍率徽章可同时存在。移出热区或折叠时只取消前者的休眠任务。
    bar_timer: HudTimer,
    zoom_timer: HudTimer,
    badge: Option<TabId>,
    badge_alpha: anim::Tween,
    alpha: anim::Tween,
}

#[derive(Default)]
struct HudTimer {
    task: Option<gpui::Task<()>>,
    until: Option<Instant>,
}

/// 每个页码宿主只收自己的滚动余量，不借用画布的滚轮/缩放惯性。随窗口创建、切签时清空。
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
/// 分栏按窗口逻辑坐标判断，不能用全窗中心或全窗底边。演示文稿底部备注占位
/// 也属于本栏；鼠标从备注栏移到浮条不能穿过一段立即使它关闭的空白。
fn near_pane_bottom(b: Bounds<Pixels>, pos: Point<Pixels>, bottom: f32, near: bool) -> bool {
    b.contains(&pos) && b.bottom() - pos.y <= px(bottom + if near { 118. } else { 86. })
}
impl HudState {
    fn wheel(&mut self, host: book_position::Host) -> &mut CounterWheel {
        match host {
            book_position::Host::Bar => &mut self.counter_wheel,
            book_position::Host::Toolbar => &mut self.toolbar_wheel,
            book_position::Host::Float => unreachable!("独立跳页框不处理翻页滚轮"),
        }
    }
    pub(crate) fn cancel_bar_pulse(&mut self) {
        self.bar_timer = Default::default();
    }
    fn timer(&mut self, zoom: bool) -> &mut HudTimer {
        if zoom {
            &mut self.zoom_timer
        } else {
            &mut self.bar_timer
        }
    }
    pub fn zooming(&self, id: TabId) -> bool {
        self.badge == Some(id) && self.zoom_timer.until.is_some()
    }
    #[cfg(feature = "smoke")]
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
    last_divider: usize,
    theme: Theme,
}
impl<'a> Menu<'a> {
    fn new(owner: &'a WorkspaceWindow, t: Theme) -> Self {
        Self {
            owner,
            items: vec![],
            height: 0.,
            last_divider: 0,
            theme: t,
        }
    }
    fn divider(&mut self) {
        // 文件菜单中的整组动作可能因格式能力全部被过滤。
        if self.items.len() == self.last_divider {
            return;
        }
        self.last_divider = self.items.len() + 1;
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
        self.entry_text(label.into(), glyph, "", cx)
    }
    fn entry_text(
        &mut self,
        label: String,
        glyph: &'static str,
        q: &str,
        cx: &Cx,
    ) -> Stateful<Div> {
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
                    _ => false,
                },
                self.theme.muted,
                cx,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(search_input::highlighted(label, q, self.theme)),
            )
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
            .map(smoke_ui!(
                app(cx).isolated() && matches!(cmd, Cmd::Hud(_) | Cmd::FindSelection),
                |r| {
                    r.relative()
                        .child(self.owner.probe_exact(if cmd == Cmd::FindSelection {
                            smoke::MENU_FIND
                        } else {
                            smoke::MENU_HUD
                        }))
                },
            ))
            .cursor_pointer()
            .hover(move |d| d.bg(t.soft).text_color(t.accent))
            .active(move |d| d.bg(mix(t.soft, t.accent, 0.08)))
            .child(
                mono(cx)
                    .text_color(t.muted)
                    .text_size(ui_size(12.))
                    .child(keymap::hint(key)),
            )
            .on_click(cx.listener(catalog_click(cmd, cx)));
        self.items.push(item.into_any_element());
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
        if let Some(id) = self.nav.reading() {
            m.divider();
            let save = if tab(cx, id).text().is_some() {
                SaveText(false)
            } else {
                SavePdf(false)
            };
            m.item(tr("保存"), "save", save, "Ctrl+S", cx);
            m.item(tr("另存为…"), "copy", SaveAs, "Ctrl+Shift+S", cx);
            m.item(tr("导出…"), "up", ExportDocument, "", cx);
        }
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
            let k = SearchTarget::File;
            let q = self.searches.query(k);
            let ids = search_input::recent(recent, q, true);
            let input = self.searches.get(k);
            m.items.push(
                row()
                    .h(px(36.))
                    .px_1()
                    .flex_none()
                    .child(self.search_box(k, cx))
                    .into_any_element(),
            );
            let mut list = col()
                .id("recent-file-hits")
                .flex_none()
                .max_h(px(174.))
                .overflow_y_scroll()
                .track_scroll(&input.scroll);
            let start = m.height;
            if ids.is_empty() {
                list = list.child(search_input::empty(t));
            }
            for (j, &i) in ids.iter().enumerate() {
                let path = &recent[i];
                let target = path.clone();
                let hint = path.display().to_string();
                let entry = m
                    .entry_text(
                        search_input::recent_label(path, q),
                        icons::path_icon(path),
                        q,
                        cx,
                    )
                    .id(("recent-menu-file", i))
                    .when(self.searches.active == Some(k) && input.cursor == j, |r| {
                        r.bg(t.soft)
                    })
                    .cursor_pointer()
                    .hover(move |r| r.bg(t.soft).text_color(t.accent))
                    .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                    .on_mouse_down(
                        MouseButton::Right,
                        Self::popup_row(context::Source::Recent, path.clone(), None, cx),
                    )
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(hint.clone())).into())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.modal = Modal::None;
                        this.open_files(vec![target.clone()], false, w, cx);
                    }));
                list = list.child(entry);
            }
            m.items.push(list.into_any_element());
            m.height = start + 36. + 29. * ids.len().clamp(1, 6) as f32;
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
            if let Some(s) = tab(cx, id).pdf().filter(|s| s.deck.is_some()) {
                let path = s.meta.path.clone();
                let text = m
                    .entry(tr("以文本打开"), "file", cx)
                    .cursor_pointer()
                    .hover(move |r| r.bg(t.soft).text_color(t.accent))
                    .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.load_at(vec![path.clone()], None, tree::OpenAt::ExplicitText, w, cx)
                    }));
                m.items.push(text.into_any_element());
            }
            m.item(tr("打印…"), "print", Print, "Ctrl+P", cx);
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
                m.item(tr("重命名文件"), "ink", RenameFile, "F2", cx);
                m.item(tr("打开所在目录"), "open", Reveal(id), "", cx);
                m.item(tr("复制文件路径"), "copy", CopyPath(id), "", cx);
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
        if app(cx)
            .mods
            .anchors
            .contains_key(&asakoview_plugin::Anchor::ReaderToolbarMore)
            || catalog.views().next().is_some()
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
        let width = px(288. * c.ui_font_scale.max(1.)).min(dims.width - px(16.));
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
            .child(self.appearance_policy(true, true, cx))
            .child(divider(t).mb(px(4.)));
        for (i, swatch) in app(cx).mods.themes.iter().enumerate() {
            let cmd = theme_command(&swatch.id, cx);
            let selected = c.theme_id == swatch.id;
            let colors = swatch.face(current.is_dark);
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
                    .map(smoke_ui!(app(cx).isolated() && swatch.id == "sepia", |r| {
                        r.relative().child(self.probe(smoke::SEPIA))
                    }))
                    .h(px(38.))
                    .flex_none()
                    .gap(px(9.))
                    .px(px(10.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .when(selected, |r| r.bg(t.soft).text_color(t.accent))
                    .hover(move |r| r.bg(t.chrome))
                    .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                    .child(row().children(dots))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(swatch.name.clone()),
                    )
                    .when(swatch.origin == Origin::Plugin, |r| {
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
                self.nav.reading().is_some() && self.supports(Cmd::PaperMenu, cx),
                |d| {
                    d.child(divider(t).mt(px(5.))).child(
                        setting(tr("纸面颜色"))
                            .px(px(10.))
                            .h(px(40.))
                            .child(self.paper_shortcut(true, cx)),
                    )
                },
            )
    }
}

impl WorkspaceWindow {
    /// 顶栏始终占同一槽位；读数和编辑器是互斥分支，不能同时向 GPUI 注册两个 IME 端点。
    pub(crate) fn toolbar_counter(&self, p: book_position::ToolbarPage, cx: &Cx) -> Stateful<Div> {
        use book_position::Host;
        let t = theme(cx);
        let id = p.id;
        let control = row()
            .id(("toolbar-page", id))
            .flex_none()
            .w(px(p.width))
            .h(px(28.))
            .rounded(px(8.))
            .justify_center()
            .border_1()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        if self.editing_page(id, Host::Toolbar) {
            return control
                .bg(t.elevated)
                .border_color(t.accent)
                .px(px(6.))
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down_out(cx.listener(move |v, _: &gpui::MouseDownEvent, w, cx| {
                    if v.editing_page(id, Host::Toolbar) {
                        v.act(Cmd::Cancel, w, cx);
                    }
                }))
                .child(self.editor(tr("页码"), cx));
        }
        // 只有中心注册跳页。两端是兄弟按钮（含禁用态），外壳只负责截住整组滚轮。
        let arrow = |left: bool| {
            let (cmd, hint, enabled) = p.step(left);
            let name = if left {
                "toolbar-page-left"
            } else {
                "toolbar-page-right"
            };
            let button = row()
                .id((name, id))
                .flex_none()
                .w(px(26. * prefs(cx).ui_font_scale.max(1.)))
                .h(px(26.))
                .justify_center()
                .rounded(px(6.))
                .role(gpui::Role::Button)
                .aria_label(hint)
                .tooltip(move |_, cx| cx.new(|_| Tip::action(hint)).into())
                .child(icon(if left { "prev" } else { "next" }, 15.))
                .text_color(t.ink)
                .when(!enabled, |b| b.text_color(t.muted).opacity(0.42))
                .when(enabled, |b| {
                    b.cursor_pointer()
                        .hover(move |s| s.bg(t.soft).text_color(t.accent))
                        .active(move |s| s.bg(t.line))
                        .on_click(cx.listener(move |v, _, w, cx| {
                            cx.stop_propagation();
                            if v.nav.reading() == Some(id)
                                && v.toolbar_page_live(cx)
                                && v.modal == Modal::None
                            {
                                v.act(cmd, w, cx);
                            }
                        }))
                });
            #[cfg(all(test, windows))]
            let button = book_position::probe(
                button,
                if left {
                    book_position::Probe::Left
                } else {
                    book_position::Probe::Right
                },
            );
            button
        };
        let label = p.label();
        let middle = row().id(("toolbar-page-jump", id)).flex_1().min_w_0().h(px(26.))
            .justify_center().rounded(px(6.)).whitespace_nowrap().overflow_hidden()
            .font_family(mono_family(cx)).text_size(ui_size(13.))
            .cursor_pointer().role(gpui::Role::Button).aria_label(label.clone())
            .hover(move |s| s.bg(t.soft))
            .active(move |s| s.bg(t.line))
            .child(div().text_color(theme::readable(t.accent, t.chrome))
                .child(if p.compact { p.first.to_string() } else { p.current() }))
            .when(!p.compact, |r| r.child(div().text_color(t.muted).child(format!(" / {}",p.total()))))
            .tooltip(move |_, cx| {
                let hint = if let Some(pos) = app(cx).sessions.get(&id).and_then(TabEntry::book_position) {
                    trf!("已读 {}% · 每约 600 个正文字符为一页。点击输入页码或 35% 跳转，滚轮翻页 · Ctrl+G",pos.percent)
                } else if p.pictures() { tr("点击输入图片序号，滚轮翻图|Ctrl+G").replace('|', " · ") }
                else { tr("点击输入页码，滚轮翻页|Ctrl+G").replace('|', " · ") };
                cx.new(|_| Tip::text(format!("{label} · {hint}"))).into()
            })
            .on_click(cx.listener(move |v, _, w, cx| {
                cx.stop_propagation();
                if v.nav.reading() == Some(id) && v.toolbar_page_live(cx) {
                    v.act(Cmd::ToolbarGo, w, cx);
                }
            }))
            .map(smoke_ui!(app(cx).isolated(), |r| {
                r.relative().child(self.probe_exact(smoke::TOOLBAR_COUNTER))
            }));
        #[cfg(all(test, windows))]
        let middle = book_position::probe(middle, book_position::Probe::Jump);
        let control = control
            .bg(t.chrome)
            .border_color(t.line)
            .when(p.arrows, |r| r.child(arrow(true)))
            .child(middle)
            .when(p.arrows, |r| r.child(arrow(false)));
        self.counter_events(id, Host::Toolbar, control, cx)
    }

    pub(crate) fn page_counter(&self, id: TabId, control: Stateful<Div>, cx: &Cx) -> Stateful<Div> {
        let control = control
            .map(smoke_ui!(app(cx).isolated(), |r| {
                r.relative().child(self.probe_exact(smoke::HUD_COUNTER))
            }))
            .tooltip(move |_,cx| {
                let pos=app(cx).sessions.get(&id).and_then(TabEntry::book_position);
                cx.new(|_| if let Some(p)=pos {
                    Tip::text(trf!("已读 {}% · 每约 600 个正文字符为一页。点击输入页码或 35% 跳转，滚轮翻页 · Ctrl+G",p.percent))
                } else {Tip::action(tr("点击输入页码，滚轮翻页|Ctrl+G"))}).into()
            });
        self.counter_events(id, book_position::Host::Bar, control, cx)
    }

    /// 先截断事件再判断能否前进，连碎格、修饰键和页界也不把滚动传给正文。
    /// 宿主与标签各有独立余量，工具栏不能借底栏的可见性或焦点作为前置条件。
    fn counter_events(
        &self,
        id: TabId,
        host: book_position::Host,
        control: Stateful<Div>,
        cx: &Cx,
    ) -> Stateful<Div> {
        use book_position::Host;
        control
            .on_hover(cx.listener(move |this, inside: &bool, _, _| {
                if !inside {
                    *this.hud_mut(id).wheel(host) = Default::default();
                }
            }))
            .on_scroll(cx.listener(move |this, e, w, cx| {
                cx.stop_propagation();
                if host == Host::Bar {
                    this.focus_pane(id, w, cx);
                }
                if this.nav.reading() != Some(id)
                    || this.modal != Modal::None
                    || this.drag.is_some()
                    || this.closing.is_some()
                    || app(cx).blocked()
                    || this.opening.visible()
                {
                    *this.hud_mut(id).wheel(host) = Default::default();
                    return;
                }
                let entry = tab(cx, id);
                let live = if host == Host::Toolbar {
                    this.toolbar_page_live(cx)
                        && this
                            .toolbar_page(w.viewport_size().width.into(), cx)
                            .is_some()
                } else {
                    this.hud_interactive(id, cx)
                        || (entry.picture().is_some() && this.can_host_page(id, cx))
                };
                if !live {
                    *this.hud_mut(id).wheel(host) = Default::default();
                    return;
                }
                let steps = this.hud_mut(id).wheel(host).steps(e, Instant::now());
                if steps == 0 {
                    return;
                }
                if entry.picture().is_some() {
                    this.picture_steps(id, steps, w, cx);
                } else if entry.native_book() {
                    this.step_book(id, steps, cx);
                } else if let Some(s) = entry.pdf().filter(|s| s.source.active) {
                    let start = s.source.current();
                    let target = start
                        .saturating_add_signed(steps)
                        .min(s.meta.pages.len().saturating_sub(1));
                    if start != target {
                        this.act(Cmd::Jump(target), w, cx);
                    }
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
    /// 单栏沿用窗口状态，分栏按可见 TabId 保存。切换主栏不重置隔壁正在淡入的底栏。
    pub(crate) fn hud_for(&self, id: TabId) -> &HudState {
        self.split
            .as_ref()
            .and_then(|s| s.huds.get(&id))
            .unwrap_or(&self.hud_state)
    }
    pub(crate) fn hud_mut(&mut self, id: TabId) -> &mut HudState {
        match &mut self.split {
            Some(s) => s.huds.entry(id).or_default(),
            None => &mut self.hud_state,
        }
    }
    // 单窗切签可能复用容器，但旧标签的一帧绝不能用作新标签的读数。
    pub(crate) fn sampled_page(&self, id: TabId) -> Option<usize> {
        self.hud_for(id).page.filter(|p| p.0 == id).map(|p| p.1)
    }
    pub(crate) fn reset_hud_page(&mut self) {
        if let Some(id) = self.nav.reading() {
            self.hud_mut(id).page = None;
        }
    }
    /// 不向配置写入任何状态。保留 near，指针必须先离开再进入才能唤回。
    pub fn dismiss_hud(&mut self) {
        if let Some(id) = self.nav.reading() {
            let h = self.hud_mut(id);
            h.near = true;
            h.cancel_bar_pulse();
            h.zoom_timer = Default::default();
            h.dismissed = true;
        }
    }
    fn blocks_hud(&self) -> bool {
        matches!(
            self.modal,
            Modal::Settings | Modal::Palette | Modal::Note(_) | Modal::FlowNote(_)
        )
    }
    pub fn track_hud_page(&mut self, id: TabId, page: usize, cx: &Context<Self>) {
        // 即使被遮住也记录基线，避免关闭设置时补弹一次旧翻页。
        let prev = self.hud_mut(id).page.replace((id, page));
        let c = self.preferences(cx);
        if prev.is_some_and(|(old, p)| old == id && p != page)
            && c.show_hud_on_page_change
            && self.can_host_page(id, cx)
            && !self.clean
            && !self.blocks_hud()
        {
            self.pulse_tab(id, cx);
        }
    }
    pub fn pulse_hud(&mut self, cx: &Context<Self>) {
        if let Some(id) = self.nav.reading() {
            self.pulse_tab(id, cx);
        }
    }
    pub(crate) fn pulse_tab(&mut self, id: TabId, cx: &Context<Self>) {
        if self.hud_folded(id) {
            return;
        }
        self.hud_mut(id).dismissed = false;
        if !self.hud_visible(cx) || self.preferences(cx).hud != BarPolicy::Default || self.clean {
            return;
        }
        self.pulse_until(id, None, 1850, cx);
    }
    pub fn zoom_feedback(&mut self, id: TabId, cx: &Context<Self>) {
        if tab(cx, id).flow().is_some() || !self.hud_visible(cx) || self.hud_folded(id) {
            self.hud_mut(id).dismissed = false;
            self.pulse_until(id, Some(id), 900, cx);
        } else {
            self.pulse_tab(id, cx);
        }
    }
    /// 同一反馈只挂一个休眠任务。连续滚动延长截止时间，切签或合栏
    /// 丢弃对应状态时自动撤销任务；不轮询，也不借用另一个标签的截止时间。
    fn pulse_until(&mut self, id: TabId, badge: Option<TabId>, ms: u64, cx: &Context<Self>) {
        let h = self.hud_mut(id);
        let mut deadline = Instant::now() + Duration::from_millis(ms);
        let zoom = badge.is_some();
        if zoom {
            h.badge = badge;
        }
        let timer = h.timer(zoom);
        timer.until = Some(deadline);
        if timer.task.is_some() {
            return;
        }
        timer.task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(deadline.saturating_duration_since(Instant::now()))
                    .await;
                let Ok(Some(next)) = this.update(cx, |this, cx| {
                    let timer = this.hud_mut(id).timer(zoom);
                    if let Some(until) = timer.until
                        && until > Instant::now()
                    {
                        return Some(until);
                    }
                    timer.until = None;
                    timer.task = None;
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
        let visible = self.hud_visible(cx) && !self.hud_folded(id);
        let h = self.hud_mut(id);
        if h.badge != Some(id) || visible {
            h.badge_alpha = Default::default();
            return None;
        }
        let alpha = h
            .badge_alpha
            .to(f32::from(h.zoom_timer.until.is_some()), 140, frame);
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
                .right(px(self.chrome.right() + 20.))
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
    /// 离区直接让本帧的 alpha 转向 0；移出窗口即使此前仅由翻页唤醒，也要立即撤销。
    fn set_near(&mut self, id: TabId, near: bool, exit: bool, cx: &mut Context<Self>) {
        let h = self.hud_mut(id);
        let changed = std::mem::replace(&mut h.near, near) != near;
        if !changed && !exit {
            return;
        }
        if near {
            h.dismissed = false;
        } else if tab(cx, id).reader_pin(self.preferences(cx)).is_some() {
            self.hud_mut(id).cancel_bar_pulse();
        } else if changed && !self.hud_for(id).dismissed {
            // 看图与演示文稿保留原有离区后短显契约。
            self.pulse_tab(id, cx);
        }
        cx.notify();
    }
    pub fn hud_exit(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = &self.split {
            for id in s.visible_ids().collect::<Vec<_>>() {
                self.set_near(id, false, true, cx);
            }
        } else if let Some(id) = self.nav.reading() {
            self.set_near(id, false, true, cx);
        }
    }
    pub fn hud_pointer(&mut self, pos: Point<Pixels>, w: &Window, cx: &mut Context<Self>) {
        self.reading_pointer(Some(pos), w, cx);
        if self.app_fullscreen() {
            return;
        }
        if let Some(s) = &self.split {
            let mut next = vec![];
            for id in s.visible_ids() {
                let e = tab(cx, id);
                if (e.flow().is_some() && !e.native_book())
                    || e.is_surface()
                    || (e.picture().is_some() && prefs(cx).pictures.classic_bar)
                {
                    continue;
                }
                let near = self.hud_for(id).near;
                if let Some(b) = s.viewport(id) {
                    // 净宽排除滚动轨；上下分栏也各自使用本栏的下沿。
                    let bounds = if e.reader_pin(self.preferences(cx)).is_some() {
                        self.net_rect(id, w, cx).bounds()
                    } else {
                        b
                    };
                    let inside = near_pane_bottom(bounds, pos, self.deck_bottom(id, cx), near);
                    if inside != near {
                        next.push((id, inside));
                    }
                }
            }
            for (id, near) in next {
                self.set_near(id, near, false, cx);
            }
            return;
        }
        let Some(id) = self.nav.reading() else { return };
        if tab(cx, id).reader_pin(self.preferences(cx)).is_some() {
            let inside = near_pane_bottom(
                self.net_rect(id, w, cx).bounds(),
                pos,
                0.,
                self.hud_state.near,
            );
            self.set_near(id, inside, false, cx);
            return;
        }
        let viewport = w.viewport_size();
        let center = self.chrome.content.bounds().center().x;
        // 进入与离开用不同阈值。允许沿下沿横移，防止在按钮边缘来回闪烁。
        let margin = if self.hud_state.near { 32. } else { 0. };
        if self
            .nav
            .reading()
            .is_some_and(|id| tab(cx, id).picture().is_some())
            && !prefs(cx).pictures.classic_bar
        {
            let center = self.chrome.reader.actual.bounds().center().x;
            let span = picture::floating_span(self.chrome.reader.actual.w);
            let (start, end, top) = self.tracks.geometry(0).map_or(
                (
                    center - px(span / 2.),
                    center + px(span / 2.),
                    viewport.height - px(86.),
                ),
                |g| {
                    (
                        g.track.left() - px(19.),
                        g.track.right() + px(19.),
                        g.track.top() - px(12.),
                    )
                },
            );
            self.set_near(
                id,
                pos.x >= start - px(margin)
                    && pos.x <= end + px(margin)
                    && pos.y >= top - px(margin),
                false,
                cx,
            );
            return;
        }
        let near = pos.x >= px(self.chrome.content.x)
            && (pos.x - center).abs() < px(320. + margin)
            && pos.y >= viewport.height - px(86. + margin + self.deck_bottom(id, cx));
        self.set_near(id, near, false, cx);
    }
    fn hud_should_show(&self, id: TabId, cx: &App) -> bool {
        let h = self.hud_for(id);
        let active = self.nav.reading() == Some(id);
        let reader = tab(cx, id).reader_pin(self.preferences(cx));
        let pinned = reader.is_some_and(|(_, pinned)| pinned)
            || tab(cx, id).picture().is_some()
                && (tab(cx, id).picture().is_some_and(|p| p.filmstrip_open())
                    || self.preferences(cx).pictures.pinned_bar
                    || matches!(self.drag, Some(Drag::Picture(picture::Grab::Strip(tab, _))) if tab == id));
        self.can_host_page(id, cx)
            && !self.blocks_hud()
            && !h.dismissed
            && (pinned
                || self.preferences(cx).hud == BarPolicy::Shown
                || h.near
                || h.bar_timer.until.is_some()
                || self.editing_page(id, book_position::Host::Bar)
                || (active
                    && (self.modal == Modal::Presets
                        || reader.is_none() && self.modal == Modal::Page)))
    }
    pub fn hud_interactive(&self, id: TabId, cx: &App) -> bool {
        if self.app_fullscreen() {
            return self.full_bar_live(id);
        }
        // 页码/倍率弹层只允许发起它的栏继续交互；其它栏此时不能切焦点，
        // 也就不能把点击误派发给正在输入的标签。
        (self.nav.reading() == Some(id) || matches!(self.modal, Modal::None | Modal::Search))
            && self.hud_should_show(id, cx)
            && self.hud_for(id).opacity() > 0.
    }
    pub fn hud_opacity(&mut self, id: TabId, frame: &mut anim::Frame, cx: &App) -> f32 {
        if self.app_fullscreen() {
            return self.full_bar_alpha(id);
        }
        // 尺寸、分栏、偏好等硬限制与 Ctrl+G 共用同一判定；软退场立即停止接收滚轮。
        if !self.hud_visible(cx) {
            self.hud_mut(id).counter_wheel = Default::default();
            if self.split.is_none()
                && !self.frame.tiny
                && self.preferences(cx).hud.visible(self.clean)
            {
                return self.hud_mut(id).alpha.value()
                    * self.ui.bars_open.value()
                    * self.frame.open();
            }
            self.hud_mut(id).alpha = Default::default();
            return 0.;
        }
        let held = self.editing_page(id, book_position::Host::Bar)
            || self.nav.reading() == Some(id) && self.modal == Modal::Presets;
        if tab(cx, id).reader_pin(self.preferences(cx)).is_some() {
            let h = self.hud_mut(id);
            if std::mem::replace(&mut h.held, held) != held {
                h.cancel_bar_pulse();
            }
        }
        let show = self.hud_should_show(id, cx);
        self.hud_mut(id).alpha.to(f32::from(show), 180, frame)
            * self.ui.bars_open.value()
            * self.frame.open()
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
// 选择 100% 是手动指定倍率；独立的“实际大小”和“恢复”才写入模式并清当前槽。
fn preset_zoom(scale: f64, current: f64) -> Cmd {
    if scale == 1. {
        Cmd::Scale(1. / current)
    } else {
        Cmd::Zoom(scale)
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
                .hover(move |s| {
                    if cmd == Cmd::Go {
                        s.bg(t.soft).underline()
                    } else {
                        s.bg(t.soft)
                    }
                })
                .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                .on_click(cx.listener(catalog_click(cmd, cx)))
        })
}
/// 等宽分段用于弹层和设置；轨道宽度与两块实际命中区一致，滑块本身不截获点击。
pub(crate) fn fixed_segment(width: f32, phase: f32, t: Theme) -> Div {
    row()
        .flex_none()
        .relative()
        .rounded(px(9.))
        .bg(t.chrome)
        .p(px(2.))
        .child(
            div()
                .absolute()
                .top(px(2.))
                .left(px(2. + width * phase))
                .h(px(28.))
                .w(px(width))
                .rounded(px(7.))
                .bg(t.elevated)
                .shadow_sm(),
        )
}
fn setting(name: impl Into<gpui::SharedString>) -> Div {
    row().h(px(48.)).justify_between().child(name.into())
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
fn caption(t: Theme, label: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_size(ui_size(12.))
        .text_color(t.muted)
        .child(label.into())
}
impl WorkspaceWindow {
    pub(crate) fn inherit_button(leaf: &'static str, cx: &Cx) -> Stateful<Div> {
        let t = theme(cx);
        let changed = prefs(cx).state.overrides.fields.contains_key(leaf);
        row()
            .id(leaf)
            .size(px(21.))
            .rounded_full()
            .justify_center()
            .tooltip(move |_, cx| {
                cx.new(|_| {
                    Tip::text(
                        if changed {
                            tr("还原为跟随默认")
                        } else {
                            tr("跟随默认")
                        }
                        .into(),
                    )
                })
                .into()
            })
            .when(changed, |d| {
                d.hover(move |s| s.bg(t.soft))
                    .child(icon("restore", 14.).text_color(rgb(0x368ce6)))
            })
            .when(!changed, |d| {
                d.child(div().size(px(6.)).rounded_full().bg(t.line))
            })
            .on_click(cx.listener(move |v, _, _, cx| {
                cx.stop_propagation();
                if changed {
                    v.clear_fields(&[leaf.to_owned()], cx);
                }
            }))
    }
    pub(crate) fn switch(&self, live: bool, cmd: Cmd, on: bool, cx: &Cx) -> Stateful<Div> {
        let t = theme(cx);
        let v = self.ui.switch(cmd, on);
        // 蓝点在实际开关旁就能还原；组合项和未展示的偏好仍可在页首按叶子还原。
        let inherited = live
            && self.modal == Modal::Settings
            && app(cx).routing.scope(self.entity_id).is_some();
        let leaf = match cmd {
            Cmd::Prefer(p) => match p {
                Preference::EditImageWindow => "edit_image_in_new_window",
                Preference::PictureCover => "pictures.cover_page",
                Preference::RotationZoom => "pictures.keep_rotation_zoom",
                Preference::FileZoom => "pictures.keep_file_zoom",
                Preference::OnlineMap => "pictures.map_online_enabled",
                Preference::RememberZoom => "pictures.remember_file_zoom",
                Preference::BoundaryHint => "pictures.show_boundary_hint",
                Preference::OutlineTicks => "show_scrollbar_outline_ticks",
                Preference::HoverThumbnail => "pictures.hover_thumbnail",
                Preference::ToolbarCollapseButton => "show_toolbar_collapse_button",
                Preference::HudCollapseButton => "show_hud_collapse_button",
                Preference::FullscreenHover => "fullscreen_bottom_bar_hover",
                Preference::FitMargin => "pictures.fit_margin",
                Preference::WindowShadow => "window_shadow",
                Preference::ReduceMotion => "reduce_motion",
                Preference::DoubleClickClose => "double_click_close",
                Preference::Recent => "show_recent_on_home",
                Preference::KeepFiles => "keep_open_files",
                Preference::Restore => "restore_last_session",
                Preference::Position => "restore_reading_position",
                _ => "",
            },
            Cmd::FollowSystemTheme => "follow_system_theme",
            Cmd::CoverPage => "double_cover_page",
            Cmd::AutoHud => "show_hud_on_page_change",
            Cmd::ToolbarCounter => "show_toolbar_page_counter",
            Cmd::Swap => "swap_wheel_zoom",
            Cmd::FreeAnchor => "free_zoom_anchor",
            Cmd::Wrap => "source_word_wrap",
            Cmd::LineNumbers => "reading_line_numbers",
            Cmd::MarkdownLimitImages => "markdown_limit_images",

            _ => "",
        };
        row()
            .relative()
            .flex_none()
            .id(gpui::SharedString::from(format!("switch-{cmd:?}")))
            .w(px(36.))
            .h(px(21.))
            .rounded_full()
            .bg(mix(mix(t.line, t.muted, 0.46), t.accent, v))
            .when(inherited && !leaf.is_empty(), |r| {
                r.child(Self::inherit_button(leaf, cx).absolute().right(px(40.)))
            })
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
                    .bg(on_color(mix(mix(t.line, t.muted, 0.46), t.accent, v)))
                    .shadow_sm(),
            )
    }
    // 页面内的控件相对分栏摆放；菜单是窗口级浮层，须用同一个分栏反算外边距。
    fn hud_popup(&self, w: &Window, bottom: Pixels, cx: &App) -> Div {
        let mut panel = row().absolute().justify_center();
        if let Some(id) = self.nav.reading()
            && let Some(b) = self.split.as_ref().and_then(|s| s.viewport(id))
        {
            panel = panel
                .left(b.left())
                .w(px(self.content_width(id, w, cx)))
                .bottom(
                    w.viewport_size().height - b.bottom() + bottom + px(self.deck_bottom(id, cx)),
                );
        } else {
            panel = panel
                .left(px(self.chrome.content.x))
                .right(px(self.chrome.right()))
                .bottom(bottom);
        }
        panel
    }
    fn jump_counter(
        &self,
        id: TabId,
        page: String,
        total: String,
        width: f32,
        cx: &Cx,
    ) -> Stateful<Div> {
        let t = theme(cx);
        let editing = self.editing_page(id, book_position::Host::Bar);
        let narrow = width < 365.;
        let compact = width < 550.;
        // 特窄分栏只保留跨页起点，给两个尾键留足点击宽度。其它文档的计数器不变。
        let minimal = width < 230. && tab(cx, id).reader_pin(self.preferences(cx)).is_some();
        let mut counter = row().id("hud-counter");
        if editing {
            counter = counter
                .on_mouse_down_out(cx.listener(|this, _: &gpui::MouseDownEvent, w, cx| {
                    if this.modal == Modal::Page {
                        this.act(Cmd::Cancel, w, cx);
                    }
                }))
                .child(
                    row()
                        .w(px(if narrow { 52. } else { 68. }))
                        .px_1()
                        .rounded_md()
                        .border_1()
                        .border_color(t.accent)
                        .opacity(self.ui.overlay.value())
                        .mt(px(6. * (1. - self.ui.overlay.value())))
                        .child(self.editor(tr("页码"), cx)),
                );
        } else {
            let mut page = page;
            if minimal && let Some(end) = page.find('–') {
                page.truncate(end);
            }
            counter = counter.child(
                action(true, page, Cmd::Go, false, cx)
                    .map(|button| {
                        #[cfg(all(test, windows))]
                        let button = book_position::probe(button, book_position::Probe::Counter);
                        button
                    })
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
        if !minimal {
            counter = counter.child(
                mono(cx)
                    .whitespace_nowrap()
                    .text_size(ui_size(if narrow { 12. } else { 14. }))
                    .text_color(t.muted)
                    .pr(px(if narrow { 2. } else { 5. }))
                    .child(format!("/ {total}")),
            );
        }
        // 当前页与总页数之间不留死区；输入页码时则把整个区域交回编辑器。
        if editing {
            counter
        } else {
            self.page_counter(id, counter, cx)
        }
    }

    // 额外页面工具从胶囊移入倍率菜单，两边共用同一个断点，避免在中间宽度消失。
    fn compact_page_tools(&self, id: TabId, width: f32, cx: &App) -> bool {
        width
            < if tab(cx, id).reader_pin(self.preferences(cx)).is_some() {
                615.
            } else {
                550.
            }
    }
    fn zoom_strip(&self, mut pill: Div, id: TabId, zoom: f64, width: f32, cx: &Cx) -> Div {
        use Cmd::*;
        let icon_scope = if self.split.is_some() { id } else { 0 };
        let narrow = width < 365.;
        let tiny = width < 284.;
        let compact = self.compact_page_tools(id, width, cx);
        let slot = if narrow { 24. } else { 30. };
        pill = pill.child(
            self.button_in(
                anim::IconId("hud", "minus", icon_scope),
                tr("缩小|Ctrl+-"),
                Scale(0.8),
                false,
                cx,
            )
            .w(px(slot)),
        );
        if !tiny {
            pill = pill.child(
                action(
                    true,
                    format!("{:.0}%", zoom * 100.),
                    Presets,
                    self.nav.reading() == Some(id) && self.modal == Modal::Presets,
                    cx,
                )
                .map(|button| {
                    #[cfg(all(test, windows))]
                    let button = book_position::probe(button, book_position::Probe::Zoom);
                    button
                })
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
        }
        pill = pill.child(
            self.button_in(
                anim::IconId("hud", "plus", icon_scope),
                tr("放大|Ctrl++"),
                Scale(1.25),
                false,
                cx,
            )
            .w(px(slot)),
        );

        pill
    }

    /// 单栏和分栏按同一份可见字符锚点采样。即使底栏不显示，也给顶栏和翻页反馈更新基线。
    pub(crate) fn floating_book_hud(
        &mut self,
        id: TabId,
        w: &Window,
        frame: &mut anim::Frame,
        cx: &Cx,
    ) -> Option<Div> {
        let entry = tab(cx, id);
        let pos = entry.book_position()?;
        self.track_hud_page(id, pos.current - 1, cx);
        if self.app_fullscreen() || entry.text()?.reading.viewing() {
            return None; // 全屏由 reading_overlays 接管；灯箱不挂任何普通窗热区。
        }
        let alpha = self.hud_opacity(id, frame, cx);
        if alpha <= 0. {
            return None;
        }
        let width = self.content_width(id, w, cx);
        let left = if self.split.is_some() {
            0.
        } else {
            self.chrome.content.x
        };
        Some(
            self.native_hud(
                id,
                pos,
                width / self.preferences(cx).ui_font_scale.max(1.),
                cx,
            )
            .absolute()
            .left(px(left))
            .w(px(width))
            .bottom(px(10. + 10. * alpha))
            .opacity(alpha),
        )
    }

    /// 锁和收起是不可溢出的尾键。强制常显时显示设置接管的锁，不能暗改自动模式的偏好。
    fn reader_tail(&self, mut pill: Div, id: TabId, slot: f32, cx: &Cx) -> Div {
        let c = self.preferences(cx);
        let scope = if self.split.is_some() { id } else { 0 };
        if !self.app_fullscreen()
            && let Some((_, pinned)) = tab(cx, id).reader_pin(c)
        {
            if c.hud == BarPolicy::Shown {
                let tip = tr("设置已指定底栏始终显示");
                pill = pill.child(
                    row()
                        .id(("hud-always", id))
                        .flex_none()
                        .w(px(slot))
                        .h(px(28.))
                        .justify_center()
                        .child(icon("padlock", 17.).text_color(theme(cx).accent))
                        .aria_label(tip)
                        .tooltip(move |_, cx| cx.new(|_| Tip::action(tip)).into()),
                );
            } else {
                pill = pill.child(
                    self.button_in(
                        anim::IconId("hud", if pinned { "padlock" } else { "unlocked" }, scope),
                        if pinned {
                            tr("取消锁定底栏")
                        } else {
                            tr("锁定底栏")
                        },
                        Cmd::PinReaderHud,
                        pinned,
                        cx,
                    )
                    .w(px(slot))
                    .map(|button| {
                        #[cfg(all(test, windows))]
                        let button = book_position::probe(button, book_position::Probe::Lock);
                        button
                    }),
                );
            }
        }
        // 先构造锁，再决定是否绘制收起，避免隐藏收起时把锁一起吞掉。
        if !c.show_hud_collapse_button {
            return pill;
        }
        pill.child(
            self.button_in(
                anim::IconId("hud", "collapse", scope),
                tr("收起底栏"),
                Cmd::DismissHud,
                false,
                cx,
            )
            .w(px(slot))
            .map(|b| {
                #[cfg(all(test, windows))]
                let b = window::native_tests::immersive::reading::probe(
                    book_position::probe(b, book_position::Probe::ReaderFold),
                    id,
                );
                b
            })
            .map(smoke_ui!(app(cx).isolated(), |r| {
                r.relative().child(self.probe(smoke::COLLAPSE))
            })),
        )
    }

    pub(crate) fn native_hud(
        &self,
        id: TabId,
        pos: book_position::Position,
        width: f32,
        cx: &Cx,
    ) -> Div {
        let t = theme(cx);
        let scope = if self.split.is_some() { id } else { 0 };
        let editing = self.editing_page(id, book_position::Host::Bar);
        let step = |name, hint, n| {
            self.button_in(
                anim::IconId("hud", name, scope),
                hint,
                Cmd::BookStep(n),
                false,
                cx,
            )
            .w(px(if width < 365. { 24. } else { 30. }))
        };
        let mut pill = row()
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu))
            .bg(t.elevated)
            .border_1()
            .border_color(t.line)
            .rounded_full()
            .shadow_lg()
            .h(px(46.))
            .px(px(if width < 365. { 5. } else { 10. }))
            .occlude()
            .when(width >= 230., |d| d.child(step("prev", tr("上一页"), -1)))
            .when(width >= 110. || editing, |d| {
                d.child(self.jump_counter(
                    id,
                    pos.current.to_string(),
                    trf!("约 {}", pos.total),
                    width,
                    cx,
                ))
            })
            .when(width >= 230., |d| d.child(step("next", tr("下一页"), 1)));
        if width >= 398. {
            pill = pill.child(line(t).mx(px(6.)));
            pill = self.zoom_strip(pill, id, tab(cx, id).zoom_factor(), width, cx);
        }
        if !editing {
            pill = self.reader_tail(pill, id, if width < 365. { 24. } else { 30. }, cx);
        }
        row().w_full().justify_center().h(px(46.)).child(pill)
    }

    pub fn hud(&self, id: TabId, v: &ViewportState, w: &Window, cx: &Cx) -> Div {
        use Cmd::*;
        let t = theme(cx);
        let s = doc(cx, id);
        // 图标动效的键独立于 GPUI 的父元素 id，分屏时也要带上对应栏的标签。
        let icon_scope = if self.split.is_some() { id } else { 0 };
        let caps = s.capabilities();
        let pages = s
            .layout
            .spread_range(self.sampled_page(id).unwrap_or_else(|| s.current_at(v)));
        let page = if pages.len() == 2 {
            format!("{}–{}", pages.start + 1, pages.end)
        } else {
            (pages.start + 1).to_string()
        };
        // 窄栏先让出缩放和附加工具的空间，不压缩两枚固定尾键。
        let reader = tab(cx, id).reader_pin(self.preferences(cx)).is_some();
        let width = self.content_width(id, w, cx) / prefs(cx).ui_font_scale.max(1.);
        let narrow = width < 365.;
        let tiny = width < 284.;
        let editing = self.editing_page(id, book_position::Host::Bar);
        let slot = if narrow { 24. } else { 30. };
        let sep = || line(t).mx(px(if narrow { 2. } else { 6. }));
        let gap = prefs(cx).page_gap;
        let compact = width < 550.;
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
            let arrows = !reader || width >= 230.;
            let step = |glyph, hint, cmd| {
                self.button_in(anim::IconId("hud", glyph, icon_scope), hint, cmd, false, cx)
                    .w(px(slot))
            };
            pill = pill
                .when(arrows, |d| d.child(step("prev", tr("上一页|PageUp"), Prev)))
                .when(!reader || width >= 110. || editing, |d| {
                    d.child(self.jump_counter(id, page, s.meta.pages.len().to_string(), width, cx))
                })
                .when(arrows, |d| {
                    d.child(step("next", tr("下一页|PageDown"), Next))
                });
        }
        if caps.canvas_zoom && (!tiny || !editing) && (!reader || width >= 398.) {
            if caps.paginated {
                pill = pill.child(sep());
            }
            pill = self.zoom_strip(pill, id, v.zoom(), width, cx);
        }
        if !self.compact_page_tools(id, width, cx) {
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
                        anim::IconId("hud", glyph, icon_scope),
                        hint,
                        cmd,
                        tab(cx, id).zoom_active(cmd) || (cmd == Seam && gap == 0.),
                        cx,
                    ));
                }
            }
        }
        if width > if reader { 790. } else { 720. }
            && self.nav.reading() == Some(id)
            && let Some(action) = self.status_action(id, cx)
        {
            pill = pill.child(sep()).child(action);
        }
        // PPT、沉浸胶囊没有锁；尾部为空时分隔线也不占位。
        let has_tail = prefs(cx).show_hud_collapse_button || reader && !self.app_fullscreen();
        if has_tail && ((reader && !editing) || (!reader && !tiny)) {
            pill = self.reader_tail(pill.when(width >= 110., |d| d.child(sep())), id, slot, cx);
        }
        row()
            .absolute()
            .when(self.split.is_some(), |r| {
                r.left_0().right(px(self.pane_rail(id, w, cx).width))
            })
            .when(self.split.is_none(), |r| {
                r.left(px(self.chrome.content.x))
                    .right(px(self.chrome.right()))
            })
            .bottom(px(20.))
            .justify_center()
            .child(pill)
    }
    /// 两处界面共用分段文案、状态及命令。设置的退场副本只画外观，不再接收点击。
    fn reading_choices(&self, live: bool, session: Option<Spread>, cx: &Cx) -> Div {
        use Cmd::*;
        let t = theme(cx);
        let c = prefs(cx);
        let mut rows = col().flex_none();
        let compact = session.is_some();
        let spread = session.unwrap_or_else(|| Spread::pages(c));
        let choices = [
            (
                if compact {
                    tr("页面排布")
                } else {
                    tr("PDF / 电子书排布")
                },
                Layout(spread.mode),
                [
                    (tr("单页"), Layout(PageLayoutMode::Single)),
                    (tr("双页"), Layout(PageLayoutMode::Double)),
                ],
            ),
            (
                tr("双页顺序"),
                Order(spread.order),
                [
                    (tr("左 1 右 2"), Order(SpreadOrder::LeftToRight)),
                    (tr("左 2 右 1"), Order(SpreadOrder::RightToLeft)),
                ],
            ),
            (
                tr("翻阅方式"),
                Scroll(c.scroll_mode),
                [
                    (tr("连续滚动"), Scroll(ScrollMode::Continuous)),
                    (tr("传统切页"), Scroll(ScrollMode::Paged)),
                ],
            ),
        ];
        let mut first = true;
        for ((title, current, options), track) in choices.into_iter().zip(&self.ui.page_choices) {
            if compact && !self.supports(current, cx) {
                continue;
            }
            let width = if compact { 88. } else { 122. };
            let phase = track.value();
            let mut segment = fixed_segment(width, phase, t);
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
                    action(live, label, cmd, false, cx)
                        .when(live && label != name, |r| {
                            r.tooltip(move |_, cx| cx.new(|_| Tip::text(name.into())).into())
                        })
                        .id(gpui::SharedString::from(format!(
                            "layout-{compact}-{cmd:?}"
                        )))
                        .w(px(width))
                        .flex_none()
                        .px(px(3.))
                        .text_size(ui_size(12.))
                        .text_color(mix(
                            t.ink,
                            t.accent,
                            if index == 1 { phase } else { 1. - phase },
                        ))
                        .when(on, |r| r.font_weight(FontWeight::SEMIBOLD))
                        .map(smoke_ui!(
                            compact && index == 1 && app(cx).isolated(),
                            |r| {
                                r.relative().child(self.probe(match current {
                                    Layout(_) => smoke::DOUBLE,
                                    Order(_) => smoke::RTL,
                                    _ => smoke::PAGED,
                                }))
                            }
                        )),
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
        if caps.paginated || caps.spread_layout {
            body = body.child(self.reading_choices(true, Some(s.spread), cx).px(px(8.)));
        }
        if caps.spread_layout {
            body = body.child(
                setting(tr("双页首页独立成页"))
                    .px(px(8.))
                    .flex_none()
                    .h(px(34.))
                    .child(self.switch(true, CoverPage, s.spread.cover, cx)),
            );
        }
        if caps.paginated {
            let mut gap = row().gap(px(4.));
            for n in [0, 4, 8, 12, 16, 24] {
                gap = gap.child(
                    action(
                        true,
                        n.to_string(),
                        Gap(n as f64),
                        c.page_gap == n as f64,
                        cx,
                    )
                    .px(px(5.))
                    .min_w(px(26.)),
                );
            }
            body = body.child(
                setting(tr("页间距"))
                    .px(px(8.))
                    .flex_none()
                    .h(px(34.))
                    .child(gap),
            );
        }
        if caps.paper_colors {
            body = body.child(
                setting(tr("纸面颜色"))
                    .px(px(8.))
                    .flex_none()
                    .h(px(34.))
                    .child(self.paper_shortcut(true, cx)),
            );
        }
        if caps.canvas_zoom {
            body = body.child(divider(t).my(px(6.))).child(
                caption(t, tr("缩放与适配"))
                    .pl(px(8.))
                    .h(px(22.))
                    .flex_none(),
            );
            for (label, glyph, key, cmd, on) in [
                (
                    tr("适配宽度"),
                    "width",
                    "Ctrl+1",
                    Fit(true),
                    s.fitted == Some(true),
                ),
                (
                    tr("适配整页"),
                    "fit",
                    "Ctrl+2",
                    Fit(false),
                    s.fitted == Some(false),
                ),
                (
                    tr("实际大小 100%"),
                    "actual",
                    "Ctrl+0",
                    Zoom(1.),
                    s.page_mode() == Some(config::PictureZoomMode::ActualSize),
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
                    .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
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
                            .child(keymap::hint(key)),
                    )
                    .map(smoke_ui!(
                        app(cx).isolated() && !matches!(cmd, Fit(false)),
                        |r| {
                            let key = if matches!(cmd, Fit(true)) {
                                smoke::FIT_WIDTH
                            } else {
                                smoke::ACTUAL
                            };
                            r.relative().child(self.probe(key))
                        }
                    ))
                    .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)));
                body = body.child(self.icon_events(item, icon_id, cx));
            }
            let mut presets = row().flex_none().h(px(38.)).gap(px(4.));
            for z in [75, 100, 125, 150, 200] {
                let scale = z as f64 / 100.;
                presets = presets.child(
                    action(
                        true,
                        format!("{z}%"),
                        preset_zoom(scale, s.view.zoom()),
                        false,
                        cx,
                    )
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
                .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                .child(self.glyph(glyph, 16., false, t.muted, cx))
                .child(tr("顺时针旋转 90°"))
                .on_click(cx.listener(|this, _, w, cx| this.act(Rotate, w, cx)));
            body = body.child(self.icon_events(rotate, glyph, cx));
        }
        body = body.child(divider(t));
        for (label, glyph, cmd, on) in [
            if self
                .nav
                .reading()
                .is_some_and(|id| tab(cx, id).picture_minimap())
            {
                (tr("定位小窗"), "minimap", Minimap, c.pictures.minimap)
            } else {
                (tr("右侧缩略图条"), "minimap", Minimap, c.minimap_rail)
            },
            (
                tr("划词悬浮工具条"),
                "selbar",
                SelectionBar,
                c.show_selection_bar,
            ),
            (
                tr("沉浸全屏"),
                "fullscreen",
                ImmersiveFullscreen,
                self.app_fullscreen(),
            ),
            (
                tr("无边框模式"),
                "bare",
                Borderless,
                self.frame.bare || self.immersive_view(cx),
            ),
        ] {
            if !self.supports(cmd, cx) {
                continue;
            }
            body = body.child(
                row()
                    .id(gpui::SharedString::from(format!("view-option-{glyph}")))
                    .flex_none()
                    .h(px(32.))
                    .px_2()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(move |s| s.bg(t.soft))
                    .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                    .child(icon(glyph, 16.).text_color(if on { t.accent } else { t.muted }))
                    .child(label)
                    .child(div().flex_1())
                    .when(on, |d| d.child(icon("check", 15.).text_color(t.accent)))
                    .on_click(cx.listener(move |v, _, w, cx| v.act(cmd, w, cx))),
            );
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
            (
                ToggleVerticalTabs,
                tr("垂直标签页"),
                "vertical tabs",
                "Ctrl+Shift+,",
            ),
            (AllTabs, tr("全部标签与整理"), "search tabs", ""),
            (SmartTabs, tr("智能分组"), "smart groups", ""),
            (Workspaces, tr("管理工作区"), "workspace", ""),
            (Favorites, tr("收藏夹"), "favorites", "Ctrl+D"),
            (
                ImmersiveFullscreen,
                tr("沉浸全屏"),
                "immersive fullscreen",
                "Ctrl+Shift+F11",
            ),
            (Borderless, tr("切换无边框"), "borderless", "F10"),
            (
                Split(None),
                if self.split.is_some() {
                    tr("退出分栏")
                } else {
                    tr("向右分栏")
                },
                "split",
                "Ctrl+\\",
            ),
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
            (Print, tr("打印…"), "print", "Ctrl+P"),
            (Shortcuts, tr("快捷键"), "shortcuts keymap", ""),
            (
                OpenSeparate,
                tr("在新独立窗口打开…"),
                "new window open",
                "Ctrl+Shift+O",
            ),
            (
                Desk,
                if self.desk_returns(cx) {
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
            (ThemeMode(Some(false)), tr("浅色"), "theme light", ""),
            (ThemeMode(Some(true)), tr("深色"), "theme dark", ""),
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
                "bars F11",
                "Ctrl+Shift+B / F11",
            ),
            (Swap, tr("反转滚轮行为"), "swap wheel zoom", ""),
            (Mods, tr("管理插件 / Mod"), "plugin manager", ""),
            (FoldExtensions, tr("展开 / 收起扩展栏"), "extension bar", ""),
            (Settings, tr("阅读设置"), "settings preferences", "Ctrl+,"),
            (
                Workbench(self.doc_surface(true, cx)),
                tr("自定义菜单"),
                "customize toolbar menu",
                "",
            ),
            (ManagePaper(false), tr("管理纸面预设…"), "paper presets", ""),
            (Seam, tr("切换无缝拼接"), "gap seamless", ""),
        ];
        // 分栏命令是窗口操作，空白主页也必须能退出、换向或移到另一栏。
        if let Some(id) = self.nav.active {
            if let Some(s) = &self.split {
                items.extend([
                    (MovePane(id), tr("移至另一栏"), "move pane", ""),
                    (LinkPanes, tr("同步滚动"), "sync scroll", ""),
                    (
                        StackPanes,
                        if s.stacked {
                            tr("左右分栏")
                        } else {
                            tr("上下分栏")
                        },
                        "stack panes",
                        "",
                    ),
                ]);
            } else {
                items.extend([
                    (SplitLeft(id), tr("向左分栏"), "split left", ""),
                    (SplitDown(id), tr("向下分栏"), "split down", ""),
                ]);
            }
        }
        if self.supports(Fit(true), cx) {
            items.extend([
                (Fit(true), tr("适应宽度"), "fit width", "Ctrl+1"),
                (Fit(false), tr("适应窗口"), "fit window", "Ctrl+2"),
                (Zoom(1.), tr("实际大小"), "actual size", "Ctrl+0"),
            ]);
        }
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
                (SaveAs, tr("另存为…"), "save_as", "Ctrl+Shift+S"),
                (ExportDocument, tr("导出…"), "export_document", ""),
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
                (PdfEdit, tr("编辑 PDF"), "ink", ""),
                (SavePdf(false), tr("保存到 PDF"), "save", "Ctrl+S"),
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
                (Tear, tr("移到独立窗口"), "tear off detach window", ""),
                (Rotate, tr("顺时针旋转"), "rotate", ""),
                (Go, tr("快速跳页"), "go to page 跳转页码", "Ctrl+G"),
                (Search, tr("全文搜索"), "search find", "Ctrl+F"),
                (Minimap, tr("切换缩略图导航"), "minimap rail scrollbar", ""),
                (
                    SelectionBar,
                    tr("切换划词悬浮工具条"),
                    "selection toolbar",
                    "",
                ),
                (Side, tr("切换侧边栏"), "sidebar", ""),
                (Hand(true), tr("抓手平移"), "hand", "H"),
                (Hand(false), tr("划词选择"), "select", "V"),
            ]);
        }
        let mut items: Vec<Action> = items
            .into_iter()
            .filter(|(cmd, ..)| self.supports(*cmd, cx))
            .map(|(cmd, label, tag, key)| (cmd, label.to_string(), tag, key))
            .collect();
        if self.supports(PaperMenu, cx) {
            let tag = "paper 纸面 紙面 用紙";
            items.push((
                SetPaper(PaperChoice::Original),
                tr("原始显示").to_owned(),
                tag,
                "",
            ));
            for p in app(cx).config.papers() {
                items.push((
                    SetPaper(PaperChoice::Preset(p.id)),
                    format!("{} · {}", tr("纸面"), paper::name(&p)),
                    tag,
                    "",
                ));
            }
        }
        for t in &app(cx).mods.themes {
            items.push((
                theme_command(&t.id, cx),
                t.name.clone(),
                tr("主题 theme asakoview"),
                if t.origin == Origin::Plugin {
                    "Mod"
                } else {
                    ""
                },
            ));
        }
        if self.placement.is_some() {
            items.clear();
        }
        let placement = self
            .placement
            .unwrap_or(asakoview_plugin::Placement::Palette);
        let catalog = &app(cx).mods.catalog;
        use asakoview_plugin::{Anchor, Placement};
        let anchor = match placement {
            Placement::Palette => Anchor::Palette,
            Placement::Toolbar => Anchor::ReaderToolbarMore,
            Placement::Selection => Anchor::SelectionContext,
        };
        let target = extensions::slots::Target::capture(self.nav.reading(), None, cx);
        let mut views = HashSet::new();
        for e in target.entries(anchor, cx) {
            if let OpenView(i, j) = e.cmd {
                views.insert((i, j));
            }
            items.push((e.cmd, e.title, tr("插件 mod"), "Mod"));
        }
        if placement != asakoview_plugin::Placement::Selection {
            for (i, j, view) in catalog.views() {
                if views.contains(&(i, j)) {
                    continue;
                }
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
            format!("{name} {en} {}", keymap::hint(key))
                .to_lowercase()
                .contains(q.trim())
        });
        items
    }
    fn palette(&self, snapshot: &PaletteSnapshot, mode: Paint, cx: &Cx) -> Div {
        let t = theme(cx);
        let live = mode == Paint::Live;
        let mut list = sheet_panel(t, live)
            .map(smoke_ui!(app(cx).isolated(), |r| r.child(self.probe(smoke::PALETTE))))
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
                            .child(keymap::hint("Esc")),
                    ),
            )
            .child(div().h(px(1.)).mb_1().bg(t.line));
        let entries = &snapshot.rows;
        let n = entries.len();
        let first = snapshot.choice.saturating_sub(6);
        // 面板绘制后异步切页/重扫，旧行不得把动作投递给新焦点或新插件。
        let tab = self.nav.reading();
        let target = extensions::slots::Target::capture(tab, None, cx);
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
                            .hover(move |s| s.bg(t.soft))
                            .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                            .on_click(cx.listener({
                                let target = target.clone();
                                let run = catalog_click(cmd, cx);
                                move |v, event, w, cx| {
                                    if matches!(cmd, Cmd::Run(..) | Cmd::OpenView(..))
                                        && (v.nav.reading() != tab || !target.live(v, cx))
                                    {
                                        return;
                                    }
                                    run(v, event, w, cx);
                                }
                            }))
                    })
                    .child(div().min_w_0().truncate().child(name))
                    .child(
                        mono(cx)
                            .text_size(ui_size(12.))
                            .text_color(t.muted)
                            .when(key == "Mod", |d| {
                                d.bg(t.soft).text_color(t.accent).px_2().py_1().rounded_md()
                            })
                            .child(keymap::hint(key)),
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
            Modal::Settings | Modal::Palette | Modal::Favorites | Modal::Workspaces | Modal::Export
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
        // 收藏和工作区的行菜单只盖在面板上，不重建分组、输入框或滚动位置。
        if matches!(self.modal, Modal::Bars(_)) {
            match self.popup.parent() {
                Modal::Favorites => root = root.child(self.shelf_panel(w, cx)),
                Modal::Group(g) => root = root.child(self.group_panel(g, w, cx)),
                Modal::AllTabs => root = root.child(self.tabs_panel(w, cx)),
                Modal::Workspaces => root = root.child(self.workspace_panel(w, cx)),
                _ => {}
            }
        }
        // 页码在 PDF 底栏内编辑时留给输入框自己处理外部点击；
        // 看图/隐藏底栏的独立跳页框与其它下拉共用遮罩。
        let floating_page = self
            .nav
            .reading()
            .is_some_and(|id| self.editing_page(id, book_position::Host::Float));
        if floating_page
            || dark
            || matches!(
                self.modal,
                Modal::AllTabs
                    | Modal::Group(_)
                    | Modal::Tab(..)
                    | Modal::Bars(_)
                    | Modal::Recent(_)
                    | Modal::Presets
                    | Modal::ViewMenu
                    | Modal::EncodingMenu(_)
                    | Modal::Syntax(_)
                    | Modal::Trial
                    | Modal::PdfPanel(_)
                    | Modal::Rename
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
                    cx.listener(|this, e: &gpui::MouseDownEvent, w, cx| {
                        cx.stop_propagation();
                        this.dismissed_press.set(Some(e.button));
                        if this.modal == Modal::PdfPanel(pdf_edit::Menu::Header)
                            && this.field.is_composing()
                        {
                            return;
                        }
                        if matches!(
                            this.modal,
                            Modal::Bars(_) | Modal::Recent(_) | Modal::Tab(..)
                        ) {
                            this.close_popup(cx);
                        } else {
                            this.act(Cmd::Cancel, w, cx);
                        }
                    }),
                );
            }
            if matches!(
                self.modal,
                Modal::Bars(_) | Modal::Recent(_) | Modal::Tab(..)
            ) {
                backdrop =
                    backdrop.on_mouse_move(cx.listener(|v, e: &gpui::MouseMoveEvent, _, cx| {
                        v.menu_motion(e.position, None, cx)
                    }));
            }
            root = root.child(backdrop);
        }
        // GPUI 在抬键捕获阶段清理控件按下态，冒泡阶段才合成 click。
        // 只拦截关闭遮罩的这一对事件，不靠毫秒阈值吞掉下一次真实点击。
        if self.modal != Modal::None || self.dismissed_press.get().is_some() {
            let press = self.dismissed_press.clone();
            root = root.child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, _, w, _| {
                        let reset = press.clone();
                        w.on_mouse_event(move |_: &gpui::MouseDownEvent, phase, _, _| {
                            if phase.capture() {
                                reset.set(None);
                            }
                        });
                        w.on_mouse_event(move |e: &gpui::MouseUpEvent, phase, _, cx| {
                            if phase.bubble() && press.get() == Some(e.button) {
                                press.set(None);
                                cx.stop_propagation();
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            );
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
            Modal::Export => root = root.child(self.output_sheet(w, cx)),
            Modal::PdfPanel(menu) => {
                root = root.child(self.pdf_panel(menu, w, cx).opacity(alpha).mt(rise))
            }
            Modal::EncodingMenu(mode) => {
                root = root.child(self.encoding_menu(mode, w, cx).opacity(alpha).mt(rise))
            }
            Modal::FileMenu => root = root.child(self.file_menu(w, cx).opacity(alpha).mt(rise)),
            Modal::Syntax(editing) => {
                root = root.child(self.syntax_menu(editing, w, cx).opacity(alpha).mt(rise))
            }
            Modal::Trial => root = root.child(self.trial_menu(w, cx).opacity(alpha).mt(rise)),
            Modal::Rename => root = root.child(self.rename_panel(w, cx)),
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
            Modal::Group(g) => root = root.child(self.group_panel(g, w, cx)),
            Modal::AllTabs => root = root.child(self.tabs_panel(w, cx)),
            Modal::Workspaces => root = root.child(self.workspace_panel(w, cx)),
            Modal::Favorites => root = root.child(self.shelf_panel(w, cx)),
            Modal::Recent(_) | Modal::Bars(_) | Modal::Tab(..) => {
                root = root.child(self.context_menu(w, cx).opacity(alpha));
            }
            Modal::ViewMenu => {
                if let Some(id) = self.nav.reading() {
                    root = root.child(self.view_menu(id, w, cx).opacity(alpha).mt(-rise));
                }
            }
            Modal::Presets => {
                let compact = self.nav.reading().is_some_and(|id| {
                    self.compact_page_tools(
                        id,
                        self.content_width(id, w, cx) / prefs(cx).ui_font_scale.max(1.),
                        cx,
                    )
                });
                let flow = self
                    .nav
                    .reading()
                    .is_some_and(|id| tab(cx, id).flow().is_some());
                let mut menu = panel(t)
                    .w(px(if compact || flow { 172. } else { 118. }))
                    .p(px(6.));
                let writing = self.fixed_markdown_status(cx);
                if writing {
                    // 常驻状态行只展示倍率；缩放键和预设放在同一个可达的弹层。
                    menu = menu
                        .child(
                            row()
                                .justify_center()
                                .gap_2()
                                .child(self.button_in(
                                    anim::IconId("md-zoom", "minus", 0),
                                    tr("缩小|Ctrl+-"),
                                    Cmd::Scale(0.8),
                                    false,
                                    cx,
                                ))
                                .child(self.button_in(
                                    anim::IconId("md-zoom", "plus", 0),
                                    tr("放大|Ctrl++"),
                                    Cmd::Scale(1.25),
                                    false,
                                    cx,
                                )),
                        )
                        .child(divider(t).my(px(5.)));
                }
                if compact && !flow {
                    let mut strip = row().justify_center();
                    for (name, label, cmd) in [
                        ("width", tr("适配宽度|Ctrl+1"), Cmd::Fit(true)),
                        ("fit", tr("适配整页|Ctrl+2"), Cmd::Fit(false)),
                        ("actual", tr("实际大小|Ctrl+0"), Cmd::Zoom(1.)),
                        ("seam", tr("切换无缝拼接"), Cmd::Seam),
                        ("rotate", tr("顺时针旋转"), Cmd::Rotate),
                    ] {
                        if self.supports(cmd, cx) {
                            strip = strip.child(
                                self.button_in(
                                    anim::IconId("presets", name, 0),
                                    label,
                                    cmd,
                                    self.nav
                                        .reading()
                                        .is_some_and(|id| tab(cx, id).zoom_active(cmd))
                                        || (cmd == Cmd::Seam && prefs(cx).page_gap == 0.),
                                    cx,
                                ),
                            );
                        }
                    }
                    menu = menu.child(strip).child(divider(t).my(px(5.)));
                }
                let choices: &[u16] = if flow {
                    &[75, 85, 100, 125, 150, 175, 200]
                } else {
                    &[50, 75, 100, 125, 150, 200, 400, 800, 1600]
                };
                let current = self
                    .nav
                    .reading()
                    .map_or(1., |id| tab(cx, id).zoom_factor());
                for &z in choices {
                    let scale = z as f64 / 100.;
                    let cmd = preset_zoom(scale, current);
                    menu = menu.child(
                        action(
                            true,
                            format!("{z}%"),
                            cmd,
                            (scale - current).abs() < 0.0001,
                            cx,
                        )
                        .map(|button| {
                            #[cfg(all(test, windows))]
                            let button = if z == 125 {
                                book_position::probe(button, book_position::Probe::ZoomChoice)
                            } else {
                                button
                            };
                            button
                        })
                        .font_family(mono_family(cx)),
                    );
                }
                if flow {
                    menu = menu.child(divider(t).my(px(5.))).child(action(
                        true,
                        tr("恢复 100%"),
                        Cmd::Zoom(1.),
                        false,
                        cx,
                    ));
                }
                if writing {
                    let bottom = px(self.chrome.reader.bottom + 5.);
                    root = root.child(
                        row()
                            .absolute()
                            .right(px(self.chrome.right() + 8.))
                            .bottom(bottom - rise)
                            .opacity(alpha)
                            .child(
                                menu.id("md-zoom-menu")
                                    .overflow_y_scroll()
                                    .max_h((dims.height - bottom - px(8.)).max(px(1.))),
                            ),
                    );
                } else {
                    root = root.child(
                        self.hud_popup(w, px(74.) - rise, cx)
                            .opacity(alpha)
                            .child(menu),
                    );
                }
            }
            Modal::Page if floating_page => {
                if self.nav.reading().is_some() {
                    // 隐藏阅读栏后 Ctrl+G 仍可用，单独弹输入框而不是临时覆盖用户的常驻偏好。
                    root = root.child(
                        self.hud_popup(
                            w,
                            px(
                                if self.app_fullscreen()
                                    && self
                                        .nav
                                        .reading()
                                        .is_some_and(|id| self.full_bar_alpha(id) > 0.)
                                {
                                    82.
                                } else {
                                    20.
                                },
                            ) - rise,
                            cx,
                        )
                        .opacity(alpha)
                        .child(
                            panel(t).w(px(246.)).px_3().py_2().child(
                                row()
                                    .gap_2()
                                    .child(tr("跳至"))
                                    .child(self.editor(tr("页码"), cx))
                                    .child(
                                        mono(cx)
                                            .text_color(t.muted)
                                            .child(format!("/ {}", self.page_total(cx))),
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
        .or_else(|| app(cx).flow_writer.error.clone())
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

#[test]
fn wheel_remainders_do_not_cross_hosts_or_panes() {
    use book_position::Host;
    let mut a = HudState::default();
    let mut b = HudState::default();
    let now = Instant::now();
    let fragment = gpui::ScrollEvent {
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-48.))),
        ..Default::default()
    };
    assert_eq!(a.wheel(Host::Bar).steps(&fragment, now), 0);
    assert_eq!(a.wheel(Host::Toolbar).steps(&fragment, now), 0);
    assert_eq!(b.wheel(Host::Toolbar).steps(&fragment, now), 0);
    assert_eq!(a.wheel(Host::Toolbar).steps(&fragment, now), 1);
    assert_eq!(a.wheel(Host::Bar).steps(&fragment, now), 1);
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

#[test]
fn pane_bottom_wake_respects_both_axes_and_notes() {
    let b = Bounds::new(point(px(510.), px(80.)), size(px(490.), px(340.)));
    let near = |x, y, bottom, was| near_pane_bottom(b, point(px(x), px(y)), bottom, was);
    assert!(near(511., 419., 0., false));
    assert!(!near(508., 419., 0., false)); // 左边相邻的 Markdown
    assert!(!near(705., 424., 0., true)); // 纵向下栏
    assert!(!near(705., 314., 0., false));
    assert!(near(705., 314., 0., true));
    assert!(near(705., 314., 34., false)); // PPT 备注栏上方
}
