//! 只把快览和可见细节交给图集。高分辨率原图用 Arc 在后台按需切片，
//! 从不在滚轮帧复制整图，也不让一张大图在转成图块的瞬间吃两份原图内存。
use super::*;
use asakoview_image::Pyramid;
use asakoview_image::edit::SourceStamp;
use image::RgbaImage;
use rayon::prelude::*;
use std::sync::{
    LazyLock,
    atomic::{AtomicBool, Ordering},
};

pub(super) mod parked;

// 限制所有窗口同时运行的重型解码数。等待者是可撤销的异步任务，
// 正在运行的解码即使被切走，也要到真正归还像素内存后才允许下一张开始。
static SLOTS: LazyLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> =
    LazyLock::new(|| {
        let (tx, rx) = async_channel::bounded(2);
        for _ in 0..2 {
            tx.try_send(()).unwrap();
        }
        (tx, rx)
    });
pub(super) struct Permit;
pub(super) async fn permit() -> Permit {
    SLOTS.1.recv().await.expect("常驻图片任务通道");
    Permit
}
impl Drop for Permit {
    fn drop(&mut self) {
        let _ = SLOTS.0.try_send(());
    }
}

const SIDE: u32 = 768;
type Tile = (u32, u32, u32);
#[derive(Default)]
pub(super) struct Asset {
    pub size: Option<(u32, u32)>,
    /// 可安全交接给整图编辑器的静态版本戳（动图激活后会清空）。
    stamp: Option<SourceStamp>,
    /// 磁盘原件版本戳（用于切回后台标签时校验文件是否变动，不受动图暂停/释放影响）。
    file_stamp: Option<SourceStamp>,
    // 保留快览而释放细节时也要记得这是分块图，不能把快览传给整图编辑器。
    pub tiled: bool,
    pyramid: Option<Arc<Pyramid>>,
    pub color: color::DisplayColor,
    pub error: Option<String>,
    pub(super) preview: Option<(u32, Image)>,
    preview_cached: bool,
    anim_retained: Vec<Image>,
    pub(super) levels: Vec<(u32, Arc<RgbaImage>)>,
    tiles: HashMap<Tile, Image>,
    // 仅记录最后一次绘制的投影；切走且预算不足时才计算哪些图块能回收。
    viewport: Option<(Grid, Bounds<Pixels>)>,
    cutting: bool,
    // 后台已回收解码源，但原来的屏幕仍可完整绘制；只有视口出现缺块才重新请求。
    pub(super) frame_only: bool,
    ready: bool,
    loading: Option<gpui::Task<()>>,
    waiting: bool,
    visible: Arc<AtomicBool>,
    playing: Option<gpui::Task<()>>,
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
fn bgra_texture(pixels: RgbaImage) -> Image {
    Arc::new(RenderImage::new([image::Frame::new(pixels)]))
}

impl Picture {
    /// 真窗口回归用纹理身份判断是否重新上传，而非只看画布上是否存在像素。
    pub(crate) fn smoke_tile(&self) -> Option<&Image> {
        self.assets
            .get(&self.path)?
            .tiles
            .iter()
            .find_map(|(key, image)| (key.0 == 1).then_some(image))
    }
}

impl Asset {
    fn needs_player(&self, path: &Path) -> bool {
        self.ready
            && self.playing.is_none()
            && self.size.is_some_and(asakoview_image::can_animate)
            && (DocumentKind::from_path(path) != Some(DocumentKind::Image)
                || path.extension().is_some_and(|e| {
                    ["gif", "webp", "png", "apng"]
                        .iter()
                        .any(|ext| e.eq_ignore_ascii_case(ext))
                }))
    }
    fn drop_anim_cache(&mut self, cx: &mut App) {
        let current = self.preview.as_ref().map(|(_, im)| im.id);
        for image in self.anim_retained.drain(..) {
            if Some(image.id) != current {
                cx.drop_image(image, None);
            }
        }
        self.preview_cached = false;
    }
    fn discard(&mut self, cx: &mut App, all: bool) {
        self.pyramid = None;
        self.levels.clear();
        self.playing = None;
        if self.player.take().is_some() {
            self.stamp = None;
        }
        self.drop_anim_cache(cx);
        self.frame_only = false;
        self.viewport = None;
        self.cutting = false;
        for (_, image) in self.tiles.drain() {
            cx.drop_image(image, None);
        }
        if all && let Some((_, image)) = self.preview.take() {
            cx.drop_image(image, None);
        }
        self.ready = self.preview.as_ref().is_some_and(|(s, _)| *s == 1);
    }
}
/// 先移出纹理，再清理浏览层；图集中的这一项从此由编辑器负责释放。
pub(super) fn take_preview(p: &mut Picture) -> Option<(SourceStamp, (u32, u32), Image)> {
    if p.orientation != Orientation::default() || p.prefs.color_target != ColorTarget::Original {
        return None;
    }
    let asset = p.assets.get_mut(&p.path)?;
    if asset.tiled || asset.player.is_some() || asset.error.is_some() {
        return None;
    }
    Some((asset.stamp?, asset.size?, asset.preview.take()?.1))
}

pub(super) fn clear(id: TabId, cx: &mut App) {
    let p = pic_mut(cx, id);
    p.last_frame.clear();
    p.recent_previews.clear();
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
        clear(id, cx);
        return;
    }
    let p = pic_mut(cx, id);
    p.last_frame.clear();
    p.recent_previews.clear();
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
                dropped.push(old_preview);
                a.viewport = None;
                a.cutting = false;
                kept.insert(path, a);
                continue;
            }
            a.preview = Some((scale, old_preview));
        }
        a.discard(cx, true);
    }
    pic_mut(cx, id).assets = kept;
    for img in dropped {
        cx.drop_image(img, None);
    }
}

enum Output {
    Color(color::DisplayColor),
    Preview(
        (u32, u32),
        u32,
        Image,
        Option<SourceStamp>,
        Option<Arc<Pyramid>>,
    ),
    Detail(u32, Arc<RgbaImage>),
    Finish(Result<bool, String>),
}
fn request(
    id: TabId,
    path: PathBuf,
    delay: u64,
    preview_only: bool,
    cx: &mut Context<WorkspaceWindow>,
) {
    let p = pic(cx, id);
    let target = p.prefs.color_target.clone();
    let orientation = p.orientation;
    let visible = p.assets[&path].visible.clone();
    let keep = (app(cx).config.cache_limit_mb << 20) / 3;
    let key = path.clone();
    let task = cx.spawn(async move |_, cx| {
        if delay > 0 {
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
        }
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
            let result = if preview_only && !visible.load(Ordering::Relaxed) {
                // 反向预读只需要最小快览层，走逐级释放中间层的低峰值接口。
                asakoview_image::load_preview_for_display(
                    &file,
                    || !tx.is_closed(),
                    managed,
                    |pixels, icc| {
                        if managed {
                            let color = color::DisplayColor::new(icc, &target);
                            color.convert(pixels, &|| !tx.is_closed())?;
                            let _ = tx.send_blocking(Output::Color(color));
                        }
                        Ok(())
                    },
                )
                .map(|maybe| {
                    if let Some((l, stamp)) = maybe {
                        let pixels = orientation.apply(l.pixels);
                        let dims = if orientation.turns.is_multiple_of(2) {
                            (l.width, l.height)
                        } else {
                            (l.height, l.width)
                        };
                        full = l.scale == l.pyramid.as_ref().map_or(1, |p| p.overview_scale());
                        let _ = tx.send_blocking(Output::Preview(
                            dims,
                            l.scale,
                            texture(pixels),
                            stamp,
                            l.pyramid,
                        ));
                    }
                })
            } else {
                asakoview_image::load_for_display(
                    &file,
                    || !tx.is_closed(),
                    managed,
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
                        if !first
                            && !visible.load(Ordering::Relaxed)
                            && (preview_only || cost > keep)
                        {
                            return false;
                        }
                        let pixels = orientation.apply(l.pixels);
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
                )
            };
            let _ = tx.send_blocking(Output::Finish(
                result.map(|_| full).map_err(|e| format!("{e:#}")),
            ));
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
                let parked = p.parked_at.is_some();
                let Some(a) = p.assets.get_mut(&path) else {
                    return;
                };
                let show = a.visible.load(Ordering::Relaxed);
                let mut stale = Vec::new();
                match message {
                    Output::Color(color) => a.color = color,
                    Output::Preview(size, scale, image, stamp, pyramid) => {
                        a.tiled = pyramid.is_some();
                        a.pyramid = pyramid.filter(|_| show);
                        // 邻图升档时原件可能已更换，不能把新尺寸或新版本贴到旧像素上。
                        if a.preview.is_some()
                            && (a.stamp != stamp || stamp.is_none())
                            && let Some((_, old)) = a.preview.take()
                        {
                            a.levels.clear();
                            a.cutting = false;
                            a.viewport = None;
                            stale.push(old);
                            stale.extend(a.tiles.drain().map(|(_, tile)| tile));
                        }
                        a.size = Some(size);
                        if a.preview.is_none() {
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
                            Ok(full) => a.ready = full && (!a.tiled || a.pyramid.is_some()),
                            Err(error) => a.error = Some(error),
                        }
                    }
                }
                for image in stale {
                    cx.drop_image(image, None);
                }
                if parked && done {
                    // 切走时已在解码的当前图可完成一次，但也要计入后台总预算。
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
    let a = pic_mut(cx, id).assets.get_mut(&key).unwrap();
    a.waiting = true;
    a.loading = Some(task);
}

/// 热区保留当前跨页和两侧邻图，冷区只留快览。预算按实际像素计，不让大相册无限增长。
/// 上一帧尚在屏幕上时始终保留，避免新帧解码期间图集被回收、画面闪白。
fn keep_previews(id: TabId, active: &[PathBuf], cx: &mut App) -> Vec<PathBuf> {
    let budget = ((app(cx).config.cache_limit_mb << 20) / 6).min(64 << 20);
    let p = pic_mut(cx, id);
    let mut recent = std::mem::take(&mut p.recent_previews);
    for (path, _) in &p.last_frame {
        recent.retain(|k| k != path);
        recent.push_front(path.clone());
    }
    let mut used = 0;
    recent.retain(|path| {
        let Some((scale, _)) = p.assets.get(path).and_then(|a| a.preview.as_ref()) else {
            return false;
        };
        let Some((w, h)) = p.assets[path].size else {
            return false;
        };
        let cost = w.div_ceil(*scale) as usize * h.div_ceil(*scale) as usize * 4;
        if used + cost > budget && !p.last_frame.iter().any(|(k, _)| k == path) {
            return false;
        }
        used += cost;
        true
    });
    recent.truncate(24);
    let cold = recent
        .iter()
        .filter(|k| !active.contains(k))
        .cloned()
        .collect();
    p.recent_previews = recent;
    cold
}

pub(super) fn sync(id: TabId, prefetch: bool, cx: &mut Context<WorkspaceWindow>) {
    let p = pic(cx, id);
    let paths = p.visible();
    let settled = paths.iter().all(|k| {
        p.assets
            .get(k)
            .is_some_and(|a| a.ready || a.frame_only || a.error.is_some())
    });
    // 双栏的两个工作集共用解码槽。当前原图已吃掉大半预算时，也不要再为
    // 尚未翻到的两张大图各解码一次再扔掉原图。普通相册仍提前准备前后邻图。
    let keep = (app(cx).config.cache_limit_mb << 20) / 3;
    let prefetch = prefetch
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
    if prefetch && count < len {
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
    let desired = paths.iter().chain(edges.into_iter().flatten());
    let hot = count + edges.into_iter().flatten().count();
    if settled
        && p.last_frame.len() == count
        && paths
            .iter()
            .all(|path| p.last_frame.iter().any(|(k, _)| k == path))
        && desired.clone().enumerate().all(|(i, path)| {
            p.assets.get(path).is_some_and(|a| {
                a.visible.load(Ordering::Relaxed) == (i < count)
                    && (i >= count || !a.needs_player(path))
                    && (a.loading.is_some() || a.preview.is_some() || a.error.is_some())
            })
        })
        && p.assets.len() <= hot + p.recent_previews.len()
    {
        return;
    }
    let rapid = p
        .last_jump
        .is_some_and(|t| t.elapsed() < Duration::from_millis(40));
    let mut desired = desired.cloned().collect::<Vec<_>>();
    if p.assets.len() > count || !p.last_frame.is_empty() {
        desired.extend(keep_previews(id, &desired, cx));
    }
    let p = pic(cx, id);
    // 缩放与播放时绝大多数帧的工作集没变，不要每帧搬动整个 HashMap。
    if settled
        && desired.len() == p.assets.len()
        && desired.iter().enumerate().all(|(i, path)| {
            p.assets.get(path).is_some_and(|a| {
                a.visible.load(Ordering::Relaxed) == (i < count)
                    && (a.error.is_some() || a.loading.is_some() || a.preview.is_some())
                    && (i >= count || !a.needs_player(path))
            })
        })
    {
        return;
    }
    let mut old = std::mem::take(&mut pic_mut(cx, id).assets);
    for (i, path) in desired.into_iter().enumerate() {
        let mut a = old.remove(&path).unwrap_or_default();
        let show = i < count;
        let was = a.visible.swap(show, Ordering::Relaxed);
        if i >= hot {
            // 快速往返命中后可立即绘制，只有真正变成当前图才重新请求细节层。
            a.loading = None;
            a.waiting = false;
            a.discard(cx, false);
        } else if !show && was {
            a.playing = None;
            if a.player.take().is_some() {
                a.stamp = None;
                a.drop_anim_cache(cx);
            }
            // 分块大图按常驻压缩块体积计费，不按虚拟展开体积误杀刚看过的金字塔。
            let resident = a.pyramid.as_ref().map_or_else(
                || {
                    a.size
                        .map_or(usize::MAX, |(w, h)| w as usize * h as usize * 4)
                },
                |pyr| pyr.resident_bytes(),
            );
            if a.preview.is_none() || resident > keep {
                a.discard(cx, false);
                a.loading = None;
            } else {
                for (_, image) in a.tiles.drain() {
                    cx.drop_image(image, None);
                }
            }
        }
        // 只加急仍在预读延迟中的任务；已经进入解码器的邻图原地升档，避免重解。
        let restart = show && !was && a.waiting;
        let load = a.error.is_none()
            && !a.ready
            && !a.frame_only
            && (show || (settled && a.preview.is_none()))
            && (a.loading.is_none() || restart);
        let play = show && a.needs_player(&path);
        pic_mut(cx, id).assets.insert(path.clone(), a);
        if load {
            request(
                id,
                path.clone(),
                if fast {
                    0
                } else if !show {
                    // 优先读前进方向；反方向错开重型解码，只预热切图需要的快览。
                    if i == count { 30 } else { 150 }
                } else if rapid {
                    8
                } else {
                    0
                },
                !fast && i > count,
                cx,
            );
        }
        if play {
            let job = playback::start(id, path.clone(), cx);
            pic_mut(cx, id).assets.get_mut(&path).unwrap().playing = Some(job);
        }
    }
    for (_, mut a) in old {
        a.discard(cx, true);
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
    a.player = Some(player);
    // 确认存在时间轴后马上释放静态封面的高分辨率层；动图使用整帧纹理。
    a.levels.clear();
    for (_, tile) in std::mem::take(&mut a.tiles) {
        cx.drop_image(tile, None);
    }
    cx.notify(owner);
    true
}

pub(super) fn receive(
    cx: &mut App,
    id: TabId,
    path: &Path,
    message: anyhow::Result<playback::Frame>,
) {
    let Some(e) = state(cx).sessions.get_mut(&id) else {
        return;
    };
    let owner = e.owner;
    let Some(a) = e.picture_mut().and_then(|p| p.assets.get_mut(path)) else {
        return;
    };
    let Some(player) = a.player.as_mut() else {
        return;
    };
    let mut to_drop = Vec::new();
    match message {
        Ok(mut frame) => {
            let evicted_list = std::mem::take(&mut frame.evicted);
            for evicted in evicted_list {
                a.anim_retained.retain(|im| im.id != evicted.id);
                if a.preview
                    .as_ref()
                    .is_none_or(|(_, cur)| cur.id != evicted.id)
                {
                    to_drop.push(evicted);
                }
            }
            let accepted = player.receive(&frame);
            if accepted {
                if frame.cached && !a.anim_retained.iter().any(|im| im.id == frame.pixels.id) {
                    a.anim_retained.push(frame.pixels.clone());
                }
                let prev_cached = a.preview_cached;
                a.preview_cached = frame.cached;
                if let Some((_, old)) = a.preview.replace((1, frame.pixels))
                    && !prev_cached
                    && !a.anim_retained.iter().any(|im| im.id == old.id)
                {
                    to_drop.push(old);
                }
            } else {
                for img in to_drop {
                    cx.drop_image(img, None);
                }
                return;
            }
        }
        Err(error) => {
            a.player = None;
            let current = a.preview.as_ref().map(|(_, im)| im.id);
            for img in a.anim_retained.drain(..) {
                if Some(img.id) != current {
                    to_drop.push(img);
                }
            }
            a.preview_cached = false;
            a.error = Some(trf!("动图播放失败：{error:#}", [error]));
        }
    }
    for img in to_drop {
        cx.drop_image(img, None);
    }
    cx.notify(owner);
}

// 一块保留两像素外沿，绘制时只在屏幕坐标裁剪内部，不对源 UV 做整数截断。
fn tile_bounds(x: u32, y: u32, w: u32, h: u32) -> (u32, u32, u32, u32) {
    let l = x.saturating_sub(2);
    let t = y.saturating_sub(2);
    (l, t, (x + SIDE + 2).min(w) - l, (y + SIDE + 2).min(h) - t)
}
#[derive(Clone, Copy)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}
impl Rect {
    fn bounds(self, o: Point<Pixels>) -> Bounds<Pixels> {
        Bounds::new(
            o + point(px(self.x as f32), px(self.y as f32)),
            size(px(self.w as f32), px(self.h as f32)),
        )
    }
}
fn draw(w: &mut Window, b: Bounds<Pixels>, img: &Image) {
    if let Err(error) = w.paint_image(b, b, Default::default(), img.clone(), 0, false) {
        eprintln!("图片图集上传失败：{error}");
    }
}
/// 所有层共用原图坐标系。取整只用于求覆盖范围，实际绘制时保留浮点位置。
#[derive(Clone, Copy)]
struct Grid {
    scale: u32,
    size: (u32, u32),
    rect: Rect,
}
impl Grid {
    fn new(scale: u32, (w, h): (u32, u32), rect: Rect) -> Self {
        Self {
            scale,
            size: (w.div_ceil(scale), h.div_ceil(scale)),
            rect,
        }
    }
    fn project(&self, (x, y, b, h): (u32, u32, u32, u32), o: Point<Pixels>) -> Bounds<Pixels> {
        let dx = self.rect.w / self.size.0 as f64;
        let dy = self.rect.h / self.size.1 as f64;
        Rect {
            x: self.rect.x + x as f64 * dx,
            y: self.rect.y + y as f64 * dy,
            w: b as f64 * dx,
            h: h as f64 * dy,
        }
        .bounds(o)
    }
    /// margin 为视口外的预热圈数；平移时先取紧邻块而不是从左上开始扫描。
    fn keys(&self, area: Bounds<Pixels>, margin: u32) -> impl Iterator<Item = Tile> {
        let range = |pos: f64, span: f64, pixels: u32, edge: Pixels| {
            let step = span / pixels as f64;
            let first = (-pos / step).floor() as u32 / SIDE * SIDE;
            let end = ((f32::from(edge) as f64 - pos) / step).ceil() as u32;
            first.saturating_sub(margin * SIDE)..end.saturating_add(margin * SIDE).min(pixels)
        };
        let xs = range(self.rect.x, self.rect.w, self.size.0, area.size.width);
        let ys = range(self.rect.y, self.rect.h, self.size.1, area.size.height);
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
            keys.extend(Grid::new(s, self.original, rect).keys(self.area, 0));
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

pub(super) fn paint(
    id: TabId,
    path: &Path,
    rect: Rect,
    area: Bounds<Pixels>,
    mini: bool,
    w: &mut Window,
    cx: &mut App,
) {
    let capacity = (app(cx).config.cache_limit_mb << 20) / 4 / ((SIDE + 4) as usize).pow(2) / 4;
    let p = pic_mut(cx, id);
    let Some(a) = p.assets.get_mut(path) else {
        return;
    };
    let Some((preview_scale, preview)) = &a.preview else {
        return;
    };
    let base = rect.bounds(area.origin);
    if mini || a.player.is_some() {
        draw(w, base, preview);
        return;
    }
    let size = a.size.unwrap();
    let ratio = (rect.w / size.0 as f64).max(rect.h / size.1 as f64) * w.scale_factor() as f64;
    // 选择不必放大的最省一级。在 50% 以上一律使用原图；分块源不受概览倍率限制。
    let mut scale = *preview_scale;
    while scale > 1 && ratio * scale as f64 > 1.00001 {
        scale /= 2;
    }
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
    let grid = Grid::new(scale, size, rect);
    a.viewport = Some((grid, area));
    let mut need = Vec::new();
    let mut visible = 0;
    if scale == *preview_scale {
        draw(w, base, preview);
        if a.pyramid.is_none() {
            return;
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
                    let level = Grid::new(k.0, size, rect);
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
            w.with_content_mask(Some(gpui::ContentMask { bounds: clip }), |w| {
                draw(w, bounds, img)
            });
        }
    }
    if a.frame_only && !need.is_empty() {
        a.frame_only = false;
        w.request_animation_frame();
    }
    if a.cutting || a.error.is_some() || !a.ready {
        return;
    }
    let large = a.pyramid.is_some();
    let budget = if large {
        capacity.min(84).max(visible + 6)
    } else {
        capacity.max(visible)
    };
    if !large && need.is_empty() && a.tiles.len() <= budget {
        return;
    }
    let middle = (
        f32::from(area.size.width) as f64 * 0.5,
        f32::from(area.size.height) as f64 * 0.5,
    );
    let (target, cursor) = p.camera.zoom_target().unwrap_or((ratio, middle));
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
    if a.tiles.len() > budget {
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
        let excess = a.tiles.len() - budget;
        for key in cold.into_iter().rev().take(excess) {
            if let Some(img) = pic_mut(cx, id)
                .assets
                .get_mut(path)
                .unwrap()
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
    let a = pic_mut(cx, id).assets.get_mut(path).unwrap();
    a.cutting = true;
    let path = path.to_owned();
    // 一次只发一小批；完成后从最新视口重新规划，不积压过时的拖拽任务。
    need.truncate(6);
    let levels = a.levels.clone();
    let pyramid = a.pyramid.clone();
    let color = a.color.clone();
    let job = cx.background_spawn(async move {
        let result = need
            .into_par_iter()
            .map(|key @ (s, x, y)| -> anyhow::Result<_> {
                let bounds = tile_bounds(x, y, size.0.div_ceil(s), size.1.div_ceil(s));
                let image = if let Some((_, source)) = levels.iter().find(|(scale, _)| *scale == s)
                {
                    cut(source, bounds)
                } else {
                    let source = pyramid
                        .as_ref()
                        .ok_or_else(|| anyhow::anyhow!(tr("大图细节层不可用")))?;
                    let mut pixels = source.read_region(s, bounds, orientation.as_exif())?;
                    color.convert(&mut pixels, &|| true)?;
                    texture(pixels)
                };
                Ok((key, image))
            })
            .collect::<anyhow::Result<Vec<_>>>();
        (levels, pyramid, result)
    });
    cx.spawn(async move |cx| {
        let (levels, pyramid, result) = job.await;
        cx.update(|cx| {
            let Some(e) = state(cx).sessions.get_mut(&id) else {
                return;
            };
            let owner = e.owner;
            let Some(p) = e.picture_mut() else { return };
            let Some(a) = p.assets.get_mut(&path) else {
                return;
            };
            // 切图、旋转、色彩模式变化都可能在后台工作结束前替换相同路径的源。
            let same = match (&pyramid, &a.pyramid) {
                (Some(old), Some(new)) => Arc::ptr_eq(old, new),
                (None, None) => levels
                    .first()
                    .zip(a.levels.first())
                    .is_some_and(|(l, r)| Arc::ptr_eq(&l.1, &r.1)),
                _ => false,
            };
            if same {
                a.cutting = false;
                if p.parked_at.is_none() && a.visible.load(Ordering::Relaxed) {
                    match result {
                        Ok(tiles) => a.tiles.extend(tiles),
                        Err(err) => a.error = Some(format!("{err:#}")),
                    }
                    cx.notify(owner);
                }
            }
        });
    })
    .detach();
}

fn cut(source: &RgbaImage, (l, t, b, h): (u32, u32, u32, u32)) -> Image {
    let sw = source.width();
    // 按行读取，裁剪与 RGBA → BGRA 合成一次遍历，避免整块二次读写。
    let mut pixels = RgbaImage::new(b, h);
    let pitch = sw as usize * 4;
    let begin = (t as usize * sw as usize + l as usize) * 4;
    for (i, row) in pixels.as_mut().chunks_exact_mut(b as usize * 4).enumerate() {
        let pos = begin + i * pitch;
        let end = pos + row.len();
        let src = source.as_raw()[pos..end].as_chunks::<4>().0;
        for (dst, &[r, g, b, a]) in row.as_chunks_mut::<4>().0.iter_mut().zip(src) {
            *dst = [b, g, r, a];
        }
    }
    bgra_texture(pixels)
}
