//! 与其它原生场景一样使用隔离窗口和直接分发的 GPUI 事件，不动系统指针、配置和用户文件。
use super::*;
use anyhow::{Context as _, Result, ensure};
use gpui::{EntityInputHandler, MouseMoveEvent, PlatformInput};
use std::cell::{Cell, RefCell};
use test_input::{draw, hover, press, release, shortcut};

const FILE: &str = "AWRL6744_IPA_电源管理任务_详细设计与实现_v2.pdf";
const PARENT: &str = "嵌入式控制器产品系列/硬件与固件联合调试记录/第八版";

thread_local! {
    static LABEL: RefCell<Option<LabelTip>> = const { RefCell::new(None) };
    pub(super) static TIP: Cell<Option<String>> = const { Cell::new(None) };
}
pub(super) fn observe(tip: &LabelTip) {
    if tip.entry.label.starts_with("AWRL6744") {
        LABEL.with_borrow_mut(|probe| *probe = Some(tip.clone()));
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

#[test]
#[ignore = "需要独立 Windows GPUI 消息循环"]
fn file_tree_resize_and_labels() -> Result<()> {
    crate::window::native_tests::run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let nested = tmp.path().join(PARENT);
        std::fs::create_dir_all(&nested)?;
        std::fs::write(nested.join(FILE), "")?;
        std::fs::write(tmp.path().join(FILE.replace("v2", "v1")), "")?;
        for i in 10..42 {
            std::fs::write(tmp.path().join(format!("硬件验证记录_{i}.txt")), "")?;
        }
        let md = tmp.path().join("任务清单.md");
        std::fs::write(
            &md,
            "# 电源管理\n\n确认供电时序，核对电源状态。\n\n".repeat(1500),
        )?;
        let (handle, home) = reader.update(cx, |v, w, cx| {
            w.resize(size(px(1080.), px(720.)));
            v.show_directory(tmp.path().to_owned(), false, w, cx);
            (w.window_handle(), v.folder_home(cx).unwrap())
        })?;
        // 等待真实异步枚举结束，用真实文字布局定位点击，避免按固定行号猜坐标。
        let wait_for = async |id, searching: bool, cx: &mut gpui::AsyncApp| -> Result<()> {
            let start = Instant::now();
            loop {
                if cx.update(|cx| {
                    tab(cx, id).tree.as_ref().is_some_and(|t| {
                        if searching {
                            t.search.summary.is_some()
                        } else {
                            !t.loading() && !t.rows.is_empty()
                        }
                    })
                }) {
                    return Ok(());
                }
                ensure!(start.elapsed() < Duration::from_secs(8), "等待文件树超时");
                cx.background_executor()
                    .timer(Duration::from_millis(20))
                    .await;
            }
        };
        wait_for(home, false, cx).await?;
        handle.update(cx, |_, w, cx| -> Result<()> {
            draw(w, cx);
            let panel = w.root::<WorkspaceWindow>().flatten().unwrap();
            let tip = LABEL.with_borrow(Clone::clone).context("普通行没有排版")?;
            ensure!(
                tip.name.text().contains('…') && tip.name.text().ends_with("v1.pdf"),
                "{}",
                tip.name.text()
            );
            let tree = tab(cx, home).tree.as_ref().unwrap();
            let scroll = tree.scroll.0.borrow().base_handle.clone();
            let first = tree.rows[0].entry.clone();
            scroll.set_offset(point(px(0.), px(-84.)));
            draw(w, cx);
            let host = panel.read(cx).chrome.pane_host;
            let at = point(px(host.x + 265.), px(host.y + 130.));
            let end = at + point(px(68.), px(12.));
            hover(w, cx, at);
            press(w, cx, at, MouseButton::Left, 1);
            drag(w, cx, end);
            ensure!(
                panel.read(cx).tree_width(home, cx).expanded == 336
                    && app(cx).config.tree_width == 268,
                "主页实时预览"
            );
            release(w, cx, end, 1);
            draw(w, cx);
            ensure!(app(cx).config.tree_width == 336);
            press(w, cx, end, MouseButton::Left, 2);
            release(w, cx, end, 2);
            draw(w, cx);
            ensure!(app(cx).config.tree_width == 268, "双击复位");
            let tree = tab(cx, home).tree.as_ref().unwrap();
            ensure!(
                Rc::ptr_eq(&first, &tree.rows[0].entry) && scroll.offset().y == px(-84.),
                "丢失目录缓存或滚动位置"
            );
            let serial = tab(cx, home).tree.as_ref().unwrap().serial;
            panel.update(cx, |v, cx| {
                v.focus_search(SearchTarget::Tree(serial), w, cx);
                v.replace_text_in_range(None, "v2", w, cx);
            });
            Ok(())
        })??;
        wait_for(home, true, cx).await?;
        let at = handle.update(cx, |_, w, cx| -> Result<_> {
            draw(w, cx);
            let tip = LABEL
                .with_borrow(Clone::clone)
                .context("搜索结果没有排版")?;
            let parent = &tip.parent.as_ref().unwrap().1;
            ensure!(
                tip.name.text().contains('…') && tip.name.text().ends_with("v2.pdf"),
                "{}",
                tip.name.text()
            );
            ensure!(
                parent.text().starts_with('…') && parent.text().ends_with("第八版"),
                "{}",
                parent.text()
            );
            let at = parent.bounds().center();
            hover(w, cx, at);
            draw(w, cx);
            Ok(at)
        })??;
        cx.background_executor()
            .timer(Duration::from_millis(650))
            .await;
        ensure!(
            TIP.take() == Some(format!("{FILE}\n{PARENT}")),
            "父路径悬停没有完整双行提示 {at:?}"
        );
        handle.update(cx, |_, w, cx| -> Result<()> {
            let panel = w.root::<WorkspaceWindow>().flatten().unwrap();
            let tree = tab(cx, home).tree.as_ref().unwrap();
            let (serial, generation) = (tree.serial, tree.search.generation);
            let k = SearchTarget::Tree(serial);
            panel.update(cx, |v, cx| {
                v.replace_and_mark_text_in_range(None, "pin", Some(3..3), w, cx)
            });
            draw(w, cx);
            let at = point(px(panel.read(cx).chrome.pane_host.x + 265.), at.y);
            hover(w, cx, at);
            press(w, cx, at, MouseButton::Left, 1);
            drag(w, cx, at + point(px(52.), px(0.)));
            ensure!(panel.read(cx).tree_width(home, cx).expanded == 320);
            shortcut(w, cx, "escape");
            release(w, cx, at, 1);
            draw(w, cx);
            let v = panel.read(cx);
            ensure!(
                v.input_focus(Some(k)).is_focused(w) && v.current_field().is_composing(),
                "失去搜索焦点或组词"
            );
            ensure!(v.drag.is_none() && app(cx).config.tree_width == 268);
            let tree = tab(cx, home).tree.as_ref().unwrap();
            ensure!((serial, generation) == (tree.serial, tree.search.generation));
            Ok(())
        })??;
        let file = Rc::new(RefCell::new(TextFile::load(Some(md))?));
        let id = reader.update(cx, |v, w, cx| {
            v.add_text(file, true, false, None, w, cx);
            v.drawer = DRAWER;
            v.side = true;
            cx.notify();
            v.nav.reading().unwrap()
        })?;
        handle.update(cx, |_, w, cx| draw(w, cx))?;
        wait_for(id, false, cx).await?;
        handle.update(cx, |_, w, cx| -> Result<()> {
            draw(w, cx);
            let panel = w.root::<WorkspaceWindow>().flatten().unwrap();
            let before = panel.read(cx).chrome;
            let serial = tab(cx, id).tree.as_ref().unwrap().serial;
            let at = point(px(before.content.x - 3.), px(before.content.y + 140.));
            hover(w, cx, at);
            press(w, cx, at, MouseButton::Left, 1);
            for dx in [16., 32., 56., 88.] {
                drag(w, cx, at + point(px(dx), px(0.)));
                ensure!(
                    panel.read(cx).chrome.content == before.content,
                    "流式正文在松手前发生了重排"
                );
            }
            release(w, cx, at + point(px(92.), px(0.)), 1);
            draw(w, cx);
            ensure!(
                panel.read(cx).chrome.drawer_width() == 360. && app(cx).config.tree_width == 360
            );
            ensure!(tab(cx, id).tree.as_ref().unwrap().serial == serial);
            // 捕获期间切换抽屉，旧坐标即使随后收到抬键也不能提交。非树抽屉保持固定宽度。
            let edge = at + point(px(92.), px(0.));
            hover(w, cx, edge);
            press(w, cx, edge, MouseButton::Left, 1);
            drag(w, cx, at);
            panel.update(cx, |v, cx| v.act(Cmd::Side, w, cx));
            release(w, cx, at, 1);
            draw(w, cx);
            ensure!(panel.read(cx).drag.is_none() && app(cx).config.tree_width == 360);
            ensure!(panel.read(cx).chrome.drawer_width() == 268.);

            // 活动签留在 Markdown；右栏文件夹不能误读全局 nav.home 或已归零的 chrome.drawer。
            panel.update(cx, |v, cx| v.pair(Some(home), w, cx));
            draw(w, cx);
            let v = panel.read(cx);
            ensure!(v.nav.reading() == Some(id) && v.chrome.drawer_width() == 0.);
            let pane = v
                .split
                .as_ref()
                .and_then(|s| s.viewport(home))
                .context("缺少文件夹分栏")?;
            let width = v.tree_width(home, cx).expanded;
            ensure!(width >= 156);
            let edge = point(pane.left() + px(width as f32 - 3.), pane.top() + px(130.));
            hover(w, cx, edge);
            press(w, cx, edge, MouseButton::Left, 1);
            drag(w, cx, edge - point(px(30.), px(0.)));
            ensure!(matches!(panel.read(cx).drag, Some(Drag::TreeWidth(_))));
            panel.update(cx, |v, cx| v.activate(id, w, cx));
            release(w, cx, edge, 1);
            ensure!(panel.read(cx).drag.is_none() && app(cx).config.tree_width == 360);
            Ok(())
        })??;
        Ok(())
    })
}
