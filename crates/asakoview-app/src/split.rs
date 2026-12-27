//! 每栏引用一个现有标签；调整宽度只改相邻两栏，不复制正文、历史、动画或缓存。
use super::*;
type Cx<'a> = Context<'a, WorkspaceWindow>;
const GAP: f32 = 6.;
/// 每帧只从活动栏采样一次。横向按内容宽度、纵向按可滚动进度传递增量，
/// 保留手动对齐时的起点；跟随者不发事件，避免两栏互相追赶。
#[derive(Clone, Copy)]
struct Position {
    x: f64,
    y: f64,
    zoom: f64,
    page: Option<usize>,
    picture: bool,
}
impl Position {
    fn read(id: TabId, cx: &App) -> Option<Self> {
        let e = tab(cx, id);
        if let Some(p) = e.picture() {
            let (x, y, zoom) = p.linked_view()?;
            return Some(Self {
                x,
                y,
                zoom,
                page: None,
                picture: true,
            });
        }
        if let Some(f) = e.flow() {
            return Some(Self {
                x: f.x as f64 / f.metrics.0.max(1.) as f64,
                y: flow_rail::linked_position(f),
                zoom: 1.,
                page: None,
                picture: false,
            });
        }
        let s = e.pdf()?;
        let v = s.displayed();
        let b = s.extent(v.zoom());
        let (min, span) = motion::limits(b.height, s.dimensions.1);
        Some(Self {
            x: (v.scroll_x - b.x) / b.width.max(1.),
            y: (v.scroll_y - b.y - min) / span.max(1.),
            zoom: v.zoom(),
            page: s.paged,
            picture: false,
        })
    }
}
pub struct Split {
    pub ids: Vec<TabId>,
    weights: Vec<f32>,
    pub stacked: bool,
    pub linked: bool,
    anchor: Option<(TabId, Position)>,
    // 主轴坐标相对正文，分隔条和拖放预览共用，不包含标题栏。
    header: f32,
    // 已应用最小宽度及像素对齐的本帧几何，供命中、绘制和插槽预览共用。
    rects: Vec<(f32, f32)>,
}
impl Split {
    pub fn reset_sync(&mut self) {
        self.anchor = None;
    }
    fn synchronize(&mut self, active: TabId, w: &Window, cx: &mut App) {
        let Some(pos) = Position::read(active, cx) else {
            self.anchor = None;
            return;
        };
        let Some((id, last)) = self.anchor.replace((active, pos)) else {
            return;
        };
        if id != active || last.picture != pos.picture {
            return;
        }
        let (dx, dy) = (pos.x - last.x, pos.y - last.y);
        let scale = pos.zoom / last.zoom;
        let pages = pos
            .page
            .zip(last.page)
            .map_or(0, |(a, b)| a as isize - b as isize);
        if dx.abs() + dy.abs() < 1e-9 && (scale - 1.).abs() < 1e-9 && pages == 0 {
            return;
        }
        for &other in &self.ids {
            if other == active {
                continue;
            }
            let e = tab_mut(cx, other);
            if let Some(p) = e.picture_mut() {
                p.linked_move(dx, dy, if pos.picture { scale } else { 1. });
            } else if let Some(f) = e.flow_mut() {
                if dy != 0. || pages != 0 {
                    let page_step = pages as f64 / f.list.item_count().max(1) as f64;
                    flow_rail::linked_move(f, dy + page_step);
                }
                if dx != 0. {
                    f.pan_x(px(dx as f32 * f.metrics.0));
                }
            } else if let Some(s) = e.pdf_mut() {
                s.freeze();
                if pages != 0 {
                    s.jump(s.current().saturating_add_signed(pages));
                    if dx != 0. {
                        let b = s.extent(s.view.zoom());
                        s.pixels((dx * b.width, 0.));
                    }
                } else {
                    let b = s.extent(s.view.zoom());
                    let (_, span) = motion::limits(b.height, s.dimensions.1);
                    s.pixels((dx * b.width, dy * span));
                }
                s.advance();
            }
        }
        // 列表的最终高度在绘制时才可知，最后一帧也要有机会同步修正。
        w.request_animation_frame();
    }
    fn new(ids: Vec<TabId>) -> Self {
        let n = ids.len();
        Self {
            ids,
            stacked: false,
            linked: false,
            anchor: None,
            header: 0.,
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
            (if self.stacked { 120f32 } else { 240f32 }).min(space / n as f32)
        };
        let mut total = weights.iter().sum::<f32>().max(1e-6);
        self.rects.clear();
        let mut left = 0.;
        for (i, &weight) in weights.iter().enumerate() {
            let after = (n - i - 1) as f32;
            let w = if after == 0. {
                space.max(0.)
            } else {
                let share = space * weight / total.max(1e-6);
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
    pub fn resize_at(&mut self, i: usize, pos: Point<Pixels>) {
        self.resize(
            i,
            if self.stacked {
                f32::from(pos.y) - self.header
            } else {
                pos.x.into()
            },
        );
    }
    pub fn resize(&mut self, i: usize, x: f32) {
        if i + 1 >= self.rects.len() {
            return;
        }
        let (left, w) = self.rects[i];
        let sum = w + self.rects[i + 1].1;
        let min = (if self.stacked { 120f32 } else { 240f32 }).min(sum * 0.5);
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
    !e.is_surface() && e.picture().is_none_or(|p| !p.editor.active())
}
impl WorkspaceWindow {
    // 分栏已在 pane_host 内按像素切好；单栏内容则已避开抽屉、轨道和查找结果。
    pub fn content_width(&self, id: TabId, w: &Window) -> f32 {
        if self.split.is_some() || self.chrome.title.w == 0. {
            self.pane_width(id, w)
        } else {
            self.chrome.content.w.max(1.)
        }
    }
    pub fn pane_width(&self, id: TabId, w: &Window) -> f32 {
        self.split.as_ref().filter(|s| !s.stacked).map_or_else(
            || {
                if self.chrome.title.w == 0. {
                    w.viewport_size().width.into()
                } else {
                    self.chrome.pane_host.w
                }
            },
            |s| s.bounds(id).1,
        )
    }
    pub fn pane_left(&self, id: TabId) -> f32 {
        self.chrome.pane_host.x
            + self
                .split
                .as_ref()
                .filter(|s| !s.stacked)
                .map_or(0., |s| s.bounds(id).0)
    }
    pub fn pane_top(&self, id: TabId, cx: &App) -> f32 {
        self.header(cx)
            + self
                .split
                .as_ref()
                .filter(|s| s.stacked)
                .map_or(0., |s| s.bounds(id).0)
    }
    pub fn active_top(&self, cx: &App) -> f32 {
        self.nav
            .reading()
            .map_or(self.header(cx), |id| self.pane_top(id, cx))
    }
    pub fn pane_height(&self, id: TabId, w: &Window, cx: &App) -> f32 {
        self.split
            .as_ref()
            .filter(|s| s.stacked)
            .map_or_else(
                || f32::from(w.viewport_size().height) - self.header(cx),
                |s| s.bounds(id).1,
            )
            .max(1.)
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
        if let Some(old) = &self.split {
            split.stacked = old.stacked;
            split.linked = old.linked;
        }
        split.header = self.header(cx);
        let span = if split.stacked {
            f32::from(w.viewport_size().height) - split.header
        } else {
            self.chrome.pane_host.w
        };
        split.layout(span, None);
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
    // 没有既有分栏时，正文上、下沿也可启动纵向对照；角落优先左右。
    pub fn drop_stacked(&self, p: Point<Pixels>) -> bool {
        if let Some(s) = &self.split {
            return s.stacked;
        }
        let r = self.chrome.pane_host;
        let x = f32::from(p.x) - r.x;
        let y = f32::from(p.y) - r.y;
        let edge = (r.w * 0.24).min(160.);
        x >= edge && x <= r.w - edge && (y <= 52. || y >= r.h - 64.)
    }
    pub fn column_slot(&self, id: TabId, p: Point<Pixels>, w: &Window, cx: &App) -> Option<usize> {
        let dims = w.viewport_size();
        // 标签跨过窄启动栏时，窗口外缘仍是顺手的插栏目标。只投影拖放命中，
        // 不扩大正文或预览；普通点击和实际扩展面板仍由扩展处理。
        let host = self.chrome.pane_host.bounds();
        let p = if self
            .chrome
            .launcher
            .is_some_and(|b| b.bounds().contains(&p))
        {
            point(
                p.x.clamp(host.left(), (host.right() - px(0.5)).max(host.left())),
                p.y,
            )
        } else {
            p
        };
        if self.frame.bare
            || self.closing.is_some()
            || self.transferring.is_some()
            || !matches!(self.modal, Modal::None | Modal::Search)
            || self.opening.visible()
            || p.y < px(self.header(cx))
            || p.y >= dims.height
            || !host.contains(&p)
            || !is_document(id, cx)
        {
            return None;
        }
        let ids = self.base_columns(id, cx)?;
        if self.split.is_none() && self.drop_stacked(p) {
            return Some(usize::from(
                f32::from(p.y) > f32::from(host.top()) + self.chrome.pane_host.h * 0.5,
            ));
        }
        let x = if self.split.as_ref().is_some_and(|s| s.stacked) {
            f32::from(p.y) - self.header(cx)
        } else {
            f32::from(p.x) - self.chrome.pane_host.x
        };
        let width = self.chrome.pane_host.w;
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
    pub fn insert_column(
        &mut self,
        id: TabId,
        slot: usize,
        stacked: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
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
        if let Some(split) = &mut self.split
            && stacked != split.stacked
        {
            split.stacked = stacked;
            split.layout(
                if stacked {
                    self.chrome.pane_host.h
                } else {
                    self.chrome.pane_host.w
                },
                None,
            );
        }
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
        let stacked = d.stacked;
        let height = (f32::from(w.viewport_size().height) - self.header(cx)) / n as f32;
        let width = self.chrome.pane_host.w / if stacked { 1. } else { n as f32 };
        let t = colors(cx, self.preferences(cx));
        Some(
            row()
                .absolute()
                .when(stacked, |d| {
                    d.top(px(self.header(cx) + slot as f32 * height + 5.))
                        .left(px(self.chrome.pane_host.x + 5.))
                        .h(px((height - 10.).max(1.)))
                })
                .when(!stacked, |d| {
                    d.top(px(self.header(cx) + 5.))
                        .bottom(px(5.))
                        .left(px(self.chrome.pane_host.x + slot as f32 * width + 5.))
                })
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
        let stacked = self.split.as_ref().unwrap().stacked;
        let ratios = self.frame.bare.then(|| {
            ids.iter()
                .map(|&id| {
                    let r = self.content_ratio(id, cx) as f32;
                    if stacked { r.recip() } else { r }
                })
                .collect::<Vec<_>>()
        });
        let header = self.header(cx);
        let span = if stacked {
            f32::from(w.viewport_size().height) - header
        } else {
            self.chrome.pane_host.w
        };
        let active = self.nav.reading().unwrap();
        let split = self.split.as_mut().unwrap();
        split.header = header;
        split.layout(span, ratios.as_deref());
        if split.linked && !self.frame.bare {
            split.synchronize(active, w, cx);
        } else {
            split.anchor = None;
        }
        let root = col().w_full().flex_1().min_h_0();
        let mut body = (if stacked { col() } else { row() })
            .w_full()
            .flex_1()
            .min_h_0();
        let mut tools = None;
        for (index, &id) in ids.iter().enumerate() {
            let width = self.pane_width(id, w);
            let height = self.pane_height(id, w, cx);
            let content = if tab(cx, id).picture().is_some() {
                self.picture_body(id, w, cx, frame)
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
                        (height - self.deck_height(id, cx)).max(1.) as f64,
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
                    .child(self.deck_reader(id, &v, cx))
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
                .h(px(height))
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
                        .when(stacked, |d| {
                            d.w_full().h(px(GAP)).cursor(CursorStyle::ResizeUpDown)
                        })
                        .when(!stacked, |d| {
                            d.w(px(GAP)).h_full().cursor(CursorStyle::ResizeLeftRight)
                        })
                        .bg(t.line)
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
            // 捕获阶段先换主栏，再由正文处理同一次滚轮/拖动。记录移动前的位置，
            // 否则无动画滚动的第一格会被误当成切栏时的新起点。
            if let Some(split) = &mut self.split
                && split.linked
            {
                split.anchor = Position::read(id, cx).map(|pos| (id, pos));
            }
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
