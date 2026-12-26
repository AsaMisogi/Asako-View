//! 拖进度条时先借用制图软件已写好的 EXIF 缩略图。只接受 JPEG 内的 JPEG，
//! 不把任意格式的文件交给元数据探测器，也不在这里退回原图解码。
use super::{Level, orient};
use exif::{In, Reader, Tag};
use image::{
    ImageDecoder, ImageFormat, ImageReader, Limits, codecs::jpeg::JpegDecoder,
    metadata::Orientation,
};
use std::{
    fs::File,
    io::{Cursor, Read},
    path::Path,
};

/// 只用于拖动时的临时画面，不能当作编辑、复制、导出或最终显示的来源。
/// 不存在缩略图、文件头过长、格式不支持或读取失败都返回 None，留给普通加载通道。
pub fn embedded_preview(path: &Path) -> Option<Level> {
    // JPEG 解码器的构造器会把整个输入读入内存，必须先限流。一次读取足够覆盖
    // 常见 APP1 和后面的原图尺寸段；极长的 ICC/XMP 等元数据不值得一路追读。
    let mut head = vec![0; 64 << 10];
    let n = File::open(path).ok()?.read(&mut head).ok()?;
    preview(&head[..n])
}

/// 无内嵌预览时另行调度；需由调用方限流，因为渐进 JPEG 还需要解码系数缓冲。
/// 只用于拖动中的临时画面，不接管原图解码或修改图片。
pub fn scaled_jpeg_preview(path: &Path) -> Option<Level> {
    #[cfg(windows)]
    {
        super::extra::jpeg_thumbnail(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

fn preview(head: &[u8]) -> Option<Level> {
    if !head.starts_with(&[0xff, 0xd8, 0xff]) {
        return None;
    }
    let mut jpeg = JpegDecoder::new(Cursor::new(head)).ok()?;
    // 原图只读尺寸和 EXIF；不采信元数据中可能已过期的 PixelXDimension。
    let (mut width, mut height) = jpeg.dimensions();
    let raw = jpeg.exif_metadata().ok()??;
    let orientation = jpeg.orientation().ok()?;
    if orientation.to_exif() >= 5 {
        std::mem::swap(&mut width, &mut height);
    }
    let exif = Reader::new().read_raw(raw).ok()?;
    let field = |tag| exif.get_field(tag, In::THUMBNAIL)?.value.get_uint(0);
    // IFD1 的偏移相对 TIFF 头，绝不越过当前 APP1，也不在原图里盲搜 JPEG 魔数。
    let offset = field(Tag::JPEGInterchangeFormat)? as usize;
    let length = field(Tag::JPEGInterchangeFormatLength)? as usize;
    let bytes = exif.buf().get(offset..offset.checked_add(length)?)?;
    if !bytes.starts_with(&[0xff, 0xd8, 0xff]) || !bytes.ends_with(&[0xff, 0xd9]) {
        return None;
    }
    // 个别相机会单独将小图摆正并填写 IFD1.Orientation。没有独立方向时，
    // 和原图一样在解码后只变换一次。
    let direction = field(Tag::Orientation)
        .and_then(|v| Orientation::from_exif(u8::try_from(v).ok()?))
        .unwrap_or(orientation);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Jpeg);
    let mut limits = Limits::default();
    limits.max_image_width = Some(320);
    limits.max_image_height = Some(320);
    limits.max_alloc = Some(1 << 20);
    reader.limits(limits);
    let pixels = orient::apply(reader.decode().ok()?, direction);
    let (w, h) = pixels.dimensions();
    if w == 0 || h == 0 || width < w || height < h {
        return None;
    }
    Some(Level {
        width,
        height,
        pixels,
        scale: (width / w).min(height / h),
        pyramid: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageEncoder, Rgb, RgbImage, codecs::jpeg::JpegEncoder};

    // 只用合成图，主图全白，缩略图左黑右白。能据此区分“提取缩略图”和“缩小主图”。
    fn fixture(width: u32, offset: u32) -> Vec<u8> {
        let mut thumb = vec![];
        let image = RgbImage::from_fn(width, 8, |x, _| Rgb([if x < 8 { 0 } else { 255 }; 3]));
        JpegEncoder::new(&mut thumb).encode_image(&image).unwrap();
        let mut exif = vec![
            73, 73, 42, 0, 8, 0, 0, 0, // TIFF 小端，IFD0
            1, 0, 18, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, // 主图顺时针 90°
            26, 0, 0, 0, // IFD1
            2, 0, 1, 2, 4, 0, 1, 0, 0, 0, // JPEGInterchangeFormat
        ];
        exif.extend(offset.to_le_bytes());
        exif.extend([2, 2, 4, 0, 1, 0, 0, 0]);
        exif.extend((thumb.len() as u32).to_le_bytes());
        exif.extend([0; 4]);
        exif.extend(thumb);
        let mut main = vec![];
        let mut encoder = JpegEncoder::new(&mut main);
        encoder.set_exif_metadata(exif).unwrap();
        encoder
            .encode_image(&RgbImage::from_pixel(640, 32, Rgb([255; 3])))
            .unwrap();
        main
    }

    #[test]
    fn thumbnail_uses_original_dimensions_and_orientation() {
        let l = preview(&fixture(16, 56)).unwrap();
        assert_eq!((l.width, l.height), (32, 640));
        assert_eq!(l.pixels.dimensions(), (8, 16));
        assert!(l.pixels[(4, 0)][0] < 5);
        assert!(l.pixels[(4, 15)][0] > 250);
    }

    #[test]
    fn invalid_thumbnail_never_decodes_the_main_image() {
        assert!(preview(&fixture(321, 56)).is_none());
        assert!(preview(&fixture(16, u32::MAX)).is_none());
        assert!(preview(&fixture(16, 56)[..128]).is_none());
        assert!(preview(b"\x89PNG\r\n\x1a\n").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn native_scale_keeps_color_orientation_and_odd_dimensions() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("降档.jpg");
        let mut encoder = JpegEncoder::new(File::create(&path)?);
        encoder.set_exif_metadata(vec![
            73, 73, 42, 0, 8, 0, 0, 0, 1, 0, 18, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0,
        ])?;
        encoder.encode_image(&RgbImage::from_fn(257, 97, |x, _| {
            if x < 128 {
                Rgb([255, 0, 0])
            } else {
                Rgb([0, 0, 255])
            }
        }))?;
        drop(encoder);
        assert!(embedded_preview(&path).is_none());
        let level = scaled_jpeg_preview(&path).unwrap();
        assert_eq!((level.width, level.height), (97, 257));
        assert_eq!(level.pixels.dimensions(), (13, 33));
        assert!(level.pixels[(4, 3)][0] > 240);
        assert!(level.pixels[(4, 25)][2] > 240);
        let gray = image::GrayImage::from_pixel(88, 80, image::Luma([127]));
        JpegEncoder::new(File::create(&path)?).encode_image(&gray)?;
        let gray = scaled_jpeg_preview(&path).unwrap();
        assert_eq!(gray.pixels.dimensions(), (11, 10));
        let [r, g, b, a] = gray.pixels[(4, 3)].0;
        assert_eq!((g, b, a), (r, r, 255));
        File::options()
            .write(true)
            .open(&path)?
            .set_len((12 << 20) + 1)?;
        assert!(scaled_jpeg_preview(&path).is_none());
        Ok(())
    }

    /// 统计拖动快路的可用率和每张开销，便于区分「相册没内嵌预览」与「预览读取慢」。
    #[test]
    #[ignore = "需用 ASAKOVIEW_JPEG_FOLDER 指定本机 JPEG 相册，只读"]
    fn embedded_samples() -> anyhow::Result<()> {
        let mut samples = vec![];
        let mut hits = 0;
        for entry in std::fs::read_dir(std::env::var_os("ASAKOVIEW_JPEG_FOLDER").unwrap())? {
            let file = entry?.path();
            if ImageFormat::from_path(&file).ok() != Some(ImageFormat::Jpeg) {
                continue;
            }
            let start = std::time::Instant::now();
            let embedded = embedded_preview(&file).is_some();
            samples.push(start.elapsed());
            if embedded {
                hits += 1;
            } else {
                let start = std::time::Instant::now();
                let decoded = scaled_jpeg_preview(&file);
                eprintln!(
                    "原生降档 {:?}，{:?}",
                    decoded.map(|l| l.pixels.dimensions()),
                    start.elapsed()
                );
            }
        }
        assert!(!samples.is_empty());
        samples.sort_unstable();
        let n = samples.len();
        eprintln!(
            "内嵌 JPEG {hits}/{n}，P50 {:?} · P95 {:?}",
            samples[n / 2],
            samples[n * 95 / 100]
        );
        Ok(())
    }
}
