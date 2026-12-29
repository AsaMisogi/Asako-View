//! 测试窗口仅操作隔离目录与自己的输入端点，不修改用户剪贴板、主题或原件。
use super::*;
use crate::test_input::{draw, press, release, shortcut};
use gpui::{EntityInputHandler, MouseMoveEvent, PlatformInput, WindowHandle};

async fn ready(reader: WindowHandle<WorkspaceWindow>, cx: &mut gpui::AsyncApp) -> Result<TabId> {
    let start = Instant::now();
    loop {
        let handle = reader.update(cx, |_, w, _| w.window_handle())?;
        handle.update(cx, |_, w, cx| draw(w, cx))?;
        if let Some(id) = reader.update(cx, |v, _, cx| {
            let id = v.nav.reading()?;
            let e = &tab(cx, id).picture()?.editor;
            (!e.busy() && e.preview.is_some() && e.tiles.ready).then_some(id)
        })? {
            return Ok(id);
        }
        ensure!(start.elapsed() < Duration::from_secs(20), "编辑预览超时");
        cx.background_executor()
            .timer(Duration::from_millis(16))
            .await;
    }
}

async fn exercise(reader: WindowHandle<WorkspaceWindow>, cx: &mut gpui::AsyncApp) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("示例.png");
    let pixels = RgbaImage::from_fn(2800, 1800, |x, y| {
        let shade = if x == 1400 {
            0
        } else {
            ((x / 19 + y / 19) % 2 * 12) as u8
        };
        image::Rgba([171 + shade, (100 + y / 17) as u8, 177 + shade, 255])
    });
    pixels.save(&path)?;
    let handle = reader.update(cx, |_, w, cx| {
        w.resize(size(px(1220.), px(820.)));
        state(cx).config.theme_id = "obsidian".into();
        state(cx).config.follow_system_theme = false;
        state(cx).config.dark_mode = Some(false);
        w.window_handle()
    })?;
    routing::open_editor(Some(reader), EditRequest::Images(vec![path.clone()]), cx).await;
    let id = ready(reader, cx).await?;
    let key = |cx: &mut gpui::AsyncApp, k| {
        handle.update(cx, |_, w, cx| {
            shortcut(w, cx, k);
            draw(w, cx);
        })
    };
    let action =
        |cx: &mut gpui::AsyncApp, a| reader.update(cx, |v, w, cx| v.edit_action(id, a, w, cx));
    let drag = |cx: &mut gpui::AsyncApp, a: XY, b: XY| {
        handle.update(cx, |_, w, cx| {
            draw(w, cx);
            let s = &pic(cx, id).editor.stage;
            let (from, to) = (s.project(a), s.project(b));
            press(w, cx, from, MouseButton::Left, 1);
            w.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    pressed_button: Some(MouseButton::Left),
                    position: to,
                    ..Default::default()
                }),
                cx,
            );
            draw(w, cx);
            release(w, cx, to, 1);
            draw(w, cx);
        })
    };
    key(cx, "ctrl-1")?;
    ready(reader, cx).await?;
    reader.update(cx, |_, w, cx| {
        let e = &pic(cx, id).editor;
        ensure!(
            e.stage.zoom == 1. && (e.stage.scale() * w.scale_factor() as f64 - 1.).abs() < 0.0001
        );
        ensure!(e.preview.as_ref().unwrap().full.dimensions() == (2800, 1800));
        ensure!(
            engine::sample_pixel(
                e.doc().unwrap(),
                &e.preview.as_ref().unwrap().full,
                1400,
                900,
                false
            ) == Some(pixels[(1400, 900)].0)
        );
        Ok::<_, anyhow::Error>(())
    })??;
    key(cx, "ctrl-0")?;
    key(cx, "c")?;
    drag(cx, (400., 300.), (2400., 1500.))?;
    reader.update(cx, |_, _, cx| {
        let e = &pic(cx, id).editor;
        ensure!(
            e.history.depth() == 0 && e.crop.and_then(|c| c.crop).is_some(),
            "裁剪未停留在草稿"
        );
        Ok::<_, anyhow::Error>(())
    })??;
    key(cx, "enter")?;
    reader.update(cx, |_, _, cx| {
        let e = &pic(cx, id).editor;
        ensure!(
            e.history.depth() == 1 && e.size() == Some((2000, 1200)),
            "确认后尺寸 {:?}",
            e.size()
        );
        Ok::<_, anyhow::Error>(())
    })??;
    key(cx, "c")?;
    reader.update(cx, |v, _, cx| {
        let before = pic(cx, id).editor.crop.unwrap().crop.unwrap();
        for n in [18.5, -45., 36.2, 0.] {
            v.param_change(id, Param::Level, n, true, cx);
        }
        let after = pic(cx, id).editor.crop.unwrap().crop.unwrap();
        assert!((before.x - after.x).abs() < 0.001 && (before.y - after.y).abs() < 0.001);
        assert_eq!((before.w, before.h), (after.w, after.h));
    })?;
    ready(reader, cx).await?;
    drag(cx, (400., 300.), (120., 120.))?;
    reader.update(cx, |_, _, cx| {
        assert!(pic(cx, id).editor.size().unwrap().0 > 2000)
    })?;
    key(cx, "escape")?;
    key(cx, "ctrl-z")?;
    key(cx, "c")?;
    reader.update(cx, |v, _, cx| {
        v.param_change(id, Param::Level, 45., true, cx)
    })?;
    reader.update(cx, |_, _, cx| {
        let e = &pic(cx, id).editor;
        assert!(e.crop.unwrap().auto_inscribe && e.size().unwrap().0 < 1800);
    })?;
    key(cx, "escape")?;
    key(cx, "b")?;
    reader.update(cx, |v, w, cx| {
        v.open_param(id, FieldKind::Number(Param::Diameter), w, cx);
        v.field.set("21");
    })?;
    key(cx, "up")?;
    key(cx, "enter")?;
    reader.update(cx, |_, _, cx| {
        assert_eq!(pic(cx, id).editor.brush().diameter_px, 22.)
    })?;
    drag(cx, (400., 900.), (2100., 900.))?;
    key(cx, "e")?;
    drag(cx, (1400., 840.), (1400., 960.))?;
    reader.update(cx, |_, _, cx| {
        let e = &pic(cx, id).editor;
        let d = e.doc().unwrap();
        let pixel = |x| engine::sample_pixel(d, &e.preview.as_ref().unwrap().full, x, 900, true);
        ensure!(
            e.history.depth() == 2
                && pixel(1400) == Some(pixels[(1400, 900)].0)
                && pixel(1200) == Some(e.options.color),
            "橡皮不应清除整笔"
        );
        Ok::<_, anyhow::Error>(())
    })??;
    action(cx, Action::New(false))?;
    let layer = reader.update(cx, |_, _, cx| {
        pic(cx, id).editor.doc().unwrap().selected().unwrap()
    })?;
    action(cx, Action::Visible(layer))?;
    action(cx, Action::Order(false))?;
    reader.update(cx, |_, _, cx| {
        let d = pic(cx, id).editor.doc().unwrap();
        assert!(d.layers()[1].id() == layer && !d.layer(layer).unwrap().visible());
    })?;
    key(cx, "m")?;
    drag(cx, (620., 300.), (1800., 1100.))?;
    action(cx, Action::Copy(Sample::Merged))?;
    ready(reader, cx).await?;
    reader.update(cx, |_, _, cx| {
        assert!(matches!(
            pic(cx, id).editor.doc().unwrap().current().unwrap().kind(),
            LayerKind::Bitmap(_)
        ))
    })?;
    action(cx, Action::CropSelection)?;
    reader.update(cx, |_, _, cx| {
        assert_eq!(pic(cx, id).editor.size(), Some((1180, 800)))
    })?;
    key(cx, "ctrl-z")?;
    key(cx, "t")?;
    drag(cx, (720., 500.), (720., 500.))?;
    let input = reader.update(cx, |_, _, cx| {
        pic(cx, id).editor.text.as_ref().unwrap().input.clone()
    })?;
    handle.update(cx, |_, w, cx| {
        input.update(cx, |i, cx| {
            i.replace_and_mark_text_in_range(None, "zhong", Some(5..5), w, cx);
            assert_eq!(i.marked_text_range(w, cx), Some(0..5));
            i.replace_text_in_range(None, "中文 🌱", w, cx);
            assert_eq!(i.text_length_utf16(w, cx), Some(5));
            assert!(
                i.bounds_for_range(5..5, Default::default(), w, cx)
                    .is_some()
            );
        });
        draw(w, cx);
    })?;
    key(cx, "enter")?;
    handle.update(cx, |_, w, cx| {
        input.update(cx, |i, cx| i.replace_text_in_range(None, "Asako", w, cx))
    })?;
    key(cx, "shift-left")?;
    reader.update(cx, |_, _, cx| {
        let f = &pic(cx, id).editor.text.as_ref().unwrap().field;
        assert_eq!(&f.value[f.selected.clone()], "o");
    })?;
    key(cx, "ctrl-enter")?;
    drag(cx, (730., 518.), (730., 518.))?;
    reader.update(cx, |_, _, cx| {
        assert_eq!(
            pic(cx, id).editor.text.as_ref().unwrap().field.value,
            "中文 🌱\nAsako"
        )
    })?;
    key(cx, "escape")?;
    key(cx, "c")?;
    drag(cx, (360., 190.), (2470., 1610.))?;
    ready(reader, cx).await?;
    if std::env::var_os("ASAKO_EDITOR_REVIEW").is_some() {
        for dark in [false, true] {
            reader.update(cx, |_, w, cx| {
                state(cx).config.dark_mode = Some(dark);
                w.activate_window();
                w.set_window_title(if dark {
                    "AsakoReviewDark"
                } else {
                    "AsakoReviewLight"
                });
                cx.notify();
            })?;
            if dark {
                key(cx, "escape")?;
                key(cx, "b")?;
            }
            ready(reader, cx).await?;
            cx.background_executor().timer(Duration::from_secs(4)).await;
        }
    } else {
        key(cx, "escape")?;
    }
    // 样板不随批量窗口撤销，局部复制层不会贴到第二张。成片回读必须是全分辨率。
    let target = tmp.path().join("另一张.png");
    RgbaImage::from_pixel(2480, 420, image::Rgba([32, 90, 118, 255])).save(&target)?;
    let depth = reader.update(cx, |_, _, cx| pic(cx, id).editor.history.depth())?;
    let bid = reader.update(cx, |v, w, cx| {
        let request = EditRequest::from_sample(
            vec![target.clone()],
            path.clone(),
            Some(&pic(cx, id).editor),
        );
        v.open_image_editor(request, w, cx).unwrap()
    })?;
    ready(reader, cx).await?;
    reader.update(cx, |v, w, cx| {
        v.edit_action(bid, Action::Undo, w, cx);
        assert_eq!(pic(cx, id).editor.history.depth(), depth);
        assert_eq!(pic(cx, bid).editor.history.depth(), depth - 1);
        v.focus_item(bid, 0, cx);
    })?;
    ready(reader, cx).await?;
    reader.update(cx, |v, w, cx| {
        let e = &pic(cx, bid).editor;
        assert!(
            !e.doc()
                .unwrap()
                .layers()
                .iter()
                .any(|l| matches!(l.kind(), LayerKind::Bitmap(_)))
        );
        assert!(e.skipped > 0);
        v.edit_action(bid, Action::Format(Format::Jpeg), w, cx);
    })?;
    let start = Instant::now();
    while reader.update(cx, |_, _, cx| {
        pic(cx, bid).editor.batch.as_ref().unwrap().plan.is_some()
    })? {
        ensure!(start.elapsed() < Duration::from_secs(5));
        cx.background_executor()
            .timer(Duration::from_millis(10))
            .await;
    }
    reader.update(cx, |v, w, cx| {
        v.edit_action(bid, Action::Queue(queue::Command::Proof), w, cx)
    })?;
    ready(reader, cx).await?;
    key(cx, "ctrl-1")?;
    reader.update(cx, |_, _, cx| {
        let e = &pic(cx, bid).editor;
        let proof = e.comparison.as_ref().context("没有成片")?;
        ensure!(
            proof.source.dimensions() == (2480, 420)
                && proof.bytes.unwrap() > 0
                && e.stage.zoom == 1.
        );
        Ok::<_, anyhow::Error>(())
    })??;
    ensure!(asakoview_image::decode(&path)? == pixels);
    Ok(())
}
#[test]
#[ignore = "独立运行 GPUI 窗口"]
fn picture_editor_roundtrip() -> Result<()> {
    crate::window::native_tests::run(exercise)
}
