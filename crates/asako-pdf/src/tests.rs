//! 完全自造的彩色矢量样张，不依赖用户的书。跨越两条瓦片缝，右边和下边均有残块。
//! 在 Windows 上先运行 scripts/fetch-pdfium.ps1，测试实际加载 DLL 而不是模拟渲染。
use super::*;
use anyhow::Result;
use asako_core::{tile::*, viewport::Rotation, *};

fn fixture(scale: f64) -> String {
    let stream = "1 0 0 rg 0 0 720 768 re f\n0 0 1 rg 720 0 270 768 re f\n0 0 0 rg BT /F 36 Tf 476 440 Td (Asako) Tj ET\n";
    // 同一参考内容缩成 1/64 物理页，令 6400% 的真实栅格结果也能与独立整图逐字节比较。
    let stream = format!("{} 0 0 {} 0 0 cm\n{stream}", 1. / scale, 1. / scale);
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Contents 4 0 R /Resources << /Font << /F 5 0 R >> >> >>",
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
        assert_eq!(chars.selection(0..5).as_deref(), Some("Asako"));
        let r = chars.chars[0].bounds.unwrap();
        assert!((470.0..485.0).contains(&(r.x * scale)) && (290.0..315.0).contains(&(r.y * scale)));
        let hits = engine.search(doc.id, "Asako".into()).recv_blocking()??;
        assert_eq!(hits.len(), 1);
        assert!(!hits[0].rects.is_empty());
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
