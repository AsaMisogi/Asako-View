//! 只把快览和可见细节交给图集。高分辨率原图用 Arc 在后台按需切片，
//! 从不在滚轮帧复制整图，也不让一张大图在转成图块的瞬间吃两份原图内存。
use super::*;
use affine::Rotation;
use asakoview_image::{DisplayBudget, DisplayPlan, Pyramid};
pub(crate) mod cache;
mod present;
use asakoview_image::edit::SourceStamp;
use image::RgbaImage;
pub(super) use present::{Hit, PresentedSpread, forget_frame, present};
use present::{record, release};
use rayon::prelude::*;
use std::sync::{
    LazyLock,
    atomic::{AtomicBool, Ordering},
};

pub(super) mod parked;
pub(super) mod strip;

// 限制所有窗口同时运行的重型解码数。等待者是可撤销的异步任务，
// 正在运行的解码即使被切走，也要到真正归还像素内存后才允许下一张开始。
type Slots = (async_channel::Sender<()>, async_channel::Receiver<()>);
fn slots(count: usize) -> Slots {
    let (tx, rx) = async_channel::bounded(count);
    for _ in 0..count {
        tx.try_send(()).unwrap();
    }
    (tx, rx)
}
static SLOTS: LazyLock<Slots> = LazyLock::new(|| slots(2));
// 快览每张最多 50 万像素。双页并发时仍给折返留一个槽，不与原图、导出争用。
static MID_SLOTS: LazyLock<Slots> = LazyLock::new(|| slots(3));
pub(super) struct Permit(&'static async_channel::Sender<()>);
async fn acquire(pool: &'static Slots) -> Permit {
    pool.1.recv().await.expect("常驻图片任务通道");
    Permit(&pool.0)
}
pub(super) async fn permit() -> Permit {
    acquire(&SLOTS).await
}
impl Drop for Permit {
    fn drop(&mut self) {
        let _ = self.0.try_send(());
    }
}

const SIDE: u32 = 768;
type Tile = (u32, u32, u32);
#[derive(Default)]
pub(super) struct Asset {
    pub size: Option<(u32, u32)>,
    // 仅在原生解码器与动画探测交接时持有下载的临时输入；章节 LRU 不持有文件。
    pub(super) remote: Option<Arc<gallery::Page>>,
    /// 可安全交接给整图编辑器的静态版本戳（动图激活后会清空）。
    stamp: Option<SourceStamp>,
    /// 磁盘原件版本戳（用于切回后台标签时校验文件是否变动，不受动图暂停/释放影响）。
    pub(super) file_stamp: Option<SourceStamp>,
    // 只有已确认 Photoshop 容器才会分配索引和预览。原件始终供复制/打印/编辑。
    pub(super) psd: Option<Box<layers::Document>>,
    // 保留快览而释放细节时也要记得这是分块图，不能把快览传给整图编辑器。
    pub plan: DisplayPlan,
    read: bool,
    anchor: bool,
    // 未校色的拖动占位与正式预览严格分开。编辑、复制和播放只能读取 preview。
    draft: Option<strip::Draft>,
    pyramid: Option<Arc<Pyramid>>,
    pub color: color::DisplayColor,
    // 成功保留签名，失败时 error 内的 DecodeIssue 还包含最终解码器与失败阶段。
    pub probe: Option<asakoview_image::ImageProbe>,
    pub error: Option<anyhow::Error>,
    pub(super) preview: Option<(u32, Image)>,
    strip: strip::Probe,
    // 仅负责一次显示，不能传给复制、编辑、导出或冒充 scale=1 的原图。
    reduced: Option<(ReductionKey, Image)>,
    reducing: Option<Arc<ReductionKey>>,
    anim_retained: Vec<Image>,
    pub(super) levels: Vec<(u32, Arc<RgbaImage>)>,
    tiles: HashMap<Tile, Image>,
    // 轴对齐时可以用屏幕裁剪保留护边；旋转时用独立纹理的安全采样边界。
    core_tiles: bool,
    // 仅记录最后一次绘制的投影；切走且预算不足时才计算哪些图块能回收。
    viewport: Option<(Grid, Bounds<Pixels>)>,
    // 当前可见块以外的预热容量由全局管理器分配，绝不能每个标签/每张图片再领 B/4。
    warm_slots: usize,
    // 仅当前批次的令牌可以回填或清忙。方向绕一圈、同路径重载也不复用代次。
    cutting: Option<Arc<()>>,
    deferred: bool,
    // 后台已回收解码源，但原来的屏幕仍可完整绘制；只有视口出现缺块才重新请求。
    pub(super) frame_only: bool,
    pub(super) ready: bool,
    loading: Option<gpui::Task<()>>,
    waiting: bool,
    visible: Arc<AtomicBool>,
    playing: Option<gpui::Task<()>>,
    // 完成静态探测与“探测仍在进行”不能用同一个 Task 表示；后者离开前台要撤销。
    pub(super) known_still: bool,
    pub player: Option<playback::Player>,
}
pub(super) fn texture(mut pixels: RgbaImage) -> Image {
    // 图像库与导出使用直通 RGBA；GPUI 的 Windows 贴图要求 BGRA。
    for p in pixels.as_mut().as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    bgra_texture(pixels)
}
/// 直接由只读 RGBA 缓冲单趟拷贝并交换红蓝通道，省掉编辑预览步骤的二次整图克隆。
pub(super) fn texture_from_rgba(pixels: &RgbaImage) -> Image {
    let (w, h) = pixels.dimensions();
    let src = pixels.as_raw();
    let mut dst = vec![0u8; src.len()];
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0)
    {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = s[3];
    }
    bgra_texture(RgbaImage::from_raw(w, h, dst).expect("BGRA 缓冲尺寸匹配"))
}
pub(super) fn bgra_texture(pixels: RgbaImage) -> Image {
    Arc::new(RenderImage::new([image::Frame::new(pixels)]))
}

impl Picture {
    /// 真窗口回归用纹理身份判断是否重新上传，而非只看画布上是否存在像素。
    #[cfg(feature = "smoke")]
    pub(crate) fn smoke_tile(&self) -> Option<&Image> {
        self.assets
            .get(&self.path)?
            .tiles
            .iter()
            .find_map(|(key, image)| (key.0 == 1).then_some(image))
    }
}

impl Asset {
    fn covers(&self, rect: Rect, area: Bounds<Pixels>, dpi: f32, rotation: Rotation) -> bool {
        let (Some((scale, _)), Some(size)) = (&self.preview, self.size) else {
            return false;
        };
        let level = display_scale(*scale, size, rect, dpi);
        level == *scale
            || Grid::new(level, size, rect, rotation)
                .keys(area, 0)
                .all(|k| self.tiles.contains_key(&k))
    }
    fn finish_cut(&mut self, ticket: &Arc<()>) -> bool {
        self.cutting
            .take_if(|current| Arc::ptr_eq(ticket, current))
            .is_some()
    }

    /// 回调捕获的是旧路径，先撤销再移动资产；同版本静态纹理与已解码层无需上传第二次。
    pub(super) fn stop_for_rename(&mut self) {
        self.loading = None;
        self.waiting = false;
        self.playing = None;
        self.player = None;
        self.strip = Default::default();
        self.cutting = None;
        self.reducing = None;
        if let Some(doc) = self.psd.as_mut() {
            if !doc.renamed() {
                self.psd = None;
            } else if let Some(preview) = &mut doc.preview {
                preview.stop_for_rename();
            }
        }
    }
    fn needs_player(&self) -> bool {
        self.ready && self.unchecked_animation()
    }
    fn unchecked_animation(&self) -> bool {
        !self.known_still
            && self.playing.is_none()
            && self.size.is_some_and(asakoview_image::can_animate)
            && self.probe.as_ref().is_some_and(|probe| probe.may_animate)
    }
    fn drop_anim_cache(&mut self, cx: &mut App) {
        let current = self.preview.as_ref().map(|(_, im)| im.id);
        for image in self.anim_retained.drain(..) {
            if Some(image.id) != current {
                release(image, cx);
            }
        }
    }
    pub(super) fn cancel_reduction(&mut self) {
        self.reducing = None;
    }
    fn clear_reduction(&mut self) -> Option<Image> {
        self.cancel_reduction();
        self.reduced.take().map(|(_, img)| img)
    }
    pub(super) fn display(&self) -> &Self {
        self.psd
            .as_ref()
            .and_then(|d| d.preview.as_ref())
            .unwrap_or(self)
    }
    fn display_mut(&mut self) -> &mut Self {
        if self.psd.as_ref().is_some_and(|d| d.preview.is_some()) {
            self.psd.as_mut().unwrap().preview.as_mut().unwrap()
        } else {
            self
        }
    }
    pub(super) fn drop_layers(&mut self, cx: &mut App) {
        if let Some(mut doc) = self.psd.take()
            && let Some(mut a) = doc.preview.take()
        {
            a.discard(cx, true);
        }
    }
    pub(super) fn discard(&mut self, cx: &mut App, all: bool) {
        self.drop_layers(cx);
        if let Some(img) = self.clear_reduction() {
            release(img, cx);
        }
        self.pyramid = None;
        self.levels.clear();
        self.playing = None;
        self.remote = None;
        if self.player.take().is_some() {
            self.stamp = None;
        }
        self.drop_anim_cache(cx);
        self.frame_only = false;
        self.viewport = None;
        self.cutting = None;
        for (_, image) in self.tiles.drain() {
            release(image, cx);
        }
        if all && let Some(draft) = self.draft.take() {
            release(draft.image, cx);
        }
        if all && let Some((_, image)) = self.preview.take() {
            release(image, cx);
        }
        self.ready = self.preview.as_ref().is_some_and(|(s, _)| *s == 1);
    }
}
/// 不交接已经转换过颜色/方向的普通像素。分块源本身始终是 EXIF 摆正的原色，
/// 只有概览烘焙了查看方向和色彩；此时不能沿用那张概览。
pub(crate) struct EditHandoff {
    /// 原窗继续显示时它仍持有 GPU 纹理；新窗只共享原始 Arc，概览另建纹理身份。
    pub borrowed: bool,
    pub stamp: SourceStamp,
    pub original: Option<asakoview_image::edit::doc::EditSource>,
    pub texture: Option<Image>,
}
pub(super) fn take_preview(p: &mut Picture) -> Option<EditHandoff> {
    let mut result = share_preview(p, &p.path)?;
    // 就地进入编辑器：避免随即执行的 clear 把转交出去的概览从图集逐出。
    if result.texture.is_some() {
        p.assets.get_mut(&p.path)?.preview = None;
    }
    result.borrowed = false;
    Some(result)
}
pub(super) fn share_preview(p: &Picture, path: &Path) -> Option<EditHandoff> {
    let plain =
        p.orientation == Orientation::default() && p.prefs.color_target == ColorTarget::Original;
    edit_asset(p.assets.get(path)?, plain)
}
fn edit_asset(a: &Asset, plain: bool) -> Option<EditHandoff> {
    if a.player.is_some() || a.error.is_some() {
        return None;
    }
    let stamp = a.stamp?;
    let original = if let Some(source) = &a.pyramid {
        Some(source.clone().into())
    } else if plain {
        a.levels
            .iter()
            .find(|(scale, _)| *scale == 1)
            .map(|(_, pixels)| pixels.clone().into())
    } else {
        None
    };
    let texture = if plain && (original.is_some() || a.preview.as_ref()?.0 == 1) {
        a.preview.as_ref().map(|(_, tex)| tex.clone())
    } else {
        None
    };
    (original.is_some() || texture.is_some()).then_some(EditHandoff {
        borrowed: true,
        stamp,
        original,
        texture,
    })
}

// 重试不撤销整窗缓存或候场帧。release 会把仍在绘制的纹理交给旧帧托管。
pub(super) fn invalidate_page(id: TabId, path: &Path, cx: &mut App) {
    thumb_service::invalidate(Some(id), path, cx);
    if let Some(mut a) = pic_mut(cx, id).assets.remove(path) {
        a.discard(cx, true);
    }
}

pub(super) fn clear(id: TabId, cx: &mut App) {
    thumb_service::clear(id, cx);
    clear_frames(id, cx);
}
// 查看方向不是磁盘版本；旋转/翻转不使独立导航缩略图失效。
fn clear_frames(id: TabId, cx: &mut App) {
    forget_frame(id, cx);
    cache::forget_tab(id, cx);
    let p = pic_mut(cx, id);
    p.menu_hit = None;
    p.turns = Default::default();
    p.strip = None;
    p.wake = None;
    p.details = None;
    for (_, mut asset) in std::mem::take(&mut pic_mut(cx, id).assets) {
        asset.discard(cx, true);
    }
}

/// 视图旋转或翻转时优先原地变换已有分块金字塔的概览图并清空旧图块，
/// 无需重读磁盘和重建整棵超大画布金字塔。
pub(super) fn reorient(id: TabId, delta: Orientation, cx: &mut App) {
    let visible: Vec<PathBuf> = pic(cx, id).visible().to_vec();
    let keep_any = pic(cx, id).assets.iter().any(|(path, a)| {
        visible.contains(path) && a.pyramid.is_some() && a.player.is_none() && a.loading.is_none()
    });
    if !keep_any {
        clear_frames(id, cx);
        return;
    }
    forget_frame(id, cx);
    cache::forget_tab(id, cx);
    let p = pic_mut(cx, id);
    p.menu_hit = None;
    p.turns = Default::default();
    p.strip = None;
    p.wake = None;
    p.details = None;
    let old = std::mem::take(&mut p.assets);
    let mut kept = HashMap::new();
    let mut dropped = Vec::new();
    for (path, mut a) in old {
        if visible.contains(&path)
            && a.pyramid.is_some()
            && a.player.is_none()
            && a.loading.is_none()
            && let Some((scale, old_preview)) = a.preview.take()
            && let Some(bytes) = old_preview.as_bytes(0)
        {
            let dim = old_preview.size(0);
            if let Some(img) =
                RgbaImage::from_raw(dim.width.0 as u32, dim.height.0 as u32, bytes.to_vec())
            {
                let rotated = delta.apply(img);
                a.preview = Some((scale, bgra_texture(rotated)));
                if let Some((w, h)) = a.size
                    && !delta.turns.is_multiple_of(2)
                {
                    a.size = Some((h, w));
                }
                for (_, tile) in a.tiles.drain() {
                    dropped.push(tile);
                }
                dropped.extend(a.clear_reduction());
                dropped.push(old_preview);
                a.viewport = None;
                a.cutting = None;
                kept.insert(path, a);
                continue;
            }
            a.preview = Some((scale, old_preview));
        }
        a.discard(cx, true);
    }
    pic_mut(cx, id).assets = kept;
    for img in dropped {
        release(img, cx);
    }
}

/// 动态合成与原图共用切块、可见性和 GPU 管线。后台只构造可跨线程的像素，
/// 回主线程后一次性交换 Asset；旧图在本帧提交前仍被 PresentedSpread 持有。
pub(super) struct Composite {
    preview: (u32, Image),
    size: (u32, u32),
    levels: Vec<(u32, Arc<RgbaImage>)>,
}
impl Composite {
    pub(super) fn build(mut pixels: RgbaImage, active: impl Fn() -> bool + Sync) -> Option<Self> {
        let size = pixels.dimensions();
        let mut scale = 1;
        let mut levels = Vec::new();
        while pixels.width().max(pixels.height()) > 2048 {
            let (w, h) = pixels.dimensions();
            let half = asakoview_image::shrink_area(
                &pixels,
                (w, h),
                (w.div_ceil(2), h.div_ceil(2)),
                &active,
            )?;
            levels.push((scale, Arc::new(pixels)));
            scale *= 2;
            pixels = half;
        }
        active().then(|| Self {
            size,
            preview: (scale, texture(pixels)),
            levels,
        })
    }
    pub(super) fn into_asset(self) -> Asset {
        Asset {
            size: Some(self.size),
            preview: Some(self.preview),
            levels: self.levels,
            ready: true,
            visible: Arc::new(AtomicBool::new(true)),
            ..Default::default()
        }
    }
}

enum Output {
    Probe(asakoview_image::ImageProbe),
    Color(color::DisplayColor),
    Preview(
        (u32, u32),
        u32,
        Image,
        Option<SourceStamp>,
        Option<Arc<Pyramid>>,
    ),
    Detail(u32, Arc<RgbaImage>),
    Finish(anyhow::Result<bool>),
}
fn request(
    id: TabId,
    path: PathBuf,
    delay: u64,
    preview_only: bool,
    local_scrub: bool,
    cx: &mut Context<WorkspaceWindow>,
) {
    let p = pic(cx, id);
    let target = p.prefs.color_target.clone();
    let orientation = p.orientation;
    let visible = p.assets[&path].visible.clone();
    let online = p.network.as_ref().and_then(|s| s.request(&path));
    let b = app(cx).config.cache_limit_mb << 20;
    let keep = b / 4;
    let pages = if p.double() { 2 } else { 1 };
    let budget = DisplayBudget {
        working_bytes: Some(b / pages),
        pyramid_bytes: (b / 4 / pages).min(128 << 20),
    };
    let key = path.clone();
    let task = cx.spawn(async move |this, cx| {
        if delay > 0 {
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
        }
        // 网络等待与大图解码用两套名额。邻图开始下载后切到前台，原地升档而不重发。
        let remote = if let Some(req) = online {
            let cached = cx.update(|cx| {
                let p = state(cx).sessions.get_mut(&id)?.picture_mut()?;
                if !p.network.as_ref()?.current() {
                    return None;
                }
                let a = p.assets.get_mut(&path)?;
                if !Arc::ptr_eq(&a.visible, &visible) {
                    return None;
                }
                a.waiting = false;
                Some((a.remote.clone(), p.network.as_mut()?.cached(&path)))
            });
            let Some((hot, cached)) = cached else { return };
            let result = if let Some(page) = hot {
                Ok((page, None))
            } else {
                let source = match cached {
                    Some(bytes) => Ok(bytes),
                    None => req.load(cx, visible.clone()).await,
                };
                match source {
                    Ok(bytes) => {
                        cx.background_spawn(async move {
                            let page = gallery::Request::stage(&bytes)?;
                            Ok((page, Some(bytes)))
                        })
                        .await
                    }
                    Err(err) => Err(err),
                }
            };
            if let Err(error) = &result
                && visible.load(Ordering::Acquire)
            {
                let failure = gallery::details(error);
                if matches!(
                    failure.code,
                    asakoview_plugin::GalleryCode::LoginRequired
                        | asakoview_plugin::GalleryCode::RateLimited
                        | asakoview_plugin::GalleryCode::ChallengeRequired
                ) {
                    let _ = this.update(cx, |v, cx| {
                        if let Some(p) = app(cx).sessions.get(&id).and_then(|s| s.picture())
                            && p.gallery_current(&app(cx).mods)
                            && p.parked_at.is_none()
                        {
                            v.notify(gallery::message(failure.code), cx);
                        }
                    });
                }
            }
            let page = cx.update(|cx| {
                let e = state(cx).sessions.get_mut(&id)?;
                let owner = e.owner;
                let p = e.picture_mut()?;
                if !p.network.as_ref()?.current() {
                    return None;
                }
                let a = p.assets.get_mut(&path)?;
                if !Arc::ptr_eq(&a.visible, &visible) {
                    return None;
                }
                match result {
                    Ok((page, bytes)) => {
                        a.known_still = page.jpeg;
                        a.remote = Some(page.clone());
                        if let Some(bytes) = bytes {
                            p.network.as_mut()?.remember(&path, bytes);
                            trim_parked(app(cx).config.cache_limit_mb, cx);
                        }
                        Some(page)
                    }
                    Err(err) => {
                        a.loading = None;
                        p.network.as_mut()?.failed(&path, &err);
                        a.error = Some(err);
                        if visible.load(Ordering::Relaxed) && p.parked_at.is_none() {
                            cx.notify(owner);
                        }
                        None
                    }
                }
            });
            let Some(page) = page else { return };
            Some(page)
        } else {
            None
        };
        let slot = permit().await;
        let live = cx.update(|cx| {
            let a = state(cx)
                .sessions
                .get_mut(&id)?
                .picture_mut()?
                .assets
                .get_mut(&path)?;
            a.waiting = false;
            Some(())
        });
        if live.is_none() {
            return;
        }
        let file = path.clone();
        let (tx, rx) = async_channel::bounded(2);
        cx.background_spawn(async move {
            let _slot = slot;
            let mut full = false;
            let mut first = true;
            let managed = target != ColorTarget::Original;
            let prefetch = local_scrub || !visible.load(Ordering::Relaxed);
            // 在后台辨认真实容器。远程页只读取已下载的临时文件，决不把虚拟键当文件。
            let input = remote.as_ref().map_or(file.as_path(), |page| &*page.file);
            match asakoview_image::probe_file(input) {
                Ok(probe) => {
                    if tx.send_blocking(Output::Probe(probe)).is_err() {
                        return;
                    }
                }
                Err(e) => {
                    let _ = tx.send_blocking(Output::Finish(Err(e)));
                    return;
                }
            }
            let result = asakoview_image::display_with_budget(
                input,
                || !tx.is_closed(),
                asakoview_image::DisplayOptions {
                    read_profile: managed,
                    preview_only: preview_only && prefetch,
                    prefetch_budget: prefetch.then_some(keep),
                },
                budget,
                |pixels, icc| {
                    if managed {
                        let color = color::DisplayColor::new(icc, &target);
                        color.convert(pixels, &|| !tx.is_closed())?;
                        let _ = tx.send_blocking(Output::Color(color));
                    }
                    Ok(())
                },
                |l, stamp| {
                    if tx.is_closed() {
                        return false;
                    }
                    let cost = l.width as usize * l.height as usize * 4;
                    // 预读只保留预算内的小图，超大图只保留快览；用户切到它时可原地升级。
                    if !first && !visible.load(Ordering::Relaxed) && (preview_only || cost > keep) {
                        return false;
                    }
                    // 分块的中间层固定在 EXIF 摆正后的基准方向，旋转时只换概览和瓦片。
                    // 普通原图仍沿用已转向的整图，保持剪贴板的像素契约。
                    let pixels = if first || l.pyramid.is_none() {
                        orientation.apply(l.pixels)
                    } else {
                        l.pixels
                    };
                    let dims = if orientation.turns.is_multiple_of(2) {
                        (l.width, l.height)
                    } else {
                        (l.height, l.width)
                    };
                    full = l.scale == l.pyramid.as_ref().map_or(1, |p| p.overview_scale());
                    let out = if first {
                        Output::Preview(dims, l.scale, texture(pixels), stamp, l.pyramid)
                    } else {
                        Output::Detail(l.scale, Arc::new(pixels))
                    };
                    first = false;
                    tx.send_blocking(out).is_ok()
                },
            );
            let _ = tx.send_blocking(Output::Finish(result.map(|_| full)));
        })
        .detach();
        while let Ok(message) = rx.recv().await {
            let done = matches!(message, Output::Finish(_));
            cx.update(|cx| {
                let Some(e) = state(cx).sessions.get_mut(&id) else {
                    return;
                };
                let owner = e.owner;
                let Some(p) = e.picture_mut() else { return };
                if p.network.as_ref().is_some_and(|s| !s.current()) {
                    return;
                }
                let parked = p.parked_at.is_some();
                let Some(a) = p.assets.get_mut(&path) else {
                    return;
                };
                let show = a.visible.load(Ordering::Relaxed);
                let mut stale = Vec::new();
                match message {
                    Output::Probe(probe) => {
                        a.probe = Some(probe);
                        return;
                    }
                    Output::Color(color) => {
                        a.cutting = None;
                        a.color = color;
                    }
                    Output::Preview(size, scale, image, stamp, pyramid) => {
                        a.strip = strip::Probe::default();
                        a.frame_only = false;
                        a.cutting = None;
                        a.deferred = false;
                        a.plan = pyramid
                            .as_ref()
                            .map_or(DisplayPlan::Full, |p| p.display_plan());
                        stale.extend(a.draft.take().map(|d| d.image));
                        a.pyramid = pyramid.filter(|_| show);
                        // 邻图升档时原件可能已更换，不能把新尺寸或新版本贴到旧像素上。
                        if a.preview.is_some()
                            && (a.stamp != stamp
                                || stamp.is_none()
                                || a.preview.as_ref().is_some_and(|(old, _)| *old > scale))
                            && let Some((_, old)) = a.preview.take()
                        {
                            a.levels.clear();
                            a.read = false;
                            a.viewport = None;
                            stale.extend(a.clear_reduction());
                            stale.push(old);
                            stale.extend(a.tiles.drain().map(|(_, tile)| tile));
                        }
                        a.size = Some(size);
                        if a.preview.is_none() {
                            if a.remote.is_none() && a.file_stamp != stamp {
                                a.known_still = false;
                            }
                            a.stamp = stamp;
                            a.file_stamp = stamp;
                            a.preview = Some((scale, image));
                        }
                    }
                    Output::Detail(scale, pixels) => {
                        if !a.levels.iter().any(|(k, _)| *k == scale) {
                            a.levels.push((scale, pixels));
                        }
                    }
                    Output::Finish(result) => {
                        a.loading = None;
                        match result {
                            Ok(full) => {
                                a.deferred = a.preview.is_none();
                                a.ready =
                                    full && (a.plan == DisplayPlan::Full || a.pyramid.is_some());
                            }
                            Err(error) => {
                                // 原图损坏不能让嵌入的小图冒充成功解码的结果。
                                if let Some(draft) = a.draft.take() {
                                    stale.push(draft.image);
                                    a.size = None;
                                    stale.extend(a.preview.take().map(|(_, image)| image));
                                    stale.extend(a.clear_reduction());
                                }
                                if let Some(issue) =
                                    error.downcast_ref::<asakoview_image::DecodeIssue>()
                                {
                                    a.probe = Some(issue.probe.clone());
                                }
                                a.error = Some(error);
                            }
                        }
                    }
                }
                if done && (!show || parked || !a.needs_player()) {
                    a.remote = None;
                }
                for image in stale {
                    release(image, cx);
                }
                if parked || !show {
                    // 邻图和停放源的每次像素交付都纳入同一份全局结算。
                    trim_parked(app(cx).config.cache_limit_mb, cx);
                } else if show && !parked {
                    cx.notify(owner);
                }
            });
            if done {
                break;
            }
        }
    });
    let p = pic_mut(cx, id);
    #[cfg(feature = "smoke")]
    if let Some(test) = &mut p.strip_test {
        test.requests += 1;
    }
    let a = p.assets.get_mut(&key).unwrap();
    a.waiting = true;
    a.loading = Some(task);
}

/// 本地双页预读与翻页使用同一条循环规则。奇数尾张、任意起点和逆向都不按 ±2 猜测。
fn next_pair(index: usize, len: usize) -> [Option<usize>; 2] {
    [Some(index), (index + 1 < len).then_some(index + 1)]
}

#[test]
fn prefetch_whole_pair_across_odd_tail() {
    assert_eq!(next_pair(cycle(4, 5, 2, true, 1), 5), [Some(0), Some(1)]);
    assert_eq!(next_pair(cycle(0, 5, 2, false, 1), 5), [Some(4), None]);
    assert_eq!(next_pair(cycle(1, 6, 2, true, 1), 6), [Some(3), Some(4)]);
}

fn cancel_obsolete(old: &mut HashMap<PathBuf, Asset>, desired: &[PathBuf]) {
    for (path, a) in old {
        if !desired.contains(path) {
            a.strip = Default::default();
            a.loading = None;
            a.visible.store(false, Ordering::Relaxed);
        }
    }
}

pub(super) fn in_flight(p: &Picture) -> bool {
    p.visible()
        .iter()
        .any(|k| p.assets.get(k).is_some_and(|a| a.strip.running()))
}
pub(super) fn group_hit(id: TabId, index: usize, cx: &App) -> bool {
    let p = pic(cx, id);
    p.group(index).iter().all(|k| {
        p.assets.get(k).map_or_else(
            || cache::hit(id, k, cx),
            |a| a.preview.is_some() || a.main_draft().is_some(),
        )
    })
}
pub(super) fn mark_turn(id: TabId, index: usize, cx: &mut App) {
    let p = pic_mut(cx, id);
    for k in p.group(index).to_vec() {
        if let Some(a) = p.assets.get_mut(&k) {
            a.anchor = true;
        }
    }
}

// 页码仍按逻辑页计数。比较工作集、分配优先级和发票统一按物理路径，
// 因此 [A,A] 与 [A] 的开销相同，跨页重叠时也不会被邻图降级。
fn unique_paths<'a>(
    paths: &'a [PathBuf],
    edges: impl Iterator<Item = &'a PathBuf>,
) -> ([Option<&'a PathBuf>; 4], usize) {
    // 两个可见槽 + 两个邻图槽；稳定帧只比较栈上引用，不再分配路径向量。
    let mut wanted = [None; 4];
    let mut used = 0;
    let mut visible = 0;
    for (i, k) in paths.iter().chain(edges).enumerate() {
        if !wanted[..used].contains(&Some(k)) {
            wanted[used] = Some(k);
            used += 1;
            visible += usize::from(i < paths.len());
        }
    }
    (wanted, visible)
}

pub(super) fn sync(id: TabId, prefetch: bool, scrubbing: bool, cx: &mut Context<WorkspaceWindow>) {
    let p = pic(cx, id);
    let paths = p.visible();
    let settled = paths.iter().all(|k| {
        p.assets
            .get(k)
            .is_some_and(|a| a.ready || a.frame_only || a.error.is_some())
    });
    // 双栏的两个工作集共用解码槽。当前原图已吃掉大半预算时，也不要再为
    // 尚未翻到的两张大图各解码一次再扔掉原图。普通相册仍提前准备前后邻图。
    let keep = (app(cx).config.cache_limit_mb << 20) / 4;
    // 拖条预测只用轻量快览槽，不走普通邻图预读。
    let prefetch = prefetch
        && !scrubbing
        && !p.turns.sweeping()
        && !p.window_hidden
        && paths.iter().all(|path| {
            p.assets
                .get(path)
                .and_then(|a| a.size)
                .is_none_or(|(w, h)| w as usize * h as usize * 4 <= keep)
        });
    let fast = p.slides.fast() && !p.window_hidden;
    let count = paths.len();
    let len = p.files.len();
    // 预读跨越首尾。窄相册中两个方向可能指向同一路径，不重复派工。
    // 静止、缩放和拖动过程中只比较借用路径，工作集变化后才复制路径。
    let mut edges = [None, None];
    // 明确输入的第二组不属于猜测性邻图。即使第一组尚未就绪也可并行解码，
    // 但不给在线解析器额外授予预取配额；读过的纹理按原规则在真翻到时取回。
    let ahead = p
        .strip
        .as_ref()
        .and_then(|s| s.ahead())
        .or_else(|| p.turns.ahead(len, p.spread))
        .filter(|_| !p.window_hidden && !p.network_pages());
    let predicted = p
        .strip
        .as_ref()
        .filter(|_| scrubbing && !p.window_hidden && !p.network_pages())
        .and_then(|s| s.predict(len));
    if let Some(index) = ahead.or(predicted) {
        edges[0] = Some(&p.files[index]);
        if p.paired(index) {
            edges[1] = p.files.get(index + 1);
        }
    } else if prefetch && p.network_pages() {
        // 章节只预读相邻页。打开第一页不应顺便下载结尾，双页优先备齐下一跨页。
        let next = p.index + count;
        let back = p.index.checked_sub(1).map(|i| &p.files[i]);
        let ahead = p.files.get(next);
        edges = if let Some(policy) = p.network.as_ref().and_then(|s| s.prefetch()) {
            if policy == asakoview_plugin::GalleryPrefetch::Next {
                [if p.forward || fast { ahead } else { back }, None]
            } else {
                [None, None]
            }
        } else if count == 2 || fast {
            if p.forward || fast {
                [ahead, p.files.get(next + 1)]
            } else {
                [back, p.index.checked_sub(2).map(|i| &p.files[i])]
            }
        } else if p.forward {
            [ahead, back]
        } else {
            [back, ahead]
        };
    } else if prefetch && p.double() && count < len {
        let next = p.neighbour(p.forward || fast, 1);
        edges = next_pair(next, if p.paired(next) { len } else { next + 1 })
            .map(|i| i.map(|i| &p.files[i]));
    } else if prefetch && count < len {
        let next = (p.index + count) % len;
        let other = if fast {
            (next + 1) % len
        } else {
            (p.index + len - 1) % len
        };
        edges[0] = Some(&p.files[next]);
        if len > count + 1 {
            edges[1] = Some(&p.files[other]);
        }
        if !fast && !p.forward {
            edges.reverse();
        }
    }
    // 已读冷帧不因预读提热，真正翻回时才归还工作集。
    let (desired, count) = unique_paths(
        paths,
        edges
            .into_iter()
            .flatten()
            .filter(|k| p.assets.contains_key(*k) || !cache::has_read(id, k, cx)),
    );
    let desired = desired.into_iter().flatten();
    let changed = p.assets.len() != desired.clone().count()
        || desired.clone().enumerate().any(|(i, k)| {
            p.assets
                .get(k)
                .is_none_or(|a| a.visible.load(Ordering::Relaxed) != (i < count))
        });
    if scrubbing
        && !changed
        && desired.clone().enumerate().all(|(i, k)| {
            let a = &p.assets[k];
            a.preview.is_some()
                || a.main_draft().is_some()
                || a.strip.started()
                || a.loading.is_some()
                || a.error.is_some()
                || a.deferred && !matches!(a.strip, strip::Probe::Unavailable)
                || p.is_remote(k)
                || (i >= count && predicted.is_some())
        })
    {
        return;
    }
    if settled
        && !changed
        && desired.clone().enumerate().all(|(i, path)| {
            p.assets.get(path).is_some_and(|a| {
                (i >= count || !a.needs_player())
                    && (a.loading.is_some()
                        || a.preview.is_some()
                        || a.error.is_some()
                        || (i >= count && a.deferred))
            })
        })
    {
        return;
    }
    // 解码尚未结束的连续动画帧不遍历其它窗口。只有进出工作集或前后台身份
    // 变化时才重新分配全局额度，后台像素交付另有独立结算点。
    let anchor = p.strip.is_some() && p.index.is_multiple_of(8);
    let double = p.double();
    let turning = p.turns.preparing();
    let desired = desired.cloned().collect::<Vec<_>>();
    pic_mut(cx, id).remember_read();
    let mut old = std::mem::take(&mut pic_mut(cx, id).assets);
    // 先撤销离开工作集的代次，再给目标发票。双页重叠的那一半沿用旧票，
    // 不把仍要显示的页也作废。缓存回收放在派工之后，避免淘汰待取回的纹理。
    cancel_obsolete(&mut old, &desired);
    // 两个可见目标先领快览票，再提交普通解码。
    let mut loads = Vec::new();
    for (i, path) in desired.into_iter().enumerate() {
        let mut a = old
            .remove(&path)
            .or_else(|| cache::take(id, &path, cx))
            .unwrap_or_default();
        let show = i < count;
        a.anchor |= show && anchor;
        let was = a.visible.swap(show, Ordering::Relaxed);
        if !show && was {
            a.cutting = None;
            if ahead.is_none() {
                a.strip = Default::default();
            }
            a.cancel_reduction();
            // 成为邻图的上一屏只留可见块；读过的帧进入专用层，不让路过的缩略图提热。
            if a.read && a.player.is_none() {
                cache::store(id, path, a, cx);
                continue;
            }
            a.discard(cx, false);
            if a.loading.is_some() && !pic(cx, id).is_remote(&path) {
                a.loading = None;
                a.waiting = false;
            }
        }
        let next_target = !show && ahead.is_some();
        #[cfg(feature = "smoke")]
        if show
            && !was
            && let Some(stats) = &pic(cx, id).strip_stats
        {
            // 命中以成为当前页的那一刻为准，统计 LRU 取回和相邻预热的现成纹理。
            stats
                .borrow_mut()
                .hit(a.main_draft().is_some(), a.preview.is_some());
        }
        let speculative = !show && predicted.is_some();
        if speculative {
            strip::speculate(id, &path, &mut a, pic(cx, id).orientation, cx);
        } else if (next_target || scrubbing || show && turning) && !pic(cx, id).is_remote(&path) {
            strip::probe(id, &path, &mut a, pic(cx, id).orientation, show, cx);
        }
        // JPEG 立即试 Mid；在线页等目标停稳才请求。其它本地格式沿用预读预算探测。
        let unavailable = matches!(a.strip, strip::Probe::Unavailable);
        let local_scrub = scrubbing
            && show
            && !pic(cx, id).is_remote(&path)
            && !strip::jpeg(&path, &a)
            && !a.deferred
            && a.preview.is_none();
        // Unavailable 是终态：即使仍在拖也允许回退正式解码，不走可能因预算
        // 延迟的大图预读。显式第二目标同样可并行，预测页永不升级成重型任务。
        let previewing =
            scrubbing && !unavailable && !local_scrub && !(next_target && !strip::jpeg(&path, &a));
        if previewing && a.waiting {
            a.loading = None;
            a.waiting = false;
        }
        // 已经回收了临时输入的在线预读帧仍能先画。确有可能是动图才从会话内存重新开源，
        // 避免把相对占位键传给本地播放器，也避免为静图回看重发网络请求。
        if show && a.unchecked_animation() && a.remote.is_none() && pic(cx, id).is_remote(&path) {
            a.frame_only = false;
            a.ready = false;
        }
        // 只加急仍在预读延迟中的任务；已经进入解码器的邻图原地升档，避免重解。
        let restart = show && !was && a.waiting;
        // 显式的第二目标无需等第一组完成；JPEG 预热到 Mid 即止，其余格式借现有预读通道。
        let prepare_edge = if next_target {
            unavailable || !strip::jpeg(&path, &a)
        } else {
            settled
        };
        let load = !speculative
            && a.error.is_none()
            && !previewing
            && !a.ready
            && !a.frame_only
            && (show || (prepare_edge && !a.deferred && a.preview.is_none()))
            && (a.loading.is_none() || restart);
        #[cfg(feature = "smoke")]
        if next_target
            && let Some(stats) = &pic(cx, id).strip_stats
            && (a.preview.is_some()
                || a.main_draft().is_some()
                || a.loading.is_some()
                || a.strip.started()
                || load)
        {
            stats.borrow_mut().ahead = true;
        }
        let play = show && a.needs_player();
        pic_mut(cx, id).assets.insert(path.clone(), a);
        if load {
            let delay = if fast || show || next_target {
                0
            } else if i == count || double {
                30
            } else {
                150
            };
            loads.push((
                path.clone(),
                delay,
                !next_target && !fast && !double && i > count,
                local_scrub,
            ));
        }
        if play {
            let job = playback::start(id, path.clone(), cx);
            pic_mut(cx, id).assets.get_mut(&path).unwrap().playing = Some(job);
        }
    }
    for (path, a) in old {
        cache::store(id, path, a, cx);
    }
    for (path, delay, preview_only, local_scrub) in loads {
        request(id, path, delay, preview_only, local_scrub, cx);
    }
    if changed {
        trim_parked(app(cx).config.cache_limit_mb, cx);
    }
}

pub(super) fn attach_player(
    cx: &mut App,
    id: TabId,
    path: &Path,
    mut player: playback::Player,
) -> bool {
    let Some(e) = state(cx).sessions.get_mut(&id) else {
        return false;
    };
    let owner = e.owner;
    let Some(p) = e.picture_mut() else {
        return false;
    };
    if p.parked_at.is_some() {
        // 时间轴在切走后才解析完成，不另外启动休眠线程；回到前台再接续。
        if let Some(a) = p.assets.get_mut(path) {
            a.playing = None;
        }
        return false;
    }
    player.set_hidden(p.window_hidden);
    let Some(a) = p.assets.get_mut(path) else {
        return false;
    };
    if !a.visible.load(Ordering::Relaxed) {
        return false;
    }
    a.cutting = None;
    a.player = Some(player);
    // 确认存在时间轴后马上释放静态封面的高分辨率层；动图使用整帧纹理。
    a.levels.clear();
    for (_, tile) in std::mem::take(&mut a.tiles) {
        release(tile, cx);
    }
    cx.notify(owner);
    true
}

pub(super) fn receive(
    cx: &mut App,
    id: TabId,
    path: &Path,
    message: anyhow::Result<playback::Event>,
) {
    let Some(e) = state(cx).sessions.get_mut(&id) else {
        return;
    };
    let owner = e.owner;
    let Some(p) = e.picture_mut() else { return };
    let Some(a) = p.assets.get_mut(path) else {
        return;
    };
    let mut retired = Vec::new();
    let redraw = match message {
        Ok(playback::Event::Evicted(images)) => {
            for image in images {
                retired.extend(a.evict(image));
            }
            false
        }
        Ok(playback::Event::Present(frame)) => {
            if !a
                .player
                .as_mut()
                .is_some_and(|player| player.receive(&frame))
            {
                return;
            }
            retired.extend(a.clear_reduction());
            retired.extend(a.present(frame.pixels, frame.cached));
            // 切模式和帧到达之间可能隔着一条已排队的消息。显式采样不接收旧派生层。
            if p.prefs.sampling == Default::default()
                && let Some(img) = frame.reduced
            {
                a.reduced = Some((a.reduction_key(image_size(&img)), img));
            }
            true
        }
        Err(error) => {
            a.player = None;
            let current = a.preview.as_ref().map(|(_, im)| im.id);
            retired.extend(
                a.anim_retained
                    .drain(..)
                    .filter(|im| Some(im.id) != current),
            );
            a.error = Some(anyhow::anyhow!(trf!("动图播放失败：{error:#}", [error])));
            true
        }
    };
    for img in retired {
        release(img, cx);
    }
    if redraw {
        cx.notify(owner);
    }
}

impl Asset {
    /// anim_retained 是唯一的缓存所有权记录。当前帧被逐出时只解除缓存引用，
    /// 仍由 preview 持有到下一次换帧；从未展示的缓存帧没有 GPU 项可回收。
    fn evict(&mut self, image: Image) -> Option<Image> {
        let i = self.anim_retained.iter().position(|im| im.id == image.id)?;
        self.anim_retained.swap_remove(i);
        self.preview
            .as_ref()
            .is_none_or(|(_, cur)| cur.id != image.id)
            .then_some(image)
    }

    fn present(&mut self, image: Image, cached: bool) -> Option<Image> {
        let retained = &mut self.anim_retained;
        if cached && !retained.iter().any(|im| im.id == image.id) {
            retained.push(image.clone());
        }
        let (_, old) = self.preview.replace((1, image))?;
        (!retained.iter().any(|im| im.id == old.id)).then_some(old)
    }
}

// 一块保留两像素外沿，绘制时只在屏幕坐标裁剪内部，不对源 UV 做整数截断。
fn tile_bounds(x: u32, y: u32, w: u32, h: u32) -> (u32, u32, u32, u32) {
    let l = x.saturating_sub(3);
    let t = y.saturating_sub(3);
    (l, t, (x + SIDE + 3).min(w) - l, (y + SIDE + 3).min(h) - t)
}
#[derive(Clone, Copy)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}
impl Rect {
    pub(super) fn bounds(self, o: Point<Pixels>) -> Bounds<Pixels> {
        Bounds::new(
            o + point(px(self.x as f32), px(self.y as f32)),
            size(px(self.w as f32), px(self.h as f32)),
        )
    }
}
fn draw(w: &mut Window, b: Bounds<Pixels>, img: &Image, options: gpui::ImagePaintOptions) {
    if let Err(error) =
        w.paint_image_with_options(b, b, Default::default(), img.clone(), 0, false, options)
    {
        eprintln!("图片图集上传失败：{error}");
    }
}
/// 所有层共用原图坐标系。取整只用于求覆盖范围，实际绘制时保留浮点位置。
#[derive(Clone, Copy)]
struct Grid {
    scale: u32,
    size: (u32, u32),
    rect: Rect,
    rotation: Rotation,
}
impl Grid {
    fn new(scale: u32, (w, h): (u32, u32), rect: Rect, rotation: Rotation) -> Self {
        Self {
            scale,
            size: (w.div_ceil(scale), h.div_ceil(scale)),
            rect,
            rotation,
        }
    }
    fn project(&self, (x, y, b, h): (u32, u32, u32, u32), o: Point<Pixels>) -> Bounds<Pixels> {
        let dx = self.rect.w / self.size.0 as f64;
        let dy = self.rect.h / self.size.1 as f64;
        // 同一整数边只投影一次。不能用左端加独立舍入的宽度去猜右端。
        let at = |x: u32, y: u32| {
            o + point(
                px((self.rect.x + x as f64 * dx) as f32),
                px((self.rect.y + y as f64 * dy) as f32),
            )
        };
        Bounds::from_corners(at(x, y), at(x + b, y + h))
    }
    /// margin 为视口外的预热圈数；平移时先取紧邻块而不是从左上开始扫描。
    fn keys(&self, area: Bounds<Pixels>, margin: u32) -> impl Iterator<Item = Tile> {
        let v = self.rotation.viewport(
            self.rect,
            (
                f32::from(area.size.width) as f64,
                f32::from(area.size.height) as f64,
            ),
        );
        let range = |pos: f64, span: f64, pixels: u32, start: f64, edge: f64| {
            let step = span / pixels as f64;
            let first = ((start - pos) / step).floor() as u32 / SIDE * SIDE;
            let end = ((start + edge - pos) / step).ceil() as u32;
            first.saturating_sub(margin * SIDE)..end.saturating_add(margin * SIDE).min(pixels)
        };
        let xs = range(self.rect.x, self.rect.w, self.size.0, v.x, v.w);
        let ys = range(self.rect.y, self.rect.h, self.size.1, v.y, v.h);
        let s = self.scale;
        ys.step_by(SIDE as usize)
            .flat_map(move |y| xs.clone().step_by(SIDE as usize).map(move |x| (s, x, y)))
    }
}

fn distance((s, x, y): Tile, center: (f64, f64)) -> u64 {
    let dx = (x + SIDE / 2) as f64 * s as f64 - center.0;
    let dy = (y + SIDE / 2) as f64 * s as f64 - center.1;
    (dx * dx + dy * dy) as u64
}

/// 预取与绘制分开：只准备视口即将覆盖的区域，不把预取结果直接画到窗口。
/// 从固定顺序取前 limit 块，静止时不会在预算边缘反复生成和淘汰同一块。
struct Lookahead {
    area: Bounds<Pixels>,
    original: (u32, u32),
    focus: (f64, f64),
    ratio: f64,
    target: f64,
}
impl Lookahead {
    fn plan(&self, grid: &Grid, preview: u32, limit: usize) -> Vec<Tile> {
        let scale = grid.scale;
        let mut keys = Vec::new();
        let by_focus = |k: &Tile| distance(*k, self.focus);
        let mut layer = |s, rect, cap: usize| {
            let base = keys.len();
            keys.extend(Grid::new(s, self.original, rect, grid.rotation).keys(self.area, 0));
            keys[base..].sort_unstable_by_key(by_focus);
            keys.truncate(base + cap);
        };
        if scale * 2 < preview {
            // 父块覆盖面积大，保留它们可让反向滚轮直接切回，而非退到快览。
            layer(scale * 2, grid.rect, limit / 3);
        }
        if scale > 1 && self.ratio.max(self.target) * scale as f64 >= 0.68 {
            layer(
                scale / 2,
                grid.rect,
                if scale == preview {
                    limit
                } else {
                    limit * 2 / 3
                },
            );
        }
        if scale == preview && scale > 2 {
            // 适页时预热「1:1」按钮会打开的中心区域。不要枚举整幅原图的块。
            let r = grid.rect;
            let factor = 1. / self.ratio;
            let x = f32::from(self.area.size.width) as f64 / 2.;
            let y = f32::from(self.area.size.height) as f64 / 2.;
            layer(
                1,
                Rect {
                    x: x + (r.x - x) * factor,
                    y: y + (r.y - y) * factor,
                    w: r.w * factor,
                    h: r.h * factor,
                },
                limit,
            );
        }
        if scale < preview {
            let current = grid
                .keys(self.area, 0)
                .collect::<std::collections::HashSet<_>>();
            let start = keys.len();
            keys.extend(grid.keys(self.area, 1).filter(|k| !current.contains(k)));
            keys[start..].sort_unstable_by_key(by_focus);
        }
        keys.truncate(limit);
        keys
    }
}

/// RenderImage 的 id 随解码源、色彩变换和方向一起换代（连封面和第 0 帧也不同）。
/// 另记播放修订和帧号，防止同一张缓存帧被跳转后，旧任务越过取消点。
#[derive(Clone, Copy, PartialEq, Eq)]
struct ReductionKey {
    source: gpui::ImageId,
    frame: Option<(usize, u64)>,
    size: (u32, u32),
}
impl Asset {
    fn reduction_key(&self, size: (u32, u32)) -> ReductionKey {
        ReductionKey {
            source: self.preview.as_ref().unwrap().1.id,
            frame: self.player.as_ref().map(|p| (p.current, p.revision)),
            size,
        }
    }
}

fn image_size(img: &Image) -> (u32, u32) {
    let size = img.size(0);
    (size.width.0 as u32, size.height.0 as u32)
}

pub(super) fn reduce(
    img: &Image,
    size: (u32, u32),
    active: impl Fn() -> bool + Sync,
) -> Option<Image> {
    // 在直通 BGRA 上按通道同权处理，既不复制整张源图，也不多交换一次红蓝。
    asakoview_image::shrink_area(img.as_bytes(0)?, image_size(img), size, active).map(bgra_texture)
}

fn reduction_size(
    (sw, sh): (u32, u32),
    bounds: Bounds<Pixels>,
    dpi: f32,
    budget: usize,
) -> Option<(u32, u32)> {
    // 与 GPUI 0.3 的 Window::snap_bounds 一致：分别取整两端，恰好半像素向零取。
    // 只对宽高四舍五入在 125% / 150% DPI 下可能差一列，触发不必要的二次插值。
    let edge = |px: Pixels| {
        let v = f32::from(px) * dpi;
        (v.abs() - 0.5).ceil().copysign(v)
    };
    let dw = (edge(bounds.right()) - edge(bounds.left())).max(1.) as u32;
    let dh = (edge(bounds.bottom()) - edge(bounds.top())).max(1.) as u32;
    (dw <= sw
        && dh <= sh
        && (dw <= sw / 2 || dh <= sh / 2)
        && dw as usize * dh as usize * 4 <= budget)
        .then_some((dw, dh))
}

/// 只缓存一个设备尺寸的派生层。静图、暂停/跳转和首帧走异步补齐；正常播放
/// 由解码线程在下一帧截止前预先完成。任务未就绪时继续画原层，不阻塞 UI。
fn reduced_image(
    id: TabId,
    path: &Path,
    bounds: Bounds<Pixels>,
    dpi: f32,
    cx: &mut App,
) -> Option<Image> {
    let budget = ((app(cx).config.cache_limit_mb << 20) / 8).min(16 << 20);
    let p = pic_mut(cx, id);
    let a = p.assets.get_mut(path)?.display_mut();
    let preview = &a.preview.as_ref()?.1;
    // 显式采样直接取对应级的纹理，并同步撤销动画工作者的 CPU 缩小需求。
    let target = if p.prefs.sampling != Default::default()
        || p.window_hidden
        || p.camera.zoom_target().is_some()
    {
        None
    } else {
        reduction_size(image_size(preview), bounds, dpi, budget)
    };
    if let Some(player) = &a.player {
        player.set_target_size(target);
    }
    let Some(size) = target else {
        if let Some(old) = a.clear_reduction() {
            release(old, cx);
        }
        return None;
    };
    let key = a.reduction_key(size);
    if let Some((k, img)) = &a.reduced
        && *k == key
    {
        return Some(img.clone());
    }
    if a.reducing.as_deref() == Some(&key) {
        return None;
    }
    let source = preview.clone();
    let ticket = Arc::new(key);
    let weak = Arc::downgrade(&ticket);
    a.reducing = Some(ticket);
    let path = path.to_owned();
    let cancel = weak.clone();
    let job =
        cx.background_spawn(async move { reduce(&source, size, || cancel.strong_count() != 0) });
    cx.spawn(async move |cx| {
        let Some(image) = job.await else { return };
        cx.update(|cx| {
            let Some(e) = state(cx).sessions.get_mut(&id) else {
                return;
            };
            let owner = e.owner;
            let Some(p) = e.picture_mut() else { return };
            let Some(a) = p.assets.get_mut(&path) else {
                return;
            };
            let a = a.display_mut();
            // 新任务替换令牌后，即使尺寸恰好又变回来也不能接收上一轮的像素。
            if weak.strong_count() == 0
                || a.preview.is_none()
                || a.reduction_key(size) != key
                || p.window_hidden
            {
                return;
            }
            a.reducing = None;
            if let Some((_, old)) = a.reduced.replace((key, image)) {
                release(old, cx);
            }
            cx.notify(owner);
        });
    })
    .detach();
    None
}

fn display_scale(preview: u32, size: (u32, u32), rect: Rect, dpi: f32) -> u32 {
    let ratio = (rect.w / size.0 as f64).max(rect.h / size.1 as f64) * dpi as f64;
    let mut scale = preview;
    while scale > 1 && ratio * scale as f64 > 1.00001 {
        scale /= 2;
    }
    scale
}

pub(super) fn paint(
    id: TabId,
    path: &Path,
    rect: Rect,
    area: Bounds<Pixels>,
    mut draws: Option<&mut Vec<present::Draw>>,
    w: &mut Window,
    cx: &mut App,
) {
    let p = pic(cx, id);
    let rotation = Rotation::new(p.free_angle_deg);
    let Some((iw, ih)) = p.assets.get(path).and_then(|a| a.display().size) else {
        return;
    };
    let rect = rotation.source(rect, (iw as f64, ih as f64));
    let base = rect.bounds(area.origin);
    let projection = present::Projection {
        rotation,
        center: base.center(),
        sampling: sampling::gpu(p.prefs.sampling),
    };
    // 裁剪矩形固定在屏幕坐标，不能拿它裁旋转后的局部瓦片。切换布局仅重切
    // 可见瓦片，不重读原图；任意两个非零角度之间可直接共用同一批瓦片。
    if draws.is_some() && p.assets[path].display().core_tiles != rotation.active() {
        let a = pic_mut(cx, id).assets.get_mut(path).unwrap().display_mut();
        a.core_tiles = rotation.active();
        a.cutting = None;
        let old = std::mem::take(&mut a.tiles);
        for img in old.into_values() {
            release(img, cx);
        }
    }
    // 只有小地图不记录提交；候场只回放上一次绘制，不会进入这里。
    let mini = draws.is_none();
    let reduced = if mini || frame::tracking(w) {
        None
    } else {
        reduced_image(id, path, base, w.scale_factor(), cx)
    };
    let p = pic_mut(cx, id);
    let Some(a) = p.assets.get_mut(path) else {
        return;
    };
    let a = a.display_mut();
    let Some((preview_scale, preview)) = &a.preview else {
        if let Some(draft) = a.main_draft() {
            record(w, &mut draws, base, area, &draft.image, projection);
            // 只在真正向主画布发出绘制命令时采样，忽略小地图和后台解码结果。
            #[cfg(feature = "smoke")]
            if !mini && let Some(stats) = &p.strip_stats {
                stats
                    .borrow_mut()
                    .record(draft.quality, image_size(&draft.image));
            }
        }
        return;
    };
    let preview = reduced.as_ref().unwrap_or(preview);
    if mini || a.player.is_some() {
        record(w, &mut draws, base, area, preview, projection);
        return;
    }
    let size = a.size.unwrap();
    let ratio = (rect.w / size.0 as f64).max(rect.h / size.1 as f64) * w.scale_factor() as f64;
    // 选择不必放大的最省一级。在 50% 以上一律使用原图；分块源不受概览倍率限制。
    let mut scale = display_scale(*preview_scale, size, rect, w.scale_factor());
    // 后台可能只留下上一次的可见块。细节源重新就绪前仍按原倍率画这些块。
    if a.pyramid.is_none() && a.tiles.is_empty() && !a.frame_only {
        scale = a
            .levels
            .iter()
            .map(|(s, _)| *s)
            .filter(|s| *s >= scale)
            .min()
            .unwrap_or(*preview_scale);
    }
    let grid = Grid::new(scale, size, rect, rotation);
    if a.viewport.is_some_and(|(last, _)| last.scale != grid.scale) {
        // 换层即撤销旧切块；同层平移保留相邻块，避免连续拖动时饿死工作线程。
        a.cutting = None;
    }
    a.viewport = Some((grid, area));
    let mut need = Vec::new();
    let mut visible = 0;
    if scale == *preview_scale {
        record(w, &mut draws, base, area, preview, projection);
        if a.pyramid.is_none() && a.tiles.len() <= a.warm_slots {
            return;
        }
    } else if rotation.active() {
        // D3D 对独立图块的所有采样核执行 texel_bounds clamp。无重叠的四边形
        // 严格共享边，避免半透明像素被画两遍。缺块时整页回退，绝不叠加概览。
        let keys = grid.keys(area, 0).collect::<Vec<_>>();
        visible = keys.len();
        need.extend(keys.iter().filter(|k| !a.tiles.contains_key(k)).copied());
        if !need.is_empty() {
            record(w, &mut draws, base, area, preview, projection);
        } else {
            for k @ (_, x, y) in keys {
                let target = grid.project(
                    (x, y, SIDE.min(grid.size.0 - x), SIDE.min(grid.size.1 - y)),
                    area.origin,
                );
                record(w, &mut draws, target, area, &a.tiles[&k], projection);
            }
        }
    } else {
        for key @ (_, x, y) in grid.keys(area, 0) {
            visible += 1;
            let clip = grid.project(
                (x, y, SIDE.min(grid.size.0 - x), SIDE.min(grid.size.1 - y)),
                area.origin,
            );
            let mut k = key;
            // 切层时沿同一条树枝向上找最近已就绪的父块，避免退回最小整图。
            // 每个屏幕区域只画一次；在透明背景上也不会出现叠色或双影。
            let (bounds, img) = loop {
                if let Some(img) = a.tiles.get(&k) {
                    let level = Grid::new(k.0, size, rect, rotation);
                    let padded = tile_bounds(k.1, k.2, level.size.0, level.size.1);
                    break (level.project(padded, area.origin), img);
                }
                if k == key {
                    need.push(key)
                }
                if k.0 * 2 >= *preview_scale {
                    break (base, preview);
                }
                k = (k.0 * 2, k.1 / 2 / SIDE * SIDE, k.2 / 2 / SIDE * SIDE);
            };
            record(w, &mut draws, bounds, clip, img, projection);
        }
    }
    if a.frame_only && !need.is_empty() {
        a.frame_only = false;
        w.request_animation_frame();
    }
    if a.cutting.is_some() || a.error.is_some() || !a.ready {
        return;
    }
    let large = a.pyramid.is_some();
    let budget = visible + a.warm_slots;
    if !large && need.is_empty() && a.tiles.len() <= budget {
        return;
    }
    let middle = (
        f32::from(area.size.width) as f64 * 0.5,
        f32::from(area.size.height) as f64 * 0.5,
    );
    let (target, cursor) = p.camera.zoom_target().unwrap_or((ratio, middle));
    let cursor = rotation.inverse(cursor, rect.center());
    let focus = (
        (cursor.0 - rect.x) * size.0 as f64 / rect.w,
        (cursor.1 - rect.y) * size.1 as f64 / rect.h,
    );
    let by_focus = |k: &Tile| distance(*k, focus);
    need.sort_unstable_by_key(by_focus);
    let warm = if large {
        Lookahead {
            area,
            original: size,
            focus,
            ratio,
            target,
        }
        .plan(&grid, *preview_scale, budget - visible)
    } else {
        Vec::new()
    };
    need.extend(warm.iter().filter(|k| !a.tiles.contains_key(k)).copied());
    let orientation = p.orientation;
    // 先为本批次腾出位置，否则最后一批切片交付后窗口停帧，可能长期超额。
    need.truncate(6);
    let projected = a.tiles.len() + need.len();
    if projected > budget {
        let mut keep = warm.into_iter().collect::<std::collections::HashSet<_>>();
        if scale < *preview_scale {
            keep.extend(grid.keys(area, 0));
        }
        let mut cold = a
            .tiles
            .keys()
            .filter(|k| !keep.contains(k))
            .copied()
            .collect::<Vec<_>>();
        cold.sort_unstable_by_key(|k| (k.0.abs_diff(scale), by_focus(k)));
        let excess = projected - budget;
        for key in cold.into_iter().rev().take(excess) {
            if let Some(img) = pic_mut(cx, id)
                .assets
                .get_mut(path)
                .unwrap()
                .display_mut()
                .tiles
                .remove(&key)
            {
                cx.drop_image(img, Some(w));
            }
        }
    }
    if need.is_empty() {
        return;
    }
    let a = pic_mut(cx, id).assets.get_mut(path).unwrap().display_mut();
    let ticket = Arc::new(());
    let active = Arc::downgrade(&ticket);
    let current = active.clone();
    a.cutting = Some(ticket);
    let path = path.to_owned();
    // 一次只发一小批；完成后从最新视口重新规划，不积压过时的拖拽任务。
    let levels = a.levels.clone();
    let pyramid = a.pyramid.clone();
    let color = a.color.clone();
    let job = cx.background_spawn(async move {
        need.into_par_iter()
            .map(|key @ (s, x, y)| -> anyhow::Result<_> {
                let active = || active.strong_count() != 0;
                if !active() {
                    return Ok(None);
                }
                let (w, h) = (size.0.div_ceil(s), size.1.div_ceil(s));
                let bounds = if rotation.active() {
                    (x, y, SIDE.min(w - x), SIDE.min(h - y))
                } else {
                    tile_bounds(x, y, w, h)
                };
                let image = if let Some((_, source)) = levels.iter().find(|(scale, _)| *scale == s)
                {
                    let view = if pyramid.is_some() {
                        orientation
                    } else {
                        Orientation::default()
                    };
                    let Some(im) = cut(source, bounds, view, active)? else {
                        return Ok(None);
                    };
                    im
                } else {
                    let source = pyramid
                        .as_ref()
                        .ok_or_else(|| anyhow::anyhow!(tr("大图细节层不可用")))?;
                    let Some(mut pixels) =
                        source.read_region_while(s, bounds, orientation.as_exif(), active)?
                    else {
                        return Ok(None);
                    };
                    color.convert(&mut pixels, &active)?;
                    if !active() {
                        return Ok(None);
                    }
                    texture(pixels)
                };
                Ok(active().then_some((key, image)))
            })
            .collect::<anyhow::Result<Vec<_>>>()
    });
    cx.spawn(async move |cx| {
        let result = job.await;
        cx.update(|cx| {
            let Some(e) = state(cx).sessions.get_mut(&id) else {
                return;
            };
            let owner = e.owner;
            let Some(p) = e.picture_mut() else { return };
            let Some(a) = p.assets.get_mut(&path) else {
                return;
            };
            let a = a.display_mut();
            // 令牌归这一份源和色彩管线所有；换源、改色、转向、回收都会撤销。
            if p.orientation == orientation
                && let Some(ticket) = current.upgrade()
                && a.finish_cut(&ticket)
                && p.parked_at.is_none()
                && a.visible.load(Ordering::Relaxed)
            {
                match result {
                    Ok(tiles) => a.tiles.extend(tiles.into_iter().flatten()),
                    Err(err) => a.error = Some(err),
                }
                cx.notify(owner);
            }
        });
    })
    .detach();
}

fn cut(
    source: &RgbaImage,
    area: (u32, u32, u32, u32),
    view: Orientation,
    active: impl Fn() -> bool,
) -> anyhow::Result<Option<Image>> {
    let (l, t, b, h) = asakoview_image::source_region(source.dimensions(), area, view.as_exif())?;
    let sw = source.width();
    // 按行读取，裁剪与 RGBA → BGRA 合成一次遍历，避免整块二次读写。
    let mut pixels = RgbaImage::new(b, h);
    let pitch = sw as usize * 4;
    let begin = (t as usize * sw as usize + l as usize) * 4;
    for (i, row) in pixels.as_mut().chunks_exact_mut(b as usize * 4).enumerate() {
        if i % 32 == 0 && !active() {
            return Ok(None);
        }
        let pos = begin + i * pitch;
        let end = pos + row.len();
        let src = source.as_raw()[pos..end].as_chunks::<4>().0;
        for (dst, &[r, g, b, a]) in row.as_chunks_mut::<4>().0.iter_mut().zip(src) {
            *dst = [b, g, r, a];
        }
    }
    Ok(active().then(|| bgra_texture(view.apply(pixels))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_shares_full_rgba_and_never_promotes_a_mip() -> anyhow::Result<()> {
        use asakoview_image::edit::doc::EditSource;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("source.png");
        let original = Arc::new(RgbaImage::new(303, 201));
        original.save(&path)?;
        let mut asset = Asset {
            stamp: Some(SourceStamp::read(&path)?),
            levels: vec![(2, Arc::new(RgbaImage::new(152, 101)))],
            preview: Some((2, texture(RgbaImage::new(152, 101)))),
            ..Default::default()
        };
        assert!(edit_asset(&asset, true).is_none());
        asset.levels.push((1, original.clone()));
        assert!(edit_asset(&asset, false).is_none());
        let handoff = edit_asset(&asset, true).unwrap();
        assert!(
            matches!(handoff.original, Some(EditSource::Pixels(p)) if Arc::ptr_eq(&p, &original))
        );
        assert!(handoff.texture.is_some());
        Ok(())
    }
    #[test]
    fn renamed_gif_requests_timeline_but_renamed_still_does_not() -> anyhow::Result<()> {
        let d = tempfile::tempdir()?;
        let file = d.path().join("animated.jpg");
        for (format, expected) in [
            (image::ImageFormat::Gif, true),
            (image::ImageFormat::Png, false),
        ] {
            image::RgbaImage::new(32, 32).save_with_format(&file, format)?;
            let a = Asset {
                size: Some((32, 32)),
                ready: true,
                probe: Some(asakoview_image::probe_file(&file)?),
                ..Default::default()
            };
            assert_eq!(a.needs_player(), expected);
        }
        Ok(())
    }
    #[test]
    fn cuts_match_rotated_odd_levels_including_guard_pixels() -> anyhow::Result<()> {
        for scale in [1, 2, 4, 8] {
            let (w, h) = (1551u32.div_ceil(scale), 37u32.div_ceil(scale));
            let src = RgbaImage::from_fn(w, h, |x, y| {
                image::Rgba([x as u8, y as u8, (x * y) as u8, (x ^ y) as u8])
            });
            for turns in 0..4 {
                for (mirror_x, mirror_y) in [(false, false), (true, false), (false, true)] {
                    let view = Orientation {
                        turns,
                        mirror_x,
                        mirror_y,
                    };
                    let expected = view.apply(src.clone());
                    let (w, h) = expected.dimensions();
                    for x in (0..w).step_by(SIDE as usize) {
                        for y in (0..h).step_by(SIDE as usize) {
                            let area @ (l, t, b, d) = tile_bounds(x, y, w, h);
                            let tile = cut(&src, area, view, || true)?.unwrap();
                            let reference = texture(
                                image::imageops::crop_imm(&expected, l, t, b, d).to_image(),
                            );
                            assert_eq!(tile.size(0), reference.size(0));
                            assert_eq!(tile.as_bytes(0), reference.as_bytes(0));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn late_tiles_cannot_complete_a_new_batch_even_after_a_full_turn() {
        let old = Arc::new(());
        let latest = Arc::new(());
        let mut a = Asset {
            cutting: Some(latest.clone()),
            ..Default::default()
        };
        assert!(!a.finish_cut(&old));
        assert!(a.finish_cut(&latest));
        assert!(!a.finish_cut(&latest));
    }

    #[test]
    fn cache_and_screen_release_each_displayed_texture_once() {
        let mut a = Asset::default();
        let mut dropped = vec![];
        let frame = || texture(RgbaImage::new(1, 1));
        let mut current = frame();
        assert!(a.present(current.clone(), true).is_none());
        for _ in 0..200 {
            let next = frame();
            // 冻结旧画面时逐出，只有下次跳转才真释放它。
            assert!(a.evict(current.clone()).is_none());
            let old = a.present(next.clone(), true).unwrap();
            assert_eq!(old.id, current.id);
            dropped.push(old.id);
            // 正常续播，已显示但不在屏幕上的纹理由淘汰事件释放。
            current = frame();
            assert!(a.present(current.clone(), true).is_none());
            let old = a.evict(next.clone()).unwrap();
            assert_eq!(old.id, next.id);
            dropped.push(old.id);
            assert!(a.evict(next).is_none());
            assert!(a.evict(frame()).is_none());
            assert_eq!(a.anim_retained.len(), 1);
        }
        assert_eq!(dropped.into_iter().collect::<HashSet<_>>().len(), 400);
    }

    #[test]
    fn tilted_grid_uses_inverse_viewport_and_shared_inner_edges() {
        // 原图很大且视口偏在左上角；不能按屏幕坐标切片，亦不应枚举整张图。
        let src = Rect {
            x: -2200.25,
            y: -4100.125,
            w: 9216.,
            h: 9216.,
        };
        let grid = Grid::new(1, (9216, 9216), src, Rotation::new(37.));
        let area = Bounds::new(point(px(12.), px(83.)), size(px(917.), px(649.)));
        let keys = grid.keys(area, 0).collect::<HashSet<_>>();
        assert!(keys.len() < 16);
        for screen in [(0., 0.), (916., 0.), (0., 648.), (916., 648.), (458., 324.)] {
            let (x, y) = grid.rotation.inverse(screen, src.center());
            let tx = (x - src.x) as u32 / SIDE * SIDE;
            let ty = (y - src.y) as u32 / SIDE * SIDE;
            assert!(keys.contains(&(1, tx, ty)));
            let a = grid.project((tx, ty, SIDE, SIDE), area.origin);
            let b = grid.project((tx + SIDE, ty, SIDE, SIDE), area.origin);
            assert_eq!(a.right(), b.left());
        }
    }

    #[test]
    fn display_filter_uses_device_size_and_keeps_straight_original() {
        let rect = Bounds::new(point(px(0.), px(0.)), size(px(1.), px(1.)));
        let offset = Bounds::new(point(px(0.4), px(0.)), size(px(1.), px(1.)));
        assert_eq!(reduction_size((8, 8), offset, 1.25, 16), Some((2, 1)));
        assert_eq!(reduction_size((8, 8), rect, 2., 16), Some((2, 2)));
        assert_eq!(reduction_size((8, 8), rect, 2., 15), None);
        assert_eq!(reduction_size((8, 8), rect, 8., 256), None);
        let original =
            texture(RgbaImage::from_raw(2, 1, vec![255, 255, 255, 255, 0, 255, 0, 0]).unwrap());
        let reduced = reduce(&original, (1, 1), || true).unwrap();
        assert_eq!(reduced.as_bytes(0).unwrap(), [255, 255, 255, 128]);
        assert_eq!(
            original.as_bytes(0).unwrap(),
            [255, 255, 255, 255, 0, 255, 0, 0]
        );
    }
}

#[test]
fn repeated_spread_paths_are_one_physical_job() {
    let files = [PathBuf::from("a"), "a".into(), "b".into(), "b".into()];
    let (jobs, visible) = unique_paths(&files[..2], files.iter());
    assert_eq!(visible, 1);
    assert_eq!(jobs, [Some(&files[0]), Some(&files[2]), None, None]);
}
