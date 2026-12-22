//! 手机竖拍照片、画布旋转和导出复用同一套直角旋转。整张图片按列逐像素
//! 写入会跨行跳跃，分成窄条可在 CPU 缓存中复用相邻像素，并行写入互不重叠的行。
use image::{DynamicImage, GenericImageView, RgbaImage, metadata::Orientation};
use rayon::prelude::*;

pub(super) fn apply(mut image: DynamicImage, orientation: Orientation) -> RgbaImage {
    match orientation {
        Orientation::Rotate90 => rotate(image.into_rgba8(), 1),
        Orientation::Rotate180 => rotate(image.into_rgba8(), 2),
        Orientation::Rotate270 => rotate(image.into_rgba8(), 3),
        _ => {
            image.apply_orientation(orientation);
            image.into_rgba8()
        }
    }
}

/// 从原像素顺时针转 turns 个直角。没有插值，0° 和 180° 不申请新画布。
pub fn rotate(mut image: RgbaImage, turns: u8) -> RgbaImage {
    let (w, h) = image.dimensions();
    let clockwise = match turns % 4 {
        0 => return image,
        2 => {
            image.as_mut().as_chunks_mut::<4>().0[..w as usize * h as usize].reverse();
            return image;
        }
        n => n == 1,
    };
    let mut dst = image.buffer_with_dimensions(h, w);
    if w == 0 || h == 0 {
        return dst;
    }
    let (w, h) = (w as usize, h as usize);
    let src = &image.as_raw().as_chunks::<4>().0[..w * h];
    // 连续 16 个 RGBA 像素恰好一条 64 字节缓存行。每个任务读取原图的
    // 一束列，写成目标图的 16 行；尾束不足 16 行时按实际行数处理。
    const BAND: usize = 16;
    let transpose = |(band, out): (usize, &mut [[u8; 4]])| {
        let rows = out.len() / h;
        let x = if clockwise {
            band * BAND
        } else {
            w - band * BAND - rows
        };
        for (y, row) in src.chunks_exact(w).enumerate() {
            let column = if clockwise { h - 1 - y } else { y };
            for (i, &value) in row[x..x + rows].iter().enumerate() {
                let r = if clockwise { i } else { rows - 1 - i };
                out[r * h + column] = value;
            }
        }
    };
    let pixels = dst.as_mut().as_chunks_mut::<4>().0;
    if pixels.len() < 256 * 256 {
        pixels.chunks_mut(h * BAND).enumerate().for_each(transpose);
    } else {
        pixels
            .par_chunks_mut(h * BAND)
            .enumerate()
            .for_each(transpose);
    }
    dst
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, imageops};

    #[test]
    fn rotations_agree_with_reference_including_partial_bands() {
        for (w, h) in [(1, 1), (1, 23), (31, 1), (32, 12), (257, 269)] {
            let image = RgbaImage::from_fn(w, h, |x, y| Rgba([x as u8, y as u8, 6, (x + y) as u8]));
            assert_eq!(rotate(image.clone(), 1), imageops::rotate90(&image));
            assert_eq!(rotate(image.clone(), 2), imageops::rotate180(&image));
            assert_eq!(rotate(image.clone(), 3), imageops::rotate270(&image));
            assert_eq!(rotate(image.clone(), 4), image);
        }
    }
}
