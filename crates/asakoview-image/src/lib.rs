//! 图片浏览和编辑共用的离线解码入口。这里不依赖窗口、GPU 或用户配置，
//! 也不启动常驻任务；调度、缓存、切图和动画时钟由调用方掌握。
pub mod edit;
mod embedded;
pub use embedded::{embedded_preview, scaled_jpeg_preview};
mod extra;
mod large;
pub use large::{Pyramid, source_region};
mod mip;
pub use mip::shrink_area;
mod orient;
mod psd;
mod timeline;
pub use timeline::{Timeline, timeline};
#[cfg(test)]
mod tests;
pub use orient::rotate;

use anyhow::{Context, Result, ensure};
use image::{
    AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage,
    codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder},
};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
    time::Duration,
};

/// width/height 始终是按 EXIF 摆正后的原图像素数。正常图层尺寸为各自除以 scale
/// 后向上取整；内嵌拖动缩略图的比例由相机或制图软件决定，scale 仅作估算。
/// 画布投影必须使用原始宽高，避免奇数尺寸换层时边缘漂移。
pub struct Level {
    pub width: u32,
    pub height: u32,
    /// 有分块源时，pixels 只是该级概览。100% 画面必须通过源取回真实像素。
    pub pyramid: Option<std::sync::Arc<Pyramid>>,
    pub scale: u32,
    /// RGBA8（直通 alpha）。上传只交换红蓝，预乘只用于浮点采样。
    pub pixels: RgbaImage,
}

// 限制的是单张位图/解码器申请量，不是用户的缓存总量。即使输入压缩到几 KB，
// 也要在分配前核对真实像素数。另限边长，避免畸形单行图片产生巨量行缓冲。
const MAX_BYTES: u64 = 512 << 20;
const MAX_EDGE: u32 = 100_000;
fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(MAX_BYTES);
    limits
}

fn check_size(w: u32, h: u32) -> Result<()> {
    ensure!(
        (1..=MAX_EDGE).contains(&w)
            && (1..=MAX_EDGE).contains(&h)
            && u64::from(w) * u64::from(h) <= MAX_BYTES / 4,
        "图片尺寸无效或超过单张解码上限：{w} × {h}"
    );
    Ok(())
}

/// 取消检查放在 BufReader **下面**，而不是每读几个像素都查询消息通道。
/// PNG 解码按块读取；PSD 的 read_exact 也按至多 1 MiB 一次分段。
struct Source<'a> {
    file: File,
    active: &'a dyn Fn() -> bool,
}
impl Read for Source<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if !(self.active)() {
            // Interrupted 会被 read_exact 自动重试，不能拿来表达用户取消。
            return Err(io::Error::other("已切换图片"));
        }
        let n = bytes.len().min(1 << 20);
        self.file.read(&mut bytes[..n])
    }
}
impl Seek for Source<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.file.seek(pos)
    }
}
fn open(path: &Path) -> Result<File> {
    File::open(path).with_context(|| format!("无法读取图片：{}", path.display()))
}

/// 完整读取一张原图（动画取封面/首帧）。浏览和导出必须遵循相同的方向、
/// 透明度规则，避免在竖拍照片的预览上框好选区后却裁到别处。
pub fn decode(path: &Path) -> Result<RgbaImage> {
    decode_while(path, &|| true, None)
}

/// 只检查文件头，不按扩展名猜。给文档分流和实际解码共用，避免把改名后的图当脚本或文本。
pub fn is_picture_header(head: &[u8]) -> bool {
    // 两字节魔数也可能只是 “BMI” 等普通单词，试读前再核对格式的固定字段。
    let recognized = match image::guess_format(head) {
        Ok(ImageFormat::Bmp) => head.get(6..10) == Some(&[0, 0, 0, 0]),
        Ok(ImageFormat::Pnm) => head.get(2).is_some_and(u8::is_ascii_whitespace),
        Ok(_) => true,
        Err(_) => false,
    };
    head.starts_with(b"8BPS") || recognized || svg_header(head) || system_header(head)
}
fn svg_header(head: &[u8]) -> bool {
    let text = String::from_utf8_lossy(&head[..head.len().min(2048)]);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    (text.starts_with("<svg") || text.starts_with("<?xml") || text.starts_with("<!--"))
        && text.contains("<svg")
}
fn system_header(head: &[u8]) -> bool {
    head.get(4..8) == Some(b"ftyp")
        && matches!(
            head.get(8..12),
            Some(b"avif" | b"avis" | b"heic" | b"heix" | b"mif1" | b"heif")
        )
}
#[derive(Default)]
struct DisplaySource {
    prefetch: bool,
    read_profile: bool,
    profile: Option<Vec<u8>>,
    pyramid: Option<std::sync::Arc<Pyramid>>,
}
/// 邻图到达分块门槛就停止；这是正常的推迟，不把错误提示存到相册。
#[derive(Debug)]
struct Deferred;
impl std::fmt::Display for Deferred {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("分块图等待进入视口")
    }
}
impl DisplaySource {
    fn require_tiles(&self) -> Result<()> {
        ensure!(!self.prefetch, Deferred);
        Ok(())
    }
}
fn decode_while(
    path: &Path,
    active: &dyn Fn() -> bool,
    mut display: Option<&mut DisplaySource>,
) -> Result<RgbaImage> {
    let mut input = BufReader::with_capacity(
        64 << 10,
        Source {
            file: open(path)?,
            active,
        },
    );
    if input.fill_buf()?.starts_with(b"8BPS") {
        return psd::composite(input, display);
    }
    let encoded = input.get_ref().file.metadata()?.len();
    ensure!(
        display.is_some() || encoded <= MAX_BYTES,
        "图片文件超过 512 MiB"
    );
    let head = input.fill_buf()?;
    if svg_header(head) {
        return extra::vector(input, false, display, active);
    }
    #[cfg(windows)]
    // JPEG 解码器构造时会保留完整压缩流。超长 JPEG 直接交给 WIC，
    // 其余格式不按文件字节数分流（例如 32 位 BMP、无压缩 TIFF 和 PNM）。
    if system_header(head) || (encoded > MAX_BYTES && head.starts_with(&[0xff, 0xd8, 0xff])) {
        return extra::system(path, active, display, encoded > MAX_BYTES, None);
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let ext = ext.to_ascii_lowercase();
        if matches!(ext.as_str(), "svg" | "svgz") && image::guess_format(head).is_err() {
            return extra::vector(input, ext == "svgz", display, active);
        }
        #[cfg(windows)]
        // 相机 RAW 常以 TIFF 为容器；不能把有专用解码器的 RAW 降成内嵌缩略图。
        if asakoview_core::DocumentKind::SYSTEM_IMAGES.contains(&ext.as_str())
            && matches!(
                image::guess_format(head),
                Err(_) | Ok(ImageFormat::Tiff | ImageFormat::Avif)
            )
        {
            return extra::system(path, active, display, encoded > MAX_BYTES, None);
        }
    }
    let mut reader = ImageReader::new(input).with_guessed_format()?;
    if reader.format().is_none()
        && let Ok(format) = ImageFormat::from_path(path)
    {
        // TGA 没有可靠的文件头；其它格式始终让实际内容优先于后缀。
        reader.set_format(format);
    }
    #[cfg(windows)]
    let format = reader.format();
    let mut decode_limits = limits();
    if display.is_some() {
        decode_limits.max_image_width = Some(300_000);
        decode_limits.max_image_height = Some(300_000);
    }
    reader.limits(decode_limits);
    let mut decoder = reader
        .into_decoder()
        .context(asakoview_core::FileIssue::ImageHeader)?;
    let (w, h) = decoder.dimensions();
    if let Some(info) = display.as_deref_mut()
        && (u64::from(w) * u64::from(h) > MAX_BYTES / 4
            || encoded > MAX_BYTES
            || decoder.total_bytes() > MAX_BYTES
            || w.max(h) > MAX_EDGE)
    {
        // 在 WIC 重开文件或连续解码器申请映射之前判断，普通相册无需额外探测。
        info.require_tiles()?;
        let orientation = decoder.orientation()?;
        if info.read_profile {
            info.profile = decoder.icc_profile().unwrap_or_else(|_| Some(vec![]));
        }
        #[cfg(windows)]
        if matches!(
            format,
            Some(
                ImageFormat::Jpeg
                    | ImageFormat::Png
                    | ImageFormat::Bmp
                    | ImageFormat::Tiff
                    | ImageFormat::Gif
            )
        ) {
            // 只有存在可靠系统解码器的格式才走 WIC。内置 WebP 等不能依赖可选扩展。
            drop(decoder);
            return extra::system(path, active, Some(info), true, Some(orientation));
        }
        return large::contiguous(decoder, info, orientation, active).map_err(|e| {
            if e.is::<image::ImageError>() {
                e.context(asakoview_core::FileIssue::ImagePixels)
            } else {
                e
            }
        });
    }
    check_size(w, h)?;
    ensure!(
        decoder.total_bytes() <= MAX_BYTES,
        "高位深图片解码后超过 512 MiB"
    );
    // 直接复用当前解码器，普通浏览、编辑和导出都不额外提取元数据。
    if let Some(info) = display.filter(|i| i.read_profile) {
        info.profile = decoder.icc_profile().unwrap_or_else(|_| Some(Vec::new()));
    }
    let orientation = decoder.orientation()?;
    ensure!(active(), "已切换图片");
    let image =
        DynamicImage::from_decoder(decoder).context(asakoview_core::FileIssue::ImagePixels)?;
    ensure!(active(), "已切换图片");
    Ok(orient::apply(image, orientation))
}

/// 单次解码，按快览 → 中间层 → 原图的顺序交接所有权。调用者返回 false
/// 表示画面已经切走或只需要预览，未发送的层随即释放。
pub fn load(path: &Path, publish: impl FnMut(Level) -> bool) -> Result<()> {
    load_while(path, || true, publish)
}

/// 切图时调用者关闭接收端，active 从此返回 false。取消属于正常完成，
/// 已过期的错误也不再干扰新图。已读进内存的单次编解码调用不可抢占，
/// 在下一次文件读取、图层构建或交付边界停止。
pub fn load_while(
    path: &Path,
    active: impl Fn() -> bool,
    publish: impl FnMut(Level) -> bool,
) -> Result<()> {
    if active() {
        let result = decode_while(path, &active, None);
        if active() {
            mip::publish(result?, active, publish);
        }
    }
    Ok(())
}

/// 仅需单层预览时调用（编辑预览、缩略图、反向预读），每降采样一级立刻释放上一级大缓冲。
pub fn load_preview_while(path: &Path, active: impl Fn() -> bool) -> Result<Option<Level>> {
    if !active() {
        return Ok(None);
    }
    let result = decode_while(path, &active, None);
    if !active() {
        return Ok(None);
    }
    Ok(mip::into_preview(result?, active))
}

/// 浏览快览仅在原件读前、读后版本一致时可交给编辑器。元数据失败不阻塞浏览。
#[cfg(test)]
pub fn load_stamped_while(
    path: &Path,
    active: impl Fn() -> bool,
    mut publish: impl FnMut(Level, Option<edit::SourceStamp>) -> bool,
) -> Result<()> {
    load_for_display(
        path,
        active,
        false,
        |_, _| Ok(()),
        |level, stamp| {
            // 此入口的版本戳还代表可以复用整图进入编辑，分块快览不满足这个条件。
            let editable = stamp.filter(|_| level.pyramid.is_none());
            publish(level, editable)
        },
    )
}

/// 反向预读等只需要单层快览的展示入口：支持色彩管理与分块源，但不在内存中保留全部中间层。
pub fn load_preview_for_display(
    path: &Path,
    active: impl Fn() -> bool,
    read_profile: bool,
    convert: impl FnOnce(&mut RgbaImage, Option<&[u8]>) -> Result<()>,
) -> Result<Option<(Level, Option<edit::SourceStamp>)>> {
    let mut preview = None;
    display(
        path,
        active,
        DisplayOptions {
            read_profile,
            preview_only: true,
            prefetch_budget: None,
        },
        convert,
        |level, stamp| {
            preview = Some((level, stamp));
            false
        },
    )?;
    Ok(preview)
}

/// 整图或概览在建立快览层之前做显示变换。分块源保留原始 RGBA，
/// 由调用方沿用相同的 ICC 管线，仅转换当前需要的局部。
/// 返回的版本戳仅用来判断磁盘原件是否变化；分块快览不能交给整图编辑器。
pub fn load_for_display(
    path: &Path,
    active: impl Fn() -> bool,
    read_profile: bool,
    convert: impl FnOnce(&mut RgbaImage, Option<&[u8]>) -> Result<()>,
    publish: impl FnMut(Level, Option<edit::SourceStamp>) -> bool,
) -> Result<()> {
    display(
        path,
        active,
        DisplayOptions {
            read_profile,
            ..Default::default()
        },
        convert,
        publish,
    )
}

#[derive(Default)]
pub struct DisplayOptions {
    pub read_profile: bool,
    pub preview_only: bool,
    /// 邻图若需分块，正常返回但不交付图层；转到前台再打开。
    /// 普通图若超出邻图预算，逐级释放而非先集齐各层再丢弃。
    pub prefetch_budget: Option<usize>,
}

/// 解码入口与色彩管理共用；预读不额外开文件，不靠扩展名猜大小。
pub fn display(
    path: &Path,
    active: impl Fn() -> bool,
    options: DisplayOptions,
    convert: impl FnOnce(&mut RgbaImage, Option<&[u8]>) -> Result<()>,
    mut publish: impl FnMut(Level, Option<edit::SourceStamp>) -> bool,
) -> Result<()> {
    if !active() {
        return Ok(());
    }
    let before = edit::SourceStamp::read(path).ok();
    let mut info = DisplaySource {
        read_profile: options.read_profile,
        prefetch: options.prefetch_budget.is_some(),
        ..Default::default()
    };
    let result = decode_while(path, &active, Some(&mut info));
    if !active() || result.as_ref().is_err_and(|e| e.is::<Deferred>()) {
        return Ok(());
    }
    let mut pixels = result?;
    convert(&mut pixels, info.profile.as_deref())?;
    if !active() {
        return Ok(());
    }
    let stamp = before.filter(|s| edit::SourceStamp::read(path).ok() == Some(*s));
    let mut send = |mut level: Level| {
        if let Some(source) = &info.pyramid {
            (level.width, level.height) = source.dimensions();
            level.scale *= source.overview_scale();
            level.pyramid = Some(source.clone());
        }
        publish(level, stamp)
    };
    if options.preview_only
        || options
            .prefetch_budget
            .is_some_and(|limit| pixels.len() > limit)
    {
        if let Some(level) = mip::into_preview(pixels, active) {
            send(level);
        }
    } else {
        mip::publish(pixels, active, send);
    }
    Ok(())
}

/// 以文件头为准，超出播放尺寸限制或改过扩展名的动图也不能复用正在看的帧。
pub fn unchanged_still(path: &Path, stamp: edit::SourceStamp) -> Result<bool> {
    if edit::SourceStamp::read(path)? != stamp {
        return Ok(false);
    }
    let mut header = [0; 16];
    let n = open(path)?.read(&mut header)?;
    if matches!(
        image::guess_format(&header[..n]),
        Ok(ImageFormat::Gif | ImageFormat::Png | ImageFormat::WebP)
    ) && timeline(path, || true)?.is_some()
    {
        return Ok(false);
    }
    Ok(edit::SourceStamp::read(path)? == stamp)
}

/// 动画解码还会同时保留画布、上一帧和合成结果。大于此阈值时只显示
/// decode 的静态结果，避免超大动图在切换文件时瞬间占用数 GB。
/// 与静态分块绘制不同，动画整帧上传，需符合 DirectX 图集的单纹理边长上限。
pub fn can_animate((w, h): (u32, u32)) -> bool {
    (1..=16_384).contains(&w)
        && (1..=16_384).contains(&h)
        && u64::from(w) * u64::from(h) <= 16_000_000
}

/// 顺序交付一轮动画（含首帧），仅用于测试核验。
#[cfg(test)]
pub fn play(path: &Path, mut publish: impl FnMut(RgbaImage, Duration) -> bool) -> Result<()> {
    if let Some(frames) = animation_frames(path)? {
        for frame in frames {
            let (pixels, delay) = frame?;
            if !publish(pixels, delay) {
                break;
            }
        }
    }
    Ok(())
}

/// 帧迭代器保留合成画布和前一帧的处置状态。时间轴向前定位可沿用此游标，
/// 不必每发出一个跳转请求就重新打开文件。
pub struct AnimationFrames {
    frames: image::Frames<'static>,
    orientation: image::metadata::Orientation,
}
impl Iterator for AnimationFrames {
    type Item = Result<(RgbaImage, Duration)>;
    fn next(&mut self) -> Option<Self::Item> {
        self.frames.next().map(|frame| {
            let frame = frame?;
            let delay = Duration::from(frame.delay()).max(Duration::from_millis(10));
            let image = DynamicImage::ImageRgba8(frame.into_buffer());
            Ok((orient::apply(image, self.orientation), delay))
        })
    }
}

pub fn animation_frames(path: &Path) -> Result<Option<AnimationFrames>> {
    let mut input = BufReader::with_capacity(64 << 10, open(path)?);
    ensure!(
        input.get_ref().metadata()?.len() <= MAX_BYTES,
        "动图文件超过 512 MiB"
    );
    let format = image::guess_format(input.fill_buf()?).ok();
    let (frames, orientation) = match format {
        Some(ImageFormat::Gif) => {
            let mut gif = GifDecoder::new(input)?;
            if !can_animate(gif.dimensions()) {
                return Ok(None);
            }
            gif.set_limits(limits())?;
            (
                gif.into_frames(),
                image::metadata::Orientation::NoTransforms,
            )
        }
        Some(ImageFormat::WebP) => {
            let mut webp = WebPDecoder::new(input)?;
            if !webp.has_animation() || !can_animate(webp.dimensions()) {
                return Ok(None);
            }
            webp.set_limits(limits())?;
            let orientation = webp.orientation()?;
            (webp.into_frames(), orientation)
        }
        Some(ImageFormat::Png) => {
            let mut png = PngDecoder::with_limits(input, limits())?;
            if !png.is_apng()? || !can_animate(png.dimensions()) {
                return Ok(None);
            }
            let orientation = png.orientation()?;
            (png.apng()?.into_frames(), orientation)
        }
        _ => return Ok(None),
    };
    Ok(Some(AnimationFrames {
        frames,
        orientation,
    }))
}
