//! 所有点击均由已绘制控件中心或实际字形位置产生，不使用用户的 APPDATA。
use super::*;
use crate::{
    flow_notes::{Action, probe_at},
    test_input::{press, release},
};
use gpui::EntityInputHandler;
use reading::tap;

#[test]
#[ignore = "Windows GPUI：原生电子书本地标注、纸色、全屏和备份边界"]
fn native_flow_notes_roundtrip() -> Result<()> {
    run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let path = root.join("远山.fb2");
        let xml = format!(
            "<FictionBook><body><section>{}<p>{}转过石桥，{}。</p></section></body></FictionBook>",
            (1..=8)
                .map(|i| format!("<p>第{i}日清晨，沿河走过两座小桥。河面上的雾还没有散。</p>"))
                .collect::<String>(),
            "山路向前延伸。".repeat(400),
            "斜阳落在水上。".repeat(300)
        );
        std::fs::write(&path, &xml)?;
        let file = Rc::new(RefCell::new(TextFile::book_at(
            path.clone(),
            &root.join("books"),
            root,
        )?));
        let (id, h) = reader.update(cx, |v, w, cx| {
            state(cx).smoke_writer(root.join("settings.toml"));
            state(cx).config.show_selection_bar = true;
            v.side = false;
            v.add_text(file.clone(), true, false, None, w, cx);
            (v.nav.reading().unwrap(), w.window_handle())
        })?;
        show(reader, cx).await?;
        let render = |cx: &mut Async| {
            h.update(cx, |_, w, cx| {
                draw(w, cx);
                draw(w, cx);
            })
        };
        render(cx)?;
        ensure!(!root.join(flow::DIR).exists());
        ensure!(reader.update(cx, |v, _, cx| {
            tab(cx, id).flow_annotations()
                && !tab(cx, id).capabilities().canvas_annotations
                && [Cmd::Pen, Cmd::SaveText(false), Cmd::Cut, Cmd::Paste]
                    .iter()
                    .all(|&c| !v.supports(c, cx))
        })?);
        let marks = || file.borrow().flow_notes.as_ref().unwrap().book.clone();
        let select = |cx: &mut Async, i: usize| -> Result<()> {
            render(cx)?;
            let p = cx
                .update(|cx| {
                    tab(cx, id)
                        .flow()
                        .unwrap()
                        .geometry
                        .borrow()
                        .iter()
                        .filter(|h| h.line.text.contains("清晨"))
                        .nth(i)
                        .map(|h| h.origin + point(px(13.), h.height / 2.))
                })
                .context("找不到正文行")?;
            h.update(cx, |_, w, cx| {
                hover(w, cx, p);
                press(w, cx, p, MouseButton::Left, 1);
                let end = p + point(px(133.), px(0.));
                w.dispatch_event(
                    gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                        position: end,
                        pressed_button: Some(MouseButton::Left),
                        ..Default::default()
                    }),
                    cx,
                );
                release(w, cx, end, 1);
                draw(w, cx);
                draw(w, cx);
            })?;
            ensure!(
                cx.update(|cx| !tab(cx, id).flow().unwrap().range().is_empty()),
                "未完成拖选 {i}"
            );
            Ok(())
        };
        let tap_tool = |cx: &mut Async, i| {
            tap(
                reader,
                cx,
                probe_at(i).with_context(|| format!("缺少工具 {i}"))?,
            )
        };
        let input = |cx: &mut Async, text: &str| {
            reader.update(cx, |v, w, cx| {
                v.field.select(0, v.field.value.len());
                v.replace_text_in_range(None, text, w, cx);
            })
        };
        // 色板等待确认时的选区已经失效，不能标记另一段，亦不能污染共享色槽。
        select(cx, 0)?;
        let old = cx.update(|cx| app(cx).config.brushes.annotation_colors);
        tap_tool(cx, 4)?;
        input(cx, "01abcd")?;
        cx.update(|cx| tab_mut(cx, id).flow_mut().unwrap().move_to(0, false));
        key(reader, cx, "enter")?;
        ensure!(
            marks().marks.is_empty()
                && old == cx.update(|cx| app(cx).config.brushes.annotation_colors)
        );
        // 关闭浮条仍可使用 SelectionMenu 的同一套色板。
        cx.update(|cx| state(cx).config.show_selection_bar = false);
        select(cx, 1)?;
        let menu_pos = cx.update(|cx| {
            let f = tab(cx, id).flow().unwrap();
            f.caret(f.head).unwrap().center()
        });
        h.update(cx, |_, w, cx| {
            hover(w, cx, menu_pos);
            press(w, cx, menu_pos, MouseButton::Right, 1);
            draw(w, cx);
            draw(w, cx);
        })?;
        ensure!(reader.update(cx, |v, _, _| matches!(v.modal, Modal::Bars(_)))?);
        tap_tool(cx, 2)?;
        ensure!(
            marks().marks.len() == 1 && marks().marks[0].rgb == old[2],
            "选区右键高亮"
        );
        key(reader, cx, "ctrl-z")?;
        cx.update(|cx| state(cx).config.show_selection_bar = true);
        // 跨段高亮随附备注只产生一次历史记录，在同书第二个视图撤销。
        reader.update(cx, |v, w, cx| {
            let text = file.borrow();
            let start = text.buf.text().find("清晨").unwrap();
            let end = text.buf.text().find("第3日").unwrap();
            let f = tab_mut(cx, id).flow_mut().unwrap();
            f.anchor = start;
            f.head = end;
            let target = flow_notes::Target::capture(id, cx).unwrap();
            v.act(
                Cmd::Flow(Action::Add(target, flow::Kind::Note, old[0])),
                w,
                cx,
            );
        })?;
        render(cx)?;
        input(cx, "跨段")?;
        tap_tool(cx, 1)?;
        key(reader, cx, "enter")?;
        ensure!(
            marks().marks.len() == 1
                && marks().marks[0].kind == flow::Kind::Highlight
                && marks().marks[0].note.as_deref() == Some("跨段")
        );
        let other = reader.update(cx, |v, w, cx| {
            v.add_text(file.clone(), true, false, None, w, cx);
            v.nav.reading().unwrap()
        })?;
        key(reader, cx, "ctrl-z")?;
        ensure!(marks().marks.is_empty());
        reader.update(cx, |v, w, cx| {
            v.activate(id, w, cx);
            v.remove(other, false, w, cx)
        })?;
        for (i, button) in [0, 1, 7, 8, 4, 9].into_iter().enumerate() {
            select(cx, i)?;
            tap_tool(cx, button)?;
            if button == 4 {
                ensure!(reader.update(cx, |v, _, _| v.brush.is_some())?);
                input(cx, "38704E")?;
                key(reader, cx, "enter")?;
            }
            if button == 9 {
                ensure!(reader.update(cx, |v, _, _| v.modal == Modal::FlowNote(id))?);
                reader.update(cx, |v, w, cx| {
                    v.replace_and_mark_text_in_range(None, "ping", None, w, cx)
                })?;
                key(reader, cx, "enter")?;
                ensure!(marks().marks.len() == i);
                input(cx, "河面上的晨雾")?;
                key(reader, cx, "escape")?;
                reader.update(cx, |v, w, cx| v.act(Cmd::SwitchBook, w, cx))?;
                ensure!(reader.update(cx, |v, _, _| v.modal == Modal::FlowNote(id)
                    && v.loading == 0
                    && v.field.value == "河面上的晨雾")?);
                reader.update(cx, |v, w, cx| v.remove(id, false, w, cx))?;
                ensure!(reader.update(cx, |v, _, _| v.nav.reading() == Some(id))?);
                key(reader, cx, "ctrl-s")?;
            }
            ensure!(
                marks().marks.len() == i + 1,
                "工具 {button} 未落笔: {:?}",
                reader.update(cx, |v, _, _| (v.modal, v.message.clone()))?
            );
        }
        use flow::Kind::*;
        ensure!(
            marks().marks.iter().map(|m| m.kind).collect::<Vec<_>>()
                == [Highlight, Highlight, Underline, Strikeout, Highlight, Note]
        );
        ensure!(
            marks().marks[0].rgb != marks().marks[1].rgb
                && marks().marks[4].rgb == 0x38704e
                && marks().marks[5].note.as_deref() == Some("河面上的晨雾")
        );
        let hit = |cx: &mut Async| -> Result<_> {
            render(cx)?;
            cx.update(|cx| {
                tab(cx, id)
                    .text()
                    .unwrap()
                    .marks
                    .hits
                    .borrow()
                    .iter()
                    .find(|(_, uid)| *uid == marks().marks[0].id)
                    .map(|(r, _)| r.center())
            })
            .context("未绘制首条标注")
        };
        let p = hit(cx)?;
        tap(reader, cx, p)?;
        ensure!(reader.update(cx, |v, _, _| v.modal == Modal::FlowNote(id))?);
        tap_tool(cx, 3)?;
        input(cx, "石桥")?;
        key(reader, cx, "enter")?;
        ensure!(
            marks().marks[0].note.as_deref() == Some("石桥")
                && marks().marks[0].rgb
                    == cx.update(|cx| app(cx).config.brushes.annotation_colors[3])
        );
        key(reader, cx, "ctrl-z")?;
        ensure!(marks().marks[0].note.is_none());
        key(reader, cx, "ctrl-y")?;
        ensure!(marks().marks[0].note.is_some());
        key(reader, cx, "ctrl-shift-f11")?;
        mode(reader, cx, true).await?;
        let p = hit(cx)?;
        tap(reader, cx, p)?;
        cx.background_executor()
            .timer(crate::window::reading_bars::multi_click_window() + Duration::from_millis(120))
            .await;
        ensure!(reader.update(cx, |v, _, _| v.modal == Modal::FlowNote(id)
            && !v.tools_visible())?);
        key(reader, cx, "escape")?;
        key(reader, cx, "ctrl-shift-f11")?;
        mode(reader, cx, false).await?;
        let offset = file.borrow().buf.text().find("转过石桥").unwrap();
        reader.update(cx, |v, w, cx| {
            let s = tab_mut(cx, id).text_mut().unwrap();
            s.flow.anchor = offset;
            s.flow.head = offset + "转过石桥".len();
            let target = flow_notes::Target::capture(id, cx).unwrap();
            v.act(Cmd::Flow(Action::Add(target, Highlight, 0xc89a32)), w, cx);
            v.act(Cmd::Font(1), w, cx);
            v.act(Cmd::SetPaper(PaperChoice::Preset(PaperId::Dark)), w, cx);
            v.act(Cmd::Drawer(2), w, cx);
        })?;
        ensure!(marks().marks.len() == 7);
        until(reader, cx, "侧栏", |v, _, _| {
            v.chrome.drawer_width() > 100. && probe_at(100).is_some()
        })
        .await?;
        // 虚拟列表不会预建屏外行；实际滚到列表末端，再点击超长段的标注。
        h.update(cx, |_, w, cx| {
            let p = probe_at(100).unwrap();
            hover(w, cx, p);
            draw(w, cx);
            w.dispatch_event(
                gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                    position: p,
                    delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-900.))),
                    ..Default::default()
                }),
                cx,
            );
            draw(w, cx);
            draw(w, cx);
        })?;
        tap_tool(cx, 106)?;
        until(reader, cx, "长段折行定位", |_, _, cx| {
            let s = tab(cx, id).text().unwrap();
            s.flow.book_seek.is_none()
                && s.flow.head == offset
                && s.flow
                    .caret(offset)
                    .is_some_and(|b| (b.top() - s.flow.list.viewport_bounds().top()).abs() < px(3.))
                && !s.marks.hits.borrow().is_empty()
        })
        .await?;
        let last = marks().marks[6].id;
        reader.update(cx, |v, w, cx| v.act(Cmd::Flow(Action::Delete(last)), w, cx))?;
        ensure!(marks().marks.len() == 6);
        key(reader, cx, "ctrl-z")?;
        ensure!(marks().marks.len() == 7);
        key(reader, cx, "f2")?;
        reader.update(cx, |v, w, cx| {
            v.field.set("山路.fb2");
            v.confirm_rename(w, cx);
        })?;
        let new = root.join("山路.fb2");
        ensure!(
            new.exists() && !path.exists() && flow::Book::load(root, &file_key(&path))?.is_none()
        );
        ensure!(
            cx.update(|cx| app(cx).notes.book_key(&file_key(&new)).is_none())
                && ebook::use_native(&new, config::EbookEngine::Auto, false)
        );
        reader.update(cx, |v, w, cx| v.remove(id, false, w, cx))?;
        ensure!(!cx.update(|cx| app(cx).sessions.contains_key(&id)));
        reader.update(cx, |v, w, cx| {
            state(cx).config.ebook_engine = config::EbookEngine::Auto;
            v.load_tabs(vec![new.clone()], None, w, cx)
        })?;
        until(reader, cx, "Auto 重开", |v, _, cx| {
            v.loading == 0
                && v.nav
                    .reading()
                    .is_some_and(|i| tab(cx, i).flow_annotations())
        })
        .await?;
        ensure!(reader.update(cx, |v, _, cx| {
            let s = tab(cx, v.nav.reading().unwrap()).text().unwrap();
            s.file.borrow().flow_notes.as_ref().unwrap().book == marks()
        })?);
        ensure!(std::fs::read_to_string(new)? == xml);
        Ok(())
    })
}
