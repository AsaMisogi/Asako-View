//! 双栏只保存两个已有标签的 ID 和分界比例，正文、查找、图像缓存和撤销栈仍属于原会话。
//! 一套顶栏操作焦点栏；进入主页、编辑器或离开这组标签时，退回原来的单栏路径。
use super::*;
type Cx<'a> = Context<'a, WorkspaceWindow>;
const GAP: f32 = 6.;
pub struct Split {
    pub ids: [TabId; 2],
    pub ratio: f32,
    left: f32,
    right: f32,
}

impl Split {
    fn layout(&mut self, width: f32) {
        let usable = (width - GAP).max(2.);
        let min = 240f32.min(usable / 2.);
        self.left = (usable * self.ratio).round().clamp(min, usable - min);
        self.right = usable - self.left;
    }
    fn bounds(&self, id: TabId) -> (f32, f32) {
        if self.ids[0] == id {
            (0., self.left)
        } else {
            (self.left + GAP, self.right)
        }
    }
}
impl WorkspaceWindow {
    pub fn pane_width(&self, id: TabId, w: &Window) -> f32 {
        self.split
            .as_ref()
            .map_or_else(|| f32::from(w.viewport_size().width), |s| s.bounds(id).1)
    }
    pub fn pane_left(&self, id: TabId) -> f32 {
        self.split.as_ref().map_or(0., |s| s.bounds(id).0)
    }
    pub fn active_left(&self) -> f32 {
        self.nav.reading().map_or(0., |id| self.pane_left(id))
    }
    pub fn leave_split(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(split) = self.split.take() {
            for id in split.ids {
                if Some(id) != self.nav.active && self.nav.tabs.contains(&id) {
                    AppState::retire(id, false, Some(w), cx);
                }
            }
        }
    }
    pub fn can_pair(&self, id: TabId, cx: &App) -> bool {
        self.nav.tabs.contains(&id)
            && !matches!(tab(cx, id).content, TabContent::Home)
            && tab(cx, id).picture().is_none_or(|p| !p.editor.active())
    }
    pub fn pair(&mut self, other: Option<TabId>, w: &mut Window, cx: &mut Cx) {
        let Some(active) = self.nav.reading().filter(|&i| self.can_pair(i, cx)) else {
            return;
        };
        if let Some(split) = &self.split
            && other.is_none_or(|id| split.ids.contains(&id))
        {
            self.leave_split(w, cx);
            return;
        }
        let Some(other) = other
            .filter(|&id| id != active && self.can_pair(id, cx))
            .or_else(|| {
                let i = self.nav.tabs.iter().position(|&t| t == active)?;
                self.nav.tabs[i + 1..]
                    .iter()
                    .chain(self.nav.tabs[..i].iter().rev())
                    .copied()
                    .find(|&id| self.can_pair(id, cx))
            })
        else {
            self.notify("再打开一个文档或图片标签，就能左右对照", cx);
            return;
        };
        self.leave_split(w, cx);
        let mut split = Split {
            ids: [active, other],
            ratio: 0.5,
            left: 0.,
            right: 0.,
        };
        split.layout(w.viewport_size().width.into());
        self.split = Some(split);
        // 没点开过的 PDF 也要通过 activate 恢复书签，不能直接以空尺寸绘制。
        self.activate(other, w, cx);
        self.activate(active, w, cx);
    }

    pub fn split_body(&mut self, w: &mut Window, cx: &mut Cx, frame: &mut anim::Frame) -> Div {
        let t = theme(cx);
        let split = self.split.as_mut().unwrap();
        split.layout(w.viewport_size().width.into());
        let ids = split.ids;
        let active = self.nav.reading().unwrap();
        let mut root = col().w_full().flex_1().min_h_0();
        let header = self.header(cx);
        if header > 36. {
            root = root.child(if tab(cx, active).picture().is_some() {
                self.picture_toolbar(active, w.viewport_size().width.into(), cx)
            } else {
                self.toolbar(w, cx)
            });
        }
        let mut body = row().w_full().flex_1().min_h_0();
        let mut tools = None;
        for id in ids {
            let width = self.pane_width(id, w);
            let content = if tab(cx, id).picture().is_some() {
                self.picture_body(id, w, cx)
            } else if tab(cx, id).flow().is_some() {
                self.flow_body(id, w, cx, frame)
            } else {
                let s = edit(cx, id);
                s.resize_view((
                    width as f64,
                    (f32::from(w.viewport_size().height) - header).max(1.) as f64,
                    w.scale_factor() as f64,
                ));
                let v = s.frame(frame.now);
                if s.motion.is_some() {
                    w.request_animation_frame();
                }
                if id == active {
                    tools = self.selection_tools(id, &v, w, cx);
                }
                row()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.reader(id, &v, cx))
            };
            // 先注册捕获再绘制正文。首次滚轮、单击和右键就交给指针所在栏，
            // 不必先点一次；已捕获的拖选跨过分隔线时则保持原标签。
            let entity = cx.weak_entity();
            let focus = gpui::canvas(
                |b, w, _| w.insert_hitbox(b, gpui::HitboxBehavior::Normal),
                move |b, hit, w, _| {
                    let hit = hit.id;
                    let down = entity.clone();
                    w.on_mouse_event(move |e: &gpui::MouseDownEvent, phase, w, cx| {
                        if phase.capture() && b.contains(&e.position) && hit.is_hovered(w) {
                            let _ = down.update(cx, |this, cx| this.focus_pane(id, w, cx));
                        }
                    });
                    w.on_mouse_event(move |e: &gpui::ScrollEvent, phase, w, cx| {
                        if phase.capture() && b.contains(&e.position) && hit.should_handle_scroll(w)
                        {
                            let _ = entity.update(cx, |this, cx| this.focus_pane(id, w, cx));
                        }
                    });
                },
            )
            .absolute()
            .inset_0();
            let pane = col()
                .id(("pane", id))
                .relative()
                .flex_none()
                .w(px(width))
                .h_full()
                .overflow_hidden()
                .child(focus)
                .child(content)
                .when(active == id && !self.frame.bare, |p| {
                    p.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(2.))
                            .bg(t.accent),
                    )
                });
            body = body.child(pane);
            if id == ids[0] {
                body = body.child(
                    div()
                        .id("split-resize")
                        .flex_none()
                        .w(px(GAP))
                        .h_full()
                        .bg(t.line)
                        .cursor(CursorStyle::ResizeLeftRight)
                        .hover(move |d| d.bg(t.accent))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, e: &gpui::MouseDownEvent, _, cx| {
                                if e.click_count == 2 {
                                    if let Some(s) = &mut this.split {
                                        s.ratio = 0.5;
                                    }
                                } else {
                                    this.drag = Some(Drag::Split);
                                }
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        ),
                );
            }
        }
        root.child(body).children(tools)
    }
    fn focus_pane(&mut self, id: TabId, w: &mut Window, cx: &mut Cx) {
        if self.nav.reading() != Some(id)
            && self.split.as_ref().is_some_and(|s| s.ids.contains(&id))
            && matches!(self.modal, Modal::None | Modal::Search)
            && self.drag.is_none()
            && self.closing.is_none()
        {
            self.activate(id, w, cx);
        }
    }
}
#[test]
fn narrow_split_does_not_forget_ratio() {
    let mut s = Split {
        ids: [5, 12],
        ratio: 0.7,
        left: 0.,
        right: 0.,
    };
    s.layout(666.);
    assert_eq!(s.bounds(12), (426., 240.));
    s.layout(1006.);
    assert_eq!(s.bounds(12), (706., 300.));
}
