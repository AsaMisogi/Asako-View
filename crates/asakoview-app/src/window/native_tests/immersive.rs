//! 只向隔离窗口和它的子 HWND 发送消息；不改系统鼠标位置和全局按键状态。
use super::*;
use crate::test_input::{draw, hover, shortcut};
use std::cell::Cell;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, VK_ESCAPE};

#[path = "flow_notes.rs"]
mod flow_regression;
#[path = "reading.rs"]
pub(crate) mod reading;

type Reader = WindowHandle<WorkspaceWindow>;
type Async = gpui::AsyncApp;
thread_local! {
    static ENTER: Cell<Option<Point<Pixels>>> = const { Cell::new(None) };
    static EXIT: Cell<Option<Point<Pixels>>> = const { Cell::new(None) };
}

pub(crate) fn probe(button: gpui::Stateful<Div>, exit: bool) -> gpui::Stateful<Div> {
    button.relative().child(
        gpui::canvas(
            |_, _, _| (),
            move |b, _, _, _| {
                if exit {
                    EXIT.set(Some(b.center()));
                } else {
                    ENTER.set(Some(b.center()));
                }
            },
        )
        .absolute()
        .inset_0(),
    )
}

async fn until(
    reader: Reader,
    cx: &mut Async,
    label: &str,
    predicate: impl Fn(&WorkspaceWindow, &Window, &App) -> bool,
) -> Result<()> {
    let start = Instant::now();
    loop {
        if reader.update(cx, |v, w, cx| predicate(v, w, cx))? {
            return Ok(());
        }
        ensure!(
            start.elapsed() < Duration::from_secs(10),
            "{label}: {:?}",
            reader.update(cx, |v, w, cx| (
                v.app_fullscreen(),
                w.is_fullscreen(),
                v.frame.bare,
                v.frame.moving(),
                v.header(cx),
                v.web_top(),
                v.modal,
                v.message.clone()
            ))?
        );
        cx.background_executor()
            .timer(Duration::from_millis(20))
            .await;
    }
}

async fn mode(reader: Reader, cx: &mut Async, on: bool) -> Result<()> {
    until(
        reader,
        cx,
        if on { "进入全屏" } else { "退出全屏" },
        |v, w, cx| {
            v.app_fullscreen() == on
                && w.is_fullscreen() == on
                && !v.fullscreen.restore_pending
                && !v.frame.bare
                && !v.frame.moving()
                && (v.header(cx) == 0.) == on
                && v.chrome.title.w == f32::from(w.viewport_size().width)
        },
    )
    .await
}

fn key(reader: Reader, cx: &mut Async, k: &'static str) -> Result<()> {
    reader
        .update(cx, |_, w, _| w.window_handle())?
        .update(cx, |_, w, cx| shortcut(w, cx, k))
}

fn click_button(reader: Reader, cx: &mut Async, exit: bool) -> Result<()> {
    reader
        .update(cx, |_, w, _| w.window_handle())?
        .update(cx, |_, w, cx| -> Result<()> {
            let target = if exit { &EXIT } else { &ENTER };
            target.set(None);
            draw(w, cx);
            let p = target.get().context("本帧未画出沉浸全屏按钮")?;
            ensure!(
                p.x > px(0.) && p.x < w.viewport_size().width && p.y < px(86.),
                "{p:?}"
            );
            crate::test_input::click(w, cx, p);
            Ok(())
        })?
}

async fn show(reader: Reader, cx: &mut Async) -> Result<HWND> {
    let h = reader.update(cx, |v, w, cx| {
        w.focus(&v.focus, cx);
        frame::hwnd(w).unwrap()
    })?;
    unsafe {
        ShowWindow(h, SW_SHOW);
        ensure!(SetWindowPos(h, std::ptr::null_mut(), 38, 44, 980, 650, SWP_SHOWWINDOW) != 0);
    }
    wait(h, false, cx).await?;
    Ok(h)
}

#[test]
#[ignore = "独立 Windows 真窗：主页单行入口及自定义显隐、排序"]
fn immersive_home_roundtrip() -> Result<()> {
    use config::{Surface, workbench::NodeDelta};
    run(async |reader, cx| {
        let h = show(reader, cx).await?;
        let normal = outer(h)?;
        let handle = reader.update(cx, |v, w, cx| {
            assert!(v.nav.home && v.header(cx) == 36.);
            w.window_handle()
        })?;
        click_button(reader, cx, false)?;
        mode(reader, cx, true).await?;
        ENTER.set(None);
        handle.update(cx, |_, w, cx| draw(w, cx))?;
        ensure!(ENTER.get().is_none(), "沉浸中仍绘制主页工具栏");
        key(reader, cx, "escape")?;
        mode(reader, cx, false).await?;
        ensure!(outer(h)? == normal);
        for visible in [false, true] {
            cx.update(|cx| {
                state(cx).config.set_node_delta(
                    None,
                    Surface::HomeToolbar,
                    "immersive_fullscreen",
                    NodeDelta {
                        visible: Some(visible),
                        order: Some(-4096),
                        ..Default::default()
                    },
                )
            })?;
            ENTER.set(None);
            handle.update(cx, |_, w, cx| draw(w, cx))?;
            ensure!(ENTER.get().is_some() == visible, "自定义显隐 {visible}");
        }
        let p = ENTER.get().unwrap();
        ensure!(p.y > px(36.) && p.x < px(100.), "排在开头的按钮实测 {p:?}");
        click_button(reader, cx, false)?;
        mode(reader, cx, true).await?;
        key(reader, cx, "ctrl-shift-f11")?;
        mode(reader, cx, false).await?;
        Ok(())
    })
}

#[test]
#[ignore = "独立 Windows 真窗：图片、F10、托盘、最大化及连续按键"]
fn immersive_picture_roundtrip() -> Result<()> {
    run(async |reader, cx| {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("Picture.png");
        image::RgbaImage::from_pixel(900, 600, image::Rgba([45, 136, 143, 255])).save(&path)?;
        let id = reader.update(cx, |v, w, cx| {
            v.add_picture(path, true, false, None, w, cx);
            v.side = true;
            v.drawer = tree::DRAWER;
            v.nav.reading().unwrap()
        })?;
        let h = show(reader, cx).await?;
        until(reader, cx, "图片加载", |v, _, cx| {
            tab(cx, id).picture().unwrap().aspect().is_some() && v.chrome.toolbar.is_some()
        })
        .await?;
        let normal = outer(h)?;
        let snapshot = |cx: &mut Async| {
            reader.update(cx, |v, _, cx| {
                let p = v.preferences(cx);
                (
                    v.side,
                    v.drawer,
                    p.bars_collapsed,
                    p.hud,
                    p.toolbar,
                    v.chrome.drawer_width(),
                    v.header(cx),
                )
            })
        };
        let before = snapshot(cx)?;
        click_button(reader, cx, false)?;
        mode(reader, cx, true).await?;
        let full = outer(h)?;
        ensure!(full != normal);
        // 顶边不能仍作调整窗口大小的非客户区，否则真实鼠标移到最上端也唤不出胶囊。
        let edge = (((full.0 + full.2) / 2) as u16 as isize) | ((full.1 as u16 as isize) << 16);
        ensure!(
            unsafe { SendMessageW(h, WM_NCHITTEST, 0, edge) } == HTCLIENT as isize,
            "屏幕上边缘不是客户区"
        );
        ensure!(reader.update(cx, |v, w, cx| {
            v.sample_bounds(w);
            v.closing_bounds().is_none()
                && !v.hud_visible(cx)
                && v.chrome.drawer.is_none()
                && v.chrome.reader.actual.bounds().size == w.viewport_size()
        })?);
        if std::env::var_os("ASAKO_IMMERSIVE_REVIEW").is_some() {
            reader.update(cx, |_, w, _| w.set_window_title("AsakoImmersiveReviewHint"))?;
            cx.background_executor()
                .timer(Duration::from_millis(1000))
                .await;
            reader
                .update(cx, |_, w, _| w.window_handle())?
                .update(cx, |_, w, cx| {
                    w.set_window_title("AsakoImmersiveReviewExit");
                    hover(w, cx, point(w.viewport_size().width / 2., px(1.)));
                })?;
            cx.background_executor()
                .timer(Duration::from_millis(1200))
                .await;
        }
        reader
            .update(cx, |_, w, _| w.window_handle())?
            .update(cx, |_, w, cx| {
                crate::test_input::press(w, cx, point(px(210.), px(180.)), MouseButton::Right, 1);
                draw(w, cx);
            })?;
        ensure!(reader.update(cx, |v, _, _| matches!(v.modal, Modal::Bars(_)))?);
        key(reader, cx, "escape")?;
        ensure!(reader.update(cx, |v, _, _| v.app_fullscreen() && v.modal == Modal::None)?);
        key(reader, cx, "ctrl-k")?;
        ensure!(reader.update(cx, |v, _, _| v.modal == Modal::Palette)?);
        key(reader, cx, "escape")?;
        ensure!(reader.update(cx, |v, _, _| v.app_fullscreen() && v.modal == Modal::None)?);
        key(reader, cx, "escape")?;
        mode(reader, cx, false).await?;
        ensure!(reader.update(cx, |v, _, _| v.nav.reading() == Some(id)
            && v.nav.tabs == [id])?);
        ensure!(
            outer(h)? == normal && before == snapshot(cx)?,
            "普通几何或栏位未还原"
        );
        reader.update(cx, |v, w, cx| {
            for _ in 0..7 {
                v.act(Cmd::ImmersiveFullscreen, w, cx);
            }
        })?;
        mode(reader, cx, true).await?;
        ensure!(outer(h)? == full);
        key(reader, cx, "f11")?;
        ensure!(reader.update(cx, |v, _, cx| v.bars_collapsed(cx) && v.app_fullscreen())?);
        key(reader, cx, "ctrl-shift-b")?;
        key(reader, cx, "escape")?;
        mode(reader, cx, false).await?;
        ensure!(outer(h)? == normal && before == snapshot(cx)?);
        unsafe {
            ShowWindow(h, SW_MAXIMIZE);
        }
        let max = wait(h, true, cx).await?;
        key(reader, cx, "ctrl-shift-f11")?;
        mode(reader, cx, true).await?;
        ensure!(outer(h)? == full, "最大化进入未覆盖同一屏幕");
        key(reader, cx, "escape")?;
        mode(reader, cx, false).await?;
        ensure!(wait(h, true, cx).await? == max);
        key(reader, cx, "f10")?;
        until(reader, cx, "最大化转贴图", |v, _, _| {
            v.frame.bare && !v.frame.moving() && v.frame.transparent
        })
        .await?;
        key(reader, cx, "ctrl-shift-f11")?;
        mode(reader, cx, true).await?;
        key(reader, cx, "escape")?;
        mode(reader, cx, false).await?;
        ensure!(wait(h, true, cx).await? == max, "贴图转全屏丢失最大化状态");
        unsafe {
            ShowWindow(h, SW_RESTORE);
        }
        ensure!(wait(h, false, cx).await? == normal);
        for how in [SW_HIDE, SW_MINIMIZE] {
            key(reader, cx, "ctrl-shift-f11")?;
            mode(reader, cx, true).await?;
            unsafe {
                ShowWindow(h, how);
            }
            ensure!(reader.update(cx, |v, w, cx| {
                v.act(Cmd::Cancel, w, cx);
                !v.app_fullscreen() && v.fullscreen.restore_pending && w.is_fullscreen()
            })?);
            unsafe {
                ShowWindow(h, SW_RESTORE);
            }
            reader.update(cx, |_, _, cx| cx.notify())?;
            mode(reader, cx, false).await?;
            ensure!(outer(h)? == normal, "隐藏还原后矩形不同");
        }
        cx.update(|cx| state(cx).config.reduce_motion = false);
        key(reader, cx, "f10")?;
        until(reader, cx, "进入贴图", |v, _, _| {
            v.frame.bare && !v.frame.moving() && v.frame.transparent
        })
        .await?;
        key(reader, cx, "ctrl-shift-f11")?;
        mode(reader, cx, true).await?;
        ensure!(outer(h)? == full && reader.update(cx, |v, _, _| v.frame.normal_geometry())?);
        key(reader, cx, "f10")?;
        until(reader, cx, "全屏转贴图", |v, w, _| {
            !v.app_fullscreen()
                && !w.is_fullscreen()
                && v.frame.bare
                && !v.frame.moving()
                && v.frame.transparent
        })
        .await?;
        key(reader, cx, "ctrl-shift-f11")?;
        mode(reader, cx, true).await?;
        reader.update(cx, |v, w, cx| v.remove_confirmed(id, false, w, cx))?;
        mode(reader, cx, false).await?;
        ensure!(reader.update(cx, |v, _, _| v.nav.tabs.is_empty() && v.nav.home)?);
        Ok(())
    })
}

pub(crate) async fn editor_cycle(reader: Reader, cx: &mut Async) -> Result<()> {
    click_button(reader, cx, false)?;
    mode(reader, cx, true).await?;
    key(reader, cx, "escape")?;
    mode(reader, cx, false).await?;
    ensure!(reader.update(cx, |v, _, cx| v.has_image_editor(cx)
        || v.editing_pdf(cx).is_some())?);
    Ok(())
}

#[test]
#[ignore = "独立 Windows 图片编辑窗口"]
fn immersive_editor_roundtrip() -> Result<()> {
    run(async |reader, cx| {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon.png");
        routing::open_editor(Some(reader), picture::EditRequest::Images(vec![path]), cx).await;
        show(reader, cx).await?;
        until(reader, cx, "图片编辑", |v, _, cx| {
            v.has_image_editor(cx)
        })
        .await?;
        editor_cycle(reader, cx).await
    })
}

#[test]
#[ignore = "独立 Windows 真窗：分栏、切签、查找和顶部胶囊"]
fn immersive_split_roundtrip() -> Result<()> {
    run(async |reader, cx| {
        let dir = tempfile::tempdir()?;
        let mut ids = vec![];
        for n in 0..3 {
            let path = dir.path().join(format!("View-{n}.txt"));
            std::fs::write(&path, "一行文字\n".repeat(150))?;
            let f = Rc::new(RefCell::new(TextFile::load(Some(path))?));
            ids.push(reader.update(cx, |v, w, cx| {
                v.add_text(f, true, false, None, w, cx);
                v.nav.reading().unwrap()
            })?);
        }
        let h = show(reader, cx).await?;
        let normal = outer(h)?;
        reader.update(cx, |v, w, cx| {
            state(cx).config.minimap_rail = true;
            v.insert_column(ids[2], 1, false, w, cx);
            v.insert_column(ids[0], 2, false, w, cx);
            v.act(Cmd::ImmersiveFullscreen, w, cx);
        })?;
        mode(reader, cx, true).await?;
        for stacked in [false, true] {
            for &id in &ids {
                reader.update(cx, |v, w, cx| v.focus_pane(id, w, cx))?;
                until(reader, cx, "分栏焦点", |v, w, cx| {
                    v.split.as_ref().is_some_and(|s| {
                        s.stacked == stacked
                            && s.panes.len() == 3
                            && s.visible_ids()
                                .all(|id| v.pane_rail(id, w, cx).width == 12.)
                    }) && v.chrome.split_head == 0.
                        && v.nav.reading() == Some(id)
                        && v.app_fullscreen()
                        && w.is_fullscreen()
                })
                .await?;
            }
            key(reader, cx, "ctrl-f")?;
            ensure!(reader.update(cx, |v, _, cx| v.find_open(cx))?);
            key(reader, cx, "escape")?;
            ensure!(reader.update(cx, |v, _, cx| v.app_fullscreen() && !v.find_open(cx))?);
            reader.update(cx, |v, w, cx| v.act(Cmd::StackPanes, w, cx))?;
        }
        let handle = reader.update(cx, |_, w, _| w.window_handle())?;
        handle.update(cx, |_, w, cx| hover(w, cx, point(px(15.), px(2.))))?;
        click_button(reader, cx, true)?;
        mode(reader, cx, false).await?;
        ensure!(
            outer(h)? == normal
                && reader.update(cx, |v, _, cx| v.preferences(cx).minimap_rail
                    && v.split.is_some())?
        );
        Ok(())
    })
}

// 仅用被测 WebView2 的真实焦点 HWND；不用 GPUI shortcut 替代浏览器加速键回调。
async fn child_escape(reader: Reader, h: HWND, cx: &mut Async) -> Result<()> {
    until(reader, cx, "子窗口未获得焦点", |_, _, _| unsafe {
        IsChild(h, GetFocus()) != 0
    })
    .await?;
    unsafe {
        let child = GetFocus();
        ensure!(IsChild(h, child) != 0);
        for (msg, flags) in [(WM_KEYDOWN, 0x00010001), (WM_KEYUP, 0xc0010001)] {
            ensure!(PostMessageW(child, msg, VK_ESCAPE as usize, flags) != 0);
        }
    }
    mode(reader, cx, false).await
}

#[test]
#[ignore = "独立桌面、HTML 预览与扩展 WebView2；实际控制器、子窗按键和 DOM 用户手势"]
fn immersive_webview_roundtrip() -> Result<()> {
    run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("Preview.html");
        std::fs::write(&path, "<!doctype html><h1>Reader</h1>")?;
        let file = Rc::new(RefCell::new(TextFile::load(Some(path))?));
        let html = reader.update(cx, |v, w, cx| {
            v.add_text(file, true, false, None, w, cx);
            v.nav.reading().unwrap()
        })?;
        let h = show(reader, cx).await?;
        let handle = reader.update(cx, |_, w, _| w.window_handle())?;
        let normal = outer(h)?;
        web_bounds(html, cx).await?;
        reading::fold_top(reader, cx)?;
        let x = reader.update(cx, |v, _, _| px(v.chrome.title.w / 2.))?;
        reading::move_to(reader, cx, point(x, px(37.)))?;
        until(
            reader,
            cx,
            "普通把手只让位不拦截 Esc",
            |v, w, cx| {
                let p = &tab(cx, html).text().unwrap().page;
                p.live_bounds()
                    .is_some_and(|b| b.top >= (84. * w.scale_factor()).round() as i32)
                    && !p.captures_fullscreen_escape()
                    && v.toolbar_folded
            },
        )
        .await?;
        reading::tap(reader, cx, point(x, px(62.)))?;
        ensure!(reader.update(cx, |v, _, _| !v.toolbar_folded)?);
        let dir = tmp.path().join("plugins/test");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("plugin.toml"),
            r#"api=2
id="example"
name="Example"
version="1"
[[views]]
id="page"
title="Reader"
page="index.html"
"#,
        )?;
        std::fs::write(
            dir.join("index.html"),
            r#"<!doctype html><body>Reader<script>
const host=chrome.webview;
host.addEventListener("message",({data:m})=>{
 if(m.type==="init") host.postMessage({type:"view_bars",collapsed:false});
 if(m.type==="exit_fullscreen" && document.fullscreenElement) document.exitFullscreen();
});
document.onclick=()=>document.fullscreenElement ? document.exitFullscreen() : document.documentElement.requestFullscreen();
document.onfullscreenchange=()=>host.postMessage({type:"view_fullscreen"});
</script>"#,
        )?;
        let mut catalog = asakoview_plugin::Catalog::discover(&[tmp.path().join("plugins")], &[]);
        ensure!(catalog.installed.len() == 1);
        catalog.installed[0].plugin.enabled = true;
        let ext = reader.update(cx, |v, w, cx| {
            let a = state(cx);
            a.data_dir = Some(tmp.path().to_path_buf());
            a.mods.catalog = catalog;
            a.mods.index();
            v.add_view("example/page".into(), None, true, None, w, cx)
                .unwrap()
        })?;
        until(reader, cx, "扩展接入", |v, _, cx| {
            v.view_bars(cx).is_some()
        })
        .await?;
        for id in [html, ext] {
            reader.update(cx, |v, w, cx| v.activate(id, w, cx))?;
            click_button(reader, cx, false)?;
            mode(reader, cx, true).await?;
            let at = |v: &WorkspaceWindow, w: &Window, cx: &App, top: f32| {
                let real = if id == html {
                    tab(cx, html)
                        .text()
                        .unwrap()
                        .page
                        .live_bounds()
                        .map(|b| b.top)
                } else {
                    v.extensions.test_host(ext).and_then(|host| host.live_top())
                };
                real == Some((top * w.scale_factor()).round() as i32)
            };
            until(reader, cx, "提示避让", |v, w, cx| at(v, w, cx, 60.)).await?;
            until(reader, cx, "提示消退", |v, w, cx| at(v, w, cx, 5.)).await?;
            for (y, top) in [(1., 60.), (90., 5.)] {
                handle.update(cx, |_, w, cx| hover(w, cx, point(px(40.), px(y))))?;
                until(reader, cx, "悬停避让", |v, w, cx| at(v, w, cx, top)).await?;
            }
            if id == html {
                let size = reader.update(cx, |_, w, _| w.viewport_size())?;
                reading::move_to(reader, cx, point(size.width / 2., size.height - px(1.)))?;
                reading::tap(reader, cx, reading::tools_point()?)?;
                until(reader, cx, "WebView 四边", |v, w, cx| {
                    let p = &tab(cx, id).text().unwrap().page;
                    let px = |x: f32| (x * w.scale_factor()).round() as i32;
                    v.chrome.title.h == 0.
                        && v.tools_visible()
                        && p.captures_fullscreen_escape()
                        && p.live_bounds().is_some_and(|b| {
                            b.top == px(42.)
                                && b.left == px(5.)
                                && b.right == px(f32::from(size.width) - 5.)
                                && b.bottom == px(f32::from(size.height) - 80.)
                        })
                })
                .await?;
                reading::tap(reader, cx, reading::tools_point()?)?;
                reading::move_to(reader, cx, point(size.width / 2., px(160.)))?;
                until(reader, cx, "收回网页上下栏", |v, w, cx| {
                    at(v, w, cx, 5.) && !v.tools_visible()
                })
                .await?;
                cx.update(|cx| tab(cx, id).text().unwrap().page.focus_for_test())?;
            } else {
                for dom in [true, false, true] {
                    reader.update(cx, |v, _, _| {
                        v.extensions.test_host(ext).unwrap().click_for_test()
                    })??;
                    until(reader, cx, "嵌套 DOM", |v, w, _| {
                        v.fullscreen.dom().is_some() == dom
                            && w.is_fullscreen()
                            && v.app_fullscreen()
                    })
                    .await?;
                }
            }
            child_escape(reader, h, cx).await?;
            ensure!(
                outer(h)? == normal
                    && reader.update(cx, |v, _, _| v.fullscreen.dom().is_none()
                        && v.nav.active == Some(id))?
            );
        }
        until(reader, cx, "DOM 退出", |v, _, _| {
            v.extensions
                .test_host(ext)
                .unwrap()
                .fullscreen_element()
                .is_ok_and(|x| !x)
        })
        .await?;
        reader.update(cx, |v, w, cx| v.act(Cmd::Borderless, w, cx))?;
        until(reader, cx, "扩展 F10", |v, w, cx| {
            v.immersive_view(cx) && !v.frame.bare && !w.is_fullscreen()
        })
        .await?;
        reader.update(cx, |v, w, cx| v.act(Cmd::ImmersiveFullscreen, w, cx))?;
        mode(reader, cx, true).await?;
        ensure!(reader.update(cx, |v, _, cx| !v.immersive_view(cx))?);
        reader.update(cx, |v, _, _| {
            v.extensions.test_host(ext).unwrap().click_for_test()
        })??;
        until(reader, cx, "切签前 DOM", |v, _, _| {
            v.fullscreen.dom().is_some()
        })
        .await?;
        reader.update(cx, |v, w, cx| v.activate(html, w, cx))?;
        web_bounds(html, cx).await?;
        ensure!(reader.update(cx, |v, w, _| v.app_fullscreen()
            && v.fullscreen.dom().is_none()
            && w.is_fullscreen())?);
        reader.update(cx, |v, w, cx| v.activate(ext, w, cx))?;
        until(reader, cx, "切签清理 DOM", |v, _, _| {
            v.extensions
                .test_host(ext)
                .unwrap()
                .fullscreen_element()
                .is_ok_and(|x| !x)
        })
        .await?;
        handle.update(cx, |_, w, cx| hover(w, cx, point(px(40.), px(1.))))?;
        until(reader, cx, "退出按钮让位", |v, w, _| {
            v.extensions.test_host(ext).unwrap().live_top()
                == Some((60. * w.scale_factor()).round() as i32)
        })
        .await?;
        click_button(reader, cx, true)?;
        mode(reader, cx, false).await?;
        reader.update(cx, |v, _, _| {
            v.extensions.test_host(ext).unwrap().click_for_test()
        })??;
        until(reader, cx, "独立 DOM", |v, w, _| {
            v.fullscreen.dom().is_some() && w.is_fullscreen() && !v.app_fullscreen()
        })
        .await?;
        reader.update(cx, |v, w, cx| v.activate(html, w, cx))?;
        mode(reader, cx, false).await?;
        ensure!(outer(h)? == normal);
        Ok(())
    })
}

pub(crate) async fn paper_edges(
    reader: Reader,
    cx: &mut Async,
    paper: TabId,
    book: TabId,
) -> Result<()> {
    let before = cx.update(|cx| tab(cx, book).book_position().unwrap().current);
    key(reader, cx, "ctrl-shift-f11")?;
    mode(reader, cx, true).await?;
    let b = reader.update(cx, |v, w, cx| {
        let mut b = v.split.as_ref().unwrap().viewport(paper).unwrap();
        b.size.width = px(v.content_width(paper, w, cx));
        b
    })?;
    reading::move_to(reader, cx, point(b.center().x, b.bottom() - px(2.)))?;
    ensure!(reader.update(cx, |v, _, cx| v.hud_interactive(paper, cx)
        && v.full_bar_alpha(book) == 0.)?);
    for (x, page) in [(b.right() - px(28.), 1), (b.left() + px(28.), 0)] {
        reading::tap(reader, cx, point(x, b.center().y))?;
        until(reader, cx, "PDF 分栏边缘翻页", |v, _, cx| {
            v.nav.reading() == Some(paper) && doc(cx, paper).current() == page
        })
        .await?;
    }
    ensure!(cx.update(|cx| tab(cx, book).book_position().unwrap().current == before));
    key(reader, cx, "escape")?;
    mode(reader, cx, false).await?;
    reader.update(cx, |v, w, cx| v.focus_pane(book, w, cx))?;
    Ok(())
}
