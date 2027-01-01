//! 全部用生产发布入口；不以文件后缀、非空文件或截图代替回读。
use super::*;
use image::AnimationDecoder;
use serde_json::Value;
use std::io::BufReader;
fn flow(text: &str, rich: RichViewKind) -> Document {
    Document::Flow(Flow {
        text: text.into(),
        rich,
        code: false,
        sep: None,
        root: ".".into(),
        office: None,
        row: 0,
    })
}
fn options(target: Target) -> Options {
    Options {
        target,
        ..Default::default()
    }
}
fn output(doc: Document, o: &Options, dir: &Path, stem: &str) -> Result<PathBuf> {
    run(
        doc,
        o,
        &dir.join(format!("{stem}.{}", o.ext())),
        &Progress::default(),
    )
}
const MD: &str = "# 第一章\n\n中文检索 Hello world\n\n- 测试\n\n|编号|说明|\n|---|---|\n|001|苹果|\n\n# 第二章\n\n独立内容";

#[cfg(windows)]
#[test]
#[ignore = "独立 GPUI 及 PDFium：用导出的可搜索 PDF 验证 Esc 逐层退出和合栏"]
fn reading_pdf_escape() -> Result<()> {
    use crate::{Cmd, app, doc, edit, test_input::shortcut};
    use std::time::{Duration, Instant};
    crate::window::native_tests::run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let path = output(
            flow(MD, RichViewKind::Markdown),
            &options(Pdf),
            tmp.path(),
            "reader",
        )?;
        let handle = reader.update(cx, |v, w, cx| {
            v.load_tabs(vec![path], None, w, cx);
            crate::tray::reveal(w);
            w.focus(&v.focus, cx);
            w.window_handle()
        })?;
        let start = Instant::now();
        while reader.update(cx, |v, _, _| v.loading > 0)? {
            ensure!(start.elapsed() < Duration::from_secs(15), "打开 PDF 超时");
            cx.background_executor()
                .timer(Duration::from_millis(20))
                .await;
        }
        let (paper, text) = reader.update(cx, |v, _, cx| {
            let id = v.nav.reading().unwrap();
            (
                id,
                app(cx)
                    .engine
                    .as_ref()
                    .unwrap()
                    .page_text(doc(cx, id).meta.id, 0),
            )
        })?;
        let text = text.recv().await??;
        ensure!(text.text().contains("Hello world"));
        let esc = |cx: &mut gpui::AsyncApp| handle.update(cx, |_, w, cx| shortcut(w, cx, "escape"));
        reader.update(cx, |v, w, cx| v.act(Cmd::PdfEdit, w, cx))?;
        ensure!(reader.update(cx, |v, _, cx| v.editing_pdf(cx).is_some())?);
        esc(cx)?;
        ensure!(reader.update(cx, |v, _, cx| v.editing_pdf(cx).is_none()
            && v.nav.reading() == Some(paper))?);
        reader.update(cx, |v, w, cx| v.act(Cmd::Pen, w, cx))?;
        ensure!(reader.update(cx, |v, _, _| v.pen)?);
        esc(cx)?;
        ensure!(reader.update(cx, |v, _, _| !v.pen && v.nav.reading() == Some(paper))?);
        let home = reader.update(cx, |v, w, cx| {
            v.act(Cmd::NewHome, w, cx);
            let home = v.nav.active.unwrap();
            v.insert_column(paper, 1, false, w, cx);
            v.focus_pane(paper, w, cx);
            let sel = &mut edit(cx, paper).selection;
            sel.text = Some((0, text.into()));
            sel.range = 0..2;
            home
        })?;
        esc(cx)?;
        ensure!(reader.update(cx, |v, _, cx| v.split.is_some()
            && v.nav.reading() == Some(paper)
            && doc(cx, paper).selection.range.is_empty())?);
        esc(cx)?;
        ensure!(reader.update(cx, |v, _, cx| v.split.is_none()
            && v.nav.tabs == [home]
            && !app(cx).sessions.contains_key(&paper))?);
        Ok(())
    })
}

#[cfg(windows)]
#[test]
#[ignore = "独立 GPUI 和 PDFium：复制后批注、折叠状态和顶栏跳页"]
fn pdf_copy_keeps_annotation_selection() -> Result<()> {
    use crate::{
        Cmd, Modal, PageLayoutMode,
        annotations::Annotate,
        app,
        book_position::{Host, test_button},
        doc, edit, input, state,
        test_input::{click, draw, hover, shortcut},
    };
    use asakoview_core::annotation::Mark;
    use gpui::{PlatformInput, ScrollDelta, ScrollEvent, point, px};
    use std::time::{Duration, Instant};
    crate::window::native_tests::run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let pages = (1..=8)
            .map(|i| format!("# 第 {i} 章\n\n中文检索 Hello world\n\n"))
            .collect::<String>();
        let path = output(
            flow(&pages, RichViewKind::Markdown),
            &options(Pdf),
            tmp.path(),
            "reader-copy",
        )?;
        let handle = reader.update(cx, |v, w, cx| {
            cx.set_global(input::TestClipboard(String::new()));
            v.load_tabs(vec![path], None, w, cx);
            crate::tray::reveal(w);
            w.focus(&v.focus, cx);
            w.window_handle()
        })?;
        let start = Instant::now();
        while reader.update(cx, |v, _, _| v.loading > 0)? {
            ensure!(start.elapsed() < Duration::from_secs(15), "打开 PDF 超时");
            cx.background_executor()
                .timer(Duration::from_millis(20))
                .await;
        }
        let (id, text) = reader.update(cx, |v, _, cx| {
            let id = v.nav.reading().unwrap();
            (
                id,
                app(cx)
                    .engine
                    .as_ref()
                    .unwrap()
                    .page_text(doc(cx, id).meta.id, 0),
            )
        })?;
        let text = text.recv().await??;
        // 按 PDFium 实际字符序号和行框选词；两次复制内容不同，防止读到上一次的载荷。
        for (key_copy, word) in [(false, "中文"), (true, "Hello")] {
            let start = text
                .chars
                .windows(word.chars().count())
                .position(|w| w.iter().map(|c| c.ch).eq(word.chars()))
                .context("缺少样本文字")?;
            let range = start..start + word.chars().count();
            let lines = text.ribbons(range.clone());
            ensure!(!lines.is_empty());
            reader.update(cx, |v, w, cx| {
                let sel = &mut edit(cx, id).selection;
                sel.text = Some((0, text.clone().into()));
                sel.range = range.clone();
                sel.lines = lines.clone();
                v.toast = None;
                if !key_copy {
                    v.act(Cmd::Copy, w, cx);
                }
            })?;
            if key_copy {
                handle.update(cx, |_, w, cx| shortcut(w, cx, "ctrl-c"))?;
            }
            reader.update(cx, |v, w, cx| -> Result<()> {
                let s = doc(cx, id);
                ensure!(input::clipboard_text(cx).as_deref() == Some(word));
                ensure!(
                    v.toast
                        .as_ref()
                        .is_some_and(|t| t.message == tr("已复制选中文字"))
                );
                ensure!(s.selection.range == range && s.selection.lines == lines);
                if key_copy {
                    v.act(Cmd::Mark(Annotate::Note(None)), w, cx);
                    ensure!(v.modal == Modal::Note(None));
                    v.field.set("夜空");
                    v.act(Cmd::Mark(Annotate::Save), w, cx);
                } else {
                    v.act(Cmd::Mark(Annotate::Underline), w, cx);
                }
                let s = doc(cx, id);
                ensure!(s.selection.range.is_empty() && s.selection.lines.is_empty());
                let notes = app(cx).notes.list(&s.meta);
                ensure!(notes.iter().any(|m| m.annotation.page == 0
                    && match &m.annotation.mark {
                        Mark::Underline(rects) => !key_copy && m.excerpt == word && *rects == lines,
                        Mark::Note { text, position } =>
                            key_copy && text == "夜空" && *position == (lines[0].x, lines[0].y),
                        _ => false,
                    }));
                Ok(())
            })??;
        }

        // 按实绘矩形验证顺序：左组、上一页、跳页、下一页、留白、查找、右轨、收起。
        use crate::book_position::{Probe, clear_probes, test_bounds};
        reader.update(cx, |_, w, _| w.resize(gpui::size(px(1390.), px(748.))))?;
        handle.update(cx, |_, w, cx| {
            clear_probes();
            draw(w, cx);
        })?;
        let rects = [
            Probe::Side,
            Probe::Left,
            Probe::Jump,
            Probe::Right,
            Probe::Search,
            Probe::Rail,
            Probe::Fold,
        ]
        .map(test_bounds)
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
        ensure!(
            rects.windows(2).all(|b| b[0].right() <= b[1].left()),
            "顶栏位置 {rects:?}"
        );
        ensure!(
            rects[4].left() - rects[3].right() > px(40.),
            "疑似没有将页码移至弹性空白之前 {rects:?}"
        );
        ensure!(rects[6].left() - rects[5].right() < px(12.));
        // 隐藏收起键不吞掉底栏锁；左箭头在封面不可点击。
        handle.update(cx, |_, w, cx| {
            crate::state(cx).config.show_hud_collapse_button = false;
            click(w, cx, rects[1].center());
            clear_probes();
            hover(w, cx, point(px(550.), w.viewport_size().height - px(2.)));
            draw(w, cx);
        })?;
        ensure!(test_bounds(Probe::ReaderFold).is_err() && test_bounds(Probe::Lock).is_ok());
        ensure!(reader.update(cx, |v, _, cx| v.modal == Modal::None
            && doc(cx, id).current() == 0)?);
        cx.update(|cx| state(cx).config.show_hud_collapse_button = true);
        // 真实点击两端热区、锁和顶栏，校验关闭开关时编辑器连同内容迁移到浮层。
        let area = reader.update(cx, |v, _, _| v.chrome.content.bounds())?;
        handle.update(cx, |_, w, cx| -> Result<()> {
            hover(w, cx, point(area.right() - px(2.), area.bottom() - px(4.)));
            draw(w, cx);
            click(w, cx, test_button(Probe::Lock)?);
            hover(w, cx, area.center());
            draw(w, cx);
            Ok(())
        })??;
        ensure!(reader.update(cx, |v, _, cx| v.hud_interactive(id, cx)
            && v.preferences(cx).pdf_hud_pinned
            && !v.preferences(cx).ebook_hud_pinned)?);
        reader.update(cx, |v, w, cx| v.act(Cmd::DismissHud, w, cx))?;
        handle.update(cx, |_, w, cx| -> Result<()> {
            draw(w, cx);
            shortcut(w, cx, "ctrl-g");
            draw(w, cx);
            Ok(())
        })??;
        ensure!(reader.update(cx, |v, _, _| v.hud_folded(id)
            && v.editing_page(id, Host::Float))?);
        handle.update(cx, |_, w, cx| -> Result<()> {
            shortcut(w, cx, "escape");
            draw(w, cx);
            click(w, cx, test_button(Probe::Jump)?);
            draw(w, cx);
            Ok(())
        })??;
        ensure!(
            reader.update(cx, |v, _, _| v.editing_page(id, Host::Toolbar)
                && !v.editing_page(id, Host::Bar))?
        );
        reader.update(cx, |v, _, cx| {
            v.field.set("３");
            state(cx).config.show_toolbar_page_counter = false;
        })?;
        handle.update(cx, |_, w, cx| draw(w, cx))?;
        ensure!(reader.update(cx, |v, _, _| v.editing_page(id, Host::Float)
            && v.field.value == "３")?);
        handle.update(cx, |_, w, cx| shortcut(w, cx, "enter"))?;
        ensure!(cx.update(|cx| doc(cx, id).current() == 2));
        // 命令设置的是目标页。切版式会锁定眼前的那一帧，须等纸面真正到达再切换。
        let settle = async |cx: &mut gpui::AsyncApp| -> Result<()> {
            let start = Instant::now();
            while cx.update(|cx| doc(cx, id).motion.is_some()) {
                ensure!(start.elapsed() < Duration::from_secs(5), "翻页动画未收尾");
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                handle.update(cx, |_, w, cx| draw(w, cx))?;
                ensure!(
                    reader.update(cx, |v, w, cx| {
                        let s = doc(cx, id);
                        let first = s.layout.spread_range(s.current_at(&s.displayed())).start;
                        v.toolbar_page(w.viewport_size().width.into(), cx)
                            .unwrap()
                            .first
                            == first + 1
                    })?,
                    "顶栏与本帧纸面不同步"
                );
            }
            Ok(())
        };
        cx.update(|cx| state(cx).config.show_toolbar_page_counter = true);
        settle(cx).await?;
        reader.update(cx, |v, w, cx| {
            v.act(Cmd::Layout(PageLayoutMode::Double), w, cx);
        })?;
        let wheel = |cx: &mut gpui::AsyncApp| -> Result<()> {
            handle.update(cx, |_, w, cx| -> Result<()> {
                draw(w, cx);
                let position = test_button(Probe::Jump)?;
                hover(w, cx, position);
                w.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position,
                        delta: ScrollDelta::Pixels(point(px(0.), px(-96.))),
                        ..Default::default()
                    }),
                    cx,
                );
                draw(w, cx);
                Ok(())
            })?
        };
        // 独立封面：第 3 页是右页，下一组起点是第 4 页，而不是当前物理页 + 2。
        let label = |cx: &mut gpui::AsyncApp| {
            reader.update(cx, |v, w, cx| {
                v.toolbar_page(w.viewport_size().width.into(), cx)
                    .unwrap()
                    .label()
            })
        };
        handle.update(cx, |_, w, cx| draw(w, cx))?;
        ensure!(label(cx)? == "2–3 / 8", "跳页后实际读数：{}", label(cx)?);
        wheel(cx)?;
        settle(cx).await?;
        ensure!(
            label(cx)? == "4–5 / 8",
            "双页滚轮后实际读数：{}",
            label(cx)?
        );
        // 跨页 RTL 左箭头是下一组，右箭头回到原组，不能误激活页码输入。
        reader.update(cx, |v, w, cx| {
            v.act(Cmd::Order(crate::SpreadOrder::RightToLeft), w, cx)
        })?;
        for (key, text) in [(Probe::Left, "6–7 / 8"), (Probe::Right, "4–5 / 8")] {
            handle.update(cx, |_, w, cx| -> Result<()> {
                draw(w, cx);
                click(w, cx, test_button(key)?);
                draw(w, cx);
                Ok(())
            })??;
            settle(cx).await?;
            ensure!(
                reader.update(cx, |v, _, _| v.modal == Modal::None)? && label(cx)? == text,
                "RTL {}",
                label(cx)?
            );
        }
        reader.update(cx, |v, w, cx| v.act(Cmd::Mode, w, cx))?;
        handle.update(cx, |_, w, cx| draw(w, cx))?;
        let before = cx.update(|cx| doc(cx, id).source.current());
        wheel(cx)?;
        ensure!(
            reader.update(cx, |v, _, cx| doc(cx, id).source.active
                && doc(cx, id).source.current() == before + 1
                && v.chrome.reader.bottom == 55.
                && v.hud_folded(id))?,
            "提取文字应仅前进一个源页且保留固定底栏"
        );
        ensure!(label(cx)? == format!("{} / 8", before + 2));
        // 跳到短末页后列表可能向上补齐；手动滚走时又必须恢复真实首行读数。
        reader.update(cx, |v, w, cx| v.act(Cmd::End, w, cx))?;
        handle.update(cx, |_, w, cx| {
            draw(w, cx);
            draw(w, cx);
        })?;
        ensure!(label(cx)? == "8 / 8", "提取末页 {}", label(cx)?);
        cx.update(|cx| {
            crate::tab_mut(cx, id)
                .manual_scroll()
                .unwrap()
                .list
                .scroll_by(px(-10000.))
        });
        handle.update(cx, |_, w, cx| {
            draw(w, cx);
            draw(w, cx);
        })?;
        // 虚拟列表未测完的条目不能靠一个固定像素数预测；直接和真实首行核对。
        let (top, destination) = cx.update(|cx| {
            let source = &doc(cx, id).source;
            (
                source.flow.list.logical_scroll_top().item_ix,
                source.destination,
            )
        });
        ensure!(
            top < 7 && destination.is_none() && label(cx)? == format!("{} / 8", top + 1),
            "末页滚离：首行 {top}，目标 {destination:?}，读数 {}",
            label(cx)?
        );
        reader.update(cx, |v, w, cx| v.act(Cmd::Mode, w, cx))?;
        handle.update(cx, |_, w, cx| {
            draw(w, cx);
            let at = point(area.center().x, area.bottom() - px(26.));
            hover(w, cx, at);
            draw(w, cx);
            click(w, cx, at);
            hover(w, cx, area.center());
            draw(w, cx);
        })?;
        ensure!(
            reader.update(cx, |v, _, cx| !v.hud_folded(id)
                && v.hud_interactive(id, cx))?,
            "展开后未恢复锁定"
        );
        Ok(())
    })
}

#[test]
fn searchable_cjk_and_image_only_pdf() -> Result<()> {
    let d = tempfile::tempdir()?;
    let dir = d.path();
    let engine = PdfEngine::new()?;
    let path = output(
        flow(MD, RichViewKind::Markdown),
        &options(Pdf),
        dir,
        "editable",
    )?;
    let doc = engine.open(path.clone()).recv_blocking()??;
    assert_eq!(doc.pages.len(), 2);
    let text = engine.page_text(doc.id, 0).recv_blocking()??.text();
    assert!(
        text.contains("中文检索") && text.contains("Hello world"),
        "{text}"
    );
    for query in ["中文检索", "Hello", "独立内容"] {
        assert_eq!(
            engine.search(doc.id, query.into()).recv_blocking()??.len(),
            1,
            "{query}"
        );
    }
    let input = || {
        Document::Fixed(Pinned {
            engine: engine.clone(),
            id: doc.id,
            draft: None,
            layer: None,
            marks: vec![],
            deck: None,
        })
    };
    let o = Options {
        range: "2".into(),
        ..options(Pdf)
    };
    let p = output(input(), &o, dir, "split")?;
    let split = engine.open(p).recv_blocking()??;
    assert_eq!(split.pages.len(), 1);
    assert_eq!(
        engine
            .search(split.id, "独立内容".into())
            .recv_blocking()??
            .len(),
        1
    );
    engine.close(split.id).recv_blocking()??;
    for jpeg in [false, true] {
        let scan = Options {
            paper: 0,
            dpi: if jpeg { 150 } else { 600 },
            jpeg,
            gray: true,
            range: if jpeg { "".into() } else { "1".into() },
            ..options(Scan)
        };
        let path = output(input(), &scan, dir, if jpeg { "lossy" } else { "flate" })?;
        let bytes = fs::read(&path)?;
        let filter = if jpeg { "/DCTDecode" } else { "/FlateDecode" };
        assert!(bytes.windows(filter.len()).any(|w| w == filter.as_bytes()));
        let flat = engine.open(path).recv_blocking()??;
        assert_eq!(flat.pages.len(), if jpeg { 2 } else { 1 });
        assert!(
            engine
                .page_text(flat.id, 0)
                .recv_blocking()??
                .text()
                .is_empty()
        );
        assert_eq!(flat.pages[0], doc.pages[0]);
        engine.close(flat.id).recv_blocking()??;
    }
    engine.close(doc.id).recv_blocking()??;
    Ok(())
}
fn xml(path: &Path, required: &[&str]) -> Result<()> {
    let mut zip = zip::ZipArchive::new(File::open(path)?)?;
    for name in required {
        assert!(zip.index_for_name(name).is_some(), "{name}")
    }
    for i in 0..zip.len() {
        let mut file = zip.by_index(i)?;
        if file.name()?.ends_with(".png") {
            continue;
        }
        let mut s = String::new();
        file.read_to_string(&mut s)?;
        roxmltree::Document::parse(&s)?;
    }
    Ok(())
}
#[test]
fn office_reopens_text_and_media() -> Result<()> {
    let d = tempfile::tempdir()?;
    let dir = d.path();
    let _engine = PdfEngine::new()?;
    for fixed in [true, false] {
        let name = if fixed { "pages" } else { "editable" };
        let o = Options {
            fixed,
            dpi: 72,
            ..options(Word)
        };
        let p = output(flow(MD, RichViewKind::Markdown), &o, dir, name)?;
        xml(
            &p,
            &[
                "[Content_Types].xml",
                "_rels/.rels",
                "word/document.xml",
                "word/styles.xml",
                "word/_rels/document.xml.rels",
                if fixed {
                    "word/media/image3.png"
                } else {
                    "word/numbering.xml"
                },
            ],
        )?;
        let (_, text) = OfficeFile::load(&p)?;
        if !fixed {
            assert!(text.contains("中文检索") && text.contains("苹果"), "{text}");
        }
        let p = output(
            flow(MD, RichViewKind::Markdown),
            &Options {
                target: Slides,
                ..o
            },
            dir,
            name,
        )?;
        xml(
            &p,
            &[
                "ppt/presentation.xml",
                "ppt/slides/slide1.xml",
                "ppt/slides/_rels/slide2.xml.rels",
                "ppt/theme/theme1.xml",
                "ppt/slideMasters/slideMaster1.xml",
                "ppt/slideLayouts/slideLayout1.xml",
            ],
        )?;
        let (deck, _) = asakoview_office::presentation::paginate(&p)?;
        assert_eq!(deck.slides.len(), 2);
    }
    let o = options(Slides);
    let progress = Progress::default();
    let j = Job {
        dest: dir,
        o: &o,
        progress: &progress,
        dir,
        file: dir.join("notes.pptx"),
        assets: dir.join("a"),
        folder: dir.join("g"),
    };
    office::slides(
        &j,
        &[Section {
            index: 1,
            blocks: vec![Block::Text(1, "中文 & <Title>".into())],
            notes: "Speaker & 备注".into(),
        }],
    )?;
    xml(
        &j.file,
        &[
            "ppt/notesSlides/notesSlide1.xml",
            "ppt/notesMasters/notesMaster1.xml",
            "ppt/theme/theme2.xml",
        ],
    )?;
    let (deck, _) = asakoview_office::presentation::paginate(&j.file)?;
    assert_eq!(deck.slides[0].notes, "Speaker & 备注");
    let (word, text) = OfficeFile::load(&dir.join("editable.docx"))?;
    let items = word.export_word(&text.replace("苹果", "樱桃"), true)?;
    assert!(
        items
            .iter()
            .any(|b| matches!(b,asakoview_office::WordBlock::Table(rows) if rows[1][1]=="樱桃"))
    );
    let (word, text) = OfficeFile::load(&dir.join("pages.docx"))?;
    assert!(
        word.export_word(&text, true)?
            .iter()
            .any(|b| matches!(b, asakoview_office::WordBlock::Picture(_)))
    );
    if let Some(path) = std::env::var_os("ASAKO_EXPORT_SAMPLES") {
        // 可选互操作样本只写入全新目录；不启动或依赖 Office。
        fs::create_dir(&path)?;
        output(
            flow("ID,Value\n001,12", RichViewKind::Delimited(b',')),
            &options(Excel),
            dir,
            "data",
        )?;
        for name in [
            "editable.docx",
            "pages.docx",
            "editable.pptx",
            "pages.pptx",
            "notes.pptx",
            "data.xlsx",
        ] {
            fs::copy(dir.join(name), Path::new(&path).join(name))?;
        }
    }
    Ok(())
}
#[test]
fn delimited_and_xlsx_roundtrip() -> Result<()> {
    let d = tempfile::tempdir()?;
    let dir = d.path();
    let input = || {
        flow(
            "ID,Name,Count\n001,\"a,b\"\"c\nline\",43\n002,=SUM(A1),12",
            RichViewKind::Delimited(b','),
        )
    };
    let o = Options {
        encoding: TextEncoding::Utf8Bom,
        sep: ';',
        quotes: true,
        crlf: true,
        ..options(Csv)
    };
    let p = output(input(), &o, dir, "fields")?;
    let bytes = fs::read(&p)?;
    assert!(bytes.starts_with(b"\xef\xbb\xbf\"ID\";\"Name\";\"Count\"\r\n"));
    let s = asakoview_text::decode(&bytes)?.text;
    let t = asakoview_text::delimited::Table::parse(&s, b';');
    assert_eq!(t.rows.len(), 3);
    assert_eq!(
        asakoview_text::delimited::Table::value(&s[t.cell(&s, 1, 1)]),
        "a,b\"c\nline"
    );
    let p = output(input(), &options(Excel), dir, "data")?;
    xml(
        &p,
        &[
            "xl/workbook.xml",
            "xl/_rels/workbook.xml.rels",
            "xl/worksheets/sheet1.xml",
        ],
    )?;
    let (book, text) = OfficeFile::load(&p)?;
    let cells = book.export_cells(&book.sheets()[0], &text)?;
    assert_eq!(cells[&(2, 1)], "001");
    assert_eq!(cells[&(2, 2)], "a,b\"c\nline");
    let mut sheet = String::new();
    zip::ZipArchive::new(File::open(p)?)?
        .by_name("xl/worksheets/sheet1.xml")?
        .read_to_string(&mut sheet)?;
    for literal in ["<pane", "<autoFilter", "<cols>", "<v>43</v>", "=SUM(A1)"] {
        assert!(sheet.contains(literal))
    }
    assert!(!sheet.contains("<f>"));
    let p = output(
        input(),
        &Options {
            shape: Shape::Records,
            ..options(Json)
        },
        dir,
        "records",
    )?;
    let value: Value = serde_json::from_reader(File::open(p)?)?;
    assert_eq!(value[0]["ID"], "001");
    let p = output(
        input(),
        &Options {
            shape: Shape::Matrix,
            jsonl: true,
            ..options(Json)
        },
        dir,
        "rows",
    )?;
    let lines = fs::read_to_string(p)?;
    for l in lines.lines() {
        assert!(serde_json::from_str::<Value>(l)?.is_array());
    }
    assert_eq!(lines.lines().count(), 3);
    Ok(())
}
#[test]
fn workbook_selection_and_group_publish() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let md = "|ID|Value|\n|---|---|\n|001|First|\n\n|ID|Value|\n|---|---|\n|002|Second|";
    let path = output(
        flow(md, RichViewKind::Markdown),
        &options(Excel),
        dir,
        "multi",
    )?;
    let (office, text) = OfficeFile::load(&path)?;
    assert_eq!(office.sheets().len(), 2);
    let office = Arc::new(office);
    let doc = || {
        let Document::Flow(mut f) = flow(&text.replace("Second", "Edited"), RichViewKind::Office)
        else {
            unreachable!()
        };
        f.row = office.sheets()[1].start;
        f.office = Some(office.clone());
        Document::Flow(f)
    };
    let one = output(doc(), &options(Csv), dir, "active")?;
    assert_eq!(fs::read_to_string(one)?, "ID,Value\n002,Edited\n");
    let opts = Options {
        all: true,
        headers: false,
        sep: '\t',
        ..options(Csv)
    };
    let group = output(doc(), &opts, dir, "sheets")?;
    assert_eq!(
        fs::read_to_string(group.join("001-Sheet1.tsv"))?,
        "001\tFirst\n"
    );
    assert_eq!(
        fs::read_to_string(group.join("002-Sheet2.tsv"))?,
        "002\tEdited\n"
    );
    assert!(output(doc(), &opts, dir, "sheets").is_err());
    assert_eq!(fs::read_dir(group)?.count(), 2);
    assert_eq!(fs::read_dir(dir)?.count(), 3);
    Ok(())
}
#[test]
fn native_json_xml_and_text_encodings() -> Result<()> {
    let d = tempfile::tempdir()?;
    let dir = d.path();
    let json = r#"[{"a":1234567890123456789012345,"a":true},{"b":[1]}]"#;
    let p = output(
        flow(json, RichViewKind::JsonTree),
        &Options {
            jsonl: true,
            shape: Shape::Native,
            ..options(Json)
        },
        dir,
        "native",
    )?;
    let s = fs::read_to_string(p)?;
    assert_eq!(s.lines().count(), 2);
    assert!(s.contains("1234567890123456789012345"));
    assert_eq!(s.matches("\"a\"").count(), 2);
    let p = output(
        flow(MD, RichViewKind::Markdown),
        &Options {
            split: 2,
            chapters: "2".into(),
            ..options(Txt)
        },
        dir,
        "part",
    )?;
    let t = fs::read_to_string(p)?;
    assert!(t.starts_with("—— 2 ——") && t.contains("独立内容") && !t.contains("第一章"));
    let p = output(
        flow("<r x=\"1\"><e/>abc<e/></r>", RichViewKind::XmlTree),
        &Options {
            shape: Shape::Native,
            ..options(Json)
        },
        dir,
        "nodes",
    )?;
    let nodes: Value = serde_json::from_reader(File::open(p)?)?;
    assert_eq!(
        nodes
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["name"] == "e")
            .count(),
        2
    );
    for (i, encoding) in TextEncoding::ALL.into_iter().enumerate() {
        let t = if encoding == TextEncoding::Windows1252 {
            "Café\nhello"
        } else {
            "中文\nHello"
        };
        let p = output(
            flow(t, RichViewKind::Text),
            &Options {
                encoding,
                crlf: true,
                ..options(Txt)
            },
            dir,
            &i.to_string(),
        )?;
        assert_eq!(
            asakoview_text::encoding::decode_with(&fs::read(p)?, encoding)?.text,
            t
        );
    }
    Ok(())
}
fn photo(path: &Path) -> Document {
    Document::Photo(Photo::File(path.into(), None))
}
#[test]
fn all_codecs_frames_folders_stitch_and_markdown() -> Result<()> {
    let d = tempfile::tempdir()?;
    let dir = d.path();
    let src = dir.join("source.png");
    RgbaImage::from_pixel(32, 24, Rgba([12, 134, 240, 128])).save(&src)?;
    for codec in Codec::ALL {
        let o = Options {
            codec,
            ..options(Image)
        };
        let p = output(photo(&src), &o, dir, "out")?;
        if codec == Codec::Ico {
            assert_eq!(fs::read(&p)?[4], 7);
        }
        let decoded = image::open(p)?;
        assert_eq!(decoded.width(), if codec == Codec::Ico { 256 } else { 32 });
    }
    let webp = |quality| {
        output(
            photo(&src),
            &Options {
                codec: Codec::Webp,
                quality,
                lossless: false,
                scale: 200,
                matte: 2,
                ..options(Image)
            },
            dir,
            &format!("lossy{quality}"),
        )
    };
    let high = webp(100)?;
    assert_eq!(image::image_dimensions(&high)?, (64, 48));
    assert_ne!(fs::read(high)?, fs::read(webp(1)?)?);
    let p = output(photo(&src), &options(Markdown), dir, "my image")?;
    assert!(fs::read_to_string(p)?.contains("!["));
    assert_eq!(
        image::open(dir.join("my image.assets/image-0001.png"))?
            .into_rgba8()
            .get_pixel(0, 0)[3],
        128
    );
    let md = "![abc](source.png)\n\n~~~\n![alt](missing.png)\n~~~";
    let Document::Flow(mut f) = flow(md, RichViewKind::Markdown) else {
        unreachable!()
    };
    f.root = dir.into();
    let p = output(Document::Flow(f), &options(Markdown), dir, "clean")?;
    let result = fs::read_to_string(p)?;
    assert!(
        result.contains("image-0001.png") && result.contains("missing.png"),
        "{result}"
    );
    let gif = dir.join("frames.gif");
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(File::create_new(&gif)?);
        for value in [64, 128] {
            encoder.encode_frame(image::Frame::new(RgbaImage::from_pixel(
                12,
                8,
                Rgba([value, 0, 0, 255]),
            )))?;
        }
    }
    for (layout, dim) in [(Layout::Vertical, (12, 19)), (Layout::Horizontal, (27, 8))] {
        let p = output(
            photo(&gif),
            &Options {
                layout,
                gap: 3,
                ..options(Image)
            },
            dir,
            &format!("{layout:?}"),
        )?;
        assert_eq!(image::image_dimensions(p)?, dim);
    }
    let p = output(photo(&gif), &options(Image), dir, "multiple")?;
    assert!(p.is_dir() && p.join("000002.png").is_file());
    let p = output(
        photo(&gif),
        &Options {
            layout: Layout::Animation,
            codec: Codec::Gif,
            delay: 210,
            ..options(Image)
        },
        dir,
        "animated",
    )?;
    let frames = image::codecs::gif::GifDecoder::new(BufReader::new(File::open(p)?))?
        .into_frames()
        .collect_frames()?;
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].delay().numer_denom_ms(), (210, 1));
    Ok(())
}
#[test]
fn routes_copy_and_snapshot_isolation() -> Result<()> {
    use DocumentKind as D;
    use ui::{SaveRoute::*, Source};
    for (kind, route) in [
        (D::Image, Copy),
        (D::Pdf, Copy),
        (D::Word, Rebind),
        (D::Workbook, Rebind),
        (D::Markdown, Rebind),
        (D::Code, Rebind),
        (D::PlainText, Rebind),
        (D::Epub, Edition),
        (D::Presentation, Edition),
        (D::Comic, Edition),
    ] {
        let s = Source {
            kind: Some(kind),
            ..Default::default()
        };
        assert_eq!(s.route(), route);
        for cmd in [crate::Cmd::SaveAs, crate::Cmd::ExportDocument] {
            assert!(cmd.supported(kind.capabilities()));
        }
    }
    let pdf = Source {
        kind: Some(D::Pdf),
        ..Default::default()
    };
    assert_eq!(
        Source {
            dirty: true,
            marked: false,
            ..pdf
        }
        .route(),
        Annotated
    );
    assert_eq!(Source { edit: true, ..pdf }.route(), Draft);
    assert_eq!(
        Source {
            kind: Some(D::Image),
            edit: true,
            ..Default::default()
        }
        .route(),
        Compose
    );
    assert_eq!(
        Source {
            kind: Some(D::Epub),
            rich: Some(RichViewKind::Markdown),
            ..Default::default()
        }
        .route(),
        Copy
    );
    assert_eq!(
        Source {
            fragment: true,
            ..Default::default()
        }
        .route(),
        Fragment
    );
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut b = asakoview_text::TextBuffer::new("old");
    b.replace(0..3, "unsaved");
    let checkpoint = (b.revision(), b.saved_revision(), b.is_dirty());
    let dest = output(
        flow(b.text(), RichViewKind::Text),
        &options(Txt),
        root,
        "source",
    )?;
    assert_eq!(checkpoint, (b.revision(), b.saved_revision(), b.is_dirty()));
    assert!(b.history_change(false).is_some());
    let copy = || Document::Original(dest.clone(), None);
    let target = root.join("copy.txt");
    run(copy(), &options(Original), &target, &Progress::default())?;
    assert_eq!(fs::read(&dest)?, fs::read(&target)?);
    assert!(run(copy(), &options(Original), &dest, &Progress::default()).is_err());
    let progress = Progress::default();
    progress.stop.store(true, Ordering::Release);
    assert!(run(copy(), &options(Original), &root.join("cancel"), &progress).is_err());
    assert!(
        run(
            flow("汉", RichViewKind::Text),
            &Options {
                encoding: TextEncoding::Windows1252,
                ..options(Txt)
            },
            &root.join("bad.txt"),
            &Progress::default()
        )
        .is_err()
    );
    assert_eq!(fs::read_dir(root)?.count(), 2);
    Ok(())
}

/// 单独运行，避免并行单测在同一进程启动多个 GPUI 消息泵。
#[cfg(windows)]
#[test]
#[ignore = "独立运行 GPUI 窗口；ASAKO_EXPORT_REVIEW=1 可显示隔离样本"]
fn export_panel_native() -> Result<()> {
    use crate::{
        Cmd, Modal, tab,
        test_input::{click, draw, shortcut},
    };
    use gpui::{EntityInputHandler, Keystroke, point, px};
    crate::window::native_tests::run(async |reader, cx| {
        let show = std::env::var_os("ASAKO_EXPORT_REVIEW").is_some();
        let (id, root, handle) = reader.update(cx, |v, w, cx| {
            v.act(Cmd::NewDraft("md"), w, cx);
            let id = v.nav.reading().unwrap();
            tab(cx, id)
                .text()
                .unwrap()
                .file
                .borrow_mut()
                .buf
                .replace(0..0, MD);
            let commands = v.commands(cx);
            assert!(commands.iter().any(|c| c.0 == Cmd::SaveAs));
            assert!(commands.iter().any(|c| c.0 == Cmd::ExportDocument));
            if show {
                crate::tray::reveal(w);
                w.activate_window();
            }
            (id, cx.entity(), w.window_handle())
        })?;
        handle.update(cx, |_, w, cx| -> Result<()> {
            draw(w, cx);
            click(w, cx, point(px(23.), px(17.)));
            draw(w, cx);
            ensure!(root.read(cx).modal == Modal::FileMenu);
            // 打开、工作区、收藏、文件夹、新窗口、新建两项，分隔线后保存、另存、导出。
            click(w, cx, point(px(95.), px(36. + 7. + 9. + 9.5 * 29.)));
            draw(w, cx);
            ensure!(root.read(cx).modal == Modal::Export, "文件菜单未命中导出");
            shortcut(w, cx, "ctrl-w");
            ensure!(root.read(cx).nav.reading() == Some(id));
            w.dispatch_keystroke(Keystroke::parse("1")?, cx);
            ensure!(root.read(cx).field.value == "1", "未收到范围输入");
            root.update(cx, |v, cx| {
                v.replace_and_mark_text_in_range(None, "zhong", Some(5..5), w, cx)
            });
            shortcut(w, cx, "escape");
            ensure!(root.read(cx).field.is_composing() && root.read(cx).modal == Modal::Export);
            root.update(cx, |v, cx| v.replace_text_in_range(None, "", w, cx));
            shortcut(w, cx, "escape");
            ensure!(root.read(cx).modal == Modal::None);
            let f = tab(cx, id).text().unwrap().file.borrow();
            ensure!(f.buf.is_dirty() && f.buf.text() == MD && f.path.is_none());
            drop(f);
            root.update(cx, |v, cx| v.act(Cmd::ExportDocument, w, cx));
            draw(w, cx);
            w.set_window_title("AsakoExportReview");
            Ok(())
        })??;
        if show {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(55))
                .await;
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let dest = dir.path().join("draft.pdf");
        handle.update(cx, |_, w, cx| {
            root.update(cx, |v, cx| -> Result<()> {
                let (doc, _) = ui::Source::read(id, cx).capture(id, Pdf, cx)?;
                v.close_export(w, cx);
                v.start_output(doc, options(Pdf), dest.clone(), cx);
                Ok(())
            })
        })??;
        // 跨过真实的后台线程、进度通道与 GPUI 回调，确保结束态可达。
        for _ in 0..300 {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(50))
                .await;
            if handle.update(cx, |_, w, cx| {
                draw(w, cx);
                root.read(cx).output.completed()
            })?? {
                break;
            }
        }
        handle.update(cx, |_, _, cx| -> Result<()> {
            ensure!(root.read(cx).output.completed()?);
            ensure!(dest.is_file());
            let f = tab(cx, id).text().unwrap().file.borrow();
            ensure!(f.buf.is_dirty() && f.buf.text() == MD && f.path.is_none());
            Ok(())
        })??;
        Ok(())
    })
}

#[test]
fn pinned_edition_respects_deleted_layer_and_draft_order() -> Result<()> {
    use annotation::{Annotation, Color, Mark};
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let engine = PdfEngine::new()?;
    let pdf = output(
        flow(MD, RichViewKind::Markdown),
        &options(Pdf),
        dir,
        "layout",
    )?;
    let doc = engine.open(pdf).recv_blocking()??;
    let mut layer = NativeLayer::default();
    layer.pages.insert(0);
    let mark = LocalMark {
        annotation: Annotation {
            id: 1,
            page: 0,
            color: Color::Amber,
            mark: Mark::Note {
                position: (50., 40.),
                text: "笔记".into(),
            },
        },
        excerpt: String::new(),
    };
    let draft = Pinned {
        engine: engine.clone(),
        id: doc.id,
        draft: None,
        marks: vec![mark],
        layer: Some(layer.clone()),
        deck: None,
    };
    let marked = output(Document::Fixed(draft), &options(Pdf), dir, "marked")?;
    let saved = engine.open(marked.clone()).recv_blocking()??;
    assert!(engine.has_reader_marks(saved.id).recv_blocking()??);
    let mut current = EditSnapshot::new(&saved, storage::version(&marked)?.unwrap());
    current.original_layer = layer;
    current.pages.reverse();
    let frozen = Arc::new(current);
    let input = Pinned {
        engine: engine.clone(),
        id: saved.id,
        draft: Some(frozen.clone()),
        marks: vec![],
        layer: None,
        deck: None,
    };
    let clean = output(Document::Fixed(input), &options(Pdf), dir, "reordered")?;
    let doc2 = engine.open(clean).recv_blocking()??;
    assert!(!engine.has_reader_marks(doc2.id).recv_blocking()??);
    assert_eq!(
        engine
            .search(doc2.id, "中文检索".into())
            .recv_blocking()??[0]
            .page,
        1
    );
    assert!(engine.has_reader_marks(saved.id).recv_blocking()??);
    assert_eq!(frozen.document, saved.id);
    for id in [saved.id, doc.id, doc2.id] {
        engine.close(id).recv_blocking()??;
    }
    Ok(())
}

#[test]
fn cancel_after_staging_removes_whole_group() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let (tx, rx) = async_channel::bounded(1);
    let progress = Progress {
        tx: Some(tx),
        ..Default::default()
    };
    let stop = progress.stop.clone();
    let dest = root.join("cancelled.png");
    let task = std::thread::spawn(move || {
        run(
            flow(MD, RichViewKind::Markdown),
            &Options {
                dpi: 600,
                ..options(Image)
            },
            &dest,
            &progress,
        )
    });
    // 第一个进度发生在创建同卷临时目录之后，不依赖 sleep 推测时序。
    rx.recv_blocking()?;
    assert!(fs::read_dir(root)?.next().is_some());
    stop.store(true, Ordering::Release);
    assert!(task.join().unwrap().is_err());
    assert_eq!(fs::read_dir(root)?.count(), 0);
    Ok(())
}

// 屏幕与输出使用同一个引擎、同一个文档句柄。先消费有色页面，再走生产导出和
// 独立打印副本；比较回读像素，不比较 PDF 时间戳或压缩流。
#[test]
fn paper_screen_never_enters_export_or_print() -> Result<()> {
    use crate::{AppConfig, PaperChoice, PaperId, PaperKey};
    use asakoview_core::{config::PictureGround, tile::*, viewport::Rotation};
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let engine = PdfEngine::new()?;
    let png = dir.join("透明.png");
    RgbaImage::from_fn(40, 24, |x, y| {
        if x < 20 {
            Rgba([255, 255, 255, 255])
        } else {
            Rgba([15, 44, 198, y as u8 * 10])
        }
    })
    .save(&png)?;
    let pdf = output(
        flow("# 阅读测试\n\n春天来了。 Paper.", RichViewKind::Markdown),
        &options(Pdf),
        dir,
        "source",
    )?;
    let src = engine.open(pdf).recv_blocking()??;
    let fixed = || {
        Document::Fixed(Pinned {
            engine: engine.clone(),
            id: src.id,
            draft: None,
            layer: None,
            marks: vec![],
            deck: None,
        })
    };
    let scan = output(
        fixed(),
        &Options {
            dpi: 96,
            ..options(Scan)
        },
        dir,
        "scan",
    )?;
    let scanned = engine.open(scan).recv_blocking()??;
    ensure!(
        engine
            .page_text(scanned.id, 0)
            .recv_blocking()??
            .text()
            .is_empty()
    );
    let mut original = None;
    let mut c = AppConfig::default();
    for (i, choice) in [
        PaperChoice::Original,
        PaperChoice::Preset(PaperId::Green),
        PaperChoice::Preset(PaperId::Dark),
    ]
    .into_iter()
    .enumerate()
    {
        c.set_leaf(None, "paper_preset", choice)?;
        if let PaperChoice::Preset(id) = choice {
            c.set_leaf(None, "pictures.ground", PictureGround::Paper(id))?;
        }
        let key = PaperKey::resolve(&c, &c);
        for document in [src.id, scanned.id] {
            let request = RasterKey {
                document,
                page: 0,
                rotation: Rotation::R0,
                layer: Layer::Base { long_edge: 720 },
            };
            let r = engine
                .render(
                    request,
                    Priority::VisibleBase,
                    ViewportClock::default().current(),
                )
                .recv_blocking()??;
            let view = crate::app_state::convert(r, key)?;
            let expected = match choice {
                PaperChoice::Original => [255; 4],
                PaperChoice::Preset(PaperId::Green) => [199, 227, 210, 255],
                _ => [36, 29, 26, 255],
            };
            ensure!(view.as_bytes(0).unwrap()[..4] == expected);
        }
        let (copy, _) = engine.print_copy(src.id).recv_blocking()??.unwrap();
        let print = engine.print_page(copy, 0, (640, 800)).recv_blocking()??;
        engine.close(copy).recv_blocking()??;
        let export = output(fixed(), &options(Pdf), dir, &format!("doc{i}"))?;
        let saved = engine.open(export).recv_blocking()??;
        let saved_print = engine
            .print_page(saved.id, 0, (640, 800))
            .recv_blocking()??;
        engine.close(saved.id).recv_blocking()??;
        let image = output(
            photo(&png),
            &Options {
                codec: Codec::Png,
                ..options(Image)
            },
            dir,
            &format!("img{i}"),
        )?;
        let output = (
            print.bgra,
            saved_print.bgra,
            image::open(image)?.into_rgba8(),
        );
        if let Some(expected) = &original {
            ensure!(&output == expected, "{choice:?} 改变了输出像素");
        } else {
            original = Some(output);
        }
    }
    for id in [src.id, scanned.id] {
        engine.close(id).recv_blocking()??;
    }
    Ok(())
}

/// 生产入口创建并重新打开 PPTX、CBZ 和 PDF，验证同一翻页外观不等于共用底栏锁。
#[cfg(windows)]
#[test]
#[ignore = "Windows GPUI + PDFium：PPT 双模式、分页书、跨窗口持久化"]
fn toolbar_paged_roundtrip() -> Result<()> {
    use crate::{
        Cmd, Modal, PageLayoutMode, app,
        book_position::{Probe, test_button},
        doc, open_window, state, tab,
        test_input::{click, draw},
    };
    use std::{
        io::Write as _,
        time::{Duration, Instant},
    };
    crate::window::native_tests::run(async |first, cx| {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let settings = dir.join("settings.toml");
        let slides = output(
            flow(MD, RichViewKind::Markdown),
            &options(Slides),
            dir,
            "讲稿",
        )?;
        let pdf = output(flow(MD, RichViewKind::Markdown), &options(Pdf), dir, "书页")?;
        let cbz = dir.join("画册.cbz");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&cbz)?);
        for page in 1..=4 {
            let mut jpg = std::io::Cursor::new(vec![]);
            image::RgbImage::from_pixel(300, 400, image::Rgb([50, 120, 140 + page]))
                .write_to(&mut jpg, image::ImageFormat::Jpeg)?;
            zip.start_file(
                format!("{page}.jpg"),
                zip::write::SimpleFileOptions::default(),
            )?;
            zip.write_all(jpg.get_ref())?;
        }
        zip.finish()?;
        cx.update(|cx| {
            state(cx).data_dir = Some(dir.to_path_buf());
            state(cx).config.restore_reading_position = false;
        });
        let mut reader = first;
        for restart in [false, true] {
            if restart {
                cx.update(|cx| -> Result<()> {
                    app(cx).config.save(&settings)?;
                    state(cx).config = crate::AppConfig::load(&settings)?;
                    Ok(())
                })?;
                reader = cx.update(|cx| open_window(None, None, false, cx)).await?;
            }
            for path in [&slides, &cbz, &pdf] {
                let handle = reader.update(cx, |v, w, cx| {
                    crate::tray::reveal(w);
                    v.load_tabs(vec![path.clone()], None, w, cx);
                    w.window_handle()
                })?;
                let start = Instant::now();
                while reader.update(cx, |v, _, _| v.loading > 0)? {
                    ensure!(
                        start.elapsed() < Duration::from_secs(18),
                        "打开 {path:?} 超时"
                    );
                    cx.background_executor()
                        .timer(Duration::from_millis(20))
                        .await;
                }
                let id = reader.update(cx, |v, _, cx| -> Result<_> {
                    let id = v
                        .nav
                        .reading()
                        .with_context(|| format!("{path:?} {:?}", v.message))?;
                    ensure!(
                        tab(cx, id).path().as_ref() == Some(path),
                        "打开 {path:?} {:?}",
                        v.message
                    );
                    Ok(id)
                })??;
                let paint = |cx: &mut gpui::AsyncApp| {
                    handle.update(cx, |_, w, cx| {
                        draw(w, cx);
                        draw(w, cx);
                    })
                };
                let tap = |cx: &mut gpui::AsyncApp, key| -> Result<()> {
                    let at = test_button(key)?;
                    handle.update(cx, |_, w, cx| {
                        click(w, cx, at);
                        draw(w, cx);
                    })?;
                    Ok(())
                };
                paint(cx)?;
                ensure!(reader.update(cx, |v, w, cx| {
                    v.toolbar_page(w.viewport_size().width.into(), cx).is_some()
                })?);
                if path == &slides {
                    ensure!(reader.update(cx, |v, _, cx| {
                        tab(cx, id).reader_pin(v.preferences(cx)).is_none()
                            && !v.hud_folded(id)
                            && (v.deck_bottom(id, cx) > 80.) == restart
                    })?);
                    tap(cx, Probe::Speaker)?;
                    ensure!(
                        reader.update(cx, |v, _, cx| v.preferences(cx).presentation_notes_open
                            != restart)?
                    );
                    tap(cx, Probe::Right)?;
                    ensure!(reader.update(cx, |v, _, cx| doc(cx, id).current() == 1
                        && v.modal == Modal::None)?);
                    reader.update(cx, |v, w, cx| v.act(Cmd::Mode, w, cx))?;
                    paint(cx)?;
                    let before = cx.update(|cx| doc(cx, id).source.current());
                    tap(
                        cx,
                        if before == 0 {
                            Probe::Right
                        } else {
                            Probe::Left
                        },
                    )?;
                    paint(cx)?;
                    ensure!(
                        reader.update(cx, |v, _, cx| doc(cx, id).source.active
                            && doc(cx, id).source.current() != before
                            && v.modal == Modal::None
                            && v.preferences(cx).presentation_notes_open != restart)?,
                        "PPT 源页未单步翻页：{before} → {:?}",
                        reader.update(cx, |v, _, cx| {
                            let s = &doc(cx, id).source;
                            (
                                v.modal,
                                s.active,
                                s.current(),
                                s.destination,
                                s.flow.list.logical_scroll_top().item_ix,
                            )
                        })?
                    );
                    // 再向反方向走回原页，即使两页全在视口内也不能卡在第 1 页。
                    tap(
                        cx,
                        if before == 0 {
                            Probe::Left
                        } else {
                            Probe::Right
                        },
                    )?;
                    paint(cx)?;
                    ensure!(cx.update(|cx| doc(cx, id).source.current() == before));
                } else {
                    let is_book = path == &cbz;
                    ensure!(reader.update(cx, |v, _, cx| {
                        v.hud_folded(id) == restart
                            && tab(cx, id)
                                .reader_pin(v.preferences(cx))
                                .is_some_and(|(k, _)| {
                                    k == if is_book {
                                        "ebook_hud_pinned"
                                    } else {
                                        "pdf_hud_pinned"
                                    }
                                })
                    })?);
                    if !restart {
                        reader.update(cx, |v, w, cx| v.act(Cmd::DismissHud, w, cx))?;
                        ensure!(reader.update(cx, |v, _, cx| v.hud_folded(id)
                            && v.preferences(cx).ebook_hud_folded
                            && v.preferences(cx).pdf_hud_folded != is_book)?);
                    }
                    if is_book {
                        reader.update(cx, |v, w, cx| {
                            v.act(Cmd::Layout(PageLayoutMode::Double), w, cx)
                        })?;
                        paint(cx)?;
                        tap(cx, Probe::Right)?;
                        ensure!(reader.update(cx, |v, _, cx| doc(cx, id).current() == 1
                            && v.modal == Modal::None)?);
                    }
                }
            }
        }
        Ok(())
    })
}
