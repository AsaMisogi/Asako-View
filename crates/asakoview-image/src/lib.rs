//! 图片浏览和编辑共用的离线解码入口。这里不依赖窗口、GPU 或用户配置，
//! 也不启动常驻任务；调度、缓存、切图和动画时钟由调用方掌握。
pub mod edit;
mod embedded;
pub use embedded::{
    FastPreview, PreviewQuality, decode_fast_preview, decode_mid_preview, embedded_preview,
    scaled_jpeg_preview,
};
mod extra;
mod svg;
pub use svg::{
    RenderedImage, SvgDocument, SvgResolver, render_svg_bytes, render_svg_bytes_with_resolver,
};
mod large;
pub use large::{Pyramid, source_region};
mod mip;
pub use mip::shrink_area;
mod orient;
mod psd;
mod timeline;
pub use timeline::{Timeline, timeline, timeline_from_reader};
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

impl Level {
    /// 编辑、合成复制应判断 HardTiled，而不是仅凭 pyramid.is_some() 禁用。
    /// SoftTiled 的概览仍不是原件，进入编辑时需按版本戳复核并重新 decode。
    pub fn display_plan(&self) -> DisplayPlan {
        self.pyramid
            .as_ref()
            .map_or(DisplayPlan::Full, |p| p.display_plan())
    }
}

/// 显示所用的存储方式，不改变源文件的格式、动画或覆盖写入限制。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DisplayPlan {
    #[default]
    Full,
    /// 普通整图可解码，本次仅为了降低常驻和转换峰值而按块浏览。
    SoftTiled,
    /// 原图尺寸、位深或压缩输入超出原有整图解码上限。
    HardTiled,
}

/// 本任务的字节额度。双页由调度端分摊，不能把整窗额度重复传给每一页。
/// 与 DisplayOptions 分开，兼容旧调用者完整列举其字段的结构体字面量。
#[derive(Clone, Copy, Debug)]
pub struct DisplayBudget {
    /// 连续整图工作集的分流提示，None 沿用旧策略。不是进程内存硬上限：
    /// 专用解码器内部工作区、仅支持连续输出的格式及 GPU 纹理仍需单独计费。
    pub working_bytes: Option<usize>,
    /// 金字塔中压缩块的驻留上限，0 表示全部使用匿名临时文件，不含概览与索引。
    pub pyramid_bytes: usize,
}

impl Default for DisplayBudget {
    fn default() -> Self {
        Self {
            working_bytes: None,
            pyramid_bytes: 128 << 20,
        }
    }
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
    budget: DisplayBudget,
    plan: DisplayPlan,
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
    /// 读完尺寸后、申请原图前决定路径。native 是需要另行转换为 RGBA8 的样本字节数。
    /// 解码、转向、建 mip 分阶段发生，取各阶段峰值而不是把不共存的缓冲相加。
    /// PSD 只读合成图，跳过的图层不传入 encoded；不能因文件大就禁止合成复制。
    fn use_tiles(
        &mut self,
        (w, h): (u32, u32),
        encoded: u64,
        native: Option<u64>,
        orientation: image::metadata::Orientation,
    ) -> Result<bool> {
        let area = u64::from(w) * u64::from(h);
        if area > MAX_BYTES / 4
            || w.max(h) > MAX_EDGE
            || encoded > MAX_BYTES
            || native.is_some_and(|n| n > MAX_BYTES)
        {
            self.plan = DisplayPlan::HardTiled;
        } else if self.plan == DisplayPlan::Full
            && let Some(limit) = self.budget.working_bytes
        {
            let rgba = area * 4;
            let decode = native.unwrap_or(rgba) + encoded;
            let convert = native.unwrap_or(0) + rgba;
            let rotate = if orientation.to_exif() >= 5 {
                rgba * 2
            } else {
                rgba
            };
            let peak = mip::chain_bytes(w, h).max(decode).max(convert).max(rotate);
            if peak > limit as u64 {
                self.plan = DisplayPlan::SoftTiled;
            }
        }
        // 分块需要重开 WIC、映射或建临时文件，预读遇此路径必须在这些操作之前退出。
        let tiled = self.plan != DisplayPlan::Full;
        if tiled {
            self.require_tiles()?;
        }
        Ok(tiled)
    }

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
        return psd::composite(input, display, active);
    }
    let encoded = input.get_ref().file.metadata()?.len();
    ensure!(
        display.is_some() || encoded <= MAX_BYTES,
        "图片文件超过 512 MiB"
    );
    let head = input.fill_buf()?;
    if svg_header(head) {
        return extra::vector(input, display, active);
    }
    #[cfg(windows)]
    // JPEG 解码器构造时会保留完整压缩流。输入本身已超本次预算就直接交给 WIC，
    // 其余格式不按文件字节数分流（例如 32 位 BMP、无压缩 TIFF 和 PNM）。
    if system_header(head)
        || (head.starts_with(&[0xff, 0xd8, 0xff])
            && (encoded > MAX_BYTES
                || display
                    .as_ref()
                    .and_then(|d| d.budget.working_bytes)
                    .is_some_and(|n| encoded > n as u64)))
    {
        return extra::system(path, active, display, encoded, None);
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let ext = ext.to_ascii_lowercase();
        if matches!(ext.as_str(), "svg" | "svgz") && image::guess_format(head).is_err() {
            return extra::vector(input, display, active);
        }
        #[cfg(windows)]
        // 相机 RAW 常以 TIFF 为容器；不能把有专用解码器的 RAW 降成内嵌缩略图。
        if asakoview_core::DocumentKind::SYSTEM_IMAGES.contains(&ext.as_str())
            && matches!(
                image::guess_format(head),
                Err(_) | Ok(ImageFormat::Tiff | ImageFormat::Avif)
            )
        {
            return extra::system(path, active, display, encoded, None);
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
    let orientation = decoder.orientation()?;
    let native = (decoder.color_type() != image::ColorType::Rgba8).then(|| decoder.total_bytes());
    if let Some(info) = display.as_deref_mut()
        && info.use_tiles((w, h), encoded, native, orientation)?
    {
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
            return extra::system(path, active, Some(info), encoded, Some(orientation));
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
    publish: impl FnMut(Level, Option<edit::SourceStamp>) -> bool,
) -> Result<()> {
    display_with_budget(
        path,
        active,
        options,
        DisplayBudget::default(),
        convert,
        publish,
    )
}

/// 与 display 的交付顺序及版本戳语义一致，另可按任务分配整图和压缩块额度。
/// 分块预读会在建树前正常结束，不交付图层。ICC 回调应复用同一 active 做分段早停。
pub fn display_with_budget(
    path: &Path,
    active: impl Fn() -> bool,
    options: DisplayOptions,
    budget: DisplayBudget,
    convert: impl FnOnce(&mut RgbaImage, Option<&[u8]>) -> Result<()>,
    mut publish: impl FnMut(Level, Option<edit::SourceStamp>) -> bool,
) -> Result<()> {
    if !active() {
        return Ok(());
    }
    let before = edit::SourceStamp::read(path).ok();
    let mut info = DisplaySource {
        budget,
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
    target: (u32, u32),
    orientation: image::metadata::Orientation,
}
impl Iterator for AnimationFrames {
    type Item = Result<(RgbaImage, Duration)>;
    fn next(&mut self) -> Option<Self::Item> {
        self.frames.next().map(|frame| {
            let frame = frame?;
            let delay = Duration::from(frame.delay()).max(Duration::from_millis(10));
            // 先由解码器按原画布合成（含 Previous/Background），再缩小、摆正。
            // 缩小后的输出不回灌游标，不累积帧，也不做全尺寸旋转副本。
            let mut pixels = frame.into_buffer();
            if pixels.dimensions() != self.target {
                pixels = shrink_area(&pixels, pixels.dimensions(), self.target, || true)
                    .context("动图帧尺寸不匹配")?;
            }
            Ok((
                orient::apply(DynamicImage::ImageRgba8(pixels), self.orientation),
                delay,
            ))
        })
    }
}

pub fn animation_frames(path: &Path) -> Result<Option<AnimationFrames>> {
    animation_file(path, None)
}

/// 在给定像素框内等比输出，不放大。即使原图超出单纹理限制也可缩小播放。
pub fn animation_frames_scaled(
    path: &Path,
    width: u32,
    height: u32,
) -> Result<Option<AnimationFrames>> {
    animation_file(path, Some((width, height)))
}

fn animation_file(path: &Path, bounds: Option<(u32, u32)>) -> Result<Option<AnimationFrames>> {
    let file = open(path)?;
    ensure!(file.metadata()?.len() <= MAX_BYTES, "动图文件超过 512 MiB");
    AnimationFrames::from_reader(BufReader::with_capacity(64 << 10, file), bounds)
}

impl AnimationFrames {
    /// 在播放线程创建并逐帧 next()。缓存字节可直接传 Cursor<Arc<[u8]>>，
    /// 不必落盘或先解码一整轮。bounds 为 None 时沿用原尺寸播放条件。
    pub fn from_reader(
        mut input: impl BufRead + Seek + 'static,
        bounds: Option<(u32, u32)>,
    ) -> Result<Option<Self>> {
        let format = image::guess_format(input.fill_buf()?).ok();
        let (frames, orientation, (w, h)) = match format {
            Some(ImageFormat::Gif) => {
                let mut gif = GifDecoder::new(input)?;
                let size = gif.dimensions();
                gif.set_limits(limits())?;
                (
                    gif.into_frames(),
                    image::metadata::Orientation::NoTransforms,
                    size,
                )
            }
            Some(ImageFormat::WebP) => {
                let mut webp = WebPDecoder::new(input)?;
                if !webp.has_animation() {
                    return Ok(None);
                }
                webp.set_limits(limits())?;
                let orientation = webp.orientation()?;
                let size = webp.dimensions();
                (webp.into_frames(), orientation, size)
            }
            Some(ImageFormat::Png) => {
                let mut png = PngDecoder::with_limits(input, limits())?;
                if !png.is_apng()? {
                    return Ok(None);
                }
                let orientation = png.orientation()?;
                let size = png.dimensions();
                (png.apng()?.into_frames(), orientation, size)
            }
            _ => return Ok(None),
        };
        let target = if let Some((mut tw, mut th)) = bounds {
            check_size(w, h)?;
            ensure!(tw > 0 && th > 0, "动图目标尺寸无效");
            if orientation.to_exif() >= 5 {
                std::mem::swap(&mut tw, &mut th);
            }
            let k = (tw as f64 / w as f64).min(th as f64 / h as f64).min(1.);
            let side = |n: u32| (n as f64 * k).round().max(1.) as u32;
            (side(w), side(h))
        } else {
            (w, h)
        };
        if !can_animate(target) {
            return Ok(None);
        }
        Ok(Some(Self {
            frames,
            orientation,
            target,
        }))
    }
}
