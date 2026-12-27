//! 最小 OPC 包。正文在 ZIP 内连续写入，媒体暂存到任务私有目录，末尾逐个打包。
use super::*;
use zip::{ZipWriter, write::SimpleFileOptions};

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PKG: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
pub(super) struct Word(ZipWriter<File>);

impl Word {
    pub fn new(file: File) -> Result<Self> {
        let mut z = ZipWriter::new(file);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        z.start_file("[Content_Types].xml", options)?;
        write!(
            z,
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/></Types>"#
        )?;
        z.start_file("_rels/.rels", options)?;
        write!(
            z,
            r#"<Relationships xmlns="{PKG}"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="word/document.xml"/></Relationships>"#
        )?;
        z.start_file("word/styles.xml", options)?;
        write!(
            z,
            r#"<w:styles xmlns:w="{W}"><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style>"#
        )?;
        for (i, pt) in [36, 30, 26].into_iter().enumerate() {
            let n = i + 1;
            write!(
                z,
                r#"<w:style w:type="paragraph" w:styleId="Heading{n}"><w:name w:val="heading {n}"/><w:basedOn w:val="Normal"/><w:pPr><w:keepNext/><w:outlineLvl w:val="{i}"/></w:pPr><w:rPr><w:b/><w:sz w:val="{pt}"/></w:rPr></w:style>"#
            )?;
        }
        write!(z, "</w:styles>")?;
        z.start_file("word/document.xml", options)?;
        write!(
            z,
            r#"<w:document xmlns:w="{W}" xmlns:r="{REL}" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>"#
        )?;
        Ok(Self(z))
    }
    pub fn new_page(&mut self) -> Result<()> {
        write!(self.0, r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#)?;
        Ok(())
    }
    fn paragraph(&mut self, text: &str, heading: usize) -> Result<()> {
        let z = &mut self.0;
        write!(z, "<w:p>")?;
        if heading > 0 {
            write!(z, r#"<w:pPr><w:pStyle w:val="Heading{heading}"/></w:pPr>"#)?
        }
        for line in text.lines() {
            let escaped = line
                .replace(
                    |c: char| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}'),
                    " ",
                )
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            write!(z, r#"<w:r><w:t xml:space="preserve">{escaped}</w:t></w:r>"#)?;
        }
        write!(z, "</w:p>")?;
        Ok(())
    }
    pub fn block(&mut self, block: &Block, media: usize) -> Result<()> {
        match block {
            Block::Paragraph(s) => self.paragraph(s, 0)?,
            Block::Heading(n, s) => self.paragraph(s, *n)?,
            Block::Table(rows) => {
                write!(self.0, "<w:tbl><w:tblGrid>")?;
                for _ in &rows[0] {
                    write!(self.0, "<w:gridCol/>")?
                }
                write!(self.0, "</w:tblGrid>")?;
                for row in rows {
                    write!(self.0, "<w:tr>")?;
                    for cell in row {
                        write!(self.0, "<w:tc>")?;
                        self.paragraph(cell, 0)?;
                        write!(self.0, "</w:tc>")?;
                    }
                    write!(self.0, "</w:tr>")?;
                }
                write!(self.0, "</w:tbl><w:p/>")?;
            }
            Block::Image(rect) => {
                // 1 pt = 12700 EMU，保持宽高比并约束在常用纸张正文区域内。
                let scale = 12700. * (440. / rect.width).min(620. / rect.height).min(1.);
                let (w, h) = ((rect.width * scale) as u64, (rect.height * scale) as u64);
                write!(
                    self.0,
                    r#"<w:p><w:r><w:drawing><wp:inline><wp:extent cx="{w}" cy="{h}"/><wp:docPr id="{media}" name="Image {media}"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{media}" name="image{media}.png"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="img{media}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{w}" cy="{h}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
                )?;
            }
        }
        Ok(())
    }
    pub fn finish(self, dir: &Path, count: usize, cancel: &dyn Fn() -> Result<()>) -> Result<()> {
        let mut z = self.0;
        write!(z, "<w:sectPr/></w:body></w:document>")?;
        z.start_file("word/_rels/document.xml.rels", SimpleFileOptions::default())?;
        write!(
            z,
            r#"<Relationships xmlns="{PKG}"><Relationship Id="styles" Type="{REL}/styles" Target="styles.xml"/>"#
        )?;
        for i in 1..=count {
            write!(
                z,
                r#"<Relationship Id="img{i}" Type="{REL}/image" Target="media/image{i}.png"/>"#
            )?;
        }
        write!(z, "</Relationships>")?;
        for i in 1..=count {
            cancel()?;
            let name = format!("image{i}.png");
            z.start_file(
                format!("word/media/{name}"),
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
            )?;
            std::io::copy(&mut File::open(dir.join(name))?, &mut z)?;
        }
        z.finish()?.sync_all()?;
        Ok(())
    }
}
