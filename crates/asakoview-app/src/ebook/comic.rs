//! 无需重排的整本 JPEG 画册：每页只查 JPEG 头，DCT 数据原样流进 PDF。
//! 没有逐页解码、裁白边、降采样或二次压缩；内存只持有当前一张的压缩数据。
use anyhow::{Context, Result, bail, ensure};
use image::{ImageDecoder, ImageReader, RgbaImage, metadata::Orientation};
use std::{
    fs::File,
    io::{BufWriter, Cursor, Read, Seek, Write},
    path::Path,
};
use zip::ZipArchive;
use zune_core::{bytestream::ZCursor, colorspace::ColorSpace};
use zune_jpeg::JpegDecoder;

struct Album {
    zip: ZipArchive<File>,
    pages: Vec<(usize, String)>,
}
impl Album {
    fn open(path: &Path) -> Result<Self> {
        let zip = ZipArchive::new(File::open(path)?)?;
        let mut pages = Vec::new();
        for (i, name) in zip.file_names().enumerate() {
            let name = name?.to_lowercase();
            let leaf = name.rsplit('/').next().unwrap_or_default();
            // 只有明确的附属信息才可以跳过；其他未知条目让排版器判断，
            // 不能因为部分页恰好是 JPEG，就产生一本静默缺页的副本。
            if leaf.starts_with("._")
                || name.starts_with("__macosx/")
                || matches!(leaf, "" | "thumbs.db" | "comicinfo.xml")
            {
                continue;
            }
            pages.push((i, name));
        }
        ensure!(!pages.is_empty(), "没有图页");
        pages.sort_by(|a, b| crate::picture::natural_cmp(&a.1, &b.1));
        Ok(Self { zip, pages })
    }

    fn read(&mut self, page: usize, limit: u64) -> Result<Vec<u8>> {
        let entry = self.zip.by_index(self.pages[page].0)?;
        let size = entry.size();
        ensure!(size <= limit);
        let mut bytes = Vec::with_capacity(size as usize);
        entry.take(limit + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 == size);
        Ok(bytes)
    }
}

/// 复杂/混合画册交给 Calibre 时也先画首图。这里用独立的小图预算；试读不与
/// 正式首屏争大块内存，不具备预算的图片留给完整排版。
pub(super) fn cover(path: &Path) -> Result<RgbaImage> {
    let mut album = Album::open(path)?;
    let page = album
        .pages
        .iter()
        .position(|(_, name)| {
            matches!(
                Path::new(name).extension().and_then(|e| e.to_str()),
                Some("jpg" | "jpeg" | "png" | "bmp" | "gif" | "webp")
            )
        })
        .context("没有可预览的图页")?;
    let bytes = album.read(page, 12 << 20)?;
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    ensure!(decoder.total_bytes() <= 48 << 20);
    let orientation = decoder.orientation()?;
    let mut img = image::DynamicImage::from_decoder(decoder)?;
    img.apply_orientation(orientation);
    if img.width().max(img.height()) > 1280 {
        img = img.thumbnail(1280, 1280);
    }
    let mut pixels = img.into_rgba8();
    for c in pixels.pixels_mut() {
        c.0.swap(0, 2);
    }
    Ok(pixels)
}

pub(super) fn direct(source: &Path, target: &Path) -> Result<()> {
    let mut album = Album::open(source)?;
    ensure!(
        album
            .pages
            .iter()
            .all(|(_, name)| name.ends_with(".jpg") || name.ends_with(".jpeg"))
    );
    let count = album.pages.len();
    let mut pdf = BufWriter::new(File::create(target)?);
    pdf.write_all(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n")?;
    // 固定对象布局：1 是目录，2 是页树，每页紧接着三个对象（页、绘制指令、图）。
    // 只写受控数值与静态 PDF 指令，归档内文件名不进入文档语法。
    let mut offsets = vec![pdf.stream_position()?];
    writeln!(pdf, "1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj")?;
    offsets.push(pdf.stream_position()?);
    write!(pdf, "2 0 obj << /Type /Pages /Count {count} /Kids [")?;
    for i in 0..count {
        write!(pdf, "{} 0 R ", 3 + i * 3)?;
    }
    writeln!(pdf, "] >> endobj")?;
    for i in 0..count {
        let data = album.read(i, 64 << 20)?;
        ensure!(data.ends_with(&[255, 217]));
        let mut jpeg = JpegDecoder::new(ZCursor::new(data.as_slice()));
        jpeg.decode_headers()
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        let (w, h) = jpeg.dimensions().context("图页尺寸缺失")?;
        let color = match jpeg.input_colorspace() {
            Some(ColorSpace::YCbCr) => "DeviceRGB",
            Some(ColorSpace::Luma) => "DeviceGray",
            _ => bail!("特殊色彩空间交给排版器"),
        };
        let orientation = jpeg
            .exif()
            .and_then(|bytes| Orientation::from_exif_chunk(bytes));
        ensure!(matches!(
            orientation,
            None | Some(Orientation::NoTransforms)
        ));
        // 纸张仍用旧版 A5 的 420 × 595 pt，原长宽比居中，不把翻页变成尺寸跳变。
        let scale = (420.0 / w as f64).min(595.0 / h as f64);
        let (width, height) = (w as f64 * scale, h as f64 * scale);
        let (x, y) = ((420.0 - width) / 2.0, (595.0 - height) / 2.0);
        let draw = format!("q {width:.4} 0 0 {height:.4} {x:.4} {y:.4} cm /Im Do Q");
        let page = 3 + i * 3;
        let (cmd, img) = (page + 1, page + 2);
        offsets.push(pdf.stream_position()?);
        writeln!(
            pdf,
            "{page} 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 420 595] \
            /Resources << /XObject << /Im {img} 0 R >> >> /Contents {cmd} 0 R >> endobj"
        )?;
        offsets.push(pdf.stream_position()?);
        writeln!(
            pdf,
            "{cmd} 0 obj << /Length {} >>\nstream\n{draw}\nendstream\nendobj",
            draw.len()
        )?;
        offsets.push(pdf.stream_position()?);
        writeln!(
            pdf,
            "{img} 0 obj << /Type /XObject /Subtype /Image /Width {w} /Height {h} \
            /ColorSpace /{color} /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream",
            data.len()
        )?;
        pdf.write_all(&data)?;
        writeln!(pdf, "\nendstream\nendobj")?;
    }
    let xref = pdf.stream_position()?;
    ensure!(xref < 10_000_000_000);
    let size = offsets.len() + 1;
    writeln!(pdf, "xref\n0 {size}\n0000000000 65535 f ")?;
    for pos in offsets {
        writeln!(pdf, "{pos:010} 00000 n ")?;
    }
    writeln!(
        pdf,
        "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
    )?;
    pdf.flush()?;
    Ok(())
}
