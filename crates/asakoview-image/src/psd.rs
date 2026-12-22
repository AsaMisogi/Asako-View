//! PSD 只读兼容合成图，不加载编辑器专用图层、路径和智能对象。
//! 最大样本的图层块超过 500 MB，直接 seek 到尾部像素，比解出每层后自行合成
//! 更快，也能保留 Photoshop 已经计算好的混合效果。
use super::{MAX_BYTES, check_size};
use anyhow::{Context, Result, bail, ensure};
use image::RgbaImage;
use rayon::prelude::*;
use std::io::{Read, Seek};

fn read<const N: usize>(input: &mut impl Read) -> Result<[u8; N]> {
    let mut raw = [0; N];
    input.read_exact(&mut raw)?;
    Ok(raw)
}

pub(super) fn composite(mut input: impl Read + Seek) -> Result<RgbaImage> {
    let header: [u8; 26] = read(&mut input)?;
    ensure!(
        &header[..6] == b"8BPS\x00\x01",
        "仅支持标准 PSD，不支持 PSB"
    );
    let channels = usize::from(u16::from_be_bytes([header[12], header[13]]));
    let h = u32::from_be_bytes(header[14..18].try_into().unwrap());
    let w = u32::from_be_bytes(header[18..22].try_into().unwrap());
    check_size(w, h)?;
    ensure!(&header[22..24] == b"\x00\x08", "PSD 仅支持每通道 8 位");
    let colors = match u16::from_be_bytes([header[24], header[25]]) {
        1 => 1,
        3 => 3,
        _ => bail!("PSD 仅支持 RGB 和灰度合成图"),
    };
    ensure!((colors..=56).contains(&channels), "PSD 通道数量无效");
    for _ in 0..2 {
        // 颜色模式数据、图像资源。
        let size = u32::from_be_bytes(read(&mut input)?);
        input.seek_relative(i64::from(size))?;
    }
    let layer_size = u32::from_be_bytes(read(&mut input)?);
    let mut alpha = false;
    if layer_size >= 6 {
        // 负的层数表示首个附加通道是全图透明度；正数时附加通道可能只是
        // 蒙版或专色，直接当 alpha 会使主体消失。其余层描述一律跳过。
        let length = u32::from_be_bytes(read(&mut input)?);
        let count = i16::from_be_bytes(read(&mut input)?);
        alpha = channels > colors && length >= 2 && count < 0;
        input.seek_relative(i64::from(layer_size - 6))?;
    } else {
        input.seek_relative(i64::from(layer_size))?;
    }
    let compression =
        u16::from_be_bytes(read(&mut input).context("PSD 缺少合成图，请开启最大兼容性后重新保存")?);
    ensure!(compression <= 1, "仅支持未压缩或 RLE 压缩的 PSD 合成图");
    let width = w as usize;
    let height = h as usize;
    let planes = colors + usize::from(alpha);
    // PSD 存储顺序为 R 的所有行 → G 的所有行 → B 的所有行 → 附加通道。
    // RLE 的行大小表包含全部通道；仅为可见通道建立前缀和，不读尾部蒙版。
    let mut offsets = Vec::with_capacity(planes * height + 1);
    offsets.push(0usize);
    if compression == 1 {
        for _ in 0..planes * height {
            let size = usize::from(u16::from_be_bytes(read(&mut input)?));
            let end = offsets
                .last()
                .unwrap()
                .checked_add(size)
                .context("PSD 行长度溢出")?;
            offsets.push(end);
        }
        input.seek_relative(((channels - planes) * height * 2) as i64)?;
    } else {
        offsets.extend((1..=planes * height).map(|n| n * width));
    }
    let len = *offsets.last().unwrap();
    ensure!(len as u64 <= MAX_BYTES, "PSD 合成数据超过 512 MiB");
    let mut data = vec![0; len];
    input
        .read_exact(&mut data)
        .context("PSD 合成图数据不完整")?;
    let mut out = RgbaImage::new(w, h);
    // 一行的通道在同一任务内展开，工作线程复用暂存区。避免分配整张图片大小
    // 的各色平面，也避免多个线程同时写同一条 RGBA 缓存行。
    out.par_chunks_mut(width * 4)
        .enumerate()
        .try_for_each_init(
            || vec![0u8; width * planes],
            |row, (y, rgba)| -> Result<()> {
                for (channel, buffer) in row.chunks_exact_mut(width).enumerate() {
                    let n = channel * height + y;
                    let src = &data[offsets[n]..offsets[n + 1]];
                    if compression == 0 {
                        buffer.copy_from_slice(src);
                    } else {
                        unpack(src, buffer)?;
                    }
                }
                for (x, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let mut rgb = if colors == 3 {
                        [row[x], row[width + x], row[2 * width + x]]
                    } else {
                        [row[x]; 3]
                    };
                    let a = if alpha { row[colors * width + x] } else { 255 };
                    // Photoshop 的兼容合成图半透明处已叠白底。还原直通色，
                    // 否则缩放、导出或放在暗色画布上时会出现一圈白边。
                    if a > 0 && a < 255 {
                        let opacity = u32::from(a);
                        rgb = rgb.map(|c| {
                            let premultiplied = u32::from(c.saturating_sub(255 - a));
                            ((premultiplied * 255 + opacity / 2) / opacity) as u8
                        });
                    }
                    pixel.copy_from_slice(&[rgb[0], rgb[1], rgb[2], a]);
                }
                Ok(())
            },
        )?;
    Ok(out)
}

/// PackBits 每行独立解码。严格检查源、目标两端长度，异常不能越过下一行，
/// 也不能让上一次复用的工作缓冲残留在输出中。
fn unpack(mut src: &[u8], mut dst: &mut [u8]) -> Result<()> {
    const INVALID: &str = "PSD 的 RLE 行数据损坏";
    while let Some((&tag, rest)) = src.split_first() {
        src = rest;
        match tag {
            0..=127 => {
                let count = usize::from(tag) + 1;
                let (bytes, next) = src.split_at_checked(count).context(INVALID)?;
                let (pixels, tail) = dst.split_at_mut_checked(count).context(INVALID)?;
                pixels.copy_from_slice(bytes);
                src = next;
                dst = tail;
            }
            128 => {} // PackBits 空操作。
            _ => {
                let count = 257 - usize::from(tag);
                let (&value, next) = src.split_first().context(INVALID)?;
                let (pixels, tail) = dst.split_at_mut_checked(count).context(INVALID)?;
                pixels.fill(value);
                src = next;
                dst = tail;
            }
        }
    }
    ensure!(dst.is_empty(), INVALID);
    Ok(())
}
