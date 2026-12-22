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
