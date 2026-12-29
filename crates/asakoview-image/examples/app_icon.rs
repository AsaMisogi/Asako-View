//! 从仓库的 SVG 原稿生成 Windows 多尺寸图标。与阅读器共用 resvg，
//! 不依赖浏览器、系统字体、Pillow 或额外的运行时组件。
mod file_icons;

use anyhow::Result;
use image::{
    ExtendedColorType,
    codecs::ico::{IcoEncoder, IcoFrame},
    imageops::FilterType,
};
use std::{fs::File, path::Path};

fn main() -> Result<()> {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    // 分类图标独立生成；不要用重新采样的图覆盖用户交付的「双笺」成品。
    if std::env::args().nth(1).as_deref() == Some("--files") {
        return file_icons::generate(&assets.join("file-icons"));
    }
    // 安装向导原稿独立渲染；无需重生成已发布的多尺寸图标。
    if std::env::args().nth(1).as_deref() == Some("--wizard") {
        asakoview_image::decode(&assets.join("setup.svg"))?.save(assets.join("setup.png"))?;
        return Ok(());
    }
    let master = asakoview_image::decode(&assets.join("icon.svg"))?;
    let small = asakoview_image::decode(&assets.join("icon-small.svg"))?;
    let mut frames = Vec::new();
    for n in [16, 20, 24, 32, 40, 48, 64, 96, 128, 256] {
        let source = if n <= 32 { &small } else { &master };
        let im = image::imageops::resize(source, n, n, FilterType::Lanczos3);
        if n == 256 {
            im.save(assets.join("icon.png"))?;
        }
        if n == 32 {
            im.save(assets.join("icon-small.png"))?;
        }
        frames.push(IcoFrame::as_png(
            im.as_raw(),
            n,
            n,
            ExtendedColorType::Rgba8,
        )?);
    }
    IcoEncoder::new(File::create(assets.join("icon.ico"))?).encode_images(&frames)?;
    Ok(())
}
