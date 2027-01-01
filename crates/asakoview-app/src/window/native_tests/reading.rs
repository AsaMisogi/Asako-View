//! 真实 prepaint 命中测试；不移动系统鼠标，不写用户配置或样本。
use super::*;
use crate::test_input::{click, press, release};
thread_local! {
    static POS: RefCell<HashMap<TabId,Point<Pixels>>>=RefCell::default();
}
pub(super) fn tools_point() -> Result<Point<Pixels>> {
    POS.with_borrow(|m| m.get(&usize::MAX).copied())
        .context("切换工具栏按钮")
}
pub(crate) fn probe(b: gpui::Stateful<Div>, id: TabId) -> gpui::Stateful<Div> {
    b.relative().child(
        gpui::canvas(
            |_, _, _| (),
            move |b, _, _, _| {
                POS.with_borrow_mut(|m| m.insert(id, b.center()));
            },
        )
        .absolute()
        .inset_0(),
    )
}
pub(super) fn tap(reader: Reader, cx: &mut Async, at: Point<Pixels>) -> Result<()> {
    reader
        .update(cx, |_, w, _| w.window_handle())?
        .update(cx, |_, w, cx| {
            hover(w, cx, at);
            draw(w, cx);
            click(w, cx, at);
            draw(w, cx);
        })
}
pub(super) fn move_to(reader: Reader, cx: &mut Async, at: Point<Pixels>) -> Result<()> {
    reader
        .update(cx, |_, w, _| w.window_handle())?
        .update(cx, |_, w, cx| {
            hover(w, cx, at);
            draw(w, cx);
        })
}
pub(super) fn drag(w: &mut Window, cx: &mut App, position: Point<Pixels>) {
    w.dispatch_event(
        gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
            position,
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        }),
        cx,
    );
}
pub(super) fn fold_top(reader: Reader, cx: &mut Async) -> Result<()> {
    tap(
        reader,
        cx,
        book_position::test_button(book_position::Probe::Fold)?,
    )?;
    ensure!(
        reader.update(cx, |v, _, cx| v.toolbar_folded
            && v.chrome.toolbar.is_none()
            && v.header(cx) == 36.
            && !v.bars_collapsed(cx))?,
        "未折叠"
    );
    Ok(())
}
fn after_double_click() -> Duration {
    crate::window::reading_bars::multi_click_window() + Duration::from_millis(120)
}

#[test]
#[ignore = "Windows GPUI：独立阅读设置，按实绘分段点击验证 Esc 策略"]
fn reading_escape_settings() -> Result<()> {
    run(async |_, cx| {
        use config::EscapeAction::*;
        show_settings(None, SettingsPage::Reading, None, cx).await;
        let panel = cx
            .update(|cx| {
                cx.windows()
                    .into_iter()
                    .find_map(|w| w.downcast::<SettingsHost>())
            })
            .context("阅读设置")?;
        let handle = panel.update(cx, |_, w, _| w.window_handle())?;
        for action in [CloseWindow, CloseTabOrWindow] {
            handle.update(cx, |_, w, cx| draw(w, cx))?;
            let pos = POS
                .with_borrow(|p| p.get(&(usize::MAX - 1 - action as usize)).copied())
                .context("Esc 分段")?;
            handle.update(cx, |_, w, cx| {
                hover(w, cx, pos);
                draw(w, cx);
                click(w, cx, pos);
            })?;
            ensure!(
                cx.update(|cx| app(cx).config.escape_action == action),
                "{action:?} {pos:?}"
            );
        }
        Ok(())
    })
}
async fn double_click_actual(
    reader: Reader,
    id: TabId,
    middle: Point<Pixels>,
    cx: &mut Async,
) -> Result<()> {
    let handle = reader.update(cx, |_, w, _| w.window_handle())?;
    handle.update(cx, |_, w, cx| {
        hover(w, cx, middle);
        draw(w, cx);
        click(w, cx, middle);
        draw(w, cx);
        press(w, cx, middle, MouseButton::Left, 2);
        release(w, cx, middle, 2);
        draw(w, cx);
    })?;
    ensure!(
        reader.update(cx, |v, _, cx| !v.tools_visible()
            && tab(cx, id).picture_zoom_active(Cmd::Zoom(1.)))?,
        "双击未到实际大小"
    );
    cx.background_executor().timer(after_double_click()).await;
    ensure!(
        reader.update(cx, |v, _, _| !v.tools_visible())?,
        "双击误开栏"
    );
    Ok(())
}
#[test]
#[ignore = "Windows GPUI：SVG 共享双击保护，轻量浮栏不改源码模式"]
fn reading_svg_tools() -> Result<()> {
    run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("view.svg");
        std::fs::write(
            &path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="900" height="600"><rect width="900" height="600" fill="navy"/></svg>"#,
        )?;
        let file = Rc::new(RefCell::new(TextFile::load(Some(path))?));
        let id = reader.update(cx, |v, w, cx| {
            v.add_text(file, true, false, None, w, cx);
            v.nav.reading().unwrap()
        })?;
        show(reader, cx).await?;
        key(reader, cx, "ctrl-shift-f11")?;
        mode(reader, cx, true).await?;
        until(reader, cx, "SVG 适应窗口", |_, _, cx| {
            tab(cx, id).picture_zoom_active(Cmd::Fit(false)) && tab(cx, id).camera_factor() > 0.
        })
        .await?;
        let b = reader.update(cx, |v, _, _| v.chrome.content.bounds())?;
        double_click_actual(reader, id, b.center(), cx).await?;
        move_to(reader, cx, point(b.center().x, b.bottom() - px(1.)))?;
        tap(reader, cx, tools_point()?)?;
        ensure!(reader.update(cx, |v, _, cx| v.tools_visible()
            && v.full_bar_live(id)
            && v.chrome.title.h == 0.
            && tab(cx, id).mode() == ViewMode::Reading)?);
        key(reader, cx, "escape")?;
        mode(reader, cx, false).await?;
        ensure!(reader.update(cx, |v, _, _| v.nav.reading() == Some(id))?);
        Ok(())
    })
}

#[test]
#[ignore = "Windows GPUI：上下栏、手势、图组、进度条和右键菜单"]
fn reading_picture_tools() -> Result<()> {
    run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let mut files = vec![];
        for i in 0..3 {
            let p = tmp.path().join(format!("frame{i}.png"));
            image::RgbaImage::from_pixel(640, 440, image::Rgba([36, 120, 170 + i * 30, 255]))
                .save(&p)?;
            files.push(p.to_string_lossy().into_owned());
        }
        let (id, handle) = reader.update(cx, |v, w, cx| -> Result<_> {
            v.open_gallery(files, 1, w, cx)?;
            Ok((v.nav.reading().unwrap(), w.window_handle()))
        })??;
        show(reader, cx).await?;
        until(reader, cx, "图片", |v, _, cx| {
            v.chrome.toolbar.is_some() && tab(cx, id).picture().unwrap().aspect().is_some()
        })
        .await?;
        let title = reader.update(cx, |v, _, _| v.chrome.title.bounds())?;
        let x = title.center().x;
        for start in [title.left() + px(1.), title.right() - px(1.), x] {
            fold_top(reader, cx)?;
            move_to(reader, cx, point(start, title.bottom() - px(1.)))?;
            ensure!(!reader.update(cx, |v, _, _| v.handle_shown(None))?);
            move_to(reader, cx, point(start, title.bottom() + px(35.)))?;
            ensure!(
                reader.update(cx, |v, _, _| v.handle_shown(None))?,
                "顶部 {start:?}"
            );
            move_to(reader, cx, point(x, title.bottom() + px(70.)))?;
            ensure!(reader.update(cx, |v, _, _| v.handle_shown(None))?);
            tap(reader, cx, point(x, title.bottom() + px(26.)))?;
            ensure!(
                reader.update(cx, |v, _, _| !v.toolbar_folded
                    && v.chrome.toolbar.is_some())?,
                "顶部把手"
            );
        }
        fold_top(reader, cx)?;
        handle.update(cx, |_, w, cx| {
            press(w, cx, point(x, px(255.)), MouseButton::Right, 1);
            draw(w, cx);
        })?;
        reader.update(cx, |v, w, cx| v.test_toolbar_menu(w, cx))?;
        ensure!(reader.update(cx, |v, _, cx| !v.toolbar_folded
            && v.preferences(cx).toolbar == BarPolicy::Default)?);
        key(reader, cx, "ctrl-shift-f11")?;
        mode(reader, cx, true).await?;
        let dim = reader.update(cx, |_, w, _| w.viewport_size())?;
        let middle = point(dim.width / 2., dim.height / 2.);
        let edge = point(middle.x, dim.height - px(1.));
        move_to(reader, cx, edge)?;
        ensure!(
            reader.update(cx, |v, _, cx| v.hud_interactive(id, cx)
                && v.chrome.reader.bottom == 0.
                && v.preferences(cx).pictures.classic_bar)?,
            "全屏悬浮栏"
        );
        let track = reader
            .update(cx, |v, _, _| v.tracks.geometry(0))?
            .context("进度条")?
            .track;
        ensure!((track.center().x - middle.x).abs() < px(2.));
        handle.update(cx, |_, w, cx| {
            hover(w, cx, track.center());
            draw(w, cx);
            press(w, cx, track.center(), MouseButton::Left, 1);
            drag(w, cx, point(track.right(), middle.y));
            draw(w, cx);
        })?;
        ensure!(reader.update(cx, |v, _, cx| v.hud_interactive(id, cx)
            && matches!(v.drag, Some(Drag::Picture(picture::Grab::Strip(..)))))?);
        handle.update(cx, |_, w, cx| {
            release(w, cx, point(track.right(), middle.y), 1)
        })?;
        until(reader, cx, "拖到末图", |_, _, cx| {
            tab(cx, id).picture().unwrap().index == 2
        })
        .await?;
        reader.update(cx, |_, _, cx| {
            Preference::FullscreenHover.apply(state(cx), None)
        })??;
        move_to(reader, cx, middle)?;
        move_to(reader, cx, edge)?;
        ensure!(reader.update(cx, |v, _, _| v.full_bar_alpha(id) == 0.)?);
        tap(reader, cx, point(px(28.), middle.y))?;
        until(reader, cx, "左箭头", |_, _, cx| {
            tab(cx, id).picture().unwrap().index == 1
        })
        .await?;
        tap(reader, cx, point(dim.width - px(28.), middle.y))?;
        until(reader, cx, "右箭头", |_, _, cx| {
            tab(cx, id).picture().unwrap().index == 2
                && tab(cx, id).picture().unwrap().aspect().is_some()
        })
        .await?;
        double_click_actual(reader, id, middle, cx).await?;
        handle.update(cx, |_, w, cx| {
            press(w, cx, middle, MouseButton::Left, 1);
            drag(w, cx, middle + point(px(30.), px(0.)));
            drag(w, cx, middle);
            release(w, cx, middle, 1);
        })?;
        cx.background_executor().timer(after_double_click()).await;
        ensure!(
            reader.update(cx, |v, _, _| !v.tools_visible())?,
            "拖回起点误开栏"
        );
        tap(reader, cx, middle)?;
        until(reader, cx, "单击打开", |v, _, cx| {
            v.tools_visible() && v.hud_interactive(id, cx) && v.chrome.title.h == 0.
        })
        .await?;
        if std::env::var_os("ASAKO_IMMERSIVE_REVIEW").is_some() {
            reader.update(cx, |_, w, _| w.set_window_title("AsakoReadingToolsReview"))?;
            cx.background_executor().timer(Duration::from_secs(3)).await;
        }
        tap(reader, cx, middle)?;
        until(reader, cx, "再次单击关闭", |v, _, _| {
            !v.tools_visible() && v.full_bar_alpha(id) == 0.
        })
        .await?;
        key(reader, cx, "escape")?;
        mode(reader, cx, false).await?;
        ensure!(reader.update(cx, |v, _, _| v.chrome.reader.bottom == 54.
            && v.nav.reading() == Some(id))?);
        Ok(())
    })
}

#[test]
#[ignore = "Windows GPUI：按 TabId 独立折叠、浮框、翻页、分栏首击"]
fn reading_book_folds() -> Result<()> {
    run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let p = tmp.path().join("卷一.fb2");
        std::fs::write(
            &p,
            format!(
                "<FictionBook><body><section>{}</section></body></FictionBook>",
                "<p>清晨，沿河走过两座桥。</p>".repeat(1500)
            ),
        )?;
        let file = Rc::new(RefCell::new(TextFile::book(p, tmp.path())?));
        let open = |cx: &mut Async| {
            reader.update(cx, |v, w, cx| {
                v.add_text(file.clone(), true, false, None, w, cx);
                v.nav.reading().unwrap()
            })
        };
        let a = open(cx)?;
        show(reader, cx).await?;
        let rect = reader.update(cx, |v, _, _| v.chrome.content.bounds())?;
        move_to(
            reader,
            cx,
            point(rect.left() + px(1.), rect.bottom() - px(2.)),
        )?;
        until(reader, cx, "原生书", |v, _, _| {
            v.chrome.reader.bottom == 0. && POS.with_borrow(|m| m.contains_key(&a))
        })
        .await?;
        let fold = |cx: &mut Async, id| -> Result<()> {
            tap(
                reader,
                cx,
                POS.with_borrow(|m| m.get(&id).copied())
                    .context("底栏收起按钮")?,
            )?;
            ensure!(reader.update(cx, |v, _, _| v.hud_folded(id))?, "未锁定");
            Ok(())
        };
        fold(cx, a)?;
        let r = reader.update(cx, |v, _, _| v.chrome.content.bounds())?;
        ensure!(reader.update(cx, |v, _, _| v.chrome.reader.bottom == 0.)?);
        reader.update(cx, |v, w, cx| {
            v.act(Cmd::BookStep(1), w, cx);
            v.act(Cmd::Scale(1.25), w, cx);
        })?;
        key(reader, cx, "ctrl-g")?;
        ensure!(
            reader.update(cx, |v, _, _| v.editing_page(a, book_position::Host::Float)
                && v.chrome.reader.bottom == 0.)?
        );
        key(reader, cx, "escape")?;
        for start in [r.left() + px(1.), r.right() - px(1.), r.center().x] {
            if !reader.update(cx, |v, _, _| v.hud_folded(a))? {
                fold(cx, a)?;
            }
            move_to(reader, cx, r.center())?;
            ensure!(!reader.update(cx, |v, _, _| v.handle_shown(Some(a)))?);
            move_to(reader, cx, point(start, r.bottom() - px(45.)))?;
            ensure!(
                reader.update(cx, |v, _, _| v.handle_shown(Some(a)))?,
                "底部 {start:?}"
            );
            move_to(reader, cx, point(r.center().x, r.bottom() - px(80.)))?;
            ensure!(reader.update(cx, |v, _, _| v.handle_shown(Some(a)))?);
            tap(reader, cx, point(r.center().x, r.bottom() - px(26.)))?;
            ensure!(reader.update(cx, |v, _, cx| v.chrome.reader.bottom == 0.
                && v.chrome.content.bounds() == rect
                && v.hud_interactive(a, cx))?);
        }
        let b = open(cx)?;
        reader.update(cx, |v, w, cx| v.insert_column(b, 1, false, w, cx))?;
        let pane = |cx: &mut Async, id| {
            reader.update(cx, |v, _, _| {
                v.split.as_ref().unwrap().viewport(id).unwrap()
            })
        };
        let net = |cx: &mut Async, id| {
            reader.update(cx, |v, w, cx| {
                let mut b = v.split.as_ref().unwrap().viewport(id).unwrap();
                b.size.width = px(v.content_width(id, w, cx));
                b
            })
        };
        move_to(reader, cx, point(px(300.), px(300.)))?;
        let before = pane(cx, a)?;
        move_to(
            reader,
            cx,
            point(before.center().x, before.bottom() - px(3.)),
        )?;
        fold(cx, a)?;
        ensure!(
            pane(cx, a)? == before
                && reader.update(cx, |v, _, _| !v.hud_folded(b) && v.nav.reading() == Some(a))?
        );
        reader.update(cx, |v, w, cx| v.focus_pane(b, w, cx))?;
        key(reader, cx, "ctrl-shift-f11")?;
        mode(reader, cx, true).await?;
        let area = net(cx, a)?;
        move_to(reader, cx, point(area.center().x, area.bottom() - px(1.)))?;
        ensure!(reader.update(cx, |v, _, cx| v.hud_interactive(a, cx)
            && v.full_bar_alpha(b) == 0.)?);
        tap(reader, cx, area.center())?;
        until(reader, cx, "非活动栏首击", |v, _, _| {
            v.nav.reading() == Some(a)
                && v.tools_visible()
                && v.full_bar_live(a)
                && !v.full_bar_live(b)
        })
        .await?;
        tap(reader, cx, area.center())?;
        until(reader, cx, "分栏再次单击", |v, _, _| {
            !v.tools_visible() && !v.full_bar_live(a)
        })
        .await?;
        reader.update(cx, |v, w, cx| v.focus_pane(b, w, cx))?;
        let page =
            |cx: &mut Async, id| cx.update(|cx| tab(cx, id).book_position().unwrap().current);
        let old = [page(cx, a), page(cx, b)];
        tap(reader, cx, point(area.right() - px(28.), area.center().y))?;
        until(reader, cx, "原生书下一页", |v, _, cx| {
            v.nav.reading() == Some(a) && tab(cx, a).book_position().unwrap().current == old[0] + 1
        })
        .await?;
        ensure!(page(cx, b) == old[1]);
        tap(reader, cx, point(area.left() + px(28.), area.center().y))?;
        until(reader, cx, "原生书上一页", |_, _, cx| {
            tab(cx, a).book_position().unwrap().current == old[0]
        })
        .await?;
        key(reader, cx, "escape")?;
        mode(reader, cx, false).await?;
        ensure!(reader.update(cx, |v, _, _| v.hud_folded(a) && !v.hud_folded(b))?);
        let area = net(cx, a)?;
        move_to(reader, cx, point(area.center().x, area.bottom() - px(1.)))?;
        tap(reader, cx, point(area.center().x, area.bottom() - px(26.)))?;
        ensure!(reader.update(cx, |v, _, _| !v.hud_folded(a))?);
        reader.update(cx, |v, _, cx| {
            ensure!(v.nav.reading() == Some(a));
            let f = tab_mut(cx, a).flow_mut().unwrap();
            f.anchor = 0;
            f.head = 3;
            Ok::<_, anyhow::Error>(())
        })??;
        key(reader, cx, "escape")?;
        ensure!(reader.update(cx, |v, _, cx| v.split.is_some()
            && v.nav.reading() == Some(a)
            && tab(cx, a).flow().unwrap().range().is_empty())?);
        key(reader, cx, "escape")?;
        ensure!(reader.update(cx, |v, _, cx| v.split.is_none()
            && v.nav.tabs == [b]
            && v.nav.reading() == Some(b)
            && !app(cx).sessions.contains_key(&a))?);
        // 再开同一本书，只在首次挂入时读取磁盘重载后的底栏偏好。
        reader.update(cx, |v, _, cx| -> Result<()> {
            ensure!(!v.preferences(cx).ebook_hud_folded);
            v.fold_reader(cx);
            let path = tmp.path().join("settings.toml");
            state(cx).config.save(&path)?;
            state(cx).config = AppConfig::load(&path)?;
            Ok(())
        })??;
        let c = open(cx)?;
        ensure!(reader.update(cx, |v, _, cx| v.hud_folded(c)
            && v.preferences(cx).ebook_hud_folded)?);
        Ok(())
    })
}

#[test]
#[ignore = "Windows GPUI：选区、编辑、主页与 Esc 关签/关窗优先级"]
fn reading_documents_escape() -> Result<()> {
    run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("Reader.md");
        std::fs::write(&path, "# Title\n\nA short paragraph.")?;
        let file = Rc::new(RefCell::new(TextFile::load(Some(path))?));
        let (id, handle) = reader.update(cx, |v, w, cx| {
            v.add_text(file.clone(), true, false, None, w, cx);
            (v.nav.reading().unwrap(), w.window_handle())
        })?;
        show(reader, cx).await?;
        let esc = |cx: &mut Async| key(reader, cx, "escape");
        key(reader, cx, "alt-home")?;
        ensure!(reader.update(cx, |v, _, cx| v.nav.home_overlay(cx))?);
        esc(cx)?;
        ensure!(reader.update(cx, |v, _, _| v.nav.reading() == Some(id))?);
        key(reader, cx, "ctrl-t")?;
        ensure!(reader.update(cx, |v, _, cx| v.nav.home && !v.nav.home_overlay(cx))?);
        esc(cx)?;
        ensure!(reader.update(cx, |v, _, _| v.nav.tabs == [id]
            && v.nav.reading() == Some(id))?);
        let home = reader.update(cx, |v, w, cx| {
            v.act(Cmd::NewHome, w, cx);
            let home = v.nav.active.unwrap();
            v.activate(id, w, cx);
            let s = tab_mut(cx, id).text_mut().unwrap();
            s.flow.head = 6;
            s.flow.anchor = 2;
            home
        })?;
        key(reader, cx, "ctrl-f")?;
        esc(cx)?;
        ensure!(reader.update(cx, |v, _, cx| !v.find_open(cx)
            && tab(cx, id).selection() == "Titl")?);
        esc(cx)?;
        ensure!(reader.update(cx, |v, _, cx| v.nav.reading() == Some(id)
            && tab(cx, id).selection().is_empty())?);
        reader.update(cx, |_, _, cx| {
            let s = tab_mut(cx, id).text_mut().unwrap();
            s.bind_inline(&file.borrow());
            s.flow.marked = Some(2..6);
        })?;
        esc(cx)?;
        ensure!(cx.update(|cx| tab(cx, id).text().unwrap().inline.is_some()));
        cx.update(|cx| tab_mut(cx, id).flow_mut().unwrap().marked = None);
        esc(cx)?;
        ensure!(cx.update(|cx| !tab(cx, id).text().unwrap().editable()));
        key(reader, cx, "ctrl-e")?;
        ensure!(cx.update(|cx| tab(cx, id).mode() == ViewMode::Source));
        esc(cx)?;
        ensure!(cx.update(|cx| tab(cx, id).mode() == ViewMode::Reading));
        reader.update(cx, |v, _, _| {
            v.clean = true;
            v.transferring = Some(id);
        })?;
        esc(cx)?;
        ensure!(reader.update(cx, |v, _, _| v.clean && v.nav.reading() == Some(id))?);
        reader.update(cx, |v, _, _| v.transferring = None)?;
        esc(cx)?;
        ensure!(reader.update(cx, |v, _, _| !v.clean && v.nav.reading() == Some(id))?);
        file.borrow_mut().buf.replace(0..0, "Unsaved ");
        esc(cx)?;
        ensure!(reader.update(cx, |v, _, _| v.closing.is_some()
            && v.nav.reading() == Some(id))?);
        let held = |cx: &mut Async| {
            handle.update(cx, |_, w, cx| {
                w.dispatch_event(
                    gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("escape").unwrap(),
                        is_held: true,
                        prefer_character_input: false,
                    }),
                    cx,
                );
            })
        };
        held(cx)?;
        ensure!(reader.update(cx, |v, _, _| v.closing.is_some())?);
        esc(cx)?;
        ensure!(file.borrow().is_dirty() && reader.update(cx, |v, _, _| v.closing.is_none())?);
        key(reader, cx, "ctrl-z")?;
        ensure!(!file.borrow().is_dirty());
        esc(cx)?;
        held(cx)?;
        ensure!(reader.update(cx, |v, _, _| v.nav.home && v.nav.tabs == [home])?);
        let blank = cx.update(|cx| open_window(None, None, false, cx)).await?;
        show(blank, cx).await?;
        key(blank, cx, "escape")?;
        ensure!(blank.update(cx, |_, _, _| ()).is_err());
        let _keep = cx.update(|cx| open_window(None, None, false, cx)).await?;
        esc(cx)?;
        ensure!(reader.update(cx, |_, _, _| ()).is_err());
        Ok(())
    })
}

#[test]
#[ignore = "Windows GPUI：看图 Esc、未保存取消、多窗隔离、最后窗口关闭到托盘"]
fn reading_picture_escape() -> Result<()> {
    run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let p = tmp.path().join("local.png");
        image::RgbaImage::new(260, 220).save(&p)?;
        let add = |r: Reader, cx: &mut Async| {
            r.update(cx, |v, w, cx| {
                v.add_picture(p.clone(), true, false, None, w, cx);
                v.nav.reading().unwrap()
            })
        };
        let a = add(reader, cx)?;
        show(reader, cx).await?;
        let b = add(reader, cx)?;
        key(reader, cx, "escape")?;
        ensure!(reader.update(cx, |v, _, _| v.nav.reading() == Some(a)
            && !v.nav.tabs.contains(&b))?);
        let second = cx.update(|cx| open_window(None, None, false, cx)).await?;
        let c = add(second, cx)?;
        show(second, cx).await?;
        key(second, cx, "escape")?;
        ensure!(
            second.update(cx, |_, _, _| ()).is_err()
                && reader.update(cx, |v, _, _| v.nav.reading() == Some(a))?,
            "最后一签未关窗或串窗 {c}"
        );
        let other = cx.update(|cx| open_window(None, None, false, cx)).await?;
        let draft = Rc::new(RefCell::new(TextFile::draft("demo.md".into())?));
        draft.borrow_mut().buf.replace(0..0, "未保存");
        reader.update(cx, |v, w, cx| {
            v.add_text(draft.clone(), true, false, None, w, cx);
            v.activate(a, w, cx);
            state(cx).config.escape_action = config::EscapeAction::CloseWindow;
        })?;
        key(reader, cx, "escape")?;
        ensure!(reader.update(cx, |v, _, _| v.closing.is_some() && v.nav.tabs.len() == 2)?);
        key(reader, cx, "escape")?;
        ensure!(
            reader.update(cx, |v, _, _| v.closing.is_none()
                && v.nav.reading() == Some(a))?
                && draft.borrow().is_dirty()
        );
        add(other, cx)?;
        add(other, cx)?;
        key(other, cx, "escape")?;
        ensure!(
            other.update(cx, |_, _, _| ()).is_err()
                && reader.update(cx, |v, _, _| v.nav.tabs.len() == 2)?
        );
        reader.update(cx, |v, w, cx| {
            let text = *v.nav.tabs.iter().find(|i| **i != a).unwrap();
            v.remove_confirmed(text, false, w, cx);
            state(cx).config.close_to_tray = true;
            tray::TEST_READY.set(true);
        })?;
        key(reader, cx, "escape")?;
        until(reader, cx, "托盘隐藏", |v, w, _| {
            v.parked && v.nav.tabs.is_empty() && tray::hidden(w)
        })
        .await?;
        tray::TEST_READY.set(false);
        Ok(())
    })
}

#[test]
#[ignore = "Windows GPUI：正文选择、清除选区、编辑、滚动与单击"]
fn reading_text_gestures() -> Result<()> {
    run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("text.md");
        std::fs::write(
            &path,
            "山不在高，有仙则名。水不在深，有龙则灵。\n\n".repeat(240),
        )?;
        let file = Rc::new(RefCell::new(TextFile::load(Some(path))?));
        let (id, h) = reader.update(cx, |v, w, cx| {
            v.add_text(file, true, false, None, w, cx);
            (v.nav.reading().unwrap(), w.window_handle())
        })?;
        show(reader, cx).await?;
        key(reader, cx, "ctrl-shift-f11")?;
        mode(reader, cx, true).await?;
        let glyph = |cx: &mut Async| -> Result<_> {
            h.update(cx, |_, w, cx| {
                draw(w, cx);
                draw(w, cx);
            })?;
            cx.update(|cx| {
                let f = tab(cx, id).flow().unwrap();
                f.geometry
                    .borrow()
                    .iter()
                    .find(|h| h.origin.y > px(120.) && h.line.unwrapped_layout.width > px(120.))
                    .map(|hit| hit.origin + point(px(10.), hit.height / 2.))
                    .context("正文行")
            })
        };
        let p = glyph(cx)?;
        let quiet = async |cx: &mut Async| -> Result<()> {
            cx.background_executor().timer(after_double_click()).await;
            ensure!(reader.update(cx, |v, _, _| !v.tools_visible())?);
            Ok(())
        };
        h.update(cx, |_, w, cx| {
            hover(w, cx, p);
            press(w, cx, p, MouseButton::Left, 1);
            let end = p + point(px(95.), px(0.));
            drag(w, cx, end);
            release(w, cx, end, 1);
            draw(w, cx);
        })?;
        ensure!(cx.update(|cx| !tab(cx, id).selection().is_empty()), "拖选");
        quiet(cx).await?;
        tap(reader, cx, p)?;
        ensure!(
            cx.update(|cx| tab(cx, id).selection().is_empty()),
            "清除选区"
        );
        quiet(cx).await?;
        let b = reader.update(cx, |v, _, _| v.chrome.content.bounds())?;
        tap(reader, cx, point(b.right() - px(28.), b.center().y))?;
        ensure!(
            cx.update(|cx| tab(cx, id)
                .flow()
                .unwrap()
                .list
                .logical_scroll_top()
                .item_ix
                > 0),
            "流式翻屏"
        );
        reader.update(cx, |v, w, cx| v.act(Cmd::Mode, w, cx))?;
        let at = glyph(cx)?;
        ensure!(cx.update(|cx| tab(cx, id).mode() == ViewMode::Source));
        tap(reader, cx, at)?;
        quiet(cx).await?;
        reader.update(cx, |v, w, cx| v.act(Cmd::Mode, w, cx))?;
        let at = glyph(cx)?;
        tap(reader, cx, at)?;
        until(reader, cx, "普通正文单击", |v, _, _| {
            v.tools_visible() && v.chrome.title.h == 0.
        })
        .await?;
        Ok(())
    })
}

/// 用真实窗口验证布局和点击：不模拟菜单状态、不把同一个高度公式当断言。
#[test]
#[ignore = "Windows GPUI：Markdown 格式栏、状态行、列表输入、跨栏焦点"]
fn markdown_writing_chrome() -> Result<()> {
    run(async |reader, cx| {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("雨后散步.md");
        let body = "## 雨后的街道\n\n从巷口往南走，石阶刚刚被雨水洗过。树梢的叶子把最后几滴雨送进青色的伞面，街边那间小店才拉开卷帘门。沿着石板路继续向前，过了桥，就能看见旧书店的灯光。\n\n> 风把一页书翻到了春天。\n\n- [x] 整理照片\n- [ ] 写完序言\n\n### 沿河走\n\n试试 **加粗**、`inline code` 和 [链接](https://example.org)。\n\n```text\n- literal\n```\n";
        std::fs::write(&path, body)?;
        let file = Rc::new(RefCell::new(TextFile::load(Some(path))?));
        let (id, handle) = reader.update(cx, |v, w, cx| {
            v.add_text(file.clone(), true, false, None, w, cx);
            (v.nav.reading().unwrap(), w.window_handle())
        })?;
        show(reader, cx).await?;
        reader.update(cx, |_, w, _| w.resize(size(px(1160.), px(770.))))?;
        until(reader, cx, "写作宽窗", |v, w, _| {
            v.chrome.title.w == f32::from(w.viewport_size().width) && v.chrome.title.w >= 960.
        })
        .await?;
        let paint = |cx: &mut Async| {
            handle.update(cx, |_, w, cx| {
                draw(w, cx);
                draw(w, cx)
            })
        };
        let viewport =
            |cx: &mut Async| cx.update(|cx| tab(cx, id).flow().unwrap().list.viewport_bounds());
        paint(cx)?;
        let chrome = reader.update(cx, |v, _, _| v.chrome)?;
        ensure!(chrome.reader.top == 34. && chrome.reader.bottom == 26.);
        let view = viewport(cx);
        ensure!(
            view == chrome.reader.actual.bounds(),
            "列表实际框 {view:?} / {:?}",
            chrome.reader.actual
        );
        let bold = POS
            .with_borrow(|m| m.get(&id).copied())
            .context("未绘制 Markdown 格式条")?;
        tap(reader, cx, bold - point(px(55.), px(0.)))?;
        ensure!(
            reader.update(cx, |v, _, cx| v.format_panel(id, cx).is_some())?,
            "标题菜单"
        );
        key(reader, cx, "escape")?;
        ensure!(reader.update(cx, |v, _, cx| v.format_panel(id, cx).is_none())?);
        let encoding = reader.update(cx, |v, _, _| v.encoding_anchor.get())?;
        ensure!(encoding.top() >= view.bottom() && encoding.size.width > px(50.));
        tap(reader, cx, encoding.center())?;
        ensure!(reader.update(cx, |v, _, _| v.modal
            == Modal::EncodingMenu(EncodingMode::Convert))?);
        key(reader, cx, "escape")?;
        tap(
            reader,
            cx,
            point(encoding.right() + px(24.), encoding.center().y),
        )?;
        ensure!(reader.update(cx, |v, _, _| v.modal == Modal::Presets)?);
        key(reader, cx, "escape")?;
        key(reader, cx, "ctrl-e")?;
        paint(cx)?;
        let (left, inner) = cx.update(|cx| {
            let f = tab(cx, id).flow().unwrap();
            (f.text_left, f.text_width)
        });
        ensure!(
            inner <= 840. && (left * 2. + inner - f32::from(view.size.width)).abs() <= 1.,
            "写作列应居中 {left}+{inner} / {view:?}"
        );
        key(reader, cx, "alt-z")?;
        paint(cx)?;
        ensure!(
            cx.update(|cx| tab(cx, id).flow().unwrap().text_width > inner),
            "关闭换行应铺开"
        );
        key(reader, cx, "alt-z")?;
        reader.update(cx, |v, w, cx| v.act(Cmd::Fit(true), w, cx))?;
        paint(cx)?;
        ensure!(
            cx.update(|cx| tab(cx, id).flow().unwrap().text_width > inner),
            "适宽应铺开"
        );
        reader.update(cx, |v, w, cx| v.act(Cmd::Zoom(1.), w, cx))?;
        let literal = body.find("- literal").unwrap() + "- literal".len();
        let task = body.find("整理照片").unwrap() + "整理照片".len();
        let locate = |cx: &mut Async, n| {
            cx.update(|cx| tab_mut(cx, id).flow_mut().unwrap().move_to(n, false))
        };
        locate(cx, task);
        paint(cx)?;
        // 顶栏最右箭头只折叠当前标签，输入与撤销均不能将它重新展开。
        tap(
            reader,
            cx,
            book_position::test_button(book_position::Probe::FormatFold)?,
        )?;
        let folded = viewport(cx);
        ensure!(
            folded.top() == view.top() - px(34.) && folded.bottom() == view.bottom(),
            "折叠 {folded:?}"
        );
        key(reader, cx, "enter")?;
        ensure!(file.borrow().buf.text()[task..].starts_with("\n- [ ] "));
        key(reader, cx, "enter")?;
        ensure!(file.borrow().buf.text()[task..].starts_with("\n\n- [ ] 写完序言"));
        key(reader, cx, "ctrl-z")?;
        key(reader, cx, "ctrl-z")?;
        ensure!(file.borrow().buf.text() == body);
        for (n, k) in [(task, "shift-enter"), (literal, "enter")] {
            locate(cx, n);
            key(reader, cx, k)?;
            ensure!(file.borrow().buf.text()[n..].starts_with("\n\n"));
            key(reader, cx, "ctrl-z")?;
        }
        key(reader, cx, "ctrl-b")?;
        ensure!(file.borrow().buf.text().contains("****"));
        key(reader, cx, "ctrl-z")?;
        paint(cx)?;
        ensure!(viewport(cx) == folded && !file.borrow().is_dirty());
        tap(
            reader,
            cx,
            book_position::test_button(book_position::Probe::FormatOpen)?,
        )?;
        ensure!(viewport(cx) == view, "主栏恢复格式条");
        key(reader, cx, "f11")?;
        paint(cx)?;
        ensure!(reader.update(cx, |v, _, _| v.chrome.reader.top == 0.
            && v.chrome.reader.bottom == 0.)?);
        key(reader, cx, "f11")?;
        paint(cx)?;
        ensure!(viewport(cx) == view);
        key(reader, cx, "f10")?;
        until(reader, cx, "进入纯内容", |v, _, _| {
            v.frame.bare
                && !v.frame.moving()
                && v.chrome.reader.top == 0.
                && v.chrome.reader.bottom == 0.
        })
        .await?;
        key(reader, cx, "f10")?;
        until(reader, cx, "恢复格式条", |v, _, _| {
            !v.frame.bare
                && !v.frame.moving()
                && v.chrome.reader.top == 34.
                && v.chrome.reader.bottom == 26.
        })
        .await?;
        paint(cx)?;
        // 主栏也单独收起时，点击靠右的正文把手，不借用主栏中央热区。
        tap(
            reader,
            cx,
            book_position::test_button(book_position::Probe::FormatFold)?,
        )?;
        fold_top(reader, cx)?;
        let b = viewport(cx);
        tap(
            reader,
            cx,
            book_position::test_button(book_position::Probe::FormatOpen)?,
        )?;
        ensure!(viewport(cx).top() == b.top() + px(34.));
        reader.update(cx, |v, _, cx| {
            v.toolbar_folded = false;
            cx.notify();
        })?;
        paint(cx)?;
        // 验证界面最大缩放时，两行实际高度与预算相符，编码按钮仍在净高内。
        key(reader, cx, "ctrl-e")?;
        reader.update(cx, |_, _, cx| {
            state(cx).config.ui_font_scale = 1.4;
            choose_mode(&mut state(cx).config, None, Some(true)).unwrap();
            cx.notify();
        })?;
        paint(cx)?;
        let enlarged = reader.update(cx, |v, _, _| v.chrome)?;
        ensure!(enlarged.reader.top >= 42. && enlarged.reader.bottom >= 34.);
        let anchor = reader.update(cx, |v, _, _| v.encoding_anchor.get())?;
        ensure!(
            anchor.top() >= viewport(cx).bottom() && anchor.bottom() <= px(enlarged.spec.height)
        );
        ensure!(viewport(cx) == enlarged.reader.actual.bounds());
        key(reader, cx, "ctrl-e")?;
        reader.update(cx, |_, _, cx| {
            state(cx).config.ui_font_scale = 1.;
            cx.notify();
        })?;
        paint(cx)?;
        let path = dir.path().join("对照.txt");
        std::fs::write(&path, "对照文本")?;
        let other = Rc::new(RefCell::new(TextFile::load(Some(path))?));
        let txt = reader.update(cx, |v, w, cx| {
            v.add_text(other, true, false, None, w, cx);
            let txt = v.nav.reading().unwrap();
            v.insert_column(id, 1, false, w, cx);
            v.focus_pane(txt, w, cx);
            txt
        })?;
        paint(cx)?;
        let first = viewport(cx);
        let plain = cx.update(|cx| tab(cx, txt).flow().unwrap().list.viewport_bounds());
        ensure!(first.top() == plain.top() + px(34.) && first.bottom() == plain.bottom());
        // 非活动栏点击格式键：焦点转移后，命令仍须落到原来那份 Markdown。
        let start = body.find("雨后").unwrap();
        cx.update(|cx| {
            let flow = tab_mut(cx, id).flow_mut().unwrap();
            flow.move_to(start, false);
            flow.move_to(start + "雨后".len(), true);
        });
        paint(cx)?;
        // H 后的 B 是第二个命令，使用与分栏宽度匹配的实绘按钮探针。
        let bold = POS
            .with_borrow(|m| m.get(&id).copied())
            .context("粗体按钮未绘制")?;
        tap(reader, cx, bold)?;
        ensure!(reader.update(cx, |v, _, _| v.nav.reading() == Some(id))? && viewport(cx) == first);
        ensure!(file.borrow().buf.text().contains("**雨后**"));
        Ok(())
    })
}

/// 通过生产序列化重建配置，再建另一扇 GPUI 窗口。原来的两个同文件视图仍在，
/// 这样既能看首帧，也能检查新窗口的选择有没有反向改动旧签。
#[test]
#[ignore = "Windows GPUI：重启初值、按钮独立性、同文分栏和右键展开"]
fn panel_memory_roundtrip() -> Result<()> {
    use book_position::{Probe::*, clear_probes, test_button};
    run(async |reader, cx| {
        let dir = tempfile::tempdir()?;
        let settings = dir.path().join("settings.toml");
        let path = dir.path().join("书签.md");
        std::fs::write(&path, "# 书签\n\n河岸的第一片叶子。")?;
        let file = Rc::new(RefCell::new(TextFile::load(Some(path))?));
        let (a, b, handle) = reader.update(cx, |v, w, cx| {
            v.add_text(file.clone(), true, false, None, w, cx);
            let a = v.nav.reading().unwrap();
            v.add_text(file.clone(), true, false, None, w, cx);
            (a, v.nav.reading().unwrap(), w.window_handle())
        })?;
        show(reader, cx).await?;
        handle.update(cx, |_, w, cx| draw(w, cx))?;
        tap(reader, cx, test_button(FormatFold)?)?;
        ensure!(
            reader.update(cx, |v, _, cx| !tab(cx, a).text().unwrap().format_folded
                && tab(cx, b).text().unwrap().format_folded
                && v.preferences(cx).markdown_format_folded
                && v.toolbar_page(1100., cx).is_none())?
        );
        ensure!(
            test_button(FormatOpen)?.x < test_button(Rail)?.x
                && test_button(Rail)?.x < test_button(Fold)?.x
        );
        reader.update(cx, |v, w, cx| v.act(Cmd::Tree, w, cx))?;
        fold_top(reader, cx)?;
        reader.update(cx, |v, _, cx| -> Result<()> {
            let a = state(cx);
            a.config.restore_reading_position = false;
            a.config.keep_open_files = false;
            Preference::ToolbarCollapseButton.apply(a, None)?;
            ensure!(a.config.show_hud_collapse_button);
            a.config.save(&settings)?;
            a.config = AppConfig::load(&settings)?;
            ensure!(
                v.toolbar_folded && v.side && a.config.sidebar_panel == config::SidebarPanel::Files
            );
            Ok(())
        })??;
        let new = cx.update(|cx| open_window(None, None, false, cx)).await?;
        let (id, handle) = new.update(cx, |v, w, cx| {
            v.add_text(file.clone(), true, false, None, w, cx);
            (v.nav.reading().unwrap(), w.window_handle())
        })?;
        clear_probes();
        handle.update(cx, |_, w, cx| draw(w, cx))?;
        ensure!(
            new.update(cx, |v, _, cx| v.toolbar_progress(false, cx) == 0.
                && v.chrome.toolbar.is_none()
                && v.chrome.reader.top == 0.
                && tab(cx, id).text().unwrap().format_open.value() == 0.
                && v.side
                && v.drawer == tree::DRAWER)?,
            "重载后首帧露出了已收起的栏"
        );
        // 关闭收起按钮不影响正文里的格式恢复键。Hidden 再切回默认也不能自动展开。
        tap(new, cx, test_button(FormatOpen)?)?;
        new.update(cx, |v, w, cx| v.act(Cmd::Toolbar(BarPolicy::Hidden), w, cx))?;
        handle.update(cx, |_, w, cx| draw(w, cx))?;
        ensure!(new.update(cx, |v, _, cx| v.toolbar_folded
            && v.preferences(cx).toolbar_folded
            && !v.preferences(cx).markdown_format_folded
            && v.chrome.reader.top == 34.)?);
        new.update(cx, |v, w, cx| {
            v.act(Cmd::Toolbar(BarPolicy::Default), w, cx);
            v.act(Cmd::Toolbar(BarPolicy::Default), w, cx);
        })?;
        clear_probes();
        handle.update(cx, |_, w, cx| draw(w, cx))?;
        ensure!(
            test_button(Fold).is_err()
                && test_button(FormatFold).is_err()
                && test_button(Rail).is_ok()
        );
        ensure!(reader.update(cx, |v, _, cx| v.toolbar_folded
            && tab(cx, b).text().unwrap().format_folded
            && !v.preferences(cx).toolbar_folded)?);
        Ok(())
    })
}

#[test]
#[ignore = "Windows GPUI：图集顶栏、RTL、循环、滚轮和经典底栏恢复"]
fn toolbar_gallery_navigation() -> Result<()> {
    use book_position::{Probe::*, clear_probes, test_button};
    use gpui::{PlatformInput, ScrollDelta, ScrollEvent};
    run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let mut files = vec![];
        for i in 0..5 {
            let path = tmp.path().join(format!("{i}.png"));
            image::RgbaImage::from_pixel(240, 360, image::Rgba([40, 112, 144 + i, 255]))
                .save(&path)?;
            files.push(path.to_string_lossy().into_owned());
        }
        let handle = reader.update(cx, |v, w, cx| -> Result<_> {
            v.open_gallery(files[..1].to_vec(), 1, w, cx)?;
            Ok(w.window_handle())
        })??;
        show(reader, cx).await?;
        let paint = |cx: &mut Async| {
            handle.update(cx, |_, w, cx| {
                clear_probes();
                draw(w, cx);
            })
        };
        paint(cx)?;
        let label = |cx: &mut Async| {
            reader.update(cx, |v, w, cx| {
                v.toolbar_page(w.viewport_size().width.into(), cx)
                    .map(|p| p.label())
                    .unwrap_or_default()
            })
        };
        ensure!(label(cx)? == "1 / 1");
        for key in [Left, Right] {
            tap(reader, cx, test_button(key)?)?;
            ensure!(reader.update(cx, |v, _, cx| v.modal == Modal::None
                && !v.toolbar_page(900., cx).unwrap().step(key == Left).2)?);
        }
        let id = reader.update(cx, |v, w, cx| -> Result<_> {
            v.open_gallery(files.clone(), 1, w, cx)?;
            v.act(Cmd::Layout(PageLayoutMode::Double), w, cx);
            v.act(Cmd::Order(SpreadOrder::RightToLeft), w, cx);
            Ok(v.nav.reading().unwrap())
        })??;
        paint(cx)?;
        ensure!(
            reader.update(cx, |v, _, cx| v.toolbar_page(900., cx).unwrap().step(true)
                == (Cmd::Next, tr("下一张"), true))?
        );
        // 右箭头在 RTL 下走上一组，从封面绕到末组；左箭头回封面，不得进入跳页。
        for (key, expected) in [(Right, "4–5 / 5"), (Left, "1 / 5")] {
            tap(reader, cx, test_button(key)?)?;
            ensure!(
                label(cx)? == expected && reader.update(cx, |v, _, _| v.modal == Modal::None)?,
                "图集读数 {}",
                label(cx)?
            );
        }
        let position = test_button(Right)?;
        handle.update(cx, |_, w, cx| {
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
        })?;
        ensure!(label(cx)? == "2–3 / 5", "图集滚轮 {}", label(cx)?);
        tap(reader, cx, test_button(Jump)?)?;
        ensure!(reader.update(cx, |v, _, _| {
            v.editing_page(id, book_position::Host::Toolbar)
        })?);
        key(reader, cx, "escape")?;
        paint(cx)?;
        tap(reader, cx, test_button(PictureFold)?)?;
        reader.update(cx, |v, _, cx| {
            assert!(v.preferences(cx).pictures.classic_bar_folded);
            state(cx).config.pictures.classic_bar = false;
        })?;
        paint(cx)?;
        reader.update(cx, |_, _, cx| state(cx).config.pictures.classic_bar = true)?;
        paint(cx)?;
        ensure!(reader.update(cx, |v, _, cx| v.folded_hud(cx) == Some(id))?);
        // 用工具栏右键菜单实际构造勾选和命令；恢复不应把默认策略改成始终隐藏。
        let at = reader.update(cx, |v, _, _| v.chrome.toolbar.unwrap().bounds().center())?;
        handle.update(cx, |_, w, cx| {
            press(w, cx, at, MouseButton::Right, 1);
            draw(w, cx);
        })?;
        reader.update(cx, |v, w, cx| v.test_reopen_hud(w, cx))?;
        ensure!(reader.update(cx, |v, _, cx| v.folded_hud(cx).is_none()
            && !v.preferences(cx).pictures.classic_bar_folded
            && v.preferences(cx).hud == BarPolicy::Default)?);
        // 设置中再隐藏一次策略，既不清掉折叠，也不能让用户需要点两次右键菜单。
        reader.update(cx, |v, w, cx| {
            v.fold_classic(id, true, cx);
            v.act(Cmd::Hud(BarPolicy::Hidden), w, cx);
        })?;
        ensure!(reader.update(cx, |v, _, cx| !v.hud_visible(cx)
            && v.folded_hud(cx) == Some(id))?);
        // 重绘移除上一次弹层的遮罩，再向工具栏派发第二次右键。
        paint(cx)?;
        handle.update(cx, |_, w, cx| {
            press(w, cx, at, MouseButton::Right, 1);
            draw(w, cx);
        })?;
        reader.update(cx, |v, w, cx| v.test_reopen_hud(w, cx))?;
        ensure!(reader.update(cx, |v, _, cx| v.hud_visible(cx)
            && v.folded_hud(cx).is_none()
            && !v.preferences(cx).pictures.classic_bar_folded)?);
        reader.update(cx, |_, _, cx| {
            Preference::HudCollapseButton.apply(state(cx), None)
        })??;
        paint(cx)?;
        ensure!(test_button(PictureFold).is_err() && test_button(Fold).is_ok());
        // 即使两个收起键都关闭，全屏的临时工具和退出键仍由独立入口控制。
        reader.update(cx, |_, _, cx| {
            Preference::ToolbarCollapseButton.apply(state(cx), None)
        })??;
        key(reader, cx, "ctrl-shift-f11")?;
        mode(reader, cx, true).await?;
        let center = reader.update(cx, |v, _, _| v.chrome.content.bounds().center())?;
        tap(reader, cx, center)?;
        until(reader, cx, "图片全屏工具", |v, _, _| {
            v.tools_visible() && v.full_bar_live(id)
        })
        .await?;
        paint(cx)?;
        ensure!(test_button(PictureFold).is_err());
        tap(reader, cx, test_button(Fold)?)?;
        mode(reader, cx, false).await?;
        ensure!(reader.update(
            cx,
            |v, _, cx| !v.preferences(cx).pictures.classic_bar_folded
                && !v.preferences(cx).toolbar_folded
        )?);
        reader.update(cx, |v, w, cx| v.start_picture_edit(id, w, cx))?;
        ensure!(label(cx)?.is_empty());
        Ok(())
    })
}

/// 生产窗的正常最小宽度较大。单独建一扇低最小宽度的测试窗，仍使用同一个
/// WorkspaceWindow 和 GPUI 布局/命中链，验证真正的缩窗迁移而不是只试宽度公式。
#[test]
#[ignore = "Windows GPUI：临界宽度、箭头退场和跳页草稿迁移"]
fn toolbar_narrow_counter() -> Result<()> {
    use book_position::{Host, Probe::*, clear_probes, test_bounds, test_button};
    run(async |_, cx| {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("短篇.fb2");
        std::fs::write(
            &path,
            format!(
                "<FictionBook><body><section><p>{}</p></section></body></FictionBook>",
                "清晨。".repeat(3200)
            ),
        )?;
        let file = Rc::new(RefCell::new(TextFile::book(path, tmp.path())?));
        let reader = cx
            .update(|cx| {
                cx.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        window_min_size: Some(size(px(240.), px(320.))),
                        ..Default::default()
                    },
                    |w, cx| build_view(w, cx, None, false),
                )
            })
            .await?;
        let (id, handle) = reader.update(cx, |v, w, cx| {
            v.add_text(file, true, false, None, w, cx);
            (v.nav.reading().unwrap(), w.window_handle())
        })?;
        let resize = async |width: f32, cx: &mut Async| -> Result<()> {
            handle.update(cx, |_, w, _| w.resize(size(px(width), px(580.))))?;
            until(reader, cx, "窄窗调整", |_, w, _| {
                (f32::from(w.viewport_size().width) - width).abs() < 1.
            })
            .await?;
            handle.update(cx, |_, w, cx| {
                clear_probes();
                draw(w, cx);
                draw(w, cx);
            })?;
            Ok(())
        };
        resize(350., cx).await?;
        ensure!(reader.update(cx, |v, w, cx| {
            v.toolbar_page(w.viewport_size().width.into(), cx)
                .is_some_and(|p| p.arrows && p.compact)
        })?);
        ensure!(
            test_bounds(Left)?.right() <= test_bounds(Jump)?.left()
                && test_bounds(Jump)?.right() <= test_bounds(Right)?.left()
        );
        tap(reader, cx, test_button(Jump)?)?;
        reader.update(cx, |v, _, _| v.field.set("３５％"))?;
        ensure!(reader.update(cx, |v, _, _| v.editing_page(id, Host::Toolbar))?);
        resize(270., cx).await?;
        ensure!(reader.update(cx, |v, _, _| v.editing_page(id, Host::Float)
            && v.field.value == "３５％")?);
        key(reader, cx, "escape")?;
        handle.update(cx, |_, w, cx| {
            clear_probes();
            draw(w, cx);
        })?;
        ensure!(
            test_button(Left).is_err() && test_button(Right).is_err() && test_button(Rail).is_err()
        );
        tap(reader, cx, test_button(More)?)?;
        ensure!(
            reader.update(cx, |v, _, _| v.test_popup_rail_count())? == 1,
            "溢出菜单应只出现一个缩略图条入口"
        );
        key(reader, cx, "escape")?;
        tap(reader, cx, test_button(Jump)?)?;
        ensure!(reader.update(cx, |v, _, _| v.editing_page(id, Host::Float))?);
        Ok(())
    })
}
