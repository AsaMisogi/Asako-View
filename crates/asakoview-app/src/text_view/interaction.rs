//! 只有源字节和文件修订能跨帧。热区、折叠偏好和回跳栈全在当前分栏，
//! 从不写入共享 MarkdownDoc 或撤销栈。
use super::*;
use std::cell::RefCell;

#[derive(Default, Clone, Copy)]
pub(super) struct Local {
    pub open: Option<bool>,
    pub toggled: Option<Instant>,
    pub wrap: bool,
    pub source: bool,
    pub diagram: media::Diagram,
    pub code_height: Option<f32>,
    pub image_width: Option<f32>,
    pub align: Option<md::HtmlAlign>,
    pub x: f32,
    pub y: f32,
}
#[derive(Clone)]
pub(super) enum Follow {
    Canvas(Point<Pixels>),
    Note(usize),
    Link(String),
    Enlarge(media::Asset),
}
pub(super) struct Region {
    pub bounds: Bounds<Pixels>,
    pub raw: Range<usize>,
    pub action: Option<Follow>,
    pub limit: (f32, f32),
}
/// 按下只捕获意图，直到超过阈值才允许改变选区或开始缩放。
struct PendingImage {
    asset: media::Asset,
    revision: u64,
    corner: bool,
    anchor: usize,
    link: bool,
    width: Option<f32>,
}
pub(crate) fn dragged(from: Point<Pixels>, to: Point<Pixels>) -> bool {
    let d = to - from;
    f32::from(d.x).hypot(f32::from(d.y)) > 5.5
}
#[derive(Default)]
pub struct Reading {
    /// 编辑资格归 inline，语法透视单独按分栏保存；重排、撤销都不应切换它。
    pub show_syntax: bool,
    pub(super) local: HashMap<usize, Local>,
    pub(super) regions: Rc<RefCell<Vec<Region>>>,
    pub(super) viewer: Option<media::Viewer>,
    pub(super) menu: Option<formatting::Menu>,
    pub(super) tables: RefCell<HashMap<usize, blocks::TableLayout>>,
    pub(super) restore: Option<(usize, Pixels)>,
    pub(super) mode_return: Option<(usize, Pixels, gpui::ListOffset)>,
    pub(super) code_layouts: RefCell<HashMap<usize, code::Layout>>,
    pressed: Option<(u64, Follow)>,
    pending: Option<PendingImage>,
    pub(super) tools: Option<media::Asset>,
    indicator: Option<(usize, Instant)>,
    pub(super) copied: Option<(usize, Instant)>,
    motions: HashMap<usize, LocalMotion>,
    vertical_gesture: Option<(usize, Instant)>,
    pub(super) focused: Option<usize>,
    returns: HashMap<usize, usize>,
    pub(super) flash: Option<(usize, Instant)>,
    pub(super) target: Option<usize>,
}
/// Local.x/y 永远是用户眼前的位置；目标和助力历史只跟随当前滚区。
#[derive(Default)]
struct Chase {
    goal: Option<f32>,
    last: Option<Instant>,
    wheel: motion::Wheel,
}
impl Chase {
    fn aim(&mut self, eye: f32, to: f32, now: Instant) {
        if self.goal.is_none() {
            self.last = Some(now)
        }
        self.goal = (eye != to).then_some(to);
    }
    fn tick(&mut self, eye: &mut f32, now: Instant, still: bool) -> bool {
        let Some(goal) = self.goal else { return false };
        let elapsed = now
            .saturating_duration_since(self.last.replace(now).unwrap_or(now))
            .as_secs_f32();
        let rest = (goal - *eye) * (-elapsed / 0.050).exp();
        if still || rest.abs() <= 0.25 {
            *eye = goal;
            self.goal = None;
            false
        } else {
            *eye = goal - rest;
            true
        }
    }
    fn push(
        &mut self,
        eye: &mut f32,
        delta: f32,
        lines: bool,
        axis_x: bool,
        limit: f32,
        span: f32,
        now: Instant,
    ) -> bool {
        *eye = eye.min(limit);
        if !lines {
            // Pixels 已含系统的触控板惯性，绝不套第二层追赶。
            *self = Self::default();
            let next = (*eye - delta).clamp(0., limit);
            let moved = next != *eye;
            *eye = next;
            return moved;
        }
        let notches = motion::notches(-delta, axis_x);
        let step =
            self.wheel.step(now, notches, span as f64) as f32 * (span / 300.).clamp(0.12, 1.);
        let mut base = self.goal.unwrap_or(*eye);
        if (base - *eye) * step < 0. {
            base = *eye;
            self.goal = None;
        }
        let next = (base + step).clamp(0., limit);
        self.aim(*eye, next, now);
        next != *eye
    }
}
#[derive(Default)]
struct LocalMotion {
    x: Chase,
    y: Chase,
    pan: Option<(motion::PanSamples, (f32, f32))>,
}
impl Reading {
    pub fn tick(&mut self, now: Instant, still: bool) -> bool {
        let mut moving = false;
        for (at, m) in &mut self.motions {
            let local = self.local.entry(*at).or_default();
            moving |= m.x.tick(&mut local.x, now, still);
            moving |= m.y.tick(&mut local.y, now, still);
            if let Some((samples, end)) = &m.pan {
                let (x, y) = samples.at(now).unwrap_or((end.0 as f64, end.1 as f64));
                local.x = x as f32;
                local.y = y as f32;
                moving |= (local.x, local.y) != *end;
            }
        }
        moving
    }
    pub fn brake(&mut self, at: usize) {
        self.motions.remove(&at);
    }
    pub(super) fn track(&mut self, at: usize, axis: gpui::Axis, target: f32) {
        let local = self.local(at);
        let m = self.motions.entry(at).or_default();
        match axis {
            gpui::Axis::Horizontal => m.x.aim(local.x, target, Instant::now()),
            gpui::Axis::Vertical => m.y.aim(local.y, target, Instant::now()),
        }
    }
    pub fn grab(&mut self, tab: TabId, p: Point<Pixels>) -> Option<media::Grab> {
        let regions = self.regions.borrow();
        let r = regions
            .iter()
            .rev()
            .find(|r| r.action.is_none() && r.limit != (0., 0.) && r.bounds.contains(&p))?;
        let at = r.raw.start;
        let local = self.local(at);
        let mut samples = motion::PanSamples::default();
        samples.push(Instant::now(), (local.x as f64, local.y as f64));
        self.motions.insert(
            at,
            LocalMotion {
                pan: Some((samples, (local.x, local.y))),
                ..Default::default()
            },
        );
        Some(media::Grab::Pan {
            tab,
            at,
            limit: r.limit,
            origin: p,
            start: (local.x, local.y),
        })
    }
    pub(super) fn pan(
        &mut self,
        at: usize,
        limit: (f32, f32),
        start: (f32, f32),
        delta: Point<Pixels>,
    ) {
        let pos = (
            (start.0 - f32::from(delta.x)).clamp(0., limit.0),
            (start.1 - f32::from(delta.y)).clamp(0., limit.1),
        );
        if let Some((samples, end)) = self.motions.get_mut(&at).and_then(|m| m.pan.as_mut()) {
            samples.push(Instant::now(), (pos.0 as f64, pos.1 as f64));
            *end = pos;
        }
        let local = self.local.entry(at).or_default();
        (local.x, local.y) = pos;
    }

    pub(crate) fn has_popover(&self) -> bool {
        self.menu.is_some() || self.tools.is_some()
    }
    pub fn dismiss_tools(&mut self) {
        self.tools = None;
    }
    pub fn cancel_image(&mut self) {
        self.pending = None;
    }
    pub(super) fn draft_width(&self, at: usize) -> Option<f32> {
        self.pending
            .as_ref()
            .filter(|p| p.asset.raw.start == at)?
            .width
    }
    pub(super) fn photo_at(&self, p: Point<Pixels>) -> Option<media::Asset> {
        self.regions
            .borrow()
            .iter()
            .rev()
            .find_map(|r| match &r.action {
                Some(Follow::Enlarge(a)) if r.bounds.contains(&p) && a.photo.is_some() => {
                    Some(a.clone())
                }
                _ => None,
            })
    }
    pub fn viewing(&self) -> bool {
        self.viewer.is_some()
    }
    pub fn changed(&mut self, r: Range<usize>, len: usize) {
        // 只迁移整个在编辑范围外的键。修订变化使旧命中、未提交工具和光栅查看器失效。
        let local = std::mem::take(&mut self.local)
            .into_iter()
            .filter_map(|(n, v)| {
                if n < r.start {
                    Some((n, v))
                } else if n >= r.end {
                    Some((n - r.len() + len, v))
                } else {
                    None
                }
            })
            .collect();
        *self = Self {
            local,
            show_syntax: self.show_syntax,
            ..Default::default()
        };
    }
    pub fn reset_transient(&mut self) {
        self.menu = None;
        self.viewer = None;
        self.cancel_image();
        self.tools = None;
        self.indicator = None;
        self.restore = None;
        self.pressed = None;
        self.vertical_gesture = None;
        self.motions.clear();
        self.focused = None;
        self.target = None;
        self.regions.borrow_mut().clear();
    }
    fn open_to(&mut self, b: &Block, n: usize) {
        if n < b.source_range.start || n > b.source_range.end {
            return;
        }
        let blocks = match &b.kind {
            BlockKind::BlockQuote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                self.local.entry(b.source_range.start).or_default().open = Some(true);
                blocks
            }
            BlockKind::Footnote { blocks, .. } | BlockKind::HtmlGroup { blocks } => blocks,
            BlockKind::List { items, .. } => {
                for item in items {
                    for child in &item.blocks {
                        self.open_to(child, n);
                    }
                }
                return;
            }
            _ => return,
        };
        for child in blocks {
            self.open_to(child, n);
        }
    }
    pub(super) fn back(&self, def: usize) -> usize {
        self.returns.get(&def).copied().unwrap_or(0)
    }
    pub(super) fn local(&self, n: usize) -> Local {
        self.local.get(&n).copied().unwrap_or_default()
    }
    /// 图内优先于全局字号；使用未裁剪的画布中心，半屏可见时缩放也不漂移。
    pub fn zoom_diagram(&mut self, p: Point<Pixels>, control: bool, power: f32) -> bool {
        let regions = self.regions.borrow();
        let hit = regions.iter().rev().find_map(|r| {
            if let Some(Follow::Canvas(center)) = &r.action
                && r.bounds.contains(&p)
                && (control || self.focused == Some(r.raw.start))
            {
                Some((r.raw.start, *center))
            } else {
                None
            }
        });
        let Some((at, center)) = hit else {
            return false;
        };
        self.local
            .entry(at)
            .or_default()
            .diagram
            .scale(power.clamp(-0.6, 0.6).exp(), p - center);
        true
    }
    #[cfg(test)]
    fn wheel(&mut self, p: Point<Pixels>, delta: Point<Pixels>, shift: bool, now: Instant) -> bool {
        self.scroll(
            p,
            gpui::ScrollDelta::Pixels(delta),
            gpui::TouchPhase::Moved,
            shift,
            now,
        )
    }
    pub fn scroll(
        &mut self,
        p: Point<Pixels>,
        delta: gpui::ScrollDelta,
        phase: gpui::TouchPhase,
        shift: bool,
        now: Instant,
    ) -> bool {
        const EDGE_PAUSE: Duration = Duration::from_millis(240);
        let regions = self.regions.borrow();
        let Some(hit) = regions
            .iter()
            .rev()
            .find(|r| r.action.is_none() && r.limit != (0., 0.) && r.bounds.contains(&p))
        else {
            self.vertical_gesture = None;
            return false;
        };
        let at = hit.raw.start;
        let (x, y) = hit.limit;
        // 同一次惯性滚动中可能夹着零位移或纯横向事件，它们不延长也不打断保护。
        self.vertical_gesture = self.vertical_gesture.filter(|(block, last)| {
            *block == at && y > 0. && now.saturating_duration_since(*last) < EDGE_PAUSE
        });
        if matches!(
            phase,
            gpui::TouchPhase::Cancelled | gpui::TouchPhase::Started
        ) {
            self.motions.remove(&at);
            self.vertical_gesture = None;
            if phase == gpui::TouchPhase::Cancelled {
                return true;
            }
        }
        let (dx, dy, lines) = match delta {
            gpui::ScrollDelta::Pixels(d) => (f32::from(d.x), f32::from(d.y), false),
            gpui::ScrollDelta::Lines(d) => (d.x, d.y, true),
        };
        let m = self.motions.entry(at).or_default();
        m.pan = None;
        let item = self.local.entry(at).or_default();
        if x > 0. && (shift || dx != 0. && dx.abs() >= dy.abs()) {
            let delta = if shift && dy.abs() > dx.abs() { dy } else { dx };
            m.x.push(
                &mut item.x,
                delta,
                lines,
                dx != 0.,
                x,
                f32::from(hit.bounds.size.width),
                now,
            );
            return true;
        }
        if !shift && y > 0. && dy != 0. {
            let moved = m.y.push(
                &mut item.y,
                dy,
                lines,
                false,
                y,
                f32::from(hit.bounds.size.height),
                now,
            );
            // 到边后只吞同一手势的尾包，停顿 240ms 后重新交还整页。
            if moved || self.vertical_gesture.is_some() {
                self.vertical_gesture = Some((at, now));
                return true;
            }
        }
        false
    }
}
impl TextSession {
    /// 同一个列表项可能包含数千行，不能拿 item_ix 当作阅读位置。
    /// 取视口上沿第一个真实可见字形，保留该视觉行被裁去的像素数。
    pub(crate) fn visible_source_byte(&self, f: &TextFile) -> (usize, Pixels) {
        let vp = self.flow.list.viewport_bounds();
        let text = self.flow.geometry.borrow();
        let line = text
            .iter()
            .filter_map(|hit| {
                let n = hit.line.wrap_boundaries.len() + 1;
                let row = ((vp.top() - hit.origin.y) / hit.height).floor().max(0.) as usize;
                if row >= n {
                    return None;
                }
                let top = hit.origin.y + hit.height * row as f32;
                if top >= vp.bottom() || hit.origin.x >= vp.right() {
                    return None;
                }
                let index = if row == 0 {
                    0
                } else {
                    let p = &hit.line.wrap_boundaries[row - 1];
                    hit.line.unwrapped_layout.runs[p.run_ix].glyphs[p.glyph_ix].index
                };
                Some((hit.source(index), top - vp.top()))
            })
            .min_by_key(|p| p.1);
        let image = self
            .reading
            .regions
            .borrow()
            .iter()
            .filter(|r| {
                matches!(r.action, Some(Follow::Enlarge(_)))
                    && r.bounds.bottom() > vp.top()
                    && r.bounds.top() < vp.bottom()
            })
            .min_by_key(|r| r.bounds.top())
            .map(|r| (r.raw.start, r.bounds.top() - vp.top()));
        line.into_iter()
            .chain(image)
            .min_by_key(|p| p.1)
            .unwrap_or_else(|| {
                (
                    self.top(f),
                    -self.flow.list.logical_scroll_top().offset_in_item,
                )
            })
    }
    pub fn follow_anchor(&mut self, slug: &str) {
        let target = self.file.borrow().preview.md.as_ref().and_then(|m| {
            m.anchors
                .get(slug)
                .or_else(|| m.anchors.get(&md::github_slug(slug)))
                .map(|b| b.raw.start)
        });
        if let Some(at) = target {
            self.jump_markdown(at);
        }
    }
    pub fn capture_image(&mut self, p: Point<Pixels>, ctrl: bool) -> bool {
        self.reading.tools = None;
        self.reading.cancel_image();
        let Some(asset) = self.reading.photo_at(p) else {
            return false;
        };
        let photo = asset.photo.as_ref().unwrap();
        let b = photo.bounds;
        let left = photo.align == md::HtmlAlign::Right;
        let corner = photo.loaded
            && b.size.width.min(b.size.height) >= px(32.)
            && (p.y - b.bottom()).abs() <= px(11.)
            && (p.x - if left { b.left() } else { b.right() }).abs() <= px(11.);
        let anchor = if p.x > b.center().x {
            asset.raw.end
        } else {
            asset.raw.start
        };
        self.flow.brake();
        self.reading.pressed = None;
        self.reading.menu = None;
        self.reading.pending = Some(PendingImage {
            asset,
            corner,
            anchor,
            link: ctrl,
            revision: self.file.borrow().buf.revision(),
            width: None,
        });
        true
    }
    pub fn drag_image(&mut self, from: Point<Pixels>, p: Point<Pixels>) -> bool {
        let Some(hit) = &mut self.reading.pending else {
            return false;
        };
        if !dragged(from, p) && hit.width.is_none() {
            return true;
        }
        if hit.corner {
            let photo = hit.asset.photo.as_ref().unwrap();
            let factor = match photo.align {
                md::HtmlAlign::Center => 2.,
                md::HtmlAlign::Right => -1.,
                md::HtmlAlign::Left => 1.,
            };
            hit.width = Some(
                (f32::from(photo.bounds.size.width) + factor * f32::from(p.x - from.x))
                    .clamp(32f32.min(photo.column), photo.column),
            );
            return true;
        }
        self.flow.move_to(hit.anchor, false);
        self.reading.pending = None;
        false
    }
    pub fn jump_markdown(&mut self, n: usize) {
        self.remember_jump();
        self.finish_inline();
        self.locate(n);
        let f = self.file.borrow();
        let i = self.item(&f, n);
        if self.mode == ViewMode::Reading
            && let Some(b) = f.preview.md.as_ref().and_then(|m| m.blocks.get(i))
        {
            self.reading.open_to(b, n);
            self.reading.target = Some(n);
            self.reading.flash = Some((n, Instant::now()));
            self.flow.list.remeasure_items(i..i + 1);
        }
        self.flow.jump = Some((i, anim::Tween::at(18.)));
    }
    pub(super) fn note(&mut self, n: usize) {
        let target = {
            let f = self.file.borrow();
            let Some(md) = self.markdown(&f) else { return };
            md.notes.entries.iter().find_map(|note| {
                let index = note.references.iter().position(|p| p.raw.start == n)?;
                Some((note.definition.raw.start, index))
            })
        };
        if let Some((dest, index)) = target {
            self.reading.returns.insert(dest, index);
            self.jump_markdown(dest);
        }
    }
    pub fn press_markdown(
        &mut self,
        e: &gpui::MouseDownEvent,
        link: Option<String>,
    ) -> Option<usize> {
        self.reading.pressed = None;
        self.reading.menu = None;
        let regions = self.reading.regions.borrow();
        let mut under = regions
            .iter()
            .rev()
            .filter(|r| r.bounds.contains(&e.position));
        self.reading.focused = under.clone().find(|r| r.limit.1 > 0.).map(|r| r.raw.start);
        let hit = under.find(|r| r.action.is_some());
        if e.click_count == 1
            && !e.modifiers.shift
            && self.flow.marked.is_none()
            && (!self.editable() || e.modifiers.control || hit.is_some())
        {
            self.reading.pressed = hit
                .and_then(|h| h.action.clone())
                .or_else(|| link.map(Follow::Link))
                .map(|action| (self.file.borrow().buf.revision(), action));
        }
        hit.map(|h| {
            if e.position.x > h.bounds.center().x {
                h.raw.end
            } else {
                h.raw.start
            }
        })
    }
    pub fn media_at(&self, p: Point<Pixels>) -> Option<usize> {
        self.reading
            .regions
            .borrow()
            .iter()
            .find(|r| r.action.is_some() && r.bounds.contains(&p))
            .map(|r| {
                if p.x > r.bounds.center().x {
                    r.raw.end
                } else {
                    r.raw.start
                }
            })
    }
}
impl WorkspaceWindow {
    pub(super) fn copied_code(&mut self, id: TabId, at: usize, cx: &mut Context<Self>) {
        let stamp = (at, Instant::now());
        if let Some(s) = tab_mut(cx, id).text_mut() {
            s.reading.copied = Some(stamp);
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1400))
                .await;
            let _ = this.update(cx, |_, cx| {
                if let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::text_mut)
                    && s.reading.copied == Some(stamp)
                {
                    s.reading.copied = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }
    pub(super) fn open_reference(
        &mut self,
        id: TabId,
        url: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = tab_mut(cx, id).text_mut() else {
            return;
        };
        let (target, fragment) = mm::resolve(s.file.borrow().path.as_deref(), url);
        match target {
            mm::Reference::Embedded(_) => return,
            mm::Reference::Anchor => {
                if let Some(slug) = fragment {
                    s.follow_anchor(&slug)
                }
            }
            mm::Reference::File(path) => {
                if fragment.is_some() {
                    self.load_anchored(
                        vec![path],
                        None,
                        tree::OpenAt::Normal,
                        Default::default(),
                        fragment,
                        w,
                        cx,
                    );
                } else {
                    self.open_files(vec![path], false, w, cx)
                }
            }
            mm::Reference::Http(_) | mm::Reference::Protocol(_) | mm::Reference::Data(_) => {
                cx.open_url(url)
            }
        }
        cx.notify();
    }
    pub fn release_markdown(
        &mut self,
        id: TabId,
        from: Point<Pixels>,
        to: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(s) = tab_mut(cx, id).text_mut() else {
            return false;
        };
        if let Some(hit) = s.reading.pending.take() {
            if s.file.borrow().buf.revision() != hit.revision {
                return true;
            }
            if let Some(width) = hit.width {
                // 只在抬起时提交一次视图宽度；不把阅读偏好写进 Markdown 或撤销栈。
                s.reading
                    .local
                    .entry(hit.asset.raw.start)
                    .or_default()
                    .image_width = Some(width);
            } else if !dragged(from, to) {
                if hit.link
                    && let Some(url) = hit.asset.photo.as_ref().and_then(|p| p.link.clone())
                {
                    self.open_reference(id, &url, w, cx);
                } else {
                    let key = hit.asset.key.clone();
                    s.reading.viewer = Some(media::Viewer::new(hit.asset));
                    mm::retry(cx, &key);
                }
            }
            cx.notify();
            return true;
        }
        let Some((rev, action)) = s.reading.pressed.take() else {
            // 预览态单击只聚焦内滚，双击、选字后输入或展开后点击仍走原位编辑。
            return s.reading.focused.is_some() && !s.editable();
        };
        if dragged(from, to) || rev != s.file.borrow().buf.revision() || s.flow.marked.is_some() {
            return false;
        }
        match action {
            Follow::Canvas(_) => return true,
            Follow::Note(n) => s.note(n),
            Follow::Enlarge(asset) => s.reading.viewer = Some(media::Viewer::new(asset)),
            Follow::Link(url) => self.open_reference(id, &url, w, cx),
        }
        w.notify_text_selection_changed(&self.focus);
        cx.notify();
        true
    }
}
impl Painter<'_> {
    /// 进入下一段马上移交标记；跨过空隙时给指针 85ms，旧计时器不能清掉新段。
    pub(super) fn indicated(&self, at: usize, body: Div) -> Div {
        if self.file().native_ebook() {
            return body;
        }
        let (id, view, t) = (self.fmt.id, self.fmt.view.clone(), self.fmt.t);
        let lit = self.reading().indicator.is_some_and(|v| v.0 == at);
        div().child(
            body.id(("md-para", at))
                .relative()
                .when(lit, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(-9.))
                            .top(px(3.))
                            .bottom(px(3.))
                            .w(px(2.))
                            .rounded_full()
                            .bg(mix(t.surface, t.accent, 0.48)),
                    )
                })
                .on_hover(move |over, _, cx| {
                    let _ = view.update(cx, |_, cx| {
                        let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::text_mut)
                        else {
                            return;
                        };
                        if *over {
                            s.reading.indicator = Some((at, Instant::now()));
                            cx.notify();
                        } else if let Some(stamp) = s.reading.indicator
                            && stamp.0 == at
                        {
                            cx.spawn(async move |this, cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(85))
                                    .await;
                                let _ = this.update(cx, |_, cx| {
                                    if let Some(s) =
                                        state(cx).sessions.get_mut(&id).and_then(TabEntry::text_mut)
                                        && s.reading.indicator == Some(stamp)
                                    {
                                        s.reading.indicator = None;
                                        cx.notify();
                                    }
                                });
                            })
                            .detach();
                        }
                    });
                }),
        )
    }
    pub(super) fn copied(&self, at: usize) -> bool {
        self.reading()
            .copied
            .is_some_and(|(n, t)| n == at && t.elapsed() < Duration::from_millis(1400))
    }
    pub(super) fn reading(&self) -> &Reading {
        &self.session.unwrap().reading
    }
    pub(super) fn file(&self) -> std::cell::Ref<'_, TextFile> {
        self.session.unwrap().file.borrow()
    }
    pub(super) fn search(&self, r: &Range<usize>) -> bool {
        self.flow
            .hits
            .get(self.flow.index)
            .is_some_and(|m| m.range.start < r.end && m.range.end > r.start)
    }
    pub(super) fn active(&self, r: &Range<usize>) -> bool {
        self.live && (r.start..=r.end).contains(&self.flow.head)
    }
    pub(super) fn lit(&self, at: usize) -> bool {
        self.reading()
            .flash
            .is_some_and(|(n, t)| n == at && t.elapsed() < Duration::from_millis(950))
    }
    /// 按本帧实际位置注册热区，不能用虚拟行号或估计高度推算坐标。
    pub(super) fn region(
        &self,
        d: Div,
        raw: Range<usize>,
        action: Option<Follow>,
        limit: (f32, f32),
    ) -> Div {
        let regions = self.reading().regions.clone();
        let id = self.fmt.id;
        let caret = self.show_caret
            && !self.live
            && (self.flow.head == raw.start || self.flow.head == raw.end)
            && matches!(&action,Some(Follow::Enlarge(a)) if !matches!(a.key.source.content,mm::Content::Diagram(_)));
        let selected = matches!(action, Some(Follow::Enlarge(_)))
            && self.flow.range().start < raw.end
            && self.flow.range().end > raw.start
            && !self.flow.range().is_empty();
        let right = self.flow.head == raw.end;
        let ink = self.fmt.t.accent;
        d.relative()
            .when(selected, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded_md()
                        .border_2()
                        .border_color(ink),
                )
            })
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |b, _, w, cx| {
                        let clip = w.content_mask().bounds;
                        let rect = b.intersect(&clip);
                        if rect.size.width > px(0.) && rect.size.height > px(0.) {
                            // 图片与公式是原子对象，不能把插入点放到 URL 或 LaTeX 内部。
                            if caret {
                                let x = if right { b.right() - px(1.5) } else { b.left() };
                                w.paint_quad(gpui::fill(
                                    Bounds::new(point(x, b.top()), size(px(1.5), b.size.height)),
                                    ink,
                                ));
                            }
                            regions.borrow_mut().push(Region {
                                bounds: rect,
                                raw: raw.clone(),
                                action: match action {
                                    Some(Follow::Canvas(_)) => Some(Follow::Canvas(b.center())),
                                    Some(Follow::Enlarge(mut a)) if a.photo.is_some() => {
                                        a.photo.as_mut().unwrap().bounds = b;
                                        let entry = tab(cx, id);
                                        let play =
                                            !entry.text().is_some_and(|s| s.reading.viewing());
                                        mm::mark(cx, entry.owner, a.key.clone(), play);
                                        Some(Follow::Enlarge(a))
                                    }
                                    other => other,
                                },
                                limit,
                            });
                        }
                        // 记录实际纵坐标以修正引用/列表内的深层目标；仅在动画结束后校正一次。
                        if let Some(s) = tab_mut(cx, id).text_mut()
                            && s.flow.jump.is_none()
                            && s.reading.target == Some(raw.start)
                        {
                            s.reading.target = None;
                            let viewport = s.flow.list.viewport_bounds();
                            if b.top() < viewport.top() || b.top() > viewport.bottom() - px(48.) {
                                s.flow.list.scroll_by(b.top() - viewport.top() - px(56.));
                                w.refresh();
                            }
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
    }
    pub(super) fn button(
        &self,
        key: &'static str,
        at: usize,
        label: impl Into<String>,
        handler: impl Fn(&mut TextSession) + 'static,
    ) -> gpui::Stateful<Div> {
        let id = self.fmt.id;
        let t = self.fmt.t;
        let view = self.fmt.view.clone();
        row()
            .id((key, at))
            .cursor_pointer()
            .flex_none()
            .justify_center()
            .px(px(7.))
            .h(px(26.))
            .rounded(px(6.))
            .text_color(t.muted)
            .text_size(ui_size(12.))
            .hover(move |d| d.bg(t.soft).text_color(t.accent))
            .active(move |d| d.bg(t.line))
            .child(label.into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                let _ = view.update(cx, |_, cx| {
                    if let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::text_mut)
                        && s.flow.marked.is_none()
                    {
                        handler(s);
                        cx.notify();
                    }
                });
            })
    }
    pub(super) fn scroll_box(&self, b: &Block, width: f32, total: f32, child: Div) -> Div {
        let limit = (total - width).max(0.);
        let offset = self.reading().local(b.source_range.start).x.min(limit);
        let t = self.fmt.t;
        let edge = |left: bool| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .w(px(15.))
                .when(left, |d| d.left_0())
                .when(!left, |d| d.right_0())
                .bg(gpui::linear_gradient(
                    if left { 90. } else { 270. },
                    gpui::linear_color_stop(
                        gpui::Rgba {
                            a: 0.85,
                            ..t.surface
                        },
                        0.,
                    ),
                    gpui::linear_color_stop(gpui::Rgba { a: 0., ..t.surface }, 1.),
                ))
        };
        let d = div()
            .relative()
            .w(px(width))
            .overflow_hidden()
            .child(child.flex_none().w(px(total)).ml(px(-offset)))
            .when(offset > 0.5, |d| d.child(edge(true)))
            .when(offset + 0.5 < limit, |d| d.child(edge(false)));
        let d = if limit > 0.5 && matches!(b.kind, BlockKind::Table { .. }) {
            col().child(d).child(self.scrollbar(
                b.source_range.start,
                gpui::Axis::Horizontal,
                width,
                limit,
                offset,
            ))
        } else {
            d
        };
        self.region(d, b.source_range.clone(), None, (limit, 0.))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragment_uses_the_target_documents_heading_index() {
        let text = "开头\n\n## 跨文件 中文标题\n\n正文\n";
        let mut file = TextFile::draft("目标.md".into()).unwrap();
        file.buf = asakoview_text::TextBuffer::new(text);
        file.preview = Preview::build(text, SyntaxLang::Markdown, false, file.buf.revision());
        let f = Rc::new(RefCell::new(file));
        let mut s = TextSession::new(f, &AppConfig::default(), false);
        s.follow_anchor("跨文件 中文标题");
        assert_eq!(s.flow.head, text.find("##").unwrap());
    }
    #[test]
    fn editing_photo_capture_preserves_ime_and_prefers_viewer() {
        let text = "正文\n\n[![图](COMP.png)](https://example.org/)";
        let mut file = TextFile::draft("test.md".into()).unwrap();
        file.buf = asakoview_text::TextBuffer::new(text);
        file.preview = Preview::build(text, SyntaxLang::Markdown, false, file.buf.revision());
        let f = Rc::new(RefCell::new(file));
        let mut s = TextSession::new(f.clone(), &AppConfig::default(), false);
        s.flow.anchor = 6;
        s.flow.head = 0;
        s.flow.marked = Some(0..6);
        s.bind_inline(&f.borrow());
        let rect = Bounds::new(point(px(10.), px(10.)), size(px(200.), px(100.)));
        let asset = media::Asset {
            key: mm::Source::new(
                mm::Content::External(mm::Reference::File("COMP.png".into()), Default::default()),
                themes()[0].face(false),
                12.,
            )
            .request(200., 1.),
            raw: 9..26,
            copy: "test".into(),
            photo: Some(media::Photo {
                bounds: rect,
                column: 500.,
                align: md::HtmlAlign::Center,
                link: Some("https://example.org/".into()),
                loaded: true,
                description: String::new(),
            }),
        };
        s.reading.regions.borrow_mut().push(Region {
            bounds: rect,
            raw: asset.raw.clone(),
            action: Some(Follow::Enlarge(asset)),
            limit: (0., 0.),
        });
        let p = rect.center();
        assert!(s.editable() && s.capture_image(p, false));
        assert!(s.drag_image(p, p + point(px(3.), px(4.))));
        assert!(!s.reading.pending.as_ref().unwrap().link);
        assert_eq!(s.flow.range(), 0..6);
        assert_eq!(s.flow.marked, Some(0..6));
        assert!(s.capture_image(p, true) && s.reading.pending.as_ref().unwrap().link);
        let handle = rect.bottom_right() - point(px(4.), px(4.));
        assert!(s.capture_image(handle, false));
        assert!(s.drag_image(handle, handle + point(px(7.), px(0.))));
        assert_eq!(s.reading.draft_width(9), Some(214.));
        assert_eq!(s.reading.local(9).image_width, None);
        assert!(s.capture_image(p, false));
        assert!(!s.drag_image(p, p + point(px(4.), px(4.))));
        assert!(s.reading.pending.is_none());
    }
    #[test]
    fn wheel_lines_chase_pixels_follow_and_reverse_brakes() {
        let mut c = Chase::default();
        let t = Instant::now();
        let mut eye = 0.;
        assert!(c.push(&mut eye, -3., true, false, 500., 200., t));
        let goal = c.goal.unwrap();
        assert_eq!(eye, 0.);
        assert!(c.tick(&mut eye, t + Duration::from_millis(50), false));
        assert!((eye - goal * 0.63212).abs() < 0.01);
        let before = eye;
        c.push(
            &mut eye,
            0.3,
            true,
            false,
            500.,
            200.,
            t + Duration::from_millis(50),
        );
        assert!(c.goal.unwrap() < before);
        c.push(&mut eye, -3.25, false, false, 500., 200., t);
        assert_eq!(eye, before + 3.25);
        assert!(!c.tick(&mut eye, t + Duration::from_secs(1), false));
    }
    #[test]
    fn note_in_details_and_exact_return() {
        let text = "---\ntitle: 展示\n---\n\n# 中文\n\n甲[^a]乙[^A]丙【^1】[^missing]\n\n<details><summary>展开</summary>正文</details>尾文\n\n[^a]: 第一段\n\n    第二段\n";
        let mut file = TextFile::draft("fixture.md".into()).unwrap();
        file.buf = asakoview_text::TextBuffer::new(text);
        file.preview = Preview::build(text, SyntaxLang::Markdown, false, file.buf.revision());
        let f = Rc::new(RefCell::new(file));
        let mut s = TextSession::new(f.clone(), &AppConfig::default(), false);
        let file = f.borrow();
        let md = file.preview.md.as_ref().unwrap();
        assert_eq!(file.preview.outline.len(), 1);
        let n = md.notes.get("a").unwrap();
        assert_eq!(n.references.len(), 2);
        let second = n.references[1].raw.start;
        s.note(second);
        assert_eq!(s.flow.head, n.definition.raw.start);
        let back = s.reading.back(n.definition.raw.start);
        assert_eq!(back, 1);
        s.jump_markdown(n.references[back].raw.start);
        assert_eq!(s.flow.head, second);
        s.jump_markdown(text.find("正文").unwrap());
        assert_eq!(
            s.reading.local(text.find("<details>").unwrap()).open,
            Some(true)
        );
        assert!(!file.buf.is_dirty());
    }
    #[test]
    fn showcase_editing_never_implies_reveal() {
        let raw = include_str!("../../../../docs/MARKDOWN_SHOWCASE.md").replace("\r\n", "\n");
        let mut file = TextFile::draft("showcase.md".into()).unwrap();
        file.buf = asakoview_text::TextBuffer::new(&raw);
        file.preview = Preview::build(&raw, SyntaxLang::Markdown, false, file.buf.revision());
        let f = Rc::new(RefCell::new(file));
        let mut s = TextSession::new(f.clone(), &AppConfig::default(), false);
        assert!(!s.reading.show_syntax);
        for needle in [
            "全面渲染测试文档",
            "建议这样测试",
            "修复同块正文",
            "单元格内联公式与符号",
            "flowchart LR",
            "折叠状态下",
        ] {
            let pos = raw
                .find(needle)
                .unwrap_or_else(|| panic!("示例中缺少：{needle}"));
            s.flow.move_to(pos, false);
            s.bind_inline(&f.borrow());
            let i = s.inline.as_ref().unwrap().index;
            assert!(s.editable() && !s.syntax_at(i));
            s.reading.show_syntax = true;
            s.reading.changed(pos..pos, 3);
            assert!(s.syntax_at(i) && !s.syntax_at(i + 1));
            s.flow.anchor = pos + needle.len();
            assert!(!s.syntax_at(i));
            s.reading.show_syntax = false;
        }
        assert!(!f.borrow().is_dirty());
    }
    #[test]
    fn task_edits_only_marker_and_remains_undoable() {
        let text = "- [ ] **甲**\n- [x] 乙";
        let mut buf = asakoview_text::TextBuffer::new(text);
        let mut doc = md::MarkdownDoc::for_editor(text);
        let task = |doc: &md::MarkdownDoc| {
            let BlockKind::List { items, .. } = &doc.blocks[0].kind else {
                panic!()
            };
            items[0].task.clone().unwrap()
        };
        let first = task(&doc);
        assert!(first.toggle(&mut buf));
        assert!(!first.toggle(&mut buf));
        let at = first.source_range.start + 1;
        doc.edit_blocks(buf.text(), at..at + 1, 1);
        assert!(task(&doc).checked);
        assert_eq!(buf.text(), "- [x] **甲**\n- [x] 乙");
        buf.undo();
        assert_eq!(buf.text(), text);
    }
    #[test]
    fn diagram_zoom_is_local_and_anchored() {
        let mut state = Reading::default();
        let p = point(px(40.), px(45.));
        let center = point(px(50.), px(100.));
        state.regions.borrow_mut().push(Region {
            bounds: Bounds::new(point(px(0.), px(0.)), size(px(100.), px(100.))),
            raw: 5..25,
            action: Some(Follow::Canvas(center)),
            limit: (0., 0.),
        });
        assert!(!state.zoom_diagram(p, false, 0.2));
        assert!(state.zoom_diagram(p, true, 0.2));
        let d = state.local(5).diagram;
        assert_eq!(d.pan, (p - center) - (p - center) * d.zoom);
        assert_eq!(state.local(26).diagram.zoom, 1.);
        state.focused = Some(5);
        for _ in 0..10 {
            assert!(state.zoom_diagram(p, false, 0.6));
        }
        assert_eq!(state.local(5).diagram.zoom, 4.);
        for _ in 0..10 {
            state.zoom_diagram(p, false, -0.6);
        }
        assert_eq!(state.local(5).diagram.zoom, 0.4);
        state.local.get_mut(&5).unwrap().diagram.reset();
        let d = state.local(5).diagram;
        assert_eq!(d.zoom, 1.);
        assert_eq!(d.pan, Point::default());
        assert!(!state.local(5).source);
    }
    fn scroll_region(limit: (f32, f32)) -> Reading {
        let state = Reading::default();
        state.regions.borrow_mut().push(Region {
            bounds: Bounds::new(point(px(0.), px(0.)), size(px(100.), px(100.))),
            raw: 5..25,
            action: None,
            limit,
        });
        state
    }
    #[test]
    fn hover_scroll_absorbs_inertia_until_a_pause_at_either_edge() {
        let mut state = scroll_region((50., 60.));
        let p = point(px(8.), px(8.));
        let start = Instant::now();
        let time = |ms| start + Duration::from_millis(ms);
        let down = point(px(0.5), px(-30.5));
        assert!(state.wheel(p, down, false, start));
        assert_eq!(state.focused, None);
        assert_eq!(state.local(5).y, 30.5);
        assert_eq!(state.local(5).x, 0.);
        for ms in [20, 80, 200, 410, 640] {
            assert!(state.wheel(p, down, false, time(ms)));
            assert_eq!(state.local(5).y, 60.);
            state.wheel(p, Point::default(), false, time(ms + 1));
        }
        assert!(!state.wheel(p, down, false, time(880)));
        let up = point(px(0.), px(100.));
        assert!(state.wheel(p, up, false, time(890)));
        assert_eq!(state.local(5).y, 0.);
        assert!(state.wheel(p, up, false, time(900)));
        assert!(!state.wheel(point(px(101.), px(8.)), up, false, time(901)));
        assert!(!state.wheel(p, up, false, time(902)));
    }
    #[test]
    fn short_and_expanded_blocks_pass_vertical_wheels_but_keep_horizontal_edges() {
        let p = point(px(8.), px(8.));
        let now = Instant::now();
        let down = point(px(0.), px(-60.));
        assert!(!scroll_region((0., 0.)).wheel(p, down, false, now));
        for height in [0., 100.] {
            let mut state = scroll_region((50., height));
            if height == 0. {
                assert!(!state.wheel(p, down, false, now));
            }
            for _ in 0..2 {
                assert!(state.wheel(p, down, true, now));
                assert_eq!(state.local(5).x, 50.);
                assert!(state.wheel(p, point(px(-1.), px(0.)), false, now));
                assert_eq!(state.local(5).y, 0.);
            }
            assert!(state.wheel(p, point(px(12.5), px(-1.)), false, now));
            assert_eq!(state.local(5).x, 37.5);
            assert_eq!(state.local(5).y, 0.);
        }
    }
}
