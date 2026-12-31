//! 文件树调宽只持有手势和几何，既不借用可变 Tree，也不让临时宽度进入配置。
use super::*;
use chrome_layout::TreeWidth;

#[derive(Clone, Copy)]
pub struct Resize {
    id: TabId,
    x0: Pixels,
    initial: u16,
    preview: u16,
    started: bool,
    // 流式正文的 List 一旦换宽，整棵测量树会失效；拖动期间只画参考线。
    deferred: bool,
}

impl Resize {
    fn new(id: TabId, x0: Pixels, initial: u16, deferred: bool) -> Self {
        Self {
            id,
            x0,
            initial,
            preview: initial,
            started: false,
            deferred,
        }
    }

    /// 从可见的 D0 而非磁盘偏好或上一帧的舍入结果起算，保留热区内的抓取偏移。
    fn sample(&mut self, x: Pixels, cap: u16) {
        let dx = f32::from(x - self.x0);
        self.started |= dx.abs() > 3.;
        if self.started {
            self.preview = ((self.initial as f32 + dx).round() as u16)
                .max(config::TREE_WIDTH_MIN)
                .min(cap);
        }
    }

    fn commit(self) -> Option<u16> {
        // 窄窗向外拖、轻点、拖出又回到原点，都不应把临时上限当成用户选择。
        (self.started && self.preview != self.initial && self.preview >= config::TREE_WIDTH_MIN)
            .then_some(self.preview)
    }
}

fn save_width(width: u16, cx: &mut Cx) {
    if prefs(cx).tree_width != width {
        set_pref_leaf(cx, "tree_width", width);
        app(cx).save();
        cx.refresh_windows();
    }
}

impl WorkspaceWindow {
    pub(crate) fn requested_tree_width(&self, id: TabId, target: bool, cx: &App) -> u16 {
        match self.drag {
            Some(Drag::TreeWidth(g)) if g.id == id && !target && !g.deferred => g.preview,
            _ => self.preferences(cx).tree_width,
        }
    }

    /// 文件夹主页在分栏内部独立排版，不占用单栏阅读器的抽屉。判断本签而非全窗 home。
    pub(super) fn tree_width(&self, id: TabId, cx: &App) -> TreeWidth {
        if !matches!(tab(cx, id).content, TabContent::Home) {
            return self.chrome.spec.tree;
        }
        let pane = self
            .split
            .as_ref()
            .and_then(|s| s.viewport(id))
            .map_or(self.chrome.pane_host.w, |b| b.size.width.into());
        // 主页右侧仅有引导语。分栏极窄时允许它让位，保留可操作的文件入口。
        let available = pane.max(220. + pane.min(156.));
        TreeWidth::fit(self.requested_tree_width(id, false, cx), available, 0.)
    }

    fn can_resize_tree(&self, id: TabId, cx: &App) -> bool {
        if self.modal != Modal::None
            || self.brush.is_some()
            || self.closing.is_some()
            || self.frame.bare
            || self.frame.moving()
            || self.app_fullscreen()
            || app(cx).blocked()
        {
            return false;
        }
        let Some(entry) = app(cx).sessions.get(&id).filter(|e| e.tree.is_some()) else {
            return false;
        };
        if matches!(entry.content, TabContent::Home) {
            return self
                .split
                .as_ref()
                .map_or(self.nav.active == Some(id), |s| {
                    s.visible_ids().any(|i| i == id)
                });
        }
        self.nav.reading() == Some(id)
            && self.split.is_none()
            && self.side
            && !self.clean
            && self.tree_visible(cx)
            && self.ui.drawer.value() == 1.
            && entry
                .picture()
                .is_none_or(|p| !p.online() && !p.editor.active())
    }

    pub(crate) fn validate_tree_resize(&mut self, cx: &App) {
        if let Some(Drag::TreeWidth(g)) = self.drag
            && (self.nav.active != Some(g.id) || !self.can_resize_tree(g.id, cx))
        {
            self.drag = None;
            self.drag_button = MouseButton::Left;
        }
    }

    /// 只在整数像素发生变化时重绘；抬键可能没有对应的最后一次移动，必须再取样一次。
    pub(crate) fn resize_tree(&mut self, mut g: Resize, x: Pixels, release: bool, cx: &mut Cx) {
        let before = g.preview;
        g.sample(x, self.tree_width(g.id, cx).cap);
        if release {
            if let Some(width) = g.commit() {
                save_width(width, cx);
            }
            cx.notify();
        } else {
            self.drag = Some(Drag::TreeWidth(g));
            if before != g.preview {
                cx.notify();
            }
        }
    }

    /// 边线绘在树壳内侧。occlude 使根层 capture_any_mouse_down 和列表都看不到此按下，
    /// 因而不触发 outside_search、输入法撤销或行点击；全窗的裸事件监听仍可接收抬键。
    pub(super) fn tree_grip(&self, id: TabId, width: u16, cx: &Cx) -> impl IntoElement {
        let t = theme(cx);
        let dragging = matches!(self.drag, Some(Drag::TreeWidth(g)) if g.id == id);
        div()
            .id(("tree-grip", id))
            .absolute()
            .right_0()
            .top_0()
            .bottom_0()
            .w(px(6.))
            .border_r_1()
            .border_color(t.line)
            .when(self.can_resize_tree(id, cx), |r| {
                r.occlude()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .hover(move |s| s.border_r_2().border_color(t.accent))
                    .when(dragging, |s| s.border_r_2().border_color(t.accent))
                    .when(self.drag.is_none(), |s| {
                        s.tooltip(|_, cx| {
                            cx.new(|_| Tip::text(tr("拖动调整宽度，双击恢复默认").into()))
                                .into()
                        })
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, e: &gpui::MouseDownEvent, w, cx| {
                            cx.stop_propagation();
                            w.prevent_default();
                            v.cancel_reading_click();
                            if !v.can_resize_tree(id, cx) {
                                return;
                            }
                            if v.nav.active != Some(id) {
                                v.focus_pane(id, w, cx);
                            }
                            if e.click_count == 2 {
                                save_width(config::TREE_WIDTH_DEFAULT, cx);
                            } else if e.click_count == 1 {
                                let entry = tab(cx, id);
                                let deferred =
                                    entry.flow().is_some() && entry.visual_route().is_none();
                                v.drag_button = MouseButton::Left;
                                v.drag = Some(Drag::TreeWidth(Resize::new(
                                    id,
                                    e.position.x,
                                    width,
                                    deferred,
                                )));
                            }
                            cx.notify();
                        }),
                    )
            })
    }

    /// 参考线挂在窗口而不是抽屉内，向右拉时也不会被原宽度裁掉。
    pub(crate) fn tree_preview_line(&self, cx: &Cx) -> Option<Div> {
        let Some(Drag::TreeWidth(g)) = self.drag else {
            return None;
        };
        let rect = self.chrome.drawer?;
        (g.deferred && g.preview != g.initial).then(|| {
            div()
                .absolute()
                .top(px(rect.y))
                .h(px(rect.h))
                .left(px(
                    rect.x + g.preview.min(self.chrome.spec.tree.cap) as f32 - 2.
                ))
                .w(px(2.))
                .bg(theme(cx).accent)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn click_and_constrained_pull_never_replace_preference() {
        // 偏好 480，按下时只有 390。原地、阈值内、向外拉、拖回原点均不提交。
        let mut g = Resize::new(1, px(517.5), 390, true);
        for x in [517.5, 514.5, 640., 517.5] {
            g.sample(px(x), 390);
            assert_eq!(g.commit(), None);
        }
        g.sample(px(497.3), 390);
        assert_eq!(g.commit(), Some(370));
        g.sample(px(50.), 390);
        assert_eq!(g.commit(), Some(200));
        g.sample(px(50.), 180);
        assert_eq!(g.commit(), None);
    }
}
