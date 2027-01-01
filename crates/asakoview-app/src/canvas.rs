//! 连续阅读绘制。所有布局计算保持 f64，到减去滚动偏移之后才转为 GPUI 逻辑像素。
//! 物理 DPI 参与底图与瓦片选档；每一对相邻瓦片共享同一条边，而不是分别四舍五入宽度。
use super::*;
use gpui::{BoxShadow, MouseDownEvent, ScrollDelta, ScrollEvent, TouchPhase, canvas, fill};
use std::ops::Range;
pub(crate) mod links;

pub fn bounds(r: TextRect, origin: Point<Pixels>) -> Bounds<Pixels> {
    Bounds::from_corners(
        origin + point(px(r.x as f32), px(r.y as f32)),
        origin + point(px((r.x + r.width) as f32), px((r.y + r.height) as f32)),
    )
}
pub fn relative(layout: &ContinuousLayout, page: usize, v: &ViewportState) -> TextRect {
    let mut r = layout.page_rect(page, v.zoom());
    r.x -= v.scroll_x;
    r.y -= v.scroll_y;
    r
}
fn detail_rect(r: TextRect, region: Region, z: f64) -> TextRect {
    let k = z / region.scale;
    let x = region.x as f64 * k;
    let y = region.y as f64 * k;
    TextRect {
        x: r.x + x,
        y: r.y + y,
        width: ((region.x + region.width) as f64 * k).min(r.width) - x,
        height: ((region.y + region.height) as f64 * k).min(r.height) - y,
    }
}

/// 动画、捏合和拖动窗口会连续产生大量不同的小数倍率。仅跟踪输入落点，
/// 在它稳定后才切到逐像素光栅；首次打开不等待，普通翻页、平移不触发换档。
#[derive(Default)]
pub struct RasterTarget {
    scale: f64,
    previous: Option<Level>,
    settle: Option<Instant>,
}
impl RasterTarget {
    fn update(&mut self, scale: f64, now: Instant) -> bool {
        if self.scale != scale {
            if self.scale > 0. && self.settle.is_none() {
                self.previous = Some(Level::device(self.scale));
            }
            self.settle = (self.scale > 0.).then(|| now + Duration::from_millis(75));
            self.scale = scale;
        } else if self.settle.is_some_and(|deadline| deadline <= now) {
            self.settle = None;
        }
        self.settle.is_some()
    }

    /// 仅记住上一处稳定落点和本次落点；手势中途的倍率没有精确底图。
    /// 不持有纹理，回查开销也不会随缓存中的页数、分栏数量增加。
    pub fn levels(&self) -> impl Iterator<Item = Level> {
        self.previous
            .into_iter()
            .chain((self.scale > 0. && self.settle.is_none()).then(|| Level::device(self.scale)))
    }
}

/// 右、下残边的源图向上取整，而 GPUI 对起点、终点分别取整。即使只差
/// 一像素，整张纹理也会被双线性重采样。一次性对齐起点，再按实际像素
/// 延伸到完整纹理；多出的边由纸面遮罩裁去，不改变书签、划词与标注坐标。
fn device_bounds(
    page: Bounds<Pixels>,
    grid: (u32, u32),
    dpi: f32,
    width: i32,
    height: i32,
) -> Bounds<Pixels> {
    let snap = |x: Pixels, cell: u32| {
        // 与 GPUI 0.3 的 snap_bounds 一样，恰好半像素时向零取整。负坐标
        // 与正坐标会向不同方向舍入，故必须先对齐整页原点再加整数网格偏移。
        let x = f32::from(x) * dpi;
        px(((x.abs() - 0.5).ceil().copysign(x) + (cell * TILE) as f32) / dpi)
    };
    Bounds::new(
        point(snap(page.origin.x, grid.0), snap(page.origin.y, grid.1)),
        size(px(width as f32 / dpi), px(height as f32 / dpi)),
    )
}
pub fn thumbnail(s: &DocumentSession, page: usize, variant: PaperKey) -> Key {
    thumbnail_for(&s.layout, s.meta.id, page, variant)
}
fn thumbnail_for(
    layout: &ContinuousLayout,
    document: DocumentId,
    page: usize,
    variant: PaperKey,
) -> Key {
    let size = layout.size(page);
    let long_edge = (220. * (size.height / size.width).max(1.))
        .round()
        .min(1440.) as u32;
    Key(
        RasterKey {
            document,
            page,
            rotation: layout.rotation(page),
            layer: Layer::Base { long_edge },
        },
        variant,
    )
}
impl DocumentSession {
    pub(crate) fn paper_projection(&self) -> (usize, chrome_layout::Rect) {
        let v = self.displayed();
        let page = self.current_at(&v);
        let row = self.layout.row_bounds(self.layout.row_of(page), v.zoom());
        (
            page,
            chrome_layout::Rect {
                x: (row.x - v.scroll_x) as f32,
                y: (row.y - v.scroll_y) as f32,
                w: row.width as f32,
                h: row.height as f32,
            },
        )
    }

    /// 以视口上部的阅读线为准。缩小到一屏多页时，跳到第 n 页后不会误报成 n+3。
    pub fn current(&self) -> usize {
        self.current_at(&self.view)
    }
    pub fn current_at(&self, v: &ViewportState) -> usize {
        if let Some(page) = self.paged {
            return self.focus_in_spread(page, v);
        }
        // 明确跳页在真正抵达时才覆盖阅读线，保留 10% 多页同屏指定末页的语义。
        if *v == self.view
            && let Some(page) = self.destination
        {
            return page;
        }
        let z = v.zoom();
        let first = self
            .layout
            .visible(v.scroll_y, self.dimensions.1, z)
            .start
            .min(self.meta.pages.len() - 1);
        let row = self.layout.row_bounds(self.layout.row_of(first), z);
        let offset = (row.height * 0.45).min(self.dimensions.1 * 0.35);
        let page = self
            .layout
            .visible(v.scroll_y + offset, 1., z)
            .start
            .min(self.meta.pages.len() - 1);
        self.focus_in_spread(page, v)
    }
    /// 整组可见时优先保留指定页。放大后横移到配页，再换单页应保留眼前的那张纸。
    fn focus_in_spread(&self, page: usize, v: &ViewportState) -> usize {
        if self.destination.is_some() && *v == self.view {
            return page;
        }
        let z = v.zoom();
        let pages = self.layout.spread_range(page);
        let r = self.layout.row_bounds(self.layout.row_of(page), z);
        if pages.len() == 2 && r.width > self.dimensions.0 {
            let x = v.scroll_x + self.dimensions.0 / 2.;
            for i in pages {
                let p = self.layout.page_rect(i, z);
                if (p.x..p.x + p.width).contains(&x) {
                    return i;
                }
            }
        }
        page
    }
    /// 全书与传统模式都使用文档绝对坐标。只替换可平移边界，瓦片、字框、墨迹不需要第二套变换。
    pub fn extent(&self, z: f64) -> TextRect {
        motion::extent(&self.layout, self.paged, z)
    }
    pub fn constrain(&mut self) {
        let (w, h, _) = self.dimensions;
        let b = self.extent(self.view.zoom());
        let limit = |p: f64, length: f64, screen: f64| {
            let (min, span) = motion::limits(length, screen);
            p.clamp(min, min + span)
        };
        let x = self.view.scroll_x - b.x;
        self.view.scroll_x = b.x
            + if self.free_anchor {
                limit(x, b.width, w)
            } else {
                motion::horizontal(x, b.width, w)
            };
        self.view.scroll_y = b.y + limit(self.view.scroll_y - b.y, b.height, h);
    }
    /// 搜索、书签和主动跳转必须同步更新页锁，不能只设置阅读线。
    pub fn focus_page(&mut self, page: usize) {
        self.destination = Some(page);
        if self.paged.is_some() {
            self.paged = Some(page);
        }
    }
    pub(crate) fn valid_viewport(&self) -> bool {
        let (w, h, _) = self.dimensions;
        w.is_finite() && h.is_finite() && w > 0. && h > 0.
    }
    pub(crate) fn clear_demand(&mut self) {
        self.thumb_range = 0..0;
        self.rail_range = 0..0;
        self.plan.clear();
    }
    pub fn jump(&mut self, page: usize) {
        let Some(last) = self.meta.pages.len().checked_sub(1) else {
            return;
        };
        let page = page.min(last);
        self.focus_page(page);
        // 尚未布局的窗口只记目标页，不让非法尺寸参与滚动与动画。
        if !self.valid_viewport() {
            return;
        }
        // 传统模式可能从整组翻到落单末页，或切入尺寸不同的插页；显式适配应跟随新行。
        if let Some(width) = self.fitted {
            self.fit_scale(page, width);
        }
        let row = self.layout.row_of(page);
        let r = self.layout.row_bounds(row, self.view.zoom());
        let (w, h, _) = self.dimensions;
        let p = self.layout.page_rect(page, self.view.zoom());
        let top = if p.y >= r.y + h { p.y } else { r.y };
        self.view.scroll_y = top - if self.paged.is_some() { 12. } else { 10. };
        // 一组能放下就整组居中，放大后跳到指定的那一侧（右翻书从右边缘起读）。
        self.view.scroll_x = if r.width <= w {
            r.x + (r.width - w) / 2.
        } else if self.layout.rtl() {
            p.x + p.width - w
        } else {
            p.x
        };
        self.constrain();
    }
    /// 键盘、翻页按钮和底栏滚轮使用同一分组规则。
    pub fn step_page(&mut self, forward: bool) -> bool {
        self.step_pages(if forward { 1 } else { -1 })
    }
    pub fn step_pages(&mut self, offset: isize) -> bool {
        let Some(page) = self.layout.offset_spread(self.current(), offset) else {
            return false;
        };
        self.jump(page);
        true
    }
    fn fit_scale(&mut self, page: usize, width: bool) {
        let (w, h, _) = self.dimensions;
        // 最小化或极窄窗口过渡帧跳过重算，避免把倍率砸死到 MIN_ZOOM (10%)。
        if w <= 48. || h <= 48. {
            return;
        }
        let z = self
            .layout
            .fit_zoom(page, (w - 32.).max(1.), (h - 24.).max(1.), width);
        self.view.zoom_at(&self.layout, (0., 0.), z);
    }
    pub(crate) fn page_mode(&self) -> Option<config::PictureZoomMode> {
        use config::PictureZoomMode::*;
        match self.fitted {
            Some(true) => Some(FitWidth),
            Some(false) => Some(FitWindow),
            None if !self.zoom_state.manual
                && self.zoom_state.mode() == ActualSize
                && self.view.zoom() == 1. =>
            {
                Some(ActualSize)
            }
            _ => None,
        }
    }
    /// 模式变更和版式重建使用同一条阅读线，不把旧倍率再次乘到新视口上。
    pub(crate) fn project_page(&mut self, mode: config::PictureZoomMode) {
        use config::PictureZoomMode::*;
        if mode == FitWindow {
            // 从放大后的页中部主动选择适窗，要让整页可见，而不是只改变比例。
            self.freeze();
            self.fit(false);
            self.advance();
            return;
        }
        self.reflow(|s, _| {
            s.fitted = (mode == FitWidth).then_some(true);
            if mode == ActualSize {
                s.view.zoom_at(&s.layout, (0., 0.), 1.);
            }
            s.zoom_state.manual = false;
        });
    }
    /// 书签拥有页码、旋转与页内坐标，只有当前文档策略拥有倍率。旧协议仍留给
    /// 跳转历史和编辑会话；普通重开时先恢复排版，再把阅读线换算到新页内。
    pub(crate) fn open_page(&mut self, page: usize, bookmark: Option<&Bookmark>) {
        use config::PictureZoomMode::*;
        if self.meta.pages.len() == 0 {
            return;
        }
        let i = page.min(self.meta.pages.len() - 1);
        if let Some(b) = bookmark {
            self.layout.rotate_all(b.rotation);
        }
        let mode = self.zoom_state.mode();
        let manual = self.zoom_state.factor;
        self.fitted = match mode {
            FitWidth => Some(true),
            FitWindow => Some(false),
            ActualSize => None,
        };
        self.zoom_state.manual = manual.is_some();
        if let Some(z) = manual {
            self.fitted = None;
            self.view.zoom_at(&self.layout, (0., 0.), z);
        } else if self.fitted.is_none() {
            self.view.zoom_at(&self.layout, (0., 0.), 1.);
        }
        self.jump(i);
        let Some(b) =
            bookmark.filter(|b| b.page == i && b.zoom.is_finite() && (0.1..=64.).contains(&b.zoom))
        else {
            return;
        };
        let (Some(x), Some(y)) = (b.page_offset_x, b.page_offset_y) else {
            return;
        };
        let old = self.layout.page_rect(i, b.zoom);
        let (w, h, _) = self.dimensions;
        if !x.is_finite()
            || !y.is_finite()
            || x >= old.width
            || y >= old.height
            || x <= -w
            || y <= -h
        {
            return;
        }
        let scale = self.view.zoom() / b.zoom;
        let rect = self.layout.page_rect(i, self.view.zoom());
        let line = (h * 0.35).min(old.height * 0.45);
        if scale == 1. {
            self.view.scroll_x = rect.x + x;
            self.view.scroll_y = rect.y + y;
        } else {
            if x > 0. && rect.width > w {
                self.view.scroll_x = rect.x + (x + w / 2.) * scale - w / 2.;
            }
            if y > 0. {
                self.view.scroll_y = rect.y + (y + line) * scale - line;
            }
        }
        self.constrain();
    }
    pub fn fit(&mut self, width: bool) {
        let i = self.current();
        self.fitted = Some(width);
        self.jump(i);
    }
    /// 重排只做一次坐标迁移。以当前页内阅读线为锚，不把已经读到半页的用户送回页首。
    fn reflow(&mut self, change: impl FnOnce(&mut Self, usize)) {
        self.layout_revision = self.layout_revision.wrapping_add(1);
        self.freeze();
        let i = self.current();
        let z = self.view.zoom();
        let before = self.layout.page_rect(i, z);
        let old = self.view.clone();
        change(self, i);
        let (w, h, _) = self.dimensions;
        if w == 0. {
            return;
        }
        self.focus_page(i);
        if let Some(width) = self.fitted {
            self.fit_scale(i, width);
        }
        let after = self.layout.page_rect(i, self.view.zoom());
        let scale = self.view.zoom() / z;
        let offset = old.scroll_y - before.y;
        let line = (h * 0.35).min(before.height * 0.45);
        self.view.scroll_y = after.y
            + if offset <= 0. {
                offset
            } else {
                (offset + line) * scale - line
            };
        let row = self
            .layout
            .row_bounds(self.layout.row_of(i), self.view.zoom());
        self.view.scroll_x = if row.width <= w && (!self.free_anchor || self.fitted.is_some()) {
            row.x + (row.width - w) / 2.
        } else {
            after.x + (old.scroll_x + w / 2. - before.x) * scale - w / 2.
        };
        self.constrain();
        self.advance();
    }
    pub fn arrange(&mut self, c: &WindowPrefs) {
        if !self.local_spread {
            self.spread = Spread::pages(c);
        }
        self.rearrange(c.scroll_mode);
    }
    pub fn change_spread(&mut self, cmd: Cmd, scroll: ScrollMode) {
        self.local_spread = true;
        self.spread.apply(cmd);
        self.rearrange(scroll);
    }
    pub fn rearrange(&mut self, scroll: ScrollMode) {
        self.reflow(|s, i| {
            let caps = s.capabilities();
            if caps.spread_layout {
                s.layout.arrange(s.spread.mode, s.spread.order);
                s.layout.set_cover_page(s.spread.cover);
            }
            s.paged = (s.meta.kind == DocumentKind::Presentation
                || caps.paginated && scroll == ScrollMode::Paged)
                .then_some(i);
        });
    }
    pub fn zoom(&mut self, z: f64) {
        self.zoom_state.manual = true;
        self.fitted = None;
        self.destination = None;
        let (w, h, _) = self.dimensions;
        self.view.zoom_at(&self.layout, (w / 2., h / 2.), z);
        self.zoom_state.factor = Some(self.view.zoom());
        self.constrain();
    }
    pub fn rotate(&mut self) {
        self.layout_revision = self.layout_revision.wrapping_add(1);
        self.freeze();
        use Rotation::*;
        let i = self.current();
        self.destination = Some(i);
        let old = self.layout.page_rect(i, self.view.zoom());
        let (w, h, _) = self.dimensions;
        let (x, y) = (
            (self.view.scroll_x + w / 2. - old.x) / old.width,
            (self.view.scroll_y + h / 2. - old.y) / old.height,
        );
        self.layout.rotate_all(match self.layout.rotation(i) {
            R0 => R90,
            R90 => R180,
            R180 => R270,
            R270 => R0,
        });
        if let Some(width) = self.fitted {
            self.fit_scale(i, width);
        }
        let new = self.layout.page_rect(i, self.view.zoom());
        self.view.scroll_x = new.x + (1. - y.clamp(0., 1.)) * new.width - w / 2.;
        self.view.scroll_y = new.y + x.clamp(0., 1.) * new.height - h / 2.;
        self.constrain();
        self.invalidate_content();
    }
    pub fn gap(&mut self, gap: f64) {
        self.reflow(|s, _| s.layout.set_gap(gap));
    }
    /// 所有覆盖层与相邻倍率接力都从这里拿候选页，传统模式永远不跨行。
    pub fn pages(&self, v: &ViewportState) -> Range<usize> {
        if let Some(page) = self.paged {
            self.layout.spread_range(page)
        } else {
            self.layout.visible(v.scroll_y, self.dimensions.1, v.zoom())
        }
    }
    /// 先二分定位行，再按两张真实纸面的半开矩形命中；装订缝及短页上下留白不可落笔。
    pub(crate) fn hit_page(&self, x: f64, y: f64) -> Option<usize> {
        self.hit_page_at(x, y, &self.view)
    }
    // 悬停使用屏幕上这一帧；鼠标按下冻结后，划词和墨迹再使用 self.view。
    fn hit_page_at(&self, x: f64, y: f64, v: &ViewportState) -> Option<usize> {
        let pages = if self.paged.is_some() {
            self.pages(v)
        } else {
            self.layout.visible(v.scroll_y + y, 1., v.zoom())
        };
        pages.into_iter().find(|&i| {
            let p = relative(&self.layout, i, v);
            (p.x..p.x + p.width).contains(&x) && (p.y..p.y + p.height).contains(&y)
        })
    }
    fn device_level(&self, zoom: f64) -> Option<Level> {
        (self.meta.kind == DocumentKind::Pdf
            && (0.5..=4.).contains(&zoom)
            && zoom == self.view.zoom()
            && self.raster_target.settle.is_none())
        .then(|| Level::device(zoom * self.dimensions.2))
    }
    fn base(&self, page: usize, zoom: f64) -> Layer {
        let size = self.layout.size(page);
        let physical = size.width.max(size.height) * (zoom * self.dimensions.2);
        if (f64::from(BASE_TIERS[0])..=f64::from(BASE_LONG_EDGE)).contains(&physical)
            && let Some(level) = self.device_level(zoom)
        {
            return Layer::DeviceBase(level);
        }
        Layer::Base {
            long_edge: base_edge(zoom, physical, self.base_edges.get(&page).copied()),
        }
    }
    fn layers(&self, v: &ViewportState, variant: PaperKey) -> Vec<(Key, TextRect)> {
        let (w, h, dpi) = self.dimensions;
        let z = v.zoom();
        let mut layers = vec![];
        for page in self.pages(v) {
            let size = self.layout.size(page);
            let r = relative(&self.layout, page, v);
            let key = RasterKey {
                document: self.meta.id,
                page,
                rotation: self.layout.rotation(page),
                layer: self.base(page, z),
            };
            layers.push((Key(key, variant), r));
            let visible = TextRect {
                x: -r.x / z,
                y: -r.y / z,
                width: w / z,
                height: h / z,
            };
            let tiles = match self.device_level(z) {
                Some(level) => visible_tiles_at(size, visible, z * dpi, level),
                None => visible_tiles(size, visible, z * dpi),
            };
            for tile in tiles {
                let layer = Layer::Detail(tile);
                if let Some(region) = layer.region(size) {
                    layers.push((
                        Key(RasterKey { layer, ..key }, variant),
                        detail_rect(r, region, z),
                    ));
                }
            }
        }
        layers
    }
    /// 眼前的整页覆盖优先于局部锐度，高清块按视口中心向外。目标与预取
    /// 放在其后，左右虚拟列表最后汇入；dispatch 按第一次出现保留最高优先级。
    fn demand(
        &self,
        v: &ViewportState,
        visible: &[(Key, TextRect)],
        variant: PaperKey,
    ) -> Vec<(Key, Priority)> {
        let (w, h, _) = self.dimensions;
        let distance = |r: &TextRect| {
            let x = r.x + (r.width - w) / 2.;
            let y = r.y + (r.height - h) / 2.;
            x * x + y * y
        };
        let mut ordered = visible.to_vec();
        ordered.sort_unstable_by(|(a, ra), (b, rb)| {
            matches!(a.0.layer, Layer::Detail(_))
                .cmp(&matches!(b.0.layer, Layer::Detail(_)))
                .then_with(|| distance(ra).total_cmp(&distance(rb)))
        });
        let mut keys: Vec<_> = ordered
            .into_iter()
            .map(|(k, _)| {
                let p = match k.0.layer {
                    Layer::Detail(_) => Priority::VisibleTile,
                    Layer::Base { .. } | Layer::DeviceBase(_) => Priority::VisibleBase,
                };
                (k, p)
            })
            .collect();
        // 抓手帧和实际输入仅相差一次采样，不为它再算一套缩放落点。
        let landing_needed = self.motion.is_some() && *v != self.view;
        if landing_needed {
            let mut landing = self.layers(&self.view, variant);
            landing.sort_unstable_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)));
            keys.extend(landing.into_iter().map(|(k, _)| (k, Priority::Landing)));
        }
        // 高速移动时预热两端，先走前进方向。反滚时工单重新排序，无需换代。
        let forward = self.view.scroll_y >= v.scroll_y;
        for pages in [self.pages(&self.view), self.pages(v)] {
            for n in 0..2 {
                let mut neighbors = [Some(pages.end + n), pages.start.checked_sub(n + 1)];
                if !forward {
                    neighbors.reverse();
                }
                for page in neighbors
                    .into_iter()
                    .flatten()
                    .filter(|&p| p < self.meta.pages.len())
                {
                    let key = RasterKey {
                        document: self.meta.id,
                        page,
                        rotation: self.layout.rotation(page),
                        layer: self.base(page, self.view.zoom()),
                    };
                    keys.push((Key(key, variant), Priority::Prefetch));
                }
            }
            if !landing_needed {
                break;
            }
        }
        // 左栏按实际 fit 和设备像素分档；右轨永远使用自己的小图，绝不继承左栏倍率。
        keys.extend(self.thumb_range.clone().map(|i| {
            (
                self.thumb_metrics.key(self, i, variant),
                Priority::Thumbnail,
            )
        }));
        keys.extend(
            self.rail_range
                .clone()
                .map(|i| (thumbnail(self, i, variant), Priority::Thumbnail)),
        );
        keys
    }
    /// 先把原页字框变换到旋转后的逻辑页，再乘倍率。搜索和划词共用这一条路径。
    fn highlights(
        &self,
        v: &ViewportState,
        notes: &annotations::Notes,
        variant: PaperKey,
    ) -> Vec<(TextRect, u32)> {
        let mut result = vec![];
        let pages = self.pages(v);
        let mut add = |page: usize, r: TextRect, color| {
            if page >= self.meta.pages.len() || !r.valid() {
                return;
            }
            let origin = relative(&self.layout, page, v);
            let b = self.layout.rotation(page).rect(r, self.meta.pages[page]);
            let screen = TextRect {
                x: origin.x + b.x * v.zoom(),
                y: origin.y + b.y * v.zoom(),
                width: b.width * v.zoom(),
                height: b.height * v.zoom(),
            };
            if screen.valid() {
                result.push((screen, color));
            }
        };
        if self.capabilities().canvas_annotations {
            annotations::paint_marks(notes.list(&self.meta), pages.clone(), v.zoom(), &mut add);
        }
        // 中灰纸或低对比度手填墨色可能无法再叠色。仅将搜索、选择改成下划线，
        // 不改变已加入的原生批注，也不在文字上覆盖不透明的矩形。
        let mut highlight = |page: usize, mut r: TextRect, mut color: u32| {
            if color & 255 < 12
                && let PaperKey::Map { paper, .. } = variant
            {
                let bg = rgb(paper::packed(paper));
                let line = readable(rgb(color >> 8), bg);
                r.y += r.height * 0.92;
                r.height *= 0.08;
                color = (paper::packed(paper::bytes(line)) << 8) | 255;
            }
            add(page, r, color);
        };
        let (normal, current, selection) = (
            variant.overlay(0xf5c84c65),
            variant.overlay(0xf587407f),
            variant.overlay(0x68b2e85e),
        );
        let hits = &self.search.hits;
        let start = hits.partition_point(|hit| hit.page < pages.start);
        for (i, hit) in hits
            .iter()
            .enumerate()
            .skip(start)
            .take_while(|(_, m)| m.page < pages.end)
        {
            for r in &hit.rects {
                highlight(
                    hit.page,
                    *r,
                    if i == self.search.index {
                        current
                    } else {
                        normal
                    },
                );
            }
        }
        if let Some((page, _)) = &self.selection.text
            && pages.contains(page)
        {
            for &r in &self.selection.lines {
                highlight(*page, r, selection);
            }
        }
        result
    }
}
fn overlaps(a: TextRect, b: TextRect) -> bool {
    a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y
}

/// 仅有缺口时，每帧至多扫描一次共享 LRU。先按同书、同页、旋转和
/// 滤镜过滤，再用本帧纸面原点重投影；不持有纹理，也不沿用旧屏幕坐标。
#[derive(Default)]
struct Relay {
    pieces: Vec<(f64, Key, TextRect)>,
}
impl Relay {
    fn load(
        &mut self,
        cached: impl Iterator<Item = Key>,
        missing: Key,
        size: PageMetrics,
        page: TextRect,
        screen: TextRect,
        z: f64,
    ) {
        self.pieces.clear();
        let target = match missing.0.layer {
            Layer::Detail(t) => t.level.scale(),
            Layer::DeviceBase(level) => level.scale(),
            Layer::Base { long_edge } => long_edge as f64 / size.width.max(size.height),
        };
        for key in cached {
            let Layer::Detail(tile) = key.0.layer else {
                continue;
            };
            // 同级相邻块只能贴边。避免浮点舍入造成的极细交集把真正的旧级挤掉。
            if key.0.document != missing.0.document
                || key.0.page != missing.0.page
                || key.0.rotation != missing.0.rotation
                || key.1 != missing.1
                || matches!(missing.0.layer, Layer::Detail(t) if tile.level == t.level)
            {
                continue;
            }
            let Some(region) = key.0.layer.region(size) else {
                continue;
            };
            let r = detail_rect(page, region, z);
            if overlaps(r, screen) {
                // 对数距离等价于半倍频级数差。距离相同时向高清侧打破平局。
                let scale = tile.level.scale();
                let score = (scale / target).log2().abs() + if scale < target { 1e-7 } else { 0. };
                self.pieces.push((score, key, r));
            }
        }
        self.pieces.sort_by(|a, b| a.0.total_cmp(&b.0));
    }

    /// 缺口会横跨多个旧格，取覆盖它的最近一级的所有块；目标块已到时完全跳过。
    fn covering(&self, clip: TextRect) -> impl Iterator<Item = (Key, TextRect)> {
        let mut best = None;
        self.pieces
            .iter()
            .copied()
            .filter(move |&(_, _, r)| overlaps(r, clip))
            .take_while(move |&(score, _, _)| score == *best.get_or_insert(score))
            .map(|(_, key, r)| (key, r))
    }
}

/// 纸、瓦片和所有上层标记只接受根视图采样过一次的 v。没有可用像素时也画
/// 当前页的准确纸面，不得把上一页文字或相反滤镜临时拼在新标注下面。
fn paint(
    id: TabId,
    layers: (PaperKey, Vec<(Key, TextRect)>),
    v: &ViewportState,
    progress: bool,
    area: Bounds<Pixels>,
    w: &mut Window,
    cx: &mut App,
) {
    let Some(s) = app(cx).sessions.get(&id).and_then(TabEntry::pdf) else {
        return;
    };
    let (variant, layers) = layers;
    let framed = window_prefs(w, cx).page_gap > 0.;
    let outline = if gpui::Hsla::from(colors(cx, window_prefs(w, cx)).canvas).l < 0.5 {
        rgba(0xffffff58)
    } else {
        rgba(0x252a354d)
    };
    let highlights = s.highlights(v, &app(cx).notes, variant);
    dispatch(cx);
    #[cfg(feature = "smoke")]
    let test = app(cx).isolated();
    let paper = variant.background(colors(cx, window_prefs(w, cx)).surface);
    let a = state(cx);
    let s = a.sessions.get_mut(&id).and_then(TabEntry::pdf_mut).unwrap();
    let cache = &mut a.cache.lru;
    #[cfg(feature = "smoke")]
    s.painted.clear();
    let pages = s.pages(v);
    let native = s.device_level(v.zoom());
    let layout = &s.layout;
    let draw = |key: Key, rect: TextRect, clip: TextRect, image: Image, w: &mut Window| {
        let grid = match key.0.layer {
            Layer::DeviceBase(level) if Some(level) == native => Some((0, 0)),
            Layer::Detail(t) if Some(t.level) == native => Some((t.col, t.row)),
            _ => None,
        };
        // 用内容遮罩裁掉缺口以外的部分。直接裁源纹理会把 UV 取整到旧倍率的
        // 整像素，高倍下会在网格边界产生可见接缝。
        let (b, mask) = if let Some(grid) = grid {
            let page = bounds(relative(layout, key.0.page, v), area.origin);
            let dim = image.size(0);
            (
                device_bounds(page, grid, w.scale_factor(), dim.width.0, dim.height.0),
                page,
            )
        } else {
            (bounds(rect, area.origin), bounds(clip, area.origin))
        };
        let mask = gpui::ContentMask { bounds: mask };
        w.with_content_mask(Some(mask), |w| {
            if let Err(e) = w.paint_image(b, b, Default::default(), image, 0, false) {
                eprintln!("图集绘制失败：{e}");
                return;
            }
            #[cfg(feature = "smoke")]
            if test {
                s.painted.push(key);
            }
        });
    };
    #[cfg(feature = "smoke")]
    let mut draw = draw;
    let screen = TextRect {
        x: 0.,
        y: 0.,
        width: s.dimensions.0,
        height: s.dimensions.1,
    };
    let mut relay = Relay::default();
    let mut relay_page = None;
    let mut candidates = None;
    for (index, &(key, r)) in layers.iter().enumerate() {
        let base = !matches!(key.0.layer, Layer::Detail(_));
        let page = key.0.page;
        if base {
            let b = bounds(r, area.origin);
            if framed {
                w.paint_drop_shadows(
                    b,
                    Default::default(),
                    &[BoxShadow {
                        color: rgba(0x17120b28).into(),
                        offset: point(px(0.), px(2.)),
                        blur_radius: px(6.),
                        spread_radius: px(0.),
                        inset: false,
                    }],
                );
            }
            if let Some(img) = cache.get(&key) {
                draw(key, r, r, img.clone(), w);
                continue;
            }
            w.paint_quad(fill(b, paper));
            // 先借同页相邻档，再退到侧栏缩略图。只替换图层，严守文档、页、旋转和滤镜。
            let thumb = thumbnail_for(&s.layout, key.0.document, page, variant);
            let old = relay_base(
                |k| cache.contains(k),
                key,
                s.layout.size(page),
                &s.raster_target,
            )
            .unwrap_or(thumb);
            if let Some(img) = cache.get(&old) {
                draw(old, r, r, img.clone(), w);
            }
            // 高清层有自己的缺口，避免重复画一整页旧级。
            if layers
                .get(index + 1)
                .is_some_and(|(next, _)| next.0.page == page)
            {
                continue;
            }
        } else if let Some(img) = cache.get(&key) {
            draw(key, r, r, img.clone(), w);
            continue;
        }
        if relay_page != Some(page) {
            let origin = relative(&s.layout, page, v);
            // 多页同屏时共用候选键，不为每张缺底图的纸再遍历整份缓存。
            let keys = candidates.get_or_insert_with(|| {
                cache
                    .keys()
                    .copied()
                    .filter(|k| {
                        k.0.document == key.0.document
                            && k.1 == variant
                            && pages.contains(&k.0.page)
                            && matches!(k.0.layer, Layer::Detail(_))
                    })
                    .collect::<Vec<_>>()
            });
            relay.load(
                keys.iter().copied(),
                key,
                s.layout.size(page),
                origin,
                screen,
                v.zoom(),
            );
            relay_page = Some(page);
        }
        for (old, rect) in relay.covering(r) {
            if let Some(img) = cache.get(&old) {
                draw(old, rect, r, img.clone(), w);
            }
        }
    }
    // 高清瓦片会覆盖纸面，描边要最后画；向外扩 1 个逻辑像素，不吃掉满版页的内容。
    // 无缝拼接时连同阴影一起省掉，避免连续长图中出现横线。
    if framed {
        for page in pages {
            let paper = bounds(relative(&s.layout, page, v), area.origin);
            w.paint_quad(gpui::quad(
                paper.dilate(px(1.)),
                px(0.),
                rgba(0),
                px(1.),
                outline,
                gpui::BorderStyle::Solid,
            ));
        }
    }
    pdf_edit::paint(id, v, area, w, cx);
    for (r, color) in highlights {
        w.paint_quad(fill(bounds(r, area.origin), rgba(color)));
    }
    ink::paint(doc(cx, id), v, area, w, cx);
    // 以实际显示帧而非输入目标计算，和滚动条共享整书像素行程；不另开动画或命中层。
    if progress {
        let s = doc(cx, id);
        let (min, span) = motion::limits(s.layout.bounds(v.zoom()).height, s.dimensions.1);
        let fraction = if s.paged.is_some() {
            (s.layout.row_of(s.current_at(v)) + 1) as f32 / s.layout.row_count() as f32
        } else if span > 0. {
            ((v.scroll_y - min) / span).clamp(0., 1.) as f32
        } else {
            1.
        };
        let band = Bounds::new(area.origin, size(area.size.width * fraction, px(2.)));
        w.paint_quad(fill(
            band,
            gpui::Rgba {
                a: 0.8,
                ..colors(cx, window_prefs(w, cx)).accent
            },
        ));
    }
}

impl WorkspaceWindow {
    pub fn reader(
        &self,
        id: TabId,
        v: &ViewportState,
        w: &Window,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        if app(cx).notes.reopen.contains(&doc(cx, id).meta.id) {
            return div()
                .flex()
                .flex_1()
                .h_full()
                .items_center()
                .justify_center()
                .child(tr("PDF 已写入，请关闭后重新打开"))
                .id(("paper-reopen", id));
        }
        let display = v.clone();
        let links = self.links_enabled(id, cx);
        let pointer = self.link_point(id, cx);
        let progress = doc(cx, id).capabilities().paginated
            && !self.clean
            && !self.frame.bare
            && prefs(cx).toolbar != BarPolicy::Hidden;
        let cursor = if matches!(self.drag, Some(Drag::Pan(_))) {
            CursorStyle::ClosedHand
        } else if self.nav.reading() == Some(id)
            && let Some(book) = self.editing_pdf(cx)
        {
            match pdf_edit::cursor(cx, book) {
                pdf_edit::CursorHint::IBeam => CursorStyle::IBeam,
                pdf_edit::CursorHint::Move => {
                    if matches!(self.drag, Some(Drag::Pdf(pdf_edit::Grab::Move(..)))) {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::OpenHand
                    }
                }
                pdf_edit::CursorHint::ResizeEW => CursorStyle::ResizeLeftRight,
                pdf_edit::CursorHint::Default => CursorStyle::Arrow,
            }
        } else if self.hand
            || self.space
            || (!doc(cx, id).capabilities().text_selection && !self.pen)
        {
            CursorStyle::OpenHand
        } else if self.pen {
            CursorStyle::Crosshair
        } else {
            CursorStyle::IBeam
        };
        let accessible = a11y::Frame::new(self, id, w, cx);
        let body = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .cursor(cursor)
            .when(links, |d| {
                d.on_mouse_move(cx.listener(move |this, e, _, cx| this.move_link(id, e, cx)))
                    .on_mouse_exit(cx.listener(move |this, _, _, cx| this.leave_link(id, cx)))
            })
            .when(
                self.nav.reading() == Some(id) && self.editing_pdf(cx).is_some(),
                |d| d.on_mouse_move(cx.listener(Self::pdf_hover)),
            )
            .on_scroll(cx.listener(Self::wheel))
            .on_pinch(cx.listener(Self::pinch))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::begin_drag))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::begin_drag))
            .child(
                canvas(
                    // GPUI 先完成全窗 prepaint；第一栏 paint 时其余栏需求已经齐全。
                    {
                        let eye = display.clone();
                        let accessible = accessible.clone();
                        move |bounds, w, cx| {
                            if links {
                                links::prepare(id, &eye, pointer, cx);
                            }
                            if let Some(frame) = accessible {
                                frame.paper(&eye, bounds, w, cx);
                            }
                            let variant = PaperKey::page(doc(cx, id), window_prefs(w, cx), cx);
                            let s = edit(cx, id);
                            let target = s.view.zoom();
                            if s.meta.kind == DocumentKind::Pdf
                                && s.raster_target
                                    .update(target * s.dimensions.2, Instant::now())
                                && (0.5..=4.).contains(&target)
                                && s.motion.is_none()
                            {
                                // 直接捏合或拖动窗口没有滚轮追随动画，停手后也要交付精确帧。
                                w.request_animation_frame();
                            }
                            let layers = s.layers(&eye, variant);
                            // 平移时页面坐标每帧变化，所需贴图却常常相同。比较包括优先级和
                            // 顺序，保证翻页、变焦、预取方向变化时仍会及时调整后台队列。
                            let plan = s.demand(&eye, &layers, variant);
                            if plan == s.plan {
                                return (variant, layers);
                            }
                            s.plan = plan;
                            s.base_edges.clear();
                            for (key, _) in &layers {
                                let page = key.0.page;
                                let edge = match key.0.layer {
                                    Layer::Base { long_edge } => long_edge,
                                    Layer::DeviceBase(level) => {
                                        let size = s.layout.size(page);
                                        (size.width.max(size.height) * level.scale()).ceil() as u32
                                    }
                                    Layer::Detail(_) => continue,
                                };
                                s.base_edges.insert(page, edge);
                            }
                            state(cx).cache.dirty = true;
                            (variant, layers)
                        }
                    },
                    move |b, layers, w, cx| paint(id, layers, &display, progress, b, w, cx),
                )
                .size_full(),
            )
            .when(links, |d| d.children(self.link_overlay(id, v, cx)))
            .children(self.note_pins(id, v, cx));
        a11y::container(body, id, accessible, cx)
    }
    pub fn local(&self, p: Point<Pixels>, cx: &App) -> (f64, f64) {
        if let Some(id) = self.nav.reading() {
            return self.paper_local(id, p, cx);
        }
        (
            (f32::from(p.x) - self.active_left() - self.chrome.drawer_width()) as f64,
            (f32::from(p.y) - self.active_top(cx)) as f64,
        )
    }
    // 移入非活动栏时不能借用活动栏的原点；PPT 顶部警告条同样占用实际高度。
    fn paper_local(&self, id: TabId, p: Point<Pixels>, cx: &App) -> (f64, f64) {
        (
            (f32::from(p.x) - self.pane_left(id) - self.chrome.drawer_width()) as f64,
            (f32::from(p.y) - self.pane_top(id, cx) - self.deck_top(id, cx)) as f64,
        )
    }
    fn pinch(&mut self, e: &gpui::PinchEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else { return };
        if self.drag.is_some() || !doc(cx, id).capabilities().canvas_zoom {
            return;
        }
        let cursor = self.local(e.position, cx);
        let now = Instant::now();
        let s = edit(cx, id);
        match e.phase {
            TouchPhase::Started => s.brake(now),
            TouchPhase::Moved => {
                // DirectManipulation 提供本次 / 上次倍率 − 1；直接应用，不再套滚轮阻尼。
                s.pinch(cursor, 1. + f64::from(e.delta), now);
                self.manual_zoom(id, cx);
                self.zoom_feedback(id, cx);
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {}
        }
        if e.phase != TouchPhase::Moved {
            state(cx).remember(id);
        }
        cx.notify();
    }
    pub fn wheel(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else { return };
        if self.drag.is_some() {
            return;
        }
        let zooming = doc(cx, id).capabilities().canvas_zoom
            && !e.modifiers.shift
            && (e.modifiers.control ^ prefs(cx).swap_wheel_zoom);
        let cursor = self.local(e.position, cx);
        let s = edit(cx, id);
        let now = Instant::now();
        let before = s.view.zoom();
        let axes = |x: f64, y: f64| {
            if e.modifiers.shift && x == 0. {
                (-y, 0.)
            } else {
                (-x, -y)
            }
        };
        if zooming {
            match e.delta {
                ScrollDelta::Lines(d) => s.zoom_wheel(cursor, motion::notches(d.y, false), now),
                ScrollDelta::Pixels(d)
                    if e.touch_phase != TouchPhase::Cancelled
                        && (e.touch_phase == TouchPhase::Started || d.y != px(0.)) =>
                {
                    s.pinch(cursor, 2f64.powf(f32::from(d.y) as f64 / 360.), now);
                }
                _ => {}
            }
        } else {
            match e.delta {
                ScrollDelta::Lines(d) => {
                    let x = motion::notches(d.x, true);
                    let y = motion::notches(d.y, e.modifiers.shift);
                    s.roll(axes(x, y), now);
                }
                ScrollDelta::Pixels(d) => {
                    // Windows 已提供带减速的像素序列。直接跟随，包括最后一笔非零
                    // 位移；不记录抓手轨迹，Ended 也不再人为续一段惯性。
                    let delta = axes(f32::from(d.x).into(), f32::from(d.y).into());
                    if e.touch_phase == TouchPhase::Started {
                        s.brake(now);
                    }
                    // 先让翻页器消费边界碎格；不要在触控板每个尾包上刹掉切页微动与防重状态。
                    if e.touch_phase != TouchPhase::Cancelled
                        && delta != (0., 0.)
                        && !s.paged_wheel(delta.1 / 96., now)
                    {
                        if s.motion.is_some() {
                            s.brake(now);
                        }
                        s.pixels(delta);
                    }
                }
            }
        }
        if zooming && s.view.zoom() != before {
            self.manual_zoom(id, cx);
            self.zoom_feedback(id, cx);
        }
        AppState::remember_soon(id, cx);
        // 即使目标已在边界，显示态可能还没追上，或刚好在本次输入中收尾。
        cx.notify();
    }
    fn begin_drag(&mut self, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.drag_window(e, w) {
            return;
        }
        let Some(id) = self.nav.reading() else { return };
        self.press_link(id, e, cx);
        self.modal = Modal::None;
        self.drag = None;
        if e.button == MouseButton::Left
            && let Some(book) = self.editing_pdf(cx)
        {
            return self.pdf_press(book, e, w, cx);
        }
        let paper = doc(cx, id);
        if self.app_fullscreen()
            && !self.pen
            && paper.selection.end.is_none()
            && paper.selection.range.is_empty()
            && !paper
                .deck
                .as_ref()
                .is_some_and(|d| d.selected(paper.current()).is_some())
        {
            self.reading_press(id, e, cx);
        }
        let (x, y) = self.local(e.position, cx);
        let now = Instant::now();
        edit(cx, id).freeze();
        state(cx).remember(id);
        cx.notify();
        let s = edit(cx, id);
        if let Some(r) = &mut s.deck {
            r.clear_selection()
        }
        if self.hand
            || self.space
            || (!s.capabilities().text_selection && !self.pen)
            || e.button == MouseButton::Middle
        {
            s.track(now);
            self.pan_samples = Default::default();
            self.drag_button = e.button;
            self.drag = Some(Drag::Pan(e.position));
            return;
        }
        s.selection.clear();
        let Some(page) = s.hit_page(x, y) else {
            return;
        };
        let p = relative(&s.layout, page, &s.view);
        if self.pen && s.capabilities().canvas_annotations {
            self.start_ink(id, page, e.position, cx);
            return;
        }
        if !s.capabilities().text_selection {
            return;
        }
        let (x, y) = ((x - p.x) / s.view.zoom(), (y - p.y) / s.view.zoom());
        s.selection.start = Some((page, x, y));
        s.selection.clicks = e.click_count;
        if e.click_count >= 2 {
            s.selection.end = Some((x, y));
            links::text(id, page, true, cx);
        } else {
            self.drag = Some(Drag::Select(e.position));
        }
    }
    pub fn selecting(&self, origin: Point<Pixels>, pos: Point<Pixels>, cx: &mut App) {
        let Some(id) = self.nav.reading() else { return };
        let (x, y) = self.local(pos, cx);
        let s = edit(cx, id);
        let Some((page, ..)) = s.selection.start else {
            return;
        };
        let first = s.selection.end.is_none();
        // 阈值只拦第一次；已经跨过死区再往回拖到起点，也能精确选中一个字。
        if first && !drag_started(origin, pos) {
            return;
        }
        let p = relative(&s.layout, page, &s.view);
        s.selection.end = Some(((x - p.x) / s.view.zoom(), (y - p.y) / s.view.zoom()));
        if first {
            links::text(id, page, true, cx)
        } else {
            s.select()
        }
    }
}
fn drag_started(a: Point<Pixels>, b: Point<Pixels>) -> bool {
    f32::from(b.x - a.x).hypot(f32::from(b.y - a.y)) >= 5.
}

fn nearest(
    text: &PageText,
    rotation: Rotation,
    size: PageMetrics,
    x: f64,
    y: f64,
) -> Option<(usize, f64)> {
    text.chars
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let b = c.bounds?;
            if c.ch.is_whitespace() || b.width <= 0. || b.height <= 0. {
                return None;
            }
            let r = rotation.rect(b, size);
            // 量到矩形边沿，而非到字心；大字号标题也能在笔画边缘命中。
            let dx = x - x.clamp(r.x, r.x + r.width);
            let dy = y - y.clamp(r.y, r.y + r.height);
            Some((i, dx * dx + dy * dy))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

/// PDF 字流有时缺少显式换行。按原页相邻字框判定折行/跨栏，旋转不改变阅读顺序。
fn text_unit(text: &PageText, index: usize, line: bool) -> Range<usize> {
    let chars = &text.chars;
    let span = |direction: isize| {
        let mut i = index;
        let mut prev = chars[i].bounds.unwrap();
        while let Some(j) = i.checked_add_signed(direction).filter(|&j| j < chars.len()) {
            let c = &chars[j];
            if matches!(c.ch, '\r' | '\n') {
                break;
            }
            if let Some(b) = c.bounds {
                let em = b.height.max(prev.height);
                let gap = (b.x - prev.x - prev.width).max(prev.x - b.x - b.width);
                let overlap = (b.y + b.height).min(prev.y + prev.height) - b.y.max(prev.y);
                if overlap < -0.12 * em || gap > 1.6 * em {
                    break;
                }
                prev = b;
            }
            i = j;
        }
        i
    };
    let range = span(-1)..span(1) + 1;
    if !line {
        // ICU 的词边界是 UTF-8 字节偏移，PDF 的序号是 Unicode 字符，不能直接当下标。
        // 词典分词器静态复用，避免每次双击选词重新加载词典。
        static SEGMENTER: std::sync::LazyLock<icu_segmenter::WordSegmenterBorrowed<'static>> =
            std::sync::LazyLock::new(|| {
                icu_segmenter::WordSegmenter::new_dictionary(Default::default())
            });
        let row = text.selection(range.clone()).unwrap();
        let mut prev = 0;
        let mut start = range.start;
        for end in SEGMENTER.segment_str(&row) {
            let stop = start + row[prev..end].chars().count();
            if index < stop {
                return start..stop;
            }
            prev = end;
            start = stop;
        }
    }
    range
}

impl DocumentSession {
    fn select(&mut self) {
        let sel = &self.selection;
        let (Some((page, x, y)), Some((ex, ey)), Some((n, text))) = (sel.start, sel.end, &sel.text)
        else {
            return;
        };
        if page != *n {
            return;
        }
        let hit = |x, y| {
            nearest(
                text,
                self.layout.rotation(page),
                self.meta.pages[page],
                x,
                y,
            )
        };
        let Some((a, distance)) = hit(x, y) else {
            return;
        };
        // 同时受页点和屏幕距离约束，高倍率下不会隔着半屏吸附。
        let tolerance = 18f64.min(18. / self.view.zoom());
        if distance > tolerance * tolerance {
            self.selection.clear();
            return;
        }
        let (range, reversed) = if sel.clicks >= 2 {
            (text_unit(text, a, sel.clicks >= 3), false)
        } else if let Some((b, _)) = hit(ex, ey) {
            (a.min(b)..a.max(b) + 1, a > b)
        } else {
            return;
        };
        if sel.range != range {
            self.selection.lines = text.ribbons(range.clone());
            self.selection.range = range;
        }
        self.selection.reversed = reversed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_cover_stands_alone_and_last_pair_is_complete() {
        let mut s = test_session();
        let prefs = WindowPrefs {
            page_layout: PageLayoutMode::Double,
            ..Default::default()
        };
        assert!(prefs.pictures.cover_page && prefs.double_cover_page);
        s.arrange(&prefs);
        assert_eq!(s.layout.spread_range(0), 0..1);
        assert_eq!(s.layout.spread_range(1), 1..3);
        assert_eq!(s.layout.spread_range(520), 519..521);
    }

    #[test]
    fn spread_changes_are_local_and_survive_reflow() {
        let mut a = test_session();
        let b = test_session();
        let c = WindowPrefs::default();
        for cmd in [
            Cmd::Layout(PageLayoutMode::Double),
            Cmd::Order(SpreadOrder::RightToLeft),
            Cmd::CoverPage,
        ] {
            a.change_spread(cmd, c.scroll_mode);
        }
        a.arrange(&c);
        assert!(a.layout.rtl());
        assert_ne!(a.layout.cover_page(), b.layout.cover_page());
        assert_eq!(b.spread, Spread::pages(&c));
        assert!(!b.layout.rtl());
    }
    #[test]
    fn spread_fit_hit_highlight_and_last_page_follow_the_same_paper() {
        let mut s = test_session();
        // 此用例显式使用 40+41 配对，不依赖默认封面策略。
        s.jump(41);
        let mut c = WindowPrefs {
            double_cover_page: false,
            page_layout: PageLayoutMode::Double,
            scroll_mode: ScrollMode::Paged,
            ..Default::default()
        };
        let mark = TextRect {
            x: 20.,
            y: 18.,
            width: 12.,
            height: 7.,
        };
        s.search.hits = vec![
            SearchMatch {
                page: 41,
                rects: vec![mark],
            },
            SearchMatch {
                page: 42,
                rects: vec![mark],
            },
        ];
        for order in [SpreadOrder::LeftToRight, SpreadOrder::RightToLeft] {
            c.spread_order = order;
            s.arrange(&c);
            assert_eq!(s.current(), 41);
            for gap in [0., 11.] {
                s.gap(gap);
                for _ in 0..4 {
                    s.fit(false);
                    let row = s.extent(s.view.zoom());
                    assert!((row.width - 868.).abs() < 1e-7);
                    assert!((row.y - s.view.scroll_y - (720. - row.height) / 2.).abs() < 1e-7);
                    for page in 40..42 {
                        let r = relative(&s.layout, page, &s.view);
                        assert_eq!(
                            s.hit_page(r.x + r.width / 2., r.y + r.height / 2.),
                            Some(page)
                        );
                    }
                    let mid = s.hit_page(450., 360.);
                    if gap > 0. {
                        assert_eq!(mid, None);
                    } else {
                        assert!(mid.is_some());
                    }
                    let marks =
                        s.highlights(&s.view, &annotations::Notes::default(), PaperKey::Original);
                    assert_eq!(marks.len(), 1);
                    assert_eq!(s.hit_page(marks[0].0.x, marks[0].0.y), Some(41));
                    assert!(
                        s.layers(&s.view, PaperKey::Original)
                            .iter()
                            .all(|(k, _)| (40..42).contains(&k.0.page))
                    );
                    s.rotate();
                }
            }
        }
        s.jump(519);
        assert!(s.step_page(true));
        assert_eq!(s.pages(&s.view), 520..521);
        assert!(!s.step_page(true));
        assert!(s.step_page(false));
        assert_eq!(s.current(), 518);
    }
    #[test]
    fn changing_order_keeps_the_enlarged_page_and_its_reading_line() {
        let mut s = test_session();
        // 此用例显式使用 40+41 配对，不依赖默认封面策略。
        let mut c = WindowPrefs {
            double_cover_page: false,
            page_layout: PageLayoutMode::Double,
            scroll_mode: ScrollMode::Paged,
            ..Default::default()
        };
        s.zoom(3.);
        s.jump(41);
        s.arrange(&c);
        s.pixels((80., 220.));
        let before = relative(&s.layout, 41, &s.view);
        c.spread_order = SpreadOrder::RightToLeft;
        s.arrange(&c);
        assert_eq!(relative(&s.layout, 41, &s.view), before);
        s.pixels((2200., 0.));
        assert_eq!(s.current(), 40);
        c.page_layout = PageLayoutMode::Single;
        s.arrange(&c);
        assert_eq!(s.current(), 40);
    }
    #[test]
    fn dead_zone_is_in_screen_pixels() {
        let origin = point(px(140.), px(210.));
        for (dx, dy, expected) in [
            (0., 0., false),
            (4.99, 0., false),
            (3., -3., false),
            (-3., 4., true),
            (0., 5., true),
        ] {
            assert_eq!(
                drag_started(origin, origin + point(px(dx), px(dy))),
                expected
            );
        }
    }
    #[test]
    fn whitespace_word_line_and_rotation() {
        let mut s = test_session();
        let text = PageText {
            chars: "中文，AsakoView!\n下一行"
                .chars()
                .enumerate()
                .map(|(i, ch)| CharBox {
                    ch,
                    bounds: Some(TextRect {
                        x: 40. + i as f64 * 10.,
                        y: 60.,
                        width: 9.,
                        height: 12.,
                    }),
                })
                .collect(),
        };
        s.selection.text = Some((0, text.into()));
        s.selection.start = Some((0, 10., 60.));
        s.selection.end = Some((90., 60.));
        s.select();
        assert!(s.selection.lines.is_empty());
        s.selection.clicks = 2;
        s.selection.end = Some((42., 60.));
        s.selection.start = Some((0, 42., 60.));
        s.select();
        assert_eq!(s.selection.range, 0..2);
        s.selection.start = Some((0, 90., 60.));
        s.select();
        assert_eq!(s.selection.range, 3..12);
        s.layout.rotate_all(Rotation::R90);
        s.selection.start = Some((0, 734., 90.));
        s.selection.clicks = 3;
        s.select();
        assert_eq!(s.selection.range, 0..13);
    }

    #[test]
    fn single_frame_drives_reading_line_layers_and_landing() {
        let mut s = test_session();
        s.zoom(4.);
        s.jump(40);
        // 位于第 40 页下半部；距离下一页不到两屏，不触发远距跳转的目的地收尾。
        s.view.scroll_y += 2200.;
        let from = s.view.clone();
        s.jump(41);
        s.animate_to(from);
        let eye = s.frame(Instant::now());
        assert_eq!(s.current_at(&eye), 40);
        assert_eq!(s.current(), 41);
        let layers = s.layers(&eye, PaperKey::Original);
        assert_eq!(layers[0].1, relative(&s.layout, 40, &eye));
        s.thumb_range = 38..42;
        s.rail_range = 40..46;
        let demand = s.demand(&eye, &layers, PaperKey::Original);
        assert_eq!(demand[0].1, Priority::VisibleBase);
        assert_eq!(demand[0].0.0.page, 40);
        assert!(
            demand
                .windows(2)
                .all(|pair| (pair[0].1 as usize) <= (pair[1].1 as usize))
        );
        assert!(
            demand
                .iter()
                .any(|(k, p)| *p == Priority::Landing && k.0.page == 41)
        );
        let thumbs: HashSet<_> = demand
            .iter()
            .filter(|(_, p)| *p == Priority::Thumbnail)
            .map(|(k, _)| k.0.page)
            .collect();
        assert_eq!(thumbs, (38..46).collect());
        let distances: Vec<_> = demand
            .iter()
            .filter(|(_, p)| *p == Priority::VisibleTile)
            .map(|(key, _)| {
                let r = layers.iter().find(|(k, _)| k == key).unwrap().1;
                (r.x + r.width / 2. - 450.).hypot(r.y + r.height / 2. - 360.)
            })
            .collect();
        assert!(distances.len() > 1 && distances.windows(2).all(|x| x[0] <= x[1]));
        s.zoom(0.1);
        s.jump(520);
        assert_eq!(s.current_at(&s.view), 520);
    }

    #[test]
    fn base_relay_prefers_neighbors_and_keeps_the_page_identity() {
        let s = test_session();
        let thumb = thumbnail(
            &s,
            0,
            PaperKey::preset(&AppConfig::default().paper(PaperId::Green).unwrap()),
        );
        let base = |layer| {
            Key(
                RasterKey { layer, ..thumb.0 },
                PaperKey::preset(&AppConfig::default().paper(PaperId::Green).unwrap()),
            )
        };
        let wanted = base(Layer::Base { long_edge: 720 });
        let sharp = base(Layer::DeviceBase(Level::device(0.91)));
        let fixed = base(Layer::Base { long_edge: 864 });
        let invalid = [
            thumb,
            wanted,
            Key(sharp.0, PaperKey::Original),
            Key(
                RasterKey { page: 1, ..sharp.0 },
                PaperKey::preset(&AppConfig::default().paper(PaperId::Green).unwrap()),
            ),
            Key(
                RasterKey {
                    rotation: Rotation::R90,
                    ..sharp.0
                },
                PaperKey::preset(&AppConfig::default().paper(PaperId::Green).unwrap()),
            ),
            Key(
                RasterKey {
                    document: DocumentId(9),
                    ..sharp.0
                },
                PaperKey::preset(&AppConfig::default().paper(PaperId::Green).unwrap()),
            ),
        ];
        let size = s.layout.size(0);
        let mut target = RasterTarget::default();
        let now = Instant::now();
        target.update(0.91, now);
        target.update(0.90, now);
        let relay = |cache: &[Key], key| relay_base(|k| cache.contains(k), key, size, &target);
        assert_eq!(relay(&invalid, wanted), None);
        assert_eq!(relay(&[fixed, sharp], wanted), Some(sharp));
        assert_eq!(relay(&[fixed, wanted], sharp), Some(wanted));
    }

    #[test]
    fn pdf_native_pixels_follow_zoom_and_dpi_without_enlarging_the_working_set() {
        let mut s = test_session();
        for dpi in [1., 1.25, 1.5, 2.] {
            s.dimensions.2 = dpi;
            for z in [0.9, 1., 1.125, 1.5, 2., 2.73, 3., 4.] {
                s.zoom(z);
                let scale = z * dpi;
                let layers = s.layers(&s.view, PaperKey::Original);
                let size = s.layout.size(40);
                let pixels = |layer: Layer| {
                    let r = layer.region(size).unwrap();
                    r.width * r.height
                };
                if size.height * scale <= f64::from(BASE_LONG_EDGE) {
                    let base = layers[0].0.0.layer;
                    assert_eq!(base, Layer::DeviceBase(Level::device(scale)));
                    assert!(
                        pixels(base)
                            <= pixels(Layer::Base {
                                long_edge: base_edge(z, size.height * scale, None)
                            })
                    );
                } else {
                    let mut count = 0;
                    for (k, _) in layers {
                        if let Layer::Detail(t) = k.0.layer {
                            count += 1;
                            assert_eq!(t.level.scale(), scale);
                            assert!(pixels(k.0.layer) <= TILE * TILE);
                        }
                    }
                    assert!(count > 0);
                }
            }
        }
        s.zoom(8.);
        assert_eq!(s.device_level(8.), None);
        s.zoom(1.);
        Arc::make_mut(&mut s.meta).kind = DocumentKind::Presentation;
        assert_eq!(s.device_level(1.), None);
    }

    #[test]
    fn changing_scale_reuses_tiers_until_the_target_settles() {
        let mut s = test_session();
        let start = Instant::now();
        assert!(!s.raster_target.update(1., start));
        let at = |ms| start + Duration::from_millis(ms);
        s.zoom(1.25);
        for ms in [10, 30, 50] {
            assert!(s.raster_target.update(1. + ms as f64 * 0.005, at(ms)));
            assert!(matches!(s.base(40, 1.25), Layer::Base { .. }));
        }
        assert!(s.raster_target.update(1.25, at(110)));
        assert!(!s.raster_target.update(1.25, at(130)));
        assert_eq!(s.device_level(1.25), Some(Level::device(1.25)));
        assert_eq!(s.device_level(1.23), None, "中间帧不能每帧建新纹理");
    }

    #[test]
    fn device_grid_snaps_once_including_half_pixel_and_partial_edges() {
        for dpi in [1., 1.25, 1.5, 1.75, 2.] {
            let page = Bounds::new(
                point(px(-123.5 / dpi), px(-511.5 / dpi)),
                size(px(700.), px(800.)),
            );
            let pixel = |x| (f32::from(x) * dpi).round() as i32;
            let a = device_bounds(page, (0, 0), dpi, 512, 512);
            let b = device_bounds(page, (1, 1), dpi, 105, 305);
            assert_eq!(pixel(a.right()), pixel(b.left()));
            assert_eq!(pixel(a.bottom()), pixel(b.top()));
            assert_eq!(pixel(b.right()) - pixel(b.left()), 105);
            assert_eq!(pixel(b.bottom()) - pixel(b.top()), 305);
        }
    }

    #[test]
    fn relay_reprojects_nearest_level_and_rejects_foreign_pixels() {
        let s = test_session();
        let size = s.layout.size(40);
        let page = TextRect {
            x: -440.5,
            y: -82.75,
            width: 2400.,
            height: 3200.,
        };
        let tile = |scale, col| {
            Key(
                RasterKey {
                    document: s.meta.id,
                    page: 40,
                    rotation: Rotation::R0,
                    layer: Layer::Detail(Tile {
                        level: Level::for_scale(scale),
                        row: 0,
                        col,
                    }),
                },
                PaperKey::Original,
            )
        };
        let missing = tile(4., 1);
        let clip = detail_rect(page, missing.0.layer.region(size).unwrap(), 4.);
        let k = tile(2.5, 0);
        let neighbor = tile(2.5, 1);
        let invalid = [
            Key(
                k.0,
                PaperKey::preset(&AppConfig::default().paper(PaperId::Green).unwrap()),
            ),
            Key(RasterKey { page: 41, ..k.0 }, PaperKey::Original),
            Key(
                RasterKey {
                    document: DocumentId(7),
                    ..k.0
                },
                PaperKey::Original,
            ),
            Key(
                RasterKey {
                    rotation: Rotation::R90,
                    ..k.0
                },
                PaperKey::Original,
            ),
            tile(2.5, 2),
        ];
        let mut relay = Relay::default();
        relay.load(invalid.into_iter(), missing, size, page, page, 4.);
        assert!(relay.covering(clip).next().is_none());
        relay.load(
            [tile(2., 0), k, neighbor, tile(4., 0)].into_iter(),
            missing,
            size,
            page,
            page,
            4.,
        );
        let pieces: Vec<_> = relay.covering(clip).collect();
        assert_eq!(pieces.len(), 2);
        assert_eq!((pieces[0].0, pieces[1].0), (k, neighbor));
        assert_eq!(pieces[0].1.x, page.x);
        assert_eq!(pieces[0].1.x + pieces[0].1.width, pieces[1].1.x);
        assert!((pieces[1].1.x - page.x - 512. * 2f64.sqrt()).abs() < 1e-9);
    }
}
