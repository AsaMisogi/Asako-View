use super::*;
use crate::PdfEngine;
use asakoview_core::{DocumentBackend, TextRect};

fn fixture(objects: &[impl AsRef<str>]) -> String {
    let mut pdf = String::from("%PDF-1.7\n");
    let mut refs = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (i, obj) in objects.iter().enumerate() {
        refs.push_str(&format!("{:010} 00000 n \n", pdf.len()));
        pdf.push_str(&format!("{} 0 obj\n{}\nendobj\n", i + 1, obj.as_ref()));
    }
    format!(
        "{pdf}{refs}trailer\n<< /Root 1 0 R /Size {} >>\nstartxref\n{}\n%%EOF\n",
        objects.len() + 1,
        pdf.len()
    )
}

/// 手写最小 PDF，保证不会由生成库悄悄重写坐标、动作、名字树或页码。
#[test]
fn native_links_crop_rotation_destinations_and_labels() -> Result<()> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /PageLabels << /Nums [0 << /S /r >> 1 << /S /D >>] >> /Names << /Dests << /Names [(chapter) [3 0 R /XYZ 120 290 null]] >> >> >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [10 20 500 600] >>",
        "<< /Type /Page /Parent 2 0 R /CropBox [50 60 580 550] /Rotate 90 /Annots [5 0 R 6 0 R 7 0 R 8 0 R 9 0 R 10 0 R 11 0 R 12 0 R 13 0 R] >>",
        "<< /Type /Page /Parent 2 0 R /CropBox [20 40 440 520] >>",
        "<< /Subtype /Link /Rect [80 120 140 150] /A << /S /GoTo /D [4 0 R /XYZ null 315 0] >> >>",
        "<< /Subtype /Link /Rect [80 220 140 250] /Dest (chapter) >>",
        "<< /Subtype /Link /Rect [80 310 170 350] /QuadPoints [80 350 110 350 80 340 110 340 130 320 170 320 130 310 170 310] /A << /S /URI /URI (https://example.com/中文) >> >>",
        "<< /Subtype /Link /Rect [90 110 140 120] /A << /S /URI /URI (javascript:bad) >> >>",
        "<< /Subtype /Link /Rect [90 130 140 140] /A << /S /URI /URI (file:///local) >> >>",
        "<< /Subtype /Link /Rect [90 150 140 160] /A << /S /URI /URI (mailto:test@example.com) >> >>",
        "<< /Subtype /Link /Rect [90 170 140 180] /A << /S /URI /URI (http://example.com/) >> >>",
        "<< /Subtype /Link /Rect [90 190 140 200] /A << /S /Launch /F (bad.exe) >> >>",
        "<< /Subtype /Link /Rect [90 210 140 220] /Dest [4 0 R /FitH 400] >>",
    ];
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("links.pdf");
    std::fs::write(&path, fixture(&objects))?;
    let engine = PdfEngine::new()?;
    let doc = engine.open(path).recv_blocking()??;
    let native = engine.page_links(doc.id, 0).recv_blocking()??;
    let links = &native.links;
    assert_eq!(links.len(), 9);
    assert_eq!(
        links[0].rects,
        [TextRect {
            x: 60.,
            y: 30.,
            width: 30.,
            height: 60.
        }]
    );
    for (index, page, top) in [(0, 1, 205.), (1, 0, 70.), (8, 1, 120.)] {
        assert_eq!(links[index].target, LinkTarget::Page { page, top: None });
        let location = native.location(index).unwrap();
        assert_eq!(
            engine.link_top(doc.id, location).recv_blocking()??,
            Some(top)
        );
    }
    assert_eq!(
        links[2].rects,
        [
            TextRect {
                x: 280.,
                y: 30.,
                width: 10.,
                height: 30.
            },
            TextRect {
                x: 250.,
                y: 80.,
                width: 10.,
                height: 40.
            }
        ]
    );
    for (i, url) in [
        (2, "https://example.com/中文"),
        (5, "mailto:test@example.com"),
        (6, "http://example.com/"),
    ] {
        assert_eq!(links[i].target, LinkTarget::Uri(url.into()));
    }
    for i in [3, 4, 7] {
        assert_eq!(links[i].target, LinkTarget::Inactive);
    }
    let labels = engine.page_labels(doc.id).recv_blocking()??;
    assert_eq!(labels["i"], Some(0));
    assert_eq!(labels["1"], Some(1));
    engine.close(doc.id).recv_blocking()??;
    Ok(())
}

#[test]
fn large_label_tree_is_batched_and_shared() -> Result<()> {
    // 两个视口同时请求，末页刻意不落在整批边界，覆盖复用与最后一个不完整批次。
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large.pdf");
    let kids = (3..1028).map(|i| format!("{i} 0 R ")).collect::<String>();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /PageLabels << /Nums [0 << /S /r >> 10 << /S /D >>] >> >>"
            .into(),
        format!("<< /Type /Pages /Kids [{kids}] /Count 1025 /MediaBox [0 0 450 720] >>"),
    ];
    objects.resize(1027, "<< /Type /Page /Parent 2 0 R >>".into());
    std::fs::write(&path, fixture(&objects))?;
    let engine = PdfEngine::new()?;
    let doc = engine.open(path).recv_blocking()??;
    assert_eq!(doc.pages.len(), 1025);
    let a = engine.page_labels(doc.id);
    let b = engine.page_labels(doc.id);
    let labels = a.recv_blocking()??;
    assert!(Arc::ptr_eq(&labels, &b.recv_blocking()??));
    assert_eq!(labels["x"], Some(9));
    assert_eq!(labels["1"], Some(10));
    assert_eq!(labels["1015"], Some(1024));
    engine.close(doc.id).recv_blocking()??;
    Ok(())
}
