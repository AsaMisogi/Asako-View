//! 只生成空白布局和一个母版。图像、文本框、备注均有独立关系，不沿用来源中的外链。
use super::*;
const P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const MAP: &str = r#"<p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/>"#;
fn scene(root: &str, content: &str, tail: &str) -> String {
    let extra = if root == "sldLayout" {
        r#"type="blank" preserve="1""#
    } else {
        ""
    };
    format!(
        r#"<p:{root} xmlns:p="{P}" xmlns:a="{A}" xmlns:r="{REL}" {extra}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{content}</p:spTree></p:cSld>{tail}</p:{root}>"#
    )
}
fn theme() -> String {
    let fill = r#"<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>"#;
    let lines = format!(r#"<a:ln w="12700">{fill}<a:prstDash val="solid"/></a:ln>"#).repeat(3);
    let fill = fill.repeat(3);
    let effects = "<a:effectStyle><a:effectLst/></a:effectStyle>".repeat(3);
    let fonts = r#"<a:latin typeface="Calibri"/><a:ea typeface="Microsoft YaHei"/><a:cs typeface="Arial"/>"#;
    let mut colors = String::new();
    for (tag, col) in [
        ("dk1", "162D2B"),
        ("lt1", "FFFFFF"),
        ("dk2", "31415A"),
        ("lt2", "F3F5F2"),
        ("accent1", "247963"),
        ("accent2", "B45532"),
        ("accent3", "477DAD"),
        ("accent4", "7C6696"),
        ("accent5", "CC9A3F"),
        ("accent6", "3C858B"),
        ("hlink", "185A90"),
        ("folHlink", "704891"),
    ] {
        write!(colors, r#"<a:{tag}><a:srgbClr val="{col}"/></a:{tag}>"#).unwrap();
    }
    format!(
        r#"<a:theme xmlns:a="{A}" name="Asako"><a:themeElements><a:clrScheme name="Asako">{colors}</a:clrScheme><a:fontScheme name="Asako"><a:majorFont>{fonts}</a:majorFont><a:minorFont>{fonts}</a:minorFont></a:fontScheme><a:fmtScheme name="Asako"><a:fillStyleLst>{fill}</a:fillStyleLst><a:lnStyleLst>{lines}</a:lnStyleLst><a:effectStyleLst>{effects}</a:effectStyleLst><a:bgFillStyleLst>{fill}</a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"#
    )
}
fn textbox(text: &str, width: u64, height: u64, note: bool) -> String {
    let ph = if note {
        r#"<p:ph type="body" idx="1"/>"#
    } else {
        ""
    };
    let mut paras = String::new();
    for (i, line) in text.split('\n').enumerate() {
        let (size, bold, color) = if note {
            (1200, 0, "182E2D")
        } else if i == 0 {
            (2550, 1, "216D59")
        } else {
            (1750, 0, "182E2D")
        };
        write!(paras,r#"<a:p><a:r><a:rPr lang="en-US" sz="{size}" b="{bold}"><a:solidFill><a:srgbClr val="{color}"/></a:solidFill><a:latin typeface="Calibri"/><a:ea typeface="Microsoft YaHei"/></a:rPr><a:t>{}</a:t></a:r></a:p>"#,esc(line)).unwrap();
    }
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Text"/><p:cNvSpPr txBox="1"/><p:nvPr>{ph}</p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="457200"/><a:ext cx="{}" cy="{}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/></p:spPr><p:txBody><a:bodyPr wrap="square"><a:normAutofit/></a:bodyPr><a:lstStyle/>{paras}</p:txBody></p:sp>"#,
        width - 914400,
        height - 914400
    )
}
fn outline(text: &str, wide: bool) -> Vec<String> {
    let limit = if wide { 88 } else { 65 };
    let mut slides = Vec::new();
    let mut slide = String::new();
    let mut lines = 0;
    for line in text.split('\n') {
        let mut len = 0;
        for ch in line.chars().chain(std::iter::once('\n')) {
            let width = if ch.is_ascii() { 1 } else { 2 };
            if len + width > limit {
                slide.push('\n');
                lines += 1;
                len = 0;
            }
            if lines >= 12 {
                slides.push(std::mem::take(&mut slide));
                lines = 0
            }
            slide.push(ch);
            len += width;
        }
        lines += 1;
    }
    if !slide.trim().is_empty() {
        slides.push(slide);
    }
    slides
}
pub(in crate::export) fn slides(j: &Job, sections: &[Section]) -> Result<()> {
    let mut z = Package::new(j, "ppt/presentation.xml")?;
    let (width, height) = if j.o.wide {
        (12192000, 6858000)
    } else {
        (9144000, 6858000)
    };
    let notes = sections.iter().any(|s| !s.notes.is_empty());
    let mut rels = vec![("slideMaster", "slideMasters/slideMaster1.xml".into())];
    let mut pres = format!(
        r#"<p:presentation xmlns:p="{P}" xmlns:a="{A}" xmlns:r="{REL}"><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst>"#
    );
    z.part("ppt/theme/theme1.xml", "theme", &theme())?;
    z.part("ppt/slideMasters/slideMaster1.xml","presentationml.slideMaster",&scene("sldMaster","",&format!(r#"{MAP}<p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst><p:txStyles><p:titleStyle/><p:bodyStyle/><p:otherStyle/></p:txStyles>"#)))?;
    z.rels(
        "ppt/slideMasters/_rels/slideMaster1.xml.rels",
        vec![
            ("slideLayout", "../slideLayouts/slideLayout1.xml".into()),
            ("theme", "../theme/theme1.xml".into()),
        ],
    )?;
    let inherit = "<p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>";
    z.part(
        "ppt/slideLayouts/slideLayout1.xml",
        "presentationml.slideLayout",
        &scene("sldLayout", "", inherit),
    )?;
    z.rels(
        "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
        vec![("slideMaster", "../slideMasters/slideMaster1.xml".into())],
    )?;
    if notes {
        pres.push_str(r#"<p:notesMasterIdLst><p:notesMasterId r:id="rId2"/></p:notesMasterIdLst>"#);
        rels.push(("notesMaster", "notesMasters/notesMaster1.xml".into()));
        z.part(
            "ppt/notesMasters/notesMaster1.xml",
            "presentationml.notesMaster",
            &scene("notesMaster", &textbox("", 6858000, 9144000, true), MAP),
        )?;
        // PowerPoint 不接受备注母版与幻灯片母版共用一个主题部件，即使配色相同。
        z.part("ppt/theme/theme2.xml", "theme", &theme())?;
        z.rels(
            "ppt/notesMasters/_rels/notesMaster1.xml.rels",
            vec![("theme", "../theme/theme2.xml".into())],
        )?;
    }
    pres.push_str("<p:sldIdLst>");
    let mut count = 0;
    for (at, s) in sections.iter().enumerate() {
        j.progress.page(at + 1, sections.len())?;
        let image = if j.o.fixed {
            s.blocks.iter().find_map(|b| match b {
                Block::Picture(p, _) => Some(p),
                _ => None,
            })
        } else {
            None
        };
        let pages = if image.is_some() {
            vec![String::new()]
        } else {
            outline(&s.text(), j.o.wide)
        };
        ensure!(!pages.is_empty(), tr("没有可提取的文字，请改选整页图片"));
        for text in pages {
            j.progress.check()?;
            count += 1;
            let n = count;
            rels.push(("slide", format!("slides/slide{n}.xml")));
            write!(
                pres,
                r#"<p:sldId id="{}" r:id="rId{}"/>"#,
                255 + n,
                rels.len()
            )?;
            let mut links = vec![("slideLayout", "../slideLayouts/slideLayout1.xml".into())];
            let content = if let Some(path) = image {
                let size = z.media(j, &format!("ppt/media/image{n}.png"), path)?;
                let (w, h) = fit(size, width, height);
                links.push(("image", format!("../media/image{n}.png")));
                format!(
                    r#"<p:pic><p:nvPicPr><p:cNvPr id="2" name="Image {n}"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="rId2"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr><a:xfrm><a:off x="{}" y="{}"/><a:ext cx="{w}" cy="{h}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic>"#,
                    (width - w) / 2,
                    (height - h) / 2
                )
            } else {
                textbox(text.trim_end(), width, height, false)
            };
            if !s.notes.is_empty() {
                links.push(("notesSlide", format!("../notesSlides/notesSlide{n}.xml")));
                z.part(
                    &format!("ppt/notesSlides/notesSlide{n}.xml"),
                    "presentationml.notesSlide",
                    &scene("notes", &textbox(&s.notes, 6858000, 9144000, true), inherit),
                )?;
                z.rels(
                    &format!("ppt/notesSlides/_rels/notesSlide{n}.xml.rels"),
                    vec![
                        ("notesMaster", "../notesMasters/notesMaster1.xml".into()),
                        ("slide", format!("../slides/slide{n}.xml")),
                    ],
                )?;
            }
            z.part(
                &format!("ppt/slides/slide{n}.xml"),
                "presentationml.slide",
                &scene("sld", &content, inherit),
            )?;
            z.rels(&format!("ppt/slides/_rels/slide{n}.xml.rels"), links)?;
        }
    }
    write!(
        pres,
        r#"</p:sldIdLst><p:sldSz cx="{width}" cy="{height}"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>"#
    )?;
    z.part(
        "ppt/presentation.xml",
        "presentationml.presentation.main",
        &pres,
    )?;
    z.rels("ppt/_rels/presentation.xml.rels", rels)?;
    z.finish(j)
}
