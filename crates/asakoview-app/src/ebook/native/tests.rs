use super::*;
use crate::{
    Cmd, TabContent, TabEntry, TextFile, TextSession, ViewMode,
    config::{AppConfig, EbookEngine},
};
use asakoview_text::MarkdownDoc;
use std::{cell::RefCell, rc::Rc};

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

fn make_epub(
    path: &Path,
    nav: bool,
    encrypted: &str,
    chapter_count: usize,
    chapter: &str,
) -> Result<()> {
    let mut zip = zip::ZipWriter::new(File::create(path)?);
    let mut add = |name: &str, bytes: &[u8]| -> Result<()> {
        zip.start_file(name, zip::write::SimpleFileOptions::default())?;
        zip.write_all(bytes)?;
        Ok(())
    };
    add("mimetype", b"application/epub+zip")?;
    add("META-INF/container.xml", br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
        <rootfiles><rootfile full-path="OPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#)?;
    add(
        "META-INF/encryption.xml",
        format!(
            r#"<encryption><EncryptedData><CipherData>
        <CipherReference URI="{encrypted}"/></CipherData></EncryptedData></encryption>"#
        )
        .as_bytes(),
    )?;
    let version = if nav { "3.0" } else { "2.0" };
    let mut opf = format!(
        r#"<package xmlns="http://www.idpf.org/2007/opf" version="{version}" unique-identifier="uid">
            <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
              <dc:title>夏日手记</dc:title><dc:creator>林舟</dc:creator><dc:identifier id="uid">book</dc:identifier>
              <dc:language>zh</dc:language></metadata><manifest>
              <item id="ill" href="ill.png" media-type="image/png"/>"#
    );
    if nav {
        opf.push_str(
            r#"<item id="front" href="cover.png" media-type="image/png" properties="cover-image"/>
            <item id="toc" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>"#,
        );
        add("OPS/nav.xhtml",r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
            <body><nav epub:type="landmarks"><a href="text/1.xhtml">忽略</a></nav>
            <nav epub:type="toc"><ol><li><a href="text/1.xhtml"><span>山间</span></a><ol>
            <li><a href="text/1.xhtml#%E6%B3%89">泉水</a></li>
            <li><a href="text/2.xhtml#two">归途</a></li></ol></li></ol></nav></body></html>"#.as_bytes())?;
    } else {
        opf = opf.replace(
            "</metadata>",
            r#"<meta name="cover" content="front"/></metadata>"#,
        );
        opf.push_str(
            r#"<item id="front" href="cover.png" media-type="image/png"/>
            <item id="toc" href="toc.ncx" media-type="application/x-dtbncx+xml"/>"#,
        );
        add("OPS/toc.ncx",r#"<!DOCTYPE ncx PUBLIC "-//NISO//DTD ncx 2005-1//EN" "ncx.dtd">
            <ncx xmlns="http://www.daisy.org/z3986/2005/ncx/"><navMap>
            <navPoint><navLabel><text>山间</text></navLabel><content src="text/1.xhtml"/>
            <navPoint><navLabel><text>泉水</text></navLabel><content src="text/1.xhtml#泉"/></navPoint>
            <navPoint><navLabel><text>归途</text></navLabel><content src="text/2.xhtml#two"/></navPoint>
            </navPoint></navMap></ncx>"#.as_bytes())?;
    }
    for name in ["cover.png", "ill.png", "unused.png"] {
        add(&format!("OPS/{name}"), &BASE64_STANDARD.decode(PNG)?)?;
    }
    let mut spine = String::from(r#"<spine toc="toc">"#);
    for n in (1..=chapter_count).rev() {
        opf.push_str(&format!(
            r#"<item id="c{n}" media-type="application/xhtml+xml" href="text/{n}.xhtml"/>"#
        ));
        let header = match n {
            1 => r#"<h1>山间</h1><p>溪流</p><a id="泉"/><p>清冽</p>
                  <svg xmlns:xlink="http://www.w3.org/1999/xlink"><image xlink:href="../ill.png"/></svg>"#.to_owned(),
            2 => r#"<h1 id="two">归途</h1><img src="../ill.png"/><img src="../../../outside.png"/>"#.to_owned(),
            3 => "<head><title>余音</title></head>".to_owned(),
            _ => format!("<h1>故事{n}</h1>"),
        };
        let text = format!(
            "<html xmlns=\"http://www.w3.org/1999/xhtml\"><body>{header}{chapter}<p>结尾{n}。</p></body></html>"
        );
        add(&format!("OPS/text/{n}.xhtml"), text.as_bytes())?;
    }
    for n in 1..=chapter_count {
        let linear = if n == 4 { "no" } else { "yes" };
        spine.push_str(&format!(r#"<itemref idref="c{n}" linear="{linear}"/>"#));
    }
    add(
        "OPS/content.opf",
        format!("{opf}</manifest>{spine}</spine></package>").as_bytes(),
    )?;
    zip.finish()?;
    Ok(())
}

fn cached(dir: &Path, path: &Path) -> Result<Vec<PathBuf>> {
    let root = dir
        .join("native-media")
        .join(format!("{:016x}", stable_identity(path)?));
    Ok(fs::read_dir(root)?.map(|f| f.unwrap().path()).collect())
}

#[test]
fn epub2_ncx_and_epub3_nav_follow_spine_and_anchor_positions() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("cache (图) #1");
    let chapter = "<p>从山脚走到山顶。</p>".repeat(800);
    for nav in [true, false] {
        let path = tmp
            .path()
            .join(if nav { "book.kepub" } else { "book.epub" });
        make_epub(&path, nav, "OPS/Font.otf", 12, &chapter)?;
        let original = fs::read(&path)?;
        let file = TextFile::book(path.clone(), &dir)?;
        let md = file.buf.text();
        assert!(md.contains("夏日手记") && md.contains("林舟"));
        assert_eq!(md.matches("从山脚走到山顶。").count(), 9600);
        assert!(md.ends_with("结尾12。\n\n"));
        let outline = &file.preview.outline;
        assert_eq!(outline.len(), 13);
        for (i, &(label, level)) in [
            ("山间", 1),
            ("泉水", 2),
            ("归途", 2),
            ("余音", 1),
            ("故事4", 1),
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(
                (outline[i].title.as_str(), outline[i].level),
                (label, level)
            );
            let block = &file.preview.md.as_ref().unwrap().blocks[file.preview.heading_items[i]];
            assert_eq!(outline[i].byte_offset, block.source_range.start);
        }
        assert!(
            md.find("溪流").unwrap() < outline[1].byte_offset
                && outline[1].byte_offset < md.find("清冽").unwrap()
        );
        let files = cached(&dir, &path)?;
        assert_eq!(files.len(), 2);
        assert_eq!(md.matches("![](").count(), 3);
        let mut count = 0;
        for b in &file.preview.md.as_ref().unwrap().blocks {
            if let asakoview_text::markdown::BlockKind::Image { url, .. } = &b.kind {
                let file = file.book_media.as_ref().unwrap().join(url);
                assert!(files.contains(&file));
                image::load_from_memory(&fs::read(file)?)?;
                count += 1;
            }
        }
        assert_eq!(count, 3);
        fs::write(&files[0], b"reused")?;
        assert_eq!(read(&path, &dir)?.0, md);
        assert_eq!(fs::read(&files[0])?, b"reused");
        assert_eq!(fs::read(&path)?, original);
    }
    Ok(())
}

#[test]
fn nav_preserves_unlinked_groups_and_html_entities() -> Result<()> {
    let mut toc = Contents::new();
    contents(
        "OPS/nav.xhtml",
        r#"<nav xmlns:epub="http://www.idpf.org/2007/ops" epub:type="toc">
        <ol><li><span>第一卷&nbsp;夏</span><ol><li><a href="book.xhtml#s">第一节</a></li></ol></li></ol>
        </nav>"#,
        true,
        &mut toc,
    )?;
    let part = markup::render(
        r#"<section id="s"><h1>第一节</h1><p>开始</p></section>"#,
        toc.remove("OPS/book.xhtml").unwrap(),
        false,
        |_| None,
    )?;
    assert_eq!(part.markdown, "# 第一卷 夏\n\n## 第一节\n\n开始\n\n");
    Ok(())
}

#[test]
fn encrypted_text_rejected_and_paths_stay_inside_zip() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("protected.epub");
    make_epub(&path, true, "OPS/text/1.xhtml", 2, "<p>test</p>")?;
    assert!(
        read(&path, tmp.path())
            .unwrap_err()
            .to_string()
            .contains("DRM")
    );
    for bad in [
        "../../x",
        "%2e%2e/%2E%2E/x",
        "file:///a",
        "C:\\temp",
        "//server/path",
        "http://x",
    ] {
        assert!(entry("OPS/a", bad).is_none());
    }
    assert_eq!(
        entry("OPS/a", "../cover%20a.png?x#id").as_deref(),
        Some("cover a.png")
    );
    Ok(())
}

#[test]
fn fb2_sections_poem_images_and_read_only_session() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("book.fb2");
    let xml = format!(
        r##"<FictionBook xmlns:l="http://www.w3.org/1999/xlink">
        <description><title-info><book-title>岛</book-title><author><first-name>张</first-name>
        <last-name>明</last-name></author><coverpage><image l:href="#cover"/></coverpage></title-info></description>
        <body><section><title><p>风</p></title><epigraph><p>引子</p></epigraph>
        <section><title><p>潮</p></title><subtitle>清晨</subtitle><cite><p>引文</p></cite>
        <poem><stanza><v>潮起</v><v>潮落</v></stanza></poem><empty-line/>
        <image l:href="#../pic"/>{}</section></section></body><body name="notes"><p>最后一条注解</p></body>
        <binary id="cover" content-type="image/png">{PNG}</binary>
        <binary id="../pic" content-type="image/png"> {PNG}
        </binary><binary id="never" content-type="image/png">{PNG}</binary></FictionBook>"##,
        "<p>一段正文。</p>".repeat(2000)
    );
    fs::write(&path, &xml)?;
    let file = TextFile::book(path.clone(), tmp.path())?;
    let md = file.buf.text();
    for part in [
        "岛",
        "张 明",
        "# 风",
        "## 潮",
        "### 清晨",
        "> 引文",
        "> 引子",
        "潮起  \n潮落",
        "最后一条注解",
    ] {
        assert!(md.contains(part), "{part}");
    }
    assert_eq!(cached(tmp.path(), &path)?.len(), 2);
    assert_eq!(file.buf.search("一段正文").len(), 2000);
    assert!(file.preview.states.is_empty());
    let file = Rc::new(RefCell::new(file));
    let mut config = AppConfig::default();
    let mut s = TextSession::new(file.clone(), &config, false);
    s.bind_inline(&file.borrow());
    assert!(!s.editable() && s.inline.is_none());
    s.locate(file.borrow().preview.outline[1].byte_offset);
    assert!(s.remember(&mut config));
    config.text_bookmarks[0].view_mode = ViewMode::Source;
    let restored = TextSession::new(file.clone(), &config, true);
    assert_eq!(restored.mode, ViewMode::Reading);
    assert_eq!(restored.flow.head, config.text_bookmarks[0].byte_offset);
    let entry = TabEntry {
        owner: gpui::EntityId::from(1u64),
        tree: None,
        content: TabContent::Text(restored),
    };
    assert_eq!(entry.path().as_ref(), Some(&path));
    assert_eq!(entry.other_book_engine(), Some(EbookEngine::Calibre));
    let c = entry.capabilities();
    for cmd in [
        Cmd::Mode,
        Cmd::SaveText(false),
        Cmd::SaveText(true),
        Cmd::Cut,
        Cmd::Paste,
        Cmd::Undo(false),
    ] {
        assert!(!cmd.supported(c));
    }
    for cmd in [
        Cmd::Search,
        Cmd::Font(1),
        Cmd::Minimap,
        Cmd::Copy,
        Cmd::Drawer(0),
    ] {
        assert!(cmd.supported(c));
    }
    assert_eq!(fs::read_to_string(path)?, xml);
    Ok(())
}

#[test]
fn markup_structure_entities_and_legacy_xml_encoding() -> Result<()> {
    let src = r#"<HEAD><title>标 题</title><style>hide</style></HEAD>
        <h6>小节</h6><p><b>甲</b> <i>乙</i> <s>丙</s> <code>x_y</code><br>换行&nbsp;&copy;&#33;</p>
        <blockquote><p>引言</p></blockquote><ol><li>甲</li><li>乙</li></ol><ul><li>丙</li></ul>
        <hr><pre>1 &lt; 2
    3</pre><table><tr><th>甲</th><th>乙</th></tr><tr><td>一</td><td>二</td></tr></table>
        <p>![no](file:///secret)</p><script>hide</script>"#;
    let ch = markup::render(src, Targets::new(), false, |_| None)?;
    assert_eq!(ch.title, "标 题");
    assert!(!ch.markdown.contains("hide"));
    for part in [
        "###### 小节",
        "**甲** *乙* ~~丙~~ \u{60}x_y\u{60}  \n换行\u{a0}©!",
        "> 引言",
        "1. 甲\n2. 乙",
        "- 丙",
        "***",
        "1 < 2\n    3",
        "| --- | --- |",
        "| 一 | 二 |",
    ] {
        assert!(ch.markdown.contains(part), "{part}: {}", ch.markdown);
    }
    let parsed = MarkdownDoc::parse(&ch.markdown);
    assert!(
        !parsed
            .blocks
            .iter()
            .any(|b| matches!(b.kind, asakoview_text::markdown::BlockKind::Image { .. }))
    );
    let src = "<?xml version='1.0' encoding='GBK'?><p>茶</p>";
    assert_eq!(decode(encoding_rs::GBK.encode(src).0.as_ref())?, src);
    Ok(())
}

#[test]
fn auto_prefers_native_except_for_annotations_and_cbz() {
    use EbookEngine::*;
    for annotated in [false, true] {
        for pref in [Auto, Native, Calibre] {
            for ext in [
                "epub", "kepub", "fb2", "mobi", "prc", "azw", "azw3", "pobi", "CBZ",
            ] {
                let path = PathBuf::from(format!("书.{ext}"));
                assert_eq!(
                    super::super::use_native(&path, pref, annotated),
                    ext != "CBZ" && (pref == Native || pref == Auto && !annotated)
                );
            }
        }
    }
}

#[test]
#[ignore = "全本解析、建索引和尾章搜索计时；不依赖外部样本"]
fn million_han() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("million.epub");
    let paragraph = format!("<p>{}。</p>", "山上有一片青翠的竹林".repeat(10));
    make_epub(&path, true, "OPS/Font.otf", 100, &paragraph.repeat(100))?;
    for _ in 0..2 {
        let start = std::time::Instant::now();
        let f = TextFile::book(path.clone(), tmp.path())?;
        let elapsed = start.elapsed();
        let search = std::time::Instant::now();
        let hits = f.buf.search("结尾100");
        let search = search.elapsed();
        assert_eq!(hits.len(), 1);
        assert!(f.preview.stats.han >= 1_000_000);
        eprintln!(
            "{} han, {} UTF-8 bytes, {} blocks, load+index={elapsed:?}, search={search:?}",
            f.preview.stats.han,
            f.buf.text().len(),
            f.preview.md.unwrap().blocks.len()
        );
    }
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "在独立进程中运行 GPUI；已安装 Calibre 时验证真实往返，否则验证缺组件回退"]
fn reader_roundtrip() -> Result<()> {
    use crate::{AppState, app, icons, open_window, state, tab, test_input};
    use std::{
        cell::Cell,
        time::{Duration, Instant},
    };
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("夏日手记.epub");
    make_epub(&path, true, "OPS/Font.otf", 12, &"<p>一场雨刚停，窗外的竹林还在滴水。我合上书，沿着石阶往山里走。石阶尽头是一道清泉，几片刚落下的竹叶在浅浅的水里打转。</p>".repeat(10))?;
    let before = fs::read(&path)?;
    let book = path.clone();
    let root = tmp.path().to_owned();
    let installed = crate::ebook::converter().is_ok();
    let ok = Rc::new(Cell::new(false));
    let success = ok.clone();
    gpui_platform::application()
        .with_assets(icons::Assets)
        .run(move |cx| {
            cx.set_global(AppState::new(true));
            state(cx).data_dir = Some(root);
            state(cx).config.ebook_engine = EbookEngine::Auto;
            let task = open_window(None, None, false, cx);
            cx.spawn(async move |cx| {
                let h = task.await.unwrap();
                let start = Instant::now();
                let wh = h
                    .update(cx, |v, w, cx| {
                        v.load_tabs(vec![book.clone()], None, w, cx);
                        v.side = true;
                        v.drawer = 0;
                        w.window_handle()
                    })
                    .unwrap();
                let mut stage = 0;
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                    wh.update(cx, |_, w, cx| test_input::draw(w, cx)).unwrap();
                    let result = h.update(cx, |v, w, cx| -> Result<bool> {
                        ensure!(start.elapsed().as_secs() < 60, "timeout");
                        if v.loading > 0 {
                            return Ok(false);
                        }
                        ensure!(v.nav.tabs.len() == 1, "duplicate tab");
                        let id = v
                            .nav
                            .reading()
                            .with_context(|| format!("open error: {:?}", v.message))?;
                        let e = tab(cx, id);
                        ensure!(e.path() == Some(book.clone()));
                        ensure!(app(cx).config.recent_files == std::slice::from_ref(&book));
                        // 同一本书切换引擎后仍读电子书锁，而非 PDF 锁；顶栏始终可跳页。
                        if stage != 1 || installed {
                            ensure!(
                                e.reader_pin(v.preferences(cx))
                                    == Some(("ebook_hud_pinned", false))
                            );
                            ensure!(v.toolbar_page(w.viewport_size().width.into(), cx).is_some());
                        }
                        match stage {
                            0 | 2 => {
                                ensure!(
                                    e.text().is_some()
                                        && !v.supports(Cmd::Mode, cx)
                                        && !v.supports(Cmd::SaveText(false), cx)
                                );
                                ensure!(
                                    v.supports(Cmd::Search, cx) && v.supports(Cmd::Minimap, cx)
                                );
                                ensure!(
                                    crate::text_view::formatting::Target::capture(id, cx).is_none()
                                );
                                ensure!(!crate::text_editor::replace(id, 0..0, "!", false, cx));
                                if stage == 2 {
                                    let s = tab(cx, id).text().unwrap();
                                    ensure!(s.top(&s.file.borrow()) > 0);
                                    ensure!(s.flow.zoom == 1.25, "分页返回原生丢失倍率");
                                    return Ok(true);
                                }
                                eprintln!("first GPUI scene {:?}", start.elapsed());
                                v.act(Cmd::Zoom(1.25), w, cx);
                                let s = crate::tab_mut(cx, id).text_mut().unwrap();
                                let last =
                                    s.file.borrow().preview.outline.last().unwrap().byte_offset;
                                s.jump_markdown(last);
                                v.act(Cmd::Mode, w, cx);
                                v.act(Cmd::SaveText(false), w, cx);
                                v.act(Cmd::SwitchBook, w, cx);
                            }
                            1 if installed => {
                                ensure!(e.pdf().is_some(), "Calibre: {:?}", v.message);
                                let initial = e.pdf().unwrap().current();
                                let last = e.page_count() - 1;
                                let target = if initial == last { 0 } else { last };
                                ensure!(initial != target);
                                v.act(Cmd::Jump(target), w, cx);
                                v.act(Cmd::Zoom(1.75), w, cx);
                                for (key, page) in [("alt-left", initial), ("alt-right", target)] {
                                    ensure!(v.jump_key(&gpui::Keystroke::parse(key).unwrap(), cx));
                                    ensure!(crate::doc(cx, id).current() == page, "分页历史 {key}");
                                }
                                if v.supports(Cmd::Mode, cx) {
                                    v.act(Cmd::Mode, w, cx);
                                    ensure!(tab(cx, id).reader_pin(v.preferences(cx)).is_none());
                                    ensure!(
                                        v.toolbar_page(w.viewport_size().width.into(), cx)
                                            .is_some()
                                    );
                                    ensure!(
                                        tab(cx, id).zoom_factor() == 1.,
                                        "提取文字串入纸面倍率"
                                    );
                                    v.act(Cmd::Zoom(0.85), w, cx);
                                    v.act(Cmd::Mode, w, cx);
                                    ensure!(
                                        tab(cx, id).zoom_factor() == 1.75,
                                        "纸面倍率被提取文字或历史覆盖"
                                    );
                                }
                                let key = crate::file_key(&book);
                                let c = &app(cx).config;
                                ensure!(
                                    c.file_zoom(&key, crate::config::ZoomSlot::Page) == Some(1.75)
                                        && c.file_zoom(&key, crate::config::ZoomSlot::Reading)
                                            == Some(1.25)
                                );
                                v.act(Cmd::SwitchBook, w, cx);
                            }
                            1 => {
                                ensure!(
                                    e.text().is_some()
                                        && v.retry_books == [(book.clone(), Some(id))]
                                );
                                v.retry_books(EbookEngine::Native, w, cx);
                            }
                            _ => unreachable!(),
                        }
                        stage += 1;
                        Ok(false)
                    });
                    match result {
                        Ok(Ok(false)) => continue,
                        Ok(Ok(true)) => success.set(true),
                        err => eprintln!("{err:?}"),
                    }
                    break;
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(ok.get());
    assert_eq!(before, fs::read(path)?);
    Ok(())
}

#[test]
#[ignore = "用本机 Calibre 制作真实的无 DRM 测试书，阅读阶段仅用原生引擎"]
fn real_kindle_containers() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let html = tmp.path().join("story.html");
    fs::write(tmp.path().join("pic.png"), BASE64_STANDARD.decode(PNG)?)?;
    let paragraphs = "<p>清晨，海潮拍岸。</p>".repeat(4000);
    fs::write(
        &html,
        format!(
            r#"<html><head><meta charset="utf-8"/><title>海岸</title>
        <style>p {{ color: green; }}</style></head><body><h1>潮声</h1>{paragraphs}
        <img src="pic.png"/><h2>尾声</h2><p>最后一朵浪花</p></body></html>"#
        ),
    )?;
    for ext in ["azw3", "mobi"] {
        let file = html.with_extension(ext);
        let mut cmd = std::process::Command::new(crate::ebook::converter()?);
        let result = cmd
            .current_dir(tmp.path())
            .env("CALIBRE_CONFIG_DIRECTORY", tmp.path().join("settings"))
            .arg(&html)
            .arg(&file)
            .args(["--input-encoding", "utf-8"])
            .output()?;
        ensure!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let (md, _, _, _) = read(&file, tmp.path())?;
        assert!(md.contains("潮声") && md.contains("尾声"));
        assert!(md.contains("最后一朵浪花"));
        assert_eq!(md.matches("清晨，海潮拍岸。").count(), 4000);
        assert!(md.contains("!["), "{ext}");
        assert!(!md.contains("color: green"));
    }
    Ok(())
}

#[test]
fn bounded_chapter_and_sparse_table() -> Result<()> {
    assert!(decode_limit(&b"12345"[..], 4).is_err());
    // 用四字节替代实际的媒体预算，第二个条目超过剩余预算，不能发布部分图片。
    let dir = tempfile::tempdir()?;
    let media = Media(dir.path().to_owned(), Cell::new(4));
    let write = |dest: &mut File, limit: u64| -> Result<()> {
        io::copy(&mut b"img".as_slice().take(limit + 1), dest)?;
        Ok(())
    };
    assert!(media.save("first", "png", write).is_some());
    assert!(media.save("second", "png", write).is_none());
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    let table = format!(
        "<table><tr>{}<td>end</td></tr>{}</table>",
        "<td>1</td>".repeat(1000),
        "<tr><td>2</td></tr>".repeat(1000)
    );
    let out = markup::render(&table, Targets::new(), false, |_| None)?;
    assert!(out.markdown.contains("end"));
    assert!(out.markdown.len() < 20_000);
    Ok(())
}

#[test]
#[ignore = "约 14 MiB 未压缩 EPUB 的全本索引与尾章查找"]
fn large_epub_native_search() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large.epub");
    let mut zip = zip::ZipWriter::new(File::create(&path)?);
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file("META-INF/container.xml", options)?;
    zip.write_all(br#"<container><rootfile full-path="package.opf"/></container>"#)?;
    let mut items = String::new();
    let mut spine = String::new();
    let paragraph = format!("<p>{}</p>", "一条林间小路，溪流经过山坡。".repeat(24));
    let body = paragraph.repeat((1024 * 1024) / paragraph.len() + 1);
    for i in 0..14 {
        zip.start_file(format!("{i}.xhtml"), options)?;
        write!(
            zip,
            "<html><body><h1>章{i}</h1>{body}<p>尾章定位{i}。</p></body></html>"
        )?;
        items.push_str(&format!(
            r#"<item id="c{i}" href="{i}.xhtml" media-type="application/xhtml+xml"/>"#
        ));
        spine.push_str(&format!(r#"<itemref idref="c{i}"/>"#));
    }
    zip.start_file("package.opf", options)?;
    write!(
        zip,
        "<package><manifest>{items}</manifest><spine>{spine}</spine></package>"
    )?;
    drop(zip.finish()?);
    assert!(super::super::use_native(&path, EbookEngine::Auto, false));
    let start = std::time::Instant::now();
    let f = TextFile::book(path.clone(), dir.path())?;
    let elapsed = start.elapsed();
    let found = f.buf.search("尾章定位13");
    assert_eq!(found.len(), 1);
    eprintln!(
        "{} bytes, native load+index={elapsed:?}, with tail search={:?}",
        path.metadata()?.len(),
        start.elapsed()
    );
    Ok(())
}

/// 用户样本只读。固定最长段起的 52 字折行、2320 px 视口，和 R3 模型用同一组坐标。
#[test]
#[ignore = "本地 ASAKO_TEST_EPUB；仅输出规模与耗时"]
fn sample_native_projection() -> Result<()> {
    use asakoview_text::buffer::MatchIndex;
    use std::{hint::black_box, sync::atomic::AtomicBool, time::Instant};
    let cache = tempfile::tempdir()?;
    let t = Instant::now();
    let f = TextFile::book(
        std::env::var_os("ASAKO_TEST_EPUB").unwrap().into(),
        cache.path(),
    )?;
    let raw = f.buf.text();
    let blocks = &f.preview.md.as_ref().unwrap().blocks;
    eprintln!(
        "load={:?} bytes={} chars={} lines={} blocks={}",
        t.elapsed(),
        raw.len(),
        raw.chars().count(),
        f.buf.line_count(),
        blocks.len()
    );
    assert_eq!(
        (raw.len(), f.buf.line_count(), blocks.len()),
        (22056870, 292246, 147349)
    );
    let t = Instant::now();
    for _ in 0..10 {
        black_box((
            blocks
                .iter()
                .map(|b| b.source_range.start)
                .collect::<Vec<_>>(),
            raw.to_owned(),
        ));
    }
    eprintln!(
        "snapshot={:?} bytes={}",
        t.elapsed() / 10,
        raw.len() + blocks.len() * size_of::<usize>()
    );
    let t = Instant::now();
    for _ in 0..10000 {
        black_box((f.preview.block_starts.clone(), f.buf.snapshot()));
    }
    eprintln!("shared={:?}", t.elapsed() / 10000);
    let mut frame = vec![];
    let mut y = 0.;
    for b in &blocks[70553..] {
        if y >= 2320. {
            break;
        }
        let start = b.source_range.start;
        let end = start + raw[b.source_range.clone()].trim_end().len();
        let mut rows = vec![];
        let mut x = start;
        while y < 2320. && x < end {
            let next = raw[x..end]
                .char_indices()
                .nth(52)
                .map_or(end, |(n, _)| x + n);
            rows.push(x..next);
            x = next;
            y += 26.;
        }
        frame.push((start..end, rows));
        y += 5.44;
    }
    for (case, (q, n, k)) in [
        ("韩立", 51456, 47012),
        ("的", 251225, 109321),
        ("灵石", 1421, 1123),
        ("，", 403658, 129252),
    ]
    .into_iter()
    .enumerate()
    {
        let (mut i, mut items) = (0, Vec::new());
        let t = Instant::now();
        let hits = MatchIndex::search(raw, q, &AtomicBool::new(false), |h| {
            while blocks
                .get(i + 1)
                .is_some_and(|b| b.source_range.start <= h.range.start)
            {
                i += 1
            }
            if items.last() != Some(&i) {
                items.push(i);
            }
        })
        .unwrap();
        eprintln!(
            "case={case} hits={} items={} scan={:?}",
            hits.len(),
            items.len(),
            t.elapsed()
        );
        assert_eq!((hits.len(), items.len()), (n, k));
        assert!(
            hits.iter()
                .map(|h| h.range)
                .eq(raw.match_indices(q).map(|(at, _)| at..at + q.len()))
        );
        let t = Instant::now();
        let mut visible = 0;
        for _ in 0..100 {
            visible = 0;
            for (para, rows) in &frame {
                let mut cursor = hits.lower_bound(para.start);
                for row in rows {
                    cursor.visit_row(row.clone(), |ordinal, r| {
                        black_box((ordinal, r));
                        visible += 1;
                    });
                }
            }
        }
        eprintln!("visible={visible} traversal={:?}", t.elapsed() / 100);
        // 旧版每次 get 都从锚点重放。逐项计算差分成本的前缀和，
        // 用相同的 map/enumerate/skip 适配器计数，避免在回归里真的卡住几分钟。
        let mut costs = Vec::new();
        let mut total = vec![0usize];
        let mut prev = None;
        let mut cost = 0usize;
        for (n, h) in hits.iter().enumerate() {
            if n % 256 == 0 {
                cost = 0;
            } else if cost > 0 || prev != Some((h.range.start, h.line)) {
                cost += 1;
            }
            costs.push(cost);
            total.push(total.last().unwrap() + cost);
            prev = Some((h.range.end, h.line));
        }
        let skipped = Cell::new(0);
        let _ = (0..512)
            .map(|i| {
                skipped.set(skipped.get() + 1);
                i
            })
            .enumerate()
            .skip(256)
            .next();
        let mut old = 0;
        let mut new = 0;
        let locate = |at: usize, counter: &mut usize| {
            let (mut l, mut r) = (0, hits.len());
            while l < r {
                let m = (l + r) / 2;
                *counter += costs[m];
                if hits.get(m).unwrap().range.end <= at {
                    l = m + 1;
                } else {
                    r = m;
                }
            }
            l
        };
        for (para, rows) in &frame {
            let first = locate(para.start, &mut old);
            old += costs.get(first).copied().unwrap_or(0);
            let mut cursor = hits.lower_bound(para.start);
            // 恰在组首命中时，二分选中的是前一组，其末项再推进到当前锚点。
            let start = first.saturating_sub(1) / 256 * 256;
            for row in rows {
                cursor.visit_row(row.clone(), |_, _| {});
                if !hits.get(first).is_some_and(|m| m.range.start < para.end) {
                    continue;
                }
                let mut j = locate(row.start, &mut old);
                if skipped.get() > 1 {
                    old += total[j];
                }
                while let Some(m) = hits.get(j) {
                    old += costs[j];
                    if m.range.start >= row.end {
                        break;
                    }
                    j += 1;
                }
            }
            new += costs[start..=cursor.ordinal().min(n - 1)]
                .iter()
                .filter(|&&c| c > 0)
                .count();
        }
        eprintln!(
            "skip_calls={} old_deltas={old} new_deltas={new}",
            skipped.get()
        );
    }
    Ok(())
}

#[test]
fn paper_chapter_image_roles_follow_spine_not_file_names() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("scan.epub");
    let mut z = zip::ZipWriter::new(File::create(&path)?);
    for (name, source) in [
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#,
        ),
        (
            "book.opf",
            r#"<package><metadata><title>扫描读本</title></metadata><manifest>
        <item id="png" href="scan.png" media-type="image/png"/>
        <item id="single" href="single.xhtml" media-type="application/xhtml+xml"/>
        <item id="mixed" href="mixed.xhtml" media-type="application/xhtml+xml"/>
        </manifest><spine><itemref idref="png"/><itemref idref="single"/><itemref idref="mixed"/></spine></package>"#,
        ),
        (
            "single.xhtml",
            r#"<html><body><p><img src="scan.png"/></p></body></html>"#,
        ),
        (
            "mixed.xhtml",
            r#"<html><body><p>说明</p><img src="scan.png"/></body></html>"#,
        ),
    ] {
        z.start_file(name, zip::write::SimpleFileOptions::default())?;
        z.write_all(source.as_bytes())?;
    }
    z.start_file("scan.png", zip::write::SimpleFileOptions::default())?;
    z.write_all(&BASE64_STANDARD.decode(PNG)?)?;
    z.finish()?;
    let f = TextFile::book(path, dir.path())?;
    let roles = f
        .preview
        .md
        .as_ref()
        .unwrap()
        .blocks
        .iter()
        .filter(|b| matches!(b.kind, asakoview_text::BlockKind::Image { .. }))
        .map(|b| f.book_pages.contains(&b.source_range.start))
        .collect::<Vec<_>>();
    assert_eq!(roles, [true, true, false], "{}", f.buf.text());
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "独立 GPUI 消息循环和 PDFium，混排原生 EPUB 与纸面"]
fn split_rails_roundtrip() -> Result<()> {
    use crate::{
        Drag, app, doc, edit, frame, state, tab,
        test_input::{draw, press, release},
        tray,
    };
    use gpui::{MouseButton, MouseMoveEvent, PlatformInput, point, px, size};
    use std::time::{Duration, Instant};
    crate::window::native_tests::run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let book = tmp.path().join("故事.epub");
        make_epub(
            &book,
            true,
            "OPS/Font.otf",
            10,
            &"<p>一场雨刚停，窗外的竹林还在滴水。我沿着石阶往山里走。</p>".repeat(32),
        )?;
        let file = Rc::new(RefCell::new(TextFile::book(book, tmp.path())?));
        let comic = tmp.path().join("色卡.cbz");
        let mut zip = zip::ZipWriter::new(File::create(&comic)?);
        for i in 0..42 {
            zip.start_file(format!("{i}.jpg"), zip::write::SimpleFileOptions::default())?;
            let image = image::RgbImage::from_pixel(320, 420, image::Rgb([105 + i * 3, 165, 178]));
            image::codecs::jpeg::JpegEncoder::new(&mut zip).encode_image(&image)?;
        }
        zip.finish()?;
        let pdf = tmp.path().join("色卡.pdf");
        crate::ebook::comic::direct(&comic, &pdf)?;
        let (wh, hwnd) = reader.update(cx, |v, w, cx| {
            w.resize(size(px(1140.), px(740.)));
            state(cx).config.minimap_rail = true;
            v.side = false;
            v.load_tabs(vec![pdf], None, w, cx);
            (w.window_handle(), frame::hwnd(w).unwrap())
        })?;
        tray::present(hwnd, true);
        let deadline = Instant::now() + Duration::from_secs(15);
        while reader.update(cx, |v, _, _| v.loading > 0)? {
            ensure!(Instant::now() < deadline, "打开 PDF 超时");
            cx.background_executor()
                .timer(Duration::from_millis(20))
                .await;
        }
        reader.update(cx, |v, w, cx| v.act(Cmd::PdfEdit, w, cx))?;
        crate::window::native_tests::immersive::editor_cycle(reader, cx).await?;
        reader.update(cx, |v, w, cx| {
            let book = v.editing_pdf(cx).expect("Esc 不可关闭 PDF 编辑会话");
            v.finish_pdf_edit(book, w, cx);
        })?;
        let (paper, flow) = reader.update(cx, |v, w, cx| {
            let paper = v.nav.reading().expect("PDF 未打开");
            v.add_text(file, true, false, None, w, cx);
            let flow = v.nav.reading().unwrap();
            v.insert_column(flow, 1, false, w, cx);
            (paper, flow)
        })?;
        let redraw = |cx: &mut gpui::AsyncApp| {
            wh.update(cx, |_, w, cx| {
                draw(w, cx);
                draw(w, cx);
            })
        };
        redraw(cx)?;
        let widths = |cx: &mut gpui::AsyncApp| {
            reader.update(cx, |v, w, cx| {
                [paper, flow].map(|id| v.pane_rail(id, w, cx).width)
            })
        };
        assert_eq!(widths(cx)?, [86., 108.]);
        crate::window::native_tests::immersive::paper_edges(reader, cx, paper, flow).await?;
        redraw(cx)?;
        let outer = |cx: &mut gpui::AsyncApp| {
            reader.update(cx, |v, w, cx| {
                let s = v.split.as_ref().unwrap();
                let [a, b] = [s.content(0), s.content(1)];
                let p = doc(cx, paper);
                let list = &tab(cx, flow).flow().unwrap().list;
                assert!(
                    (p.dimensions.0 as f32 + v.pane_rail(paper, w, cx).width
                        - f32::from(a.size.width))
                    .abs()
                        < 1.
                );
                assert!(
                    (f32::from(list.viewport_bounds().size.width - b.size.width)
                        + v.pane_rail(flow, w, cx).width)
                        .abs()
                        < 1.
                );
                [a, b]
            })
        };
        let [a, b] = outer(cx)?;
        let range = cx.update(|cx| doc(cx, paper).rail_range.clone());
        ensure!(
            !range.is_empty()
                && range.len() <= (f32::from(a.size.height) / 72.).ceil() as usize + 2
        );
        reader.update(cx, |v, w, cx| v.act(Cmd::Minimap, w, cx))?;
        redraw(cx)?;
        assert_eq!(widths(cx)?, [12., 12.]);
        ensure!(cx.update(|cx| {
            doc(cx, paper).rail_range.is_empty()
                && doc(cx, paper)
                    .plan
                    .iter()
                    .all(|(_, p)| *p != crate::Priority::Thumbnail)
        }));
        let begin = |cx: &mut gpui::AsyncApp, pos| {
            wh.update(cx, |_, w, cx| {
                press(w, cx, pos, MouseButton::Left, 1);
                draw(w, cx);
            })
        };
        let drag = |cx: &mut gpui::AsyncApp, position| {
            wh.update(cx, |_, w, cx| {
                w.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        pressed_button: Some(MouseButton::Left),
                        ..Default::default()
                    }),
                    cx,
                );
                draw(w, cx);
                release(w, cx, position, 1);
                draw(w, cx);
            })
        };
        // 第一击直接命中非焦点栏，越过分隔线后仍只移动发起栏。
        let progress = |cx: &mut gpui::AsyncApp| {
            cx.update(|cx| crate::flow_rail::linked_position(tab(cx, flow).flow().unwrap()))
        };
        let before = progress(cx);
        begin(cx, point(a.right() - px(6.), a.center().y))?;
        ensure!(
            reader.update(
                cx,
                |v, _, cx| matches!(v.drag,Some(Drag::Rail(g)) if g.id==paper)
                    && doc(cx, paper).current() > 10
            )?,
            "纸面首击"
        );
        drag(cx, point(b.center().x, b.bottom() + px(20.)))?;
        let last = cx.update(|cx| doc(cx, paper).current());
        ensure!(
            last >= 40 && progress(cx) == before,
            "纸面到尾和流式隔离 {last}"
        );
        begin(cx, point(b.right() - px(6.), b.center().y))?;
        ensure!(
            reader.update(
                cx,
                |v, _, _| matches!(v.drag,Some(Drag::FlowRail(g)) if g.id==flow)
            )?,
            "流式首击"
        );
        drag(cx, point(a.center().x, a.bottom() + px(20.)))?;
        redraw(cx)?;
        ensure!(
            progress(cx) > 0.98 && cx.update(|cx| doc(cx, paper).current()) == last,
            "流式到尾与纸面隔离 {}",
            progress(cx)
        );
        // 两栏同在末尾。开启联动后只转发一次发起栏的相对位移，松手后仍保持对齐。
        reader.update(cx, |v, w, cx| v.act(Cmd::LinkPanes, w, cx))?;
        redraw(cx)?;
        begin(cx, point(b.right() - px(6.), b.bottom() - px(10.)))?;
        drag(cx, point(a.center().x, a.top() - px(10.)))?;
        redraw(cx)?;
        ensure!(
            progress(cx) < 0.02 && cx.update(|cx| doc(cx, paper).current()) <= 1,
            "联动回到开头"
        );
        reader.update(cx, |v, w, cx| {
            v.act(Cmd::LinkPanes, w, cx);
            v.act(Cmd::Minimap, w, cx);
            v.split
                .as_mut()
                .unwrap()
                .resize_at(0, point(a.left() + px(255.), a.top()));
        })?;
        redraw(cx)?;
        assert_eq!(widths(cx)?, [12., 108.]);
        ensure!(
            cx.update(|cx| app(cx).config.minimap_rail && doc(cx, paper).rail_range.is_empty())
        );
        reader.update(cx, |v, _, _| {
            v.split
                .as_mut()
                .unwrap()
                .resize_at(0, point(a.right(), a.top()))
        })?;
        redraw(cx)?;
        assert_eq!(widths(cx)?, [86., 108.]);
        reader.update(cx, |v, w, cx| v.act(Cmd::StackPanes, w, cx))?;
        redraw(cx)?;
        let [a, b] = outer(cx)?;
        ensure!(a.bottom() < b.top());
        assert_eq!(widths(cx)?, [86., 108.]);
        reader.update(cx, |v, w, cx| {
            v.activate(paper, w, cx);
            v.act(Cmd::Mode, w, cx);
        })?;
        redraw(cx)?;
        assert_eq!(widths(cx)?, [86., 108.]);
        cx.update(|cx| edit(cx, paper).source.target = Some((8, 0)));
        begin(cx, point(a.right() - px(5.), a.center().y))?;
        ensure!(reader.update(
            cx,
            |v, _, cx| matches!(v.drag,Some(Drag::FlowRail(g)) if g.id==paper)
                && doc(cx, paper).source.target.is_none()
        )?);
        reader.update(cx, |v, w, cx| v.act(Cmd::Mode, w, cx))?;
        redraw(cx)?;
        ensure!(reader.update(cx, |v, _, _| v.drag.is_none())?);
        begin(cx, point(a.right() - px(5.), a.center().y))?;
        ensure!(reader.update(
            cx,
            |v, _, _| matches!(v.drag, Some(Drag::Rail(g)) if g.id == paper)
        )?);
        reader.update(cx, |v, w, cx| v.remove_confirmed(paper, false, w, cx))?;
        redraw(cx)?;
        ensure!(reader.update(cx, |v, _, cx| v.drag.is_none()
            && v.split.is_none()
            && !app(cx).sessions.contains_key(&paper))?);
        Ok(())
    })
}
