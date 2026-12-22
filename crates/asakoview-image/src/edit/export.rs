//! 导出永远写新文件。即使其他窗口在编码期间抢先占用目标名，也不能覆盖任何原件。
use super::*;
use anyhow::Context;
use image::{DynamicImage, ImageFormat, codecs::jpeg::JpegEncoder};
use std::{
    fs::{self, File},
    io::{BufWriter, ErrorKind, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Format {
    #[default]
    Png,
    Jpeg,
    WebP,
    Tiff,
    Bmp,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::WebP => "webp",
            Self::Tiff => "tif",
            Self::Bmp => "bmp",
        }
    }

    fn accepts(self, path: &Path) -> bool {
        let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
            return false;
        };
        ext.eq_ignore_ascii_case(self.extension())
            || self == Self::Jpeg && ext.eq_ignore_ascii_case("jpeg")
            || self == Self::Tiff && ext.eq_ignore_ascii_case("tiff")
    }
}

/// quality=None 对 WebP 表示无损；JPEG 必须有质量值。
#[derive(Clone, Copy, Debug)]
pub struct Encoding {
    pub format: Format,
    pub quality: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceStamp(u64, SystemTime);

impl SourceStamp {
    pub fn read(path: &Path) -> Result<Self> {
        let m = fs::metadata(path)?;
        Ok(Self(m.len(), m.modified()?))
    }
}

pub fn suggested_name(source: &Path, format: Format) -> String {
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    format!("{stem}-副本.{}", format.extension())
}

/// 批量调用传入目标目录，自动避开重名；单张调用传入用户选择的完整路径。
pub fn export(
    source: &Path,
    destination: &Path,
    batch: bool,
    expected: Option<SourceStamp>,
    ops: &[Op],
    encoding: Encoding,
) -> Result<PathBuf> {
    let format = encoding.format;
    let mut path = if batch {
        destination.join(suggested_name(source, format))
    } else {
        destination.to_owned()
    };
    if path.extension().is_none() {
        path.set_extension(format.extension());
    }
    ensure!(
        format.accepts(&path),
        "扩展名与格式不符，请使用 .{}",
        format.extension()
    );
    ensure!(batch || !path.try_exists()?, "同名文件已存在，请换个文件名");
    let initial = SourceStamp::read(source)?;
    ensure!(
        expected.is_none_or(|old| old == initial),
        "原件在编辑过程中发生变化，请重新打开"
    );
    let dir = path.parent().context("无效的输出目录")?;
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    let pixels = crate::decode(source)?;
    ensure!(
        initial == SourceStamp::read(source)?,
        "读取期间原件有变，请重新打开"
    );
    encode(render(pixels, ops)?, encoding, staged.as_file_mut())?;
    staged.as_file_mut().sync_all()?;

    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let mut target = path.clone();
    for n in 2.. {
        match staged.persist_noclobber(&target) {
            Ok(_) => return Ok(target),
            Err(e) if batch && e.error.kind() == ErrorKind::AlreadyExists => {
                staged = e.file;
                target = dir.join(format!("{stem} ({n}).{}", format.extension()));
            }
            Err(e) => return Err(e.error).context("未写入副本，请检查路径和文件名"),
        }
    }
    unreachable!()
}

fn encode(src: RgbaImage, encoding: Encoding, file: &mut File) -> Result<()> {
    let (w, h) = src.dimensions();
    let mut out = BufWriter::new(file);
    let quality = encoding.quality.map(|v| v.clamp(1, 100));
    match encoding.format {
        Format::WebP => {
            ensure!(
                w <= 16383 && h <= 16383,
                "WebP 单边最多 16383 像素，请裁剪或改用 PNG"
            );
            let mut config =
                webp::WebPConfig::new().map_err(|_| anyhow::anyhow!("WebP 编码器初始化失败"))?;
            config.lossless = i32::from(quality.is_none());
            config.quality = quality.unwrap_or(75).into();
            config.exact = 1; // 无损模式也保留全透明像素原有的 RGB。
            config.thread_level = 1;
            let bytes = webp::Encoder::from_rgba(&src, w, h)
                .encode_advanced(&config)
                .map_err(|e| anyhow::anyhow!("WebP 编码失败：{e:?}"))?;
            out.write_all(&bytes)?;
        }
        Format::Jpeg => {
            ensure!(
                w <= 65535 && h <= 65535,
                "JPEG 单边最多 65535 像素，请裁剪或改用 PNG"
            );
            // JPEG 没有透明通道，先与白底合成；原地收拢为 RGB，避免又分配一幅大图。
            let mut rgb = src.into_raw();
            for i in 0..rgb.len() / 4 {
                let alpha = u16::from(rgb[4 * i + 3]);
                for c in 0..3 {
                    rgb[3 * i + c] =
                        (255 - ((255 - u16::from(rgb[4 * i + c])) * alpha + 127) / 255) as u8;
                }
            }
            rgb.truncate(rgb.len() / 4 * 3);
            JpegEncoder::new_with_quality(&mut out, quality.context("请选择 JPEG 质量")?).encode(
                &rgb,
                w,
                h,
                image::ExtendedColorType::Rgb8,
            )?;
        }
        other => {
            let format = match other {
                Format::Png => ImageFormat::Png,
                Format::Tiff => ImageFormat::Tiff,
                Format::Bmp => ImageFormat::Bmp,
                _ => unreachable!(),
            };
            DynamicImage::ImageRgba8(src).write_to(&mut out, format)?;
        }
    }
    out.flush()?;
    Ok(())
}
