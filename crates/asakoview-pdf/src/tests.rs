//! 完全自造的矢量与扫描样张，不依赖用户的书。跨越瓦片缝，右边和下边均有残块。
//! 在 Windows 上先运行 scripts/fetch-pdfium.ps1，测试实际加载 DLL 而不是模拟渲染。
use super::*;
use anyhow::Result;
use asakoview_core::{tile::*, viewport::Rotation, *};

fn fixture(scale: f64) -> String {
    page_fixture(scale, "")
}
fn page_fixture(scale: f64, extra: &str) -> String {
    let stream = "1 0 0 rg 0 0 720 768 re f\n0 0 1 rg 720 0 270 768 re f\n0 0 0 rg BT /F 36 Tf 476 440 Td (AsakoView) Tj ET\n";
    // 同一参考内容缩成 1/64 物理页，令 6400% 的真实栅格结果也能与独立整图逐字节比较。
    let stream = format!("{} 0 0 {} 0 0 cm\n{stream}", 1. / scale, 1. / scale);
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!(
            "<< /Type /Page /Parent 2 0 R {extra} /MediaBox [0 0 {} {}] /Contents 4 0 R /Resources << /Font << /F 5 0 R >> >> >>",
            990. / scale,
            768. / scale
        ),
        format!(
            "<< /Length {} >>\nstream\n{}endstream",
            stream.len(),
            stream
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
    ];
    let mut pdf = String::from("%PDF-1.5\n");
    let mut xref = String::from("xref\n0 6\n0000000000 65535 f \n");
    for (i, obj) in objects.iter().enumerate() {
        xref.push_str(&format!("{:010} 00000 n \n", pdf.len()));
        pdf.push_str(&format!("{} 0 obj\n{}\nendobj\n", i + 1, obj));
    }
    format!(
        "{pdf}{xref}trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
        pdf.len()
    )
}

#[test]
fn renamed_book_can_reopen_and_print() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let old = dir.path().join("source.pdf");
    let new = dir.path().join("new.pdf");
    std::fs::write(&old, fixture(1.))?;
    let engine = PdfEngine::new()?;
    let doc = engine.open(old.clone()).recv_blocking()??;
    let dst = new.clone();
    engine
        .rename_sources(vec![(doc.id, new)], move || {
            // 夹具在独占临时目录内模拟系统已完成的改名。
            std::fs::rename(&old, &dst)?;
            Ok(())
        })
        .recv_blocking()??;
    engine.rebind(doc.id, None).recv_blocking()??;
    if let Some((id, _)) = engine.print_copy(doc.id).recv_blocking()?? {
        engine.close(id).recv_blocking()??;
    }
    engine.close(doc.id).recv_blocking()??;
    Ok(())
}

#[test]
fn native_bgra_stitch_rotation_text_and_cancellation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("色卡.pdf");
    let engine = PdfEngine::new()?;
    for scale in [1., 64.] {
        std::fs::write(&path, fixture(scale))?;
        let doc = engine.open(path.clone()).recv_blocking()??;
        let clock = ViewportClock::default();
        let key = RasterKey {
            document: doc.id,
            page: 0,
            rotation: Rotation::R0,
            layer: Layer::Base { long_edge: 990 },
        };
        let paint = |key| {
            engine
                .render(key, Priority::VisibleTile, clock.current())
                .recv_blocking()
                .unwrap()
        };
        for rotation in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
            let key = RasterKey { rotation, ..key };
            let full = paint(key)?;
            let size = rotation.size(doc.pages[0]);
            assert_eq!(
                (full.width, full.height),
                ((size.width * scale) as u32, (size.height * scale) as u32)
            );
            let first = &full.bgra[..4];
            let last = &full.bgra[full.bgra.len() - 4..];
            let red = [0, 0, 255, 255];
            let blue = [255, 0, 0, 255];
            if matches!(rotation, Rotation::R0 | Rotation::R90) {
                assert_eq!(first, red);
                assert_eq!(last, blue);
            } else {
                assert_eq!(first, blue);
                assert_eq!(last, red);
            }
            let mut stitched = vec![0; full.bgra.len()];
            for row in 0..2 {
                for col in 0..2 {
                    let layer = Layer::Detail(Tile {
                        level: Level::for_scale(scale),
                        col,
                        row,
                    });
                    let part = paint(RasterKey { layer, ..key })?;
                    for (i, bytes) in part.bgra.chunks_exact(4 * part.width as usize).enumerate() {
                        let offset =
                            4 * ((row * TILE + i as u32) * full.width + col * TILE) as usize;
                        stitched[offset..offset + bytes.len()].copy_from_slice(bytes);
                    }
                }
            }
            let differences = stitched
                .iter()
                .zip(&full.bgra)
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(differences, 0, "{rotation:?} 拼接与整图不同");
        }
        let chars = engine.page_text(doc.id, 0).recv_blocking()??;
        assert_eq!(chars.selection(0..9).as_deref(), Some("AsakoView"));
        let r = chars.chars[0].bounds.unwrap();
        assert!((470.0..485.0).contains(&(r.x * scale)) && (290.0..315.0).contains(&(r.y * scale)));
        let hits = engine
            .search(doc.id, "AsakoView".into())
            .recv_blocking()??;
        assert_eq!(hits.len(), 1);
        assert!(!hits[0].rects.is_empty());
        let stream = engine.search_stream(doc.id, "sAk".into());
        let batch = stream.recv_blocking()??;
        assert_eq!(batch.excerpts, ["AsakoView"]);
        assert_eq!(batch.hits[0].page, 0);
        assert!(!batch.hits[0].rects.is_empty());
        assert!(stream.recv_blocking().is_err());
        assert!(
            engine
                .search_stream(doc.id, "not found".into())
                .recv_blocking()
                .is_err()
        );
        let old = clock.current();
        clock.advance();
        let cancelled = engine
            .render(key, Priority::VisibleTile, old)
            .recv_blocking()?
            .unwrap_err();
        assert!(cancelled.is::<Cancelled>());
        engine.close(doc.id).recv_blocking()??;
        assert!(paint(key).is_err());
    }
    Ok(())
}

#[test]
fn native_reading_pixels_match_direct_pdfium_at_fractional_scales() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("原生像素.pdf");
    std::fs::write(&path, fixture(2.))?;
    let engine = PdfEngine::new()?;
    let doc = engine.open(path).recv_blocking()??;
    let page = doc.pages[0];
    let snapshot = Arc::new(draft(&doc)?);
    // 独立整页预览不经过阅读层分档。验证非整数倍率、跨 512 边界的字形、
    // 右下残块和底图上限两侧交付到画布的每行原始像素。
    for scale in [1.125, 2.5, 3.125, 4.] {
        let level = Level::device(scale);
        let region = Region {
            scale,
            x: 0,
            y: 0,
            width: (page.width * scale).ceil() as u32,
            height: (page.height * scale).ceil() as u32,
        };
        let reference = engine
            .preview_page(snapshot.clone(), snapshot.pages[0].id, region)
            .recv_blocking()??;
        let visible = TextRect {
            x: 0.,
            y: 0.,
            width: page.width,
            height: page.height,
        };
        let mut layers: Vec<_> = visible_tiles_at(page, visible, scale, level)
            .into_iter()
            .map(Layer::Detail)
            .collect();
        if layers.is_empty() {
            layers.push(Layer::DeviceBase(level));
        }
        let mut covered = 0;
        for layer in layers {
            let key = RasterKey {
                document: doc.id,
                page: 0,
                rotation: Rotation::R0,
                layer,
            };
            let r = layer.region(page).unwrap();
            let image = engine
                .render(
                    key,
                    Priority::VisibleTile,
                    ViewportClock::default().current(),
                )
                .recv_blocking()??;
            assert_eq!((image.width, image.height), (r.width, r.height));
            covered += r.width * r.height;
            for (row, pixels) in image.bgra.chunks_exact(4 * r.width as usize).enumerate() {
                let offset = 4 * ((r.y + row as u32) * region.width + r.x) as usize;
                let expected = &reference.bgra[offset..offset + pixels.len()];
                // PDFium 在负原点裁切字形时，覆盖率末位可能差 1/255。
                // 整页必须逐字节相同；瓦片只允许这一档舍入差，不允许平移。
                assert!(
                    pixels == expected
                        || matches!(layer, Layer::Detail(_))
                            && pixels
                                .iter()
                                .zip(expected)
                                .all(|(a, b)| a.abs_diff(*b) <= 1),
                    "区域 {r:?}，行 {row}"
                );
            }
        }
        assert_eq!(covered, region.width * region.height);
    }
    engine.close(doc.id).recv_blocking()??;
    Ok(())
}

/// 用细线和色带覆盖整张扫描图，确保首块、内部块和右下残块都能辨别 1/2、1/4 降采样。
fn scan_fixture(width: u32) -> Result<Vec<u8>> {
    use image::{ExtendedColorType, codecs::jpeg::JpegEncoder};
    use std::io::Write;

    let height = 3360;
    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height {
        for x in 0..width {
            let ink = if x % 17 == 0 || y % 23 == 0 { 0 } else { 240 };
            rgb.extend_from_slice(&[ink, ink, (x / 8 + y / 16) as u8]);
        }
    }
    let mut jpeg = vec![];
    JpegEncoder::new_with_quality(&mut jpeg, 90).encode(
        &rgb,
        width,
        height,
        ExtendedColorType::Rgb8,
    )?;
    // 校验 SOF0 中三个分量的水平/垂直采样因子，不能让编码器改版悄悄改变 MCU。
    let sof = jpeg.windows(2).position(|s| s == [0xff, 0xc0]).unwrap();
    assert_eq!(jpeg[sof + 9], 3);
    for i in 0..3 {
        assert_eq!(jpeg[sof + 11 + 3 * i], 0x11);
    }
    let stream = format!("q {width} 0 0 {height} 0 0 cm /Scan Do Q\n");
    // 第二页把同一张源图套进缩小一半的 Form XObject，放大两倍时仍须取原图。
    // 这样能抓到拿 MediaBox 冒充图像像素、漏掉嵌套图像这两种错误。
    let wrapped = "q 0.5 0 0 0.5 0 0 cm /Group Do Q\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 >>".into(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Contents 4 0 R /Resources << /XObject << /Scan 5 0 R >> >> >>"
        ),
        format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
        format!(
            "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream",
            jpeg.len()
        ),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Contents 7 0 R /Resources << /XObject << /Group 8 0 R >> >> >>",
            f64::from(width) / 2.,
            height / 2
        ),
        format!(
            "<< /Length {} >>\nstream\n{wrapped}endstream",
            wrapped.len()
        ),
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 {width} {height}] /Resources << /XObject << /Scan 5 0 R >> >> /Length {} >>\nstream\n{stream}endstream",
            stream.len()
        ),
    ];
    let mut pdf = b"%PDF-1.5\n".to_vec();
    let size = objects.len() + 1;
    let mut xref = format!("xref\n0 {size}\n0000000000 65535 f \n");
    for (i, object) in objects.iter().enumerate() {
        xref.push_str(&format!("{:010} 00000 n \n", pdf.len()));
        writeln!(pdf, "{} 0 obj\n{object}", i + 1)?;
        if i == 4 {
            pdf.extend_from_slice(&jpeg);
            writeln!(pdf, "\nendstream")?;
        }
        writeln!(pdf, "endobj")?;
    }
    let offset = pdf.len();
    writeln!(
        pdf,
        "{xref}trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{offset}\n%%EOF"
    )?;
    Ok(pdf)
}

fn check_scan_tiles(
    engine: &PdfEngine,
    path: &std::path::Path,
    page: usize,
    scale: f64,
) -> Result<()> {
    // preview_page 使用独立文档和真实整页设备，不能让参考渲染预热待测页的图像缓存。
    let doc = engine.open(path.into()).recv_blocking()??;
    let size = doc.pages[page];
    let snapshot = Arc::new(draft(&doc)?);
    let full = Region {
        x: 0,
        y: 0,
        width: (size.width * scale).ceil() as u32,
        height: (size.height * scale).ceil() as u32,
        scale,
    };
    let reference = engine
        .preview_page(snapshot.clone(), snapshot.pages[page].id, full)
        .recv_blocking()??;
    engine.close(doc.id).recv_blocking()??;
    assert!(reference.bgra.iter().any(|&c| c < 128));
    let level = Level::device(scale);
    let cols = full.width.div_ceil(TILE);
    let count = cols * full.height.div_ceil(TILE);
    // 每种顺序重开文档，依次让左上、内部、右下残块成为第一张高清块，再比完整页。
    for (warmup, first) in [
        (None, 0),
        (Some((225, Priority::Thumbnail)), cols + 1),
        (Some((BASE_LONG_EDGE, Priority::VisibleBase)), count - 1),
    ] {
        let doc = engine.open(path.into()).recv_blocking()??;
        let paint = |layer, priority| {
            engine
                .render(
                    RasterKey {
                        document: doc.id,
                        page,
                        rotation: Rotation::R0,
                        layer,
                    },
                    priority,
                    ViewportClock::default().current(),
                )
                .recv_blocking()
                .unwrap()
        };
        if let Some((long_edge, priority)) = warmup {
            paint(Layer::Base { long_edge }, priority)?;
        }
        for i in (first..count).chain(0..first) {
            let layer = Layer::Detail(Tile {
                level,
                col: i % cols,
                row: i / cols,
            });
            let r = layer.region(size).unwrap();
            let part = paint(layer, Priority::VisibleTile)?;
            assert_eq!((part.width, part.height), (r.width, r.height));
            assert_eq!(part.bgra.len(), (r.width * r.height * 4) as usize);
            for (y, pixels) in part.bgra.chunks_exact(4 * r.width as usize).enumerate() {
                let start = 4 * ((r.y + y as u32) * full.width + r.x) as usize;
                let expected = &reference.bgra[start..start + pixels.len()];
                assert!(
                    pixels == expected,
                    "整页 {full:?}，预热 {warmup:?}，块 {r:?}，行 {y}"
                );
            }
        }
        engine.close(doc.id).recv_blocking()??;
    }
    Ok(())
}

#[test]
fn jpeg_scan_tiles_match_full_page() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("scan.pdf");
    let engine = PdfEngine::new()?;
    for width in [2240, 2239] {
        std::fs::write(&path, scan_fixture(width)?)?;
        check_scan_tiles(&engine, &path, 0, 1.)?;
        check_scan_tiles(&engine, &path, 1, 2.)?;
    }
    Ok(())
}

#[test]
fn native_ink_resave_drops_only_our_generated_comment_fields() -> Result<()> {
    use annotation::{Annotation, Color, LocalMark, Mark, NativeLayer};
    use pdfium_render::prelude::{
        PdfPageAnnotationCommon, PdfPageAnnotationType, Pdfium, PdfiumLibraryBindingsAccessor,
    };

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("旧版手写.pdf");
    let mut layer = NativeLayer::default();
    layer.pages.insert(0);
    let prefix = layer.prefix();
    // 旧版笔迹带有侧栏说明和作者；同页还有别人手写后主动添加的评论。
    // 只允许替换当前笔记本的镜像，不能按 /Subtype /Ink 批量清空评论。
    let old = format!(
        "/Annots [<< /Type /Annot /Subtype /Ink /NM ({prefix}5) /T (AsakoView) /Contents (Ink - 4 pt) /Rect [50 50 150 100] /InkList [[55 55 140 90]] >>
        << /Type /Annot /Subtype /Ink /NM (foreign) /T (Mina) /Contents (Please revise) /Rect [30 30 60 60] /InkList [[35 35 55 55]] >>]"
    );
    std::fs::write(&path, page_fixture(1., &old))?;
    let engine = PdfEngine::new()?;
    let doc = engine.open(path.clone()).recv_blocking()??;
    let ink = Mark::Ink {
        width: 4.,
        strokes: vec![vec![(0.1, 0.5), (0.25, 0.5)], vec![(0.3, 0.4), (0.4, 0.4)]],
    };
    let note = Mark::Note {
        position: (100., 120.),
        text: "保留这条便笺".into(),
    };
    let marks = [(5, ink), (6, note)]
        .into_iter()
        .map(|(id, mark)| LocalMark {
            annotation: Annotation {
                id,
                page: 0,
                color: Color::Sky,
                mark,
            },
            excerpt: "手绘笔迹  ·  4 pt".into(),
        })
        .collect::<Vec<_>>();
    engine
        .save_annotations(doc.id, None, layer, marks)
        .recv_blocking()??;
    engine.close(doc.id).recv_blocking()??;

    // 借用引擎已经初始化的线程安全绑定，独立重开最终文件，不读本地笔记或缓存。
    let pdfium = Pdfium::default();
    let file = pdfium.load_pdf_from_file(&path, None)?;
    let page = file.pages().get(0)?;
    let b = page.bindings();
    let mut names = Vec::new();
    for (i, a) in page.annotations().iter().enumerate() {
        let name = a.name().unwrap();
        if name == format!("{prefix}5") {
            assert_eq!(a.annotation_type(), PdfPageAnnotationType::Ink);
            // 必须省略字段而不是写空字符串；笔迹仍可作为原生墨迹读取。
            // SAFETY: 当前页由 file 持有；新取的标注句柄在离开分支前关闭。
            unsafe {
                let handle = b.FPDFPage_GetAnnot(b.get_handle_from_page(&page), i as i32);
                assert!(!handle.is_null());
                let _close = save::Close(|| b.FPDFPage_CloseAnnot(handle));
                for key in ["Contents", "T", "Popup"] {
                    assert_eq!(b.FPDFAnnot_HasKey(handle, key), 0, "笔迹不应带 /{key}");
                }
                assert_eq!(b.FPDFAnnot_GetInkListCount(handle), 2);
            }
        } else if name == format!("{prefix}6") {
            assert_eq!(a.annotation_type(), PdfPageAnnotationType::Text);
            assert_eq!(a.contents().as_deref(), Some("保留这条便笺"));
        } else {
            assert_eq!(a.creator().as_deref(), Some("Mina"));
            assert_eq!(a.contents().as_deref(), Some("Please revise"));
        }
        names.push(name);
    }
    names.sort();
    assert_eq!(
        names,
        [
            format!("{prefix}5"),
            format!("{prefix}6"),
            "foreign".to_string()
        ]
    );
    Ok(())
}

#[test]
fn native_roundtrip_and_atomic_rollback() -> Result<()> {
    use annotation::{Annotation, Color, LocalMark, Mark, NativeLayer};
    let dir = tempfile::tempdir()?;
    let original = dir.path().join("原件.pdf");
    let path = dir.path().join("草稿.pdf");
    let white = fixture(1.).replace("1 0 0 rg", "1 1 1 rg");
    std::fs::write(&original, &white)?;
    std::fs::copy(&original, &path)?;
    let engine = PdfEngine::new()?;
    let doc = engine.open(path.clone()).recv_blocking()??;
    let mut layer = NativeLayer::default();
    layer.pages.insert(0);
    let row = |y| TextRect {
        x: 100.,
        y,
        width: 150.,
        height: 30.,
    };
    let marks: Vec<_> = [
        Mark::Highlight(vec![row(50.), row(95.)]),
        Mark::Underline(vec![row(150.)]),
        Mark::Strikeout(vec![row(250.)]),
        Mark::Ink {
            strokes: vec![vec![(0.1, 0.5), (0.25, 0.5)]],
            width: 4.,
        },
        Mark::Note {
            position: (120., 450.),
            text: "春日随笔".into(),
        },
    ]
    .into_iter()
    .enumerate()
    .map(|(i, mark)| LocalMark {
        annotation: Annotation {
            id: i as u64,
            page: 0,
            color: if matches!(mark, Mark::Ink { .. }) {
                Color::from_rgb(0x2673ae)
            } else {
                Color::Rose
            },
            mark,
        },
        excerpt: "摘录".into(),
    })
    .collect();
    for _ in 0..2 {
        engine
            .save_annotations(doc.id, None, layer.clone(), marks.clone())
            .recv_blocking()??;
    }
    let bytes = std::fs::read(&path)?;
    let raw = String::from_utf8_lossy(&bytes);
    for name in [
        "Highlight",
        "Underline",
        "StrikeOut",
        "InkList",
        "QuadPoints",
        "Contents",
        "/Text",
    ] {
        assert!(raw.contains(name), "缺少 {name}");
    }
    let paint = |document| {
        engine
            .render(
                RasterKey {
                    document,
                    page: 0,
                    rotation: Rotation::R0,
                    layer: Layer::Base { long_edge: 990 },
                },
                Priority::VisibleBase,
                ViewportClock::default().current(),
            )
            .recv_blocking()
            .unwrap()
    };
    let saved = engine.open(path.clone()).recv_blocking()??;
    assert!(engine.has_reader_marks(saved.id).recv_blocking()??);
    let image = paint(saved.id)?;
    // 取粗笔划中央的实色，避开抗锯齿边缘；写回用 RGB，PDFium 光栅读回为 BGRA。
    let pixel = (384 * 990 + 150) * 4;
    assert_eq!(&image.bgra[pixel..pixel + 4], &[0xae, 0x73, 0x26, 255]);
    let changed = |img: &Raster, y: usize, h: usize| {
        img.bgra[y * 990 * 4..(y + h) * 990 * 4]
            .as_chunks::<{ 990 * 4 }>()
            .0
            .iter()
            .flat_map(|line| line[85 * 4..270 * 4].as_chunks::<4>().0.iter())
            .filter(|bgra| bgra[..3] != [255, 255, 255])
            .count()
    };
    for y in [45, 90, 145, 245, 365, 445] {
        let n = changed(&image, y, 45);
        println!("y={y} 有色像素={n}");
        assert!(n > 0, "{y} 缺少标注像素");
    }
    let local = engine
        .open_layer(path.clone(), Some(layer.clone()))
        .recv_blocking()??;
    assert_eq!(
        changed(&paint(local.id)?, 45, 450),
        0,
        "本地叠层不应重复着色"
    );
    engine.rebind(local.id, None).recv_blocking()??;
    assert_eq!(paint(local.id)?.bgra, image.bgra);
    engine
        .rebind(local.id, Some(layer.clone()))
        .recv_blocking()??;
    assert_eq!(changed(&paint(local.id)?, 45, 450), 0);
    let mut invalid = marks.clone();
    invalid[0].annotation.page = 1;
    assert!(
        engine
            .save_annotations(doc.id, None, layer.clone(), invalid)
            .recv_blocking()?
            .is_err()
    );
    assert_eq!(std::fs::read(&path)?, bytes);
    assert_eq!(std::fs::read_to_string(&original)?, white);
    assert!(
        !std::fs::read_dir(dir.path())?.any(|f| f.unwrap().path().extension().unwrap() == "tmp")
    );
    // 第二个笔记本写入后删除自己的标注，前一份 PDF 原有的对象及其像素必须保留。
    let mut other = NativeLayer::default();
    other.pages.insert(0);
    engine
        .save_annotations(doc.id, None, other.clone(), marks[1..2].to_vec())
        .recv_blocking()??;
    engine
        .save_annotations(doc.id, None, other, vec![])
        .recv_blocking()??;
    let reopened = engine.open(path.clone()).recv_blocking()??;
    assert_eq!(paint(reopened.id)?.bgra, image.bgra);

    // 在侧栏删去另一页最后一条标注，再保存两次，期间那页从未进入热页缓存。
    // 第二次写回时页索引已收缩，但仍打开的阅读句柄指向替换前的文件。
    let cold = engine
        .open_layer(path.clone(), Some(layer.clone()))
        .recv_blocking()??;
    engine
        .save_annotations(cold.id, None, layer.clone(), vec![])
        .recv_blocking()??;
    layer.pages.clear();
    engine
        .save_annotations(cold.id, None, layer, vec![])
        .recv_blocking()??;
    let cleared = engine.open(path).recv_blocking()??;
    assert!(!engine.has_reader_marks(cleared.id).recv_blocking()??);
    let clean = paint(cleared.id)?;
    assert_eq!(changed(&clean, 45, 450), 0, "磁盘仍有已删除标注");
    assert_eq!(
        changed(&paint(cold.id)?, 45, 450),
        0,
        "旧底图不应复现已删除标注"
    );
    for id in [doc.id, saved.id, local.id, reopened.id, cold.id, cleared.id] {
        engine.close(id).recv_blocking()??;
    }
    Ok(())
}

#[test]
fn copy_preserves_creation_and_confirmed_overwrite_across_the_queue() -> Result<()> {
    use SaveTargetExpectation::*;
    use std::fs;

    let dir = tempfile::tempdir()?;
    let source = dir.path().join("原件.pdf");
    let target = dir.path().join("自动补后缀").with_extension("pdf");
    let original = fixture(1.);
    fs::write(&source, &original)?;
    let engine = PdfEngine::new()?;
    let doc = engine.open(source.clone()).recv_blocking()??;
    let save = |intent| {
        engine.save_annotations_with_target(
            doc.id,
            Some((target.clone(), intent)),
            annotation::NativeLayer::default(),
            vec![],
        )
    };

    // 刻意在提交给引擎之前创建，捕获“提交时才读基线”的旧漏洞。
    let new_only = CreateNewOnly;
    fs::write(&target, b"other")?;
    let err = save(new_only).recv_blocking()?.unwrap_err();
    assert_eq!(fs::read(&target)?, b"other");
    let recovered = engine
        .open(err.downcast_ref::<storage::Changed>().unwrap().0.clone())
        .recv_blocking()??;
    assert_eq!(recovered.pages, doc.pages);
    engine.close(recovered.id).recv_blocking()??;

    let confirmed = OverwriteExpected(storage::version(&target)?.unwrap());
    fs::write(&target, b"external edit")?;
    let err = save(confirmed).recv_blocking()?.unwrap_err();
    assert!(err.is::<storage::Changed>());
    assert_eq!(fs::read(&target)?, b"external edit");
    save(storage::version(&target)?.into()).recv_blocking()??;
    assert!(fs::read(&target)?.starts_with(b"%PDF"));
    fs::remove_file(&target)?;
    save(CreateNewOnly).recv_blocking()??;
    assert!(fs::read(&target)?.starts_with(b"%PDF"));
    assert_eq!(fs::read_to_string(&source)?, original);
    engine.close(doc.id).recv_blocking()??;
    Ok(())
}

#[test]
fn export_rotated_crop_and_keep_original() -> Result<()> {
    use annotation::{Annotation, Color, LocalMark, Mark, NativeLayer};
    let dir = tempfile::tempdir()?;
    let engine = PdfEngine::new()?;
    for angle in [0, 90, 180, 270] {
        let path = dir.path().join(format!("旋转{angle}.pdf"));
        let copy = dir.path().join(format!("输出{angle}.pdf"));
        let original = page_fixture(1., &format!("/CropBox [10 20 610 420] /Rotate {angle}"))
            .replace("1 0 0 rg", "1 1 1 rg");
        std::fs::write(&path, &original)?;
        let doc = engine.open(path.clone()).recv_blocking()??;
        let rect = TextRect {
            x: 60.,
            y: 80.,
            width: 90.,
            height: 20.,
        };
        let marks: Vec<_> = [
            Mark::Highlight(vec![rect]),
            Mark::Ink {
                width: 4.,
                strokes: vec![vec![(0.2, 0.5), (0.6, 0.5)]],
            },
        ]
        .into_iter()
        .enumerate()
        .map(|(i, mark)| LocalMark {
            annotation: Annotation {
                id: i as u64,
                page: 0,
                color: Color::Sky,
                mark,
            },
            excerpt: "".into(),
        })
        .collect();
        assert!(
            engine
                .save_annotations(
                    doc.id,
                    Some(path.clone()),
                    NativeLayer::default(),
                    marks.clone()
                )
                .recv_blocking()?
                .is_err()
        );
        engine
            .save_annotations(doc.id, Some(copy.clone()), NativeLayer::default(), marks)
            .recv_blocking()??;
        assert_eq!(std::fs::read_to_string(path)?, original);
        let output = engine.open(copy).recv_blocking()??;
        assert_eq!(doc.pages, output.pages);
        let image = engine
            .render(
                RasterKey {
                    document: output.id,
                    page: 0,
                    rotation: Rotation::R0,
                    layer: Layer::Base { long_edge: 600 },
                },
                Priority::VisibleTile,
                ViewportClock::default().current(),
            )
            .recv_blocking()??;
        let changed = |x: u32, y: u32| image.bgra[((y * image.width + x) * 4 + 2) as usize] < 250;
        assert!(
            changed(image.width / 3, image.height / 2),
            "旋转 {angle}° 墨迹错位"
        );
        assert!(changed(105, 90), "旋转 {angle}° 高亮错位");
        assert!(!changed(105, 60), "旋转 {angle}° 高亮越界");
        engine.close(doc.id).recv_blocking()??;
        engine.close(output.id).recv_blocking()??;
    }
    Ok(())
}

#[test]
fn acroform_no_ap() -> Result<()> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 5 0 R] /DA (/Helv 32 Tf 0 g) /DR << /Font << /Helv 6 0 R >> >> >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /Rotate 00 /MediaBox [0 0 900 800] /Annots [4 0 R 5 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /P 3 0 R /FT /Tx /T (invoice) /V (ABC123) /Rect [540 180 700 240] /F 4 >>",
        "<< /Type /Annot /Subtype /Widget /P 3 0 R /FT /Btn /T (paid) /V /Yes /AS /Yes /Rect [720 190 760 230] /F 4 >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ];
    let mut pdf = String::from("%PDF-1.5\n");
    let mut xref = String::from("xref\n0 7\n0000000000 65535 f \n");
    for (i, obj) in objects.iter().enumerate() {
        xref.push_str(&format!("{:010} 00000 n \n", pdf.len()));
        pdf.push_str(&format!("{} 0 obj\n{}\nendobj\n", i + 1, obj));
    }
    let pdf = format!(
        "{pdf}{xref}trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
        pdf.len()
    );
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("invoice.pdf");
    let engine = PdfEngine::new()?;
    assert!(!pdf.contains("/AP"));
    // 空值对照使用完全相同的边框与字段；不能把边框或占位底色误算成勾选。
    std::fs::write(
        &path,
        pdf.replace("ABC123", "      ").replace("/Yes", "/Off"),
    )?;
    let empty = engine.open(path.clone()).recv_blocking()??;
    let blank = engine
        .render(
            RasterKey {
                document: empty.id,
                page: 0,
                rotation: Rotation::R0,
                layer: Layer::Base { long_edge: 900 },
            },
            Priority::VisibleBase,
            ViewportClock::default().current(),
        )
        .recv_blocking()??;
    engine.close(empty.id).recv_blocking()??;
    for intrinsic in [0, 90] {
        std::fs::write(
            &path,
            pdf.replace("/Rotate 00", &format!("/Rotate {intrinsic:02}")),
        )?;
        let doc = engine.open(path.clone()).recv_blocking()??;
        let clock = ViewportClock::default();
        let paint = |layer, rotation| {
            engine
                .render(
                    RasterKey {
                        document: doc.id,
                        page: 0,
                        rotation,
                        layer,
                    },
                    Priority::VisibleTile,
                    clock.current(),
                )
                .recv_blocking()
                .unwrap()
        };
        let zero = if intrinsic == 0 {
            Rotation::R0
        } else {
            Rotation::R270
        };
        let full = paint(Layer::Base { long_edge: 900 }, zero)?;
        let count = |xs: std::ops::Range<usize>| {
            (560..620)
                .flat_map(|y| xs.clone().map(move |x| 4 * (900 * y + x)))
                .filter(|&i| full.bgra[i] < 160 && blank.bgra[i] > 200)
                .count()
        };
        eprintln!(
            "form ink pixels: text {}, check {}",
            count(545..690),
            count(727..753)
        );
        assert!(count(545..690) > 100, "text {}", count(545..690));
        assert!(count(727..753) > 10, "check {}", count(727..753));
        let thumb = paint(Layer::Base { long_edge: 225 }, zero)?;
        assert!(
            thumb
                .bgra
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|x| x[0] < 180)
                .count()
                > 25
        );
        for rotation in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
            let base = paint(Layer::Base { long_edge: 900 }, rotation)?;
            assert!(
                base.bgra
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|x| x[0] < 160)
                    .count()
                    > 200
            );
            for row in 0..2 {
                for col in 0..2 {
                    let tile = paint(
                        Layer::Detail(Tile {
                            level: Level::for_scale(1.),
                            col,
                            row,
                        }),
                        rotation,
                    )?;
                    for (i, line) in tile.bgra.chunks_exact(tile.width as usize * 4).enumerate() {
                        let offset =
                            4 * ((row * TILE + i as u32) * base.width + col * TILE) as usize;
                        assert!(
                            line == &base.bgra[offset..offset + line.len()],
                            "{rotation:?}: {row}/{col}"
                        );
                    }
                }
            }
        }
        engine.close(doc.id).recv_blocking()??;
    }
    Ok(())
}

#[test]
fn saturated_search_yields_to_paint_and_resumes_without_loss() -> Result<()> {
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("dense.pdf");
    let stream = format!("BT /F 1 Tf 0 100 Td ({}) Tj ET\n", "a".repeat(520));
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [5 0 R 6 0 R 7 0 R 8 0 R] /Count 4 >>".into(),
        format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
    ];
    objects.extend((0..4).map(|_|"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 900 800] /Contents 3 0 R /Resources << /Font << /F 4 0 R >> >> >>".to_string()));
    let mut pdf = String::from("%PDF-1.5\n");
    let mut xref = String::from("xref\n0 9\n0000000000 65535 f \n");
    for (i, obj) in objects.iter().enumerate() {
        xref.push_str(&format!("{:010} 00000 n \n", pdf.len()));
        pdf.push_str(&format!("{} 0 obj\n{}\nendobj\n", i + 1, obj));
    }
    std::fs::write(
        &path,
        format!(
            "{pdf}{xref}trailer\n<< /Size 9 /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            pdf.len()
        ),
    )?;
    let engine = PdfEngine::new()?;
    let doc = engine.open(path.clone()).recv_blocking()??;
    // 每 32 处强制插入抢占，必须能在真实字符下标处续搜，和不中断的序列完全相同。
    {
        let pdfium = pdfium_render::prelude::Pdfium::default();
        let file = pdfium.load_pdf_from_file(&path, None)?;
        let page = file.pages().get(0)?;
        let mut scan = text::Scan::default();
        let mut turns = 0;
        while !text::search_page(&page, "a", &mut scan, false, true, || false, || true)? {
            turns += 1;
            assert!(turns <= 16);
        }
        assert_eq!(turns, 16);
        assert!(scan.positions.offsets.iter().copied().eq(0..520));
        assert!(scan.positions.hits.iter().all(|h| !h.rects.is_empty()));
        // 取消在本页内生效，不必等完 520 处，也不能发布半页。
        let mut scan = text::Scan::default();
        let polls = std::cell::Cell::new(0);
        let error = text::search_page(
            &page,
            "a",
            &mut scan,
            false,
            true,
            || {
                polls.set(polls.get() + 1);
                polls.get() > 40
            },
            || false,
        )
        .unwrap_err();
        assert!(error.is::<Cancelled>());
        assert!((1..40).contains(&scan.positions.hits.len()));
    }
    let stream = engine.search_stream(doc.id, "a".into());
    let wait = |ready: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !ready() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    wait(&|| stream.is_full() || stream.is_closed());
    assert!(stream.is_full());
    let clock = ViewportClock::default();
    let paint = engine.render(
        RasterKey {
            document: doc.id,
            page: 3,
            rotation: Rotation::R0,
            layer: Layer::Base { long_edge: 300 },
        },
        Priority::VisibleBase,
        clock.current(),
    );
    wait(&|| !paint.is_empty());
    assert_eq!(paint.recv_blocking()??.width, 300);
    let mut count = 0;
    while let Ok(batch) = stream.recv_blocking() {
        let batch = batch?;
        assert_eq!(batch.excerpts.len(), batch.hits.len());
        for hit in batch.hits {
            assert_eq!(hit.page, count / 520);
            count += 1;
        }
    }
    assert_eq!(count, 4 * 520);
    engine.close(doc.id).recv_blocking()??;
    Ok(())
}

use pdf_edit::*;
use std::sync::Arc;

fn draft(doc: &DocumentMetadata) -> Result<EditSnapshot> {
    Ok(EditSnapshot::new(
        doc,
        storage::version(&doc.path)?.unwrap(),
    ))
}
fn sample_box(page_id: PageId, text: &str) -> PdfTextBox {
    PdfTextBox {
        page_id,
        box_id: 1701,
        rect: TextRect {
            x: 30.,
            y: 50.,
            width: 460.,
            height: 98.,
        },
        text: text.into(),
        style: PdfTextStyle {
            family: "LXGW WenKai GB".into(),
            size_pt: 24.,
            ..Default::default()
        },
    }
}
fn committed(engine: &PdfEngine, s: EditSnapshot) -> Result<DocumentMetadata> {
    match engine
        .save_edits_with_target(s.into(), None)
        .recv_blocking()??
    {
        CommitReceipt::Committed { metadata, .. } => Ok(metadata),
        CommitReceipt::NotCommitted { error }
        | CommitReceipt::CommittedNeedsRecovery { error, .. } => Err(error),
    }
}

#[test]
fn edit_box_subset_reopen_and_rewrite() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("中文.pdf");
    std::fs::write(&path, fixture(1.))?;
    let engine = PdfEngine::new()?;
    let mut doc = engine.open(path.clone()).recv_blocking()??;
    let mut bx = sample_box(PageId(1), "中英测试 Ab9，。");
    for pass in 0..2 {
        if pass == 1 {
            bx.text = "第二次改字！\n新的正文 ABC".into();
            bx.style.family = "Microsoft YaHei".into();
            bx.style.bold = true;
        }
        let mut s = draft(&doc)?;
        s.changes
            .entry(bx.page_id)
            .or_default()
            .boxes
            .push(bx.clone());
        let s = Arc::new(s);
        let region = Region {
            scale: 1.,
            x: 20,
            y: 40,
            width: 480,
            height: 100,
        };
        let preview = engine
            .preview_page(s.clone(), bx.page_id, region)
            .recv_blocking()??;
        assert!(preview.bgra.chunks_exact(4).any(|p| p[2] < 100));
        assert!(
            engine
                .search(doc.id, bx.text.lines().next().unwrap().into())
                .recv_blocking()??
                .is_empty()
        );
        doc = committed(&engine, Arc::unwrap_or_clone(s))?;
        let after = engine
            .preview_page(draft(&doc)?.into(), bx.page_id, region)
            .recv_blocking()??;
        assert!(after.bgra == preview.bgra, "重开字形像素与保存前不一致");
        let size = std::fs::metadata(&path)?.len();
        let p = engine
            .probe_page(draft(&doc)?.into(), bx.page_id)
            .recv_blocking()??;
        assert_eq!(p.boxes.len(), 1);
        assert_eq!(p.boxes[0].box_id, bx.box_id);
        assert_eq!(p.boxes[0].text, bx.text);
        let line = bx.text.lines().next().unwrap();
        assert_eq!(
            engine.search(doc.id, line.into()).recv_blocking()??.len(),
            1
        );
        eprintln!("第 {} 次：{} B，回读 {:?}", pass + 1, size, p.boxes[0].text);
        assert!(size < 100_000, "字体未子集化");
        bx = p.boxes[0].clone();
    }
    let mut s = draft(&doc)?;
    s.changes
        .entry(bx.page_id)
        .or_default()
        .deleted_boxes
        .push(bx.box_id);
    let doc = committed(&engine, s)?;
    assert!(
        engine
            .probe_page(draft(&doc)?.into(), bx.page_id)
            .recv_blocking()??
            .boxes
            .is_empty()
    );
    engine.close(doc.id).recv_blocking()??;
    Ok(())
}
#[test]
fn edit_helvetica_chinese_fallback_preserves_background() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("重建.pdf");
    std::fs::write(&path, fixture(1.))?;
    let engine = PdfEngine::new()?;
    let doc = engine.open(path).recv_blocking()??;
    let mut s = draft(&doc)?;
    let id = s.pages[0].id;
    let p = engine.probe_page(s.clone().into(), id).recv_blocking()??;
    let a = p.lines[0].anchor.clone();
    assert!(p.lines[0].editable);
    assert_eq!(a.original, "AsakoView");
    assert_eq!(a.style.family, "Helvetica");
    s.changes
        .entry(id)
        .or_default()
        .replacements
        .push(PdfTextReplace {
            style: a.style.clone(),
            anchor: a,
            text: "中文".into(),
            mode: Default::default(),
        });
    let doc = committed(&engine, s)?;
    let text: String = engine
        .page_text(doc.id, 0)
        .recv_blocking()??
        .chars
        .iter()
        .map(|c| c.ch)
        .collect();
    assert_eq!(text, "中文");
    let image = engine
        .render(
            RasterKey {
                document: doc.id,
                page: 0,
                rotation: Rotation::R0,
                layer: Layer::Base { long_edge: 990 },
            },
            Priority::VisibleBase,
            ViewportClock::default().current(),
        )
        .recv_blocking()??;
    assert!(
        !image
            .bgra
            .chunks_exact(4)
            .any(|p| p[..3] == [255, 255, 255])
    );
    assert!(image.bgra.chunks_exact(4).any(|p| p[..3] == [0, 0, 0]));
    engine.close(doc.id).recv_blocking()??;
    Ok(())
}

#[test]
fn edit_page_table_clone_move_rotate_import_and_marks() -> Result<()> {
    use annotation::{Annotation, Color, LocalMark, Mark};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("页序.pdf");
    let other = dir.path().join("外部.pdf");
    std::fs::write(&path, fixture(1.))?;
    std::fs::write(&other, fixture(2.))?;
    let engine = PdfEngine::new()?;
    let doc = engine.open(path.clone()).recv_blocking()??;
    let mut s = draft(&doc)?;
    s.pages.push(PageSlot::a4(PageId(2), false));
    s.pages.push(PageSlot::a4(PageId(3), true));
    let doc = committed(&engine, s)?;
    let mut s = draft(&doc)?;
    let orig = s.pages[0].id;
    let duplicate = PageId(10);
    s.changes
        .entry(orig)
        .or_default()
        .boxes
        .push(sample_box(orig, "复制前"));
    s.duplicate(0, duplicate)?;
    s.changes.get_mut(&orig).unwrap().boxes[0].text = "复制后".into();
    s.pages[1].turn = Rotation::R90;
    s.pages.remove(3);
    s.pages.swap(0, 2);
    s.pages.insert(
        1,
        PageSlot {
            id: PageId(11),
            base_size: PageMetrics {
                width: 495.,
                height: 384.,
            },
            source: PageSource::ImportedPdf {
                path: other.clone(),
                source_stamp: storage::version(&other)?.unwrap(),
                page_index: 0,
            },
            turn: Rotation::R0,
            content_rev: 0,
        },
    );
    s.remap_marks(&[LocalMark {
        annotation: Annotation {
            id: 12,
            page: 0,
            color: Color::Rose,
            mark: Mark::Highlight(vec![TextRect {
                x: 30.,
                y: 40.,
                width: 50.,
                height: 15.,
            }]),
        },
        excerpt: "测试".into(),
    }])?;
    assert_eq!(s.marks.len(), 2);
    assert_eq!(s.marks[0].annotation.page, 2);
    assert_ne!(s.marks[0].annotation.id, s.marks[1].annotation.id);
    assert!(
        matches!(&s.marks[0].annotation.mark,Mark::Highlight(r) if r[0].x==713. && r[0].y==30.)
    );
    let doc = committed(&engine, s)?;
    assert_eq!(doc.pages.len(), 4);
    assert!((doc.pages[0].width - 595.28).abs() < 0.01);
    assert_eq!(doc.pages[1].height, 384.);
    assert_eq!(
        doc.pages[2],
        PageMetrics {
            width: 768.,
            height: 990.
        }
    );
    assert_eq!(
        doc.pages[3],
        PageMetrics {
            width: 990.,
            height: 768.
        }
    );
    for (query, i) in [("复制前", 2), ("复制后", 3)] {
        let hits = engine.search(doc.id, query.into()).recv_blocking()??;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].page, i);
    }
    let mut empty = draft(&doc)?;
    empty.pages.clear();
    assert!(committed(&engine, empty).is_err());
    engine.close(doc.id).recv_blocking()??;
    Ok(())
}

#[test]
fn edit_export_draft_images_text_markdown_docx_and_split_pdf() -> Result<()> {
    use PdfExportFormat::*;
    use std::{fs, io::Read, sync::atomic::AtomicBool};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("导出.pdf");
    fs::write(&path, fixture(1.))?;
    let engine = PdfEngine::new()?;
    let doc = engine
        .open_layer_background(path.clone(), None)
        .recv_blocking()??;
    let mut s = draft(&doc)?;
    let id = s.pages[0].id;
    s.changes
        .entry(id)
        .or_default()
        .boxes
        .push(sample_box(id, "草稿 & <正文>"));
    let img = dir.path().join("输入.png");
    image::RgbImage::from_pixel(48, 32, image::Rgb([0, 200, 42])).save(&img)?;
    let size = PageMetrics {
        width: 144.,
        height: 96.,
    };
    s.pages.push(PageSlot {
        id: PageId(9),
        base_size: size,
        source: PageSource::ImportedImage {
            path: img.clone(),
            source_stamp: storage::version(&img)?.unwrap(),
        },
        turn: Rotation::R0,
        content_rev: 0,
    });
    let s = Arc::new(s);
    let export = |format, name: &str, ranges| -> Result<std::path::PathBuf> {
        let out = dir.path().join(name);
        let mut opt = PdfExportOptions::new(format, out.clone());
        opt.ranges = ranges;
        engine
            .export(s.clone(), opt, Arc::new(AtomicBool::new(false)))
            .recv_blocking()??;
        Ok(out)
    };
    let png = export(Png, "out.png", vec![0..=0])?;
    let rgb = image::open(png)?.into_rgb8();
    assert_eq!(rgb.dimensions(), (2063, 1600));
    assert_eq!(rgb.get_pixel(1, 1).0, [255, 0, 0]);
    assert_eq!(rgb.get_pixel(2030, 1).0, [0, 0, 255]);
    for (format, name) in [(Jpeg, "out.jpg"), (Webp, "out.webp")] {
        let image = image::open(export(format, name, vec![1..=1])?)?.into_rgb8();
        assert_eq!(image.dimensions(), (300, 200));
        assert!(image.get_pixel(100, 100)[1] > 180);
    }
    let txt = fs::read_to_string(export(Txt, "out.txt", vec![])?)?;
    assert!(txt.contains("草稿 & <正文>") && !txt.contains('\r'));
    let md = fs::read_to_string(export(Markdown, "out.md", vec![])?)?;
    assert!(
        md.contains("草稿 &amp; &lt;正文&gt;") && md.contains("out.assets/image1.png"),
        "{md}"
    );
    assert_eq!(
        image::image_dimensions(dir.path().join("out.assets/image1.png"))?,
        (300, 200)
    );
    let file = fs::File::open(export(Docx, "out.docx", vec![])?)?;
    let mut zip = zip::ZipArchive::new(file)?;
    for name in [
        "[Content_Types].xml",
        "_rels/.rels",
        "word/document.xml",
        "word/styles.xml",
        "word/_rels/document.xml.rels",
    ] {
        let mut xml = String::new();
        zip.by_name(name)?.read_to_string(&mut xml)?;
        let tree = roxmltree::Document::parse(&xml)?;
        if name == "word/document.xml" {
            assert!(
                tree.descendants()
                    .any(|n| n.text() == Some("草稿 & <正文>"))
            );
            assert!(xml.contains("w:type=\"page\"") && xml.contains("r:embed=\"img1\""));
        }
    }
    assert!(zip.by_name("word/media/image1.png")?.size() > 0);
    let split = engine
        .open(export(Pdf, "split.pdf", vec![1..=1, 0..=0])?)
        .recv_blocking()??;
    assert_eq!(split.pages, [size, doc.pages[0]]);
    let image = engine
        .preview_page(
            draft(&split)?.into(),
            PageId(1),
            Region {
                scale: 1.,
                x: 64,
                y: 40,
                width: 20,
                height: 20,
            },
        )
        .recv_blocking()??;
    assert_eq!(&image.bgra[..4], &[42, 200, 0, 255]);
    assert_eq!(
        engine.search(split.id, "草稿".into()).recv_blocking()??[0].page,
        1
    );
    engine.close(split.id).recv_blocking()??;
    let cancelled = PdfExportOptions::new(Txt, dir.path().join("cancelled.txt"));
    assert!(
        engine
            .export(s, cancelled.clone(), Arc::new(AtomicBool::new(true)))
            .recv_blocking()?
            .unwrap_err()
            .is::<Cancelled>()
    );
    assert!(!cancelled.output.exists());
    assert_eq!(fs::read_to_string(path)?, fixture(1.));
    engine.close(doc.id).recv_blocking()??;
    Ok(())
}

/// 复用独立临时目录里的 Calibre 副本。全程不取文件名、原文或摘录内容作日志。
#[test]
#[ignore = "ASAKO_TEST_PDF 指定本地 Calibre 排版副本"]
fn large_book_stream() -> Result<()> {
    use std::time::{Duration, Instant};
    let path = std::env::var_os("ASAKO_TEST_PDF").unwrap();
    let engine = PdfEngine::new()?;
    let t = Instant::now();
    let doc = engine.open(path.clone().into()).recv_blocking()??;
    let n = doc.pages.len();
    eprintln!("pages={n} open={:?}", t.elapsed());
    assert!(n >= 8000);
    let clock = ViewportClock::default();
    let render = |page, detail| {
        let t = Instant::now();
        let (layer, priority) = if detail {
            (
                Layer::Detail(Tile {
                    level: Level::for_scale(1.),
                    col: 0,
                    row: 0,
                }),
                Priority::VisibleTile,
            )
        } else {
            (Layer::Base { long_edge: 500 }, Priority::VisibleBase)
        };
        let image = engine
            .render(
                RasterKey {
                    document: doc.id,
                    page,
                    rotation: Rotation::R0,
                    layer,
                },
                priority,
                clock.current(),
            )
            .recv_blocking()??;
        assert!(image.width > 0);
        Ok::<_, anyhow::Error>(t.elapsed())
    };
    let stream = engine.search_positions(doc.id, "韩立".into());
    let first = stream.recv_blocking()??;
    assert!(!first.hits.is_empty());
    let t = Instant::now();
    drop(stream);
    eprintln!(
        "cancel + render={:?} total={:?}",
        render(n / 2, true)?,
        t.elapsed()
    );
    let t = Instant::now();
    let stream = engine.search_positions(doc.id, "的".into());
    let mut hits = vec![];
    let mut offsets = vec![];
    let mut next = 50000;
    let mut tiles = vec![];
    while let Ok(batch) = stream.recv_blocking() {
        let batch = batch?;
        if hits.is_empty() {
            eprintln!(
                "first={:?} n={} tile={:?}",
                t.elapsed(),
                batch.hits.len(),
                render(n / 3, true)?
            );
            std::thread::sleep(Duration::from_secs(3));
            eprintln!("idle base={:?}", render(n / 4, false)?);
        }
        hits.extend(batch.hits);
        offsets.extend(batch.offsets);
        assert_eq!(hits.len(), offsets.len());
        if hits.len() >= next {
            eprintln!("hits={} elapsed={:?}", hits.len(), t.elapsed());
            next += 50000;
        }
        if tiles.len() < 64 {
            tiles.push(render((tiles.len() * 131) % n, tiles.len() % 2 == 0)?);
        }
    }
    tiles.sort();
    assert!(hits.len() > 100000 && hits.windows(2).all(|w| w[0].page <= w[1].page));
    let heap = hits.capacity() * size_of::<SearchMatch>()
        + hits
            .iter()
            .map(|h| h.rects.capacity() * size_of::<TextRect>())
            .sum::<usize>();
    assert_eq!(hits.len(), 251212);
    // 用同页多个命中的原始字符位置核对摘录，日志里只保留统计。
    let page = hits.get(hits.len() / 2).unwrap().page;
    let start = hits.partition_point(|h| h.page < page);
    let end = hits.partition_point(|h| h.page <= page).min(start + 64);
    assert!(end - start > 1);
    let visible = engine
        .search_previews(doc.id, page, offsets[start..end].to_vec())
        .recv_blocking()??;
    let text = engine.page_text(doc.id, page).recv_blocking()??;
    for (at, snippet) in offsets[start..end].iter().zip(&visible) {
        let pos = *at as usize;
        let expected = text.chars[pos.saturating_sub(7)..text.chars.len().min(pos + 35)]
            .iter()
            .map(|c| c.ch)
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(!snippet.is_empty() && *snippet == expected);
    }
    let strings = offsets.capacity() * size_of::<i32>();
    eprintln!(
        "done={:?} hits={} heap={heap} offsets={strings} tile p50={:?} max={:?} post={:?}",
        t.elapsed(),
        hits.len(),
        tiles[32],
        tiles.last(),
        render(n - 1, true)?
    );
    let t = Instant::now();
    drop((hits, offsets));
    eprintln!("drop={:?}", t.elapsed());
    let t = Instant::now();
    engine.close(doc.id).recv_blocking()??;
    eprintln!("close={:?}", t.elapsed());
    Ok(())
}

/// 门禁：不借用应用状态或本地侧车。在每轮断开文档后从实际 PDF 读回标记和真字。
#[test]
fn header_mixed_roundtrip() -> Result<()> {
    use annotation::{Annotation, Color, LocalMark, Mark};
    use pdfium_render::prelude::{PdfPageAnnotationCommon, Pdfium, PdfiumLibraryBindingsAccessor};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("中文校样.pdf");
    std::fs::write(
        &path,
        page_fixture(1., "/CropBox [24 30 954 738] /Rotate 90"),
    )?;
    let e = PdfEngine::new()?;
    eprintln!("DLL: {}", locate_pdfium()?.display());
    let open = || e.open(path.clone()).recv_blocking().unwrap();
    let save = |s| -> Result<()> {
        let doc = committed(&e, s)?;
        e.close(doc.id).recv_blocking()??;
        Ok(())
    };
    let inspect = |path: &std::path::Path, index: usize, annot: bool| -> Result<_> {
        let pdf = Pdfium::default();
        let file = pdf.load_pdf_from_file(path, None)?;
        let page = file.pages().get(index.try_into()?)?;
        if annot {
            assert!(
                page.annotations()
                    .iter()
                    .any(|a| a.contents().as_deref() == Some("保留批注"))
            )
        }
        let b = page.bindings();
        edit::header::scan(b, b.get_handle_from_page(&page), true)
    };
    let mut s = draft(&open()?)?;
    s.pages.insert(0, PageSlot::a4(PageId(20), false));
    s.pages.push(PageSlot::a4(PageId(21), true));
    s.changes
        .entry(PageId(1))
        .or_default()
        .boxes
        .push(sample_box(PageId(1), "普通中文框"));
    s.marks.push(LocalMark {
        annotation: Annotation {
            id: 42,
            page: 1,
            color: Color::Sky,
            mark: Mark::Note {
                position: (100., 100.),
                text: "保留批注".into(),
            },
        },
        excerpt: String::new(),
    });
    let layer = s.committed_layer();
    let notes = s.marks.clone();
    save(s)?;
    let mut s = draft(&open()?)?;
    s.pages[1].turn = Rotation::R90;
    let mut rule = HeaderFooterSpec {
        skip_first: true,
        file: "中文校样.pdf".into(),
        date: "2027-01-01".into(),
        rgba: [12, 34, 56, 128],
        ..Default::default()
    };
    rule.slots[0] = "{file}".into();
    rule.slots[4] = "第 {page} 页 / 共 {pages} 页".into();
    s.header_footer = HeaderFooter::Set(Arc::new(rule.clone()));
    save(s)?;
    assert!(inspect(&path, 0, false)?.is_empty());
    let items = inspect(&path, 1, true)?;
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].text, rule.file);
    assert_eq!(items[1].text, "第 1 页 / 共 3 页");
    assert_eq!(items[0].rgba, rule.rgba);
    let [a, b, c, d, x, y] = items[0].matrix;
    assert_eq!([a, b, c, d], [-1., 0., 0., -1.]);
    assert!(
        (x - (954. - 15. * 72. / 25.4)).abs() < 0.02
            && (y - (30. + 10. * 72. / 25.4 + 11.)).abs() < 0.02
    );
    assert_eq!(inspect(&path, 2, false)?[1].text, "第 2 页 / 共 3 页");
    let mut s = draft(&open()?)?;
    let read = e
        .headers(s.document, s.source_stamp)
        .recv_blocking()??
        .unwrap();
    assert_eq!(read, rule);
    assert_eq!(
        e.search(s.document, "中文校样".into())
            .recv_blocking()??
            .len(),
        2
    );
    let copied: String = e
        .page_text(s.document, 1)
        .recv_blocking()??
        .chars
        .iter()
        .map(|c| c.ch)
        .collect();
    assert!(copied.contains("中文校样.pdf"), "{copied}");
    let mut rule = read;
    rule.ranges = vec![1..=1];
    rule.slots[4] = "新版 {page}/{count} · {date}".into();
    s.header_footer = HeaderFooter::Set(Arc::new(rule.clone()));
    save(s)?;
    let items = inspect(&path, 1, true)?;
    assert_eq!(items.len(), 2);
    assert_eq!(items[1].text, "新版 1/1 · 2027-01-01");
    assert!(inspect(&path, 2, false)?.is_empty());
    let doc = open()?;
    e.save_annotations(doc.id, None, layer, notes)
        .recv_blocking()??;
    e.close(doc.id).recv_blocking()??;
    assert_eq!(items, inspect(&path, 1, true)?);
    let s = draft(&open()?)?;
    let split = dir.path().join("拆分.pdf");
    let mut opts = PdfExportOptions::new(PdfExportFormat::Pdf, split.clone());
    opts.ranges = vec![1..=1];
    e.export(Arc::new(s.clone()), opts, Default::default())
        .recv_blocking()??;
    assert_eq!(inspect(&split, 0, true)?, items);
    let mut imported = s.clone();
    imported.pages.push(PageSlot {
        id: PageId(19),
        base_size: s.pages[1].base_size,
        turn: Rotation::R0,
        content_rev: 0,
        source: PageSource::ImportedPdf {
            path: split.clone(),
            source_stamp: storage::version(&split)?.unwrap(),
            page_index: 0,
        },
    });
    let dest = dir.path().join("导入.pdf");
    e.export(
        Arc::new(imported),
        PdfExportOptions::new(PdfExportFormat::Pdf, dest.clone()),
        Default::default(),
    )
    .recv_blocking()??;
    assert_eq!(inspect(&dest, 3, true)?, items);
    let mut s = s;
    s.header_footer = HeaderFooter::Clear;
    save(s)?;
    for i in 0..3 {
        assert!(inspect(&path, i, i == 1)?.is_empty())
    }
    let s = draft(&open()?)?;
    assert!(
        e.headers(s.document, s.source_stamp)
            .recv_blocking()??
            .is_none()
    );
    for word in ["新版", "中文校样", "第 1 页"] {
        assert!(
            e.search(s.document, word.into())
                .recv_blocking()??
                .is_empty()
        )
    }
    let probe = e
        .probe_page(Arc::new(s.clone()), PageId(2))
        .recv_blocking()??;
    assert_eq!(probe.boxes.len(), 1);
    assert_eq!(probe.boxes[0].text, "普通中文框");
    e.close(s.document).recv_blocking()??;
    Ok(())
}

#[test]
fn headers_across_all_exports_and_renumber() -> Result<()> {
    use PdfExportFormat::*;
    use std::io::Read;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("带页码.pdf");
    std::fs::write(&path, fixture(1.))?;
    let engine = PdfEngine::new()?;
    let meta = engine.open(path.clone()).recv_blocking()??;
    assert_eq!(engine.check_edit(meta.id)?, None);
    let mut s = draft(&meta)?;
    for i in 2..=5 {
        s.pages.push(PageSlot::a4(PageId(i), false));
    }
    let rule = HeaderFooterSpec {
        slots: [
            "校对稿".into(),
            "居中".into(),
            "{file}".into(),
            "{date}".into(),
            "{page}/{pages}/{count}".into(),
            "页尾".into(),
        ],
        file: "带页码.pdf".into(),
        date: "2027-01-01".into(),
        start: 9,
        skip_first: true,
        rgba: [0, 64, 128, 128],
        bold: true,
        ..Default::default()
    };
    s.header_footer = HeaderFooter::Set(Arc::new(rule.clone()));
    let s = Arc::new(s);
    let export = |f, name: &str, renumber: bool, range| -> Result<_> {
        let path = dir.path().join(name);
        let mut options = PdfExportOptions::new(f, path.clone());
        options.renumber = renumber;
        options.ranges = range;
        options.dpi = 72;
        engine
            .export(s.clone(), options, Default::default())
            .recv_blocking()??;
        Ok(path)
    };
    for (f, name) in [
        (Png, "proof.png"),
        (Jpeg, "proof.jpg"),
        (Webp, "proof.webp"),
    ] {
        let img = image::open(export(f, name, false, vec![1..=1])?)?.to_rgb8();
        let ink = img.rows().take(65).flatten().filter(|p| p[0] < 220).count();
        assert!(ink > 30, "{name} 缺少页眉");
        if f == Png {
            assert!(img.pixels().all(|p| p[0] >= 125), "重复叠印")
        }
    }
    let range = vec![4..=4, 1..=1];
    for (f, name) in [
        (Txt, "proof.txt"),
        (Markdown, "proof.md"),
        (Docx, "proof.docx"),
    ] {
        let out = export(f, name, false, range.clone())?;
        let data = if f == Docx {
            let mut z = zip::ZipArchive::new(std::fs::File::open(out)?)?;
            let mut data = String::new();
            z.by_name("word/document.xml")?.read_to_string(&mut data)?;
            data
        } else {
            std::fs::read_to_string(out)?
        };
        assert_eq!(data.matches("校对稿").count(), 2, "{name}");
        assert_eq!(data.matches("页尾").count(), 2, "{name}");
        assert!(
            data.contains("12/5/4") && data.contains("9/5/4"),
            "{name} {data}"
        );
    }
    for (renumber, name, expected) in [
        (false, "沿用.pdf", ["12/5/4", "9/5/4"]),
        (true, "重编.pdf", ["9/2/2", "10/2/2"]),
    ] {
        let split = engine
            .open(export(Pdf, name, renumber, range.clone())?)
            .recv_blocking()??;
        let mut copy = draft(&split)?;
        let restored = engine
            .headers(split.id, copy.source_stamp)
            .recv_blocking()??
            .unwrap();
        for (i, number) in expected.iter().enumerate() {
            assert_eq!(
                restored.expand(&restored.slots[4], restored.number(i, 2).unwrap())?,
                *number
            );
            let text = engine.page_text(split.id, i).recv_blocking()??.text();
            assert!(text.contains(number), "{name}: {text}");
        }
        let PagePart::Text(t) = engine
            .export_part(Arc::new(copy.clone()), 0, false, PageRequest::Text)
            .recv_blocking()??
        else {
            panic!()
        };
        assert_eq!(t.matches("校对稿").count(), 1);
        assert!(t.starts_with("校对稿") && t.ends_with("页尾"));
        let p = engine
            .probe_page(Arc::new(copy.clone()), PageId(1))
            .recv_blocking()??;
        assert!(p.lines.is_empty() && p.boxes.is_empty(), "受管文字误入正文");
        copy.header_footer = HeaderFooter::Set(Arc::new(restored));
        committed(&engine, copy)?;
        engine.close(split.id).recv_blocking()??;
    }
    // 0% 不是移除。仍要能从 PDF 找回可编辑规则，图片则不应留下底板或残影。
    let mut hidden = (*s).clone();
    let mut transparent = rule.clone();
    transparent.rgba[3] = 0;
    hidden.header_footer = HeaderFooter::Set(Arc::new(transparent));
    let out = dir.path().join("透明.pdf");
    let mut opts = PdfExportOptions::new(Pdf, out.clone());
    opts.ranges = vec![1..=1];
    engine
        .export(Arc::new(hidden), opts, Default::default())
        .recv_blocking()??;
    let doc = engine.open(out).recv_blocking()??;
    let mut hidden = draft(&doc)?;
    let recovered = engine
        .headers(doc.id, hidden.source_stamp)
        .recv_blocking()??
        .unwrap();
    assert_eq!(recovered.rgba[3], 0);
    hidden.header_footer = HeaderFooter::Set(Arc::new(recovered));
    let out = dir.path().join("透明.png");
    let mut opts = PdfExportOptions::new(Png, out.clone());
    opts.dpi = 72;
    engine
        .export(Arc::new(hidden), opts, Default::default())
        .recv_blocking()??;
    assert!(
        image::open(out)?
            .to_rgb8()
            .pixels()
            .all(|p| p.0 == [255; 3])
    );
    engine.close(doc.id).recv_blocking()??;
    let mut broken = (*s).clone();
    let mut invalid = rule;
    invalid.slots[0] = "不能写\u{10ffff}".into();
    broken.header_footer = HeaderFooter::Set(Arc::new(invalid));
    let err = committed(&engine, broken).unwrap_err();
    let reason = format!("{err:#}");
    assert!(
        reason.contains("第 2 页槽位 1") && reason.contains("U+10FFFF"),
        "{reason}"
    );
    assert_eq!(std::fs::read_to_string(&path)?, fixture(1.));
    engine.close(meta.id).recv_blocking()??;
    Ok(())
}

#[test]
fn edited_thumbnail_ticket_and_generation_are_honored() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("工单.pdf");
    std::fs::write(&path, fixture(1.))?;
    let engine = PdfEngine::new()?;
    let doc = engine.open(path).recv_blocking()??;
    let mut s = draft(&doc)?;
    s.pages[0].turn = Rotation::R90;
    let s = Arc::new(s);
    let clock = ViewportClock::default();
    let region = Layer::Base { long_edge: 144 }
        .region(s.pages[0].size())
        .unwrap();
    let issue = |generation, ticket| {
        engine.preview_tracked(
            s.clone(),
            PageId(1),
            region,
            Priority::Thumbnail,
            generation,
            ticket,
        )
    };
    let t = PaintTicket::new(Priority::Thumbnail, 0);
    assert!(t.withdraw());
    let cancelled = issue(clock.current(), t).recv_blocking()?;
    assert!(matches!(cancelled,Err(err) if err.is::<Cancelled>()));
    let stale = clock.current();
    clock.advance();
    let cancelled = issue(stale, PaintTicket::new(Priority::Thumbnail, 0)).recv_blocking()?;
    assert!(matches!(cancelled,Err(err) if err.is::<Cancelled>()));
    let t = PaintTicket::new(Priority::Thumbnail, 0);
    assert!(t.rank() > PaintTicket::new(Priority::VisibleTile, 999).rank());
    let raster = issue(clock.current(), t.clone()).recv_blocking()??;
    assert!(!t.withdraw() && raster.height == 144);
    engine.close(doc.id).recv_blocking()??;
    Ok(())
}

/// 只构造签名字典，验证编辑门禁按对象存在性判断，不涉及证书内容。
#[test]
fn signature_field_prevents_edit_before_and_at_commit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("签名栏.pdf");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /SigFlags 3 >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] /Annots [4 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /FT /Sig /T (sign) /P 3 0 R /Rect [0 0 20 10] /V 5 0 R >>",
        "<< /Type /Sig /Filter /Adobe.PPKLite /Contents <0000> >>",
    ];
    let mut pdf = String::from("%PDF-1.5\n");
    let mut xref = String::from("xref\n0 6\n0000000000 65535 f \n");
    for (i, obj) in objects.iter().enumerate() {
        xref.push_str(&format!("{:010} 00000 n \n", pdf.len()));
        pdf.push_str(&format!("{} 0 obj\n{}\nendobj\n", i + 1, obj));
    }
    let pdf = format!(
        "{pdf}{xref}trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
        pdf.len()
    );
    std::fs::write(&path, &pdf)?;
    let engine = PdfEngine::new()?;
    let doc = engine.open(path.clone()).recv_blocking()??;
    assert_eq!(engine.check_edit(doc.id)?, Some(Restriction::Signed));
    let mut s = draft(&doc)?;
    s.pages[0].turn = Rotation::R90;
    assert!(format!("{:#}", committed(&engine, s).unwrap_err()).contains("不能修改已签名文档"));
    assert_eq!(std::fs::read_to_string(path)?, pdf);
    engine.close(doc.id).recv_blocking()??;
    assert!(engine.check_edit(doc.id).is_err());
    Ok(())
}
