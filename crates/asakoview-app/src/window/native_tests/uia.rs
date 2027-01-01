//! 真正的 Windows UIA 客户端，不读取 GPUI 调试树，不安装第二个提供者。
//! 每次查询都在独立 MTA 完成；UI 线程只 await，不在窗口消息泵上同步调用 COM。
use super::*;
use windows::Win32::{
    Foundation::{HWND as Handle, POINT},
    System::{
        Com::*,
        Ole::{SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound},
    },
    UI::Accessibility::*,
};

const SAMPLE: &str = "中英Asako";
const SENTINEL: u64 = 0x3141_5926;

fn epub(path: &Path) -> Result<()> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path)?);
    for (name, data) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#,
        ),
        (
            "book.opf",
            r#"<package version="3.0"><metadata><title>UIA</title></metadata><manifest><item id="p" href="p.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="p"/></spine></package>"#,
        ),
        (
            "p.xhtml",
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>前文 中英Asako 末尾</p></body></html>"#,
        ),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())?;
        zip.write_all(data.as_bytes())?;
    }
    zip.finish()?;
    Ok(())
}

// 最小可重复 PDF：ToUnicode 将两个字形映射到中英，真正经过 PDFium 取字和字框。
fn pdf() -> String {
    let stream = |s: &str| format!("<< /Length {} >>\nstream\n{s}endstream", s.len());
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 450 600] >>".into(),
        "<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F 4 0 R >> >> >>"
            .into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 6 0 R >>".into(),
        stream("BT /F 24 Tf 70 435 Td (abc XYAsako end) Tj ET\n"),
        stream(
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def /CMapName /ABC def /CMapType 2 def\n1 begincodespacerange <00> <FF> endcodespacerange\n1 beginbfrange <20> <7E> <0020> endbfrange\n2 beginbfchar <58> <4E2D> <59> <82F1> endbfchar\nendcmap CMapName currentdict /CMap defineresource pop end end\n",
        ),
    ];
    let mut out = String::from("%PDF-1.7\n");
    let mut xref = String::from("xref\n0 7\n0000000000 65535 f \n");
    for (i, obj) in objects.iter().enumerate() {
        xref.push_str(&format!("{:010} 00000 n \n", out.len()));
        out.push_str(&format!("{} 0 obj\n{obj}\nendobj\n", i + 1));
    }
    format!(
        "{out}{xref}trailer\n<< /Root 1 0 R /Size 7 >>\nstartxref\n{}\n%%EOF\n",
        out.len()
    )
}

struct Rectangles(*mut SAFEARRAY);
impl Drop for Rectangles {
    fn drop(&mut self) {
        unsafe {
            let _ = SafeArrayDestroy(self.0);
        }
    }
}
fn rectangles(range: &IUIAutomationTextRange) -> Result<Vec<f64>> {
    unsafe {
        let raw = range.GetBoundingRectangles()?;
        ensure!(!raw.is_null(), "无选区矩形");
        let array = Rectangles(raw);
        let mut out = vec![];
        for i in SafeArrayGetLBound(array.0, 1)?..=SafeArrayGetUBound(array.0, 1)? {
            let mut x = 0f64;
            SafeArrayGetElement(array.0, &i, (&raw mut x).cast())?;
            out.push(x);
        }
        ensure!(!out.is_empty() && out.len() % 4 == 0, "无有效矩形");
        Ok(out)
    }
}

enum Check {
    Select,
    Focus,
    Search,
    EmptyCaret,
    Scroll,
}
fn inspect(client: &IUIAutomation, hwnd: HWND, expected: &str, check: Check) -> Result<()> {
    unsafe {
        let _root = client.ElementFromHandle(Handle(hwnd))?;
        let start = Instant::now();
        let (element, pattern) = loop {
            let current = client.GetFocusedElement()?;
            let id = current.CurrentAutomationId()?.to_string();
            let ours = current.CurrentProcessId()? as u32 == std::process::id();
            if matches!(check, Check::Search) {
                if ours && !id.starts_with("asako-") {
                    ensure!(
                        current
                            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                            .is_err(),
                        "查找框误报正文"
                    );
                    return Ok(());
                }
            } else if ours && id == expected {
                // PDF 的文档节点在字层到达前已可聚焦，必须等首个真实 TextRun。
                if let Ok(pattern) =
                    current.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                {
                    break (current, pattern);
                }
                ensure!(
                    start.elapsed() < Duration::from_secs(5),
                    "{expected} 已获焦但没有 TextPattern"
                );
            }
            ensure!(
                start.elapsed() < Duration::from_secs(5),
                "焦点不匹配：期望 {expected}，实际 {id:?}，本进程 {ours}"
            );
            std::thread::sleep(Duration::from_millis(30));
        };
        if matches!(check, Check::Focus) {
            return Ok(());
        }
        let document = pattern.DocumentRange()?.GetText(-1)?.to_string();
        if matches!(check, Check::EmptyCaret) {
            ensure!(element.CurrentControlType()? == UIA_EditControlTypeId);
            ensure!(pattern.GetSelection()?.Length()? == 1);
            let range = pattern.GetSelection()?.GetElement(0)?;
            ensure!(range.GetText(-1)?.is_empty() && !rectangles(&range)?.is_empty());
            return Ok(());
        }
        if matches!(check, Check::Scroll) {
            ensure!(document.contains("正文起点") && !document.contains("脱屏末行"));
            ensure!(
                pattern.GetSelection()?.Length()? == 0,
                "只读书签不能伪装插入点"
            );
            let range = pattern.DocumentRange()?;
            range.ScrollIntoView(true)?;
            return Ok(());
        }
        ensure!(
            document.contains(SAMPLE) && !document.contains("**") && !document.contains("https://"),
            "显示文本错误：{document:?}"
        );
        // 应用写入选区和窗口发布这一帧并不同步（尤其是先有字框、后划词的 PDF）。
        // 只在测试客户端等对应树更新，不在应用轮询或强制重绘。
        let selections = loop {
            let ranges = pattern.GetSelection().context("读取选区")?;
            if ranges.Length()? == 1 {
                break ranges;
            }
            ensure!(
                start.elapsed() < Duration::from_secs(5),
                "{expected} 未提交选区，文档 {document:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        let range = selections.GetElement(0)?;
        let text = range.GetText(-1)?.to_string();
        ensure!(text == SAMPLE, "选区不符：{text:?}");
        let rects = rectangles(&range)?;
        let mut area = RECT::default();
        let mut origin = windows_sys::Win32::Foundation::POINT::default();
        ensure!(
            GetClientRect(hwnd, &mut area) != 0
                && windows_sys::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut origin) != 0
        );
        for r in rects.chunks_exact(4) {
            ensure!(
                r[0] >= origin.x as f64
                    && r[1] >= origin.y as f64
                    && r[2] > 0.
                    && r[3] > 0.
                    && r[0] + r[2] <= (origin.x + area.right) as f64 + 1.
                    && r[1] + r[3] <= (origin.y + area.bottom) as f64 + 1.,
                "选区越过客户区：{r:?}"
            );
        }
        let p = POINT {
            x: (rects[0] + 2.) as i32,
            y: (rects[1] + rects[3] / 2.) as i32,
        };
        let walker = client.RawViewWalker()?;
        let mut hit = client.ElementFromPoint(p)?;
        let mut found = false;
        for _ in 0..8 {
            if client.CompareElements(&element, &hit)?.as_bool() {
                found = true;
                break;
            }
            hit = walker
                .GetParentElement(&hit)
                .context("未找到命中点所属正文")?;
        }
        ensure!(found, "指针下找不到当前文档");
        let word = pattern.RangeFromPoint(p)?;
        word.ExpandToEnclosingUnit(TextUnit_Character)?;
        let at = word.GetText(-1)?.to_string();
        ensure!(at == "中", "落点错位：{at:?}，矩形 {rects:?}");
        word.Select()?;
        eprintln!(
            "{expected}: GetSelection={text:?} rects={rects:?} RangeFromPoint={at:?} Select OK"
        );
        Ok(())
    }
}

async fn client(h: HWND, expected: String, check: Check) -> Result<()> {
    let (tx, rx) = async_channel::bounded(1);
    let handle = h as usize;
    let join = std::thread::spawn(move || {
        let result = (|| -> Result<()> {
            unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            }
            let result = unsafe {
                CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            }
            .map_err(anyhow::Error::from)
            .and_then(|client| inspect(&client, handle as HWND, &expected, check));
            unsafe {
                CoUninitialize();
            }
            result
        })();
        let _ = tx.send_blocking(result);
    });
    let result = rx
        .recv()
        .await?
        .with_context(|| format!("UIA 客户端 {handle:#x}"));
    join.join()
        .map_err(|_| anyhow::anyhow!("UIA 客户端异常退出"))?;
    result
}

async fn selected(reader: Reader, cx: &mut Async, h: HWND, id: TabId, kind: &str) -> Result<()> {
    until(reader, cx, "等待应用选区", |_, _, cx| {
        tab(cx, id).selection() == SAMPLE
    })
    .await?;
    client(h, format!("asako-{kind}-{id}"), Check::Select).await?;
    until(reader, cx, "Select 回传应用", |_, _, cx| {
        tab(cx, id).selection() == "中"
    })
    .await?;
    ensure!(cx.update(|cx| app(cx).copy_serial) == SENTINEL);
    Ok(())
}

#[test]
#[ignore = "Windows 真窗 + 系统 UIA + PDFium，独立进程运行"]
fn uia_text_pattern() -> Result<()> {
    run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let h = show(reader, cx).await?;
        let clipboard =
            unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() };
        reader.update(cx, |v, w, cx| {
            state(cx).copy_serial = SENTINEL;
            v.side = false;
            w.activate_window();
        })?;
        let mut ids = vec![];
        for (filename, value) in [
            ("sample.txt", "前文 中英Asako 末尾\r\n第二行"),
            (
                "sample.md",
                "前文 **中英Asako** [链接](https://example.org)",
            ),
            ("sample.epub", ""),
        ] {
            let path = tmp.path().join(filename);
            let file = if value.is_empty() {
                epub(&path)?;
                TextFile::book(path, tmp.path())?
            } else {
                std::fs::write(&path, value)?;
                TextFile::load(Some(path))?
            };
            let at = file.buf.text().find(SAMPLE).context("未解码正文")?;
            let id = reader.update(cx, |v, w, cx| {
                v.add_text(Rc::new(RefCell::new(file)), true, false, None, w, cx);
                let id = v.nav.reading().unwrap();
                let f = tab_mut(cx, id).flow_mut().unwrap();
                f.anchor = at + SAMPLE.len();
                f.head = at;
                w.focus(&v.focus, cx);
                cx.notify();
                id
            })?;
            selected(reader, cx, h, id, "reading")
                .await
                .with_context(|| filename)?;
            ids.push(id);
        }
        reader.update(cx, |v, w, cx| {
            v.pair(Some(ids[0]), w, cx);
            v.focus_pane(ids[0], w, cx);
            cx.notify();
        })?;
        for id in [ids[0], ids[2]] {
            reader.update(cx, |v, w, cx| v.focus_pane(id, w, cx))?;
            client(h, format!("asako-reading-{id}"), Check::Focus).await?;
        }
        key(reader, cx, "ctrl-f")?;
        until(reader, cx, "搜索框获得焦点", |v, _, _| {
            v.modal == Modal::Search
        })
        .await?;
        client(h, "搜索框".into(), Check::Search).await?;
        key(reader, cx, "escape")?;
        let path = tmp.path().join("sample.pdf");
        std::fs::write(&path, pdf())?;
        reader.update(cx, |v, w, cx| {
            v.leave_split(w, cx);
            v.load_tabs(vec![path], None, w, cx);
        })?;
        until(
            reader,
            cx,
            "UIA 低优先级加载纸面字框",
            |v, _, cx| {
                v.loading == 0
                    && v.nav
                        .reading()
                        .and_then(|id| tab(cx, id).pdf())
                        .is_some_and(|s| canvas::links::lines(s, 0).is_some())
            },
        )
        .await?;
        let id = reader.update(cx, |v, _, cx| -> Result<_> {
            let id = v.nav.reading().unwrap();
            let s = edit(cx, id);
            let text = canvas::links::cached(s, 0).context("缺少纸面文字层")?;
            let raw = text.text();
            let at = raw
                .find(SAMPLE)
                .with_context(|| format!("PDFium 解码为 {raw:?}"))?;
            let start = raw[..at].chars().count();
            s.selection.range = start..start + SAMPLE.chars().count();
            s.selection.lines = text.ribbons(s.selection.range.clone());
            s.selection.text = Some((0, text));
            s.selection.reversed = true;
            cx.notify();
            Ok(id)
        })??;
        selected(reader, cx, h, id, "paper").await?;
        reader.update(cx, |v, w, cx| v.toggle_mode(w, cx))?;
        until(reader, cx, "提取文字就绪", |_, _, cx| {
            doc(cx, id).source.pages.contains_key(&0)
        })
        .await?;
        reader.update(cx, |_, _, cx| -> Result<()> {
            let source = &mut edit(cx, id).source;
            let text = source.pages[&0].formatted_text();
            let at = text
                .find(SAMPLE)
                .with_context(|| format!("提取文字：{text:?}"))?;
            source.flow.anchor = at;
            source.flow.head = at + SAMPLE.len();
            cx.notify();
            Ok(())
        })??;
        selected(reader, cx, h, id, "extracted").await?;

        let open = |cx: &mut Async, name: &str, body: &str, source: bool| -> Result<_> {
            let path = tmp.path().join(name);
            std::fs::write(&path, body)?;
            let file = Rc::new(RefCell::new(TextFile::load(Some(path))?));
            reader.update(cx, |v, w, cx| {
                v.add_text(file, true, false, None, w, cx);
                let id = v.nav.reading().unwrap();
                if source {
                    v.toggle_mode(w, cx);
                    tab_mut(cx, id)
                        .flow_mut()
                        .unwrap()
                        .move_to(body.len(), false);
                }
                cx.notify();
                id
            })
        };
        let empty = open(cx, "empty.txt", "末行为空\n", true)?;
        client(h, format!("asako-source-{empty}"), Check::EmptyCaret).await?;
        let long = open(
            cx,
            "large.txt",
            &format!("正文起点\n{}脱屏末行", "很长的内容\n".repeat(20_000)),
            false,
        )?;
        client(h, format!("asako-reading-{long}"), Check::Scroll).await?;
        until(reader, cx, "ScrollIntoView 回传", |_, _, cx| {
            let top = tab(cx, long).flow().unwrap().list.logical_scroll_top();
            top.item_ix > 0 || top.offset_in_item > px(1.)
        })
        .await?;
        ensure!(cx.update(|cx| app(cx).copy_serial) == SENTINEL);
        ensure!(
            unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() }
                == clipboard,
            "剪贴板序号改变"
        );
        Ok(())
    })
}

#[test]
#[ignore = "真窗强制关闭 AccessKit；独立进程运行"]
fn uia_inactive_no_work() -> Result<()> {
    run_with(
        gpui::Application::new_inaccessible(gpui_platform::current_platform(false)),
        async |reader, cx| {
            let tmp = tempfile::tempdir()?;
            let path = tmp.path().join("off.txt");
            std::fs::write(&path, "中英混排\n".repeat(1000))?;
            let file = Rc::new(RefCell::new(TextFile::load(Some(path))?));
            let id = reader.update(cx, |v, w, cx| {
                v.add_text(file, true, false, None, w, cx);
                v.nav.reading().unwrap()
            })?;
            show(reader, cx).await?;
            until(reader, cx, "已绘制正常文本", |_, _, cx| {
                !tab(cx, id).flow().unwrap().geometry.borrow().is_empty()
            })
            .await?;
            reader.update(cx, |v, w, cx| -> Result<()> {
                ensure!(!w.is_a11y_active());
                ensure!(a11y::Frame::new(v, id, w, cx).is_none());
                ensure!(tab(cx, id).flow().unwrap().accessible_lines.is_empty());
                let path = tmp.path().join("off.pdf");
                std::fs::write(&path, pdf())?;
                v.load_tabs(vec![path], None, w, cx);
                Ok(())
            })??;
            until(reader, cx, "已排版原页", |v, _, cx| {
                v.loading == 0
                    && v.nav
                        .reading()
                        .and_then(|id| tab(cx, id).pdf())
                        .is_some_and(|s| s.valid_viewport())
            })
            .await?;
            reader.update(cx, |v, w, cx| -> Result<()> {
                let id = v.nav.reading().unwrap();
                ensure!(!w.is_a11y_active() && a11y::Frame::new(v, id, w, cx).is_none());
                ensure!(!doc(cx, id).links.has_accessible_tasks());
                Ok(())
            })?
        },
    )
}
