//! 用真实阅读区的点击热区打开灯箱，保持打开状态连续切换昼夜。
//! 排版结果由生产缓存异步送达，不在测试里伪造 Ready 或复用正文图片。
use super::*;
use anyhow::{Context as _, Result, ensure};
use gpui::{WindowAppearance, WindowHandle};
use std::cell::{Cell, RefCell};

thread_local! {
    static BACKGROUND: Cell<Point<Pixels>> = Cell::default();
    static PRESETS: Cell<Point<Pixels>> = Cell::default();
}

pub(super) fn probe(presets: bool) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |b, _, _, _| {
            if presets {
                PRESETS.set(b.center())
            } else {
                BACKGROUND.set(b.center())
            }
        },
    )
    .absolute()
    .inset_0()
}

#[test]
#[ignore = "独立 Windows 真窗、WebView2 和 D3D11"]
fn native_media_roundtrip() -> Result<()> {
    crate::window::native_tests::run(exercise)
}

async fn exercise(reader: WindowHandle<WorkspaceWindow>, cx: &mut gpui::AsyncApp) -> Result<()> {
    use PictureGround::*;
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("灯箱.md");
    std::fs::write(
        tmp.path().join("a.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="120"><path d="M12 83L90 14L150 75L230 22" fill="none" stroke="black" stroke-width="9"/><circle cx="308" cy="60" r="40" fill="white"/></svg>"#,
    )?;
    std::fs::write(
        &path,
        "## 阅读与推演\n\n$$\nS_n=\\sum_{i=1}^{n}i=\\frac{n(n+1)}{2}\n$$\n\n~~~mermaid\nflowchart LR\n A[选择图表] --> B[放大阅读]\n~~~\n\n![透明图](a.svg)\n\n![另一张](a.svg)\n",
    )?;
    let file = Rc::new(RefCell::new(TextFile::load(Some(path))?));
    let (wh, hwnd, id) = reader.update(cx, |v, w, cx| {
        v.add_text(file, true, false, None, w, cx);
        w.resize(size(px(920.), px(730.)));
        w.focus(&v.focus, cx);
        (
            w.window_handle(),
            frame::hwnd(w).unwrap(),
            v.nav.reading().unwrap(),
        )
    })?;
    tray::present(hwnd, true);
    let click = |p, cx: &mut gpui::AsyncApp| wh.update(cx, |_, w, cx| test_input::click(w, cx, p));
    for kind in 0..3 {
        let start = Instant::now();
        let pos = loop {
            let pos = cx.update(|cx| {
                let s = tab(cx, id).text().unwrap();
                s.reading.regions.borrow().iter().find_map(|r| {
                    let Follow::Enlarge(asset) = r.action.as_ref()? else {
                        return None;
                    };
                    let item = match asset.key.source.content {
                        Content::Formula(..) => 0,
                        Content::Diagram(_) => 1,
                        Content::External(..) => 2,
                    };
                    (item == kind && mm::peek(cx, &asset.key)?.is_ok()).then(|| r.bounds.center())
                })
            });
            if let Some(p) = pos {
                break p;
            }
            ensure!(
                start.elapsed() < Duration::from_secs(12),
                "未找到正文热区 {kind}"
            );
            cx.background_executor()
                .timer(Duration::from_millis(30))
                .await;
        };
        click(pos, cx)?;
        // 对同一个 Viewer 依次模拟跟随系统切亮、切暗，最后手动切回亮面。
        for (i, dark) in [false, true, false].into_iter().enumerate() {
            cx.update(|cx| {
                let a = state(cx);
                a.config.follow_system_theme = i < 2;
                a.config.dark_mode = Some(false);
                a.system_appearance = if dark {
                    WindowAppearance::Dark
                } else {
                    WindowAppearance::Light
                };
                a.theme_revision += 1;
                cx.refresh_windows();
            });
            let start = Instant::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(35))
                    .await;
                let visible = reader.update(cx, |_, _, cx| -> Result<bool> {
                    let s = tab(cx, id).text().unwrap();
                    let v = s.reading.viewer.as_ref().context("点击未打开灯箱")?;
                    let t = theme(cx);
                    ensure!(t.is_dark == dark);
                    let expected = v.asset.key.source.on_paper(t.media_paper());
                    let Some(k) = v.shown.borrow().clone() else {
                        return Ok(false);
                    };
                    if k.source != expected {
                        return Ok(false);
                    }
                    let Some(result) = mm::peek(cx, &k) else {
                        return Ok(false);
                    };
                    let ready = result.map_err(anyhow::Error::msg)?;
                    // 等目标缩放档真正送达，再验证按钮与当前主题相符。
                    Ok(kind == 2
                        || ready.image.size(0).width.0 as f32 + 1.
                            >= ready.metrics.width * v.scale.get())
                })??;
                if visible {
                    break;
                }
                ensure!(
                    start.elapsed() < Duration::from_secs(10),
                    "切主题后仍未取得新色版 {kind}/{dark}"
                );
            }
            eprintln!("灯箱 {kind} 明暗={dark} HWND={hwnd:?}");
            // 仅人工复核像素时留出当前帧的截取时间；正常测试不依赖固定的截图延时。
            if std::env::var_os("ASAKOVIEW_TEST_CAPTURE").is_some() {
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
            }
            if kind == 2 {
                for expected in [Transparent, White, Black, Theme] {
                    click(BACKGROUND.get(), cx)?;
                    cx.background_executor()
                        .timer(Duration::from_millis(35))
                        .await;
                    ensure!(cx.update(|cx| viewer(cx, id).is_some_and(|v| v.ground == expected)));
                }
            }
        }
        // 真实点击相邻下拉按钮，键盘切换预设；临时衬底只跟随这一轮看图。
        if kind == 2 {
            let before = cx.update(|cx| app(cx).config.pictures.ground);
            wh.update(cx, |_, w, cx| {
                test_input::draw(w, cx);
                test_input::click(w, cx, PRESETS.get());
                test_input::draw(w, cx);
            })?;
            ensure!(
                reader.update(cx, |v, _, _| matches!(v.modal, Modal::Bars(_)))?,
                "灯箱未打开纸面菜单"
            );
            let key = |key, cx: &mut gpui::AsyncApp| {
                wh.update(cx, |_, w, cx| {
                    test_input::shortcut(w, cx, key);
                    test_input::draw(w, cx);
                })
            };
            for k in ["up", "up", "enter", "right"] {
                key(k, cx)?;
            }
            ensure!(
                cx.update(|cx| viewer(cx, id).is_some_and(|v| v.ground == Paper(PaperId::Green)))
            );
            ensure!(cx.update(|cx| app(cx).config.pictures.ground == before));
            key("escape", cx)?;
            click(pos, cx)?;
            ensure!(cx.update(|cx| viewer(cx, id).is_some_and(|v| v.ground == Theme)));
            key("ctrl-shift-f11", cx)?;
            let start = Instant::now();
            while !reader.update(cx, |v, w, _| v.app_fullscreen() && w.is_fullscreen())? {
                ensure!(start.elapsed() < Duration::from_secs(6), "灯箱全屏超时");
                cx.background_executor()
                    .timer(Duration::from_millis(30))
                    .await;
            }
            let b = cx.update(|cx| tab(cx, id).flow().unwrap().list.viewport_bounds());
            let first = cx.update(|cx| viewer(cx, id).unwrap().asset.raw.start);
            wh.update(cx, |_, w, cx| {
                test_input::hover(w, cx, point(b.center().x, b.bottom() - px(1.)));
                test_input::draw(w, cx);
                let p = point(b.right() - px(28.), b.center().y);
                test_input::hover(w, cx, p);
                test_input::draw(w, cx);
                test_input::click(w, cx, p);
            })?;
            ensure!(reader.update(cx, |v, _, cx| v.full_bar_alpha(id) == 0.
                && viewer(cx, id).is_some_and(|v| v.asset.raw.start != first))?);
            key("escape", cx)?;
            ensure!(reader.update(cx, |v, _, cx| v.app_fullscreen()
                && !tab(cx, id).text().unwrap().reading.viewing())?);
        }
        wh.update(cx, |_, w, cx| test_input::shortcut(w, cx, "escape"))?;
        cx.background_executor()
            .timer(Duration::from_millis(40))
            .await;
        ensure!(cx.update(|cx| !tab(cx, id).text().unwrap().reading.viewing()));
    }
    Ok(())
}
