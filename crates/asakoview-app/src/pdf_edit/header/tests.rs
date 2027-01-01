//! 单进程真窗：仅向隔离窗口派发真实 GPUI 事件，不碰桌面鼠标、系统剪贴板或用户文档。
use super::*;
use crate::test_input::{draw, hover, press, release, shortcut};
use anyhow::{Context as _, Result, ensure};
use gpui::{AsyncApp, MouseMoveEvent, PlatformInput, ScrollDelta, ScrollEvent, WindowHandle};
type Reader = WindowHandle<WorkspaceWindow>;

fn fixture(n: usize) -> String {
    let pages = (3..n + 3)
        .map(|i| format!("{i} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");
    let mut pdf = String::from("%PDF-1.7\n");
    let mut refs = format!("xref\n0 {}\n0000000000 65535 f \n", n + 3);
    for i in 1..=n + 2 {
        let obj = match i {
            1 => "/Type /Catalog /Pages 2 0 R".into(),
            2 => format!("/Type /Pages /Kids [{pages}] /Count {n}"),
            _ => "/Type /Page /Parent 2 0 R /MediaBox [0 0 420 590]".into(),
        };
        refs.push_str(&format!("{:010} 00000 n \n", pdf.len()));
        pdf.push_str(&format!("{i} 0 obj\n<< {obj} >>\nendobj\n"));
    }
    format!(
        "{pdf}{refs}trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
        n + 3,
        pdf.len()
    )
}
async fn until(
    reader: Reader,
    cx: &mut AsyncApp,
    label: &str,
    test: impl Fn(&WorkspaceWindow, &App) -> bool,
) -> Result<()> {
    let start = Instant::now();
    loop {
        if reader.update(cx, |v, _, cx| test(v, cx))? {
            return Ok(());
        }
        ensure!(
            start.elapsed() < Duration::from_secs(30),
            "{label} 超时: {:?}",
            reader.update(cx, |v, _, cx| (
                v.modal,
                v.message.clone(),
                v.editing_pdf(cx)
                    .and_then(|book| session(cx, book).error.clone())
            ))?
        );
        cx.background_executor()
            .timer(Duration::from_millis(20))
            .await;
    }
}
fn drag(w: &mut Window, cx: &mut App, position: Point<Pixels>) {
    w.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        }),
        cx,
    );
    draw(w, cx);
}
async fn inspect(reader: Reader, cx: &mut AsyncApp, title: &'static str) -> Result<()> {
    if std::env::var_os("ASAKO_PDF_REVIEW").is_some() {
        reader.update(cx, |_, w, _| w.set_window_title(title))?;
        cx.background_executor().timer(Duration::from_secs(4)).await;
    }
    Ok(())
}
#[test]
#[ignore = "独立 Windows GPUI + 实际 PDFium：千页缩略图拖拽、缩放、滚动、页眉预览与保存"]
fn pdf_editor_native_roundtrip() -> Result<()> {
    crate::window::native_tests::run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("中文校样.pdf");
        std::fs::write(&path, fixture(1000))?;
        let handle = reader.update(cx, |v, w, cx| {
            v.load_tabs(vec![path.clone()], None, w, cx);
            crate::tray::reveal(w);
            w.focus(&v.focus, cx);
            w.window_handle()
        })?;
        until(reader, cx, "打开千页 PDF", |v, _| {
            v.loading == 0 && v.nav.reading().is_some()
        })
        .await?;
        let (tab, book, h) = reader.update(cx, |v, w, cx| {
            v.act(Cmd::PdfEdit, w, cx);
            let book = v.editing_pdf(cx).context("未进入编辑")?;
            v.act(Cmd::Drawer(1), w, cx);
            Ok::<_, anyhow::Error>((
                v.nav.reading().unwrap(),
                book,
                v.list.0.borrow().base_handle.clone(),
            ))
        })??;
        until(reader, cx, "虚拟列表", |_, cx| {
            !doc(cx, tab).thumb_range.is_empty()
                && h.max_offset().y > px(200000.)
                && session(cx, book).scanning.is_none()
        })
        .await?;
        let b = h.bounds();
        let origin = b.origin + point(b.size.width / 2., px(65.));
        let old = cx.update(|cx| doc(cx, tab).view.clone());
        let wheel = |cx: &mut AsyncApp, delta| {
            handle.update(cx, |_, w, cx| {
                hover(w, cx, origin);
                w.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position: origin,
                        modifiers: gpui::Modifiers {
                            control: true,
                            ..Default::default()
                        },
                        delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
                        ..Default::default()
                    }),
                    cx,
                );
                draw(w, cx);
            })
        };
        wheel(cx, 72.)?;
        ensure!(
            reader.update(cx, |v, _, cx| v.thumb_zoom > sidebar::DEFAULT
                && doc(cx, tab).view == old)?,
            "缩放串到正文或未响应"
        );
        let slider = b.origin + point(px(95.), px(-21.));
        handle.update(cx, |_, w, cx| {
            hover(w, cx, slider);
            draw(w, cx);
            press(w, cx, slider, MouseButton::Left, 1);
            drag(w, cx, slider + point(px(115.), px(0.)));
        })?;
        ensure!(
            reader.update(cx, |v, _, _| matches!(v.drag, Some(Drag::ThumbZoom(..)))
                && v.thumb_zoom > 0.95)?,
            "滑杆未捕获 {slider:?} {b:?}"
        );
        handle.update(cx, |_, w, cx| {
            release(w, cx, slider + point(px(115.), px(0.)), 1);
            draw(w, cx)
        })?;
        let rail = point(b.right() + px(6.), b.center().y);
        handle.update(cx, |_, w, cx| {
            hover(w, cx, rail);
            draw(w, cx);
            press(w, cx, rail, MouseButton::Left, 1);
            drag(w, cx, rail + point(px(0.), px(20.)));
        })?;
        ensure!(
            reader.update(cx, |v, _, _| matches!(v.drag, Some(Drag::SideScroll(..)))
                && -h.offset().y > h.max_offset().y / 2.)?,
            "滚动条未移动"
        );
        // 远处新进入可见范围的缩略图只允许走 P5，不能和正文可见瓦片争 P1。
        until(reader, cx, "远距离滚动的 P5 请求", |_, cx| {
            doc(cx, tab)
                .plan
                .iter()
                .any(|(k, p)| k.0.page > 100 && *p == Priority::Thumbnail)
        })
        .await?;
        handle.update(cx, |_, w, cx| {
            release(w, cx, point(rail.x, b.top()), 1);
            draw(w, cx)
        })?;
        ensure!(h.offset().y == px(0.), "滚动条未归顶");
        let edge = point(origin.x, b.bottom() - px(2.));
        let begin = |cx: &mut AsyncApp| {
            handle.update(cx, |_, w, cx| {
                hover(w, cx, origin);
                draw(w, cx);
                press(w, cx, origin, MouseButton::Left, 1);
                drag(w, cx, edge);
            })
        };
        begin(cx)?;
        ensure!(
            reader.update(cx, |v, _, _| matches!(v.drag, Some(Drag::ThumbPage(_))))?,
            "未抓取页面"
        );
        handle.update(cx, |_, w, cx| {
            shortcut(w, cx, "escape");
            release(w, cx, edge, 1);
            draw(w, cx)
        })?;
        ensure!(
            reader.update(cx, |v, _, cx| v.drag.is_none()
                && v.editing_pdf(cx) == Some(book)
                && !session(cx, book).dirty())?,
            "Esc 必须优先取消"
        );
        begin(cx)?;
        until(reader, cx, "静止靠边滚动", |_, _| {
            h.offset().y < px(-1000.)
        })
        .await?;
        ensure!(!cx.update(|cx| session(cx, book).dirty()));
        handle.update(cx, |_, w, cx| {
            release(w, cx, edge, 1);
            draw(w, cx)
        })?;
        let target = cx.update(|cx| session(cx, book).page(PageId(1))).unwrap();
        ensure!(
            target > 1 && cx.update(|cx| doc(cx, tab).current() == target),
            "移动或跟随失败 {target}"
        );
        handle.update(cx, |_, w, cx| {
            shortcut(w, cx, "ctrl-z");
            draw(w, cx)
        })?;
        ensure!(cx.update(
            |cx| !session(cx, book).dirty() && session(cx, book).page(PageId(1)) == Some(0)
        ));
        inspect(reader, cx, "AsakoPdfThumbnails").await?;
        // 模拟候选词仍由输入法持有：窗口不得截取 Enter / Esc / Tab。
        reader.update(cx, |v, w, cx| {
            v.open_header(book, w, cx);
            v.field.set("拼");
            v.field.marked = Some(0.."拼".len());
        })?;
        handle.update(cx, |_, w, cx| {
            draw(w, cx);
            for key in ["escape", "enter", "tab"] {
                shortcut(w, cx, key)
            }
        })?;
        ensure!(
            reader.update(cx, |v, _, cx| v.field.is_composing()
                && v.modal == Modal::PdfPanel(Menu::Header)
                && v.header_draft.as_ref().is_some_and(|d| d.active == 4)
                && !session(cx, book).dirty())?,
            "组合输入被面板拦截"
        );
        reader.update(cx, |v, _, _| v.field.marked = None)?;
        handle.update(cx, |_, w, cx| {
            shortcut(w, cx, "escape");
            draw(w, cx)
        })?;
        ensure!(
            reader.update(cx, |v, _, cx| v.modal == Modal::None
                && !session(cx, book).dirty())?,
            "取消草稿污染原件"
        );
        reader.update(cx, |v, w, cx| {
            v.open_header(book, w, cx);
            v.header_action(Op::Preset(0), w, cx);
            v.header_action(Op::Focus(0), w, cx);
            v.header_action(Op::Insert(3), w, cx);
            v.header_action(Op::All(false), w, cx);
            v.field.set("1-3，2");
            v.header_action(Op::Focus(10), w, cx);
            v.field.set("55");
            v.header_action(Op::Color(0x336699), w, cx);
            v.header_action(Op::Focus(0), w, cx);
        })?;
        handle.update(cx, |_, w, cx| {
            draw(w, cx);
            shortcut(w, cx, "tab");
            draw(w, cx)
        })?;
        ensure!(
            reader.update(cx, |v, _, cx| v
                .header_draft
                .as_ref()
                .is_some_and(|d| d.active == 1)
                && !session(cx, book).dirty()
                && doc(cx, tab).header_preview.as_ref().is_some_and(|r| r.rgba
                    == [51, 102, 153, 140]
                    && r.count(1000) == 3))?,
            "草稿、选择或透明度不正确"
        );
        inspect(reader, cx, "AsakoPdfHeaders").await?;
        handle.update(cx, |_, w, cx| {
            shortcut(w, cx, "enter");
            draw(w, cx)
        })?;
        ensure!(
            reader.update(cx, |v, _, cx| v.modal == Modal::None
                && session(cx, book).dirty())?,
            "Enter 必须应用"
        );
        handle.update(cx, |_, w, cx| {
            shortcut(w, cx, "ctrl-z");
            draw(w, cx)
        })?;
        ensure!(!cx.update(|cx| session(cx, book).dirty()));
        handle.update(cx, |_, w, cx| {
            shortcut(w, cx, "ctrl-y");
            shortcut(w, cx, "ctrl-s");
            draw(w, cx)
        })?;
        until(reader, cx, "保存并重新发现规则", |_, cx| {
            let e = session(cx, book);
            !e.dirty() && !e.busy() && e.scanning.is_none() && e.source_rule.is_some()
        })
        .await?;
        let text = cx
            .update(|cx| app(cx).engine.as_ref().unwrap().page_text(book, 0))
            .recv()
            .await??;
        ensure!(text.text().contains("中文校样.pdf"), "{}", text.text());
        // 复制后总页数改变，自定义物理范围仍只选三页。撤销后在重开的规则上改模板、缩范围。
        reader.update(cx, |v, _, cx| {
            v.pages_pdf(book, Action::Duplicate, vec![], None, cx)
        })?;
        ensure!(cx.update(|cx| {
            let s = &session(cx, book).snapshot;
            s.pages.len() == 1001
                && s.header_footer.rule().unwrap().number(0, s.pages.len())
                    == Some(HeaderNumber {
                        page: 1,
                        pages: 1001,
                        count: 3,
                    })
        }));
        reader.update(cx, |v, w, cx| {
            v.history_pdf(book, false, cx);
            v.open_header(book, w, cx);
            v.header_action(Op::Focus(4), w, cx);
            v.field.set("修订 {page}/{pages}");
            v.header_action(Op::Focus(6), w, cx);
            v.field.set("2-3");
            v.header_action(Op::Apply, w, cx);
            v.commit_pdf_edit(book, w, cx);
        })?;
        until(reader, cx, "更新规则并重新发现", |_, cx| {
            let e = session(cx, book);
            !e.dirty()
                && !e.busy()
                && e.scanning.is_none()
                && e.source_rule.as_ref().is_some_and(|r| r.count(1000) == 2)
        })
        .await?;
        let text = cx
            .update(|cx| app(cx).engine.as_ref().unwrap().page_text(book, 0))
            .recv()
            .await??;
        ensure!(!text.text().contains("中文校样.pdf"), "旧范围残留");
        let text = cx
            .update(|cx| app(cx).engine.as_ref().unwrap().page_text(book, 1))
            .recv()
            .await??;
        ensure!(
            text.text().matches("修订").count() == 1 && text.text().contains("1/1000"),
            "{}",
            text.text()
        );
        reader.update(cx, |v, w, cx| {
            v.open_header(book, w, cx);
            v.header_action(Op::Clear, w, cx);
            v.commit_pdf_edit(book, w, cx);
        })?;
        until(reader, cx, "移除后保存", |_, cx| {
            !session(cx, book).busy()
                && !session(cx, book).dirty()
                && session(cx, book).scanning.is_none()
        })
        .await?;
        let text = cx
            .update(|cx| app(cx).engine.as_ref().unwrap().page_text(book, 0))
            .recv()
            .await??;
        ensure!(!text.text().contains("中文校样.pdf"));
        let text = cx
            .update(|cx| app(cx).engine.as_ref().unwrap().page_text(book, 1))
            .recv()
            .await??;
        ensure!(
            text.text().trim().is_empty(),
            "清除后有残留：{}",
            text.text()
        );
        Ok(())
    })
}
