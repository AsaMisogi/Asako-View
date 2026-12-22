//! 利用 tiny-skia 只光栅化笔迹包围盒内的覆盖率，保留其余区域原始 RGBA 数据。
use super::*;
use ab_glyph::{Font, FontArc, ScaleFont, point};
use anyhow::Context;
use image::Pixel;
use std::sync::OnceLock;
use tiny_skia::{FillRule, LineCap, LineJoin, Mask, PathBuilder, Stroke, Transform};

fn color(rgb: u32, alpha: u8) -> Rgba<u8> {
    let [_, r, g, b] = rgb.to_be_bytes();
    Rgba([r, g, b, alpha])
}

pub(super) fn border(img: &mut RgbaImage, rgb: u32, width: u32) {
    let h = img.height();
    let c = color(rgb, 255);
    for (y, row) in img.rows_mut().enumerate() {
        if (y as u32) < width || y as u32 >= h.saturating_sub(width) {
            for p in row {
                *p = c;
            }
        } else {
            let mut row = row;
            for p in row.by_ref().take(width as usize) {
                *p = c;
            }
            for p in row.rev().take(width as usize) {
                *p = c;
            }
        }
    }
}

pub(super) fn line(
    img: &mut RgbaImage,
    points: &[Pos],
    rgb: u32,
    width: f32,
    arrow: bool,
) -> Result<()> {
    let (w, h) = img.dimensions();
    let to_px = |&(x, y): &Pos| (x * w as f32, y * h as f32);
    let Some(first) = points.first().map(to_px) else {
        return Ok(());
    };
    let mut path = PathBuilder::new();
    path.move_to(first.0, first.1);
    let mut end = first;
    for (x, y) in points.iter().skip(1).map(to_px) {
        path.line_to(x, y);
        end = (x, y);
    }
    // 仅点击未拖动时，画一枚圆点。
    if points.len() == 1 || (points.len() == 2 && first == end) {
        path.line_to(end.0 + 0.01, end.1);
    }
    if arrow {
        let (dx, dy) = (end.0 - first.0, end.1 - first.1);
        let len = dx.hypot(dy);
        if len > 0. {
            let scale = (5. * width / len).min(0.45);
            for side in [-0.55, 0.55] {
                path.move_to(end.0, end.1);
                path.line_to(
                    end.0 - scale * (dx + side * dy),
                    end.1 - scale * (dy - side * dx),
                );
            }
        }
    }
    let style = Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    let shape = path
        .finish()
        .and_then(|p| p.stroke(&style, 1.))
        .context("笔迹无效")?;
    let b = shape.bounds();
    let x = b.left().floor() as u32;
    let y = b.top().floor() as u32;
    let right = (b.right().ceil() as u32).min(w);
    let bottom = (b.bottom().ceil() as u32).min(h);
    if x >= right || y >= bottom {
        return Ok(());
    }
    let mut mask = Mask::new(right - x, bottom - y).context("无法绘制笔迹")?;
    mask.fill_path(
        &shape,
        FillRule::Winding,
        true,
        Transform::from_translate(-(x as f32), -(y as f32)),
    );
    for (j, row) in mask.data().chunks_exact((right - x) as usize).enumerate() {
        for (i, &alpha) in row.iter().enumerate() {
            if alpha > 0 {
                img[(x + i as u32, y + j as u32)].blend(&color(rgb, alpha));
            }
        }
    }
    Ok(())
}

/// 使用本机字体而不捆绑字体文件。只有第一次落文字才读字体集合，批量导出复用。
fn font() -> Result<&'static FontArc> {
    static FONT: OnceLock<Option<FontArc>> = OnceLock::new();
    FONT.get_or_init(|| {
        let root = std::env::var_os("WINDIR")
            .map(std::path::PathBuf::from)?
            .join("Fonts");
        ["msyh.ttc", "simhei.ttf", "simsun.ttc", "arial.ttf"]
            .into_iter()
            .find_map(|name| FontArc::try_from_vec(std::fs::read(root.join(name)).ok()?).ok())
    })
    .as_ref()
    .context("未找到可用的系统字体")
}

pub(super) fn text(
    img: &mut RgbaImage,
    (x, y): Pos,
    value: &str,
    rgb: u32,
    height: f32,
) -> Result<()> {
    let font = font()?.as_scaled(height.min(4096.));
    let (w, h) = img.dimensions();
    let mut cursor = point(x * w as f32, y * h as f32 + font.ascent());
    for ch in value.chars() {
        if cursor.x >= w as f32 {
            break;
        }
        let mut glyph = font.scaled_glyph(ch);
        ensure!(glyph.id.0 != 0, "当前字体不包含字符「{ch}」");
        glyph.position = cursor;
        cursor.x += font.h_advance(glyph.id);
        if let Some(outline) = font.outline_glyph(glyph) {
            let min = outline.px_bounds().min;
            outline.draw(|i, j, v| {
                let x = min.x as i32 + i as i32;
                let y = min.y as i32 + j as i32;
                if (0..w as i32).contains(&x) && (0..h as i32).contains(&y) {
                    img[(x as u32, y as u32)].blend(&color(rgb, (255. * v).round() as u8));
                }
            });
        }
    }
    Ok(())
}
