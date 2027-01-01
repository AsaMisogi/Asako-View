//! 每栏独立管理标签顺序及当前页，文档仍由窗口统一持有；调整宽度只改相邻两栏，不复制正文、历史、动画或缓存。
use super::*;
type Cx<'a> = Context<'a, WorkspaceWindow>;
pub(crate) const GAP: f32 = 6.;
/// 每帧只从活动栏采样一次。横向按内容宽度、纵向按可滚动进度传递增量，
/// 保留手动对齐时的起点；跟随者不发事件，避免两栏互相追赶。
#[derive(Clone, Copy)]
struct Position {
    x: f64,
    y: f64,
    zoom: f64,
    // 翻页模式同时记录页码和总页数，给连续滚动的另一侧换算比例。
    page: Option<(usize, usize)>,
    picture: bool,
    // 另一个窗口也可能触发投影。模式变化或视口重排时重新取基线，不把锚点迁移当作拖动。
    mode: Option<config::PictureZoomMode>,
    viewport: (f64, f64),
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
                mode: None,
                viewport: (0., 0.),
            });
        }
        if let Some(f) = e.flow() {
            return Some(Self {
                x: f.x as f64 / f.metrics.0.max(1.) as f64,
                y: flow_rail::linked_position(f),
                zoom: 1.,
                page: None,
                picture: false,
                mode: f.zoom_mode,
                viewport: (
                    f.metrics.0.into(),
                    f32::from(f.list.viewport_bounds().size.height).into(),
                ),
            });
        }
        Some(Self::pdf(e.pdf()?))
    }
    fn pdf(s: &DocumentSession) -> Self {
        let v = s.displayed();
        let b = s.extent(v.zoom());
        let (min, span) = motion::limits(b.height, s.dimensions.1);
        Self {
            x: (v.scroll_x - b.x) / b.width.max(1.),
            y: (v.scroll_y - b.y - min) / span.max(1.),
            zoom: v.zoom(),
            page: s.paged.map(|i| (i, s.meta.pages.len())),
            picture: false,
            mode: s.page_mode(),
            viewport: (s.dimensions.0, s.dimensions.1),
        }
    }
}

/// 用增量而非强制对齐绝对位置，允许两份文档从不同章节开始对照。
struct Movement {
    dx: f64,
    dy: f64,
    pages: isize,
    page_fraction: f64,
    // 连续文档驱动逐页 PDF 时，对两端位置分别取整，不能把每帧小位移都舍为零。
    progress: Option<(f64, f64)>,
    scale: f64,
}
impl Movement {
    fn between(last: Position, pos: Position) -> Option<Self> {
        if last.picture != pos.picture
            || last.page.is_some() != pos.page.is_some()
            || last.mode != pos.mode
            || last.viewport != pos.viewport
        {
            return None;
        }
        let pages = pos
            .page
            .zip(last.page)
            .map_or(0, |((a, _), (b, _))| a as isize - b as isize);
        // 翻页后页内纵坐标会从底部回到顶部，不能把这个跳变解释成反向滚动。
        let dx = pos.x - last.x;
        let dy = if pages == 0 { pos.y - last.y } else { 0. };
        let scale = if pos.picture {
            pos.zoom / last.zoom
        } else {
            1.
        };
        (dx.abs() + dy.abs() >= 1e-9 || (scale - 1.).abs() >= 1e-9 || pages != 0).then_some(Self {
            dx,
            dy,
            pages,
            page_fraction: pos.page.map_or(0., |(_, n)| {
                pages as f64 / n.saturating_sub(1).max(1) as f64
            }),
            progress: (pos.page.is_none() && !pos.picture).then_some((last.y, pos.y)),
            scale,
        })
    }
    fn follow_pdf(&self, s: &mut DocumentSession) {
        s.freeze();
        let mut pages = self.pages;
        let mut dy = self.dy;
        if let Some((start, end)) = self.progress
            && s.paged.is_some()
        {
            let count = s.meta.pages.len().saturating_sub(1) as f64;
            pages = (end * count).round() as isize - (start * count).round() as isize;
            dy = 0.;
        }
        if pages != 0 {
            s.jump(s.current().saturating_add_signed(pages));
        }
        if self.dx != 0. || dy != 0. {
            let b = s.extent(s.view.zoom());
            let (_, span) = motion::limits(b.height, s.dimensions.1);
            s.pixels((self.dx * b.width, dy * span));
        }
        s.advance();
    }
    fn follow_flow(&self, f: &mut text_editor::Flow) {
        if self.dy != 0. || self.pages != 0 {
            flow_rail::linked_move(f, self.dy + self.page_fraction);
        }
        if self.dx != 0. {
            f.pan_x(px(self.dx as f32 * f.metrics.0));
        }
    }
}
/// 标签只能属于一栏；最后一个标签离开时整栏一同移除，永不渲染空栏。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pane {
    pub tabs: Vec<TabId>,
    pub active: TabId,
}
impl Pane {
    fn single(id: TabId) -> Self {
        Self {
            tabs: vec![id],
            active: id,
        }
    }
}

pub struct Split {
    pub panes: Vec<Pane>,
    pub(crate) huds: HashMap<TabId, overlays::HudState>,
    // 只给实际可见的栏保留宽度过渡；随公共 Frame 采样，无额外计时器。
    rails: HashMap<TabId, (chrome_layout::RailKind, anim::Tween)>,
    pub active: usize,
    weights: Vec<f32>,
    pub stacked: bool,
    pub linked: bool,
    anchor: Option<(TabId, Position)>,
    // 栏外框用窗口逻辑坐标；标签条从外框内部扣除，不改隔条分配的权重。
    pub rects: Vec<Bounds<Pixels>>,
    pub bar: f32,
}
impl Split {
    /// 只在拆分事务内短暂存在一个栏，初始顺序取自窗口而非最近访问历史。
    pub(crate) fn from_nav(nav: &Navigation) -> Self {
        Self {
            huds: HashMap::new(),
            rails: HashMap::new(),
            panes: vec![Pane {
                tabs: nav.tabs.clone(),
                active: nav.active.unwrap_or(nav.tabs[0]),
            }],
            active: 0,
            weights: vec![1.],
            stacked: false,
            linked: false,
            anchor: None,
            rects: vec![],
            bar: 0.,
        }
    }
    pub fn visible_ids(&self) -> impl Iterator<Item = TabId> + '_ {
        self.panes.iter().map(|p| p.active)
    }
    pub fn pane_of(&self, id: TabId) -> Option<usize> {
        self.panes.iter().position(|p| p.tabs.contains(&id))
    }
    pub fn active_id(&self) -> TabId {
        self.panes[self.active].active
    }
    /// 返回被遮住的旧页；只换焦点时不暂停另一栏，也不回收它的缓存。
    pub fn select(&mut self, id: TabId) -> Option<TabId> {
        let i = self.pane_of(id).expect("标签必须先加入分栏");
        if self.active_id() != id {
            self.reset_sync();
        }
        self.active = i;
        let old = std::mem::replace(&mut self.panes[i].active, id);
        (old != id).then_some(old)
    }
    /// 新开与树内原位替换共用入口，后台加载不能抢焦点。
    pub fn attach(&mut self, id: TabId, old: Option<TabId>) {
        if let Some(old) = old {
            let i = self.pane_of(old).unwrap();
            let p = &mut self.panes[i];
            let j = p.tabs.iter().position(|&t| t == old).unwrap();
            p.tabs[j] = id;
            if p.active == old {
                p.active = id;
                self.reset_sync();
            }
        } else {
            self.panes[self.active].tabs.push(id);
        }
    }
    /// 优先右邻，再退回左邻。删除焦点前面的整栏时仅平移下标。
    pub fn remove(&mut self, id: TabId) {
        let i = self.pane_of(id).unwrap();
        let p = &mut self.panes[i];
        let j = p.tabs.iter().position(|&t| t == id).unwrap();
        p.tabs.remove(j);
        if p.tabs.is_empty() {
            self.panes.remove(i);
            self.weights.remove(i);
            self.rects.clear();
            if self.active > i || self.active == self.panes.len() {
                self.active -= 1;
            }
        } else if p.active == id {
            p.active = p.tabs[j.min(p.tabs.len() - 1)];
        }
        self.reset_sync();
    }
    /// 落点是移除前的缝隙。移动独占栏时复用原权重，拆出新栏时按平均宽度加入。
    pub(crate) fn insert_column(&mut self, id: TabId, mut slot: usize, stacked: bool) {
        let i = self.pane_of(id).unwrap();
        let weight = if self.panes[i].tabs.len() == 1 {
            slot -= usize::from(i < slot);
            self.weights[i]
        } else {
            self.weights.iter().sum::<f32>() / self.weights.len() as f32
        };
        self.remove(id);
        self.active = slot.min(self.panes.len());
        self.panes.insert(self.active, Pane::single(id));
        self.weights.insert(self.active, weight);
        self.stacked = stacked;
        self.rects.clear();
    }
    /// 转移前记住目标栏的身份；源栏消失后，目标下标可能左移一位。
    pub fn move_tab(&mut self, id: TabId, target: usize, mut at: usize) {
        let from = self.pane_of(id).unwrap();
        if from == target {
            let tabs = &mut self.panes[from].tabs;
            let i = tabs.iter().position(|&t| t == id).unwrap();
            tabs.remove(i);
            at -= usize::from(i < at);
            tabs.insert(at.min(tabs.len()), id);
        } else {
            let peer = self.panes[target].active;
            self.remove(id);
            let i = self.pane_of(peer).unwrap();
            let tabs = &mut self.panes[i].tabs;
            tabs.insert(at.min(tabs.len()), id);
        }
    }
    pub fn toggle(&mut self, stack: bool) {
        if stack {
            self.stacked = !self.stacked;
        } else {
            self.linked = !self.linked;
        }
        self.reset_sync();
    }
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
        if id != active {
            return;
        }
        // 离散模式已由各标签按自己的画布尺寸计算。若再转发倍率差，
        // 另一栏会缩放两次并错误进入自由模式；仅手动缩放/平移需要增量联动。
        if pos.picture && tab(cx, active).picture().is_some_and(|p| !p.free_camera()) {
            return;
        }
        let Some(delta) = Movement::between(last, pos) else {
            return;
        };
        for other in self.visible_ids() {
            if other == active {
                continue;
            }
            let e = tab_mut(cx, other);
            if let Some(p) = e.picture_mut() {
                p.linked_move(delta.dx, delta.dy, delta.scale);
            } else if let Some(f) = e.flow_mut() {
                delta.follow_flow(f);
            } else if let Some(s) = e.pdf_mut() {
                delta.follow_pdf(s);
            }
        }
        // 列表的最终高度在绘制时才可知，最后一帧也要有机会同步修正。
        w.request_animation_frame();
    }
    #[cfg(test)]
    pub fn layout(&mut self, host: chrome_layout::Rect, bar: f32, aspects: Option<&[f32]>) {
        self.layout_at(host, bar, aspects, f32::from(aspects.is_none()));
    }
    fn layout_at(
        &mut self,
        host: chrome_layout::Rect,
        bar: f32,
        aspects: Option<&[f32]>,
        open: f32,
    ) {
        // 隔条拖动、轴向切换和窗口缩放产生的是重排，不是用户在滚动。
        let previous = self.rects.get(self.active).copied();
        let old_bar = self.bar;
        self.bar = bar;
        Self::rectangles(
            host,
            self.stacked,
            aspects.unwrap_or(&self.weights),
            open,
            aspects.is_some(),
            &mut self.rects,
        );
        if previous != self.rects.get(self.active).copied() || old_bar != bar {
            self.reset_sync();
        }
    }
    pub(crate) fn sample_rails(&mut self, frame: &mut anim::Frame, cx: &App) {
        self.rails
            .retain(|id, _| self.panes.iter().any(|p| p.active == *id));
        for (pane, rect) in self.panes.iter().zip(&self.rects) {
            let id = pane.active;
            let Some(kind) = chrome_layout::RailKind::of(tab(cx, id)) else {
                self.rails.remove(&id);
                continue;
            };
            let target = f32::from(kind.fits(rect.size.width.into()));
            let track = self
                .rails
                .entry(id)
                .or_insert_with(|| (kind, anim::Tween::at(target)));
            if track.0 != kind {
                *track = (kind, anim::Tween::at(target));
            }
            track.1.to(target, 140, frame);
        }
    }
    pub(crate) fn rail_fraction(
        &self,
        id: TabId,
        kind: chrome_layout::RailKind,
        outer: f32,
    ) -> f32 {
        self.rails
            .get(&id)
            .filter(|t| t.0 == kind)
            .map_or_else(|| f32::from(kind.fits(outer)), |t| t.1.value())
    }
    /// F10 反求外框时同样先按权重分栏。并排轨宽求和，叠放轨宽取最大值。
    pub(crate) fn rail_inset(&self, host: chrome_layout::Rect, mini: bool, cx: &App) -> f32 {
        let mut rects = Vec::new();
        Self::rectangles(host, self.stacked, &self.weights, 1., false, &mut rects);
        self.visible_ids()
            .zip(rects)
            .filter_map(|(id, b)| {
                chrome_layout::RailKind::of(tab(cx, id))
                    .map(|kind| kind.width(b.size.width.into(), f32::from(mini)))
            })
            .fold(0., |a, b| if self.stacked { a.max(b) } else { a + b })
    }
    // 拖放预览与最终落点共用权重分配、间隔、最小宽和舍入；正式排版复用已有容量。
    fn rectangles(
        host: chrome_layout::Rect,
        stacked: bool,
        weights: &[f32],
        open: f32,
        animating: bool,
        rects: &mut Vec<Bounds<Pixels>>,
    ) {
        let width = if stacked { host.h } else { host.w };
        let gap = GAP * open;
        let n = weights.len();
        let mut space = (width - gap * (n - 1) as f32).max(1.);
        let min = (if stacked { 120f32 } else { 240f32 }).min(space / n as f32) * open;
        let mut total = weights.iter().sum::<f32>().max(1e-6);
        rects.clear();
        let mut left = 0.;
        for (i, &weight) in weights.iter().enumerate() {
            let after = (n - i - 1) as f32;
            let w = if after == 0. {
                space.max(0.)
            } else {
                let share = space * weight / total.max(1e-6);
                let ideal = if animating { share } else { share.round() };
                ideal.clamp(min, (space - min * after).max(min))
            };
            let rect = if stacked {
                chrome_layout::Rect {
                    y: host.y + left,
                    h: w,
                    ..host
                }
            } else {
                chrome_layout::Rect {
                    x: host.x + left,
                    w,
                    ..host
                }
            };
            rects.push(rect.bounds());
            left += w + gap;
            space -= w;
            total -= weight;
        }
    }
    fn axis(&self, i: usize) -> (f32, f32) {
        let b = self.rects[i];
        if self.stacked {
            (b.top().into(), b.size.height.into())
        } else {
            (b.left().into(), b.size.width.into())
        }
    }
    /// PDF、文本和图片共用这一个正文框，绘制、选字、墨迹、缩放不可分别补偏移。
    pub fn content(&self, i: usize) -> Bounds<Pixels> {
        let mut b = self.rects[i];
        b.origin.y += px(self.bar);
        b.size.height = (b.size.height - px(self.bar)).max(px(1.));
        b
    }
    pub(crate) fn viewport(&self, id: TabId) -> Option<Bounds<Pixels>> {
        let i = self.pane_of(id)?;
        self.rects.get(i).map(|_| self.content(i))
    }
    pub fn resize_at(&mut self, i: usize, pos: Point<Pixels>) {
        if i + 1 >= self.rects.len() {
            return;
        }
        let x = f32::from(if self.stacked { pos.y } else { pos.x });
        let (left, w) = self.axis(i);
        let sum = w + self.axis(i + 1).1;
        let min = (if self.stacked { 120f32 } else { 240f32 }).min(sum * 0.5);
        let a = (x - left - GAP * 0.5).clamp(min, (sum - min).max(min));
        for j in 0..self.weights.len() {
            self.weights[j] = self.axis(j).1;
        }
        self.weights[i] = a;
        self.weights[i + 1] = sum - a;
        self.reset_sync();
    }
}

impl WorkspaceWindow {
    /// 关闭左侧/右侧/其他标签和 Ctrl+Tab 均以目标栏为界。
    pub fn tabs_for(&self, id: TabId) -> &[TabId] {
        self.split
            .as_ref()
            .and_then(|s| s.pane_of(id).map(|i| &s.panes[i].tabs))
            .unwrap_or(&self.nav.tabs)
    }
    // 分栏已在 pane_host 内按像素切好；单栏内容则已避开抽屉、轨道和查找结果。
    pub fn content_width(&self, id: TabId, w: &Window, cx: &App) -> f32 {
        if self.split.is_some() || self.chrome.title.w == 0. {
            (self.pane_width(id, w) - self.pane_rail(id, w, cx).width).max(1.)
        } else {
            self.chrome.content.w.max(1.)
        }
    }
    pub fn pane_width(&self, id: TabId, w: &Window) -> f32 {
        self.split
            .as_ref()
            .and_then(|s| s.viewport(id))
            .map_or_else(
                || {
                    if self.chrome.title.w == 0. {
                        w.viewport_size().width.into()
                    } else {
                        self.chrome.pane_host.w
                    }
                },
                |b| b.size.width.into(),
            )
    }
    pub fn pane_left(&self, id: TabId) -> f32 {
        self.split
            .as_ref()
            .and_then(|s| s.viewport(id))
            .map_or(self.chrome.pane_host.x, |b| b.left().into())
    }
    pub fn pane_top(&self, id: TabId, cx: &App) -> f32 {
        self.split
            .as_ref()
            .and_then(|s| s.viewport(id))
            .map_or_else(|| self.header(cx), |b| b.top().into())
    }
    pub fn active_top(&self, cx: &App) -> f32 {
        self.nav
            .reading()
            .map_or(self.header(cx), |id| self.pane_top(id, cx))
    }
    pub fn pane_height(&self, id: TabId, w: &Window, cx: &App) -> f32 {
        self.split
            .as_ref()
            .and_then(|s| s.viewport(id))
            .map_or_else(
                || (f32::from(w.viewport_size().height) - self.header(cx)).max(1.),
                |b| b.size.height.into(),
            )
    }
    /// 单栏直接消费已裁过的 ReaderViewport；各分栏只在本栏内扣除一次，
    /// 不依赖焦点，也不改变 pane_height（外层仍需按整个格子排版）。
    pub(crate) fn format_inset(&self, id: TabId, w: &Window, cx: &App) -> f32 {
        let Some(s) = tab(cx, id).text() else {
            return 0.;
        };
        if self.split.is_none() {
            return self.chrome.reader.top;
        }
        let height = self.pane_height(id, w, cx);
        if self.app_fullscreen()
            || self.frame.tiny
            || height < 96.
            || self.content_width(id, w, cx) < 116.
        {
            return 0.;
        }
        s.format_span(
            self.preferences(cx).ui_font_scale,
            self.ui.bars_open.value(),
            false,
        )
        .min((height - 1.).max(0.))
            * self.frame.open()
    }
    pub(crate) fn flow_height(&self, id: TabId, w: &Window, cx: &App) -> f32 {
        if !tab(cx, id)
            .text()
            .is_some_and(|s| s.file.borrow().writing_markdown())
        {
            return self.pane_height(id, w, cx);
        }
        if self.split.is_none() && self.chrome.title.w > 0. {
            self.chrome.reader.actual.h
        } else {
            (self.pane_height(id, w, cx) - self.format_inset(id, w, cx)).max(1.)
        }
    }
    pub fn active_left(&self) -> f32 {
        self.nav.reading().map_or(0., |id| self.pane_left(id))
    }
    /// 先解出本帧外框，再切标签和内容。贴图模式没有标签、隔条，按内容比例分配。
    pub fn arrange_panes(&mut self, cx: &App) {
        let Some(s) = &self.split else { return };
        let open = self.frame.open();
        let ratios = (open < 1.).then(|| {
            let mut ratios = s
                .visible_ids()
                .map(|id| {
                    let r = self.content_ratio(id, cx) as f32;
                    if s.stacked { r.recip() } else { r }
                })
                .collect::<Vec<_>>();
            // 贴图的自然宽高比与用户调好的分栏权重不在同一量纲，先归一再插值。
            let total = ratios.iter().sum::<f32>();
            let normal = s.weights.iter().sum::<f32>();
            for (r, &weight) in ratios.iter_mut().zip(&s.weights) {
                *r = *r / total * (1. - open) + weight / normal * open;
            }
            ratios
        });
        let bar = self.chrome.split_head;
        self.split
            .as_mut()
            .unwrap()
            .layout_at(self.chrome.pane_host, bar, ratios.as_deref(), open);
    }
    pub fn leave_split(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(split) = self.split.take() {
            for id in split.visible_ids() {
                if Some(id) != self.nav.active {
                    AppState::retire(id, false, Some(w), cx);
                }
            }
            self.nav.merge_panes(split);
            self.tab_ui.panes.clear();
            self.reveal = true;
        }
    }
    /// 空栏被回收后，最后一栏的局部顺序就是新的窗口顺序。
    pub fn collapse_single(&mut self) {
        if self.nav.merge_single(&mut self.split) {
            self.tab_ui.panes.clear();
            self.reveal = true;
        }
    }
    pub fn can_pair(&self, id: TabId, cx: &App) -> bool {
        self.nav.tabs.contains(&id) && tab(cx, id).picture().is_none_or(|p| !p.editor.active())
    }
    pub fn pair(&mut self, other: Option<TabId>, w: &mut Window, cx: &mut Cx) {
        if self.split.is_some() {
            self.leave_split(w, cx);
        } else if let Some(id) = other.or(self.nav.active) {
            // 显式指定其他标签做对照时，保持原文档焦点；默认把当前文档送到右边。
            let focus = self.nav.active.unwrap_or(id);
            self.insert_column(id, 1, false, w, cx);
            if focus != id {
                self.activate(focus, w, cx);
            }
        }
    }
    /// 结构操作可能同时露出后台文档。只恢复这些会话，不依次抢焦点或重置工具栏。
    pub fn prepare_panes(&mut self, w: &Window, cx: &mut Cx) {
        self.arrange_panes(cx);
        if let Some(s) = &self.split {
            // 分栏接管后撤销单栏的唤醒定时器，避免它到期时清掉同一标签的新反馈。
            self.hud_state = Default::default();
            for id in s.visible_ids() {
                picture::resume(id, cx);
                self.prepare_visible(id, w, cx);
            }
        }
    }
    pub fn move_to_pane(
        &mut self,
        id: TabId,
        target: usize,
        at: usize,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(s) = &mut self.split else { return };
        s.move_tab(id, target, at);
        self.activate(id, w, cx);
        self.collapse_single();
        self.prepare_panes(w, cx);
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
            || tab(cx, id).picture().is_some_and(|p| p.editor.active())
            || self.nav.active.is_none()
        {
            return None;
        }
        // 横向标签条优先命中停靠，不把条内拖动当成新增栏。
        if self.split.as_ref().is_some_and(|s| {
            s.rects
                .iter()
                .any(|r| r.contains(&p) && p.y < r.top() + px(s.bar))
        }) {
            return None;
        }
        if self.split.is_none() && self.drop_stacked(p) {
            return Some(usize::from(
                f32::from(p.y) > f32::from(host.top()) + self.chrome.pane_host.h * 0.5,
            ));
        }
        let x = if self.split.as_ref().is_some_and(|s| s.stacked) {
            f32::from(p.y)
        } else {
            f32::from(p.x)
        };
        for i in 0..self.split.as_ref().map_or(1, |s| s.rects.len()) {
            let (left, span) = self
                .split
                .as_ref()
                .map_or((self.chrome.pane_host.x, self.chrome.pane_host.w), |s| {
                    s.axis(i)
                });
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
        if !self.can_pair(id, cx) {
            return;
        }
        if self.nav.tabs.len() == 1 {
            // 真正的主页标签可原位打开文档；不要复制当前文件或创建虚假的第二个会话。
            self.append_home(cx);
        }
        let s = self.split.get_or_insert_with(|| Split::from_nav(&self.nav));
        s.insert_column(id, slot, stacked);
        self.prepare_panes(w, cx);
        self.activate(id, w, cx);
    }
    pub fn drop_preview(&self, w: &Window, cx: &App) -> Option<Div> {
        let d = app(cx)
            .tab_dock
            .filter(|d| d.target_window == w.window_handle().window_id())?;
        let slot = d.column?;
        let from = self
            .split
            .as_ref()
            .and_then(|s| s.panes.iter().position(|p| p.tabs.as_slice() == [d.tab_id]));
        let slot = slot - usize::from(from.is_some_and(|i| i < slot));
        let mut weights = self
            .split
            .as_ref()
            .map_or_else(|| vec![1.], |s| s.weights.clone());
        let added = from.map_or_else(
            || weights.iter().sum::<f32>() / weights.len() as f32,
            |i| weights[i],
        );
        if let Some(i) = from {
            weights.remove(i);
        }
        let slot = slot.min(weights.len());
        weights.insert(slot, added);
        let mut rects = Vec::new();
        Split::rectangles(
            self.chrome.pane_host,
            d.stacked,
            &weights,
            1.,
            false,
            &mut rects,
        );
        let b = rects[slot];
        let t = colors(cx, self.preferences(cx));
        Some(
            row()
                .absolute()
                .top(b.top() + px(5.))
                .left(b.left() + px(5.))
                .h((b.size.height - px(10.)).max(px(1.)))
                .w((b.size.width - px(10.)).max(px(1.)))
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
    pub fn split_body(
        &mut self,
        w: &mut Window,
        cx: &mut Cx,
        frame: &mut anim::Frame,
        mut main_view: Option<Div>,
    ) -> (Div, Option<Div>) {
        let t = theme(cx);
        let split = self.split.as_mut().unwrap();
        let ids = split.visible_ids().collect::<Vec<_>>();
        split.huds.retain(|id, _| ids.contains(id));
        for &id in &ids {
            split.huds.entry(id).or_default();
        }
        let stacked = split.stacked;
        let bar = split.bar;
        let active = split.active_id();
        debug_assert_eq!(self.nav.active, Some(active));
        let linking = split.linked && !self.frame.bare;
        if linking && split.anchor.is_some() {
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
            let mut floating = None;
            let content = if tab(cx, id).is_surface() {
                if id == active && main_view.is_some() {
                    main_view.take().unwrap()
                } else if tab(cx, id).tree.is_some() {
                    self.folder_body(id, w, cx)
                } else {
                    self.pane_home(id, cx)
                }
            } else if tab(cx, id).picture().is_some() {
                let picture = self.picture_body(id, w, cx, frame);
                let p = tab(cx, id).picture().unwrap();
                if (self.app_fullscreen() || !prefs(cx).pictures.classic_bar) && !p.editor.active()
                {
                    if !p.slides.playing {
                        self.track_hud_page(id, p.index, cx);
                    }
                    let alpha = self.hud_opacity(id, frame, cx);
                    if alpha > 0. {
                        floating = Some(
                            self.floating_picture_hud(id, width, cx)
                                .opacity(alpha)
                                .bottom(px(10. + 10. * alpha)),
                        );
                    }
                }
                picture
            } else if tab(cx, id).flow().is_some() {
                let body = self.flow_body(id, w, cx, frame);
                floating = self.floating_book_hud(id, w, frame, cx);
                body
            } else {
                let rail = self.pane_rail(id, w, cx);
                let net = self.content_width(id, w, cx);
                let v = self.paper_frame(
                    id,
                    (
                        net as f64,
                        (height - self.deck_height(id, cx)).max(1.) as f64,
                        w.scale_factor() as f64,
                    ),
                    frame.now,
                    cx,
                );
                if doc(cx, id).motion.is_some() {
                    w.request_animation_frame();
                }
                let s = doc(cx, id);
                let page = s.layout.spread_range(s.current_at(&v)).start;
                self.track_hud_page(id, page, cx);
                let alpha = self.hud_opacity(id, frame, cx);
                if alpha > 0. && Cmd::ViewMenu.supported(tab(cx, id).capabilities()) {
                    floating = Some(
                        self.hud(id, &v, w, cx)
                            .opacity(alpha)
                            .bottom(px(10. + 10. * alpha + self.deck_bottom(id, cx))),
                    );
                }
                if id == active {
                    tools = self.selection_tools(id, &v, w, cx);
                }
                row()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.deck_reader(id, &v, w, cx))
                    .children(self.rail(id, &v, rail, false, cx))
            };
            // 先注册捕获再绘制正文。首次滚轮、单击和右键就交给指针所在栏，
            // 不必先点一次；已捕获的拖选跨过分隔线时则保持原标签。
            // HUD 自带 occlude，不能依赖被它挡住的画布 hitbox。捕获按下时按分栏矩形
            // 激活目标，按钮在同一次点击的冒泡阶段才派发命令。只悬停不改变活动文档。
            let interactive = self.hud_interactive(id, cx);
            let has_overlay = floating.is_some() && interactive;
            let entity = cx.weak_entity();
            let focus = gpui::canvas(
                |b, w, _| w.insert_hitbox(b, gpui::HitboxBehavior::Normal),
                move |b, hit, w, _| {
                    let hit = hit.id;
                    let down = entity.clone();
                    w.on_mouse_event(move |e: &gpui::MouseDownEvent, phase, w, cx| {
                        if phase.capture()
                            && b.contains(&e.position)
                            && (hit.is_hovered(w) || has_overlay)
                        {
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
                .h(px(height + bar))
                .overflow_hidden()
                .when(bar > 0., |p| p.child(self.pane_bar(index, w, cx)))
                .child(
                    col()
                        .relative()
                        .w_full()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .child(focus)
                        .child(content)
                        .children(floating.map(|bar| {
                            bar.when(!interactive, |r| {
                                r.child(div().absolute().inset_0().occlude())
                            })
                        }))
                        .children(self.track_hint(id, cx)),
                )
                .when(
                    active == id && !self.app_fullscreen() && !self.frame.bare,
                    |p| {
                        p.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(px(2.))
                                .bg(t.accent),
                        )
                    },
                );
            body = body.child(pane);
            let gap = GAP * self.frame.open();
            if gap > 0. && index + 1 < ids.len() {
                body = body.child(
                    div()
                        .id(("split-resize", index))
                        .flex_none()
                        .when(stacked, |d| {
                            d.w_full().h(px(gap)).cursor(CursorStyle::ResizeUpDown)
                        })
                        .when(!stacked, |d| {
                            d.w(px(gap)).h_full().cursor(CursorStyle::ResizeLeftRight)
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
        // 重排时等图片相机和 PDF 视口完成适配再立锚，避免下一帧跟随栏被误缩放。
        if linking
            && let Some(s) = &mut self.split
            && s.anchor.is_none()
        {
            s.anchor = Position::read(active, cx).map(|p| (active, p));
        }
        // 划词浮条使用窗口坐标，由外层挂载，避免重复叠加 pane_host 的左、上偏移。
        (root.child(body), tools)
    }
    /// 空白主页只提供本栏的高频入口，不复用依赖全窗宽度和全局滚动状态的书桌。
    fn pane_home(&self, id: TabId, cx: &Cx) -> Div {
        let t = theme(cx);
        let extension = matches!(tab(cx, id).content, TabContent::Extension(_));
        let look = self.tab_look(id, cx);
        col()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(if extension {
                look.icon(32., t.muted)
            } else {
                icon("open", 32.).text_color(t.muted)
            })
            .child(
                row()
                    .id(("pane-open", id))
                    .px_3()
                    .h(px(32.))
                    .rounded_md()
                    .cursor_pointer()
                    .bg(t.soft)
                    .text_color(t.accent)
                    .hover(move |r| r.bg(t.elevated))
                    .child(if extension {
                        look.title(tab(cx, id))
                    } else {
                        tr("打开文件").to_owned()
                    })
                    .on_click(cx.listener(move |v, _, w, cx| {
                        if !extension {
                            v.act(Cmd::Open, w, cx);
                        }
                    })),
            )
    }
    pub(crate) fn focus_pane(&mut self, id: TabId, w: &mut Window, cx: &mut Cx) {
        if self.nav.active != Some(id)
            && self
                .split
                .as_ref()
                .is_some_and(|s| s.visible_ids().any(|t| t == id))
            && matches!(self.modal, Modal::None | Modal::Search)
            && self.brush.is_none()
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrome_layout::Rect;
    fn opened(ids: &[TabId]) -> (Navigation, Split) {
        let mut nav = Navigation::new(Some(ids[0]));
        nav.tabs.extend_from_slice(&ids[1..]);
        let mut s = Split::from_nav(&nav);
        s.insert_column(ids[0], 1, false);
        (nav, s)
    }
    fn host(w: f32, h: f32) -> Rect {
        // 模拟竖轨和工具栏，防止测试只在原点恰好通过。
        Rect {
            x: 44.,
            y: 78.,
            w,
            h,
        }
    }
    #[test]
    fn split_current_then_switch_left_preserves_right() {
        let (_, mut s) = opened(&[1, 2, 3, 4]);
        assert_eq!(s.panes[0].tabs, [2, 3, 4]);
        assert_eq!(s.panes[1], Pane::single(1));
        assert_eq!(s.active_id(), 1);
        assert_eq!(s.select(3), Some(2));
        assert!(s.visible_ids().eq([3, 1]));
        assert_eq!(s.active, 0);
        s.attach(5, None);
        assert_eq!(s.active_id(), 3);
        s.attach(6, Some(5));
        assert_eq!(s.panes[0].tabs, [2, 3, 4, 6]);
        s.remove(3);
        assert!(s.visible_ids().eq([4, 1]));
        s.select(6);
        s.remove(6);
        assert!(s.visible_ids().eq([4, 1]));
    }
    #[test]
    fn move_reorder_and_merge_do_not_close_or_duplicate() {
        let (mut nav, mut s) = opened(&[1, 2, 3, 4]);
        s.move_tab(2, 0, 3);
        assert_eq!(s.panes[0].tabs, [3, 4, 2]);
        s.move_tab(4, 1, 0);
        assert_eq!(s.select(4), Some(1));
        assert_eq!(s.panes[1].tabs, [4, 1]);
        // 移走后台 4 不能改变原来正在阅读的 2。
        assert!(s.visible_ids().eq([2, 4]));
        nav.merge_panes(s);
        assert_eq!(nav.tabs, [3, 2, 4, 1]);
    }
    #[test]
    fn moving_visible_tab_reveals_its_neighbour_only() {
        let (_, mut s) = opened(&[1, 2, 3, 4]);
        s.select(3);
        s.move_tab(3, 1, 1);
        assert_eq!(s.select(3), Some(1));
        assert!(s.visible_ids().eq([4, 3]));
        assert_eq!(s.panes[0].tabs, [2, 4]);
        assert_eq!(s.panes[1].tabs, [1, 3]);
    }
    #[test]
    fn moving_last_tab_to_later_pane_shifts_destination_once() {
        let (mut nav, mut s) = opened(&[1, 2, 3]);
        s.insert_column(2, 0, true);
        assert!(s.visible_ids().eq([2, 3, 1]));
        s.move_tab(2, 2, 1);
        assert_eq!(s.panes[1].tabs, [1, 2]);
        s.move_tab(3, 1, 1);
        let mut panes = Some(s);
        assert!(nav.merge_single(&mut panes));
        assert_eq!(nav.tabs, [1, 3, 2]);
    }
    #[test]
    fn rail_thresholds_are_local_across_three_columns_and_stacked_rows() {
        use chrome_layout::RailKind::*;
        let (_, mut s) = opened(&[1, 2, 3]);
        s.insert_column(2, 1, false);
        s.insert_column(3, 2, false);
        let widths = |s: &Split, k: f32| {
            [Paper, Flow, Extract]
                .into_iter()
                .enumerate()
                .map(|(i, kind)| kind.width(s.content(i).size.width.into(), k))
                .collect::<Vec<_>>()
        };
        s.layout(host(972., 750.), 32., None);
        assert_eq!(widths(&s, 1.), [86., 12., 86.]);
        s.layout(host(996., 750.), 32., None);
        assert_eq!(widths(&s, 1.), [86., 108., 86.]);
        assert_eq!(widths(&s, 0.), [12.; 3]);
        s.active = 1;
        s.layout(host(927., 750.), 32., None);
        assert_eq!(widths(&s, 1.), [12.; 3]);
        s.stacked = true;
        s.layout(host(600., 750.), 32., None);
        assert_eq!(widths(&s, 1.), [86., 108., 86.]);
        assert_eq!(widths(&s, 0.5), [49., 60., 49.]);
    }
    #[test]
    fn narrow_split_does_not_forget_ratio() {
        let (_, mut s) = opened(&[12, 5]);
        s.weights = vec![7., 3.];
        s.layout(host(666., 700.), 32., None);
        assert_eq!(s.axis(1), (470., 240.));
        s.layout(host(1006., 700.), 32., None);
        assert_eq!(s.axis(1), (750., 300.));
    }
    #[test]
    fn three_columns_have_independent_dividers() {
        let (_, mut s) = opened(&[3, 1, 2]);
        s.insert_column(2, 1, false);
        s.layout(host(1212., 700.), 32., None);
        s.resize_at(1, point(px(953.), px(350.)));
        s.layout(host(1212., 700.), 32., None);
        assert_eq!(s.axis(0), (44., 400.));
        assert_eq!(s.axis(1), (450., 500.));
        assert_eq!(s.axis(2), (956., 300.));
        s.layout(host(1200., 700.), 0., Some(&[1., 2., 1.]));
        assert_eq!(s.axis(2), (944., 300.));
        s.remove(2);
        assert!(s.visible_ids().eq([1, 3]));
    }
    #[test]
    fn stacked_content_subtracts_each_strip_once_and_keeps_link() {
        let (_, mut s) = opened(&[1, 2, 3]);
        let original = s.panes.clone();
        let area = host(1006., 806.);
        s.layout(area, 32., None);
        assert_eq!(s.content(1).origin, point(px(550.), px(110.)));
        assert_eq!(s.content(1).size, size(px(500.), px(774.)));
        s.toggle(false);
        s.anchor = Some((1, Position::pdf(&test_session())));
        s.toggle(true);
        assert!(s.linked && s.stacked && s.anchor.is_none());
        s.layout(area, 32., None);
        assert_eq!(s.content(1).origin, point(px(44.), px(516.)));
        assert_eq!(s.content(1).size.height, px(368.));
        s.resize_at(0, point(px(236.), px(581.)));
        s.layout(area, 0., None);
        assert_eq!(s.content(1).origin, point(px(44.), px(584.)));
        assert_eq!(s.content(1).size.height, px(300.));
        s.toggle(false);
        s.toggle(true);
        assert!(!s.linked && !s.stacked);
        assert_eq!(s.panes, original);
    }
    #[test]
    fn linked_pdf_and_flow_use_relative_scroll_not_pixels() {
        let mut pdf = test_session();
        pdf.paged = None;
        let mut peer = test_session();
        peer.paged = None;
        peer.dimensions.1 = 400.;
        peer.jump(150);
        let before = Position::pdf(&pdf);
        let other = Position::pdf(&peer);
        let mut flow = text_editor::Flow::default();
        flow.list.reset(100);
        pdf.jump(95);
        let delta = Movement::between(before, Position::pdf(&pdf)).unwrap();
        delta.follow_pdf(&mut peer);
        delta.follow_flow(&mut flow);
        assert!((Position::pdf(&peer).y - other.y - delta.dy).abs() < 1e-8);
        assert_eq!(
            flow.list.logical_scroll_top().item_ix,
            (delta.dy * 100.) as usize
        );
        let start = Position::pdf(&peer);
        let pos = Position {
            y: flow_rail::linked_position(&flow),
            ..before
        };
        let next = Position {
            y: pos.y + 0.025,
            ..pos
        };
        Movement::between(pos, next).unwrap().follow_pdf(&mut peer);
        assert!((Position::pdf(&peer).y - start.y - 0.025).abs() < 1e-8);
        peer.paged = Some(100);
        peer.jump(100);
        // 微小滚动分帧后累计 2.5% 进度，521 页中正好前进 13 页。
        for i in 0..100 {
            let a = Position {
                y: i as f64 * 0.00025,
                ..pos
            };
            let b = Position {
                y: (i + 1) as f64 * 0.00025,
                ..pos
            };
            Movement::between(a, b).unwrap().follow_pdf(&mut peer);
        }
        assert_eq!(peer.paged, Some(113));
    }
    #[test]
    fn zoom_reproject_is_not_a_linked_scroll() {
        let mut s = test_session();
        let old = Position::pdf(&s);
        s.project_page(config::PictureZoomMode::FitWidth);
        let next = Position::pdf(&s);
        assert!(Movement::between(old, next).is_none());
        s.resize_view((680., 900., 1.5));
        assert!(Movement::between(next, Position::pdf(&s)).is_none());
    }
    #[test]
    fn linked_page_turn_does_not_apply_reverse_scroll_at_page_boundary() {
        let mut pdf = test_session();
        pdf.paged = Some(40);
        let old = Position {
            y: 1.,
            ..Position::pdf(&pdf)
        };
        let new = Position {
            y: 0.,
            page: Some((41, pdf.meta.pages.len())),
            ..old
        };
        let delta = Movement::between(old, new).unwrap();
        assert_eq!((delta.pages, delta.dy), (1, 0.));
        delta.follow_pdf(&mut pdf);
        assert_eq!(pdf.paged, Some(41));
    }
}
