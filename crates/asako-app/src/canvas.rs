//! 连续阅读绘制。所有布局计算保持 f64，到减去滚动偏移之后才转为 GPUI 逻辑像素。
//! 物理 DPI 只影响瓦片层级；每一对相邻瓦片共享同一条边，而不是分别四舍五入宽度。
use super::*;
use gpui::{BoxShadow, MouseDownEvent, ScrollDelta, ScrollEvent, TouchPhase, canvas, fill};
use std::ops::Range;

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
pub fn thumbnail(s: &DocumentSession, page: usize, night: bool) -> Key {
    let size = s.layout.size(page);
    let long_edge = (220. * (size.height / size.width).max(1.))
        .round()
        .min(1440.) as u32;
    Key(
        RasterKey {
            document: s.meta.id,
            page,
            rotation: s.layout.rotation(page),
            layer: Layer::Base { long_edge },
        },
        night,
    )
}
impl DocumentSession {
    /// 以视口上部的阅读线为准。缩小到一屏多页时，跳到第 n 页后不会误报成 n+3。
    pub fn current(&self) -> usize {
        if let Some(page) = self.destination {
            return page;
        }
        let z = self.view.zoom();
        let first = self
            .layout
            .visible(self.view.scroll_y, self.dimensions.1, z)
            .start
            .min(self.meta.pages.len() - 1);
        let offset = (self.layout.size(first).height * z * 0.45).min(self.dimensions.1 * 0.35);
        self.layout
            .visible(self.view.scroll_y + offset, 1., z)
            .start
            .min(self.meta.pages.len() - 1)
    }
    pub fn constrain(&mut self) {
        let (w, h, _) = self.dimensions;
        let b = self.layout.bounds(self.view.zoom());
        let limit = |p: f64, length: f64, screen: f64| {
            let (min, span) = motion::limits(length, screen);
            p.clamp(min, min + span)
        };
        self.view.scroll_x = if self.free_anchor {
            limit(self.view.scroll_x, b.width, w)
        } else {
            motion::horizontal(self.view.scroll_x, b.width, w)
        };
        self.view.scroll_y = limit(self.view.scroll_y, b.height, h);
    }
    pub fn jump(&mut self, page: usize) {
        let page = page.min(self.meta.pages.len() - 1);
        self.destination = Some(page);
        let r = self.layout.page_rect(page, self.view.zoom());
        self.view.scroll_y = r.y - 10.;
        self.view.scroll_x = r.x + (r.width - self.dimensions.0).min(0.) * 0.5;
        self.constrain();
    }
    pub fn fit(&mut self, width: bool) {
        let i = self.current();
        let p = self.layout.size(i);
        let (w, h, _) = self.dimensions;
        let z = (w - 32.) / p.width;
        self.view.zoom_at(
            &self.layout,
            (0., 0.),
            if width {
                z
            } else {
                z.min((h - 24.) / p.height)
            },
        );
        self.jump(i);
    }
    pub fn zoom(&mut self, z: f64) {
        self.destination = None;
        let (w, h, _) = self.dimensions;
        self.view.zoom_at(&self.layout, (w / 2., h / 2.), z);
        self.constrain();
    }
    pub fn rotate(&mut self) {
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
        let new = self.layout.page_rect(i, self.view.zoom());
        self.view.scroll_x = new.x + (1. - y.clamp(0., 1.)) * new.width - w / 2.;
        self.view.scroll_y = new.y + x.clamp(0., 1.) * new.height - h / 2.;
        self.constrain();
        self.invalidate_thumbs();
    }
    pub fn gap(&mut self, gap: f64) {
        let i = self.current();
        let top = self.layout.page_rect(i, self.view.zoom()).y;
        self.layout.set_gap(gap);
        self.view.scroll_y += self.layout.page_rect(i, self.view.zoom()).y - top;
        self.advance();
        self.stop_input();
        self.constrain();
    }
    fn pages(&self, v: &ViewportState) -> Range<usize> {
        self.layout.visible(v.scroll_y, self.dimensions.1, v.zoom())
    }
    fn layers(&self, v: &ViewportState, night: bool) -> Vec<(Key, TextRect)> {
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
                layer: Layer::Base {
                    long_edge: BASE_LONG_EDGE,
                },
            };
            layers.push((Key(key, night), r));
            let visible = TextRect {
                x: -r.x / z,
                y: -r.y / z,
                width: w / z,
                height: h / z,
            };
            for tile in visible_tiles(size, visible, z * dpi) {
                let layer = Layer::Detail(tile);
                if let Some(region) = layer.region(size) {
                    layers.push((
                        Key(RasterKey { layer, ..key }, night),
                        detail_rect(r, region, z),
                    ));
                }
            }
        }
        layers
    }
    /// 先把原页字框变换到旋转后的逻辑页，再乘倍率。搜索和划词共用这一条路径。
    fn highlights(&self, v: &ViewportState, notes: &annotations::Notes) -> Vec<(TextRect, u32)> {
        let mut result = vec![];
        let pages = self.pages(v);
        let mut add = |page, r, color| {
            let origin = relative(&self.layout, page, v);
            let b = self.layout.rotation(page).rect(r, self.meta.pages[page]);
            result.push((
                TextRect {
                    x: origin.x + b.x * v.zoom(),
                    y: origin.y + b.y * v.zoom(),
                    width: b.width * v.zoom(),
                    height: b.height * v.zoom(),
                },
                color,
            ));
        };
        annotations::paint_marks(notes.list(&self.meta), pages.clone(), v.zoom(), &mut add);
        let hits = &self.search.hits;
        let start = hits.partition_point(|hit| hit.page < pages.start);
        for (i, hit) in hits
            .iter()
            .enumerate()
            .skip(start)
            .take_while(|(_, m)| m.page < pages.end)
        {
            for r in &hit.rects {
                add(
                    hit.page,
                    *r,
                    if i == self.search.index {
                        0xf587407f
                    } else {
                        0xf5c84c65
                    },
                );
            }
        }
        if let Some((page, _)) = &self.selection.text
            && pages.contains(page)
        {
            for &r in &self.selection.lines {
                add(*page, r, 0x68b2e85e);
            }
        }
        result
    }
}
/// 在事件与光栅结果驱动下绘制，无动画时不跑空循环。
fn paint(
    id: TabId,
    now: Instant,
    progress: bool,
    sliding: bool,
    area: Bounds<Pixels>,
    w: &mut Window,
    cx: &mut App,
) {
    if !app(cx).sessions.contains_key(&id) {
        return;
    }
    let night = app(cx).config.dark_invert;
    let gap = app(cx).config.page_gap;
    let dims = (
        f32::from(area.size.width) as f64,
        f32::from(area.size.height) as f64,
        w.scale_factor() as f64,
    );
    let s = edit(cx, id);
    if s.dimensions != dims {
        // 两侧栏滑动时只改变可见宽度，不改变瓦片坐标或采样倍率。
        // 沿用在途请求，避免每一帧作废、重发同一批高清图；动画已负责调度下一帧。
        let width_only = sliding && dims.1 == s.dimensions.1 && dims.2 == s.dimensions.2;
        s.dimensions = dims;
        s.constrain();
        if !width_only {
            s.advance();
            let owner = s.owner;
            cx.notify(owner);
        }
    }
    let s = edit(cx, id);
    let v = s.frame(now);
    if s.motion.is_some() {
        w.request_animation_frame();
    }
    let mut layers = s.layers(&s.view, night);
    let pages = s.pages(&s.view);
    let mut prefetch = vec![];
    for page in pages.start.saturating_sub(2)..(pages.end + 2).min(s.meta.pages.len()) {
        if !pages.contains(&page) {
            prefetch.push(Key(
                RasterKey {
                    document: s.meta.id,
                    page,
                    rotation: s.layout.rotation(page),
                    layer: Layer::Base {
                        long_edge: BASE_LONG_EDGE,
                    },
                },
                night,
            ));
        }
    }
    // 先发目标的高清请求；图像到达前仍可按任意倍率绘制同页的整页底图。
    for (key, _) in layers.iter().rev() {
        request(
            id,
            *key,
            if matches!(key.0.layer, Layer::Detail(_)) {
                Priority::VisibleTile
            } else {
                Priority::VisibleBase
            },
            cx,
        );
    }
    for key in prefetch {
        request(id, key, Priority::Prefetch, cx);
    }
    // 两个虚拟列表在布局阶段只公布窗口，统一在高清目标之后派发；
    // 共享代次与键，避免一边滚动取消另一边的请求，也不会重复渲染交集。
    let s = doc(cx, id);
    for i in s.thumb_range.clone().chain(s.rail_range.clone()) {
        let key = thumbnail(doc(cx, id), i, night);
        request(id, key, Priority::Thumbnail, cx);
    }
    let s = doc(cx, id);
    if s.motion.is_some() {
        layers = s.layers(&v, night);
    }
    let highlights = s.highlights(&v, &app(cx).notes);
    let mut painted = vec![];
    let mut frame = vec![];
    for (mut key, r) in layers {
        let base = matches!(key.0.layer, Layer::Base { .. });
        let mut image = state(cx).cache.lru.get(&key).cloned();
        if image.is_none() && base {
            // 反色转换异步完成之前沿用原图；有缩略图时也可充当最低分辨率兜底。
            for fallback in [
                Key(key.0, !night),
                thumbnail(doc(cx, id), key.0.page, night),
            ] {
                if let Some(img) = state(cx).cache.lru.get(&fallback) {
                    key = fallback;
                    image = Some(img.clone());
                    break;
                }
            }
        }
        if let Some(img) = image {
            painted.push((img, r, base));
            frame.push((key, r));
        }
    }
    // 跨越预取带的大跳转只冻结最后一张可用帧，不持有额外 Arc，不能绕开 LRU 预算。
    if painted.is_empty() {
        for (k, r) in doc(cx, id).last_frame.clone() {
            if let Some(img) = state(cx).cache.lru.get(&k) {
                painted.push((img.clone(), r, false));
            }
        }
    } else {
        edit(cx, id).last_frame = frame;
    }
    for (img, r, base) in painted {
        let b = bounds(r, area.origin);
        if base && gap > 0. {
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
        if let Err(e) = w.paint_image(b, b, Default::default(), img, 0, false) {
            eprintln!("图集绘制失败：{e}");
        }
    }
    for (r, color) in highlights {
        w.paint_quad(fill(bounds(r, area.origin), rgba(color)));
    }
    ink::paint(doc(cx, id), &v, area, w, cx);
    // 以实际显示帧而非输入目标计算，和滚动条共享整书像素行程；不另开动画或命中层。
    if progress {
        let s = doc(cx, id);
        let (min, span) = motion::limits(s.layout.bounds(v.zoom()).height, s.dimensions.1);
        let fraction = if span > 0. {
            ((v.scroll_y - min) / span).clamp(0., 1.) as f32
        } else {
            1.
        };
        let band = Bounds::new(area.origin, size(area.size.width * fraction, px(2.)));
        w.paint_quad(fill(
            band,
            gpui::Rgba {
                a: 0.8,
                ..theme(cx).accent
            },
        ));
    }
}

impl WorkspaceWindow {
    pub fn reader(&self, id: TabId, now: Instant, cx: &Context<Self>) -> Div {
        // 布局阶段的便签与稍后 paint 中的纸面、墨迹共用同一帧采样时刻。
        let sliding = self.ui.drawer.running() || self.ui.rail.running();
        let progress = !self.clean && app(cx).config.toolbar != BarPolicy::Hidden;
        let cursor = if matches!(self.drag, Some(Drag::Pan(_))) {
            CursorStyle::ClosedHand
        } else if self.hand || self.space {
            CursorStyle::OpenHand
        } else if self.pen {
            CursorStyle::Crosshair
        } else {
            CursorStyle::IBeam
        };
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .cursor(cursor)
            .on_scroll(cx.listener(Self::wheel))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::begin_drag))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::begin_drag))
            .child(
                canvas(
                    |_, _, _| (),
                    move |b, _, w, cx| paint(id, now, progress, sliding, b, w, cx),
                )
                .size_full(),
            )
            .children(self.note_pins(id, now, cx))
    }
    pub fn local(&self, p: Point<Pixels>, cx: &App) -> (f64, f64) {
        (
            (f32::from(p.x) - self.sidebar_width()) as f64,
            (f32::from(p.y) - self.header(cx)) as f64,
        )
    }
    pub fn wheel(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else { return };
        if self.drag.is_some() {
            return;
        }
        let zooming = !e.modifiers.shift && (e.modifiers.control ^ app(cx).config.swap_wheel_zoom);
        let cursor = self.local(e.position, cx);
        let s = edit(cx, id);
        let now = Instant::now();
        let before = s.view.clone();
        let axes = |x: f64, y: f64| {
            if e.modifiers.shift && x == 0. {
                (-y, 0.)
            } else {
                (-x, -y)
            }
        };
        if zooming {
            let dy = match e.delta {
                ScrollDelta::Lines(d) => motion::notches(d.y, false) * 72.,
                ScrollDelta::Pixels(d) => f32::from(d.y) as f64,
            };
            s.zoom_wheel(cursor, dy, now);
        } else {
            match e.delta {
                ScrollDelta::Lines(d) => {
                    let (x, y) = axes(d.x.into(), d.y.into());
                    let scale = motion::notches(1., x != 0.);
                    s.roll((x * scale, y * scale), now);
                }
                ScrollDelta::Pixels(d) => {
                    // 精确像素流不经过加速器、不叠加上帧尾速，手指移动多少纸面就跟多少。
                    if e.touch_phase == TouchPhase::Started || s.motion.is_some() {
                        s.brake(now);
                        s.track(now);
                    }
                    if e.touch_phase == TouchPhase::Cancelled {
                        s.stop_input();
                    } else {
                        let delta = axes(f32::from(d.x).into(), f32::from(d.y).into());
                        if delta != (0., 0.) {
                            s.direct(delta, now);
                        }
                        if e.touch_phase == TouchPhase::Ended {
                            s.release(now, true);
                        }
                    }
                }
            }
        }
        if s.view != before {
            s.advance();
            state(cx).remember(id);
            cx.notify();
        }
    }
    fn begin_drag(&mut self, e: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else { return };
        self.modal = Modal::None;
        self.drag = None;
        let (x, y) = self.local(e.position, cx);
        let now = Instant::now();
        edit(cx, id).brake(now);
        state(cx).remember(id);
        cx.notify();
        let s = edit(cx, id);
        if self.hand || self.space || e.button == MouseButton::Middle {
            s.track(now);
            self.drag = Some(Drag::Pan(e.position));
            return;
        }
        s.selection.clear();
        let page = s
            .layout
            .visible(y + s.view.scroll_y, 1., s.view.zoom())
            .start;
        if page >= s.meta.pages.len() {
            return;
        }
        let p = relative(&s.layout, page, &s.view);
        // 页外空白和装订缝均不参与命中，防止贴边点按吸到另一页。
        if !(p.x..=p.x + p.width).contains(&x) || !(p.y..=p.y + p.height).contains(&y) {
            return;
        }
        if self.pen {
            self.start_ink(id, page, e.position, cx);
            return;
        }
        let (x, y) = ((x - p.x) / s.view.zoom(), (y - p.y) / s.view.zoom());
        s.selection.start = Some((page, x, y));
        s.selection.clicks = e.click_count;
        if e.click_count >= 2 {
            s.selection.end = Some((x, y));
            resolve_text(id, page, cx);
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
            resolve_text(id, page, cx)
        } else {
            s.select()
        }
    }
}
fn drag_started(a: Point<Pixels>, b: Point<Pixels>) -> bool {
    f32::from(b.x - a.x).hypot(f32::from(b.y - a.y)) >= 5.
}
/// 单击不发起文字层提取。异步回包只解析仍然有效的手势，松手后也可完成慢页划词。
fn resolve_text(id: TabId, page: usize, cx: &mut App) {
    let s = edit(cx, id);
    if s.selection.text.as_ref().is_some_and(|a| a.0 == page) {
        s.select();
        return;
    }
    let book = s.meta.id;
    let rx = app(cx).engine.as_ref().unwrap().page_text(book, page);
    cx.spawn(async move |cx| {
        if let Ok(Ok(text)) = rx.recv().await {
            cx.update(|cx| {
                if let Some(s) = state(cx).sessions.get_mut(&id)
                    && s.selection.start.is_some_and(|p| p.0 == page)
                    && s.selection.end.is_some()
                {
                    s.selection.text = Some((page, text));
                    s.select();
                    let owner = s.owner;
                    cx.notify(owner);
                }
            });
        }
    })
    .detach();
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
        let row = text.selection(range.clone()).unwrap();
        let segmenter = icu_segmenter::WordSegmenter::new_dictionary(Default::default());
        let mut prev = 0;
        let mut start = range.start;
        for end in segmenter.segment_str(&row) {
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
        let range = if sel.clicks >= 2 {
            text_unit(text, a, sel.clicks >= 3)
        } else if let Some((b, _)) = hit(ex, ey) {
            a.min(b)..a.max(b) + 1
        } else {
            return;
        };
        if sel.range != range {
            self.selection.lines = text.ribbons(range.clone());
            self.selection.range = range;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        s.selection.text = Some((0, text));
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
}
