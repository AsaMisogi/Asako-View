//! 大图浏览：解码一次，按原始行顺序建立可随机读取的无损像素块。
//! 不依赖编解码器支持随机定位；滚轮和拖动都不再从文件头重解 JPEG / PNG。
//! 只有当前条带及整图概览必须是连续位图。原尺寸与中间层的块超过驻留预算后
//! 溢写到匿名临时文件，随最后一个读者释放；不在用户的图片目录建立缓存。
use super::{DisplaySource, mip, orient};
use anyhow::{Context, Result, ensure};
use image::{DynamicImage, RgbaImage, metadata::Orientation};
use rayon::prelude::*;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    sync::{Arc, Mutex},
};

const BLOCK: u32 = 256;
const MEMORY: usize = 128 << 20;
const OVERVIEW: u64 = 20_000_000;

enum Chunk {
    Ram(Box<[u8]>),
    Disk(u64, usize),
}

#[derive(Default)]
struct Store {
    file: Option<Mutex<File>>,
    used: usize,
    end: u64,
}

impl Store {
    fn insert(&mut self, bytes: Vec<u8>, budget: usize) -> Result<Chunk> {
        if self.used + bytes.len() <= budget {
            self.used += bytes.len();
            return Ok(Chunk::Ram(bytes.into_boxed_slice()));
        }
        if self.file.is_none() {
            self.file = Some(Mutex::new(
                tempfile::tempfile().context("无法创建大图临时缓存")?,
            ));
        }
        let file = self
            .file
            .as_mut()
            .unwrap()
            .get_mut()
            .unwrap_or_else(|e| e.into_inner());
        file.write_all(&bytes)
            .context("大图临时缓存写入失败，请检查剩余磁盘空间")?;
        let pos = self.end;
        self.end += bytes.len() as u64;
        Ok(Chunk::Disk(pos, bytes.len()))
    }
    fn read(&self, chunk: &Chunk, input: &mut Vec<u8>, output: &mut [u8]) -> Result<()> {
        let bytes = match chunk {
            Chunk::Ram(v) => &v[..],
            Chunk::Disk(offset, len) => {
                // 锁只保护文件游标，解压和色彩变换可并行。
                input.resize(*len, 0);
                let mut file = self
                    .file
                    .as_ref()
                    .unwrap()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                file.seek(SeekFrom::Start(*offset))?;
                file.read_exact(input)?;
                input.as_slice()
            }
        };
        ensure!(
            lz4_flex::block::decompress_into(bytes, output)? == output.len(),
            "大图缓存长度不符"
        );
        Ok(())
    }
}

/// WebP、QOI、TGA 等没有通用的 WIC 分段读取支持。内置解码器需要连续
/// 输出区，使用可失败的匿名映射，不同时分配原格式和 RGBA 两张完整画布。
/// 此上限只针对必须一次输出所有样本的编解码器，不限制分条带读取的格式。
pub(super) fn contiguous(
    decoder: impl image::ImageDecoder,
    display: &mut DisplaySource,
    orientation: Orientation,
    active: &dyn Fn() -> bool,
) -> Result<RgbaImage> {
    use image::{ColorType, ImageBuffer, Rgb, Rgba, buffer::ConvertBuffer};
    let (w, h) = decoder.dimensions();
    let kind = decoder.color_type();
    let len = decoder.total_bytes();
    ensure!(
        len > 0 && len <= 2u64 << 30,
        "此编码需要一次解码超过 2 GiB 的像素，暂不支持"
    );
    ensure!(active(), "已切换图片");
    let mut data =
        memmap2::MmapMut::map_anon(usize::try_from(len)?).context("无法分配连续解码区")?;
    decoder.read_image(&mut data).context("图片像素解码失败")?;
    let stride = w as usize * kind.bytes_per_pixel() as usize;
    Pyramid::build(display, (w, h), orientation, |top, strip| {
        ensure!(active(), "已切换图片");
        let h = strip.height();
        let rows = &data[top as usize * stride..][..h as usize * stride];
        // 解码器的 16 位和浮点样本已经是本机字节序；沿用普通图的颜色转换与舍入。
        macro_rules! rgba {
            ($ty:ty) => {{
                let samples = bytemuck::try_cast_slice(rows)
                    .ok()
                    .context("像素行未对齐")?;
                ImageBuffer::<$ty, _>::from_raw(w, h, samples)
                    .context("像素行长度不符")?
                    .convert()
            }};
        }
        let dst = strip.as_mut().as_chunks_mut::<4>().0;
        // 高频格式直接原地写入复用的 strip 缓冲，避免每条带重复分配最多 32 MiB 新画布。
        match kind {
            ColorType::Rgba8 => {
                strip.as_mut().copy_from_slice(rows);
                return Ok(());
            }
            ColorType::Rgb8 => {
                for (src, out) in rows.as_chunks::<3>().0.iter().zip(dst) {
                    *out = [src[0], src[1], src[2], 255];
                }
                return Ok(());
            }
            ColorType::L8 => {
                for (&g, out) in rows.iter().zip(dst) {
                    *out = [g, g, g, 255];
                }
                return Ok(());
            }
            ColorType::La8 => {
                for (src, out) in rows.as_chunks::<2>().0.iter().zip(dst) {
                    *out = [src[0], src[0], src[0], src[1]];
                }
                return Ok(());
            }
            ColorType::Rgba16 => {
                let s: &[u16] = bytemuck::try_cast_slice(rows)
                    .ok()
                    .context("像素行未对齐")?;
                for (src, out) in s.as_chunks::<4>().0.iter().zip(dst) {
                    *out = [
                        (src[0] >> 8) as u8,
                        (src[1] >> 8) as u8,
                        (src[2] >> 8) as u8,
                        (src[3] >> 8) as u8,
                    ];
                }
                return Ok(());
            }
            ColorType::Rgb16 => {
                let s: &[u16] = bytemuck::try_cast_slice(rows)
                    .ok()
                    .context("像素行未对齐")?;
                for (src, out) in s.as_chunks::<3>().0.iter().zip(dst) {
                    *out = [
                        (src[0] >> 8) as u8,
                        (src[1] >> 8) as u8,
                        (src[2] >> 8) as u8,
                        255,
                    ];
                }
                return Ok(());
            }
            ColorType::L16 => {
                let s: &[u16] = bytemuck::try_cast_slice(rows)
                    .ok()
                    .context("像素行未对齐")?;
                for (&g, out) in s.iter().zip(dst) {
                    let v = (g >> 8) as u8;
                    *out = [v, v, v, 255];
                }
                return Ok(());
            }
            ColorType::La16 => {
                let s: &[u16] = bytemuck::try_cast_slice(rows)
                    .ok()
                    .context("像素行未对齐")?;
                for (src, out) in s.as_chunks::<2>().0.iter().zip(dst) {
                    let v = (src[0] >> 8) as u8;
                    *out = [v, v, v, (src[1] >> 8) as u8];
                }
                return Ok(());
            }
            ColorType::Rgb32F => *strip = rgba!(Rgb<f32>),
            ColorType::Rgba32F => *strip = rgba!(Rgba<f32>),
            _ => anyhow::bail!("暂不支持此像素格式"),
        };
        Ok(())
    })
}

/// 块按行优先连续编号。层数和步长都是 2 的幂，末尾的奇数行列不丢弃。
pub struct Pyramid {
    width: u32,
    height: u32,
    band: u32,
    orientation: Orientation,
    levels: Vec<Vec<Chunk>>,
    store: Store,
}

type Region = (u32, u32, u32, u32);

/// 输入为已经摆正的矩形，输出为旋转/镜像前的源矩形。只变换整数边界，
/// 不靠浮点反推坐标；这样右下角的残块和 100% 显示也不会偏一行。
fn inverse((w, h): (u32, u32), (x, y, b, d): Region, orientation: Orientation) -> Region {
    use Orientation::*;
    match orientation {
        NoTransforms => (x, y, b, d),
        Rotate90 => (y, h - x - b, d, b),
        Rotate180 => (w - x - b, h - y - d, b, d),
        Rotate270 => (w - y - d, x, d, b),
        FlipHorizontal => (w - x - b, y, b, d),
        FlipVertical => (x, h - y - d, b, d),
        Rotate90FlipH => (y, x, d, b),
        Rotate270FlipH => (w - y - d, h - x - b, d, b),
    }
}

fn dimensions(w: u32, h: u32, o: Orientation) -> (u32, u32) {
    if matches!(
        o,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    ) {
        (h, w)
    } else {
        (w, h)
    }
}

/// 将屏幕方向的块（含采样外沿）映回该级原始坐标。内存概览与压缩块
/// 共用同一套边界检查和整数反变换，先检查再做无符号减法。
pub fn source_region(base: (u32, u32), area: Region, view: Orientation) -> Result<Region> {
    let size = dimensions(base.0, base.1, view);
    let (x, y, b, d) = area;
    ensure!(
        b > 0
            && d > 0
            && x < size.0
            && y < size.1
            && b <= size.0 - x
            && d <= size.1 - y
            && u64::from(b) * u64::from(d) <= super::MAX_BYTES / 4,
        "大图区域越界"
    );
    Ok(inverse(base, area, view))
}

impl Pyramid {
    /// 标签缓存只计入常驻的压缩块，不按整幅原图展开后的大小估算。
    pub fn resident_bytes(&self) -> usize {
        self.store.used
    }

    pub fn dimensions(&self) -> (u32, u32) {
        dimensions(self.width, self.height, self.orientation)
    }
    /// 从这一级起，使用已在内存中的概览及更小的整图；更细的每级都有无损块。
    pub fn overview_scale(&self) -> u32 {
        1 << self.levels.len()
    }

    /// 在解码线程内调用。每次读一条连续横带，向下归并到概览；条带高度
    /// 是最大降采样倍数的整数倍，最后一带之外没有独立舍入或重复边缘。
    /// read 必须覆盖整带：下一次调用得到的缓冲可能仍有上一条带的像素。
    pub(super) fn build(
        display: &mut DisplaySource,
        size: (u32, u32),
        orientation: Orientation,
        read: impl FnMut(u32, &mut RgbaImage) -> Result<()>,
    ) -> Result<RgbaImage> {
        // SVG、WIC 等专用解码器也走这道门，在分配概览或读取首条带前退出。
        display.require_tiles()?;
        let (w, h) = size;
        ensure!(
            w > 0 && h > 0 && w.max(h) <= 300_000,
            "大图尺寸无效：{w} × {h}"
        );
        let mut scale = 2u32;
        while u64::from(w.div_ceil(scale)) * u64::from(h.div_ceil(scale)) > OVERVIEW
            || w.max(h).div_ceil(scale) > 16384
        {
            scale *= 2;
        }
        Self::build_at(display, size, orientation, scale, MEMORY, read)
    }

    fn build_at(
        display: &mut DisplaySource,
        (w, h): (u32, u32),
        orientation: Orientation,
        scale: u32,
        memory: usize,
        mut read: impl FnMut(u32, &mut RgbaImage) -> Result<()>,
    ) -> Result<RgbaImage> {
        let mut band = BLOCK;
        while band > scale && u64::from(w) * u64::from(band) * 4 > 32 << 20 {
            band /= 2;
        }
        let mut data = Self {
            width: w,
            height: h,
            band,
            orientation,
            levels: (0..scale.ilog2()).map(|_| Vec::new()).collect(),
            store: Store::default(),
        };
        let mut overview = RgbaImage::new(w.div_ceil(scale), h.div_ceil(scale));
        let pitch = overview.width() as usize * 4;
        // 绝大多数条带尺寸一致，整张图只申请一组逐级减半的工作缓冲。
        // 最后一带单独缩短，不能用上一带的尾行填充奇数边。
        let mut work: Vec<RgbaImage> = Vec::new();
        for top in (0..h).step_by(band as usize) {
            let rows = band.min(h - top);
            if work.is_empty() || rows != band {
                work.clear();
                for level in 0..=data.levels.len() {
                    let step = 1 << level;
                    work.push(RgbaImage::new(w.div_ceil(step), rows.div_ceil(step)));
                }
            }
            read(top, &mut work[0])?;
            for (level, layer) in data.levels.iter_mut().enumerate() {
                let (larger, smaller) = work.split_at_mut(level + 1);
                let src = &larger[level];
                // 两个只读任务共享同一条带与既有的 Rayon 线程池，不复制像素。
                let (chunks, ()) = rayon::join(
                    || compress_strip(src),
                    || mip::half_into(src, &mut smaller[0]),
                );
                for bytes in chunks {
                    layer.push(data.store.insert(bytes, memory)?);
                }
            }
            let pos = (top / scale) as usize * pitch;
            let row = work[data.levels.len()].as_raw();
            overview.as_mut()[pos..pos + row.len()].copy_from_slice(row);
        }
        display.pyramid = Some(Arc::new(data));
        Ok(orient::apply(
            DynamicImage::ImageRgba8(overview),
            orientation,
        ))
    }

    /// 只解出与请求矩形相交的块，包括调用方需要的插值外沿。
    /// EXIF 先于用户的转向生效，反查时按相反顺序映射。没有额外缩放或编码损失。
    pub fn read_region(&self, scale: u32, area: Region, view: Orientation) -> Result<RgbaImage> {
        ensure!(
            scale.is_power_of_two() && scale < self.overview_scale(),
            "大图倍率无效"
        );
        let (w, h) = (self.width.div_ceil(scale), self.height.div_ceil(scale));
        let base = dimensions(w, h, self.orientation);
        let (x, y, b, d) = inverse((w, h), source_region(base, area, view)?, self.orientation);
        let chunks = &self.levels[scale.ilog2() as usize];
        let rows = self.band / scale;
        let mut out = RgbaImage::new(b, d);
        let mut input = Vec::new();
        let mut buf = vec![0; (BLOCK * rows * 4) as usize];
        for j in y / rows..(y + d).div_ceil(rows) {
            let top = j * rows;
            let height = rows.min(h - top);
            for i in x / BLOCK..(x + b).div_ceil(BLOCK) {
                let left = i * BLOCK;
                let width = BLOCK.min(w - left);
                let index = (j * w.div_ceil(BLOCK) + i) as usize;
                self.store.read(
                    &chunks[index],
                    &mut input,
                    &mut buf[..(width * height * 4) as usize],
                )?;
                let start = left.max(x);
                let n = ((left + width).min(x + b) - start) as usize * 4;
                for sy in top.max(y)..(top + height).min(y + d) {
                    let from = ((sy - top) * width + start - left) as usize * 4;
                    let to = ((sy - y) * b + start - x) as usize * 4;
                    out.as_mut()[to..to + n].copy_from_slice(&buf[from..from + n]);
                }
            }
        }
        let combined = orient::compose(self.orientation, view);
        Ok(orient::apply(DynamicImage::ImageRgba8(out), combined))
    }
}

fn compress_strip(strip: &RgbaImage) -> Vec<Vec<u8>> {
    let (w, h) = strip.dimensions();
    (0..w.div_ceil(BLOCK))
        .into_par_iter()
        .map_init(Vec::new, |raw, i| {
            let x = i * BLOCK;
            let span = BLOCK.min(w - x) as usize * 4;
            raw.clear();
            raw.reserve(span * h as usize);
            for row in strip.as_raw().chunks_exact(w as usize * 4) {
                raw.extend_from_slice(&row[x as usize * 4..][..span]);
            }
            lz4_flex::block::compress(raw)
        })
        .collect()
}

// 小样强制进入多层和落盘路径，逐像素与不切块的参考图比较。
// 覆盖奇数尺寸、末尾残块、跨条带、透明底色及两次正交变换的所有组合。
#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, imageops};
    #[test]
    fn compare_regions_with_whole_canvas() -> Result<()> {
        let original = RgbaImage::from_fn(537, 521, |x, y| {
            Rgba([x as u8, y as u8, (x * y) as u8, (x ^ y) as u8])
        });
        let half = mip::half(&original);
        let mut info = DisplaySource::default();
        let overview = Pyramid::build_at(
            &mut info,
            original.dimensions(),
            Orientation::NoTransforms,
            4,
            256 * 256 * 4,
            |top, strip| {
                let start = top as usize * original.width() as usize * 4;
                let len = strip.as_raw().len();
                strip
                    .as_mut()
                    .copy_from_slice(&original.as_raw()[start..start + len]);
                Ok(())
            },
        )?;
        assert_eq!(overview, mip::half(&half));
        let p = Arc::get_mut(info.pyramid.as_mut().unwrap()).unwrap();
        assert!(p.store.file.is_some() && p.store.used > 0);
        let directions = || (1..=8).map(|i| Orientation::from_exif(i).unwrap());
        for first in directions() {
            p.orientation = first;
            for (s, raw) in [(1, &original), (2, &half)] {
                let base = orient::apply(DynamicImage::ImageRgba8(raw.clone()), first);
                for second in directions() {
                    let expected = orient::apply(DynamicImage::ImageRgba8(base.clone()), second);
                    let (w, h) = expected.dimensions();
                    for (x, y, b, d) in [(240, 231, 19, 28), (w - 11, h - 39, 11, 39), (0, 0, 9, 5)]
                    {
                        let crop = p.read_region(s, (x, y, b, d), second)?;
                        assert_eq!(
                            crop,
                            imageops::crop_imm(&expected, x, y, b, d).to_image(),
                            "{s} {first:?} {second:?}"
                        );
                    }
                }
            }
        }
        for (scale, rect) in [
            (0, (0, 0, 1, 1)),
            (4, (0, 0, 1, 1)),
            (1, (520, 0, u32::MAX, 1)),
        ] {
            assert!(
                p.read_region(scale, rect, Orientation::NoTransforms)
                    .is_err()
            );
        }
        Ok(())
    }
}
