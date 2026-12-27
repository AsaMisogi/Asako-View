//! Markdown 的只读媒体服务。没有媒体请求时连 Global 也不建立。排版只读快照；
//! 加载器只接收不可变内容，永远不能持有文件缓冲或向已换签的视图塞回旧图。
use super::*;
use anyhow::{Result, ensure};
use asakoview_text::render_svg::{self, DiagramPalette};
use std::{
    cell::Cell,
    io::{Cursor, Read},
    path::Component,
};

const VECTORS: usize = 8 << 20;
const PIXELS: usize = 32 << 20;
const QUEUE: usize = 32;
const MAX_IMAGE: u64 = 4_194_304;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub enum Content {
    Formula(Arc<str>, bool),
    Diagram(Arc<str>),
    Local(PathBuf, u64, bool),
}
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct Source {
    pub content: Content,
    colors: [u32; 4],
    em: u32,
}
impl Source {
    pub fn new(content: Content, t: Theme, em: f32) -> Self {
        Self {
            content,
            colors: [t.surface, t.ink, t.accent, t.soft].map(|c| u32::from(c) >> 8),
            em: em.to_bits(),
        }
    }
    fn diagram(&self) -> bool {
        matches!(self.content, Content::Diagram(_))
    }
    pub fn themed(&self, t: Theme) -> Self {
        Self::new(self.content.clone(), t, f32::from_bits(self.em))
    }
    pub fn request(&self, width: f32, dpi: f32) -> Key {
        // 量化到物理像素，避免 GPUI 布局的亚像素波动制造重复作业。
        Key {
            source: self.clone(),
            width: (width * dpi).ceil() as u32,
            dpi: dpi.to_bits(),
        }
    }
}
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct Key {
    pub source: Source,
    width: u32,
    dpi: u32,
}
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub width: f32,
    pub height: f32,
    pub depth: f32,
}
#[derive(Clone)]
pub struct Ready {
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

/// 文件名先去掉 URL 后缀再解码一次。拒绝设备名、盘符、ADS、根路径、父目录和 UNC；
/// 不把未受信的字符串交给系统浏览器或 GPUI 通用 URL 资源解析器。
pub fn relative(doc: &Path, url: &str) -> Option<PathBuf> {
    let raw = url.split(['?', '#']).next()?;
    let name = percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .ok()?
        .replace('\\', "/");
    if name.is_empty() || name.starts_with('/') || name.contains([':', '\0']) {
        return None;
    }
    let mut path = doc.parent()?.to_path_buf();
    for c in Path::new(&name).components() {
        match c {
            Component::CurDir => continue,
            Component::Normal(part) => {
                let s = part.to_str()?;
                let stem = s.split('.').next()?.trim_end().to_ascii_uppercase();
                if s.ends_with(['.', ' '])
                    || matches!(&*stem, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
                    || (stem.starts_with("COM") || stem.starts_with("LPT"))
                        && stem.chars().count() == 4
                {
                    return None;
                }
                path.push(part);
            }
            _ => return None,
        }
    }
    Some(path)
}

/// 仅后台调用。检查每一级，不仅检查末端 symlink；Windows 目录联接也有 REPARSE_POINT。
pub fn checked(path: &Path) -> Result<()> {
    #[cfg(windows)]
    if let Some(Component::Prefix(p)) = path.components().next() {
        use std::path::Prefix;
        ensure!(
            matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)),
            "{}",
            tr("仅允许文档目录中的本地文件")
        );
    }
    let mut current = PathBuf::new();
    for part in path.components() {
        current.push(part);
        if let Component::Normal(_) = part {
            let md = current.symlink_metadata()?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(
                    md.file_attributes() & 0x400 == 0,
                    "{}",
                    tr("不允许重解析点")
                );
            }
            ensure!(!md.is_symlink(), "{}", tr("不允许重解析点"));
        }
    }
    ensure!(path.is_file(), "{}", tr("文件不存在"));
    Ok(())
}

fn local_bytes(path: &Path, max: u64) -> Result<Vec<u8>> {
    checked(path)?;
    let mut data = Vec::new();
    std::fs::File::open(path)?
        .take(max + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= max, "{}", tr("图片超过安全限制"));
    Ok(data)
}
fn local_svg(path: &Path) -> Result<Vector> {
    let svg = String::from_utf8(local_bytes(path, VECTORS as u64)?)?;
    // 这里仅提取固有尺寸。完整的资源白名单、深度和外链限制仍由 E1 执行。
    let xml = roxmltree::Document::parse_with_options(
        &svg,
        roxmltree::ParsingOptions {
            nodes_limit: 32768,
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
    let [surface, ink, accent, node] = src.colors;
    let em = f32::from_bits(src.em);
    match &src.content {
        Content::Formula(body, display) => {
            let out = render_svg::render_math(body, *display, ink, em)?;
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
            let light = |v: u32| (v >> 16) * 299 + ((v >> 8) & 255) * 587 + (v & 255) * 114;
            let out = render_svg::render_mermaid(
                code,
                light(surface) < light(ink),
                DiagramPalette {
                    surface,
                    ink,
                    accent,
                    node,
                },
            )?;
            Ok(Vector {
                svg: out.svg.into(),
                metrics: Metrics {
                    width: out.width,
                    height: out.height,
                    depth: 0.,
                },
            })
        }
        Content::Local(path, ..) => local_svg(path),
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
fn raster(key: &Key, v: &Vector) -> Result<Ready> {
    let m = v.metrics;
    let dpi = f32::from_bits(key.dpi);
    let zoom = if key.width == 0 {
        dpi
    } else {
        key.width as f32 / m.width
    };
    let scale = zoom
        .min(16384. / m.width.max(m.height))
        .min(((MAX_IMAGE - 32768) as f32 / (m.width * m.height)).sqrt());
    let (w, h) = (
        (m.width * scale).ceil() as u32,
        (m.height * scale).ceil() as u32,
    );
    let mut out = asakoview_image::render_svg_bytes(v.svg.as_bytes(), w, h, MAX_IMAGE)?;
    straight(&mut out.bgra);
    let pixels = image::RgbaImage::from_raw(w, h, out.bgra)
        .ok_or_else(|| anyhow::anyhow!(tr("BGRA 长度不匹配")))?;
    Ok(Ready {
        image: Arc::new(RenderImage::new([image::Frame::new(pixels)])),
        metrics: m,
    })
}

/// 普通位图只走 image 解码器，伪装为 PNG 的 XML 也不会落到 GPUI 的宽松 SVG 回退。
fn bitmap(path: &Path, still: bool) -> Result<Ready> {
    let data = local_bytes(path, 64 << 20)?;
    decode_bitmap(&data, still)
}
fn decode_bitmap(data: &[u8], still: bool) -> Result<Ready> {
    use image::{AnimationDecoder, ImageFormat};
    let fmt = image::guess_format(data)?;
    let cursor = || Cursor::new(data);
    let (width, height) = image::ImageReader::with_format(cursor(), fmt).into_dimensions()?;
    ensure!(
        width > 0 && height > 0 && width as u64 * height as u64 <= 40_000_000,
        "{}",
        tr("图片超过安全限制")
    );
    let mut frames = vec![];
    let mut total = 0;
    let mut push = |frame: image::Frame| -> Result<()> {
        let delay = frame.delay();
        let mut buf = frame.into_buffer();
        if buf.len() > PIXELS / 2 {
            let k = (MAX_IMAGE as f64 / (buf.len() / 4) as f64).sqrt();
            buf = image::imageops::thumbnail(
                &buf,
                ((width as f64 * k) as u32).max(1),
                ((height as f64 * k) as u32).max(1),
            );
        }
        total += buf.len();
        ensure!(
            total <= PIXELS && frames.len() < 600,
            "{}",
            tr("动画超过缓存上限")
        );
        for p in buf.pixels_mut() {
            p.0.swap(0, 2);
        }
        frames.push(image::Frame::from_parts(buf, 0, 0, delay));
        Ok(())
    };
    let animation = match fmt {
        ImageFormat::Gif => Some(image::codecs::gif::GifDecoder::new(cursor())?.into_frames()),
        ImageFormat::WebP => {
            // 普通 WebP 并无动画帧序列，走静态解码，不能把它当零帧动画报错。
            let decoder = image::codecs::webp::WebPDecoder::new(cursor())?;
            decoder.has_animation().then(|| decoder.into_frames())
        }
        _ => None,
    };
    if let Some(anim) = animation {
        for f in anim {
            push(f?)?;
            if still {
                break;
            }
        }
    } else {
        push(image::Frame::new(image::load(cursor(), fmt)?.into_rgba8()))?;
    }
    ensure!(!frames.is_empty(), "{}", tr("图片尺寸无效"));
    Ok(Ready {
        image: Arc::new(RenderImage::new(frames)),
        metrics: Metrics {
            width: width as f32,
            height: height as f32,
            depth: 0.,
        },
    })
}

fn work(key: &Key, previous: Option<Vector>) -> Result<(Ready, Option<Vector>)> {
    if let Content::Local(p, _, still) = &key.source.content
        && !p.extension().is_some_and(|v| v.eq_ignore_ascii_case("svg"))
    {
        return Ok((bitmap(p, *still)?, None));
    }
    let v = match previous {
        Some(v) => v,
        None => layout(&key.source)?,
    };
    Ok((raster(key, &v)?, Some(v)))
}

#[derive(Default)]
struct Cache {
    clock: Cell<u64>,
    svg: Store<Source, Vector>,
    images: Store<Key, Answer>,
    waiting: Vec<Key>,
    running: HashSet<Key>,
    listeners: HashMap<Key, HashMap<TabId, u64>>,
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
        let diagram = self.running.iter().any(|k| k.source.diagram());
        let i = self
            .waiting
            .iter()
            .rposition(|k| !diagram || !k.source.diagram())?;
        let key = self.waiting.remove(i);
        self.running.insert(key.clone());
        Some(key)
    }
    fn enqueue(&mut self, key: Key, id: TabId, epoch: u64, visible: bool) {
        if self.images.contains_key(&key) {
            return;
        }
        self.listeners
            .entry(key.clone())
            .or_default()
            .insert(id, epoch);
        if self.running.contains(&key) {
            return;
        }
        if let Some(i) = self.waiting.iter().position(|k| k == &key) {
            if !visible {
                return;
            }
            self.waiting.remove(i);
        }
        if visible {
            self.waiting.push(key)
        } else {
            self.waiting.insert(0, key)
        }
        if self.waiting.len() > QUEUE {
            self.listeners.remove(&self.waiting.remove(0));
        }
    }
}
fn trim<K: Clone + Eq + std::hash::Hash, T>(
    cache: &mut Store<K, T>,
    budget: usize,
    mut release: impl FnMut(T),
) {
    let mut size = cache.values().map(|v| v.bytes).sum::<usize>();
    while size > budget || cache.len() > 512 {
        let Some((old, _)) = cache.iter().min_by_key(|(_, v)| v.used.get()) else {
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
pub fn retry(cx: &mut App, key: &Key) {
    let c = cx.default_global::<Cache>();
    if c.images.get(key).is_some_and(|v| v.value.is_err()) {
        c.images.remove(key);
    }
}
pub fn submit(cx: &mut App, id: TabId, epoch: u64, keys: Vec<Key>, visible: bool) {
    if keys.is_empty() {
        return;
    }
    let c = cx.default_global::<Cache>();
    for k in keys {
        c.enqueue(k, id, epoch, visible);
    }
    pump(cx);
}
fn pump(cx: &mut App) {
    while let Some(key) = cx.default_global::<Cache>().next() {
        let c = cx.global::<Cache>();
        let svg = c.svg.get(&key.source).map(|e| {
            e.used.set(c.tick());
            e.value.clone()
        });
        let job = key.clone();
        let task = cx.background_spawn(async move {
            std::panic::catch_unwind(|| work(&job, svg))
                .unwrap_or_else(|_| Err(anyhow::anyhow!(tr("渲染失败"))))
                .map_err(|e| e.to_string())
        });
        cx.spawn(async move |cx| {
            let result = task.await;
            cx.update(|cx| {
                let c = cx.default_global::<Cache>();
                c.running.remove(&key);
                let targets = c.listeners.remove(&key).unwrap_or_default();
                let owners: HashSet<_> = targets
                    .into_iter()
                    .filter_map(|(id, epoch)| {
                        let e = app(cx).sessions.get(&id)?;
                        let s = e.text()?;
                        (s.file.borrow().preview.media_epoch == epoch).then_some(e.owner)
                    })
                    .collect();
                if !owners.is_empty() {
                    let c = cx.default_global::<Cache>();
                    let now = c.tick();
                    let answer = result.map(|(r, v)| {
                        if let Some(v) = v {
                            c.svg.insert(
                                key.source.clone(),
                                Entry {
                                    bytes: v.svg.len(),
                                    value: v,
                                    used: Cell::new(now),
                                },
                            );
                            trim(&mut c.svg, VECTORS, drop);
                        }
                        r
                    });
                    let bytes = answer.as_ref().map_or(0, |r| {
                        (0..r.image.frame_count())
                            .map(|i| r.image.as_bytes(i).map_or(0, |b| b.len()))
                            .sum()
                    });
                    c.images.insert(
                        key,
                        Entry {
                            bytes,
                            value: answer,
                            used: Cell::new(now),
                        },
                    );
                    let mut removed = vec![];
                    trim(&mut c.images, PIXELS, |v| {
                        if let Ok(r) = v {
                            removed.push(r.image)
                        }
                    });
                    for image in removed {
                        cx.drop_image(image, None);
                    }
                    // 结果存在内容键下而不是写进文档。新主题、修订或 DPI 只能读到自己的键。
                    for owner in owners {
                        cx.notify(owner);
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
            themes()[0].colors,
            22.,
        )
        .request(0., 1.)
    }
    #[test]
    fn isolated_content_and_two_workers() {
        let t = themes();
        let mut c = Cache::default();
        let a = formula("a");
        let b = formula("b");
        assert_ne!(a, a.source.request(0., 2.));
        assert_ne!(a, a.source.themed(t[2].colors).request(0., 1.));
        let diagram = |body: &str| {
            Source::new(Content::Diagram(body.into()), t[0].colors, 18.).request(480., 1.)
        };
        for k in [a.clone(), b.clone(), b.clone(), diagram("A"), diagram("B")] {
            c.enqueue(k, 1, 1, true);
        }
        assert_eq!(c.waiting.len(), 4);
        assert_eq!(c.next(), Some(diagram("B")));
        assert_eq!(c.next(), Some(b));
        assert_eq!(c.next(), None);
        for i in 0..60 {
            c.enqueue(formula(&i.to_string()), 1, 2, false);
        }
        assert_eq!(c.waiting.len(), QUEUE);
        assert!(c.waiting.contains(&a));
        assert_eq!(c.listeners.len(), QUEUE + 2);
    }
    #[test]
    fn local_only_and_straight_alpha() {
        let doc = Path::new("book/start.md");
        assert_eq!(
            relative(doc, "中文%20%23%25.svg?theme=1#logo"),
            Some(PathBuf::from("book/中文 #%.svg"))
        );
        for bad in [
            "%2e%2e/secret",
            "a/../b",
            "C:/path",
            "/%00",
            "%5c%5cUNC/share",
            "a./b",
            "NUL.jpg",
            "file:stream",
            "https://example.org/",
        ] {
            assert!(relative(doc, bad).is_none(), "{bad}");
        }
        let mut color = [12, 32, 80, 128, 3, 1, 100, 255];
        straight(&mut color);
        assert_eq!(color, [24, 64, 159, 128, 3, 1, 100, 255]);
    }
    #[test]
    fn animation_and_reduced_motion() {
        let mut data = vec![];
        let pixel = |color| image::RgbaImage::from_pixel(3, 2, image::Rgba(color));
        {
            let mut gif = image::codecs::gif::GifEncoder::new(&mut data);
            for color in [[255, 0, 0, 255], [0, 0, 255, 255]] {
                gif.encode_frame(image::Frame::new(pixel(color))).unwrap();
            }
        }
        let animated = decode_bitmap(&data, false).unwrap().image;
        assert_eq!(animated.frame_count(), 2);
        assert_eq!(&animated.as_bytes(0).unwrap()[..4], &[0, 0, 255, 255]);
        assert_eq!(decode_bitmap(&data, true).unwrap().image.frame_count(), 1);
        let mut bytes = Cursor::new(Vec::new());
        pixel([1, 2, 3, 255])
            .write_to(&mut bytes, image::ImageFormat::WebP)
            .unwrap();
        let still = decode_bitmap(bytes.get_ref(), false).unwrap().image;
        assert_eq!(still.frame_count(), 1);
        assert_eq!(&still.as_bytes(0).unwrap()[..4], &[3, 2, 1, 255]);
    }
    #[test]
    fn math_box_and_failed_input() {
        let key = formula(r"\frac{\text{速度}}{x_i}");
        let (ready, vector) = work(&key, None).unwrap();
        let m = ready.metrics;
        assert!(m.width > 0. && m.height > m.depth && m.depth > 0.);
        // 空白必须透出纸色，既不能写死白底，也不能把整个公式清空。
        let pixels = ready.image.as_bytes(0).unwrap();
        assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] == 0));
        assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
        let (large, _) = work(&key.source.request(0., 2.), vector).unwrap();
        assert!(large.image.size(0).width > ready.image.size(0).width);
        assert!(work(&formula(r"\frac{"), None).is_err());
    }
    #[test]
    fn mermaid_all_themes() {
        for t in themes() {
            let key = Source::new(
                Content::Diagram("flowchart LR\n A[阅读] --> B[写作]".into()),
                t.colors,
                16.,
            )
            .request(528., 1.);
            let (r, _) = work(&key, None).unwrap();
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
