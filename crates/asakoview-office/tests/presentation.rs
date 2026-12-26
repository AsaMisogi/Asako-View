mod fixtures;
#[test]
#[ignore = "ASAKO_LEGACY 指向从中文版 Training 另存的 PowerPoint 97–2003 文件"]
fn training_ppt() -> Result<()> {
    let path = std::env::var("ASAKO_LEGACY")?;
    let deck = verify(&PdfEngine::new()?, Path::new(&path), None, Some("培训"))?;
    for s in &deck.slides {
        println!(
            "{} {} {}",
            s.number,
            s.title,
            s.notes.chars().take(12).collect::<String>()
        )
    }
    assert_eq!(deck.slides.len(), 19);
    assert_eq!(
        deck.slides.iter().filter(|s| !s.notes.is_empty()).count(),
        13
    );
    Ok(())
}
use anyhow::Result;
use asakoview_core::{DocumentBackend, tile::*};
use asakoview_office::presentation::*;
use asakoview_pdf::PdfEngine;
use image::{Rgb, RgbImage};
use std::{fs, path::Path};

fn verify(
    engine: &PdfEngine,
    src: &Path,
    proof: Option<&Path>,
    query: Option<&str>,
) -> Result<DeckInfo> {
    let (deck, pdf) = paginate(src)?;
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("deck.pdf");
    fs::write(&path, &pdf)?;
    let meta = engine.open(path).recv_blocking()??;
    assert_eq!(meta.pages.len(), deck.slides.len());
    let mut contact = RgbImage::new(4 * 362, deck.slides.len().div_ceil(4) as u32 * 272);
    let mut han = 0;
    for (page, size) in meta.pages.iter().enumerate() {
        assert!(
            (size.width - deck.width as f64).abs() < 0.02
                && (size.height - deck.height as f64).abs() < 0.02
        );
        let raster = engine
            .render(
                RasterKey {
                    document: meta.id,
                    page,
                    rotation: Default::default(),
                    layer: Layer::Base { long_edge: 720 },
                },
                Priority::VisibleTile,
                ViewportClock::default().current(),
            )
            .recv_blocking()??;
        let pixels = &raster.bgra;
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[..3] != pixels[..3])
                .count()
                > 80,
            "{src:?}: page {}",
            page + 1
        );
        let text = engine
            .page_text(meta.id, page)
            .recv_blocking()??
            .chars
            .into_iter()
            .map(|c| c.ch)
            .collect::<String>();
        assert!(!text.contains('�'), "{src:?} {page}");
        if text.chars().any(|ch| ('一'..='龥').contains(&ch)) {
            han += 1
        }
        if query == Some("中文测试") {
            if page == 0 {
                assert!(
                    text.contains("中文测试") && text.contains("Asako") && text.contains("合并"),
                    "{text}"
                );
                assert!(!text.contains("提示") && !text.contains("忽略") && !text.contains("备注"));
                // 背景裁去红色左半边，母版主题块和旋转组落在预期位置。像素按 BGRA 读取。
                let pixel = |x: usize, y: usize| &pixels[(y * 720 + x) * 4..][..3];
                assert_eq!(pixel(5, 5), [255, 0, 0]);
                assert_eq!(pixel(35, 35), [0x66, 0x55, 0x44]);
                assert_eq!(pixel(335, 180), [0, 255, 0]);
                assert!(
                    !engine
                        .search(meta.id, "Asako".into())
                        .recv_blocking()??
                        .is_empty()
                );
            } else {
                assert!(text.contains("Second"));
                assert_ne!(pixels[..3], pixels[719 * 4..719 * 4 + 3]);
            }
        }
        if query == Some("旧版") {
            assert!(!text.contains("deleted") && !text.contains("讲稿"));
            if page == 0 {
                assert!(text.contains("正文"));
                assert!(
                    pixels
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .any(|p| p[..3] == [255, 0, 0])
                )
            }
        }
        if proof.is_some() {
            let im = RgbImage::from_fn(raster.width, raster.height, |x, y| {
                let i = ((y * raster.width + x) * 4) as usize;
                Rgb([pixels[i + 2], pixels[i + 1], pixels[i]])
            });
            let thumb = image::imageops::thumbnail(&im, 360, raster.height / 2);
            image::imageops::replace(
                &mut contact,
                &thumb,
                (page % 4) as i64 * 362,
                (page / 4) as i64 * 272,
            );
        }
    }
    if let Some(q) = query {
        let hits = engine.search(meta.id, q.into()).recv_blocking()??;
        assert!(
            hits.iter().any(|h| !h.rects.is_empty()),
            "not searchable: {q}"
        )
    }
    if let Some(dir) = proof {
        contact.save(dir.join(format!(
            "w2-{}-{}.png",
            src.parent().unwrap().file_name().unwrap().to_string_lossy(),
            src.file_stem().unwrap().to_string_lossy()
        )))?;
    }
    engine.close(meta.id).recv_blocking()??;
    println!(
        "{}: {} pages, {} Han, {} notes, {} bytes; warnings: {:?}",
        src.display(),
        deck.slides.len(),
        han,
        deck.slides.iter().filter(|s| !s.notes.is_empty()).count(),
        pdf.len(),
        deck.slides
            .iter()
            .filter(|s| !s.warnings.is_empty())
            .map(|s| (s.number, &s.warnings))
            .collect::<Vec<_>>()
    );
    Ok(deck)
}

#[test]
#[ignore = "ASAKO_TEMPLATES 指向已安装 Office 的 Templates；可设 ASAKO_PROOFS 输出抽检拼图"]
fn templates() -> Result<()> {
    let engine = PdfEngine::new()?;
    let dir = std::env::var("ASAKO_TEMPLATES")?;
    let out = std::env::var_os("ASAKO_PROOFS");
    for lang in ["2052", "1033"] {
        for (name, n) in [
            ("Training", 19),
            ("ClassicPhotoAlbum", 7),
            ("ContemporaryPhotoAlbum", 6),
            ("Pitchbook", 6),
            ("QuizShow", 8),
            ("WidescreenPresentation", 8),
        ] {
            let path = Path::new(&dir).join(lang).join(format!("{name}.potx"));
            let query = (name == "Training" && lang == "2052").then_some("培训");
            let deck = verify(&engine, &path, out.as_deref().map(Path::new), query)?;
            assert_eq!(deck.slides.len(), n);
            if name == "Training" {
                assert_eq!(
                    deck.slides.iter().filter(|s| !s.notes.is_empty()).count(),
                    13
                )
            }
        }
    }
    Ok(())
}
