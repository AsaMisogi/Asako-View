//! 对文件本身做往返，不把“保存返回成功”当成正文、附件仍在的证据。
use anyhow::Result;
use asakoview_office::OfficeFile;
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

fn part(path: &Path, name: &str) -> Result<String> {
    let mut zip = ZipArchive::new(fs::File::open(path)?)?;
    let mut s = String::new();
    zip.by_name(name)?.read_to_string(&mut s)?;
    Ok(s)
}

#[test]
fn new_word_edit_again_and_guard_external_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("随笔.docx");
    let (draft, text) = OfficeFile::blank(false)?;
    assert!(text.is_empty());
    let saved = draft.save(&path, "标题\n\n汉字 & < > 😀\n结尾")?;
    let doc = "标题\n第二段\t结束";
    let saved = saved.save(&path, doc)?;
    assert_eq!(OfficeFile::load(&path)?.1, doc);
    fs::write(&path, b"changed elsewhere")?;
    assert!(saved.save(&path, "不能覆盖").is_err());
    let copy = dir.path().join("恢复.docx");
    saved.save(&copy, "另存为可恢复")?;
    assert_eq!(OfficeFile::load(&copy)?.1, "另存为可恢复");
    assert_eq!(fs::read(path)?, b"changed elsewhere");
    Ok(())
}

#[test]
fn edit_keeps_run_styles_and_unrelated_parts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("原文.docx");
    let mut zip = ZipWriter::new(fs::File::create(&path)?);
    zip.start_file("word/document.xml", SimpleFileOptions::default())?;
    zip.write_all(r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>晨光</w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>玉兰</w:t></w:r></w:p></w:body></w:document>"#.as_bytes())?;
    zip.start_file("word/media/keep", SimpleFileOptions::default())?;
    zip.write_all(b"attachment")?;
    zip.finish()?;
    let (file, old) = OfficeFile::load(&path)?;
    let copy = dir.path().join("副本.docx");
    file.save(&copy, "初夏玉兰")?;
    assert!(part(&copy, "word/document.xml")?.contains("<w:b/></w:rPr><w:t>玉兰</w:t>"));
    assert_eq!(part(&copy, "word/media/keep")?, "attachment");
    assert_eq!(OfficeFile::load(&path)?.1, old);
    Ok(())
}

#[test]
fn sparse_sheets_keep_exact_fields_and_line_numbers() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("跨表.xlsx");
    let mut zip = ZipWriter::new(fs::File::create(&path)?);
    for (name, xml) in [
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet id="a" name="甲"/><sheet id="b" name="乙"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="a" Type="x/worksheet" Target="a.xml"/><Relationship Id="b" Type="x/worksheet" Target="b.xml"/></Relationships>"#,
        ),
        (
            "xl/a.xml",
            r#"<worksheet><sheetData><row><c r="B1" t="inlineStr"><is><t> 甲&#9;乙&#10; </t></is></c></row><row r="1048576"><c r="XFD1048576"><v>42</v></c></row></sheetData></worksheet>"#,
        ),
        (
            "xl/b.xml",
            r#"<worksheet><sheetData><row><c><f>1+2</f></c></row></sheetData></worksheet>"#,
        ),
    ] {
        zip.start_file(name, SimpleFileOptions::default())?;
        zip.write_all(xml.as_bytes())?;
    }
    zip.finish()?;
    let (book, text) = OfficeFile::load(&path)?;
    let mut lines = vec!["\t\t\t\t\t\t"; 25];
    lines[0] = "\t 甲⇥乙⏎ \t\t\t\t\t";
    lines[24] = "\t\t\t\t\t\t42";
    lines.extend(["\t\t\t\t\t"; 24]);
    lines[25] = "=1+2\t\t\t\t\t";
    assert_eq!(text, lines.join("\n"));
    let first = book.sheet(24).unwrap();
    assert_eq!(
        (first.start, first.rows[24], first.cols[6]),
        (0, 1048576, 16384)
    );
    assert_eq!(book.sheet(25).unwrap().start, 25);
    assert!(book.sheet(49).is_none());
    book.save(&dir.path().join("副本.xlsx"), &text)?;
    Ok(())
}

#[test]
fn new_workbook_fills_gaps_and_preserves_formulas() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("统计.xlsx");
    let (file, empty) = OfficeFile::blank(true)?;
    let first = format!("001\t\t=SUM(B1:B3){}", &empty[2..]);
    let file = file.save(&path, &first)?;
    let next = first
        .replacen("\t\t", "\t42\t", 1)
        .replacen("\n\t", "\n\t8", 1);
    file.save(&path, &next)?;
    let xml = part(&path, "xl/worksheets/sheet1.xml")?;
    assert!(xml.contains(r#"r="A1" t="inlineStr""#));
    assert!(xml.contains(r#"<c r="B1"><v>42</v></c>"#));
    assert!(xml.contains(r#"<c r="B2"><v>8</v></c>"#));
    assert!(xml.contains("<f>SUM(B1:B3)</f>"));
    assert_eq!(OfficeFile::load(&path)?.1, next);
    Ok(())
}

#[test]
fn signed_original_is_read_only_and_copy_is_unsigned() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for ext in ["docx", "xlsx"] {
        let src = dir.path().join(format!("签名.{ext}"));
        let copy = dir.path().join(format!("副本.{ext}"));
        let mut zip = ZipWriter::new(fs::File::create(&src)?);
        let mut add = |name: &str, body: &str| -> Result<()> {
            zip.start_file(name, SimpleFileOptions::default())?;
            zip.write_all(body.as_bytes())?;
            Ok(())
        };
        add("_xmlsignatures/sig1.xml", "<Signature/>")?;
        add(
            "_rels/.rels",
            r#"<Relationships><Relationship Id="origin" Target="_xmlsignatures/origin.sigs"/></Relationships>"#,
        )?;
        add(
            "[Content_Types].xml",
            r#"<Types><Default Extension="sigs" ContentType="application/vnd.openxmlformats-package.digital-signature-origin"/><Override PartName="/_xmlsignatures/sig1.xml"/></Types>"#,
        )?;
        if ext == "docx" {
            add(
                "word/document.xml",
                r#"<w:document xmlns:w="word"><w:body><w:p><w:r><w:t>12</w:t></w:r></w:p></w:body></w:document>"#,
            )?;
        } else {
            add(
                "xl/workbook.xml",
                r#"<workbook><sheets><sheet id="a" name="甲"/></sheets></workbook>"#,
            )?;
            add(
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="a" Type="x/worksheet" Target="a.xml"/></Relationships>"#,
            )?;
            add(
                "xl/a.xml",
                r#"<worksheet><sheetData><row><c r="A1"><v>12</v></c></row></sheetData></worksheet>"#,
            )?;
        }
        zip.finish()?;
        let original = fs::read(&src)?;
        let (doc, text) = OfficeFile::load(&src)?;
        assert!(doc.is_signed() && text.starts_with("12"));
        let edited = text.replacen("12", "34", 1);
        let err = doc.save(&src, &edited).err().unwrap();
        assert!(err.to_string().contains("另存"));
        let saved = doc.save(&copy, &edited)?;
        assert!(!saved.is_signed());
        assert_eq!(OfficeFile::load(&copy)?.1, edited);
        assert_eq!(
            part(&copy, "_rels/.rels")?,
            "<Relationships></Relationships>"
        );
        assert_eq!(part(&copy, "[Content_Types].xml")?, "<Types></Types>");
        assert_eq!(fs::read(src)?, original);
    }
    Ok(())
}
