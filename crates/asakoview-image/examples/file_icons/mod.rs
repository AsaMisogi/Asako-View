//! 运行 cargo run --locked -p asakoview-image --example app_icon -- --files。
//! 分类图标是「双笺」里抽出的一页：同样的渐变、翻页和两枚发夹，另用色相与
//! 剪影区分文档。字母也用路径画，避免依赖本机字体或把字体打进阅读器。
use anyhow::Result;
use asakoview_image::SvgDocument;
use image::{
    ExtendedColorType, ImageEncoder,
    codecs::{
        ico::{IcoEncoder, IcoFrame},
        png::{CompressionType, FilterType, PngEncoder},
    },
};
use std::{fs, path::Path};

// 每个符号以 (16, 19) 为视觉中心。16–24 px 的列表图标另有简化轮廓。
const FILES: &[(&str, [&str; 3], &str)] = &[
    (
        "pdf",
        ["#ff9982", "#f13d52", "#ba174d"],
        r#"<path fill="none" stroke="white" stroke-width="1.95" stroke-linejoin="round" stroke-linecap="round"
            d="M7 23V15H9a2.25 2.25 0 0 1 0 4.5H7M14.5 15V23H15.75C20.5 23 20.5 15 15.75 15ZM22.5 23V15H25.7M22.5 19H25"/>"#,
    ),
    (
        "image",
        ["#54edb8", "#00b6b3", "#2364cd"],
        r#"<circle cx="10.5" cy="15.7" r="2.65"/>
        <path opacity=".7" d="M7 23L11 19Q12.25 17.75 13.5 19L19 24.5H8Q5.5 24.5 7 23Z"/>
        <path d="M10 24.5L18 15Q19.5 13.15 21 15.25L25.65 22.5Q26.95 24.5 24.25 24.5Z"/>"#,
    ),
    (
        "book",
        ["#e1a4ff", "#9057fa", "#4c43bf"],
        r#"<path d="M15.1 16Q12.5 13.5 8 13.25Q6.75 13.2 6.75 14.5V22Q6.75 23 7.8 23.1Q12.25 23.5 15.1 25Z
            M16.9 16Q19.5 13.5 24 13.25Q25.25 13.2 25.25 14.5V22Q25.25 23 24.2 23.1Q19.75 23.5 16.9 25Z"/>"#,
    ),
    (
        "word",
        ["#74d8ff", "#317aef", "#3541b9"],
        r#"<path fill="none" stroke="white" stroke-width="2.85" stroke-linecap="round" stroke-linejoin="round"
            d="M8 14L12 24L16 15L20 24L24 14"/>"#,
    ),
    (
        "sheet",
        ["#99e875", "#1cb567", "#007458"],
        r#"<path fill-rule="evenodd" d="M9 13H23Q25 13 25 15V23Q25 25 23 25H9Q7 25 7 23V15Q7 13 9 13Z
            M9 16V18H13V16Z M15 16V18H23V16Z M9 20V23H13V20Z M15 20V23H23V20Z"/>"#,
    ),
    (
        "slides",
        ["#ffcd66", "#ff782e", "#d0371e"],
        r#"<path d="M15.1 13A6.3 6.3 0 1 0 22 19.9H15.1Z"/>
        <path opacity=".8" d="M17 12V18H23A6 6 0 0 0 17 12Z"/>"#,
    ),
    (
        "markdown",
        ["#9ac3ff", "#5866ea", "#4532ad"],
        r#"<path fill="none" stroke="white" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"
            d="M7 23V15L11.5 20L16 15V23M22.5 15V23M19.3 20L22.5 23.25L25.7 20"/>"#,
    ),
    (
        "text",
        ["#c0d2df", "#6d89a8", "#3d547b"],
        r#"<path fill="none" stroke="white" stroke-width="2.35" stroke-linecap="round"
            d="M9 14.5H23M9 19H23M9 23.5H17"/>"#,
    ),
    (
        "code",
        ["#ff9bc8", "#c44abc", "#7a2ea0"],
        r#"<path fill="none" stroke="white" stroke-width="2.2" stroke-linejoin="round" stroke-linecap="round"
            d="M10.5 15.5L6.75 19L10.5 22.5M18 14L14 24M21.5 15.5L25.25 19L21.5 22.5"/>"#,
    ),
];

fn page([light, mid, dark]: [&str; 3], glyph: &str, small: bool) -> Result<SvgDocument> {
    // 小图把页边移到整像素，发夹加粗；去掉不足一个像素的高光和书封。
    let (sheet, fold, line, y) = if small {
        (
            "M2 6Q2 2 6 2H18Q19 2 20 2L28 10Q30 11 30 12V26Q30 30 26 30H6Q2 30 2 26Z",
            "M18 2Q19 2 20 2L28 10Q30 11 30 12Q28 11 26 11H22Q18 11 18 7Z",
            2.,
            5.,
        )
    } else {
        (
            "M3 6Q3 1 7 1H18Q19 1 20 2L28 10Q29 11 29 12V26Q29 31 25 31H7Q3 31 3 26Z",
            "M18 1Q19 1 20 2L28 10Q29 11 29 12Q28 11 26 11H22Q18 11 18 7Z",
            1.6,
            6.,
        )
    };
    let edge = if small {
        ""
    } else {
        r##"<path opacity=".22" fill="#29116d" d="M3 23Q3 27 7 27Q16 27 23 29Q29 30.5 29 26V27Q29 31 25 31H7Q3 31 3 27Z"/>
            <path opacity=".25" fill="white" d="M3 6V5Q3 1 7 1H18V1.35H7Q3 1.35 3 6Z"/>"##
    };
    SvgDocument::read(&format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32">
        <defs>
            <linearGradient id="page" x1="0" y1="0" x2="0" y2="1">
                <stop stop-color="{light}"/><stop offset=".45" stop-color="{mid}"/><stop offset="1" stop-color="{dark}"/>
            </linearGradient>
            <linearGradient id="fold" x1=".8" y1=".2" x2=".15" y2=".92">
                <stop stop-color="white"/><stop offset="1" stop-color="{light}"/>
            </linearGradient>
        </defs>
        <path fill="url(#page)" d="{sheet}"/>
        {edge}
        <path fill="{dark}" opacity=".4" d="M18 2Q18 10 22 11L29 13L28 10Z"/>
        <path fill="url(#fold)" opacity=".9" d="{fold}"/>
        <path fill="none" stroke="#e3fff6" stroke-width="{line}" stroke-linecap="round" d="M7 {y}H14"/>
        <path fill="none" stroke="#fae6ff" stroke-width="{line}" stroke-linecap="round" d="M7 9H12"/>
        <g fill="white">{glyph}</g>
        </svg>"##
    ))
}

pub fn generate(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    for &(name, colors, glyph) in FILES {
        let master = page(colors, glyph, false)?;
        // 每两个 SVG 单位对应一个 16 px 图标像素。独立留出字腔、行距和网格间隙，
        // 避免从大图直接缩小后，PDF 的三个字母在资源管理器里粘成一片。
        let small_glyph = match name {
            "pdf" => {
                r#"<path fill-rule="evenodd" d="M4 14H8Q10 14 10 16V18Q10 20 8 20H6V24H4Z M6 16V18H8V16Z
            M12 14H16Q20 14 20 18V20Q20 24 16 24H12Z M14 16V22H16Q18 22 18 20V18Q18 16 16 16Z M22 14H28V16H24V18H28V20H24V24H22Z"/>"#
            }
            "sheet" => {
                r#"<path fill-rule="evenodd" d="M6 12H26V26H6Z
            M8 16V18H14V16Z M16 16V18H24V16Z M8 20V24H14V20Z M16 20V24H24V20Z"/>"#
            }
            "text" => r#"<path d="M8 14H24V16H8Z M8 18H24V20H8Z M8 22H18V24H8Z"/>"#,
            _ => glyph,
        };
        let small = page(colors, small_glyph, true)?;
        let mut frames = Vec::new();
        // 资源管理器缺少 96/128 帧时可能将 64 帧放大，而不是把 256 帧缩小。
        for n in [16, 20, 24, 32, 48, 64, 96, 128, 256] {
            let source = if n <= 24 { &small } else { &master };
            // 小尺寸做四倍采样，大片渐变则由 SVG 按目标尺寸直接抗锯齿，便于 PNG 压缩。
            let px = if n >= 64 { n } else { n * 4 };
            let k = px as f32 / 32.;
            let image = source.region([k, 0., 0., k, 0., 0.], px, px, 0)?;
            let scaled = if n == px {
                image
            } else {
                image::imageops::thumbnail(&image, n, n)
            };
            // 每组只嵌入一份，多种后缀共享。高压缩仅发生在制作 ICO 时。
            let mut bytes = Vec::new();
            let rgba = ExtendedColorType::Rgba8;
            PngEncoder::new_with_quality(&mut bytes, CompressionType::Best, FilterType::Adaptive)
                .write_image(scaled.as_raw(), n, n, rgba)?;
            frames.push(IcoFrame::with_encoded(bytes, n, n, rgba)?);
        }
        let file = fs::File::create(dir.join(format!("{name}.ico")))?;
        IcoEncoder::new(file).encode_images(&frames)?;
    }
    Ok(())
}
