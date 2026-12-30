//! 只读的导航缩略图服务。两个后台线程和一份全窗共享的字节 LRU，完全不接触
//! 主画布的解码信号量、预览或播放时钟。UI 每次只给出还想看的路径，离开的任务
//! 立即撤票；两个工作者竞速，首个成功者接管纹理，迟到者连通知都不发。
use super::*;
use image::RgbaImage;
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering::Relaxed},
    },
    time::SystemTime,
};

const EDGE: u32 = 192;
// 胶片小格按 2× DPI 准备。悬停借用已命中的小图，升档成功再替换，绝不先清空。
const FILM_EDGE: u32 = 96;
const BUDGET: usize = 28 << 20;
type Alias = (TabId, PathBuf);
#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    file: PathBuf,
    stamp: (u64, SystemTime),
    edge: u32,
    // 在线页只借用宿主已经授权并下载的编码缓存，绝不从悬停发起网络请求。
    remote: Option<TabId>,
}
struct Entry {
    image: Image,
    bytes: usize,
    last: u64,
}
#[derive(Default)]
struct Cache {
    values: HashMap<Key, Entry>,
    aliases: HashMap<Alias, (Key, Instant)>,
    used: usize,
    clock: u64,
}
impl Cache {
    fn hit(&mut self, a: &Alias) -> Option<Image> {
        let (key, _) = self.aliases.get(a)?;
        let entry = self.values.get_mut(key)?;
        self.clock += 1;
        entry.last = self.clock;
        Some(entry.image.clone())
    }
    fn insert(&mut self, a: Alias, key: Key, image: Image) -> Vec<Image> {
        let bytes = image.as_bytes(0).map_or(0, |b| b.len());
        self.clock += 1;
        self.aliases.insert(a, (key.clone(), Instant::now()));
        let mut stale = Vec::new();
        if let Some(old) = self.values.get_mut(&key) {
            old.last = self.clock;
        } else {
            self.used += bytes;
            self.values.insert(
                key,
                Entry {
                    image,
                    bytes,
                    last: self.clock,
                },
            );
        }
        // 同时限制极小图的条目数，避免图集索引比 1×1 源图本身还大。
        while self.used > BUDGET || self.values.len() > 1024 {
            let old = self
                .values
                .iter()
                .min_by_key(|(_, e)| e.last)
                .unwrap()
                .0
                .clone();
            let entry = self.values.remove(&old).unwrap();
            self.aliases.retain(|_, (k, _)| *k != old);
            self.used -= entry.bytes;
            stale.push(entry.image);
        }
        stale
    }
}
struct Job {
    alias: Alias,
    edge: u32,
    encoded: Option<gallery::Encoded>,
    known: Option<Key>,
    active: AtomicBool,
    priority: AtomicU8,
    failed: AtomicU8,
}
struct Reply(Arc<Job>, Option<(Key, Option<Image>)>);
struct Worker {
    queue: Arc<Mutex<Vec<Arc<Job>>>>,
    wake: async_channel::Sender<()>,
}
impl Worker {
    fn start(shell: bool, tx: async_channel::Sender<Reply>) -> Self {
        let queue = Arc::new(Mutex::new(Vec::<Arc<Job>>::new()));
        let q = queue.clone();
        let (wake, rx) = async_channel::bounded(1);
        std::thread::Builder::new()
            .name(
                if shell {
                    "thumbnail-shell"
                } else {
                    "thumbnail-decode"
                }
                .into(),
            )
            .spawn(move || {
                #[cfg(windows)]
                let com = unsafe {
                    use windows::Win32::System::Com::*;
                    CoInitializeEx(
                        None,
                        if shell {
                            COINIT_APARTMENTTHREADED
                        } else {
                            COINIT_MULTITHREADED
                        },
                    )
                    .is_ok()
                };
                while rx.recv_blocking().is_ok() {
                    loop {
                        // 只在取队列头时加锁。网络盘、COM、解码或发消息绝不持有锁。
                        let job = {
                            let mut q = q.lock().unwrap();
                            q.retain(|j| j.active.load(Relaxed));
                            let Some(i) = q
                                .iter()
                                .enumerate()
                                .min_by_key(|(_, j)| j.priority.load(Relaxed))
                                .map(|(i, _)| i)
                            else {
                                break;
                            };
                            q.remove(i)
                        };
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            run(&job, shell)
                        }))
                        .ok()
                        .flatten();
                        if job.active.load(Relaxed) && tx.send_blocking(Reply(job, result)).is_err()
                        {
                            break;
                        }
                    }
                }
                #[cfg(windows)]
                if com {
                    unsafe { windows::Win32::System::Com::CoUninitialize() }
                }
            })
            .expect("缩略图线程");
        Self { queue, wake }
    }
    fn push(&self, job: Arc<Job>) {
        let mut q = self.queue.lock().unwrap();
        q.retain(|j| j.active.load(Relaxed));
        q.push(job);
        let _ = self.wake.try_send(());
    }
}

struct Service {
    workers: [Worker; 2],
    cache: Cache,
    pending: HashMap<Alias, Arc<Job>>,
    misses: HashMap<Alias, Instant>,
}
impl gpui::Global for Service {}
impl Service {
    fn start(cx: &mut App) {
        let (tx, rx) = async_channel::bounded::<Reply>(8);
        cx.set_global(Self {
            workers: [Worker::start(true, tx.clone()), Worker::start(false, tx)],
            cache: Cache::default(),
            pending: Default::default(),
            misses: Default::default(),
        });
        cx.spawn(async move |cx| {
            while let Ok(Reply(job, result)) = rx.recv().await {
                cx.update(|cx| {
                    if !job.active.load(Relaxed) {
                        return;
                    }
                    let service = cx.global_mut::<Self>();
                    let a = &job.alias;
                    let Some((key, image)) = result else {
                        if job.failed.fetch_add(1, Relaxed) == 1 {
                            service.pending.remove(a);
                            service.misses.insert(a.clone(), Instant::now());
                        }
                        return;
                    };
                    job.active.store(false, Relaxed);
                    service.pending.remove(a);
                    if let Some(image) = image {
                        let stale = service.cache.insert(a.clone(), key, image);
                        for image in stale {
                            cx.drop_image(image, None);
                        }
                        if let Some(e) = app(cx).sessions.get(&a.0) {
                            cx.notify(e.owner);
                        }
                    } else if let Some((_, time)) = service.cache.aliases.get_mut(a) {
                        *time = Instant::now();
                    }
                });
            }
        })
        .detach();
    }
}
/// 前台只比较目录快照内的别名；规范化、文件戳复核都在两个工作者内完成。
pub(super) fn sync(id: TabId, wanted: Vec<(usize, u8)>, cx: &mut App) {
    if cx.try_global::<Service>().is_none() {
        if wanted.is_empty() {
            return;
        }
        Service::start(cx);
    }
    let p = pic(cx, id);
    let paths = wanted
        .into_iter()
        .filter_map(|(i, rank)| p.files.get(i).map(|f| ((id, f.clone()), rank)))
        .collect::<Vec<_>>();
    let s = cx.global_mut::<Service>();
    s.pending.retain(|a, j| {
        if a.0 != id {
            return true;
        }
        if let Some((_, r)) = paths.iter().find(|(k, _)| a == k) {
            j.priority.store(*r, Relaxed);
            true
        } else {
            j.active.store(false, Relaxed);
            false
        }
    });
    s.misses.retain(|a, time| {
        time.elapsed() < Duration::from_secs(4) && (a.0 != id || paths.iter().any(|(k, _)| a == k))
    });
    for (a, rank) in paths {
        let s = cx.global::<Service>();
        if s.pending.contains_key(&a) || s.misses.contains_key(&a) {
            continue;
        }
        let known = s.cache.aliases.get(&a);
        let edge = if rank == 2 { FILM_EDGE } else { EDGE };
        if known.is_some_and(|(key, t)| {
            key.edge >= edge && (key.remote.is_some() || t.elapsed() < Duration::from_secs(2))
        }) {
            continue;
        }
        // 验证热图时不要人为降级，否则指针反复移入会重复解码。
        let edge = known.map_or(edge, |(key, _)| key.edge.max(edge));
        let known = known.map(|(k, _)| k.clone());
        let encoded = if pic(cx, id).is_remote(&a.1) {
            let Some(bytes) = pic_mut(cx, id)
                .network
                .as_mut()
                .and_then(|n| n.cached(&a.1))
            else {
                continue;
            };
            Some(bytes)
        } else {
            None
        };
        let job = Arc::new(Job {
            alias: a.clone(),
            edge,
            encoded,
            known,
            priority: AtomicU8::new(rank),
            active: AtomicBool::new(true),
            failed: AtomicU8::new(0),
        });
        let s = cx.global_mut::<Service>();
        s.pending.insert(a, job.clone());
        for worker in &s.workers {
            worker.push(job.clone());
        }
    }
}
/// 编辑写回/网络页重试是已知的版本边界，不必等下一次后台 stat。
/// 在线资源仅以 (会话,虚拟键) 标识，重试时连同两个尺寸档一起失效。
pub(super) fn invalidate(tab: Option<TabId>, path: &Path, cx: &mut App) {
    if cx.try_global::<Service>().is_none() {
        return;
    }
    let s = cx.global_mut::<Service>();
    let local = tab.is_none().then(|| file_key(path));
    let matches = |a: &Alias| match &local {
        Some(key) => file_key(&a.1) == *key,
        None => a.1 == path && Some(a.0) == tab,
    };
    s.pending.retain(|a, j| {
        if !matches(a) {
            return true;
        }
        j.active.store(false, Relaxed);
        false
    });
    s.misses.retain(|a, _| !matches(a));
    s.cache.aliases.retain(|a, _| !matches(a));
    // 本地条目用 canonicalize 后的路径（可能带扩展前缀），不能只失效短期别名。
    {
        let mut stale = Vec::new();
        s.cache.values.retain(|k, e| {
            if k.remote != tab
                || local
                    .as_ref()
                    .map_or_else(|| k.file != path, |key| file_key(&k.file) != *key)
            {
                return true;
            }
            stale.push(e.image.clone());
            s.cache.used -= e.bytes;
            false
        });
        for img in stale {
            cx.drop_image(img, None);
        }
    }
}
pub(super) fn clear(id: TabId, cx: &mut App) {
    if cx.try_global::<Service>().is_none() {
        return;
    }
    sync(id, Vec::new(), cx);
    let s = cx.global_mut::<Service>();
    s.cache.aliases.retain(|a, _| a.0 != id);
    let mut old = Vec::new();
    s.cache.values.retain(|k, e| {
        if k.remote == Some(id) {
            old.push(e.image.clone());
            s.cache.used -= e.bytes;
            false
        } else {
            true
        }
    });
    for img in old {
        cx.drop_image(img, None);
    }
}
pub(super) fn paint(
    id: TabId,
    index: usize,
    b: Bounds<Pixels>,
    w: &mut Window,
    cx: &mut App,
    t: Theme,
) {
    let Some(path) = pic(cx, id).files.get(index).cloned() else {
        return;
    };
    let img = if cx.try_global::<Service>().is_some() {
        cx.global_mut::<Service>().cache.hit(&(id, path))
    } else {
        None
    };
    w.paint_quad(gpui::fill(b, t.soft).corner_radii(px(6.)));
    if let Some(img) = img {
        let dim = img.size(0);
        let (iw, ih) = (dim.width.0 as f32, dim.height.0 as f32);
        let k = (b.size.width / iw).min(b.size.height / ih);
        let (width, height) = (k * iw, k * ih);
        let rect = Bounds::new(
            b.center() - point(width / 2., height / 2.),
            size(width, height),
        );
        let _ = w.paint_image(rect, rect, px(4.).into(), img, 0, false);
    } else {
        // 等宽占位；只画静态短线，避免慢盘冷启动时常驻动画刷新。
        let mid = b.center();
        w.paint_quad(
            gpui::fill(
                Bounds::new(mid - point(px(9.), px(2.)), size(px(18.), px(4.))),
                t.line,
            )
            .corner_radii(px(2.)),
        );
    }
}
fn run(j: &Job, shell: bool) -> Option<(Key, Option<Image>)> {
    let active = || j.active.load(Relaxed);
    let file = &j.alias.1;
    let side = j.edge;
    if let Some(bytes) = &j.encoded {
        if shell {
            return None;
        }
        let key = Key {
            file: file.clone(),
            stamp: (bytes.len() as u64, SystemTime::UNIX_EPOCH),
            edge: side,
            remote: Some(j.alias.0),
        };
        return Some((
            key,
            Some(decode_reader(
                std::io::Cursor::new(bytes.as_slice()),
                side,
                active,
            )?),
        ));
    }
    let stamp = || {
        let m = file.metadata().ok()?;
        Some((m.len(), m.modified().ok()?))
    };
    let key = Key {
        file: file.canonicalize().ok()?,
        stamp: stamp()?,
        edge: side,
        remote: None,
    };
    if Some(&key) == j.known.as_ref() {
        return Some((key, None));
    }
    active().then_some(())?;
    let image = if shell {
        shell_image(file, side)?
    } else {
        use asakoview_image::{
            DetectedFormat as F, decode_fast_preview, decode_mid_preview, probe_file,
        };
        let probe = probe_file(file).ok()?;
        let orientation = image::metadata::Orientation::NoTransforms;
        if probe.format == F::Jpeg
            && let Some(level) = decode_fast_preview(file, EDGE, EDGE * EDGE, orientation, active)
                .or_else(|| decode_mid_preview(file, EDGE, EDGE * EDGE, orientation, active))
        {
            shrink(level.pixels, side, active)?
        } else if matches!(probe.format, F::Heic | F::Heif | F::Avif | F::Jxl) {
            // ftyp 前缀没有可靠的主图尺寸，不能从 dimensions? 或 8 MP 整图门槛退出。
            // 内置网格预览只解码到小画布；取消和超限均不再唤醒系统解码器。
            match asakoview_image::builtin_thumbnail(file, side, active) {
                Ok(Some(pixels)) => raster::texture(pixels),
                Err(e)
                    if active()
                        && e.downcast_ref::<asakoview_image::DecodeIssue>()
                            .is_some_and(|issue| {
                                issue.kind == asakoview_image::DecodeKind::Unsupported
                            }) =>
                {
                    wic_thumbnail(file, side, active)?
                }
                _ => return None,
            }
        } else if !active() {
            return None;
        } else if matches!(
            probe.format,
            F::Png | F::Tiff | F::Bmp | F::System | F::Jp2 | F::J2k
        ) && let Some(img) = wic_thumbnail(file, side, active)
        {
            img
        } else if !active() || key.stamp.0 > 32 << 20 {
            return None;
        } else if matches!(probe.format, F::Svg | F::Svgz) {
            let mut bytes = Vec::new();
            use std::io::Read;
            let input = std::fs::File::open(file).ok()?;
            if probe.format == F::Svgz {
                flate2::read::GzDecoder::new(input)
                    .take(8 << 20)
                    .read_to_end(&mut bytes)
                    .ok()?;
            } else {
                input.take(8 << 20).read_to_end(&mut bytes).ok()?;
            }
            let doc = asakoview_image::SvgDocument::read(std::str::from_utf8(&bytes).ok()?).ok()?;
            let (w, h) = doc.size();
            let z = side as f64 / w.max(h);
            raster::texture(
                doc.region(
                    [z as f32, 0., 0., z as f32, 0., 0.],
                    (w * z).ceil() as u32,
                    (h * z).ceil() as u32,
                    0,
                )
                .ok()?,
            )
        } else if matches!(probe.format, F::Psd | F::Psb | F::Jp2 | F::J2k) {
            let (w, h) = probe.dimensions?;
            if u64::from(w) * u64::from(h) > 8_000_000 {
                return None;
            }
            shrink(asakoview_image::decode(file).ok()?, side, active)?
        } else {
            decode_reader(
                std::io::BufReader::new(std::fs::File::open(file).ok()?),
                side,
                active,
            )?
        }
    };
    (active() && stamp() == Some(key.stamp)).then_some((key, Some(image)))
}
#[cfg(not(windows))]
fn wic_thumbnail(_: &Path, _: u32, _: impl Fn() -> bool) -> Option<Image> {
    None
}

/// 非 JPEG：先借用帧/容器自带的小图，缺失时让 WIC 按最终尺寸输出。
/// 只在独立 MTA 线程运行。限制无内嵌预览时底层解码器可能需要的源像素量；
/// 不为制作一张导航卡片在本进程申请整张高位深 RGBA 或建立金字塔。
#[cfg(windows)]
fn wic_thumbnail(file: &Path, side: u32, active: impl Fn() -> bool) -> Option<Image> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::{
            Foundation::GENERIC_READ,
            Graphics::Imaging::*,
            System::Com::{StructuredStorage::PROPVARIANT, *},
        },
        core::{Interface, PCWSTR, w},
    };
    let path = file
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let decoder = factory
            .CreateDecoderFromFilename(
                PCWSTR(path.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let src = frame
            .GetThumbnail()
            .or_else(|_| decoder.GetThumbnail())
            .or_else(|_| frame.cast::<IWICBitmapSource>())
            .ok()?;
        let (mut width, mut height) = (0, 0);
        src.GetSize(&mut width, &mut height).ok()?;
        if width.min(height) == 0 || u64::from(width) * u64::from(height) > 64_000_000 || !active()
        {
            return None;
        }
        let edge = width.max(height);
        let src = if edge > side {
            let to = |x| ((u64::from(x) * u64::from(side) / u64::from(edge)) as u32).max(1);
            width = to(width);
            height = to(height);
            let scaler = factory.CreateBitmapScaler().ok()?;
            scaler
                .Initialize(&src, width, height, WICBitmapInterpolationModeLinear)
                .ok()?;
            scaler.cast::<IWICBitmapSource>().ok()?
        } else {
            src
        };
        let converted = WICConvertBitmapSource(&GUID_WICPixelFormat32bppBGRA, &src).ok()?;
        let mut pixels = RgbaImage::new(width, height);
        if !active() {
            return None;
        }
        converted
            .CopyPixels(std::ptr::null(), width * 4, pixels.as_mut())
            .ok()?;
        if let Ok(reader) = frame.GetMetadataQueryReader() {
            for key in [
                w!("System.Photo.Orientation"),
                w!("/ifd/{ushort=274}"),
                w!("/app1/ifd/{ushort=274}"),
            ] {
                let mut value = PROPVARIANT::default();
                if reader.GetMetadataByName(key, &mut value).is_ok()
                    && let Ok(code) = u16::try_from(&value)
                    && (1..=8).contains(&code)
                    && let Some(orientation) = image::metadata::Orientation::from_exif(code as u8)
                {
                    let mut img = image::DynamicImage::ImageRgba8(pixels);
                    img.apply_orientation(orientation);
                    pixels = img.into_rgba8();
                    break;
                }
            }
        }
        Some(raster::bgra_texture(pixels))
    }
}
fn decode_reader(
    r: impl std::io::BufRead + std::io::Seek,
    side: u32,
    active: impl Fn() -> bool + Sync,
) -> Option<Image> {
    use image::ImageDecoder;
    let mut reader = image::ImageReader::new(r).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(48 << 20);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if u64::from(w) * u64::from(h) > 12_000_000 || decoder.total_bytes() > 48 << 20 || !active() {
        return None;
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut pixels = image::DynamicImage::from_decoder(decoder).ok()?;
    pixels.apply_orientation(orientation);
    shrink(pixels.into_rgba8(), side, active)
}
fn shrink(p: RgbaImage, side: u32, active: impl Fn() -> bool + Sync) -> Option<Image> {
    let (w, h) = p.dimensions();
    let edge = w.max(h);
    if edge <= side {
        return Some(raster::texture(p));
    }
    let target = ((w * side / edge).max(1), (h * side / edge).max(1));
    Some(raster::texture(asakoview_image::shrink_area(
        &p,
        (w, h),
        target,
        active,
    )?))
}
#[cfg(not(windows))]
fn shell_image(_: &Path, _: u32) -> Option<Image> {
    None
}

#[cfg(windows)]
fn shell_image(file: &Path, side: u32) -> Option<Image> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::{Foundation::SIZE, UI::Shell::*},
        core::PCWSTR,
    };
    use windows_sys::Win32::Graphics::Gdi::*;
    // HBITMAP 的所有权属于调用者；所有问号早退和错误分支都经过同一析构。
    struct Owned(HBITMAP);
    impl Drop for Owned {
        fn drop(&mut self) {
            unsafe {
                DeleteObject(self.0);
            }
        }
    }
    let path = file
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None).ok()?;
        let bitmap = Owned(
            factory
                .GetImage(
                    SIZE {
                        cx: side as i32,
                        cy: side as i32,
                    },
                    SIIGBF_INCACHEONLY | SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK,
                )
                .ok()?
                .0,
        );
        let mut bm = BITMAP::default();
        if GetObjectW(
            bitmap.0,
            size_of::<BITMAP>() as i32,
            (&mut bm as *mut BITMAP).cast(),
        ) == 0
        {
            return None;
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight);
        if w.min(h) <= 0 || w.max(h) > 2048 {
            return None;
        }
        let mut info = BITMAPINFO::default();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        };
        let mut bgra = RgbaImage::new(w as u32, h as u32);
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            return None;
        }
        let rows = GetDIBits(
            dc,
            bitmap.0,
            0,
            h as u32,
            bgra.as_mut_ptr().cast(),
            &mut info,
            DIB_RGB_COLORS,
        );
        DeleteDC(dc);
        if rows != h {
            return None;
        }
        // Shell 返回预乘 BGRA；GDI 的无 alpha 位图第四通道可能全零。
        let opaque = bm.bmBitsPixel != 32 || bgra.pixels().all(|p| p[3] == 0);
        for p in bgra.pixels_mut() {
            if opaque {
                p[3] = 255
            } else if p[3] != 0 && p[3] != 255 {
                let a = u32::from(p[3]);
                for v in &mut p.0[..3] {
                    *v = ((u32::from(*v) * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
        if w.max(h) > side as i32 {
            bgra = image::DynamicImage::ImageRgba8(bgra)
                .thumbnail(side, side)
                .into_rgba8();
        }
        Some(raster::bgra_texture(bgra))
    }
}

#[test]
fn builtin_thumbnails_are_available_without_shell_or_com() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("内置.jpg");
    for data in [
        &include_bytes!("../../../asakoview-image/src/fixtures/red.avif")[..],
        &include_bytes!("../../../asakoview-image/src/fixtures/red.jxl")[..],
    ] {
        std::fs::write(&path, data)?;
        let job = Job {
            alias: (1, path.clone()),
            edge: 8,
            encoded: None,
            known: None,
            active: AtomicBool::new(true),
            priority: AtomicU8::new(0),
            failed: AtomicU8::new(0),
        };
        let (_, Some(img)) = run(&job, false).unwrap() else {
            panic!("未生成缩略图")
        };
        assert_eq!((img.size(0).width.0, img.size(0).height.0), (8, 4));
        assert!(img.as_bytes(0).unwrap()[2] > 230);
        job.active.store(false, Relaxed);
        assert!(run(&job, false).is_none());
    }
    Ok(())
}

#[test]
fn versioned_lru_drops_oldest_texture_and_its_alias() {
    let mut cache = Cache::default();
    let size = (EDGE * EDGE * 4) as usize;
    let capacity = BUDGET / size;
    let alias = |i: usize| (1, PathBuf::from(i.to_string()));
    let mut evictions = 0;
    for i in 0..=capacity {
        if i == capacity {
            assert!(cache.hit(&alias(0)).is_some());
        }
        let key = Key {
            file: alias(i).1,
            stamp: (10, SystemTime::UNIX_EPOCH),
            edge: EDGE,
            remote: None,
        };
        evictions += cache
            .insert(
                alias(i),
                key,
                raster::bgra_texture(RgbaImage::new(EDGE, EDGE)),
            )
            .len();
    }
    assert_eq!(evictions, 1);
    assert_eq!(cache.used, capacity * size);
    assert!(cache.hit(&alias(0)).is_some() && !cache.aliases.contains_key(&alias(1)));
    let mut changed = cache.aliases[&alias(0)].0.clone();
    changed.stamp.0 += 1;
    let fresh = raster::bgra_texture(RgbaImage::new(3, 1));
    cache.insert(alias(0), changed, fresh.clone());
    assert_eq!(cache.hit(&alias(0)).unwrap().id, fresh.id);
}

#[cfg(windows)]
#[test]
fn wic_returns_small_straight_bgra() -> anyhow::Result<()> {
    use windows::Win32::System::Com::*;
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("缩略图.png");
    RgbaImage::from_pixel(768, 384, image::Rgba([240, 84, 32, 255])).save(&file)?;
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    }
    let image = wic_thumbnail(&file, EDGE, || true);
    unsafe {
        CoUninitialize();
    }
    let img = image.unwrap();
    assert_eq!(img.size(0).width.0, EDGE as i32);
    assert_eq!(img.size(0).height.0, EDGE as i32 / 2);
    assert_eq!(&img.as_bytes(0).unwrap()[..4], &[32, 84, 240, 255]);
    Ok(())
}
