//! 真实窗口派发鼠标/按键，使用临时 PNG 和隔离配置；测试不依赖用户相册或剪贴板。
use super::*;
use crate::test_input::{draw, press, release, shortcut};
use gpui::{MouseMoveEvent, PlatformInput, WindowHandle};

async fn ready(reader: WindowHandle<WorkspaceWindow>, cx: &mut gpui::AsyncApp) -> Result<TabId> {
    let start = Instant::now();
    loop {
        if let Some(id) = reader.update(cx, |v, _, cx| {
            let id = v.nav.reading()?;
            let e = &tab(cx, id).picture()?.editor;
            (!e.busy() && e.preview.is_some() && e.text.as_ref().is_none_or(|d| !d.loading))
                .then_some(id)
        })? {
            return Ok(id);
        }
        ensure!(start.elapsed() < Duration::from_secs(10), "编辑预览超时");
        cx.background_executor()
            .timer(Duration::from_millis(16))
            .await;
    }
}

async fn exercise(reader: WindowHandle<WorkspaceWindow>, cx: &mut gpui::AsyncApp) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("示例.png");
    RgbaImage::from_pixel(800, 600, image::Rgba([239, 244, 250, 255])).save(&path)?;
    let handle = reader.update(cx, |_, w, _| {
        w.resize(size(px(1080.), px(780.)));
        w.window_handle()
    })?;
    routing::open_editor(Some(reader), EditRequest::Images(vec![path]), cx).await;
    let id = ready(reader, cx).await?;
    let drag = |cx: &mut gpui::AsyncApp, tool: Tool, a: Pos, b: Pos| {
        handle.update(cx, |_, w, cx| {
            pic_mut(cx, id).editor.tool = tool;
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
    for (i, tool) in [Tool::Line, Tool::Rectangle, Tool::Ellipse]
        .into_iter()
        .enumerate()
    {
        let left = 0.1 + i as f32 * 0.3;
        drag(cx, tool, (left, 0.18), (left + 0.2, 0.36))?;
        ready(reader, cx).await?;
        ensure!(reader.update(cx, |_, _, cx| pic(cx, id).editor.history.ops.len())? == i + 1);
    }
    drag(cx, Tool::Text, (0.2, 0.5), (0.2, 0.5))?;
    reader.update(cx, |v, _, cx| {
        ensure!(v.modal == Modal::PictureText);
        v.field.set("文字框 · Asako");
        cx.notify();
        Ok::<_, anyhow::Error>(())
    })??;
    handle.update(cx, |_, w, cx| draw(w, cx))?;
    ready(reader, cx).await?;
    drag(cx, Tool::Text, (0.22, 0.53), (0.32, 0.63))?;
    let key = |cx: &mut gpui::AsyncApp, k| {
        handle.update(cx, |_, w, cx| {
            shortcut(w, cx, k);
            draw(w, cx);
        })
    };
    let check = |cx: &mut gpui::AsyncApp, expect: f32| {
        reader.update(cx, |_, _, cx| {
            let e = &pic(cx, id).editor;
            ensure!(
                e.history.ops.len() == 4
                    && matches!(e.history.ops[3],Op::Text((x,_),..) if (x-expect).abs()<0.001)
            );
            let p = e.preview.as_ref().unwrap();
            ensure!(*p.current == engine::render((*p.original).clone(), &e.history.ops)?);
            Ok::<_, anyhow::Error>(())
        })?
    };
    key(cx, "enter")?;
    ready(reader, cx).await?;
    check(cx, 0.3)?;
    drag(cx, Tool::Text, (0.32, 0.63), (0.52, 0.73))?;
    key(cx, "escape")?;
    check(cx, 0.3)?;
    drag(cx, Tool::Text, (0.32, 0.63), (0.52, 0.73))?;
    reader.update(cx, |v, _, cx| {
        ensure!(v.field.value == "文字框 · Asako");
        v.field.set("修改后");
        cx.notify();
        Ok::<_, anyhow::Error>(())
    })??;
    key(cx, "enter")?;
    ready(reader, cx).await?;
    check(cx, 0.5)?;
    key(cx, "ctrl-z")?;
    ready(reader, cx).await?;
    check(cx, 0.3)?;
    key(cx, "ctrl-y")?;
    ready(reader, cx).await?;
    check(cx, 0.5)?;
    // 文字不进入橡皮的候选集合。再横划一条线穿过三种笔画，撤销/重做各只需一次。
    drag(cx, Tool::Eraser, (0.52, 0.73), (0.52, 0.73))?;
    check(cx, 0.5)?;
    drag(cx, Tool::Eraser, (0.05, 0.27), (0.95, 0.27))?;
    ready(reader, cx).await?;
    let only_text = |cx: &mut gpui::AsyncApp| {
        reader.update(cx, |_, _, cx| {
            let e = &pic(cx, id).editor;
            ensure!(matches!(e.history.ops.as_slice(), [Op::Text(..)]));
            let p = e.preview.as_ref().unwrap();
            ensure!(*p.current == engine::render((*p.original).clone(), &e.history.ops)?);
            Ok::<_, anyhow::Error>(())
        })?
    };
    only_text(cx)?;
    key(cx, "ctrl-z")?;
    ready(reader, cx).await?;
    check(cx, 0.5)?;
    key(cx, "ctrl-y")?;
    ready(reader, cx).await?;
    only_text(cx)?;
    Ok(())
}

#[test]
#[ignore = "独立运行 GPUI 窗口"]
fn shapes_move_edit_cancel_and_replay() -> Result<()> {
    crate::window::native_tests::run(exercise)
}
