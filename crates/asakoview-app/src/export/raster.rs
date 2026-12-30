//! 图片与纯图 PDF 共用同一套物理像素坐标和分带预算。
use super::*;
use image::{
    codecs::{
        gif::{GifEncoder, Repeat},
        ico::{IcoEncoder, IcoFrame},
    },
    imageops,
};
const MAX: u64 = 48 * 1024 * 1024;
pub fn dimensions(w: f64, h: f64, scale: f64) -> Result<(u32, u32)> {
    let w = (w * scale).round().max(1.) as u32;
    let h = (h * scale).round().max(1.) as u32;
    ensure!(
        u64::from(w) * u64::from(h) <= MAX && w.max(h) <= 100000,
        tr("图片过大，请降低分辨率或逐页输出")
    );
    Ok((w, h))
}
/// 一带最多约 8 MiB；两侧各多画 16 行再裁掉，防止字体、滤镜在分界线上断开。
pub fn bands(
    f: &Fixed,
    i: usize,
    j: &Job,
    scale: f64,
    w: u32,
    h: u32,
    mut emit: impl FnMut(u32, RgbaImage) -> Result<()>,
) -> Result<()> {
    let rows = (2_097_152 / w).clamp(1, 512);
    for y in (0..h).step_by(rows as usize) {
        j.progress.check()?;
        let n = rows.min(h - y);
        let top = y.saturating_sub(16);
        let end = (y + n + 16).min(h);
        let img = f.band(
            i,
            j.o.marks,
            tile::Region {
                scale,
                x: 0,
                y: top,
                width: w,
                height: end - top,
            },
        )?;
        emit(y, imageops::crop_imm(&img, 0, y - top, w, n).to_image())?;
    }
    Ok(())
}
pub fn matte(img: &mut RgbaImage, bg: Rgba<u8>) {
    if bg[3] == 0 {
        return;
    }
    for px in img.pixels_mut() {
        let a = px[3] as u16;
        if a == 255 {
            continue;
        }
        for c in 0..3 {
            px[c] = ((px[c] as u16 * a + bg[c] as u16 * (255 - a) + 127) / 255) as u8;
        }
        px[3] = 255;
    }
}
pub fn encode(path: &Path, mut img: RgbaImage, o: &Options) -> Result<()> {
    use asakoview_image::edit::{self, Encoding, Format};
    matte(&mut img, o.bg());
    let mut file = File::create_new(path)?;
    match o.codec {
        Codec::Ico => {
            let mut entries = vec![];
            for (i, n) in ICONS.into_iter().enumerate() {
                if o.icons & (1 << i) == 0 {
                    continue;
                }
                let s = n as f64 / img.width().max(img.height()) as f64;
                let (w, h) = dimensions(img.width() as _, img.height() as _, s)?;
                let scaled = imageops::resize(&img, w, h, imageops::FilterType::Lanczos3);
                let mut icon = RgbaImage::from_pixel(n, n, o.bg());
                imageops::replace(&mut icon, &scaled, ((n - w) / 2) as _, ((n - h) / 2) as _);
                entries.push(IcoFrame::as_png(
                    &icon,
                    n,
                    n,
                    image::ExtendedColorType::Rgba8,
                )?);
            }
            ensure!(!entries.is_empty(), tr("请至少选择一个图标尺寸"));
            IcoEncoder::new(&mut file).encode_images(&entries)?;
        }
        Codec::Gif => {
            GifEncoder::new_with_speed(&mut file, 10).encode_frame(frame(img, o.delay))?
        }
        codec => {
            let format = match codec {
                Codec::Png => Format::Png,
                Codec::Jpeg => Format::Jpeg,
                Codec::Webp => Format::WebP,
                Codec::Tiff => Format::Tiff,
                Codec::Bmp => Format::Bmp,
                _ => unreachable!(),
            };
            let quality = (!(codec == Codec::Webp && o.lossless)).then_some(o.quality);
            edit::encode(img, Encoding { format, quality }, &mut file)?;
        }
    }
    file.sync_all()?;
    ensure!(image::image_dimensions(path)?.0 > 0, tr("图片回读失败"));
    Ok(())
}
fn frame(img: RgbaImage, delay: u32) -> image::Frame {
    image::Frame::from_parts(img, 0, 0, image::Delay::from_numer_denom_ms(delay, 1))
}
pub fn write(j: &Job, pages: &mut Pages, ids: &[usize]) -> Result<()> {
    let o = j.o;
    let n = ids.len();
    if o.layout == Layout::Files || n == 1 {
        if n > 1 {
            fs::create_dir(&j.folder)?
        }
        for (a, &i) in ids.iter().enumerate() {
            j.progress.page(a + 1, n)?;
            let path = if n == 1 {
                j.file.clone()
            } else {
                j.folder.join(format!("{:06}.{}", a + 1, o.ext()))
            };
            encode(&path, pages.image(i, j)?, o)?;
        }
        return Ok(());
    }
    // 未知帧尺寸先逐幅暂存，避免 N 页同时解码。画布分配前以 u64 累计边长。
    let mut sizes = vec![];
    let (mut width, mut height) = (0u64, 0u64);
    for (a, &i) in ids.iter().enumerate() {
        j.progress.page(a + 1, n)?;
        let img = pages.image(i, j)?;
        let (w, h) = img.dimensions();
        let gap = if a == 0 { 0 } else { o.gap as u64 };
        width = if o.layout == Layout::Horizontal {
            width + w as u64 + gap
        } else {
            width.max(w as _)
        };
        height = if o.layout == Layout::Vertical {
            height + h as u64 + gap
        } else {
            height.max(h as _)
        };
        let streaming = o.layout == Layout::Vertical && o.codec == Codec::Png;
        ensure!(
            if streaming {
                height <= u32::MAX as u64 && width.saturating_mul(height) <= 2_000_000_000
            } else {
                width.saturating_mul(height) <= MAX
            },
            tr("图片过大，请降低分辨率或逐页输出")
        );
        sizes.push((w, h, j.png(img, &format!("part-{a}"))?));
    }
    let (width, height) = (width as u32, height as u32);
    if o.layout == Layout::Vertical && o.codec == Codec::Png {
        return vertical(j, width, height, sizes);
    }
    let animation = o.layout == Layout::Animation;
    ensure!(
        !animation || o.codec == Codec::Gif && width.max(height) <= 65535,
        tr("图片过大，请降低分辨率或逐页输出")
    );
    let mut gif = if animation {
        let mut enc = GifEncoder::new_with_speed(BufWriter::new(File::create_new(&j.file)?), 10);
        if o.repeat {
            enc.set_repeat(Repeat::Infinite)?;
        }
        Some(enc)
    } else {
        None
    };
    let mut canvas = RgbaImage::from_pixel(width, height, o.bg());
    let mut offset = 0;
    for (w, h, path) in sizes {
        j.progress.check()?;
        let img = image::open(path)?.into_rgba8();
        let align = |d: u32| match o.align {
            0 => 0,
            1 => d / 2,
            _ => d,
        };
        let x = if o.layout == Layout::Horizontal {
            offset
        } else {
            align(width - w)
        };
        let y = if o.layout == Layout::Vertical {
            offset
        } else {
            align(height - h)
        };
        imageops::overlay(&mut canvas, &img, x as _, y as _);
        if let Some(enc) = &mut gif {
            enc.encode_frame(frame(canvas, o.delay))?;
            canvas = RgbaImage::from_pixel(width, height, o.bg());
        } else {
            offset += if o.layout == Layout::Horizontal { w } else { h };
            offset += o.gap;
        }
    }
    if animation {
        drop(gif);
        image::image_dimensions(&j.file)?;
    } else {
        encode(&j.file, canvas, o)?;
    }
    Ok(())
}

/// 长图总高度可能远超普通解码器的单边限制。PNG 逐行推送，只保留一个输入页与一行底色。
fn vertical(j: &Job, w: u32, h: u32, parts: Vec<(u32, u32, PathBuf)>) -> Result<()> {
    let mut file = BufWriter::new(File::create_new(&j.file)?);
    let mut encoder = png::Encoder::new(&mut file, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut png = encoder.write_header()?;
    let mut stream = png.stream_writer()?;
    let bg = j.o.bg();
    let fill = bg.0.repeat(w as usize);
    for (i, (width, _, path)) in parts.into_iter().enumerate() {
        j.progress.check()?;
        if i > 0 {
            for _ in 0..j.o.gap {
                stream.write_all(&fill)?;
            }
        }
        let mut img = image::open(path)?.into_rgba8();
        matte(&mut img, bg);
        let spare = (w - width) as usize;
        let left = match j.o.align {
            0 => 0,
            1 => spare / 2,
            _ => spare,
        };
        for row in img.chunks_exact(width as usize * 4) {
            j.progress.check()?;
            stream.write_all(&fill[..4 * left])?;
            stream.write_all(row)?;
            stream.write_all(&fill[..4 * (spare - left)])?;
        }
    }
    stream.finish()?;
    png.finish()?;
    file.flush()?;
    ensure!(
        image::image_dimensions(&j.file)? == (w, h),
        tr("图片回读失败")
    );
    Ok(())
}
