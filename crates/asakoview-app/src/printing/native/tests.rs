use super::*;
use std::{os::windows::ffi::OsStrExt, path::Path};

#[test]
fn ranges_are_one_based_and_never_expand_to_all_on_error() {
    let pair = |a, b| PRINTPAGERANGE {
        nFromPage: a,
        nToPage: b,
    };
    assert_eq!(page_ranges(PD_ALLPAGES, 8, 4, &[]).unwrap()[0], 0..8);
    assert_eq!(page_ranges(PD_CURRENTPAGE, 8, 4, &[]).unwrap()[0], 4..5);
    assert_eq!(
        page_ranges(PD_PAGENUMS, 8, 4, &[pair(1, 2), pair(8, 8)]).unwrap(),
        [0..2, 7..8]
    );
    assert!(page_ranges(PD_PAGENUMS, 8, 4, &[]).is_err());
    for (a, b) in [(0, 2), (4, 3), (8, 9)] {
        assert!(page_ranges(PD_PAGENUMS, 8, 4, &[pair(a, b)]).is_err());
    }
}

#[test]
fn paper_geometry_and_alpha_are_independent_of_screen_dpi() {
    let paper = Paper {
        dc: std::ptr::null_mut(),
        width: 9600,
        height: 6000,
        dpi_x: 1200,
        dpi_y: 600,
    };
    assert_eq!(paper.fit(80, 80), (0, 600, 9600, 4800));
    assert_eq!(paper.fit(80, 160), (1800, 0, 6000, 6000));
    assert_eq!(paper.resolution(), (2400, 3000));
    assert_eq!(
        Paper {
            height: 24000,
            ..paper
        }
        .resolution()
        .1,
        4096
    );
    let pixel = |a| {
        on_white(image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([255, 0, 0, a]),
        ))
        .bgra
    };
    assert_eq!(pixel(0), [255, 255, 255, 255]);
    assert_eq!(pixel(128), [127, 127, 255, 255]);
    assert_eq!(pixel(255), [0, 0, 255, 255]);
}

/// 仅供明确启用的本机检查。绝不枚举、选择或回退到用户默认打印机。
fn virtual_pdf(path: &Path, source: &Document, pages: &[Range<usize>]) -> Result<()> {
    let dc = Device(unsafe {
        CreateDCW(
            windows_sys::w!("WINSPOOL"),
            windows_sys::w!("Microsoft Print to PDF"),
            std::ptr::null(),
            std::ptr::null(),
        )
    });
    ensure!(!dc.0.is_null(), std::io::Error::last_os_error());
    let output: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    ensure!(!path.exists(), "测试不得覆盖已有文件");
    ensure!(
        dc.submit(source, pages, "AsakoView 打印测试", Some(&output))?,
        "任务已取消"
    );
    // PDF 驱动可能在 EndDoc 返回后才异步关闭文件。
    for _ in 0..150 {
        if let Ok(bytes) = std::fs::read(path)
            && bytes.trim_ascii_end().ends_with(b"%%EOF")
        {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    anyhow::bail!("等待虚拟打印机输出超时")
}

#[test]
#[ignore = "需明确安装并检查 Microsoft Print to PDF 虚拟队列"]
fn microsoft_print_to_pdf_roundtrip() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = if let Some(output) = std::env::var_os("ASAKOVIEW_PRINT_TEST_OUTPUT") {
        std::fs::create_dir(&output)?;
        PathBuf::from(output).canonicalize()?
    } else {
        temp.path().to_owned()
    };
    let engine = PdfEngine::new()?;
    let body = format!("# 测试 Test\n\n{}END", "0123456789 文字\n\n".repeat(112));
    let text = Document::prepare(Source::Markdown(body))?;
    let full = dir.join("全文.pdf");
    virtual_pdf(&full, &text, &[])?;
    let book = engine.open(full).recv_blocking()??;
    assert!(book.pages.len() > 1);
    let last = book.pages.len() - 1;
    let first = engine.page_text(book.id, 0).recv_blocking()??.text();
    let tail = engine.page_text(book.id, last).recv_blocking()??.text();
    assert!(
        first.contains("测试") && first.contains("Test") && !first.contains('#'),
        "{first}"
    );
    assert!(tail.contains("END"), "{tail}");
    let snapshot = Document::prepare(Source::Pages {
        engine: engine.clone(),
        id: book.id,
        current: last,
    })?;
    engine.close(book.id).recv_blocking()??;
    let chosen = dir.join("首页和末页.pdf");
    virtual_pdf(&chosen, &snapshot, &[0..1, last..last + 1])?;
    let book = engine.open(chosen).recv_blocking()??;
    assert_eq!(book.pages.len(), 2);
    for i in 0..2 {
        let raster = engine
            .print_page(book.id, i, (600, 800))
            .recv_blocking()??;
        assert!(raster.bgra.as_chunks::<4>().0.iter().any(|p| p[0] < 100));
    }
    engine.close(book.id).recv_blocking()??;

    let path = dir.join("照片.png");
    image::RgbaImage::from_fn(320, 240, |_, y| {
        if y < 120 {
            image::Rgba([255, 0, 0, 255])
        } else {
            image::Rgba([0, 0, 255, 255])
        }
    })
    .save(&path)?;
    let image = Document::prepare(Source::Picture(path, None))?;
    let output = dir.join("图片.pdf");
    virtual_pdf(&output, &image, &[])?;
    let photo = engine.open(output).recv_blocking()??;
    assert_eq!(photo.pages.len(), 1);
    let raster = engine
        .print_page(photo.id, 0, (600, 800))
        .recv_blocking()??;
    let pixel = |y| {
        let i = ((y * raster.width + raster.width / 2) * 4) as usize;
        &raster.bgra[i..i + 3]
    };
    // 微软驱动会以 DCTDecode（有损 JPEG）嵌入页面，允许少量量化误差；
    // 原始通道顺序、合成计算仍由上面的无损像素用例逐字节验证。
    assert!(matches!(
        pixel(raster.height * 4 / 10),
        [0..=4, 0..=4, 251..=255]
    ));
    assert!(matches!(
        pixel(raster.height * 6 / 10),
        [251..=255, 0..=4, 0..=4]
    ));
    engine.close(photo.id).recv_blocking()??;
    Ok(())
}

#[test]
fn paper_ground_never_changes_picture_print_pixels() -> Result<()> {
    use crate::{AppConfig, PaperId};
    use asakoview_core::config::PictureGround;
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("print.png");
    image::RgbaImage::from_fn(40, 24, |x, y| image::Rgba([x as u8, 0, 255, y as u8 * 10]))
        .save(&path)?;
    let mut config = AppConfig::default();
    let mut original = None;
    for ground in [
        PictureGround::Transparent,
        PictureGround::Paper(PaperId::Green),
        PictureGround::Paper(PaperId::Dark),
    ] {
        config.set_leaf(None, "pictures.ground", ground)?;
        assert_eq!(config.pictures.ground, ground);
        let doc = Document::prepare(Source::Picture(path.clone(), None))?;
        let Document::Picture(path, _) = &doc else {
            unreachable!()
        };
        let bytes = on_white(asakoview_image::decode(path)?).bgra;
        if let Some(expected) = &original {
            ensure!(&bytes == expected)
        } else {
            original = Some(bytes);
        }
    }
    Ok(())
}
