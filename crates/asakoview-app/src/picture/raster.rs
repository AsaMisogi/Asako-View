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
pub(super) mod strip;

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
const RECENT_LIMIT: usize = 24;
type Tile = (u32, u32, u32);
#[derive(Default)]
pub(super) struct Asset {
    pub size: Option<(u32, u32)>,
    // 仅热区握住下载文件；离开热区后，由章节 LRU 决定文件的去留。
    pub(super) remote: Option<Arc<gallery::Page>>,
    /// 可安全交接给整图编辑器的静态版本戳（动图激活后会清空）。
    stamp: Option<SourceStamp>,
    /// 磁盘原件版本戳（用于切回后台标签时校验文件是否变动，不受动图暂停/释放影响）。
    file_stamp: Option<SourceStamp>,
    // 保留快览而释放细节时也要记得这是分块图，不能把快览传给整图编辑器。
    pub tiled: bool,
    pyramid: Option<Arc<Pyramid>>,
    pub color: color::DisplayColor,
    pub error: Option<anyhow::Error>,
    pub(super) preview: Option<(u32, Image)>,
    strip: strip::Probe,
    // 仅负责一次显示，不能传给复制、编辑、导出或冒充 scale=1 的原图。
    reduced: Option<(ReductionKey, Image)>,
    reducing: Option<Arc<ReductionKey>>,
    anim_retained: Vec<Image>,
    pub(super) levels: Vec<(u32, Arc<RgbaImage>)>,
    tiles: HashMap<Tile, Image>,
    // 仅记录最后一次绘制的投影；切走且预算不足时才计算哪些图块能回收。
    viewport: Option<(Grid, Bounds<Pixels>)>,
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
    fn finish_cut(&mut self, ticket: &Arc<()>) -> bool {
        self.cutting
            .take_if(|current| Arc::ptr_eq(ticket, current))
            .is_some()
    }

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
    }
    pub(super) fn cancel_reduction(&mut self) {
        self.reducing = None;
    }
    fn clear_reduction(&mut self) -> Option<Image> {
        self.cancel_reduction();
        self.reduced.take().map(|(_, img)| img)
    }
    fn discard(&mut self, cx: &mut App, all: bool) {
        if let Some(img) = self.clear_reduction() {
            cx.drop_image(img, None);
        }
        self.pyramid = None;
        self.levels.clear();
        self.playing = None;
        if self.player.take().is_some() {
            self.stamp = None;
        }
        self.drop_anim_cache(cx);
        self.frame_only = false;
        self.viewport = None;
        self.cutting = None;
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
    Finish(anyhow::Result<bool>),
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
    let online = p.network.as_ref().and_then(|s| s.request(&path));
    let keep = (app(cx).config.cache_limit_mb << 20) / 3;
    let key = path.clone();
    let task = cx.spawn(async move |_, cx| {
        if delay > 0 {
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
        }
        // 网络等待与大图解码用两套名额。邻图开始下载后切到前台，原地升档而不重发。
        let remote = if let Some(req) = online {
            let cached = cx.update(|cx| {
                let p = state(cx).sessions.get_mut(&id)?.picture_mut()?;
                let a = p.assets.get_mut(&path)?;
                if !Arc::ptr_eq(&a.visible, &visible) {
                    return None;
                }
                a.waiting = false;
                Some(
                    a.remote
                        .clone()
                        .or_else(|| p.network.as_mut()?.cached(&path)),
                )
            });
            let Some(cached) = cached else { return };
            let result = match cached {
                Some(page) => Ok(page),
                None => req.load(cx).await,
            };
            let page = cx.update(|cx| {
                let e = state(cx).sessions.get_mut(&id)?;
                let owner = e.owner;
                let p = e.picture_mut()?;
                let a = p.assets.get_mut(&path)?;
                if !Arc::ptr_eq(&a.visible, &visible) {
                    return None;
                }
                match result {
                    Ok(page) => {
                        a.remote = Some(page.clone());
                        p.network.as_mut()?.remember(&path, page.clone());
                        Some(page)
                    }
                    Err(err) => {
                        a.loading = None;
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
            let prefetch = !visible.load(Ordering::Relaxed);
            let result = asakoview_image::display(
                remote.as_ref().map_or(file.as_path(), |page| &*page.file),
                || !tx.is_closed(),
                asakoview_image::DisplayOptions {
                    read_profile: managed,
                    preview_only: preview_only && prefetch,
                    prefetch_budget: prefetch.then_some(keep),
                },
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
                let parked = p.parked_at.is_some();
                let Some(a) = p.assets.get_mut(&path) else {
                    return;
                };
                let show = a.visible.load(Ordering::Relaxed);
                let mut stale = Vec::new();
                match message {
                    Output::Color(color) => {
                        a.cutting = None;
                        a.color = color;
                    }
                    Output::Preview(size, scale, image, stamp, pyramid) => {
                        a.strip = strip::Probe::default();
                        a.cutting = None;
                        a.deferred = false;
                        a.tiled = pyramid.is_some();
                        a.pyramid = pyramid.filter(|_| show);
                        // 邻图升档时原件可能已更换，不能把新尺寸或新版本贴到旧像素上。
                        if a.preview.is_some()
                            && (a.stamp != stamp || stamp.is_none())
                            && let Some((_, old)) = a.preview.take()
                        {
                            a.levels.clear();
                            a.viewport = None;
                            stale.extend(a.clear_reduction());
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
                            Ok(full) => {
                                a.deferred = a.preview.is_none();
                                a.ready = full && (!a.tiled || a.pyramid.is_some());
                            }
                            Err(error) => {
                                // 原图损坏不能让嵌入的小图冒充成功解码的结果。
                                if a.strip.is_draft() {
                                    a.size = None;
                                    stale.extend(a.preview.take().map(|(_, image)| image));
                                    stale.extend(a.clear_reduction());
                                }
                                a.error = Some(error);
                            }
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
        let Some((_, image)) = p.assets.get(path).and_then(|a| a.preview.as_ref()) else {
            return false;
        };
        // 内嵌小图不一定整除原图尺寸，统一以真实纹理大小结算。
        let (w, h) = image_size(image);
        let cost = w as usize * h as usize * 4;
        if used + cost > budget && !p.last_frame.iter().any(|(k, _)| k == path) {
            return false;
        }
        used += cost;
        true
    });
    recent.truncate(RECENT_LIMIT);
    let cold = recent
        .iter()
        .filter(|k| !active.contains(k))
        .cloned()
        .collect();
    p.recent_previews = recent;
    cold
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
    if prefetch && p.online() {
        // 章节只预读相邻页。打开第一页不应顺便下载结尾，双页优先备齐下一跨页。
        let next = p.index + count;
        let back = p.index.checked_sub(1).map(|i| &p.files[i]);
        let ahead = p.files.get(next);
        edges = if count == 2 || fast {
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
                    && (a.loading.is_some()
                        || a.preview.is_some()
                        || a.error.is_some()
                        || (i >= count && a.deferred))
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
                    && (a.error.is_some()
                        || a.loading.is_some()
                        || a.preview.is_some()
                        || (i >= count && a.deferred))
                    && (i >= count || !a.needs_player(path))
            })
        })
    {
        return;
    }
    let mut old = std::mem::take(&mut pic_mut(cx, id).assets);
    for (i, path) in desired.into_iter().enumerate() {
        // 扩展提供的图集允许同一路径重复出现。只调度一次，邻图不能覆盖正在显示的页。
        if pic(cx, id).assets.contains_key(&path) {
            continue;
        }
        let mut a = old.remove(&path).unwrap_or_default();
        let show = i < count;
        let was = a.visible.swap(show, Ordering::Relaxed);
        if i >= hot {
            // 快速往返命中后可立即绘制，只有真正变成当前图才重新请求细节层。
            a.loading = None;
            a.waiting = false;
            a.discard(cx, false);
            if pic(cx, id).is_remote(&path) {
                // 即使快览恰好为原尺寸，也不能让动图播放器把占位键当作本机文件。
                a.remote = None;
                a.ready = false;
            }
        } else if !show && was {
            if let Some(img) = a.clear_reduction() {
                cx.drop_image(img, None);
            }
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
            // 刚到一半的当前页降为邻页，让同一请求完成，避免短距离往返重复下载。
            let downloading =
                a.preview.is_none() && pic(cx, id).is_remote(&path) && a.loading.is_some();
            if !downloading && (a.preview.is_none() || resident > keep) {
                a.discard(cx, false);
                a.loading = None;
            } else {
                for (_, image) in a.tiles.drain() {
                    cx.drop_image(image, None);
                }
            }
        }
        // 正在划过时，当前页和紧邻的两个方向先试探小图；不排队解码沿途的原图。
        // 没有可用预览的格式或文件仍走普通通道，已经就绪的高清图绝不降级。
        if scrubbing && i < hot {
            strip::probe(id, &path, &mut a, pic(cx, id).orientation, cx);
        }
        let quick = a.strip.can_preview();
        // 远端没有本地 EXIF 可以探测，优先复用已显示的预览；手指停下才下载目标页。
        let previewing = scrubbing && (quick || pic(cx, id).is_remote(&path));
        if previewing && a.waiting {
            a.loading = None;
            a.waiting = false;
        }
        // 只加急仍在预读延迟中的任务；已经进入解码器的邻图原地升档，避免重解。
        let restart = show && !was && a.waiting;
        let load = a.error.is_none()
            && !previewing
            && !a.ready
            && !a.frame_only
            && (show || (settled && !a.deferred && a.preview.is_none()))
            && (a.loading.is_none() || restart);
        let play = show && a.needs_player(&path);
        pic_mut(cx, id).assets.insert(path.clone(), a);
        if load {
            request(
                id,
                path.clone(),
                if fast || (show && (scrubbing || quick)) {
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
    a.cutting = None;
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
    message: anyhow::Result<playback::Event>,
) {
    let Some(e) = state(cx).sessions.get_mut(&id) else {
        return;
    };
    let owner = e.owner;
    let Some(a) = e.picture_mut().and_then(|p| p.assets.get_mut(path)) else {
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
            if let Some(img) = frame.reduced {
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
        cx.drop_image(img, None);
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
    let a = p.assets.get_mut(path)?;
    let preview = &a.preview.as_ref()?.1;
    let target = if p.window_hidden || p.camera.zoom_target().is_some() {
        None
    } else {
        reduction_size(image_size(preview), bounds, dpi, budget)
    };
    if let Some(player) = &a.player {
        player.set_target_size(target);
    }
    let Some(size) = target else {
        if let Some(old) = a.clear_reduction() {
            cx.drop_image(old, None);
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
                cx.drop_image(old, None);
            }
            cx.notify(owner);
        });
    })
    .detach();
    None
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
    let base = rect.bounds(area.origin);
    // 缩略定位框和双页候场不能改写主画布的播放尺寸。
    let reduced = if mini {
        None
    } else {
        reduced_image(id, path, base, w.scale_factor(), cx)
    };
    let capacity = (app(cx).config.cache_limit_mb << 20) / 4 / ((SIDE + 4) as usize).pow(2) / 4;
    let p = pic_mut(cx, id);
    let Some(a) = p.assets.get_mut(path) else {
        return;
    };
    let Some((preview_scale, preview)) = &a.preview else {
        return;
    };
    let preview = reduced.as_ref().unwrap_or(preview);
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
    if a.cutting.is_some() || a.error.is_some() || !a.ready {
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
    let ticket = Arc::new(());
    a.cutting = Some(ticket.clone());
    let path = path.to_owned();
    // 一次只发一小批；完成后从最新视口重新规划，不积压过时的拖拽任务。
    need.truncate(6);
    let levels = a.levels.clone();
    let pyramid = a.pyramid.clone();
    let color = a.color.clone();
    let job = cx.background_spawn(async move {
        need.into_par_iter()
            .map(|key @ (s, x, y)| -> anyhow::Result<_> {
                let bounds = tile_bounds(x, y, size.0.div_ceil(s), size.1.div_ceil(s));
                let image = if let Some((_, source)) = levels.iter().find(|(scale, _)| *scale == s)
                {
                    let view = if pyramid.is_some() {
                        orientation
                    } else {
                        Orientation::default()
                    };
                    cut(source, bounds, view)?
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
            // 令牌归这一份源和色彩管线所有；换源、改色、转向、回收都会撤销。
            if p.orientation == orientation
                && a.finish_cut(&ticket)
                && p.parked_at.is_none()
                && a.visible.load(Ordering::Relaxed)
            {
                match result {
                    Ok(tiles) => a.tiles.extend(tiles),
                    Err(err) => a.error = Some(err),
                }
                cx.notify(owner);
            }
        });
    })
    .detach();
}

fn cut(source: &RgbaImage, area: (u32, u32, u32, u32), view: Orientation) -> anyhow::Result<Image> {
    let (l, t, b, h) = asakoview_image::source_region(source.dimensions(), area, view.as_exif())?;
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
    Ok(bgra_texture(view.apply(pixels)))
}

#[cfg(test)]
mod tests {
    use super::*;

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
                            let tile = cut(&src, area, view)?;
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
