//! 阅读栏有三层互不回写的状态：持久政策、普通窗口手动折叠、全屏临时浮层。
use super::*;
use chrome_layout::Rect;
use gpui::MouseDownEvent;

mod gesture;
mod navigation;
#[cfg(all(test, windows))]
pub(super) use gesture::multi_click_window;

#[derive(Default)]
struct Fold {
    closed: anim::Tween,
    near: bool,
    handle: anim::Tween,
}
impl Fold {
    fn sample(&mut self, folded: bool, enabled: bool, frame: &mut anim::Frame) {
        if !folded || !enabled {
            self.near = false;
        }
        self.closed
            .to(f32::from(folded), if folded { 165 } else { 195 }, frame);
        self.handle.to(f32::from(self.near), 135, frame);
    }
    fn progress(&self, target: bool, folded: bool) -> f32 {
        if target {
            f32::from(!folded)
        } else {
            1. - self.closed.value()
        }
    }
    // 上栏以标题栏下沿为界；下栏只认自己这一栏的阅读区域。
    fn point(&mut self, p: Option<Point<Pixels>>, area: Rect, top: bool) -> bool {
        let next = p.is_some_and(|p| {
            let (enter, leave) = if top { (44., 76.) } else { (56., 84.) };
            let delta = (f32::from(p.y) - (area.y + area.h)) * if top { 1. } else { -1. };
            (area.x..area.x + area.w).contains(&f32::from(p.x))
                && (top || delta <= area.h)
                && delta >= 0.
                && delta < if self.near { leave } else { enter }
        });
        std::mem::replace(&mut self.near, next) != next
    }
}
#[derive(Default)]
struct Floating {
    near: bool,
    live: bool,
    alpha: anim::Tween,
}
#[derive(Default)]
pub(crate) struct ReadingBars {
    toolbar: Fold,
    // 只保存已收起的标签；重新展开立即移除，由 HudState 的透明度负责整栏过渡。
    folds: HashMap<TabId, Fold>,
    // 默认扩展主页没有 TabId，用 None 表示它，绝不伪造一个文档标签。
    floating: HashMap<Option<TabId>, Floating>,
    shown: bool,
    tools: anim::Tween,
    gesture: gesture::Gesture,
}

impl TabEntry {
    /// 固定页电子书也有 PDF 会话；不能凭 pdf().is_some() 把 PPT 或提取文字当成纸面。
    pub(crate) fn native_book(&self) -> bool {
        self.text()
            .is_some_and(|s| s.file.borrow().book_index.is_some())
    }
    pub(crate) fn has_reader_pages(&self) -> bool {
        self.native_book()
            || self
                .pdf()
                .is_some_and(|s| matches!(s.meta.kind, DocumentKind::Pdf | DocumentKind::Epub))
    }
    /// 书籍的两种引擎共用初值。初始化不依赖当前是否处于提取文字模式；
    /// 后者只暂停普通纸面 HUD，不是一次手动展开。
    fn reader_fold(&self, c: &WindowPrefs) -> Option<(&'static str, bool)> {
        if !self.has_reader_pages() {
            return None;
        }
        if self.pdf().is_some_and(|s| s.meta.kind == DocumentKind::Pdf) {
            Some(("pdf_hud_folded", c.pdf_hud_folded))
        } else {
            Some(("ebook_hud_folded", c.ebook_hud_folded))
        }
    }
    /// 只在悬浮阅读栏返回对应的偏好叶子，源文字继续使用固定状态栏。
    pub(crate) fn reader_pin(&self, c: &WindowPrefs) -> Option<(&'static str, bool)> {
        if self.native_book() {
            return Some(("ebook_hud_pinned", c.ebook_hud_pinned));
        }
        match self.pdf().filter(|s| !s.source.active)?.meta.kind {
            DocumentKind::Pdf => Some(("pdf_hud_pinned", c.pdf_hud_pinned)),
            DocumentKind::Epub => Some(("ebook_hud_pinned", c.ebook_hud_pinned)),
            _ => None,
        }
    }
}

impl WorkspaceWindow {
    /// 只从明确的手动操作入口写单叶，绝不遍历其他会话。全屏浮层和 F10 仅改变本次显示。
    pub(crate) fn remember_panel(&self, key: &str, value: bool, cx: &mut Context<Self>) {
        if !self.app_fullscreen() && !self.frame.bare {
            set_pref_leaf(cx, key, value);
            app(cx).save();
        }
    }
    pub(crate) fn set_toolbar_folded(&mut self, folded: bool, cx: &mut Context<Self>) {
        self.toolbar_folded = folded;
        self.remember_panel("toolbar_folded", folded, cx);
        cx.notify();
    }
    /// 仅限建窗、首次绑定工作区或显式导入备份。同步动画端点，避免首帧先展开再收起。
    pub(crate) fn init_window_panels(&mut self, cx: &App) {
        let c = self.preferences(cx);
        self.toolbar_folded = c.toolbar_folded;
        self.reading_bars.toolbar = Fold {
            closed: anim::Tween::at(f32::from(c.toolbar_folded)),
            ..Default::default()
        };
        self.side = c.sidebar_open;
        self.drawer = match c.sidebar_panel {
            config::SidebarPanel::Outline => 0,
            config::SidebarPanel::Thumbnails => 1,
            config::SidebarPanel::Annotations => 2,
            config::SidebarPanel::Files => tree::DRAWER,
        };
        if let Some(id) = self.nav.reading() {
            self.adapt_drawer(id, cx);
        }
        self.ui.drawer = anim::Tween::at(f32::from(self.side && !self.clean));
    }
    /// attach 同时覆盖后台恢复、分栏新签和引擎替换；移交 owner 时按新宿主初始化，
    /// 不在 activate 或逐帧采样时重种，否则刚展开的标签会立刻被另一栏的选择盖掉。
    pub(crate) fn init_reader_fold(&mut self, id: TabId, cx: &App) {
        if let Some((_, folded)) = tab(cx, id).reader_fold(self.preferences(cx)) {
            if folded {
                self.reading_bars.folds.insert(id, Fold::default());
            } else {
                self.reading_bars.folds.remove(&id);
            }
        }
    }
    fn set_reader_folded(&mut self, id: TabId, folded: bool, cx: &mut Context<Self>) {
        let Some((key, _)) = tab(cx, id).reader_fold(self.preferences(cx)) else {
            return;
        };
        if folded {
            self.hud_mut(id).cancel_bar_pulse();
            self.reading_bars.folds.entry(id).or_default();
        } else {
            self.reading_bars.folds.remove(&id);
        }
        self.remember_panel(key, folded, cx);
        cx.notify();
    }
    /// 右键勾选与动作共用此判据。源文字、浮动图片栏、PPT 均不能解除
    /// 藏在背后的另一种栏的折叠；全屏也不能改普通窗口的折叠记忆。
    pub(crate) fn folded_hud(&self, cx: &App) -> Option<TabId> {
        let id = self.nav.reading()?;
        let e = tab(cx, id);
        let c = self.preferences(cx);
        (!self.app_fullscreen()
            && !self.frame.bare
            && (self.hud_folded(id) && e.reader_pin(c).is_some()
                || c.pictures.classic_bar && e.picture().is_some_and(|p| p.classic_folded())))
        .then_some(id)
    }
    pub(crate) fn reopen_hud(&mut self, id: TabId, cx: &mut Context<Self>) {
        if tab(cx, id).picture().is_some() {
            self.fold_classic(id, false, cx);
        } else {
            self.set_reader_folded(id, false, cx);
            // 菜单不在底边热区，自动策略下也应让用户立即看到已展开的栏。
            self.pulse_tab(id, cx);
        }
    }
    fn normal_document(&self, cx: &App) -> bool {
        !self.nav.home
            && self.editing_pdf(cx).is_none()
            && self
                .nav
                .reading()
                .is_some_and(|i| tab(cx, i).picture().is_none_or(|p| !p.editor.active()))
            || self.main_surface(cx).is_some()
    }
    pub(crate) fn document_toolbar_folded(&self, cx: &App) -> bool {
        self.toolbar_folded && self.normal_document(cx)
    }
    pub(crate) fn toolbar_progress(&self, target: bool, cx: &App) -> f32 {
        if !self.normal_document(cx) {
            1.
        } else {
            self.reading_bars
                .toolbar
                .progress(target, self.toolbar_folded)
        }
    }
    fn top_handle(&self, cx: &App) -> bool {
        self.document_toolbar_folded(cx)
            && self.toolbar_allowed(cx)
            && self.bars_live(cx)
            && !self.frame.tiny
    }
    pub(crate) fn hud_folded(&self, id: TabId) -> bool {
        self.reading_bars.folds.contains_key(&id)
    }
    #[cfg(all(test, windows))]
    pub(super) fn handle_shown(&self, book: Option<TabId>) -> bool {
        let bars = &self.reading_bars;
        let fold = book.map_or(&bars.toolbar, |id| &bars.folds[&id]);
        fold.near && fold.handle.value() > 0.
    }
    /// 全屏只认临时浮层，普通窗只认政策与本签折叠；输入框和鼠标不能各用一套规则。
    pub(crate) fn can_host_page(&self, id: TabId, cx: &App) -> bool {
        if self.app_fullscreen() {
            return self.full_bar_live(id);
        }
        self.hud_visible(cx) && !self.hud_folded(id) && !self.lightbox(id, cx)
    }
    pub(super) fn fold_reader(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.nav.reading()
            && !self.editing_page(id, book_position::Host::Bar)
        {
            self.set_reader_folded(id, true, cx);
        }
    }
    pub(crate) fn active_tools(&self, cx: &App) -> bool {
        self.nav.active.map_or_else(
            || self.main_surface(cx).is_some(),
            |id| self.reader_tools(id, cx),
        )
    }
    fn full_targets(&self, cx: &App) -> Vec<Option<TabId>> {
        if let Some(s) = &self.split {
            s.visible_ids()
                .filter(|&id| self.reader_tools(id, cx))
                .map(Some)
                .collect()
        } else if self.active_tools(cx) {
            vec![self.nav.active]
        } else {
            vec![]
        }
    }
    fn visible_readers(&self) -> Vec<TabId> {
        self.split.as_ref().map_or_else(
            || self.nav.reading().into_iter().collect(),
            |s| s.visible_ids().collect(),
        )
    }
    pub(crate) fn net_rect(&self, id: TabId, w: &Window, cx: &App) -> Rect {
        Rect {
            x: if self.split.is_some() {
                self.pane_left(id)
            } else {
                self.chrome.content.x
            },
            y: self.pane_top(id, cx),
            w: self.content_width(id, w, cx),
            h: self.pane_height(id, w, cx),
        }
    }
    fn lightbox(&self, id: TabId, cx: &App) -> bool {
        tab(cx, id).text().is_some_and(|s| s.reading.viewing())
    }
    pub(super) fn reader_tools(&self, id: TabId, cx: &App) -> bool {
        let e = tab(cx, id);
        (!e.is_surface() || (self.nav.active == Some(id) && self.main_surface(cx).is_some()))
            && !self.lightbox(id, cx)
            && e.picture().is_none_or(|p| !p.editor.active())
            && !(self.nav.active == Some(id) && self.editing_pdf(cx).is_some())
    }
    pub(crate) fn full_bar_live(&self, id: TabId) -> bool {
        self.reading_bars
            .floating
            .get(&Some(id))
            .is_some_and(|b| b.live && b.alpha.value() > 0.)
            && (self.nav.active == Some(id) || matches!(self.modal, Modal::None | Modal::Search))
    }
    pub(crate) fn full_bar_alpha(&self, id: TabId) -> f32 {
        self.reading_bars
            .floating
            .get(&Some(id))
            .map_or(0., |b| b.alpha.value())
    }
    pub(crate) fn tools_visible(&self) -> bool {
        self.reading_bars.shown || self.reading_bars.tools.value() > 0.
    }
    pub(super) fn reset_reading_tools(&mut self) {
        let b = &mut self.reading_bars;
        b.gesture = Default::default();
        b.shown = false;
        b.tools = Default::default();
        b.floating.clear();
    }
    pub(super) fn hide_reading_tools(&mut self, cx: &mut Context<Self>) {
        self.reading_bars.shown = false;
        for f in self.reading_bars.floating.values_mut() {
            f.near = false;
        }
        cx.notify();
    }
    pub(crate) fn toggle_reading_tools(&mut self, cx: &mut Context<Self>) {
        if !self.app_fullscreen() {
            return;
        }
        if self.reading_bars.shown {
            self.hide_reading_tools(cx);
        } else {
            self.reading_bars.shown = true;
            self.fullscreen.clear_hint();
            cx.notify();
        }
    }
    pub(super) fn sample_reading_bars(&mut self, frame: &mut anim::Frame, cx: &App) {
        // Hidden 和 F10 只暂停绘制，不是用户展开了栏。不要从政策或动画反推意图。
        let enabled = self.top_handle(cx);
        self.reading_bars
            .toolbar
            .sample(self.toolbar_folded, enabled, frame);
        let normal = self.hud_visible(cx) && !self.opening.visible();
        let prefs = self.preferences(cx);
        self.reading_bars.folds.retain(|id, b| {
            // 切到提取文字只暂停把手，切回纸面恢复；关闭标签才丢弃记忆。
            if !self.nav.tabs.contains(id) {
                return false;
            }
            // 标签离屏时只记折叠，不保留上次的指针位置；切回后不会凭空冒出把手。
            if b.near {
                let visible = self.split.as_ref().map_or_else(
                    || self.nav.reading() == Some(*id),
                    |s| s.visible_ids().any(|i| i == *id),
                );
                let entry = tab(cx, *id);
                b.near = normal
                    && visible
                    && entry.reader_pin(prefs).is_some()
                    && !entry.text().is_some_and(|s| s.reading.viewing());
            }
            b.handle.to(f32::from(b.near), 135, frame);
            true
        });
        if !self.app_fullscreen() {
            return;
        }
        let ids = self.full_targets(cx);
        let active = self.nav.active;
        if !ids.contains(&active) {
            self.reading_bars.shown = false;
        }
        let shown = self.reading_bars.shown;
        self.reading_bars
            .tools
            .to(f32::from(shown), if shown { 185 } else { 160 }, frame);
        self.reading_bars.floating.retain(|id, _| ids.contains(id));
        let hover = self.preferences(cx).fullscreen_bottom_bar_hover;
        let editing_bar = self.modal == Modal::Page
            && !active.is_some_and(|id| self.editing_page(id, book_position::Host::Toolbar));
        for id in ids {
            let f = self.reading_bars.floating.entry(id).or_default();
            // 跳页/倍率菜单和进度条抓取期间不因鼠标离开热区而撤销命中。
            let hold = active == id
                && (editing_bar
                    || matches!(
                        self.modal,
                        Modal::Presets
                            | Modal::Bars(_)
                            | Modal::PictureMenu(..)
                            | Modal::ViewMenu
                            | Modal::EncodingMenu(_)
                    )
                    || matches!(self.drag, Some(Drag::Picture(picture::Grab::Strip(..)))));
            f.near &= hover;
            f.live = (shown && active == id) || f.near || (f.live && hold);
            f.alpha
                .to(f32::from(f.live), if f.live { 185 } else { 160 }, frame);
        }
    }
    pub(crate) fn reading_pointer(
        &mut self,
        p: Option<Point<Pixels>>,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        let p = p.filter(|_| self.closing.is_none() && self.brush.is_none());
        if self.app_fullscreen() {
            if !matches!(self.modal, Modal::None | Modal::Search) || self.drag.is_some() {
                return;
            }
            let hover = self.preferences(cx).fullscreen_bottom_bar_hover;
            for id in self.full_targets(cx) {
                let r = id.map_or(self.chrome.content, |i| self.net_rect(i, w, cx));
                if let Some(f) = self.reading_bars.floating.get_mut(&id) {
                    let inside = hover
                        && p.is_some_and(|p| {
                            r.bounds().contains(&p)
                                && f32::from(p.y) >= r.y + r.h - if f.near { 100. } else { 10. }
                        });
                    changed |= std::mem::replace(&mut f.near, inside) != inside;
                }
            }
        } else {
            if self.top_handle(cx) {
                changed |= self.reading_bars.toolbar.point(p, self.chrome.title, true);
            }
            if !self.reading_bars.folds.is_empty() && self.hud_visible(cx) {
                for id in self.visible_readers() {
                    let r = self.net_rect(id, w, cx);
                    if let Some(b) = self.reading_bars.folds.get_mut(&id) {
                        changed |= b.point(p, r, false);
                    }
                }
            }
        }
        if changed {
            cx.notify();
        }
    }
    pub(crate) fn expand_handle(
        &self,
        id: TabId,
        center: f32,
        alpha: f32,
        top: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = theme(cx);
        row()
            .id((if top { "expand-toolbar" } else { "expand-hud" }, id))
            .absolute()
            .left(px(center - 34.))
            .w(px(68.))
            .h(px(26.))
            .rounded_full()
            .justify_center()
            .shadow_md()
            .border_1()
            .border_color(t.line)
            .bg(t.elevated)
            .cursor_pointer()
            .occlude()
            .opacity(alpha)
            .hover(move |s| s.bg(t.soft))
            .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
            .child(icon(if top { "down" } else { "up" }, 17.).text_color(t.accent))
            .tooltip(move |_, cx| {
                cx.new(|_| {
                    Tip::action(if top {
                        tr("展开顶部工具栏")
                    } else {
                        tr("展开底栏")
                    })
                })
                .into()
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }
    pub(super) fn reading_overlays(&self, w: &Window, cx: &Context<Self>) -> Vec<Div> {
        let mut out = vec![];
        if self.app_fullscreen() {
            for target in self.full_targets(cx) {
                let Some(id) = target else {
                    let alpha = self
                        .reading_bars
                        .floating
                        .get(&None)
                        .map_or(0., |f| f.alpha.value());
                    if alpha > 0. {
                        out.push(
                            self.host_bar(None, self.chrome.content.w, cx)
                                .absolute()
                                .w_full()
                                .bottom(px(10. + 10. * alpha))
                                .opacity(alpha),
                        );
                    }
                    continue;
                };
                let r = self.net_rect(id, w, cx);
                let e = tab(cx, id);
                let alpha = self.full_bar_alpha(id);
                if alpha > 0. && (e.flow().is_some() || e.is_surface()) {
                    let bar = if e.visual_route().is_some() || e.is_surface() {
                        self.host_bar(Some(id), r.w, cx)
                    } else {
                        self.flow_hud(id, r.w, cx)
                    };
                    let grid = e.text().is_some_and(TextSession::grid);
                    out.push(
                        r.host().child(
                            bar.id(("reading-bar", id))
                                .absolute()
                                .left_0()
                                .w(px(r.w))
                                .bottom(px(10. + 10. * alpha + if grid { 20. } else { 0. }))
                                .opacity(alpha)
                                .when(!self.full_bar_live(id), |b| {
                                    b.child(div().absolute().inset_0().occlude())
                                })
                                .capture_any_mouse_down(cx.listener(
                                    move |v, _: &MouseDownEvent, w, cx| {
                                        v.focus_pane(id, w, cx);
                                        if v.nav.active != Some(id) {
                                            cx.stop_propagation();
                                        }
                                    },
                                )),
                        ),
                    );
                }
                self.navigation_edges(id, r, &mut out, cx);
            }
            let alpha = self.reading_bars.tools.value();
            if alpha > 0. && self.active_tools(cx) {
                out.push(
                    div()
                        .absolute()
                        .top(px(-12. * (1. - alpha)))
                        .w_full()
                        .h(px(42.))
                        .occlude()
                        .opacity(alpha)
                        .child(self.toolbar(w, cx)),
                );
            }
            return out;
        }
        let a = self.reading_bars.toolbar.handle.value();
        if self.top_handle(cx) && a > 0. {
            let t = self.chrome.title;
            out.push(
                div().absolute().inset_0().child(
                    self.expand_handle(0, t.x + t.w / 2., a, true, cx)
                        .top(px(t.y + t.h + 6. + 7. * a))
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.set_toolbar_folded(false, cx);
                        })),
                ),
            );
        }
        if self.hud_visible(cx) && !self.reading_bars.folds.is_empty() {
            for id in self.visible_readers() {
                if let Some(b) = self.reading_bars.folds.get(&id)
                    && b.handle.value() > 0.
                    && !self.opening.visible()
                    && tab(cx, id).reader_pin(self.preferences(cx)).is_some()
                    && !self.lightbox(id, cx)
                {
                    let r = self.net_rect(id, w, cx);
                    let a = b.handle.value();
                    out.push(
                        r.host().child(
                            self.expand_handle(id, r.w / 2., a, false, cx)
                                .map(smoke_ui!(app(cx).isolated(), |d| d
                                    .child(self.probe_exact(smoke::EXPAND_HUD))))
                                .bottom(px(6. + 7. * a))
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.focus_pane(id, w, cx);
                                    if v.nav.reading() == Some(id) && v.hud_folded(id) {
                                        v.set_reader_folded(id, false, cx);
                                        // 点击把手本身就在热区，不延长一次额外的翻页计时。
                                        v.hud_pointer(w.mouse_position(), w, cx);
                                        cx.notify();
                                    }
                                })),
                        ),
                    );
                }
            }
        }
        out
    }
    #[cfg(windows)]
    pub(crate) fn web_safe_area(&self, id: Option<TabId>, cx: &App) -> webhost::SafeArea {
        // 取浮层最终高度而非逐帧进度，避免动画每帧触发网页重排。
        if self.app_fullscreen() {
            let bottom = self
                .reading_bars
                .floating
                .get(&id)
                .is_some_and(|f| f.live || f.alpha.value() > 0.);
            webhost::SafeArea {
                capture_escape: true,
                top: self.web_top(),
                side: 5.,
                bottom: if bottom {
                    80.
                } else if self.preferences(cx).fullscreen_bottom_bar_hover {
                    10.
                } else {
                    0.
                },
            }
        } else {
            let t = self.chrome.title;
            let f = &self.reading_bars.toolbar;
            let top = if self.top_handle(cx) {
                t.y + t.h
                    + if f.near || f.handle.value() > 0. {
                        48.
                    } else {
                        12.
                    }
            } else {
                0.
            };
            webhost::SafeArea {
                top,
                // 无工具栏协议的独立插件也能进入 F10 沉浸模式。
                capture_escape: self.frame.bare || self.immersive_view(cx),
                ..Default::default()
            }
        }
    }
    fn host_bar(&self, id: Option<TabId>, width: f32, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let button = |name, hint, cmd| {
            self.button_in(
                anim::IconId("host-bar", name, id.unwrap_or_default()),
                hint,
                cmd,
                false,
                cx,
            )
        };
        let mut pill = row()
            .occlude()
            .gap_1()
            .h(px(44.))
            .px_2()
            .bg(t.elevated)
            .rounded_full()
            .shadow_md()
            .border_1()
            .border_color(t.line);
        if let Some(e) = id.map(|i| tab(cx, i))
            && (!e.is_surface() || e.file_plugin())
        {
            pill = pill
                .child(button("minus", tr("缩小|Ctrl+-"), Cmd::Scale(0.8)))
                .child(button("actual", tr("实际大小|Ctrl+0"), Cmd::Zoom(1.)))
                .child(button("plus", tr("放大|Ctrl+="), Cmd::Scale(1.25)));
            if width > 250. {
                pill = pill.child(button("width", tr("适配宽度|Ctrl+1"), Cmd::Fit(true)));
                if e.visual_route() == Some(RichViewKind::Svg) {
                    pill = pill.child(button("fit", tr("适应窗口|Ctrl+2"), Cmd::Fit(false)));
                }
            }
        }
        row()
            .justify_center()
            .child(pill.child(self.toggle_tools_button(cx)).child(button(
                "exit-fullscreen",
                tr("退出沉浸全屏"),
                Cmd::ImmersiveFullscreen,
            )))
    }
    pub(super) fn toggle_tools_button(&self, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let t = theme(cx);
        row()
            .id("reading-tools")
            .size(px(30.))
            .rounded_full()
            .justify_center()
            .cursor_pointer()
            .hover(move |d| d.bg(t.soft))
            .child(icon("bars", 17.).text_color(t.accent))
            .tooltip(|_, cx| cx.new(|_| Tip::action(tr("切换阅读工具"))).into())
            .map(|b| {
                #[cfg(all(test, windows))]
                let b = window::native_tests::immersive::reading::probe(b, usize::MAX);
                b
            })
            .on_click(cx.listener(|v, _, _, cx| v.toggle_reading_tools(cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_span_their_own_width_with_hysteresis_outside_the_title() {
        let r = Rect {
            x: 20.,
            y: 4.,
            w: 480.,
            h: 300.,
        };
        for (top, enter, leave) in [(true, 44., 76.), (false, 56., 84.)] {
            let mut fold = Fold::default();
            let p = |x, dy: f32| Some(point(px(x), px(304. + if top { dy } else { -dy })));
            for x in [20., 260., 499.] {
                assert!(!fold.point(p(x, -1.), r, top));
                assert!(!fold.point(p(x, enter), r, top));
                assert!(fold.point(p(x, enter - 1.), r, top));
                assert!(!fold.point(p(260., leave - 1.), r, top));
                assert!(fold.near);
                assert!(fold.point(p(260., leave), r, top));
                assert!(!fold.near);
                assert!(fold.point(p(x, 0.), r, top));
                assert!(fold.point(p(x, -1.), r, top));
            }
            assert!(!fold.point(p(19., 2.), r, top));
            assert!(!fold.point(p(500., 2.), r, top));
            assert!(fold.point(p(20., 2.), r, top));
            assert!(fold.point(None, r, top));
        }
    }
    #[test]
    fn folding_tracks_policy_independently_and_respects_reduced_motion() {
        let mut fold = Fold::default();
        let now = Instant::now();
        let mut sample = |closed, ms, reduced| {
            fold.sample(
                closed,
                true,
                &mut anim::Frame::new(now + Duration::from_millis(ms), reduced),
            );
            fold.progress(false, closed)
        };
        assert_eq!(sample(true, 0, false), 1.);
        assert!((0.01..0.99).contains(&sample(true, 80, false)));
        assert_eq!(sample(true, 165, false), 0.);
        assert_eq!(sample(false, 170, false), 0.);
        assert_eq!(sample(false, 365, false), 1.);
        assert_eq!(sample(true, 370, true), 0.);
    }
}
