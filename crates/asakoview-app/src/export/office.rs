//! 新建 OOXML（不是“另存原包”）。关系与内容类型集中登记；不复制宏、脚本或外链。
use super::*;
use asakoview_office::column;
use std::fmt::Write as _;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};
mod slides;
pub(super) use slides::slides;
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const X: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
fn esc(s: &str) -> String {
    s.chars()
        .filter(|c| {
            matches!(c, '\n' | '\r' | '\t') || *c >= ' ' && !matches!(c, '\u{fffe}' | '\u{ffff}')
        })
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\r', "&#13;")
}
struct Package {
    zip: ZipWriter<BufWriter<File>>,
    types: String,
}
type Rels = Vec<(&'static str, String)>;
impl Package {
    fn new(j: &Job, root: &str) -> Result<Self> {
        let mut this=Self{zip:ZipWriter::new(BufWriter::new(File::create_new(&j.file)?)),
            types:r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/>"#.into()};
        this.rels("_rels/.rels", vec![("officeDocument", root.into())])?;
        Ok(this)
    }
    fn start(&mut self, name: &str, kind: &str) -> Result<()> {
        self.zip.start_file(name, SimpleFileOptions::default())?;
        if !kind.is_empty() {
            write!(
                self.types,
                r#"<Override PartName="/{name}" ContentType="application/vnd.openxmlformats-officedocument.{kind}+xml"/>"#
            )?;
        }
        Ok(())
    }
    fn part(&mut self, name: &str, kind: &str, body: &str) -> Result<()> {
        self.start(name, kind)?;
        self.zip.write_all(body.as_bytes())?;
        Ok(())
    }
    fn rels(&mut self, name: &str, rels: Rels) -> Result<()> {
        let mut xml = String::from(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
        );
        for (id, (kind, path)) in rels.into_iter().enumerate() {
            write!(
                xml,
                r#"<Relationship Id="rId{}" Type="{REL}/{kind}" Target="{}"/>"#,
                id + 1,
                esc(&path)
            )?;
        }
        xml.push_str("</Relationships>");
        self.part(name, "", &xml)
    }
    fn media(&mut self, j: &Job, name: &str, path: &Path) -> Result<(u32, u32)> {
        let staged;
        let path = if path.starts_with(j.dir) {
            path
        } else {
            staged = j.png(
                asakoview_image::decode(path)?,
                &format!("media-{}", name.replace('/', "-")),
            )?;
            &staged
        };
        let size = image::image_dimensions(path)?;
        self.zip.start_file(
            name,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )?;
        std::io::copy(&mut File::open(path)?, &mut self.zip)?;
        Ok(size)
    }
    fn finish(mut self, j: &Job) -> Result<()> {
        self.types.push_str("</Types>");
        let types = std::mem::take(&mut self.types);
        self.part("[Content_Types].xml", "", &types)?;
        self.zip.finish()?.flush()?;
        validate(&j.file, j.progress)
    }
}
/// 对实际落盘的每个 XML 检查闭合与 ZIP CRC，并逐个解析内部 Target。大工作表逐事件读。
fn validate(path: &Path, progress: &Progress) -> Result<()> {
    let mut zip = ZipArchive::new(File::open(path)?)?;
    for i in 0..zip.len() {
        progress.check()?;
        let mut part = zip.by_index(i)?;
        let name = part.name()?.to_string();
        if name.ends_with(".rels") {
            let mut xml = String::new();
            part.read_to_string(&mut xml)?;
            drop(part);
            let doc = roxmltree::Document::parse(&xml)?;
            let mut ids = std::collections::HashSet::new();
            for n in doc.root_element().children().filter(|n| n.is_element()) {
                ensure!(ids.insert(n.attribute("Id")), tr("Office 文件结构校验失败"));
                let mut dir = Path::new(&name)
                    .parent()
                    .and_then(Path::parent)
                    .unwrap_or(Path::new(""))
                    .to_path_buf();
                for piece in n.attribute("Target").unwrap_or_default().split('/') {
                    if piece == ".." {
                        dir.pop();
                    } else {
                        dir.push(piece)
                    }
                }
                ensure!(
                    zip.index_for_name(&dir.to_string_lossy().replace('\\', "/"))
                        .is_some(),
                    tr("Office 文件结构校验失败")
                );
            }
        } else if name.ends_with(".xml") {
            let mut reader = quick_xml::Reader::from_reader(std::io::BufReader::new(part));
            let mut buf = Vec::new();
            loop {
                buf.clear();
                if matches!(
                    reader.read_event_into(&mut buf)?,
                    quick_xml::events::Event::Eof
                ) {
                    break;
                }
            }
        }
    }
    Ok(())
}
fn run_text(s: &str) -> String {
    let mut xml = String::new();
    for (i, line) in lf(s).split('\n').enumerate() {
        if i > 0 {
            xml.push_str("<w:br/>");
        }
        for (col, field) in line.split('\t').enumerate() {
            if col > 0 {
                xml.push_str("<w:tab/>");
            }
            write!(xml, r#"<w:t xml:space="preserve">{}</w:t>"#, esc(field)).unwrap();
        }
    }
    xml
}
fn fit((w, h): (u32, u32), width: u64, height: u64) -> (u64, u64) {
    let scale = (width as f64 / w as f64).min(height as f64 / h as f64);
    ((w as f64 * scale) as u64, (h as f64 * scale) as u64)
}
pub fn word(j: &Job, sections: &[Section]) -> Result<()> {
    let mut z = Package::new(j, "word/document.xml")?;
    let paper = j.o.paper();
    let pt = |n: f32| (n * 20.).round() as u64;
    let (width, height, m) = (pt(paper.width), pt(paper.height), pt(paper.margin));
    let mut styles = format!(
        r#"<w:styles xmlns:w="{W}"><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:pPr><w:spacing w:after="100"/></w:pPr><w:rPr><w:rFonts w:ascii="Calibri" w:eastAsia="Microsoft YaHei"/><w:sz w:val="{}"/></w:rPr></w:style>"#,
        j.o.size * 2
    );
    for n in 1..=6 {
        write!(
            styles,
            r#"<w:style w:type="paragraph" w:styleId="Heading{n}"><w:name w:val="heading {n}"/><w:basedOn w:val="Normal"/><w:pPr><w:keepNext/><w:outlineLvl w:val="{}"/></w:pPr><w:rPr><w:b/><w:sz w:val="{}"/></w:rPr></w:style>"#,
            n - 1,
            2 * j.o.size + 16 - 2 * n
        )?;
    }
    styles.push_str("</w:styles>");
    z.part("word/styles.xml", "wordprocessingml.styles", &styles)?;
    z.part("word/numbering.xml","wordprocessingml.numbering",&format!(r#"<w:numbering xmlns:w="{W}"><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="•"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#))?;
    let mut rels = vec![
        ("styles", "styles.xml".into()),
        ("numbering", "numbering.xml".into()),
    ];
    let mut body = format!(
        r#"<w:document xmlns:w="{W}" xmlns:r="{REL}" xmlns:a="{A}" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>"#
    );
    for (at, s) in sections.iter().enumerate() {
        j.progress.page(at + 1, sections.len())?;
        for (idx, b) in s.blocks.iter().enumerate() {
            let br = if at > 0 && idx == 0 {
                "<w:pageBreakBefore/>"
            } else {
                ""
            };
            match b {
                Block::Text(..) | Block::Code(_) | Block::List(_) => {
                    let (style, t) = match b {
                        Block::Text(n, t) if *n > 0 => {
                            (format!(r#"<w:pStyle w:val="Heading{n}"/>"#), t)
                        }
                        Block::List(t) => (
                            r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#.into(),
                            t,
                        ),
                        Block::Text(_, t) | Block::Code(t) => (String::new(), t),
                        _ => unreachable!(),
                    };
                    write!(
                        body,
                        "<w:p><w:pPr>{style}{br}</w:pPr><w:r>{}</w:r></w:p>",
                        run_text(t)
                    )?;
                }
                Block::Table(t) => {
                    let cols = t.rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
                    ensure!(cols <= 63, tr("列数超过 Word 限制，请选择 Excel"));
                    let cell = (width - 2 * m) / cols as u64;
                    body.push_str(
                        r#"<w:tbl><w:tblPr><w:tblW w:w="5000" w:type="pct"/></w:tblPr><w:tblGrid>"#,
                    );
                    for _ in 0..cols {
                        write!(body, r#"<w:gridCol w:w="{cell}"/>"#)?;
                    }
                    body.push_str("</w:tblGrid>");
                    for r in &t.rows {
                        body.push_str("<w:tr>");
                        for v in r {
                            write!(
                                body,
                                r#"<w:tc><w:tcPr><w:tcW w:w="{cell}" w:type="dxa"/></w:tcPr><w:p><w:r>{}</w:r></w:p></w:tc>"#,
                                run_text(v)
                            )?;
                        }
                        body.push_str("</w:tr>");
                    }
                    body.push_str("</w:tbl>");
                }
                Block::Picture(path, _) => {
                    let id = rels.len() + 1;
                    let name = format!("media/image{id}.png");
                    let size = z.media(j, &format!("word/{name}"), path)?;
                    rels.push(("image", name));
                    let reserve = if s.notes.is_empty() { 500 } else { 1800 };
                    let (w, h) = fit(
                        size,
                        (width - 2 * m) * 635,
                        (height - 2 * m - reserve) * 635,
                    );
                    write!(
                        body,
                        r#"<w:p><w:pPr>{br}<w:spacing w:before="0" w:after="0"/><w:jc w:val="center"/></w:pPr><w:r><w:drawing><wp:inline><wp:extent cx="{w}" cy="{h}"/><wp:docPr id="{id}" name="Image {id}"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{id}" name="Image {id}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rId{id}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{w}" cy="{h}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
                    )?;
                }
            }
        }
        if !s.notes.is_empty() {
            write!(body, "<w:p><w:r>{}</w:r></w:p>", run_text(&s.notes))?;
        }
    }
    let orient = if j.o.landscape {
        "landscape"
    } else {
        "portrait"
    };
    write!(
        body,
        r#"<w:sectPr><w:pgSz w:w="{width}" w:h="{height}" w:orient="{orient}"/><w:pgMar w:top="{m}" w:right="{m}" w:bottom="{m}" w:left="{m}" w:header="0" w:footer="0" w:gutter="0"/></w:sectPr></w:body></w:document>"#
    )?;
    z.part("word/document.xml", "wordprocessingml.document.main", &body)?;
    z.rels("word/_rels/document.xml.rels", rels)?;
    z.finish(j)
}
fn cells(g: &Grid) -> impl Iterator<Item = (usize, usize, &str)> {
    let dense = g.rows.iter().enumerate().flat_map(|(r, row)| {
        row.iter()
            .enumerate()
            .map(move |(c, v)| (r + 1, c + 1, v.as_str()))
    });
    let sparse = g
        .sparse
        .iter()
        .flat_map(|t| t.iter().map(|(&(r, c), v)| (r, c, v.as_str())));
    dense.chain(sparse)
}
pub fn excel(j: &Job, grids: &[&Grid]) -> Result<()> {
    let mut z = Package::new(j, "xl/workbook.xml")?;
    let mut book = format!(r#"<workbook xmlns="{X}" xmlns:r="{REL}"><sheets>"#);
    let mut rels = vec![];
    let o = j.o;
    for (i, g) in grids.iter().enumerate() {
        let id = i + 1;
        j.progress.page(id, grids.len())?;
        let name = if g.name.is_empty() {
            format!("Sheet{id}")
        } else {
            esc(&g.name)
        };
        write!(
            book,
            r#"<sheet name="{name}" sheetId="{id}" r:id="rId{id}"/>"#
        )?;
        let part = format!("worksheets/sheet{id}.xml");
        z.start(&format!("xl/{part}"), "spreadsheetml.worksheet")?;
        rels.push(("worksheet", part));
        let w = &mut z.zip;
        write!(w, r#"<worksheet xmlns="{X}">"#)?;
        let skip = usize::from(!o.headers);
        let mut widths = BTreeMap::<usize, usize>::new();
        let mut last = 0;
        for (r, c, v) in cells(g).filter(|(r, _, _)| *r > skip) {
            last = r - skip;
            ensure!(
                last <= 1048576 && c <= 16384 && v.encode_utf16().count() <= 32767,
                tr("数据超出 Excel 行列或单元格长度限制")
            );
            let width = widths.entry(c).or_default();
            if o.width {
                *width = (*width).max(v.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum());
            }
        }
        if o.freeze {
            write!(
                w,
                r#"<sheetViews><sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews>"#
            )?;
        }
        if o.width && !widths.is_empty() {
            write!(w, "<cols>")?;
            for (c, n) in &widths {
                write!(
                    w,
                    r#"<col min="{c}" max="{c}" width="{}" customWidth="1"/>"#,
                    (n + 2).clamp(8, 80)
                )?;
            }
            write!(w, "</cols>")?;
        }
        write!(w, "<sheetData>")?;
        let mut row = 0;
        for (r, c, v) in cells(g).filter(|(r, _, _)| *r > skip) {
            let r = r - skip;
            if row != r {
                j.progress.check()?;
                if row > 0 {
                    write!(w, "</row>")?;
                }
                write!(w, r#"<row r="{r}">"#)?;
                row = r;
            }
            let at = format!("{}{r}", column(c));
            let unsigned = v.trim_start_matches(['+', '-']);
            let number = o.numeric
                && v.parse::<f64>().is_ok_and(f64::is_finite)
                && (!unsigned.starts_with('0') || unsigned == "0" || unsigned.starts_with("0."))
                && v.bytes().filter(u8::is_ascii_digit).count() <= 15;
            if number {
                write!(w, r#"<c r="{at}"><v>{v}</v></c>"#)?;
            } else {
                write!(
                    w,
                    r#"<c r="{at}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
                    esc(v)
                )?;
            }
        }
        if row > 0 {
            write!(w, "</row>")?;
        }
        write!(w, "</sheetData>")?;
        if o.filter
            && last > 0
            && let Some(&col) = widths.keys().last()
        {
            write!(w, r#"<autoFilter ref="A1:{}{last}"/>"#, column(col))?;
        }
        write!(w, "</worksheet>")?;
    }
    book.push_str("</sheets></workbook>");
    z.part("xl/workbook.xml", "spreadsheetml.sheet.main", &book)?;
    z.rels("xl/_rels/workbook.xml.rels", rels)?;
    z.finish(j)
}
