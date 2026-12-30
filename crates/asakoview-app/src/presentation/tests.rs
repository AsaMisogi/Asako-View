use super::*;

#[test]
fn refuse_existing_source_even_with_pdf_extension() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("renamed.pdf");
    let pdf = tmp.path().join("internal.pdf");
    fs::write(&path, b"source")?;
    fs::write(&pdf, b"%PDF-")?;
    assert!(save_copy(&pdf, &path).is_err());
    let alias = tmp.path().join("link.pdf");
    fs::hard_link(&path, &alias)?;
    assert!(save_copy(&pdf, &alias).is_err());
    assert_eq!(fs::read(&path)?, b"source");
    let target = tmp.path().join("copy.pdf");
    save_copy(&pdf, &target)?;
    assert_eq!(fs::read(target)?, b"%PDF-");
    Ok(())
}
#[test]
fn installer_presentation_opt_in_matches_core() {
    let script = include_str!("../../../../scripts/AsakoView.iss");
    let line = script
        .lines()
        .find(|s| s.starts_with("Name: \"presentation\";"))
        .unwrap();
    assert!(line.contains("Flags: unchecked"));
    let exts = DocumentKind::EXTENSIONS
        .iter()
        .find(|(k, _)| *k == DocumentKind::Presentation)
        .unwrap()
        .1;
    assert!(script.contains(&format!("AddFormat('presentation', '{}');", exts.join(","))));
}
#[test]
fn renamed_zip_and_session_contract() -> Result<()> {
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};
    let temp = tempfile::tempdir()?;
    let src = temp.path().join("slide.jpg");
    let mut z = ZipWriter::new(fs::File::create(&src)?);
    for (part, text) in [
        (
            "[Content_Types].xml",
            r#"<Types><Override PartName="/doc.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideshow.main+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<Relationships><Relationship Id="doc" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="doc.xml"/></Relationships>"#,
        ),
        (
            "doc.xml",
            r#"<presentation xmlns="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sldIdLst><sldId id="256" r:id="one"/><sldId id="257" r:id="bad"/></sldIdLst></presentation>"#,
        ),
        (
            "_rels/doc.xml.rels",
            r#"<Relationships><Relationship Id="one" Type="slide" Target="slide.xml"/><Relationship Id="bad" Type="slide" Target="missing.xml"/></Relationships>"#,
        ),
        ("slide.xml", r#"<sld show="0"><cSld><spTree/></cSld></sld>"#),
    ] {
        z.start_file(part, SimpleFileOptions::default())?;
        z.write_all(text.as_bytes())?
    }
    z.finish()?;
    assert_eq!(compat::detect(&src), Some(DocumentKind::Presentation));
    let engine = PdfEngine::new()?;
    let (meta, first) = open(&engine, &src, Some(temp.path()))?;
    let (again, second) = open(&engine, &src, Some(temp.path()))?;
    assert_eq!(meta.kind, DocumentKind::Presentation);
    assert_eq!(meta.path, src);
    assert!(first.info.slides[0].hidden);
    assert!(first.info.slides[1].warnings.contains(&Warning::Damaged));
    assert_eq!(first.pdf, second.pdf);
    assert!(first.pdf.starts_with(temp.path().join("presentations")));
    let prefs = WindowPrefs {
        paper_preset: PaperChoice::Preset(PaperId::Green),
        page_layout: asakoview_core::config::PageLayoutMode::Double,
        ..Default::default()
    };
    let mut s = DocumentSession::new(Arc::new(meta), 1u64.into(), &prefs);
    s.arrange(&prefs);
    assert_eq!(s.paged, Some(0));
    assert_eq!(s.layout.spread_range(0), 0..1);
    assert!(s.capabilities().paper_colors);
    engine.close(s.meta.id).recv_blocking()??;
    engine.close(again.id).recv_blocking()??;
    for ext in ["docx", "xlsx", "epub", "zip"] {
        let path = temp.path().join(format!("plain.{ext}"));
        let mut z = ZipWriter::new(fs::File::create(&path)?);
        z.start_file("dummy", SimpleFileOptions::default())?;
        z.finish()?;
        assert_eq!(compat::detect(&path), DocumentKind::from_path(&path));
    }
    Ok(())
}

#[test]
#[ignore = "仅按明确请求，在装有 PowerPoint 的 Windows 上验证后台增强版式"]
fn powerpoint_export() -> Result<()> {
    let src = PathBuf::from(std::env::var_os("ASAKO_PPT_SAMPLE").unwrap());
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("副本 1.potx");
    fs::copy(&src, &path)?;
    let cache = Some(tmp.path());
    assert!(Mode::PowerPoint.available());
    let engine = PdfEngine::new()?;
    let (meta, base) = open(&engine, &path, cache)?;
    let (other, enhanced) = prepare(&engine, &path, cache, Mode::PowerPoint, Some(&base))?;
    assert_eq!(other.kind, DocumentKind::Presentation);
    assert_eq!(other.path, path);
    assert_ne!(enhanced.pdf, base.pdf);
    assert_eq!(other.pages.len(), meta.pages.len());
    let text = engine.page_text(other.id, 0).recv_blocking()??;
    assert!(!text.chars.is_empty());
    println!(
        "PowerPoint: {} slides, {} bytes, {} chars on first slide",
        other.pages.len(),
        enhanced.pdf.metadata()?.len(),
        text.chars.len()
    );
    engine.close(other.id).recv_blocking()??;
    engine.close(meta.id).recv_blocking()??;
    Ok(())
}
