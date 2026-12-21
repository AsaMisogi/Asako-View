//! 连续阅读绘制。所有布局计算保持 f64，到减去滚动偏移之后才转为 GPUI 逻辑像素。
//! 物理 DPI 只影响瓦片层级；每一对相邻瓦片共享同一条边，而不是分别四舍五入宽度。
use super::*;
use gpui::{BoxShadow, MouseDownEvent, ScrollEvent, canvas, fill};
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
            if length <= screen {
                (length - screen) * 0.5
            } else {
                p.clamp(-12., length - screen + 12.)
            }
        };
        self.view.scroll_x = limit(self.view.scroll_x, b.width, w);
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
        self.motion = None;
        self.constrain();
    }
    /// 目标视口即时生效，动画只改变采样位置，不给每个中间倍率发一批光栅请求。
    /// 两次输入之间以当前显示值重新起步，避免快速反向滚动产生台阶。
    pub fn displayed(&self) -> ViewportState {
        let Some((start, time)) = &self.motion else {
            return self.view.clone();
        };
        let u = (time.elapsed().as_secs_f64() / 0.105).min(1.);
        let t = 1. - (1. - u).powi(3);
        let mut v = start.clone();
        v.zoom_at(
            &self.layout,
            (0., 0.),
            start.zoom() + (self.view.zoom() - start.zoom()) * t,
        );
        v.scroll_x = start.scroll_x + (self.view.scroll_x - start.scroll_x) * t;
        v.scroll_y = start.scroll_y + (self.view.scroll_y - start.scroll_y) * t;
        v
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
fn paint(id: TabId, area: Bounds<Pixels>, w: &mut Window, cx: &mut App) {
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
        s.dimensions = dims;
        s.constrain();
        edit(cx, id).advance();
        cx.notify(doc(cx, id).owner);
    }
    let s = edit(cx, id);
    if s.motion
        .as_ref()
        .is_some_and(|(_, time)| time.elapsed() >= Duration::from_millis(105))
    {
        s.motion = None;
    }
    if s.motion.is_some() {
        w.request_animation_frame();
    }
    let v = s.displayed();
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
}

impl WorkspaceWindow {
    pub fn reader(&self, id: TabId, cx: &Context<Self>) -> Div {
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
            .child(canvas(|_, _, _| (), move |b, _, w, cx| paint(id, b, w, cx)).size_full())
            .children(self.note_pins(id, cx))
    }
    pub fn local(&self, p: Point<Pixels>, cx: &App) -> (f64, f64) {
        (
            (f32::from(p.x) - self.sidebar_width()) as f64,
            (f32::from(p.y) - self.header(cx)) as f64,
        )
    }
    fn wheel(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.active else { return };
        let swapped = app(cx).config.swap_wheel_zoom;
        let cursor = self.local(e.position, cx);
        let s = edit(cx, id);
        let start = s.displayed();
        let d = e.delta.pixel_delta(px(24.));
        let zooming = !e.modifiers.shift && (e.modifiers.control ^ swapped);
        let x = cursor.0 + s.view.scroll_x;
        let in_book = (0.0..=s.layout.bounds(s.view.zoom()).width).contains(&x);
        s.destination = None;
        s.view.wheel(
            &s.layout,
            cursor,
            (f32::from(d.x) as f64, f32::from(d.y) as f64),
            e.modifiers.control,
            e.modifiers.shift,
            swapped,
        );
        // 窄页也以字为锚，而非每一小步都重新居中。纵向滚动不应把刚锚定的字弹回去。
        let anchored_x = s.view.scroll_x;
        s.constrain();
        if (zooming && in_book) || (!zooming && !e.modifiers.shift && d.x == px(0.)) {
            s.view.scroll_x = anchored_x;
        }
        s.motion = matches!(e.delta, gpui::ScrollDelta::Lines(_)).then(|| (start, Instant::now()));
        s.advance();
        state(cx).remember(id);
        cx.notify();
    }
    fn begin_drag(&mut self, e: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.active else { return };
        self.modal = Modal::None;
        let (x, y) = self.local(e.position, cx);
        let s = edit(cx, id);
        s.view = s.displayed();
        s.motion = None;
        s.advance();
        if self.hand || self.space || e.button == MouseButton::Middle {
            self.drag = Some(Drag::Pan(e.position));
        } else {
            let page = s
                .layout
                .visible(y + s.view.scroll_y, 1., s.view.zoom())
                .start;
            s.selection.clear();
            if page >= s.meta.pages.len() {
                return;
            }
            let p = relative(&s.layout, page, &s.view);
            let (x, y) = ((x - p.x) / s.view.zoom(), (y - p.y) / s.view.zoom());
            if self.pen {
                if (0.0..=p.width / s.view.zoom()).contains(&x)
                    && (0.0..=p.height / s.view.zoom()).contains(&y)
                {
                    self.start_ink(id, page, e.position, cx);
                }
                return;
            }
            self.drag = Some(Drag::Select);
            s.selection.start = Some((page, x, y));
            s.selection.end = None;
            if s.selection.text.as_ref().map(|a| a.0) != Some(page) {
                let book = s.meta.id;
                let rx = app(cx).engine.as_ref().unwrap().page_text(book, page);
                cx.spawn(async move |_, cx| {
                    if let Ok(Ok(text)) = rx.recv().await {
                        cx.update(|cx| {
                            if let Some(s) = state(cx).sessions.get_mut(&id)
                                && s.selection.start.is_some_and(|p| p.0 == page)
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
        }
        cx.notify();
    }
    pub fn selecting(&self, pos: Point<Pixels>, cx: &mut App) {
        let Some(id) = self.active else { return };
        let (x, y) = self.local(pos, cx);
        let s = edit(cx, id);
        let Some((page, ..)) = s.selection.start else {
            return;
        };
        let p = relative(&s.layout, page, &s.view);
        s.selection.end = Some(((x - p.x) / s.view.zoom(), (y - p.y) / s.view.zoom()));
        s.select();
    }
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
        let nearest = |x: f64, y: f64| {
            text.chars
                .iter()
                .enumerate()
                .filter_map(|(i, c)| {
                    let r = self
                        .layout
                        .rotation(page)
                        .rect(c.bounds?, self.meta.pages[page]);
                    let dist = (x - r.x - r.width / 2.).powi(2) + (y - r.y - r.height / 2.).powi(2);
                    Some((i, dist))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|v| v.0)
        };
        if let (Some(a), Some(b)) = (nearest(x, y), nearest(ex, ey)) {
            let range = a.min(b)..a.max(b) + 1;
            if sel.range != range {
                self.selection.lines = text.ribbons(range.clone());
                self.selection.range = range;
            }
        }
    }
}
