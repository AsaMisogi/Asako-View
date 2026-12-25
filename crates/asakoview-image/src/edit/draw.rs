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

/// 使用本机字体而不捆绑字体文件，按主字体与符号/生僻字回退链加载一次后复用。
fn fonts() -> Result<&'static [FontArc]> {
    static FONTS: OnceLock<Vec<FontArc>> = OnceLock::new();
    let list = FONTS.get_or_init(|| {
        let Some(root) =
            std::env::var_os("WINDIR").map(|d| std::path::PathBuf::from(d).join("Fonts"))
        else {
            return Vec::new();
        };
        [
            "msyh.ttc",
            "simhei.ttf",
            "simsun.ttc",
            "seguisym.ttf",
            "seguiemj.ttf",
            "arial.ttf",
        ]
        .into_iter()
        .filter_map(|name| FontArc::try_from_vec(std::fs::read(root.join(name)).ok()?).ok())
        .collect()
    });
    ensure!(!list.is_empty(), "未找到可用的系统字体");
    Ok(list)
}

pub(super) fn text(
    img: &mut RgbaImage,
    (x, y): Pos,
    value: &str,
    rgb: u32,
    height: f32,
) -> Result<()> {
    let list = fonts()?;
    let px = height.min(4096.);
    let primary = list[0].as_scaled(px);
    let line_height = (primary.ascent() - primary.descent() + primary.line_gap()).max(px);
    let (w, h) = img.dimensions();
    let start_x = x * w as f32;
    let mut cursor = point(start_x, y * h as f32 + primary.ascent());
    for ch in value.chars() {
        if ch == '\r' {
            continue;
        }
        if ch == '\n' {
            cursor.x = start_x;
            cursor.y += line_height;
            if cursor.y - primary.ascent() >= h as f32 {
                break;
            }
            continue;
        }
        if ch == '\t' {
            cursor.x += primary.h_advance(primary.glyph_id(' ')) * 4.;
            continue;
        }
        if cursor.x >= w as f32 {
            continue;
        }
        let chosen = list
            .iter()
            .map(|f| f.as_scaled(px))
            .find(|f| f.glyph_id(ch).0 != 0);
        let Some(font) = chosen else {
            anyhow::bail!("当前字体不包含字符「{ch}」");
        };
        let mut glyph = font.scaled_glyph(ch);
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
