//! Base 和高清块必须走同一个坐标系，否则从预览切换到高清时文字会跳动。
use anyhow::{Context, Result, ensure};
use asakoview_core::{
    PageMetrics, Raster,
    tile::{Layer, Region},
    viewport::Rotation,
};
use pdfium_render::prelude::*;

/// 源图的像素尺寸和投影到页面后一个像素占用的最大边长（点）。
/// 位置不参与降档判断：同一页的图像缓存可被不同位置的瓦片复用。
pub(crate) struct ImageProjection {
    pub width: u32,
    pub height: u32,
    pub points_per_pixel: f64,
}

impl ImageProjection {
    fn divisor(&self, scale: f64) -> u32 {
        // 降档后两轴都必须至少覆盖整张图的设备投影，而不是只够覆盖当前可见小块。
        // 例如任一轴超过 1/2 原图，就不能再丢弃一半采样点。
        let pitch = self.points_per_pixel * scale;
        [8, 4, 2]
            .into_iter()
            .find(|&d| pitch * f64::from(d) <= 1.)
            .unwrap_or(1)
    }
}

/// PDFium 用真实设备位图的宽高（不是 clip）决定 JPEG 降档。只要一条边
/// 严格大于该边原始像素数的 1/(2d)，就不能同时满足下一档的两个条件。
fn detail_device(real: Region, images: &[ImageProjection]) -> (u32, u32) {
    let (w, h) = (real.width, real.height);
    let (mut guard_w, mut guard_h) = (w, h);
    for image in images {
        let d = image.divisor(real.scale);
        if d == 8 {
            // 已允许最深一档，不需要再防止降档。
            continue;
        }
        let min_w = image.width / (2 * d) + 1;
        let min_h = image.height / (2 * d) + 1;
        if w < min_w && h < min_h {
            // 拼接页要用同一条边同时保护所有有风险的图，不能只看面积最大的那张。
            guard_w = guard_w.max(min_w);
            guard_h = guard_h.max(min_h);
        }
    }
    // 残块不一定是正方形，比新增像素数而非单边长度。先用 u64 比较，
    // 严格限制工作线程的单块 BGRA 暂存为 8 MiB；异常尺寸沿用原来的小设备。
    let wide = u64::from(guard_w) * u64::from(h);
    let tall = u64::from(w) * u64::from(guard_h);
    if wide.min(tall) > 2 * 1024 * 1024 {
        (w, h)
    } else if wide <= tall {
        (guard_w, h)
    } else {
        (w, guard_h)
    }
}

pub(crate) fn render(
    page: &PdfPage<'_>,
    forms: bool,
    rotation: Rotation,
    layer: Layer,
    images: &[ImageProjection],
    scratch: &mut Vec<u8>,
) -> Result<Raster> {
    let size = rotation.size(PageMetrics {
        width: f64::from(page.width().value),
        height: f64::from(page.height().value),
    });
    let region = layer.region(size).context("渲染区域在页面外或大小为零")?;
    // 负原点可能改变 PDFium 对跨缝字形的栅格取整（回归样张的第 512~517 列）。
    // 向左、上各借一小段上下文，复用工作线程 scratch 缓冲渲染后再单次拷贝成精确输出，
    // 避免原先 shrink_to_fit() 对每个高清瓦片触发第二次 ~1 MiB 堆分配与全量搬移。
    const BLEED: u32 = 16;
    let left = region.x.min(BLEED);
    let top = region.y.min(BLEED);
    let padded = Region {
        x: region.x - left,
        y: region.y - top,
        width: region.width + left,
        height: region.height + top,
        ..region
    };
    let device = if !images.is_empty() && matches!(layer, Layer::Detail(_)) && !forms {
        detail_device(padded, images)
    } else {
        (padded.width, padded.height)
    };
    // 只有真实设备与输出完全一致才可直接移交；左上首块即使没有 BLEED 也可能扩边。
    if device == (region.width, region.height) {
        let mut bgra = vec![255; (region.width * region.height * 4) as usize];
        paint_into(page, forms, rotation, region, device, &mut bgra)?;
        return Ok(Raster {
            width: region.width,
            height: region.height,
            bgra,
        });
    }
    // 仅高清块到这里：原始含 BLEED 至多 528²，扩边后也已经过像素上限检查。
    // 精确预留避免 Vec 自动翻倍后让工作线程长期持有超出预算的缓冲。
    let needed = (device.0 * device.1 * 4) as usize;
    scratch.clear();
    scratch.try_reserve_exact(needed)?;
    scratch.resize(needed, 255);
    paint_into(page, forms, rotation, padded, device, scratch)?;
    // 右侧扩边不在 clip 内，却实实在在占据每一行的尾部，源步长必须用设备宽。
    let stride = region.width as usize * 4;
    let mut bgra = Vec::with_capacity(stride * region.height as usize);
    for row in 0..region.height {
        let start = (((row + top) * device.0 + left) * 4) as usize;
        bgra.extend_from_slice(&scratch[start..start + stride]);
    }
    Ok(Raster {
        width: region.width,
        height: region.height,
        bgra,
    })
}

/// 精预览与导出直接使用设备像素，不经过阅读底图长边分档。单缓冲上限 128 MiB。
pub(crate) fn region(page: &PdfPage<'_>, region: Region) -> Result<Raster> {
    let Region {
        width,
        height,
        scale,
        x,
        y,
    } = region;
    let w = f64::from(page.width().value) * scale;
    let h = f64::from(page.height().value) * scale;
    ensure!(
        scale.is_finite()
            && scale > 0.
            && w.max(h) < i32::MAX as f64
            && f64::from(x) < w
            && f64::from(y) < h
            && width > 0
            && height > 0
            && u64::from(width) * u64::from(height) <= 32 * 1024 * 1024,
        "光栅区域无效或过大，请降低 DPI"
    );
    let forms = page
        .annotations()
        .iter()
        .any(|a| a.as_form_field().is_some());
    let mut bgra = vec![255; (width * height * 4) as usize];
    paint_into(
        page,
        forms,
        Rotation::R0,
        region,
        (width, height),
        &mut bgra,
    )?;
    Ok(Raster {
        width,
        height,
        bgra,
    })
}
pub(crate) fn render_export_page(page: &PdfPage<'_>, dpi: u32) -> Result<Raster> {
    let scale = f64::from(dpi) / 72.;
    let pixels = |pt: f32| (f64::from(pt) * scale).round().max(1.) as u32;
    region(
        page,
        Region {
            scale,
            x: 0,
            y: 0,
            width: pixels(page.width().value),
            height: pixels(page.height().value),
        },
    )
}

fn paint_into(
    page: &PdfPage<'_>,
    forms: bool,
    rotation: Rotation,
    region: Region,
    device: (u32, u32),
    bgra: &mut [u8],
) -> Result<()> {
    let Region {
        scale,
        x,
        y,
        width,
        height,
    } = region;
    let (s, x, y) = (scale as f32, x as f32, y as f32);
    ensure!(s.is_finite() && s > 0., "无效的光栅倍率");
    // PDFium 先应用 CropBox、内置 /Rotate 和 Y 翻转，再应用此矩阵。
    // 所有瓦片使用相同的缩放和旋转，仅最后两项减去网格整数偏移，绝不逐块舍入页坐标。
    let w = page.width().value * s;
    let h = page.height().value * s;
    let matrix = match rotation {
        Rotation::R0 => PdfMatrix::new(s, 0., 0., s, -x, -y),
        Rotation::R90 => PdfMatrix::new(0., s, -s, 0., h - x, -y),
        Rotation::R180 => PdfMatrix::new(-s, 0., 0., -s, w - x, h - y),
        Rotation::R270 => PdfMatrix::new(0., -s, s, 0., -x, w - y),
    };
    let (bw, bh) = (width as Pixels, height as Pixels);
    // 整页与瓦片共用灰度字形覆盖率。图片还会缩放、旋转或在屏幕副本上做纸墨映射，
    // 不能把 LCD 的 RGB 子像素排列烘进 BGRA；图像和路径平滑沿用开启的默认值。
    let config = PdfRenderConfig::new()
        .set_format(PdfBitmapFormat::BGRA)
        .set_text_smoothing(true)
        .use_lcd_text_rendering(false)
        .set_reverse_byte_order(false)
        .clear_before_rendering(false)
        .render_annotations(true);
    // pdfium-render 0.9.8 的 clip 会关闭 FFLDraw，而打开表单又会忽略矩阵。
    // 表单页改用等价的整页设备坐标：页和控件共用一次取整、旋转及负原点，
    // 由实际位图边界裁掉外围（此处 x、y 已包括 BLEED）。不分配整页，不扁平化。
    let config = if forms {
        use PdfPageRenderRotation as R;
        let (w, h) = (w.round().max(1.) as Pixels, h.round().max(1.) as Pixels);
        let (w, h, r) = match rotation {
            Rotation::R0 => (w, h, R::None),
            Rotation::R90 => (h, w, R::Degrees90),
            Rotation::R180 => (w, h, R::Degrees180),
            Rotation::R270 => (h, w, R::Degrees270),
        };
        config
            .set_fixed_size(w, h)
            .rotate(r, false)
            .set_origin(-(region.x as Pixels), -(region.y as Pixels))
            .render_form_data(true)
    } else {
        config
            .set_fixed_size(bw, bh)
            .clip(0, 0, bw, bh)
            .reset_matrix(matrix)?
    };
    // 只有底层位图使用扩边尺寸；矩阵、负偏移、clip 仍严格对应含 BLEED 的渲染区。
    let mut bitmap = PdfBitmap::from_bytes(
        device.0 as Pixels,
        device.1 as Pixels,
        PdfBitmapFormat::BGRA,
        bgra,
    )?;
    page.render_into_bitmap_with_config(&mut bitmap, &config)?;
    Ok(())
}

#[test]
fn detail_device_obeys_projection_thresholds_and_bounds() {
    let image = |width, height| ImageProjection {
        width,
        height,
        points_per_pixel: 0.5,
    };
    let real = |width, height, scale| Region {
        width,
        height,
        scale,
        x: 0,
        y: 0,
    };
    let portrait = [image(2240, 3360)];
    // 两轴恰好 1/2 时可降一档，多一点就要原图；任一设备边已经够长则不扩。
    assert_eq!(detail_device(real(528, 528, 1.), &portrait), (561, 528));
    assert_eq!(detail_device(real(528, 528, 1.001), &portrait), (1121, 528));
    assert_eq!(detail_device(real(561, 528, 1.), &portrait), (561, 528));
    assert_eq!(detail_device(real(128, 128, 0.5), &portrait), (281, 128));
    assert_eq!(detail_device(real(128, 128, 0.25), &portrait), (128, 128));
    // 右侧窄残块扩高更省；横竖拼接不能只看第一张。极端长宽的组合不突破暂存上限。
    assert_eq!(detail_device(real(32, 528, 2.), &portrait), (32, 1681));
    let mixed = [image(2240, 3360), image(3000, 1600)];
    assert_eq!(detail_device(real(528, 528, 2.), &mixed), (1501, 528));
    let extreme = [image(10000, 1200), image(1200, 10000)];
    assert_eq!(detail_device(real(528, 528, 2.), &extreme), (528, 528));
}
