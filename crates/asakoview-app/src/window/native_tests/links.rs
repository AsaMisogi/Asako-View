//! 真实 PDFium、真实 Windows 窗口，事件送给 GPUI 命中树，不直接调用链接处理器。
use super::*;
use crate::test_input::{press, release};

fn fixture() -> String {
    // 两张前言页后标签才从 1 开始：印刷 2 应落在物理第 4 页。第一行另有
    // 原生 /Link 故意指向第 5 页，验证原生优先；第二张目录完全没有注释。
    let stream =
        "BT /F 20 Tf 120 535 Td (Native ........... 2) Tj 0 -60 Td (Printed .......... 2) Tj ET\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /PageLabels << /Nums [0 << /S /r >> 2 << /S /D >>] >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R 7 0 R 8 0 R] /Count 6 /MediaBox [0 0 450 720] /Resources << /Font << /F 9 0 R >> >> >>".into(),
        "<< /Type /Page /Parent 2 0 R /Contents 10 0 R /Annots [11 0 R] >>".into(),
        "<< /Type /Page /Parent 2 0 R /Contents 10 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        format!("<< /Length {} >>\nstream\n{stream}endstream",stream.len()),
        "<< /Type /Annot /Subtype /Link /Rect [118 532 267 554] /Border [0 0 0] /A << /S /GoTo /D [7 0 R /XYZ null 580 null] >> >>".into(),
    ];
    let mut pdf = String::from("%PDF-1.7\n");
    let mut refs = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (i, obj) in objects.iter().enumerate() {
        refs.push_str(&format!("{:010} 00000 n \n", pdf.len()));
        pdf.push_str(&format!("{} 0 obj\n{obj}\nendobj\n", i + 1));
    }
    format!(
        "{pdf}{refs}trailer\n<< /Root 1 0 R /Size {} >>\nstartxref\n{}\n%%EOF\n",
        objects.len() + 1,
        pdf.len()
    )
}
#[test]
#[ignore = "Windows GPUI + PDFium：目录页悬停、拖选、标签偏移、缩放旋转和跳转历史"]
fn reading_pdf_links() -> Result<()> {
    run(async |reader, cx| {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("Asako-link-check.pdf");
        std::fs::write(&path, fixture())?;
        let handle = reader.update(cx, |v, w, cx| {
            v.load_tabs(vec![path], None, w, cx);
            w.window_handle()
        })?;
        show(reader, cx).await?;
        until(reader, cx, "打开链接样本", |v, _, cx| {
            v.loading == 0
                && v.nav
                    .reading()
                    .is_some_and(|id| tab(cx, id).pdf().is_some())
        })
        .await?;
        let id = reader.update(cx, |v, _, _| v.nav.reading().unwrap())?;
        let settle = async |cx: &mut Async, page: usize| -> Result<()> {
            until(reader, cx, "等待链接落点", |_, _, cx| {
                let s = doc(cx, id);
                s.current() == page && s.motion.is_none() && s.valid_viewport()
            })
            .await
        };
        let location = |cx: &mut Async, page, x, y| -> Result<_> {
            reader.update(cx, |v, _, cx| {
                let s = doc(cx, id);
                let z = s.view.zoom();
                let r = canvas::relative(&s.layout, page, &s.view);
                // 独立按样本的纸面尺寸换算；不从待测链接反求鼠标位置。
                let (x, y) = if s.layout.rotation(page) == Rotation::R90 {
                    (720. - y, x)
                } else {
                    (x, y)
                };
                point(
                    px(v.pane_left(id) + v.chrome.drawer_width() + (r.x + x * z) as f32),
                    px(v.pane_top(id, cx) + (r.y + y * z) as f32),
                )
            })
        };
        let point_hand = async |cx: &mut Async, at| -> Result<()> {
            reading::move_to(reader, cx, at)?;
            let start = Instant::now();
            loop {
                handle.update(cx, |_, w, cx| {
                    draw(w, cx);
                    draw(w, cx);
                })?;
                let cursor = cx.update(|cx| cx.debug_state()["windows"][0]["cursor_style"].clone());
                if cursor == "PointingHand" {
                    break;
                }
                ensure!(
                    start.elapsed() < Duration::from_secs(5),
                    "未命中 {at:?}, 光标 {cursor:?}"
                );
                cx.background_executor()
                    .timer(Duration::from_millis(30))
                    .await;
            }
            Ok(())
        };
        reader.update(cx, |v, w, cx| {
            v.act(Cmd::Zoom(1.2), w, cx);
            v.act(Cmd::Home, w, cx);
        })?;
        settle(cx, 0).await?;
        // 从页内而非页首跳出，单纯返回第 1 页却丢失滚动偏移也会被识别出来。
        reader.update(cx, |_, _, cx| {
            let s = edit(cx, id);
            s.pixels((0., 54.));
            cx.notify();
        })?;
        let pos = location(cx, 0, 127., 178.)?;
        point_hand(cx, pos).await?;
        let old = cx.update(|cx| doc(cx, id).view.clone());
        reading::tap(reader, cx, pos)?;
        settle(cx, 4).await?;
        let landed = cx.update(|cx| doc(cx, id).view.clone());
        let r = cx.update(|cx| canvas::relative(&doc(cx, id).layout, 4, &landed));
        ensure!((r.y + 140. * landed.zoom()).abs() < 0.01, "落点错误：{r:?}");
        key(reader, cx, "alt-left")?;
        settle(cx, 0).await?;
        ensure!(
            cx.update(|cx| doc(cx, id).view == old),
            "没有回到目录原位置"
        );
        key(reader, cx, "alt-right")?;
        settle(cx, 4).await?;
        ensure!(
            cx.update(|cx| doc(cx, id).view == landed),
            "没有恢复链接落点"
        );
        key(reader, cx, "alt-left")?;
        settle(cx, 0).await?;
        point_hand(cx, pos).await?;
        handle.update(cx, |_, w, cx| {
            press(w, cx, pos, MouseButton::Left, 1);
            let end = pos + point(px(48.), px(0.));
            reading::drag(w, cx, end);
            release(w, cx, end, 1);
        })?;
        until(reader, cx, "在链接上拖选", |_, _, cx| {
            !tab(cx, id).selection().is_empty()
        })
        .await?;
        ensure!(cx.update(|cx| doc(cx, id).current() == 0), "拖选误跳");
        reader.update(cx, |v, w, cx| {
            v.act(Cmd::Deselect, w, cx);
            v.act(Cmd::Next, w, cx);
        })?;
        settle(cx, 1).await?;
        let printed = location(cx, 1, 255., 238.)?;
        point_hand(cx, printed).await?;
        reading::tap(reader, cx, printed)?;
        settle(cx, 3).await?;
        key(reader, cx, "alt-left")?;
        settle(cx, 1).await?;
        reader.update(cx, |v, w, cx| {
            v.act(Cmd::Rotate, w, cx);
            v.act(Cmd::Zoom(0.92), w, cx);
            v.act(Cmd::Home, w, cx);
        })?;
        settle(cx, 0).await?;
        let rotated = location(cx, 0, 145., 178.)?;
        point_hand(cx, rotated).await?;
        reading::tap(reader, cx, rotated)?;
        settle(cx, 4).await?;
        // 另一份文件留在左栏，首次悬停不夺焦点；点击在右栏原签入栈和回放。
        key(reader, cx, "alt-left")?;
        // 横置页面在窄栏里宽于视口，先适页，避免把鼠标发到窗口外的裁掉部分。
        reader.update(cx, |v, w, cx| v.act(Cmd::Fit(false), w, cx))?;
        settle(cx, 0).await?;
        let second = dir.path().join("peer.pdf");
        std::fs::write(&second, fixture())?;
        reader.update(cx, |v, w, cx| v.load_tabs(vec![second], None, w, cx))?;
        until(reader, cx, "打开对照文件", |v, _, _| {
            v.loading == 0 && v.nav.reading().is_some_and(|other| other != id)
        })
        .await?;
        let peer = reader.update(cx, |v, w, cx| {
            let peer = v.nav.reading().unwrap();
            v.pair(Some(id), w, cx);
            peer
        })?;
        until(reader, cx, "对照栏", |v, w, cx| {
            v.split.is_some()
                && doc(cx, id).dimensions.0 < f32::from(w.viewport_size().width) as f64 * 0.6
        })
        .await?;
        settle(cx, 0).await?;
        let right = location(cx, 0, 145., 178.)?;
        ensure!(
            reader.update(cx, |v, w, cx| right.x > px(v.pane_left(id))
                && right.x < w.viewport_size().width
                && right.y > px(v.pane_top(id, cx)))?,
            "链接不在可见右栏：{right:?}"
        );
        point_hand(cx, right).await?;
        ensure!(reader.update(cx, |v, _, _| v.nav.reading() == Some(peer))?);
        reading::tap(reader, cx, right)?;
        settle(cx, 4).await?;
        ensure!(reader.update(cx, |v, _, cx| v.nav.reading() == Some(id)
            && doc(cx, peer).current() == 0)?);
        key(reader, cx, "alt-left")?;
        settle(cx, 0).await?;
        Ok(())
    })
}
