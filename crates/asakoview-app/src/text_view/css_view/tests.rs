//! 必须单独启动真实 GPUI 消息循环。只写临时文件，不读取用户配置或剪贴板。
use super::*;
use anyhow::{Context as _, Result, ensure};
use std::{cell::RefCell, fs};
#[test]
#[ignore = "独立 GPUI 窗口 + 本机 WebView2"]
fn visual_roundtrip() -> Result<()> {
    let result = Rc::new(RefCell::new(None));
    let done = result.clone();
    gpui_platform::application()
        .with_assets(icons::Assets)
        .run(move |cx| {
            cx.set_global(AppState::new(true));
            state(cx).config.reduce_motion = true;
            let open = open_window(None, None, false, cx);
            cx.spawn(async move |cx| {
                let status = exercise(open, cx).await;
                *done.borrow_mut() = Some(status);
                cx.update(|cx| {
                    AppState::shutdown(cx);
                    cx.quit();
                });
            })
            .detach();
        });
    result.take().context("真窗测试未结束")?
}
async fn settle(file: &SharedFile, cx: &mut gpui::AsyncApp) -> Result<()> {
    let start = Instant::now();
    while !file.borrow().fresh() || file.borrow().saving {
        ensure!(start.elapsed() < Duration::from_secs(12), "解析/保存超时");
        cx.background_executor()
            .timer(Duration::from_millis(15))
            .await;
    }
    Ok(())
}
async fn exercise(
    open: gpui::Task<Result<gpui::WindowHandle<WorkspaceWindow>>>,
    cx: &mut gpui::AsyncApp,
) -> Result<()> {
    let window = open.await?;
    let tmp = tempfile::tempdir()?;
    let svg = tmp.path().join("矢量.svg");
    let html = tmp.path().join("页面.html");
    let css = tmp.path().join("主题.css");
    let xml = r##"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="300">
        <rect x="80" y="30" width="240" height="240" rx="60" fill="#ff9966"/>
        <circle cx="200" cy="150" r="70" fill="white"/></svg>"##;
    let sheet = "/* 主色 */ :root{--tone:#3d7464; --ink:#192833;--paper:#fbfaf7;--rust:#BD6649;} body {margin: 32px; color:var(--tone); background:var(--paper); font:18px Georgia} h1{color:#3d7464} a{color:rgb(102 102 255 / 50%)} .muted{color:#BDC7C7;box-shadow: 0 2px 3px #0003}";
    fs::write(&svg, xml)?;
    fs::write(&css, sheet)?;
    fs::write(
        &html,
        "<!doctype html><link rel=stylesheet href='主题.css'><h1>Morning light</h1><p>Notes from the hills.</p><input>",
    )?;
    let files =
        [svg.clone(), css, html].map(|p| Rc::new(RefCell::new(TextFile::load(Some(p)).unwrap())));
    let (wh, ids) = window.update(cx, |v, w, cx| {
        w.resize(size(px(1150.), px(760.)));
        let ids = files.each_ref().map(|f| {
            v.add_text(f.clone(), true, false, None, w, cx);
            v.nav.reading().unwrap()
        });
        v.activate(ids[0], w, cx);
        w.focus(&v.focus, cx);
        (w.window_handle(), ids)
    })?;
    let [pic, style, web] = ids;
    let frame =
        |cx: &mut gpui::AsyncApp| wh.update(cx, |_, w, cx| test_input::draw(w, cx)).unwrap();
    let key = |s: &'static str, cx: &mut gpui::AsyncApp| {
        wh.update(cx, |_, w, cx| {
            test_input::shortcut(w, cx, s);
            test_input::draw(w, cx);
        })
        .unwrap()
    };
    cx.background_executor()
        .timer(Duration::from_millis(120))
        .await;
    frame(cx);
    window.update(cx, |v, w, cx| {
        assert_eq!(tab(cx, pic).mode(), ViewMode::Reading);
        assert_eq!(v.pane_rail(pic, w, cx).width, 0.);
        let before = (prefs(cx).pictures.minimap, prefs(cx).minimap_rail);
        v.act(Cmd::Minimap, w, cx);
        assert_eq!(
            (prefs(cx).pictures.minimap, prefs(cx).minimap_rail),
            (!before.0, before.1)
        );
        v.act(Cmd::Zoom(16.), w, cx);
    })?;
    frame(cx);
    let start = Instant::now();
    let camera = loop {
        let probe = window.update(cx, |_, _, cx| session(cx, pic).vector.probe())?;
        if probe.2 && probe.0 == 16. {
            break probe;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(5),
            "SVG 局部图未提交 {probe:?}"
        );
        cx.background_executor()
            .timer(Duration::from_millis(25))
            .await;
        frame(cx);
    };
    // 连续改变倍率只走现有纹理和相机。这里量 GPUI 的 CPU 提交时间，不把显卡呈现或屏幕刷新率混进来。
    let mut elapsed = Vec::new();
    for step in 1..=60 {
        let t = Instant::now();
        window.update(cx, |v, w, cx| {
            v.act(Cmd::Zoom(4. + step as f64 * 0.2), w, cx)
        })?;
        frame(cx);
        elapsed.push(t.elapsed());
    }
    elapsed.sort();
    eprintln!(
        "SVG 400%–1600% GPUI CPU p50 {:?} p95 {:?}",
        elapsed[30], elapsed[56]
    );
    let old = files[0].borrow().preview.svg.clone().unwrap();
    key("ctrl-e", cx);
    window.update(cx, |v, w, cx| {
        assert_eq!(tab(cx, pic).mode(), ViewMode::Source);
        assert!(v.pane_rail(pic, w, cx).width >= 12.);
        let before = (prefs(cx).pictures.minimap, prefs(cx).minimap_rail);
        v.act(Cmd::Minimap, w, cx);
        assert_eq!(
            (prefs(cx).pictures.minimap, prefs(cx).minimap_rail),
            (before.0, !before.1)
        );
        text_editor::replace(pic, xml.len() - 1..xml.len(), "", false, cx);
    })?;
    key("ctrl-e", cx);
    settle(&files[0], cx).await?;
    frame(cx);
    {
        let f = files[0].borrow();
        ensure!(f.preview.problem.is_some() && Arc::ptr_eq(&old, f.preview.svg.as_ref().unwrap()));
    }
    key("ctrl-e", cx);
    let changed = xml.replace("ff9966", "0099ff");
    window.update(cx, |_, _, cx| {
        text_editor::replace(pic, 0..xml.len() - 1, &changed, false, cx);
    })?;
    key("ctrl-e", cx);
    settle(&files[0], cx).await?;
    frame(cx);
    ensure!(!Arc::ptr_eq(
        &old,
        files[0].borrow().preview.svg.as_ref().unwrap()
    ));
    let restored = window.update(cx, |_, _, cx| session(cx, pic).vector.probe())?;
    ensure!(
        (restored.0, restored.1) == (camera.0, camera.1),
        "相机错误 {restored:?} {camera:?}"
    );
    ensure!(fs::read_to_string(&svg)? == xml);
    key("ctrl-s", cx);
    settle(&files[0], cx).await?;
    ensure!(fs::read_to_string(&svg)? == changed, "没有保存 XML");
    window.update(cx, |v, w, cx| v.activate(style, w, cx))?;
    frame(cx);
    // 临时列表和取色草稿各消费一次 Esc；切源码必须清掉两者且不改文件。
    for switch in [false, true] {
        window.update(cx, |_, _, cx| {
            let f = files[1].borrow();
            let hit = &f.preview.css.as_ref().unwrap().palette[0].hits[1];
            session_mut(cx, style).page.selecting = true;
            open_picker(style, f.parse_key(), hit.span.clone(), [255, 0, 0, 255], cx);
        })?;
        frame(cx);
        if switch {
            key("ctrl-e", cx);
            key("ctrl-e", cx);
        } else {
            key("escape", cx);
            window.update(cx, |_, _, cx| {
                assert!(
                    session(cx, style).css.picker.is_none() && session(cx, style).page.selecting
                );
            })?;
            key("escape", cx);
        }
        window.update(cx, |_, _, cx| {
            let s = session(cx, style);
            assert!(!s.page.selecting && s.css.picker.is_none());
            assert_eq!(s.mode, ViewMode::Reading);
            assert_eq!(s.file.borrow().buf.text(), sheet);
        })?;
    }
    window.update(cx, |_, _, cx| {
        let f = files[1].borrow();
        let hit = &f.preview.css.as_ref().unwrap().palette[0].hits[1];
        open_picker(style, f.parse_key(), hit.span.clone(), [255, 0, 0, 255], cx);
    })?;
    frame(cx);
    window.update(cx, |_, _, cx| commit_color(style, cx))?;
    ensure!(
        files[1].borrow().buf.text() == sheet.replace("h1{color:#3d7464}", "h1{color:#FF0000}")
    );
    key("ctrl-z", cx);
    ensure!(files[1].borrow().buf.text() == sheet);
    settle(&files[1], cx).await?;
    window.update(cx, |v, w, cx| {
        v.show_source_at(style, sheet.find("h1").unwrap(), w, cx);
        assert_eq!(session(cx, style).flow.head, sheet.find("h1").unwrap());
    })?;
    key("ctrl-e", cx);
    // 文件发现和 CSS 解析是独立后台任务；撤销可能恰好恢复到原修订，不能把 fresh 当作发现完成。
    let discover = Instant::now();
    while window.update(cx, |_, _, cx| session(cx, style).page.selected.is_none())? {
        ensure!(discover.elapsed() < Duration::from_secs(5), "未发现引用者");
        cx.background_executor()
            .timer(Duration::from_millis(20))
            .await;
    }
    window.update(cx, |_, _, cx| session_mut(cx, style).page.enabled = true)?;
    frame(cx);
    let start = Instant::now();
    loop {
        if window.update(cx, |_, _, cx| {
            session(cx, style)
                .page
                .computed
                .first()
                .is_some_and(|s| s == "#3d7464")
        })? {
            break;
        }
        ensure!(start.elapsed() < Duration::from_secs(12), "DOM 计算值超时");
        cx.background_executor()
            .timer(Duration::from_millis(30))
            .await;
        frame(cx);
    }
    // 变量表中每一行都有复制按钮，切换各页也必须保证无障碍 id 唯一。
    for which in [Panel::Vars, Panel::Rules, Panel::Expressions, Panel::Colors] {
        window.update(cx, |_, _, cx| {
            let b = &mut session_mut(cx, style).css;
            b.panel = which;
            b.projection = None;
        })?;
        frame(cx);
    }
    {
        window.update(cx, |v, w, cx| v.activate(pic, w, cx))?;
        frame(cx);
        window.update(cx, |_, _, cx| {
            assert!(session(cx, style).page.bounds().is_none())
        })?;
        cx.background_executor()
            .timer(Duration::from_millis(50))
            .await;
        window.update(cx, |v, w, cx| v.activate(style, w, cx))?;
        frame(cx);
        window.update(cx, |_, _, cx| {
            assert!(session(cx, style).page.bounds().is_some())
        })?;
    }
    window.update(cx, |v, w, cx| {
        v.pair(Some(web), w, cx);
    })?;
    frame(cx);
    window.update(cx, |v, w, cx| {
        for id in [web, style] {
            assert_eq!(v.content_width(id, w, cx), v.pane_width(id, w));
        }
        let a = session(cx, style).page.bounds().unwrap();
        let b = session(cx, web).page.bounds().unwrap();
        assert!(a.right <= b.left || b.right <= a.left || a.bottom <= b.top || b.bottom <= a.top);
        v.modal = Modal::Settings;
    })?;
    frame(cx);
    window.update(cx, |v, w, cx| {
        assert!(
            session(cx, style).page.bounds().is_none() && session(cx, web).page.bounds().is_none()
        );
        v.modal = Modal::None;
        v.focus_pane(web, w, cx);
    })?;
    frame(cx);
    key("ctrl-e", cx);
    window.update(cx, |_, _, cx| {
        assert_eq!(tab(cx, web).mode(), ViewMode::Source);
        text_editor::replace(web, 0..0, "<!--new-->", false, cx);
    })?;
    key("ctrl-e", cx);
    ensure!(!files[2].borrow().fresh());
    settle(&files[2], cx).await?;
    frame(cx);
    window.update(cx, |v, w, cx| {
        assert!(session(cx, web).page.bounds().is_some());
        v.act(Cmd::StackPanes, w, cx);
    })?;
    frame(cx);
    window.update(cx, |_, _, cx| {
        let a = session(cx, style).page.bounds().unwrap();
        let b = session(cx, web).page.bounds().unwrap();
        assert!(a.bottom <= b.top || b.bottom <= a.top);
    })?;
    Ok(())
}
