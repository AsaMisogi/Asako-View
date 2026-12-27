//! 所有样本在临时目录生成，不依赖安装 Office，也不分发字库或商业模板。
use super::*;
use std::{
    fs::File,
    io::{Cursor, Write},
};
use zip::{ZipWriter, write::SimpleFileOptions};

fn png() -> Result<Vec<u8>> {
    let mut b = Cursor::new(vec![]);
    RgbImage::from_fn(64, 32, |x, _| {
        if x < 32 {
            Rgb([255, 0, 0])
        } else {
            Rgb([0, 0, 255])
        }
    })
    .write_to(&mut b, image::ImageFormat::Png)?;
    Ok(b.into_inner())
}
fn rels(entries: &[(&str, &str, &str)]) -> String {
    let list=entries.iter().map(|(id,kind,target)|format!(r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#)).collect::<String>();
    format!("<Relationships>{list}</Relationships>")
}
const NS: &str = r#"xmlns="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
fn fixture(path: &Path, height: u32, slides: &str, mime: &str) -> Result<()> {
    let mut z = ZipWriter::new(File::create(path)?);
    let mut part = |name: &str, s: &str| -> Result<()> {
        z.start_file(name, SimpleFileOptions::default())?;
        z.write_all(s.as_bytes())?;
        Ok(())
    };
    part(
        "[Content_Types].xml",
        &format!(r#"<Types><Override PartName="/parts/main.xml" ContentType="{mime}"/></Types>"#),
    )?;
    part(
        "_rels/.rels",
        &rels(&[("root", "officeDocument", "parts/main.xml")]),
    )?;
    part(
        "parts/main.xml",
        &format!(
            r#"<presentation {NS}><sldSz cx="9144000" cy="{height}"/><sldIdLst>{slides}</sldIdLst><section name="起点"><sldIdLst><sldId id="288"/></sldIdLst></section></presentation>"#
        ),
    )?;
    part(
        "parts/_rels/main.xml.rels",
        &rels(&[
            ("A", "slide", "first.xml"),
            ("B", "slide", "sub/second.xml"),
        ]),
    )?;
    part(
        "parts/sub/_rels/second.xml.rels",
        &rels(&[
            ("L", "slideLayout", "../layout.xml"),
            ("P", "image", "../image.png"),
            ("N", "notesSlide", "../notes.xml"),
        ]).replace("</Relationships>", r#"<Relationship Id="E" Type="x/image" TargetMode="External" Target="https://example.org/a%20b.png"/></Relationships>"#),
    )?;
    part(
        "parts/_rels/layout.xml.rels",
        &rels(&[("M", "slideMaster", "master.xml")]),
    )?;
    part(
        "parts/_rels/master.xml.rels",
        &rels(&[("T", "theme", "theme.xml")]),
    )?;
    part(
        "parts/theme.xml",
        r#"<theme><clrScheme><accent3><srgbClr val="445566"/></accent3></clrScheme></theme>"#,
    )?;
    part(
        "parts/master.xml",
        r#"<sldMaster><clrMap accent1="accent3"/><cSld><spTree>
 <sp><spPr><xfrm><off x="381000" y="381000"/><ext cx="635000" cy="635000"/></xfrm><solidFill><schemeClr val="accent1"/></solidFill></spPr></sp>
 <sp><nvSpPr><nvPr><ph type="title"/></nvPr></nvSpPr><spPr><xfrm><off x="1270000" y="381000"/><ext cx="5080000" cy="762000"/></xfrm></spPr></sp>
 </spTree></cSld><txStyles><titleStyle><lvl1pPr><defRPr sz="2800"><solidFill><srgbClr val="FFFFFF"/></solidFill></defRPr></lvl1pPr></titleStyle></txStyles></sldMaster>"#,
    )?;
    part(
        "parts/layout.xml",
        r#"<sldLayout><cSld><spTree><sp><nvSpPr><nvPr><ph type="title" idx="8"/></nvPr></nvSpPr><txBody><p><r><t>提示</t></r></p></txBody></sp></spTree></cSld></sldLayout>"#,
    )?;
    part(
        "parts/notes.xml",
        r#"<notes><sp><nvSpPr><nvPr><ph type="body"/></nvPr></nvSpPr><txBody><p><r><t>备注</t></r></p></txBody></sp><sp><nvSpPr><nvPr><ph type="sldNum"/></nvPr></nvSpPr><txBody><p><r><t>12</t></r></p></txBody></sp></notes>"#,
    )?;
    part(
        "parts/sub/second.xml",
        &format!(
            r#"<sld {NS} show="0"><cSld><bg><bgPr><blipFill><blip r:embed="P" r:link="E"/><srcRect l="50000"/></blipFill></bgPr></bg><spTree>
 <sp><nvSpPr><nvPr><ph idx="8"/></nvPr></nvSpPr><txBody><p><r><t>中文</t></r><r><rPr b="1" u="sng"/><t>测试 Asako</t></r></p></txBody></sp>
 <grpSp><grpSpPr><xfrm rot="5400000"><off x="3810000" y="1905000"/><ext cx="1270000" cy="1270000"/><chOff x="0" y="0"/><chExt cx="2540000" cy="2540000"/></xfrm></grpSpPr>
 <sp><spPr><xfrm><off x="0" y="1270000"/><ext cx="1016000" cy="635000"/></xfrm><solidFill><srgbClr val="00FF00"/></solidFill></spPr></sp></grpSp>
 <graphicFrame><xfrm><off x="0" y="3175000"/><ext cx="5080000" cy="1270000"/></xfrm><tbl><tblGrid><gridCol w="2540000"/><gridCol w="2540000"/></tblGrid>
 <tr h="635000"><tc gridSpan="2" rowSpan="2"><txBody><p><r><t>合并</t></r></p></txBody></tc><tc hMerge="1"><txBody><p><r><t>忽略</t></r></p></txBody></tc></tr><tr h="635000"><tc vMerge="1"/></tr></tbl></graphicFrame>
 <AlternateContent><Choice Requires="unsupported"><sp><txBody><p><r><t>忽略</t></r></p></txBody></sp></Choice><Fallback><graphicFrame><xfrm><off x="6350000" y="1905000"/><ext cx="1270000" cy="1270000"/></xfrm><chart/></graphicFrame></Fallback></AlternateContent>
 </spTree></cSld></sld>"#
        ),
    )?;
    part(
        "parts/first.xml",
        r#"<sld><cSld><bg><bgPr><gradFill><gsLst><gs pos="0"><srgbClr val="F0F0F0"/></gs><gs pos="100000"><srgbClr val="F0A030"/></gs></gsLst></gradFill></bgPr></bg><spTree><sp><spPr><xfrm><off x="0" y="0"/><ext cx="2540000" cy="635000"/></xfrm></spPr><txBody><p><r><t>Second</t></r></p></txBody></sp></spTree></cSld></sld>"#,
    )?;
    z.start_file("parts/image.png", SimpleFileOptions::default())?;
    z.write_all(&png()?)?;
    z.finish()?;
    Ok(())
}
const SLIDES: &str = r#"<sldId id="288" r:id="B"/><sldId id="275" r:id="A"/>"#;
const MIME: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml";

#[test]
fn packages_are_not_extensions() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("demo.pptx");
    let mut z = ZipWriter::new(File::create(&path)?);
    z.start_file("ppt/presentation.xml", SimpleFileOptions::default())?;
    z.write_all(b"fake")?;
    z.finish()?;
    assert_eq!(probe(&path), None);
    fixture(
        &path,
        6858000,
        "",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
    )?;
    assert_eq!(probe(&path), None);
    fixture(&path, 6858000, "", MIME)?;
    assert_eq!(probe(&path), Some(Format::Xml));
    assert_eq!(
        paginate(&path).unwrap_err().downcast_ref::<Issue>(),
        Some(&Issue::Empty)
    );
    let mut ole = cfb::create(&path)?;
    ole.create_stream("WordDocument")?;
    drop(ole);
    assert_eq!(probe(&path), None);
    let mut ole = cfb::create(&path)?;
    ole.create_stream("EncryptionInfo")?;
    ole.create_stream("EncryptedPackage")?;
    drop(ole);
    assert_eq!(probe(&path), Some(Format::Protected));
    assert_eq!(
        paginate(&path).unwrap_err().downcast_ref::<Issue>(),
        Some(&Issue::Protected)
    );
    Ok(())
}
#[test]
fn inherited_geometry_search_and_raster() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let engine = PdfEngine::new()?;
    for (name, height, mime) in [
        ("demo.txt", 5143500, MIME),
        (
            "demo.pptm",
            6858000,
            "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml",
        ),
    ] {
        let path = tmp.path().join(name);
        fixture(&path, height, SLIDES, mime)?;
        assert_eq!(probe(&path), Some(Format::Xml));
        let deck = verify(&engine, &path, None, Some("中文测试"))?;
        assert_eq!((deck.width, deck.height), (720., height as f32 / 12700.));
        assert_eq!(deck.slides.len(), 2);
        let first = &deck.slides[0];
        assert!(first.hidden);
        assert_eq!(first.id, 288);
        assert_eq!(first.section, "起点");
        assert_eq!(first.title, "中文测试 Asako");
        assert_eq!(first.notes, "备注");
        assert_eq!(first.linked_images[0].relationship_id, "E");
        assert_eq!(
            first.linked_images[0].target,
            "https://example.org/a%20b.png"
        );
        assert_eq!(first.warnings, [Warning::Object]);
        assert_eq!(deck.slides[1].id, 275);
    }
    Ok(())
}

fn rec(kind: u16, h: u16, payload: &[u8]) -> Vec<u8> {
    [
        h.to_le_bytes().as_slice(),
        &kind.to_le_bytes(),
        &(payload.len() as u32).to_le_bytes(),
        payload,
    ]
    .concat()
}
fn words(a: &[u32]) -> Vec<u8> {
    a.iter().flat_map(|i| i.to_le_bytes()).collect()
}
fn string(s: &str) -> Vec<u8> {
    rec(
        4000,
        0,
        &s.encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
}
#[test]
fn legacy_persist_chain_excludes_superseded_pages() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("slides.ppt");
    let mut data = vec![];
    let mut add = |bytes: Vec<u8>| {
        let index = data.len() as u32;
        data.extend(bytes);
        index
    };
    let deleted = add(rec(1006, 15, &string("deleted")));
    let picture = rec(0xf00b, 0x13, &[4, 0x41, 1, 0, 0, 0]);
    let mut flags = [0; 16];
    flags[10] = 4;
    let s = add(rec(
        1006,
        15,
        &[
            rec(1007, 0, &words(&[0, 0, 0, 0, 12, 0])),
            rec(1017, 0, &flags),
            rec(1036, 15, &picture),
            string("正文"),
        ]
        .concat(),
    ));
    let note = add(rec(1008, 15, &rec(0xf00d, 0, &string("讲稿"))));
    let bse = rec(1035, 15, &rec(0xf001, 15, &rec(0xf007, 2, &[0; 36])));
    let slide_list = rec(
        4080,
        15,
        &[
            rec(1011, 0, &words(&[2, 0, 0, 278, 0])),
            string("旧版 演示"),
        ]
        .concat(),
    );
    let note_list = rec(4080, 47, &rec(1011, 0, &words(&[3, 0, 0, 12, 0])));
    let doc = add(rec(1000, 15, &[bse, slide_list, note_list].concat()));
    let prev_dir = add(rec(6002, 0, &words(&[(3 << 20) | 1, doc, deleted, note])));
    let prev = add(rec(4085, 0, &words(&[0, 0, 0, prev_dir, 1, 0, 0])));
    let dir = add(rec(6002, 0, &words(&[(1 << 20) | 2, s])));
    let edit = add(rec(4085, 0, &words(&[0, 0, prev, dir, 1, 0, 0])));
    let mut ole = cfb::create(&path)?;
    ole.create_storage("PP97_DUALSTORAGE")?;
    ole.create_stream("PP97_DUALSTORAGE/Current User")?
        .write_all(&rec(4086, 0, &words(&[20, 0xe391c05f, edit, 0, 0])))?;
    ole.create_stream("PP97_DUALSTORAGE/PowerPoint Document")?
        .write_all(&data)?;
    ole.create_stream("PP97_DUALSTORAGE/Pictures")?
        .write_all(&rec(0xf01e, 0x6e00, &[vec![0; 17], png()?].concat()))?;
    drop(ole);
    assert_eq!(probe(&path), Some(Format::Legacy));
    let deck = verify(&PdfEngine::new()?, &path, None, Some("旧版"))?;
    assert!(deck.legacy && deck.slides[0].hidden);
    assert_eq!(deck.slides[0].notes, "讲稿");
    assert_eq!(deck.slides[0].title, "旧版 演示");
    assert!(deck.slides[0].warnings.is_empty());
    Ok(())
}
