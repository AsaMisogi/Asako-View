//! Base 和高清块必须走同一个坐标系，否则从预览切换到高清时文字会跳动。
use anyhow::{Context, Result, ensure};
use asakoview_core::{
    PageMetrics, Raster,
    tile::{Layer, Region},
    viewport::Rotation,
};
use pdfium_render::prelude::*;

pub(crate) fn render(page: &PdfPage<'_>, rotation: Rotation, layer: Layer) -> Result<Raster> {
    let size = rotation.size(PageMetrics {
        width: f64::from(page.width().value),
        height: f64::from(page.height().value),
    });
    let region = layer.region(size).context("渲染区域在页面外或大小为零")?;
    // 负原点可能改变 PDFium 对跨缝字形的栅格取整（回归样张的第 512~517 列）。
    // 向左、上各借一小段上下文，再原地收紧行距，不开第二张大图。
    // 最坏临时缓冲 528² × 4 B，交付与缓存仍是 512² × 4 B。
    const BLEED: u32 = 16;
    let left = region.x.min(BLEED);
    let top = region.y.min(BLEED);
    let mut output = paint(
        page,
        rotation,
        Region {
            x: region.x - left,
            y: region.y - top,
            width: region.width + left,
            height: region.height + top,
            ..region
        },
    )?;
    if left != 0 || top != 0 {
        let stride = region.width as usize * 4;
        for row in 0..region.height {
            let start = (((row + top) * output.width + left) * 4) as usize;
            output
                .bgra
                .copy_within(start..start + stride, row as usize * stride);
        }
        output.bgra.truncate(stride * region.height as usize);
        output.bgra.shrink_to_fit();
        output.width = region.width;
        output.height = region.height;
    }
    Ok(output)
}

fn paint(page: &PdfPage<'_>, rotation: Rotation, region: Region) -> Result<Raster> {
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
    // 使用固定输出尺寸。set_target_size 会自动再缩放一次；仅 clip 也不会限制分配大小。
    // 0.9.8 的默认值会交换红蓝，必须显式关闭。白底一次性初始化，避免二次清屏。
    let (bw, bh) = (width as Pixels, height as Pixels);
    let config = PdfRenderConfig::new()
        .set_fixed_size(bw, bh)
        .set_format(PdfBitmapFormat::BGRA)
        .set_reverse_byte_order(false)
        .clear_before_rendering(false)
        .render_form_data(false)
        .render_annotations(true)
        .clip(0, 0, bw, bh)
        .reset_matrix(matrix)?;
    let mut bgra = vec![255; (width * height * 4) as usize];
    {
        // 直接借用最终缓冲；先释放位图句柄再把 Vec 移交 GPUI。无 as_image 或通道复制。
        let mut bitmap = PdfBitmap::from_bytes(bw, bh, PdfBitmapFormat::BGRA, &mut bgra)?;
        page.render_into_bitmap_with_config(&mut bitmap, &config)?;
    }
    Ok(Raster {
        width,
        height,
        bgra,
    })
}
