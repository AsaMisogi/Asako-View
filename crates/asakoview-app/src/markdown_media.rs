//! Markdown 的只读媒体服务。没有媒体请求时连 Global 也不建立。排版只读快照；
//! 加载器只接收不可变内容，永远不能持有文件缓冲或向已换签的视图塞回旧图。
use super::*;
use anyhow::{Result, ensure};
use asakoview_text::render_svg;
use std::{
    cell::Cell,
    io::BufRead,
    io::{Cursor, Read},
    sync::atomic::Ordering,
};
mod reference;
use reference::{Cancel, Input, Network};
pub use reference::{MediaEpoch, Reference, resolve};

const VECTORS: usize = 8 << 20;
const PIXELS: usize = 32 << 20;
const MAX_IMAGE: u64 = 134_217_728;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub enum Content {
    Formula(Arc<str>, bool),
    Diagram(Arc<str>),
    External(Reference, MediaEpoch),
}
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct Source {
    pub content: Content,
    page_image: Option<PageImage>,
    colors: [u32; 9],
    is_dark: bool,
    // 同色板下，正文尊重作者显式配色，放大版还会保护标签反差，两者不能共用 SVG。
    on_paper: bool,
    em: u32,
}
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct PageImage(PaperKey);
impl Source {
    pub fn page_image(mut self, key: PaperKey) -> Self {
        if key != PaperKey::Original
            && matches!(self.content, Content::External(Reference::Embedded(_), _))
        {
            self.page_image = Some(PageImage(key));
        }
        self
    }
    pub fn new(content: Content, t: Theme, em: f32) -> Self {
        // 位图和外部 SVG 不读主题或正文字号，换肤不应打断解码和播放。
        if matches!(content, Content::External(..)) {
            return Self {
                content,
                page_image: None,
                colors: [0; 9],
                is_dark: false,
                on_paper: false,
                em: 0,
            };
        }
        Self {
            content,
            page_image: None,
            // 取实际色板而非家族名：同一 ID 下的调色也会取消过期排版。
            colors: t.palette(),
            is_dark: t.is_dark,
            on_paper: t.reading.is_some(),
            em: em.to_bits(),
        }
    }
    fn diagram(&self) -> bool {
        matches!(self.content, Content::Diagram(_))
    }
    pub fn themed(&self, t: Theme) -> Self {
        Self::new(self.content.clone(), t, f32::from_bits(self.em))
    }
    /// 从本帧的纸墨色重建请求，不能把打开灯箱时的正文缓存带到新主题。
    /// 外部图片只换衬底，仍复用原解码结果、动画时钟和下载任务。
    pub fn on_paper(&self, paper: Theme) -> Self {
        let mut src = self.themed(paper);
        src.on_paper = !matches!(src.content, Content::External(..));
        src
    }
    pub fn request(&self, width: f32, dpi: f32) -> Key {
        // 量化到物理像素，避免 GPUI 布局的亚像素波动制造重复作业。
        Key {
            source: self.clone(),
            width: if matches!(self.content, Content::External(..)) {
                ((width * dpi).ceil() as u32).div_ceil(64) * 64
            } else {
                (width * dpi).ceil() as u32
            },
            dpi: if matches!(self.content, Content::External(..)) {
                1f32.to_bits()
            } else {
                dpi.to_bits()
            },
            turns: 0,
            height: 0,
        }
    }
}
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct Key {
    pub source: Source,
    width: u32,
    dpi: u32,
    pub turns: u8,
    // 0 表示不限制该轴；正文限高与查看器原图采样分别建键。
    height: u32,
}
impl Key {
    pub fn limit_height(&mut self, physical: f32) {
        self.height = ((physical.ceil() as u32).div_ceil(64)).max(1) * 64;
    }
    fn height_scale(&self, height: f32) -> f32 {
        if self.height == 0 {
            f32::INFINITY
        } else {
            self.height as f32 / height
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub width: f32,
    pub height: f32,
    pub depth: f32,
}
#[derive(Clone)]
pub struct Ready {
    pub scalable: bool,
    pub image: Image,
    pub metrics: Metrics,
}
#[derive(Clone)]
struct Vector {
    svg: Arc<str>,
    metrics: Metrics,
}
type Answer = Result<Ready, String>;
struct Entry<T> {
    value: T,
    bytes: usize,
    used: Cell<u64>,
}
type Store<K, T> = HashMap<K, Entry<T>>;

fn external_svg(input: &Input) -> Result<Vector> {
    let mut reader = input.reader()?;
    let mut svg = String::new();
    if reader.fill_buf()?.starts_with(&[0x1f, 0x8b]) {
        flate2::read::GzDecoder::new(reader)
            .take(reference::RESOURCE + 1)
            .read_to_string(&mut svg)?;
    } else {
        reader
            .take(reference::RESOURCE + 1)
            .read_to_string(&mut svg)?;
    }
    ensure!(
        svg.len() as u64 <= reference::RESOURCE,
        "SVG 解压后超过 32 MiB"
    );
    let xml = roxmltree::Document::parse_with_options(
        &svg,
        roxmltree::ParsingOptions {
            nodes_limit: 262144,
            allow_dtd: false,
            ..Default::default()
        },
    )?;
    let root = xml.root_element();
    let attr = |key| {
        root.attribute(key)
            .and_then(|s| s.trim_end_matches("px").parse::<f32>().ok())
    };
    let view: Vec<_> = root
        .attribute("viewBox")
        .unwrap_or("")
        .split([',', ' ', '\n', '\t'])
        .filter_map(|s| s.parse::<f32>().ok())
        .take(4)
        .collect();
    let width = attr("width")
        .or_else(|| view.get(2).copied())
        .unwrap_or(300.);
    let height = attr("height")
        .or_else(|| view.get(3).copied())
        .unwrap_or(150.);
    ensure!(
        (0.01..=1e6).contains(&width) && (0.01..=1e6).contains(&height),
        "{}",
        tr("图片尺寸无效")
    );
    Ok(Vector {
        svg: svg.into(),
        metrics: Metrics {
            width,
            height,
            depth: 0.,
        },
    })
}

fn layout(src: &Source) -> Result<Vector> {
    let ink = src.colors[5];
    let em = f32::from_bits(src.em);
    match &src.content {
        Content::Formula(body, display) => {
            // 只有放大版需要约束显式的局部字色和色块；正文及编辑内容保持原貌。
            let out = render_svg::render_math_on_paper(
                body,
                *display,
                ink,
                em,
                src.on_paper.then_some(src.colors[2]),
            )?;
            Ok(Vector {
                svg: out.svg.into(),
                metrics: Metrics {
                    width: out.width_em * em,
                    height: (out.height_em + out.depth_em) * em,
                    depth: out.depth_em * em,
                },
            })
        }
        Content::Diagram(code) => {
            let out =
                crate::mermaid_host::render_mermaid(code, src.is_dark, src.colors, src.on_paper)?;
            Ok(Vector {
                svg: out.svg.into(),
                metrics: Metrics {
                    width: out.width,
                    height: out.height,
                    depth: 0.,
                },
            })
        }
        Content::External(..) => unreachable!(),
    }
}

/// D3D 图像着色器在采样时才预乘。tiny-skia 已经预乘 BGRA，故仅将半透明
/// 像素的 RGB 恢复为直通色，不能再交换 R、B，也不能对透明边缘乘第二次 alpha。
fn straight(bgra: &mut [u8]) {
    for p in bgra.as_chunks_mut::<4>().0 {
        let a = p[3] as u32;
        if (1..255).contains(&a) {
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}
fn raster(key: &Key, v: &Vector, resolve: &asakoview_image::SvgResolver) -> Result<Ready> {
    let m = v.metrics;
    let dpi = f32::from_bits(key.dpi);
    let zoom = if key.width == 0 {
        dpi
    } else {
        key.width as f32 / m.width
    };
    let scale = zoom
        .min(key.height_scale(m.height))
        .min(16384. / m.width.max(m.height))
        .min(((MAX_IMAGE - 32768) as f32 / (m.width * m.height)).sqrt());
    let (w, h) = (
        (m.width * scale).ceil() as u32,
        (m.height * scale).ceil() as u32,
    );
    let mut out = asakoview_image::render_svg_bytes_with_resolver(
        v.svg.as_bytes(),
        w,
        h,
        MAX_IMAGE,
        resolve,
    )?;
    straight(&mut out.bgra);
    let pixels = image::RgbaImage::from_raw(w, h, out.bgra)
        .ok_or_else(|| anyhow::anyhow!(tr("BGRA 长度不匹配")))?;
    Ok(Ready {
        image: render(pixels, key.turns),
        scalable: true,
        metrics: m,
    })
}

fn render(pixels: image::RgbaImage, turns: u8) -> Image {
    use image::imageops::*;
    let pixels = match turns % 4 {
        1 => rotate90(&pixels),
        2 => rotate180(&pixels),
        3 => rotate270(&pixels),
        _ => pixels,
    };
    Arc::new(RenderImage::new([image::Frame::new(pixels)]))
}
fn bgra(mut pixels: image::RgbaImage, turns: u8) -> Image {
    for p in pixels.pixels_mut() {
        p.0.swap(0, 2)
    }
    render(pixels, turns)
}

struct Frame {
    image: Image,
    delay: Duration,
}
/// AnimationFrames 内部的帧迭代器不是 Send。创建、合成、回绕都留在同一后台线程，
/// UI 每消费一帧才发一次许可。通道里最多有下一帧，不排队、不展开整段动画。
struct Stream {
    demand: std::sync::mpsc::Sender<()>,
    frames: async_channel::Receiver<Frame>,
    delay: Duration,
    deadline: Option<Instant>,
    waiting: bool,
    requested: bool,
}
struct Loaded {
    ready: Ready,
    vector: Option<Vector>,
    stream: Option<Stream>,
}
fn vector(key: &Key, v: Vector, resolve: &asakoview_image::SvgResolver) -> Result<Loaded> {
    Ok(Loaded {
        ready: raster(key, &v, resolve)?,
        vector: Some(v),
        stream: None,
    })
}
// 独占书页的静态图也可能是彩照或封面。只抽样验证中性纸底与墨迹，
// 不处理外链、普通混排插图或动画。解码原件与灯箱继续使用原色身份。
fn scan_page(pixels: &image::RgbaImage) -> bool {
    let (mut n, mut white, mut ink, mut color) = (0, 0, 0, 0);
    for p in pixels.pixels().step_by((pixels.len() / 4 / 8192).max(1)) {
        let [r, g, b, a] = p.0;
        if a < 192 {
            continue;
        }
        n += 1;
        if r.max(g).max(b) - r.min(g).min(b) > 36 {
            color += 1;
        } else if g > 210 {
            white += 1;
        } else if g < 160 {
            ink += 1;
        }
    }
    white * 3 > n && ink > 0 && color * 4 < n
}
fn work(
    key: &Key,
    previous: Option<Vector>,
    net: &Network,
    cancel: &Cancel,
    send: &async_channel::Sender<Result<Loaded>>,
) -> Result<()> {
    let Content::External(reference, epoch) = &key.source.content else {
        let v = match previous {
            Some(v) => v,
            None => layout(&key.source)?,
        };
        let _ = send.send_blocking(vector(key, v, &|_| None));
        return Ok(());
    };
    let input = Input::load(reference, net, epoch, cancel)?;
    let mut reader = input.reader()?;
    let head = reader.fill_buf()?;
    if previous.is_some()
        || head.starts_with(&[0x1f, 0x8b])
        || image::guess_format(head).is_err()
            && (head.contains(&b'<') || head.starts_with(&[0xef, 0xbb, 0xbf]))
    {
        let v = match previous {
            Some(v) => v,
            None => external_svg(&input)?,
        };
        let children = std::sync::atomic::AtomicU64::new(reference::DOCUMENT);
        let _ = send.send_blocking(vector(key, v, &|href| {
            if matches!(reference, Reference::Embedded(_)) && !href.starts_with("data:") {
                return None;
            }
            input.child(href, net, epoch, cancel, &children)
        }));
        return Ok(());
    }
    let fmt = image::guess_format(head)?;
    let (w, h) = image::ImageReader::with_format(reader, fmt).into_dimensions()?;
    let metrics = Metrics {
        width: w as f32,
        height: h as f32,
        depth: 0.,
    };
    let width = if key.width == 0 { w } else { key.width.min(w) };
    let bound = |pixels: u64| {
        let k = (width as f64 / w as f64)
            .min(key.height_scale(h as f32) as f64)
            .min(16384. / w.max(h) as f64)
            .min((pixels as f64 / (w as f64 * h as f64)).sqrt());
        let side = |n: u32| ((n as f64 * k).floor() as u32).max(1);
        (side(w), side(h))
    };
    let animation =
        || asakoview_image::AnimationFrames::from_reader(input.reader()?, Some(bound(16_000_000)));
    if let Some(mut cursor) = animation()? {
        let (pixels, delay) = cursor
            .next()
            .ok_or_else(|| anyhow::anyhow!(tr("图片尺寸无效")))??;
        let (demand, permit) = std::sync::mpsc::channel();
        let (tx, frames) = async_channel::bounded(1);
        let ready = Ready {
            scalable: false,
            image: bgra(pixels, key.turns),
            metrics,
        };
        let stream = Stream {
            demand,
            frames,
            delay,
            deadline: None,
            waiting: false,
            requested: false,
        };
        if send
            .send_blocking(Ok(Loaded {
                ready,
                vector: None,
                stream: Some(stream),
            }))
            .is_err()
        {
            return Ok(());
        }
        let mut single = true;
        while permit.recv().is_ok() {
            let next = match cursor.next() {
                Some(frame) => {
                    single = false;
                    frame?
                }
                None if single => break, // 单帧 GIF 只显示一次，不设置循环定时器。
                None => {
                    drop(cursor);
                    let Some(start) = animation()? else { break };
                    cursor = start;
                    let Some(first) = cursor.next() else { break };
                    first?
                }
            };
            if tx
                .send_blocking(Frame {
                    image: bgra(next.0, key.turns),
                    delay: next.1,
                })
                .is_err()
            {
                break;
            }
        }
    } else {
        let (tw, th) = bound(MAX_IMAGE);
        let pixels = image::ImageReader::with_format(input.reader()?, fmt).decode()?;
        let pixels = if (tw, th) == (w, h) {
            pixels
        } else {
            pixels.resize_exact(tw, th, image::imageops::FilterType::Triangle)
        };
        let mut pixels = pixels.into_rgba8();
        if let Some(PageImage(k)) = key.source.page_image
            && scan_page(&pixels)
        {
            k.rgba(pixels.as_mut());
        }
        let ready = Ready {
            scalable: false,
            image: bgra(pixels, key.turns),
            metrics,
        };
        let _ = send.send_blocking(Ok(Loaded {
            ready,
            vector: None,
            stream: None,
        }));
    }
    Ok(())
}

/// 每个窗口只有一个最早到期的唤醒；各分栏在 paint 阶段注册真实可见的内容键。
#[derive(Default)]
struct Screen {
    keys: HashSet<Key>,
    playing: HashSet<Key>,
    timer: Option<(Instant, gpui::Task<()>)>,
}
#[derive(Default)]
struct Cache {
    clock: Cell<u64>,
    svg: Store<Source, Vector>,
    images: Store<Key, Answer>,
    screens: HashMap<gpui::EntityId, Screen>,
    streams: HashMap<Key, Stream>,
    waiting: Vec<Key>,
    running: HashMap<Key, Cancel>,
    network: Arc<Network>,
}
impl gpui::Global for Cache {}
impl Cache {
    fn tick(&self) -> u64 {
        let n = self.clock.get() + 1;
        self.clock.set(n);
        n
    }
    fn next(&mut self) -> Option<Key> {
        if self.running.len() >= 2 {
            return None;
        }
        let diagram = self.running.keys().any(|k| k.source.diagram());
        let i = self
            .waiting
            .iter()
            .rposition(|k| !diagram || !k.source.diagram())?;
        let key = self.waiting.remove(i);
        self.running.insert(key.clone(), Default::default());
        Some(key)
    }
    fn enqueue(&mut self, key: Key) {
        if !self.images.contains_key(&key)
            && !self.running.contains_key(&key)
            && !self.waiting.contains(&key)
        {
            self.waiting.push(key)
        }
    }
    fn visible(&self, key: &Key) -> bool {
        self.screens.values().any(|s| s.keys.contains(key))
    }
    fn prune(&mut self) -> Vec<Image> {
        let visible: HashSet<_> = self.screens.values().flat_map(|s| s.keys.iter()).collect();
        self.waiting.retain(|k| visible.contains(k));
        for (key, cancel) in &self.running {
            if !visible.contains(key) {
                cancel.store(true, Ordering::Relaxed);
            }
        }
        let mut removed = vec![];
        // 离屏释放合成画布、解码游标和通道。重新进入时直接读本地或下载缓存。
        self.streams.retain(|k, s| {
            if !visible.contains(k) {
                if let Some(Entry { value: Ok(r), .. }) = self.images.remove(k) {
                    removed.push(r.image)
                }
                return false;
            }
            if !self.screens.values().any(|v| v.playing.contains(k)) {
                s.deadline = None;
            }
            true
        });
        trim(
            &mut self.images,
            PIXELS,
            |k| visible.contains(k),
            |v| {
                if let Ok(r) = v {
                    removed.push(r.image)
                }
            },
        );
        removed
    }
}
fn trim<K: Clone + Eq + std::hash::Hash, T>(
    cache: &mut Store<K, T>,
    budget: usize,
    protected: impl Fn(&K) -> bool,
    mut release: impl FnMut(T),
) {
    let mut size = cache.values().map(|v| v.bytes).sum::<usize>();
    while size > budget || cache.len() > 512 {
        let Some((old, _)) = cache
            .iter()
            .filter(|(k, _)| !protected(k))
            .min_by_key(|(_, v)| v.used.get())
        else {
            break;
        };
        let entry = cache.remove(&old.clone()).unwrap();
        size -= entry.bytes;
        release(entry.value);
    }
}
pub fn peek(cx: &App, key: &Key) -> Option<Answer> {
    let c = cx.try_global::<Cache>()?;
    let entry = c.images.get(key)?;
    entry.used.set(c.tick());
    Some(entry.value.clone())
}
/// 调尺寸或跨屏时先沿用旧纹理，避免新采样完成前突然缩回占位卡。
pub fn previous(cx: &App, key: &Key) -> Option<Ready> {
    let c = cx.try_global::<Cache>()?;
    c.images
        .iter()
        .filter(|(k, v)| k.source == key.source && k.turns == key.turns && v.value.is_ok())
        .max_by_key(|(_, v)| v.used.get())
        .and_then(|(_, v)| v.value.as_ref().ok().cloned())
}
pub fn retry(cx: &mut App, key: &Key) {
    let c = cx.default_global::<Cache>();
    if c.images.get(key).is_some_and(|e| e.value.is_err()) {
        c.images.remove(key);
        if let Content::External(Reference::Http(url), _) = &key.source.content {
            c.network.forget(url);
        }
    }
}
pub fn mark(cx: &mut App, owner: gpui::EntityId, key: Key, play: bool) {
    let c = cx.default_global::<Cache>();
    let screen = c.screens.entry(owner).or_default();
    if play {
        screen.playing.insert(key.clone());
    }
    screen.keys.insert(key.clone());
    c.enqueue(key);
}
pub fn forget(cx: &mut App, owner: gpui::EntityId) {
    if cx.try_global::<Cache>().is_none() {
        return;
    }
    let c = cx.default_global::<Cache>();
    c.screens.remove(&owner);
    for image in c.prune() {
        cx.drop_image(image, None);
    }
}
fn advance(cx: &mut App, key: &Key, frame: Frame, now: Instant) {
    let c = cx.default_global::<Cache>();
    let Some(stream) = c.streams.get_mut(key) else {
        return;
    };
    // 以旧截止时间作基准，抵消渲染抖动；严重迟到时从当前时刻恢复，不补刷积压帧。
    stream.delay = frame.delay;
    stream.deadline = stream.deadline.map(|t| {
        let next = t + frame.delay;
        if next > now { next } else { now + frame.delay }
    });
    stream.waiting = false;
    stream.requested = stream.deadline.is_some();
    if stream.requested {
        let _ = stream.demand.send(());
    }
    if let Some(Entry { value: Ok(r), .. }) = c.images.get_mut(key) {
        let old = std::mem::replace(&mut r.image, frame.image);
        cx.drop_image(old, None);
    }
}
pub fn begin(cx: &mut App, owner: gpui::EntityId, now: Instant, active: bool) {
    if cx.try_global::<Cache>().is_none() {
        return;
    }
    let c = cx.default_global::<Cache>();
    let Some(screen) = c.screens.get_mut(&owner) else {
        return;
    };
    screen.keys.clear();
    let keys = std::mem::take(&mut screen.playing);
    if !active {
        return;
    }
    for key in keys {
        let c = cx.default_global::<Cache>();
        let Some(s) = c.streams.get_mut(&key) else {
            continue;
        };
        if s.waiting || s.deadline.is_none_or(|t| t > now) {
            continue;
        }
        match s.frames.try_recv() {
            Ok(frame) => advance(cx, &key, frame, now),
            Err(async_channel::TryRecvError::Closed) => {
                c.streams.remove(&key);
            }
            Err(async_channel::TryRecvError::Empty) => {
                // 慢帧只等解码完成消息，不在刷新率上轮询。
                s.waiting = true;
                let rx = s.frames.clone();
                cx.spawn(async move |cx| {
                    let result = rx.recv().await;
                    cx.update(|cx| {
                        let c = cx.default_global::<Cache>();
                        if !c
                            .streams
                            .get(&key)
                            .is_some_and(|s| s.frames.same_channel(&rx))
                        {
                            return;
                        }
                        if let Ok(frame) = result {
                            advance(cx, &key, frame, Instant::now())
                        } else {
                            c.streams.remove(&key);
                        }
                        cx.notify(owner);
                    });
                })
                .detach();
            }
        }
    }
}
pub fn finish(cx: &mut App, owner: gpui::EntityId, active: bool) {
    if cx.try_global::<Cache>().is_none() {
        return;
    }
    let c = cx.default_global::<Cache>();
    if let Some(s) = c.screens.get_mut(&owner)
        && !active
    {
        s.playing.clear()
    }
    let removed = c.prune();
    if let Some(s) = c.screens.get_mut(&owner) {
        let now = Instant::now();
        let due = s
            .playing
            .iter()
            .filter_map(|k| {
                let stream = c.streams.get_mut(k)?;
                if stream.waiting {
                    return None;
                }
                if stream.deadline.is_none() {
                    stream.deadline = Some(now + stream.delay);
                    // 暂停再恢复时，已发出去但还没合成完的请求也算一帧。
                    if !stream.requested {
                        stream.requested = true;
                        let _ = stream.demand.send(());
                    }
                }
                stream.deadline
            })
            .min();
        if s.timer.as_ref().map(|v| v.0) != due {
            let task = due.map(|t| {
                (
                    t,
                    cx.spawn(async move |cx| {
                        cx.background_executor()
                            .timer(t.saturating_duration_since(Instant::now()))
                            .await;
                        cx.update(|cx| cx.notify(owner));
                    }),
                )
            });
            cx.default_global::<Cache>()
                .screens
                .get_mut(&owner)
                .unwrap()
                .timer = task;
        }
    }
    for image in removed {
        cx.drop_image(image, None);
    }
    pump(cx);
}
fn pump(cx: &mut App) {
    while let Some(key) = cx.default_global::<Cache>().next() {
        let c = cx.global::<Cache>();
        let previous = c.svg.get(&key.source).map(|e| {
            e.used.set(c.tick());
            e.value.clone()
        });
        let net = c.network.clone();
        let cancel = c.running[&key].clone();
        let job = key.clone();
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            if let Err(e) = work(&job, previous, &net, &cancel, &tx) {
                let _ = tx.try_send(Err(e));
            }
        });
        cx.spawn(async move |cx| {
            let result = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!(tr("渲染失败"))));
            cx.update(|cx| {
                let c = cx.default_global::<Cache>();
                let cancelled = c.running.remove(&key).unwrap().load(Ordering::Relaxed);
                if c.visible(&key) {
                    if cancelled {
                        c.enqueue(key)
                    } else {
                        let now = c.tick();
                        let answer = result
                            .map(|loaded| {
                                if let Some(v) = loaded.vector {
                                    c.svg.insert(
                                        key.source.clone(),
                                        Entry {
                                            bytes: v.svg.len(),
                                            value: v,
                                            used: Cell::new(now),
                                        },
                                    );
                                    trim(&mut c.svg, VECTORS, |_| false, drop);
                                }
                                if let Some(s) = loaded.stream {
                                    c.streams.insert(key.clone(), s);
                                }
                                loaded.ready
                            })
                            .map_err(|e| e.to_string());
                        let bytes = answer
                            .as_ref()
                            .map_or(0, |v| v.image.as_bytes(0).unwrap().len());
                        c.images.insert(
                            key.clone(),
                            Entry {
                                value: answer,
                                bytes,
                                used: Cell::new(now),
                            },
                        );
                        let owners = c
                            .screens
                            .iter()
                            .filter_map(|(owner, s)| s.keys.contains(&key).then_some(*owner))
                            .collect::<Vec<_>>();
                        for owner in owners {
                            cx.notify(owner);
                        }
                    }
                }
                pump(cx);
            });
        })
        .detach();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn formula(body: &str) -> Key {
        Source::new(
            Content::Formula(body.into(), false),
            themes()[0].face(false),
            22.,
        )
        .request(0., 1.)
    }
    #[test]
    fn colors_invalidate_diagrams_and_math() {
        let paper = themes()[0].face(false);
        for content in [
            Content::Diagram("A".into()),
            Content::Formula("b".into(), false),
        ] {
            let key = Source::new(content, paper, 18.);
            assert_ne!(
                key,
                key.themed(Theme {
                    is_dark: true,
                    ..paper
                })
            );
            for i in 0..9 {
                let mut colors = paper.palette();
                colors[i] ^= 1;
                assert_ne!(key, key.themed(Theme::from_palette(colors, false)));
            }
        }
    }
    #[test]
    fn isolated_content_and_two_workers() {
        let t = themes();
        let mut c = Cache::default();
        let a = formula("a");
        let b = formula("b");
        assert_ne!(a, a.source.request(0., 2.));
        assert_ne!(a, a.source.themed(t[2].face(true)).request(0., 1.));
        let diagram = |body: &str| {
            Source::new(Content::Diagram(body.into()), t[0].face(false), 18.).request(480., 1.)
        };
        for k in [a.clone(), b.clone(), b.clone(), diagram("A"), diagram("B")] {
            c.enqueue(k);
        }
        assert_eq!(c.waiting.len(), 4);
        assert_eq!(c.next(), Some(diagram("B")));
        assert_eq!(c.next(), Some(b));
        assert_eq!(c.next(), None);
    }
    #[test]
    fn paths_and_straight_alpha() {
        let doc = Some(Path::new("book/start.md"));
        for (raw, name) in [
            ("中文%20%23%25.svg?theme=1#logo", "book/中文 #%.svg"),
            ("../COMP.png", "book/../COMP.png"),
            ("D:/图.png", "D:/图.png"),
            (r"C:\图.png", r"C:\图.png"),
            ("file:///D:/a.png", "D:/a.png"),
            (r"\\server\share\a.png", r"\\server\share\a.png"),
        ] {
            assert_eq!(resolve(doc, raw).0, Reference::File(name.into()));
        }
        assert!(matches!(
            resolve(doc, "HtTpS://example.org/x").0,
            Reference::Http(_)
        ));
        assert_eq!(
            resolve(doc, "../笔记.mdown#第%20一").1.as_deref(),
            Some("第 一")
        );
        let mut color = [12, 32, 80, 128, 3, 1, 100, 255];
        straight(&mut color);
        assert_eq!(color, [24, 64, 159, 128, 3, 1, 100, 255]);
    }
    fn load(key: Key, previous: Option<Vector>) -> Result<Loaded> {
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            if let Err(e) = work(&key, previous, &Network::default(), &Cancel::default(), &tx) {
                let _ = tx.try_send(Err(e));
            }
        });
        rx.recv_blocking()?
    }
    fn external(r: Reference) -> Key {
        Source::new(
            Content::External(r, MediaEpoch::default()),
            themes()[0].face(false),
            12.,
        )
        .request(160., 1.)
    }
    #[test]
    fn paper_embedded_scan_only_not_inline_or_enlarged() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("1234567890abcdef.png");
        image::RgbaImage::from_fn(160, 240, |_, y| {
            if y % 12 == 11 {
                image::Rgba([0, 0, 0, 255])
            } else {
                image::Rgba([255; 4])
            }
        })
        .save(&file)?;
        let original = external(Reference::Embedded(file.clone()));
        let variant = PaperKey::preset(&AppConfig::default().paper(PaperId::Green).unwrap());
        let scan = original
            .source
            .clone()
            .page_image(variant)
            .request(160., 1.);
        assert_ne!(original, scan);
        assert_eq!(
            &load(scan.clone(), None)?.ready.image.as_bytes(0).unwrap()[..4],
            &[199, 227, 210, 255]
        );
        assert_eq!(
            &load(original.clone(), None)?
                .ready
                .image
                .as_bytes(0)
                .unwrap()[..4],
            &[255; 4]
        );
        assert_eq!(
            scan.source.on_paper(themes()[0].face(true)),
            original.source
        );
        image::RgbaImage::from_pixel(160, 240, image::Rgba([215, 48, 30, 255])).save(&file)?;
        assert_eq!(
            &load(scan, None)?.ready.image.as_bytes(0).unwrap()[..4],
            &[30, 48, 215, 255]
        );
        Ok(())
    }
    #[test]
    fn long_gif_streams_first_next_and_loop() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("COMP.gif");
        {
            let mut gif =
                image::codecs::gif::GifEncoder::new(std::fs::File::create(&file).unwrap());
            for i in 0..84 {
                let pixels = image::RgbaImage::from_pixel(400, 260, image::Rgba([i, 0, 255, 255]));
                gif.encode_frame(image::Frame::new(pixels)).unwrap();
            }
        }
        let k = external(resolve(Some(&dir.path().join("book.md")), "COMP.gif").0);
        assert_eq!(k.source, k.source.themed(themes()[2].face(true)));
        let first = load(k, None).unwrap();
        assert_eq!(first.ready.image.frame_count(), 1);
        assert_eq!(first.ready.metrics.width, 400.);
        let stream = first.stream.unwrap();
        for i in 1..=85 {
            assert!(stream.frames.is_empty());
            stream.demand.send(()).unwrap();
            let frame = stream.frames.recv_blocking().unwrap();
            assert_eq!(frame.image.frame_count(), 1);
            assert_eq!(
                &frame.image.as_bytes(0).unwrap()[..4],
                &[255, 0, i % 84, 255]
            );
        }
    }
    #[test]
    fn http_redirect_relative_svg_and_cache() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/start", listener.local_addr().unwrap());
        const MAIN: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><image href="red.svg" width="2" height="2"/></svg>"#;
        const CHILD: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2" fill="red"/></svg>"#;
        let server = std::thread::spawn(move || {
            for (path, body) in [
                ("/start", ""),
                ("/img/a.svg", MAIN),
                ("/img/red.svg", CHILD),
            ] {
                let (mut s, _) = listener.accept().unwrap();
                let mut reader = std::io::BufReader::new(&s);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with(&format!("GET {path} ")));
                while !line.ends_with("\r\n\r\n") {
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                }
                let status = if body.is_empty() {
                    "302 Found\r\nLocation: /img/a.svg"
                } else {
                    "200 OK"
                };
                // 重定向客户端看到 Location 后即可关闭连接；不要把一条短响应分成
                // 多次格式化写入，避免在 Windows 上与客户端主动断开竞速。
                let response = format!(
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                s.write_all(response.as_bytes()).unwrap();
            }
        });
        let net = Network::default();
        let key = external(resolve(None, &url).0);
        let Content::External(_, epoch) = &key.source.content else {
            unreachable!()
        };
        for _ in 0..2 {
            let (tx, rx) = async_channel::bounded(1);
            work(&key, None, &net, &Cancel::default(), &tx).unwrap();
            let first = rx.recv_blocking().unwrap().unwrap();
            // 首次应同时计入主图与跳转后的相对子图，第二次缓存命中不再下载。
            assert_eq!(
                reference::DOCUMENT - epoch.remaining(),
                (MAIN.len() + CHILD.len()) as u64
            );
            assert_eq!(
                &first.ready.image.as_bytes(0).unwrap()[..4],
                &[0, 0, 255, 255]
            );
        }
        server.join().unwrap();
    }
    #[test]
    fn data_svg_and_scaled_bitmap_are_distinct_from_native() {
        let svg=external(resolve(None,"data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='800'%20height='400'%3E%3Crect%20width='800'%20height='400'%20fill='red'/%3E%3C/svg%3E").0);
        let picture = load(svg, None).unwrap().ready;
        assert!(picture.scalable);
        assert_eq!(picture.metrics.width, 800.);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("图.png");
        image::RgbaImage::new(600, 1200).save(&path).unwrap();
        let mut key = external(Reference::File(path));
        key.limit_height(128.);
        let small = load(key.clone(), None).unwrap().ready;
        let full = load(key.source.request(0., 1.), None).unwrap().ready;
        assert_eq!(small.image.size(0).width.0, 64);
        assert_eq!(full.image.size(0).width.0, 600);
        assert_eq!(small.metrics.height, full.metrics.height);
    }
    #[test]
    fn visible_entries_survive_an_oversubscribed_cache() {
        let mut cache = Store::new();
        for i in 0..4 {
            cache.insert(
                i,
                Entry {
                    bytes: PIXELS,
                    value: i,
                    used: Cell::new(i),
                },
            );
        }
        trim(&mut cache, PIXELS, |i| *i < 3, drop);
        assert_eq!(cache.len(), 3);
        assert!(!cache.contains_key(&3));
    }
    #[test]
    fn math_box_and_failed_input() {
        let key = formula(r"\frac{\text{速度}}{x_i}");
        let Loaded { ready, vector, .. } = load(key.clone(), None).unwrap();
        let m = ready.metrics;
        assert!(m.width > 0. && m.height > m.depth && m.depth > 0.);
        // 空白必须透出纸色，既不能写死白底，也不能把整个公式清空。
        let pixels = ready.image.as_bytes(0).unwrap();
        assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] == 0));
        assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
        let large = load(key.source.request(0., 2.), vector).unwrap().ready;
        assert!(large.image.size(0).width > ready.image.size(0).width);
        assert!(load(formula(r"\frac{"), None).is_err());
    }
    #[test]
    fn viewer_paper_and_pixels_follow_the_active_face() {
        // 不用“有非透明像素”代替可读性：真实调用 RaTeX、离线 Mermaid 和
        // SVG 光栅器，查验字形内部实色像素。单节点没有连线，不能拿箭头冒充字。
        let samples = [
            Content::Formula(
                r"\sum_{i=1}^{n} \frac{\textcolor{white}{x_i}}{n}".into(),
                true,
            ),
            Content::Diagram("flowchart LR\n A[阅读 123]".into()),
        ];
        let original = themes()[0].face(false);
        let faces = themes()
            .into_iter()
            .flat_map(|f| [f.face(false), f.face(true)])
            .chain([
                Theme::from_palette([0x777777; 9], false),
                Theme::from_palette([0x414141; 9], true),
            ]);
        for t in faces {
            let p = t.media_paper();
            for bg in [p.surface, p.chrome, p.elevated, p.soft, p.canvas] {
                assert!(contrast(p.ink, bg) >= 13., "背景槽反差不足：{bg:?}");
            }
            for content in &samples {
                let origin = Source::new(content.clone(), original, 20.);
                let source = origin.on_paper(p);
                assert_ne!(source, origin);
                let ready = load(source.request(640., 1.), None).unwrap().ready;
                let pixels = ready.image.as_bytes(0).unwrap().as_chunks::<4>().0;
                let [r, g, b, _] = u32::from(p.ink).to_be_bytes();
                let ink = pixels
                    .iter()
                    .filter(|px| {
                        px[3] == 255
                            && px[0].abs_diff(b) <= 1
                            && px[1].abs_diff(g) <= 1
                            && px[2].abs_diff(r) <= 1
                    })
                    .count();
                assert!(
                    ink > 40,
                    "未找到足够的实色笔画：{content:?} {ink} / {:?}",
                    p.palette()
                );
                assert!(pixels.iter().any(|px| px[3] == 0), "透明留白丢失");
                eprintln!(
                    "{} {:06x}/{:06x} 对比度 {:.2}:1，实色笔画 {ink} px",
                    if source.diagram() { "Mermaid" } else { "LaTeX" },
                    p.palette()[5],
                    p.palette()[2],
                    contrast(p.ink, p.surface)
                );
            }
        }
    }
    #[test]
    fn mermaid_all_themes() {
        for t in themes().iter().flat_map(|f| [f.face(false), f.face(true)]) {
            let key = Source::new(
                Content::Diagram("flowchart LR\n A[阅读] --> B[写作]".into()),
                t,
                16.,
            )
            .request(528., 1.);
            let r = load(key, None).unwrap().ready;
            assert!(
                r.image
                    .as_bytes(0)
                    .unwrap()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|p| p[3] > 0)
            );
        }
    }
}
