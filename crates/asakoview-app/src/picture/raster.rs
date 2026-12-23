//! 只把快览和可见细节交给图集。高分辨率原图用 Arc 在后台按需切片，
//! 从不在滚轮帧复制整图，也不让一张大图在转成图块的瞬间吃两份原图内存。
use super::*;
use asakoview_image::edit::SourceStamp;
use image::RgbaImage;
use std::sync::{
    LazyLock,
    atomic::{AtomicBool, Ordering},
};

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
    stamp: Option<SourceStamp>,
    pub sampled: bool,
    pub color: color::DisplayColor,
    pub error: Option<String>,
    pub(super) preview: Option<(u32, Image)>,
    pub(super) levels: Vec<(u32, Arc<RgbaImage>)>,
    tiles: HashMap<Tile, Image>,
    cutting: bool,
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
fn bgra_texture(pixels: RgbaImage) -> Image {
    Arc::new(RenderImage::new([image::Frame::new(pixels)]))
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
    pub(super) fn native_tiles(&self) -> bool {
        self.tiles.keys().any(|k| k.0 == 1)
    }
    fn discard(&mut self, cx: &mut App, all: bool) {
        self.levels.clear();
        self.playing = None;
        self.player = None;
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
    if asset.player.is_some() || asset.error.is_some() {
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

enum Output {
    Color(color::DisplayColor),
    Preview((u32, u32), u32, Image, Option<SourceStamp>, bool),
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
            let result = asakoview_image::load_for_display(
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
                    if !first && !visible.load(Ordering::Relaxed) && (preview_only || cost > keep) {
                        return false;
                    }
                    let pixels = orientation.apply(l.pixels);
                    let dims = if orientation.turns.is_multiple_of(2) {
                        (l.width, l.height)
                    } else {
                        (l.height, l.width)
                    };
                    full = l.scale == l.source_scale;
                    let out = if first {
                        Output::Preview(dims, l.scale, texture(pixels), stamp, l.source_scale > 1)
                    } else {
                        Output::Detail(l.scale, Arc::new(pixels))
                    };
                    first = false;
                    tx.send_blocking(out).is_ok()
                },
            );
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
                let Some(a) = e.picture_mut().and_then(|p| p.assets.get_mut(&path)) else {
                    return;
                };
                let show = a.visible.load(Ordering::Relaxed);
                let mut stale = None;
                match message {
                    Output::Color(color) => a.color = color,
                    Output::Preview(size, scale, image, stamp, sampled) => {
                        a.sampled = sampled;
                        // 邻图升档时原件可能已更换，不能把新尺寸或新版本贴到旧像素上。
                        if a.preview.is_some()
                            && (a.stamp != stamp || stamp.is_none())
                            && let Some((_, old)) = a.preview.take()
                        {
                            a.levels.clear();
                            stale = Some(old);
                        }
                        a.size = Some(size);
                        if a.preview.is_none() {
                            a.stamp = stamp;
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
                            Ok(full) => a.ready = full,
                            Err(error) => a.error = Some(error),
                        }
                    }
                }
                if let Some(old) = stale {
                    cx.drop_image(old, None);
                }
                if show {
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
            .is_some_and(|a| a.ready || a.error.is_some())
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
            a.player = None;
            if a.preview.is_none()
                || a.size
                    .is_some_and(|(w, h)| w as usize * h as usize * 4 > keep)
            {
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
    player.set_hidden(p.window_hidden);
    let Some(a) = p.assets.get_mut(path) else {
        return false;
    };
    if !a.visible.load(Ordering::Relaxed) {
        return false;
    }
    a.stamp = None;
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
    match message {
        Ok(frame) => {
            if !player.receive(&frame) {
                return;
            }
            if let Some((_, old)) = a.preview.replace((1, frame.pixels)) {
                cx.drop_image(old, None);
            }
        }
        Err(error) => {
            a.player = None;
            a.error = Some(trf!("动图播放失败：{error:#}", [error]));
        }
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
pub(super) fn paint(
    id: TabId,
    path: &Path,
    rect: Rect,
    area: Bounds<Pixels>,
    mini: bool,
    w: &mut Window,
    cx: &mut App,
) {
    let Some(a) = pic(cx, id).assets.get(path) else {
        return;
    };
    let Some((scale, preview)) = &a.preview else {
        return;
    };
    let base = rect.bounds(area.origin);
    let (ow, _) = a.size.unwrap();
    let ratio = rect.w / ow as f64 * w.scale_factor() as f64;
    let choice = a
        .levels
        .iter()
        .filter(|(s, _)| ratio * (*s as f64) <= 1.00001)
        .max_by_key(|(s, _)| *s)
        .or_else(|| a.levels.iter().min_by_key(|(s, _)| *s));
    if mini || a.player.is_some() || ratio * (*scale as f64) <= 1.00001 || choice.is_none() {
        draw(w, base, preview);
        return;
    }
    let (scale, source) = choice.unwrap();
    let (sw, sh) = source.dimensions();
    let dx = rect.w / sw as f64;
    let dy = rect.h / sh as f64;
    let range = |pos: f64, step: f64, pixels: u32, edge: Pixels| {
        let first = ((-pos / step).floor() as u32 / SIDE) * SIDE;
        let end = (((f32::from(edge) as f64 - pos) / step).ceil() as u32).min(pixels);
        first..end
    };
    let xs = range(rect.x, dx, sw, area.size.width);
    let ys = range(rect.y, dy, sh, area.size.height);
    let mut need = vec![];
    for y in ys.clone().step_by(SIDE as usize) {
        for x in xs.clone().step_by(SIDE as usize) {
            let key = (*scale, x, y);
            let project = |x, y, b, h| {
                Rect {
                    x: rect.x + x as f64 * dx,
                    y: rect.y + y as f64 * dy,
                    w: b as f64 * dx,
                    h: h as f64 * dy,
                }
                .bounds(area.origin)
            };
            let clip = project(x, y, SIDE.min(sw - x), SIDE.min(sh - y));
            let (b, img) = if let Some(img) = a.tiles.get(&key) {
                let (x, y, b, h) = tile_bounds(x, y, sw, sh);
                (project(x, y, b, h), img)
            } else {
                need.push(key);
                (base, preview)
            };
            // 透明图也只能画一层，否则快览会透过细节形成重影。
            w.with_content_mask(Some(gpui::ContentMask { bounds: clip }), |w| {
                draw(w, b, img)
            });
        }
    }
    let budget = (app(cx).config.cache_limit_mb << 20) / 4 / (SIDE as usize * SIDE as usize * 4);
    // 已在图集中的区域是平移、缩放时最常走的路径：无需每帧分配可见键集合。
    if need.is_empty() && a.tiles.len() <= budget {
        return;
    }
    let source = source.clone();
    let scale = *scale;
    let a = pic_mut(cx, id).assets.get_mut(path).unwrap();
    if a.tiles.len() > budget {
        // 只回收超额部分，优先旧倍率，再按离视口的距离淘汰；保留刚移出屏幕的
        // 邻块供反向拖动直接复用。即使预算很低也不逐出仍在绘制的可见图块。
        let cx2 = xs.start.min(sw) + xs.end;
        let cy2 = ys.start.min(sh) + ys.end;
        let mut cold = a
            .tiles
            .keys()
            .copied()
            .filter(|&(s, x, y)| s != scale || !xs.contains(&x) || !ys.contains(&y))
            .collect::<Vec<_>>();
        cold.sort_unstable_by_key(|&(s, x, y)| {
            (
                s != scale,
                (2 * x + SIDE).abs_diff(cx2) + (2 * y + SIDE).abs_diff(cy2),
            )
        });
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
    let a = pic_mut(cx, id).assets.get_mut(path).unwrap();
    if need.is_empty() || a.cutting {
        return;
    }
    a.cutting = true;
    let path = path.to_owned();
    // 一批限制上传量；下次 paint 再按最新视野取缺口，不排队计算已经移走的区域。
    let job = cx.background_spawn(async move {
        let tiles = need
            .into_iter()
            .take(6)
            .map(|key @ (_, x, y)| {
                let (l, t, b, h) = tile_bounds(x, y, sw, sh);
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
                (key, bgra_texture(pixels))
            })
            .collect::<Vec<_>>();
        (source, tiles)
    });
    cx.spawn(async move |cx| {
        let (source, tiles) = job.await;
        cx.update(|cx| {
            let Some(e) = state(cx).sessions.get_mut(&id) else {
                return;
            };
            let owner = e.owner;
            let Some(a) = e.picture_mut().and_then(|p| p.assets.get_mut(&path)) else {
                return;
            };
            if a.levels.iter().any(|(_, s)| Arc::ptr_eq(s, &source)) {
                a.cutting = false;
                if a.visible.load(Ordering::Relaxed) {
                    a.tiles.extend(tiles);
                    cx.notify(owner);
                }
            }
        });
    })
    .detach();
}
