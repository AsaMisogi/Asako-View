//! 每栏引用一个现有标签；调整宽度只改相邻两栏，不复制正文、历史、动画或缓存。
use super::*;
type Cx<'a> = Context<'a, WorkspaceWindow>;
const GAP: f32 = 6.;
pub struct Split {
    pub ids: Vec<TabId>,
    weights: Vec<f32>,
    // 已应用最小宽度及像素对齐的本帧几何，供命中、绘制和插槽预览共用。
    rects: Vec<(f32, f32)>,
}
impl Split {
    fn new(ids: Vec<TabId>) -> Self {
        let n = ids.len();
        Self {
            ids,
            weights: vec![1.; n],
            rects: Vec::with_capacity(n),
        }
    }
    fn layout(&mut self, width: f32, aspects: Option<&[f32]>) {
        let gap = if aspects.is_some() { 0. } else { GAP };
        let weights = aspects.unwrap_or(&self.weights);
        let n = weights.len();
        let mut space = (width - gap * (n - 1) as f32).max(1.);
        let min = if aspects.is_some() {
            0.
        } else {
            240f32.min(space / n as f32)
        };
        let mut total = weights.iter().sum::<f32>();
        self.rects.clear();
        let mut left = 0.;
        for (i, &weight) in weights.iter().enumerate() {
            let after = (n - i - 1) as f32;
            let w = if after == 0. {
                space.max(0.)
            } else {
                let share = space * weight / total;
                let ideal = if aspects.is_some() {
                    share
                } else {
                    share.round()
                };
                ideal.clamp(min, (space - min * after).max(min))
            };
            self.rects.push((left, w));
            left += w + gap;
            space -= w;
            total -= weight;
        }
    }
    fn bounds(&self, id: TabId) -> (f32, f32) {
        self.ids
            .iter()
            .position(|&t| t == id)
            .and_then(|i| self.rects.get(i))
            .copied()
            .unwrap_or_default()
    }
    pub fn resize(&mut self, i: usize, x: f32) {
        if i + 1 >= self.rects.len() {
            return;
        }
        let (left, w) = self.rects[i];
        let sum = w + self.rects[i + 1].1;
        let min = 240f32.min(sum * 0.5);
        let a = (x - left - GAP * 0.5).clamp(min, (sum - min).max(min));
        for (weight, &(_, w)) in self.weights.iter_mut().zip(&self.rects) {
            *weight = w;
        }
        self.weights[i] = a;
        self.weights[i + 1] = sum - a;
    }
    pub fn remove(&mut self, id: TabId) -> Option<TabId> {
        let i = self.ids.iter().position(|&t| t == id)?;
        self.ids.remove(i);
        self.weights.remove(i);
        self.rects.remove(i);
        self.ids.get(i).or_else(|| self.ids.last()).copied()
    }
}

fn is_document(id: TabId, cx: &App) -> bool {
    let e = tab(cx, id);
    !matches!(e.content, TabContent::Home) && e.picture().is_none_or(|p| !p.editor.active())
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
        self.nav.tabs.contains(&id) && is_document(id, cx)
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
            self.notify(tr("再打开一个文档或图片标签，就能左右对照"), cx);
            return;
        };
        let mut ids = self
            .split
            .as_ref()
            .map_or_else(|| vec![active], |s| s.ids.clone());
        ids.push(other);
        self.show_columns(ids, active, w, cx);
    }
    fn show_columns(&mut self, ids: Vec<TabId>, focus: TabId, w: &mut Window, cx: &mut Cx) {
        let mut split = Split::new(ids);
        split.layout(w.viewport_size().width.into(), None);
        // 未显示过的 PDF 必须先走正常激活路径以恢复阅读位置。
        let unopened: Vec<_> = split
            .ids
            .iter()
            .copied()
            .filter(|&i| {
                i != focus
                    && !self.split.as_ref().is_some_and(|s| s.ids.contains(&i))
                    && Some(i) != self.nav.reading()
            })
            .collect();
        self.split = Some(split);
        for id in unopened {
            self.activate(id, w, cx);
        }
        self.activate(focus, w, cx);
    }
    // 先取已有栏；拖当前唯一的活动标签时，选一个相邻标签留在原位。
    fn base_columns(&self, id: TabId, cx: &App) -> Option<Vec<TabId>> {
        if let Some(s) = &self.split {
            return Some(s.ids.clone());
        }
        let active = self.nav.reading()?;
        if !self.can_pair(active, cx) {
            return None;
        }
        if id != active {
            return Some(vec![active]);
        }
        let i = self.nav.tabs.iter().position(|&t| t == id)?;
        self.nav.tabs[i + 1..]
            .iter()
            .chain(self.nav.tabs[..i].iter().rev())
            .copied()
            .find(|&t| self.can_pair(t, cx))
            .map(|t| vec![t])
    }
    pub fn column_slot(&self, id: TabId, p: Point<Pixels>, w: &Window, cx: &App) -> Option<usize> {
        let dims = w.viewport_size();
        if self.frame.bare
            || self.closing.is_some()
            || self.transferring.is_some()
            || !matches!(self.modal, Modal::None | Modal::Search)
            || self.opening.visible()
            || p.y < px(self.header(cx) + 22.)
            || p.y >= dims.height
            || p.x < px(0.)
            || p.x >= dims.width
            || !is_document(id, cx)
        {
            return None;
        }
        let ids = self.base_columns(id, cx)?;
        let x = f32::from(p.x);
        let width = f32::from(dims.width);
        for (i, &t) in ids.iter().enumerate() {
            let (left, span) = self.split.as_ref().map_or((0., width), |s| s.bounds(t));
            if x < left || x > left + span {
                continue;
            }
            // 留出中部，继续支持拖离标签栏拆为独立窗口；边缘才是插栏区。
            let edge = (span * 0.24).min(160.);
            let slot = if x < left + edge {
                i
            } else if x > left + span - edge {
                i + 1
            } else {
                return None;
            };
            return Some(slot);
        }
        None
    }
    pub fn insert_column(&mut self, id: TabId, slot: usize, w: &mut Window, cx: &mut Cx) {
        let Some(mut ids) = self.base_columns(id, cx) else {
            return;
        };
        let mut slot = slot;
        if let Some(i) = ids.iter().position(|&t| t == id) {
            ids.remove(i);
            if i < slot {
                slot -= 1;
            }
        }
        ids.insert(slot.min(ids.len()), id);
        self.show_columns(ids, id, w, cx);
    }
    pub fn drop_preview(&self, w: &Window, cx: &App) -> Option<Div> {
        let d = app(cx)
            .tab_dock
            .filter(|d| d.target_window == w.window_handle().window_id())?;
        let slot = d.column?;
        let ids = self.base_columns(d.tab_id, cx)?;
        let from = ids.iter().position(|&t| t == d.tab_id);
        let n = ids.len() + usize::from(from.is_none());
        let slot = slot - usize::from(from.is_some_and(|i| i < slot));
        let width = f32::from(w.viewport_size().width) / n as f32;
        let t = colors(cx, self.preferences(cx));
        Some(
            row()
                .absolute()
                .top(px(self.header(cx) + 5.))
                .bottom(px(5.))
                .left(px(slot as f32 * width + 5.))
                .w(px((width - 10.).max(1.)))
                .justify_center()
                .rounded(px(10.))
                .border_2()
                .border_color(t.accent)
                .bg(gpui::Rgba {
                    a: 0.14,
                    ..t.accent
                })
                .child(
                    row()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded_full()
                        .shadow_md()
                        .bg(t.elevated)
                        .text_color(t.accent)
                        .child(icon("pair", 16.))
                        .child(trf!("松开置于第 {} 栏", slot + 1)),
                ),
        )
    }
    pub fn split_body(&mut self, w: &mut Window, cx: &mut Cx, frame: &mut anim::Frame) -> Div {
        let t = theme(cx);
        let ids = self.split.as_ref().unwrap().ids.clone();
        let ratios = self.frame.bare.then(|| {
            ids.iter()
                .map(|&id| self.content_ratio(id, cx) as f32)
                .collect::<Vec<_>>()
        });
        self.split
            .as_mut()
            .unwrap()
            .layout(w.viewport_size().width.into(), ratios.as_deref());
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
        for (index, &id) in ids.iter().enumerate() {
            let width = self.pane_width(id, w);
            let content = if tab(cx, id).picture().is_some() {
                self.picture_body(id, w, cx)
            } else if tab(cx, id).flow().is_some() {
                self.flow_body(id, w, cx, frame)
            } else {
                // 分栏没有独立侧栏或缩略轨，不沿用单栏残留的预取范围。
                let s = edit(cx, id);
                s.thumb_range = 0..0;
                s.rail_range = 0..0;
                let v = self.paper_frame(
                    id,
                    (
                        width as f64,
                        (f32::from(w.viewport_size().height) - header).max(1.) as f64,
                        w.scale_factor() as f64,
                    ),
                    frame.now,
                    cx,
                );
                if doc(cx, id).motion.is_some() {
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
            if !self.frame.bare && index + 1 < ids.len() {
                body = body.child(
                    div()
                        .id(("split-resize", index))
                        .flex_none()
                        .w(px(GAP))
                        .h_full()
                        .bg(t.line)
                        .cursor(CursorStyle::ResizeLeftRight)
                        .hover(move |d| d.bg(t.accent))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                                if e.click_count == 2 {
                                    if let Some(s) = &mut this.split {
                                        s.weights.fill(1.);
                                    }
                                } else {
                                    this.drag = Some(Drag::Split(index));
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
    let mut s = Split::new(vec![5, 12]);
    s.weights = vec![7., 3.];
    s.layout(666., None);
    assert_eq!(s.bounds(12), (426., 240.));
    s.layout(1006., None);
    assert_eq!(s.bounds(12), (706., 300.));
}
#[test]
fn three_columns_have_independent_dividers() {
    let mut s = Split::new(vec![1, 2, 3]);
    s.layout(1212., None);
    s.resize(1, 909.);
    s.layout(1212., None);
    assert_eq!(s.bounds(1), (0., 400.));
    assert_eq!(s.bounds(2), (406., 500.));
    assert_eq!(s.bounds(3), (912., 300.));
    s.layout(1200., Some(&[1., 2., 1.]));
    assert_eq!(s.bounds(3), (900., 300.));
    assert_eq!(s.remove(2), Some(3));
    assert_eq!(s.ids, [1, 3]);
}
