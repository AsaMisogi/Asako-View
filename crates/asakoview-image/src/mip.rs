//! 固定二倍降采样。每级像素面积约为上一级的 1/4，全部预览层合计只增加
//! 约 1/3 原图大小；拿到最小层后反向交给画布，原图始终不参与二次放大。
use super::Level;
use image::{GenericImageView, RgbaImage};
use rayon::prelude::*;

pub(super) fn publish(
    pixels: RgbaImage,
    active: impl Fn() -> bool,
    mut send: impl FnMut(Level) -> bool,
) {
    let (width, height) = pixels.dimensions();
    let mut layers = vec![pixels];
    let mut scale = 1;
    // 快览即便是正方形也在 21 MiB 内。小图直接走原图，不建多余的层和线程。
    while width.max(height).div_ceil(scale) > 2300 {
        if !active() {
            return;
        }
        layers.push(half(layers.last().unwrap()));
        scale *= 2;
    }
    for pixels in layers.into_iter().rev() {
        if !active()
            || !send(Level {
                width,
                height,
                scale,
                pyramid: None,
                pixels,
            })
        {
            break;
        }
        scale /= 2;
    }
}

/// 仅需最小预览层时原地逐级降采样并立即释放上一级大缓冲，避免编辑预览、缩略图、
/// 成片核对和反向预读在内存中同时保留 1.33× 原图体积。
pub(super) fn into_preview(mut pixels: RgbaImage, active: impl Fn() -> bool) -> Option<Level> {
    let (width, height) = pixels.dimensions();
    let mut scale = 1;
    while width.max(height).div_ceil(scale) > 2300 {
        if !active() {
            return None;
        }
        pixels = half(&pixels);
        scale *= 2;
    }
    active().then_some(Level {
        width,
        height,
        scale,
        pyramid: None,
        pixels,
    })
}

pub(super) fn half(src: &RgbaImage) -> RgbaImage {
    let (w, h) = src.dimensions();
    let mut dst = src.buffer_with_dimensions(w.div_ceil(2), h.div_ceil(2));
    half_into(src, &mut dst);
    dst
}

/// 大图的相邻条带共用同一批缓冲。每次覆盖所有输出像素，包括全透明区域。
pub(super) fn half_into(src: &RgbaImage, dst: &mut RgbaImage) {
    let (w, h) = src.dimensions();
    debug_assert_eq!(dst.dimensions(), (w.div_ceil(2), h.div_ceil(2)));
    let stride = w as usize * 4;
    let row_size = dst.width() as usize * 4;
    let bytes = src.as_raw();
    dst.par_chunks_mut(row_size)
        .enumerate()
        .for_each(|(y, out)| {
            let first = y * 2 * stride;
            let second = (first + stride).min(bytes.len() - stride);
            let a = &bytes[first..first + stride];
            let b = &bytes[second..second + stride];
            for ((top, bottom), pixel) in
                a.chunks(8).zip(b.chunks(8)).zip(out.as_chunks_mut::<4>().0)
            {
                // 末尾只有一个像素时重复边界，既不截掉奇数边，也不混入透明黑。
                let right = top.len() - 4;
                let quad = [top, &top[right..], bottom, &bottom[right..]];
                let alpha = quad.map(|p| u32::from(p[3]));
                let sum: u32 = alpha.iter().sum();
                pixel[3] = ((sum + 2) / 4) as u8;
                // 全透明块必须清掉前一条带的颜色，不透明块可用移位。边界部分必须先
                // 按 alpha 加权，否则透明像素中的隐藏底色会污染线稿、表情边缘。
                if sum == 0 {
                    *pixel = [0; 4];
                    continue;
                }
                for c in 0..3 {
                    let [p, q, r, s] = quad.map(|p| u32::from(p[c]));
                    pixel[c] = if sum == 4 * 255 {
                        ((p + q + r + s + 2) >> 2) as u8
                    } else {
                        let weighted = p * alpha[0] + q * alpha[1] + r * alpha[2] + s * alpha[3];
                        ((weighted + sum / 2) / sum) as u8
                    };
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn translucent_boundaries_and_unpaired_edges() {
        let mut image = RgbaImage::from_pixel(3, 3, Rgba([255, 255, 255, 0]));
        image.put_pixel(0, 0, Rgba([5, 100, 80, 255]));
        image.put_pixel(2, 2, Rgba([45, 55, 65, 255]));
        let small = half(&image);
        assert_eq!(small.dimensions(), (2, 2));
        assert_eq!(small[(0, 0)].0, [5, 100, 80, 64]);
        assert_eq!(small[(1, 0)].0, [0; 4]);
        assert_eq!(small[(1, 1)], image[(2, 2)]);
    }

    #[test]
    fn preview_first_unchanged_original_last_and_early_exit() {
        let image = RgbaImage::from_fn(11555, 1, |x, _| Rgba([x as u8, 0, 255, 255]));
        let mut scales = Vec::new();
        publish(
            image.clone(),
            || true,
            |level| {
                assert_eq!((level.width, level.height), image.dimensions());
                assert_eq!(level.pixels.width(), 11555_u32.div_ceil(level.scale));
                scales.push(level.scale);
                if level.scale == 1 {
                    assert_eq!(image, level.pixels);
                }
                true
            },
        );
        assert_eq!(scales, [8, 4, 2, 1]);
        let mut count = 0;
        publish(
            image,
            || true,
            |_| {
                count += 1;
                false
            },
        );
        assert_eq!(count, 1);
    }
}
