//! 只缓存视口附近的合成块。缩小时按二倍级选档，放大一律复用原像素级。
//! 内容版本与可见帧分开：同一笔里 revision 不变，不能用历史号判断结果是否仍有效。
use super::*;
use compose::PixelRect;
use engine::raster::{BLOCK, TileKey};
use geometry::CanvasTransform;

const TILE: u32 = 384;
pub(super) fn grid() -> engine::TileGrid {
    engine::TileGrid::new(TILE, 2).unwrap()
}

#[derive(Default)]
struct Slot {
    image: Option<Image>,
    want: u64,
    presented: u64,
    inflight: Option<(u64, Arc<()>)>,
    // 原子组成员的下一版永远先放在后台。尚未上传 GPU 的纹理可直接丢弃。
    staged: Option<Image>,
    grouped: bool,
    failed: bool,
    seen: u64,
}
impl Slot {
    fn touch(&mut self, epoch: u64, group: bool) {
        self.want = epoch;
        self.grouped |= group;
        self.staged = None;
        self.failed = false;
    }
    fn stale(&self) -> bool {
        self.image.is_none() || self.presented != self.want
    }
    fn land(&mut self, epoch: u64, token: &std::sync::Weak<()>) -> bool {
        if !self
            .inflight
            .as_ref()
            .is_some_and(|(n, t)| *n == epoch && token.ptr_eq(&Arc::downgrade(t)))
        {
            return false;
        }
        self.inflight = None;
        self.want == epoch
    }
    fn install(&mut self, image: Image) -> Option<Image> {
        self.presented = self.want;
        self.grouped = false;
        self.image.replace(image)
    }
}

/// 换倍率或旋转时将上一幅已完成的可见块按新矩阵重投影。只转移纹理所有权，
/// 不复制像素；新一帧齐备立即释放。合成中途的半帧不覆盖完整底帧。
struct Backdrop {
    transform: CanvasTransform,
    blocks: Vec<(Area, Image)>,
}
impl Backdrop {
    fn paint(&self, s: &Stage, w: &mut Window) {
        let to = s.transform.unwrap().forward;
        let map = |p| to.map(self.transform.inverse.map(p));
        let (x, y) = map((0., 0.));
        let (a, c) = map((1., 0.));
        let (b, d) = map((0., 1.));
        let dpi = w.scale_factor();
        let z = s.zoom;
        let transformation = gpui::TransformationMatrix {
            rotation_scale: [
                [(a - x) as f32 * z, (b - x) as f32 * z],
                [(c - y) as f32 * z, (d - y) as f32 * z],
            ],
            translation: [
                f32::from(s.frame.origin.x) * dpi + x as f32 * z,
                f32::from(s.frame.origin.y) * dpi + y as f32 * z,
            ],
        };
        let opt = gpui::ImagePaintOptions {
            transformation,
            sampling: gpui::ImageSamplingMode::Bilinear,
        };
        for (r, image) in &self.blocks {
            let pt = |x: f64, y: f64| point(px(x as f32 / dpi), px(y as f32 / dpi));
            let b = Bounds::from_corners(pt(r.x, r.y), pt(r.right(), r.bottom()));
            let _ =
                w.paint_image_with_options(b, b, Default::default(), image.clone(), 0, false, opt);
        }
    }
}
#[derive(Default)]
pub(super) struct Cache {
    backdrop: Option<Backdrop>,
    slots: HashMap<TileKey, Slot>,
    pub(super) scale: f64,
    dims: Dimensions,
    transform: Option<CanvasTransform>,
    frame: u64,
    pub(super) epoch: u64,
    pub(super) proxy: Option<transform::Scene>,
    pub(super) retired: Vec<Image>,
    atomic: bool,
    slider_job: Option<Arc<()>>,
    slider_shown: Option<u64>,
    clear: bool,
    pub ready: bool,
}

impl Cache {
    pub fn release(mut self, cx: &mut App) {
        self.drop_proxy();
        for i in self.retired {
            cx.drop_image(i, None);
        }
        if let Some(bg) = self.backdrop {
            for (_, i) in bg.blocks {
                cx.drop_image(i, None);
            }
        }
        for i in self.slots.into_values().filter_map(|s| s.image) {
            cx.drop_image(i, None);
        }
    }
    pub(super) fn drop_proxy(&mut self) {
        if let Some(scene) = self.proxy.take() {
            scene.retire(&mut self.retired)
        }
    }
    pub(super) fn cancel_slider(&mut self) {
        self.slider_job = None;
        self.slider_shown = None;
        self.drop_proxy();
    }
    pub fn invalidate(&mut self) {
        self.epoch += 1;
        self.drop_proxy();
        self.slider_job = None;
        self.slider_shown = None;
        self.clear = true;
        self.ready = false;
    }
    fn all(&mut self) {
        self.ready = false;
        for v in self.slots.values_mut() {
            v.touch(self.epoch, self.atomic);
        }
    }
    pub fn stroke(&mut self, d: &EditDocument, id: LayerId, keys: &[TileKey]) {
        if self.slots.is_empty() || keys.is_empty() {
            return;
        }
        let Ok(regions) = grid().dirty_tiles(d, id, keys, self.scale) else {
            self.all();
            return;
        };
        self.regions(regions);
    }
    pub fn span_regions(
        scale: f64,
        d: &EditDocument,
        id: LayerId,
        spans: &[engine::raster::Span],
    ) -> Result<Vec<PixelRect>> {
        if spans.is_empty() {
            return Ok(vec![]);
        }
        // 仅投影本段实际改变的行带；同一稀疏块合成一个紧框，不把整块误当笔尖。
        let mut blocks: HashMap<TileKey, Area> = HashMap::default();
        for span in spans {
            blocks
                .entry(span.key)
                .and_modify(|r: &mut Area| *r = transform::union(*r, span.rect()))
                .or_insert(span.rect());
        }
        let index = d
            .layers()
            .iter()
            .position(|l| l.id() == id)
            .context(tr("请先选择图层"))?;
        grid().dirty_regions(d, blocks.into_values().map(|r| (index, r)), scale)
    }
    pub fn regions(&mut self, regions: Vec<PixelRect>) {
        if !self.atomic {
            self.epoch += 1;
        }
        for r in regions {
            if let Some(v) = self.slots.get_mut(&(r.x, r.y)) {
                v.touch(self.epoch, self.atomic);
                self.ready = false;
            }
        }
    }
    /// 旧、新包围盒都要标脏，否则拖动对象会在原位留下影子。滤镜依赖由内核向上扩散。
    fn layer(&mut self, d: &EditDocument, l: &Layer) {
        if !l.visible() || l.opacity() == 0. {
            return;
        }
        let bounds = match l.kind() {
            LayerKind::Text(_) => l.text_layout().ok().map(|t| t.bounds),
            LayerKind::Bitmap(b) => Some(b.bounds()),
            LayerKind::Shape(s) => Some(s.bounds()),
            LayerKind::Effect(e) => e.mask.bounds(),
            LayerKind::Paint => None,
            LayerKind::Background | LayerKind::Adjustment(_) => return self.all(),
        };
        let mut keys: Vec<_> = l.raster().tile_keys().collect();
        if let Some(r) = bounds.and_then(|r| PixelRect::clipped(r, d.dimensions())) {
            for y in r.y / BLOCK..(r.y + r.h).div_ceil(BLOCK) {
                for x in r.x / BLOCK..(r.x + r.w).div_ceil(BLOCK) {
                    keys.push((x, y));
                }
            }
        }
        self.stroke(d, l.id(), &keys)
    }
    pub fn changed(&mut self, old: Option<&EditDocument>, new: &EditDocument) {
        self.epoch += 1;
        if self.slider_shown.is_none() {
            self.drop_proxy();
        }
        self.atomic = true;
        self.diff(old, new);
        self.atomic = false;
    }
    fn diff(&mut self, old: Option<&EditDocument>, new: &EditDocument) {
        let Some(old) = old else {
            self.invalidate();
            return;
        };
        if old.composition != new.composition {
            self.all();
            return;
        }
        for i in 0..old.layers().len().max(new.layers().len()) {
            let (a, b) = (old.layers().get(i), new.layers().get(i));
            if let (Some(a), Some(b)) = (a, b) {
                if a.same_pixels(b) {
                    continue;
                }
                // 同一图层仅有稀疏笔迹变化时，撤销擦除不能重绘整张背景。
                // 贴图移动、显隐、顺序及透明度变化仍需要旧新包围盒的并集。
                if a.id() == b.id() && a.opacity() == b.opacity() && a.visible() == b.visible() {
                    let same_base = match (a.kind(), b.kind()) {
                        (LayerKind::Paint, LayerKind::Paint)
                        | (LayerKind::Background, LayerKind::Background) => true,
                        (LayerKind::Bitmap(x), LayerKind::Bitmap(y)) => {
                            x.offset == y.offset && std::ptr::eq(x.pixels(), y.pixels())
                        }
                        _ => false,
                    };
                    if same_base {
                        self.stroke(new, b.id(), &b.raster().changed_tiles(a.raster()));
                        continue;
                    }
                }
            }
            if let Some(l) = a {
                self.layer(old, l);
            }
            if let Some(l) = b {
                self.layer(new, l);
            }
        }
    }
    // 新旧足迹与依赖块共享屏障。跳过中间姿态时保留尚未发布的旧足迹；
    // 视口外旧块不能在平移回来时突然复活，故在换组时回收它们。
    fn publish(&mut self, drops: &mut Vec<Image>) {
        if self
            .slots
            .values()
            .any(|s| s.grouped && s.seen == self.frame && s.staged.is_none())
        {
            return;
        }
        for s in self.slots.values_mut().filter(|s| s.grouped) {
            if let Some(img) = s.staged.take() {
                drops.extend(s.install(img));
            } else {
                drops.extend(s.image.take());
                s.grouped = false;
            }
        }
    }
    fn tile(&self, (x, y): TileKey) -> engine::GridTile {
        grid().tile(self.dims, (x / TILE, y / TILE)).unwrap()
    }
    pub fn paint(&self, s: &Stage, nearest: bool, w: &mut Window, preview: Option<&Image>) {
        if let Some(proxy) = &self.proxy {
            if let Some(area) = proxy.patch {
                // 先挖掉原位置再画代理；底图若有透明洞，不能靠覆盖一张透明纹理来“清空”。
                let b = s.box_at(area);
                let frame = s.frame;
                let (tl, br) = (frame.origin, frame.bottom_right());
                for (a, z) in [
                    (tl, point(br.x, b.top())),
                    (point(tl.x, b.bottom()), br),
                    (point(tl.x, b.top()), point(b.left(), b.bottom())),
                    (point(b.right(), b.top()), point(br.x, b.bottom())),
                ] {
                    if z.x > a.x && z.y > a.y {
                        w.with_content_mask(
                            Some(gpui::ContentMask {
                                bounds: Bounds::from_corners(a, z),
                            }),
                            |w| self.paint_base(s, nearest, w, None),
                        );
                    }
                }
            }
            proxy.paint(s, w);
            return;
        }
        self.paint_base(s, nearest, w, preview);
    }
    fn paint_base(&self, s: &Stage, nearest: bool, w: &mut Window, preview: Option<&Image>) {
        if let Some(bg) = &self.backdrop {
            // 全幅交接避免已旋转的半透明图层与旧帧叠印。
            bg.paint(s, w);
            return;
        }
        let draw = |w: &mut Window, b, tex: &Image, pixel: bool| {
            let opts = gpui::ImagePaintOptions {
                sampling: if pixel {
                    gpui::ImageSamplingMode::Nearest
                } else {
                    gpui::ImageSamplingMode::Bilinear
                },
                ..Default::default()
            };
            let _ =
                w.paint_image_with_options(b, b, Default::default(), tex.clone(), 0, false, opts);
        };
        for (&key, v) in &self.slots {
            if v.seen != self.frame {
                continue;
            }
            let tile = self.tile(key);
            let r = tile.content;
            let at = |x, y| {
                s.frame.origin
                    + point(
                        s.frame.size.width * (x as f32 / self.dims.0 as f32),
                        s.frame.size.height * (y as f32 / self.dims.1 as f32),
                    )
            };
            let b = Bounds::from_corners(at(r.x, r.y), at(r.x + r.w, r.y + r.h));
            if let Some(tex) = &v.image {
                // 在带护边的样本上插值，仅显示内容区，防止非整数倍率出现亮缝。
                let a = tile.sample;
                let full = Bounds::from_corners(at(a.x, a.y), at(a.x + a.w, a.y + a.h));
                w.with_content_mask(Some(gpui::ContentMask { bounds: b }), |w| {
                    draw(w, full, tex, nearest && s.zoom >= 1.)
                });
            } else if let Some(tex) = preview {
                // 仅在缺块区域画概览，已就绪的透明块底下不能垫原图。
                w.with_content_mask(Some(gpui::ContentMask { bounds: b }), |w| {
                    draw(w, s.frame, tex, false)
                });
            }
        }
    }
}

/// 在 prepaint 得到真实可见区域和屏幕 DPI 后再派工。与保存、预览加载的 busy 完全独立。
pub(super) fn schedule(id: TabId, view: Bounds<Pixels>, dpi: f32, cx: &mut App) {
    let e = &mut pic_mut(cx, id).editor;
    let Some(p) = &e.preview else {
        if let Some((size, _)) = &e.overview
            && let Ok(m) = Composition::default().transform(*size)
        {
            e.stage.place(view, dpi, m);
        }
        return;
    };
    let (doc, source) = if let Some(c) = &e.comparison {
        (initial(&c.source), c.source.clone())
    } else {
        let Some(d) = e.doc() else { return };
        (d.clone(), p.full.clone())
    };
    let Ok(transform) = doc.composition.transform(doc.dimensions()) else {
        return;
    };
    let old_zoom = e.stage.zoom;
    // 适应视图时给裁剪确认胶囊留出空间，底边手柄始终可抓取。
    let mut canvas = view;
    if e.crop.is_some() && view.size.height > px(220.) {
        canvas.size.height -= px(54.);
    }
    e.stage.place(canvas, dpi, transform);
    let s = &e.stage;
    let scale = 2f64.powf((s.zoom as f64).min(1.).log2().ceil());
    let Ok(dims) = compose::scaled_size(transform.output_size, scale) else {
        return;
    };
    let cache = &mut e.tiles;
    let was_ready = cache.ready;
    let mut drops = std::mem::take(&mut cache.retired);
    let geometry_changed = cache.dims != dims
        || cache.scale != scale
        || cache
            .transform
            .is_some_and(|m| m.forward.0 != transform.forward.0);
    if cache.clear || geometry_changed {
        cache.drop_proxy();
        cache.slider_job = None;
        cache.slider_shown = None;
        if !cache.clear
            && cache.backdrop.is_none()
            && let Some(old) = cache.transform
        {
            let (sw, sh) = cache.dims;
            let sx = old.output_size.0 as f64 / sw as f64;
            let sy = old.output_size.1 as f64 / sh as f64;
            let mut blocks = vec![];
            if cache
                .slots
                .values()
                .filter(|s| s.seen == cache.frame)
                .all(|s| s.image.is_some())
            {
                for (&(x, y), s) in &mut cache.slots {
                    if s.seen == cache.frame
                        && let Some(i) = s.image.take()
                    {
                        blocks.push((
                            Area::new(
                                x as f64 * sx,
                                y as f64 * sy,
                                TILE.min(sw - x) as f64 * sx,
                                TILE.min(sh - y) as f64 * sy,
                            ),
                            i,
                        ));
                    }
                }
            }
            if !blocks.is_empty() {
                cache.backdrop = Some(Backdrop {
                    transform: old,
                    blocks,
                });
            }
        }
        if cache.clear
            && let Some(bg) = cache.backdrop.take()
        {
            drops.extend(bg.blocks.into_iter().map(|(_, img)| img));
        }
        drops.extend(cache.slots.drain().filter_map(|(_, s)| s.image));
        cache.dims = dims;
        cache.scale = scale;
        cache.clear = false;
    }
    cache.transform = Some(transform);
    cache.frame += 1;
    let frame = cache.frame;
    let r = view.intersect(&s.frame);
    let coord = |p: Point<Pixels>, up: bool| {
        let round = |v: f32| if up { v.ceil() } else { v.floor() };
        let d = p - s.frame.origin;
        (
            round(d.x / s.frame.size.width * dims.0 as f32).max(0.) as u32,
            round(d.y / s.frame.size.height * dims.1 as f32).max(0.) as u32,
        )
    };
    let (x, y) = coord(r.origin, false);
    let (u, v) = coord(r.bottom_right(), true);
    let mut todo = vec![];
    // 平移中途进入视口的新块也必须等本组，一起切换到同一份文档。
    let grouped = cache.slots.values().any(|slot| slot.grouped);
    cache.ready = true;
    for j in y / TILE..v.min(dims.1).div_ceil(TILE) {
        for i in x / TILE..u.min(dims.0).div_ceil(TILE) {
            let key = (i * TILE, j * TILE);
            let slot = cache.slots.entry(key).or_insert_with(|| Slot {
                want: cache.epoch,
                grouped,
                ..Default::default()
            });
            slot.seen = frame;
            if slot.stale() {
                cache.ready = false;
                if slot.inflight.is_none() && slot.staged.is_none() && !slot.failed {
                    todo.push(key);
                }
            }
        }
    }
    // 允许回移一小段时立即复用，超出预算优先释放最久未见的块；可见块从不淘汰。
    let mut old = vec![];
    let mut running = 0;
    for (&key, v) in cache.slots.iter_mut() {
        if v.seen != frame {
            v.inflight = None;
            old.push((v.seen, key));
        } else if v.inflight.is_some() {
            running += 1;
        }
    }
    old.sort_unstable();
    let keep = 64.max(cache.slots.len() - old.len());
    for (_, key) in old.into_iter().take(cache.slots.len().saturating_sub(keep)) {
        if let Some(tex) = cache.slots.remove(&key).and_then(|v| v.image) {
            drops.push(tex)
        }
    }
    let focus = coord(
        s.cursor
            .filter(|p| view.contains(p))
            .unwrap_or_else(|| view.center()),
        false,
    );
    todo.sort_by_key(|&(x, y)| {
        (x + TILE / 2)
            .abs_diff(focus.0)
            .saturating_add((y + TILE / 2).abs_diff(focus.1))
    });
    cache.publish(&mut drops);
    cache.ready = cache.slots.values().all(|s| s.seen != frame || !s.stale());
    if cache.ready && e.motion.is_none() && e.slider.is_none() {
        cache.drop_proxy();
        drops.append(&mut cache.retired);
    }
    // 全局调色时，不能每帧作废所有精确块，否则长拖永远看不到一帧新颜色。
    // 独立预览只保留一个运行请求，完成后再取最新快照；松手废弃预览请求，交回精确组。
    let adjusting = e.slider.is_some_and(Param::layer) && e.draft.is_some();
    let mut preview_job = None;
    if adjusting {
        todo.clear();
        if cache.slider_job.is_none() && cache.slider_shown != Some(cache.epoch) {
            let token = Arc::new(());
            preview_job = Some((
                Arc::downgrade(&token),
                cache.epoch,
                Area::between(s.canvas(r.origin), s.canvas(r.bottom_right())),
            ));
            cache.slider_job = Some(token);
        }
    } else {
        cache.slider_job = None;
        cache.slider_shown = None;
    }
    let mut jobs = vec![];
    for key in todo.into_iter().take(6usize.saturating_sub(running)) {
        let region = cache.tile(key).sample;
        let slot = cache.slots.get_mut(&key).unwrap();
        let ticket = Arc::new(());
        jobs.push((key, region, slot.want, Arc::downgrade(&ticket)));
        slot.inflight = Some((slot.want, ticket));
    }
    if cache.ready
        && let Some(bg) = cache.backdrop.take()
    {
        drops.extend(bg.blocks.into_iter().map(|(_, img)| img));
    }
    let update = old_zoom != s.zoom || was_ready != cache.ready;
    for image in drops {
        cx.drop_image(image, None);
    }
    if update {
        cx.notify(tab(cx, id).owner);
    }
    if let Some((token, epoch, area)) = preview_job {
        let d = doc.clone();
        let src = source.clone();
        let live = token.clone();
        let job = cx.background_spawn(async move {
            transform::Scene::merged(
                &d,
                &src,
                area,
                scale.min(1024. / area.w.max(area.h)),
                &|| live.strong_count() > 0,
            )
        });
        cx.spawn(async move |cx| {
            let result = job.await;
            cx.update(|cx| {
                if token.strong_count() == 0 {
                    return;
                }
                let e = &mut pic_mut(cx, id).editor;
                e.tiles.slider_job = None;
                if e.slider.is_some_and(Param::layer) {
                    e.tiles.slider_shown = Some(epoch);
                    match result {
                        Ok(scene) => {
                            e.tiles.drop_proxy();
                            e.tiles.proxy = Some(scene);
                        }
                        Err(err) => e.notice = diagnostics::reason(&err),
                    }
                    cx.notify(tab(cx, id).owner);
                }
            });
        })
        .detach();
    }
    for (key, region, epoch, token) in jobs {
        let doc = doc.clone();
        let source = source.clone();
        let active = token.clone();
        let work = cx.background_spawn(async move {
            engine::try_render_tile(&doc, &source, region, scale, || active.strong_count() > 0)
                .map(raster::texture)
        });
        cx.spawn(async move |cx| {
            let result = work.await;
            cx.update(|cx| {
                if token.strong_count() == 0 {
                    return;
                }
                let e = &mut pic_mut(cx, id).editor;
                let Some(slot) = e.tiles.slots.get_mut(&key) else {
                    return;
                };
                if !slot.land(epoch, &token) {
                    // 只腾出自己的在途位。最新 want 在下次 prepaint 自动重派。
                    cx.notify(tab(cx, id).owner);
                    return;
                }
                match result {
                    Ok(tex) if slot.grouped => slot.staged = Some(tex),
                    Ok(tex) => {
                        if let Some(old) = slot.install(tex) {
                            cx.drop_image(old, None);
                        }
                    }
                    Err(err) => {
                        slot.failed = true;
                        e.notice = diagnostics::reason(&err);
                    }
                }
                cx.notify(tab(cx, id).owner);
            });
        })
        .detach();
    }
}

#[test]
fn stroke_marks_only_intersecting_visible_blocks() {
    let src = EditSource::from(RgbaImage::new(2304, 256));
    let mut d = initial(&src);
    let id = d.add("笔迹", LayerKind::Paint);
    let mut cache = Cache {
        scale: 1.,
        ..Default::default()
    };
    for i in 0..6 {
        cache.slots.insert((i * TILE, 0), Slot::default());
    }
    cache.stroke(&d, id, &[(4, 0)]);
    assert_eq!(
        [0, 1, 2, 3, 4, 5].map(|i| cache.slots[&(i * TILE, 0)].want != 0),
        [false, false, true, true, false, false]
    );
    // 解除背景锁，擦一小点再撤销；其余两个屏幕块必须一直可复用。
    use engine::raster::{Brush, LiveStroke};
    let bg = d.layers()[0].id();
    d.set_locked(bg, false).unwrap();
    let mut live = LiveStroke::new(d.dimensions(), Brush::round(12.));
    live.push((1140., 130.));
    let mut after = d.clone();
    live.commit(&mut after, bg, None).unwrap();
    for (a, b) in [(&d, &after), (&after, &d)] {
        for s in cache.slots.values_mut() {
            s.want = 0;
        }
        cache.changed(Some(a), b);
        assert_eq!(
            [0, 1, 2, 3, 4, 5].map(|i| cache.slots[&(i * TILE, 0)].want != 0),
            [false, false, true, true, false, false]
        );
    }
}

#[test]
fn old_ticket_cannot_publish_or_displace_a_new_job() {
    let mut s = Slot::default();
    let ticket = Arc::new(());
    let old = Arc::downgrade(&ticket);
    s.inflight = Some((3, ticket));
    s.touch(4, true);
    assert!(!s.land(3, &old) && s.inflight.is_none() && s.want == 4);
    let next = Arc::new(());
    let fresh = Arc::downgrade(&next);
    s.inflight = Some((4, next));
    assert!(!s.land(3, &old) && s.inflight.is_some());
    assert!(s.land(4, &fresh));
}
#[test]
fn crossing_tiles_never_shows_half_of_a_move() {
    let mut cache = Cache::default();
    let image = || raster::texture(RgbaImage::new(2, 2));
    for i in 0..3 {
        let mut slot = Slot {
            image: Some(image()),
            presented: 1,
            ..Default::default()
        };
        slot.touch(2, true);
        cache.slots.insert((i * TILE, 0), slot);
    }
    let mut drops = vec![];
    cache.slots.get_mut(&(0, 0)).unwrap().staged = Some(image());
    cache.publish(&mut drops);
    assert!(cache.slots.values().all(|s| s.presented == 1));
    // 第三块先收到中间位置，又被更新到终点。第一块仍须等待，不能先清空。
    let c = cache.slots.get_mut(&(2 * TILE, 0)).unwrap();
    c.staged = Some(image());
    c.touch(3, true);
    cache.slots.get_mut(&(TILE, 0)).unwrap().staged = Some(image());
    cache.publish(&mut drops);
    assert!(drops.is_empty());
    cache.slots.get_mut(&(2 * TILE, 0)).unwrap().staged = Some(image());
    cache.publish(&mut drops);
    assert_eq!(drops.len(), 3);
    assert!(
        cache
            .slots
            .values()
            .all(|s| s.presented == s.want && !s.grouped)
    );
    let tile = grid().tile((7680, 4320), (4, 4)).unwrap();
    assert_eq!((tile.content.w, tile.sample.w), (384, 388));
}
