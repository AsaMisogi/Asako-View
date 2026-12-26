//! Base 和高清块必须走同一个坐标系，否则从预览切换到高清时文字会跳动。
use anyhow::{Context, Result, ensure};
use asakoview_core::{
    PageMetrics, Raster,
    tile::{Layer, Region},
    viewport::Rotation,
};
use pdfium_render::prelude::*;

pub(crate) fn render(
    page: &PdfPage<'_>,
    forms: bool,
    rotation: Rotation,
    layer: Layer,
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
    if left == 0 && top == 0 {
        let mut bgra = vec![255; (region.width * region.height * 4) as usize];
        paint_into(page, forms, rotation, region, &mut bgra)?;
        return Ok(Raster {
            width: region.width,
            height: region.height,
            bgra,
        });
    }
    let padded = Region {
        x: region.x - left,
        y: region.y - top,
        width: region.width + left,
        height: region.height + top,
        ..region
    };
    let needed = (padded.width * padded.height * 4) as usize;
    scratch.resize(needed, 255);
    scratch.fill(255);
    paint_into(page, forms, rotation, padded, scratch)?;
    let stride = region.width as usize * 4;
    let mut bgra = Vec::with_capacity(stride * region.height as usize);
    for row in 0..region.height {
        let start = (((row + top) * padded.width + left) * 4) as usize;
        bgra.extend_from_slice(&scratch[start..start + stride]);
    }
    Ok(Raster {
        width: region.width,
        height: region.height,
        bgra,
    })
}

fn paint_into(
    page: &PdfPage<'_>,
    forms: bool,
    rotation: Rotation,
    region: Region,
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
    let config = PdfRenderConfig::new()
        .set_format(PdfBitmapFormat::BGRA)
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
    // 直接借用目标缓冲；先释放位图句柄再移交 Vec。无 as_image 或通道复制。
    let mut bitmap = PdfBitmap::from_bytes(bw, bh, PdfBitmapFormat::BGRA, bgra)?;
    page.render_into_bitmap_with_config(&mut bitmap, &config)?;
    Ok(())
}
