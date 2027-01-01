//! 只操作隔离 AppState 创建的窗口。消息直接送到自己的 HWND，不移动系统鼠标，
//! 不注入全局按键，也不通过测试代码强制重绘（否则会漏掉图标不刷新的回归）。
use super::*;
use anyhow::{Context as _, Result, ensure};
use std::{cell::RefCell, rc::Rc};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    UI::WindowsAndMessaging::*,
};

pub(crate) mod immersive;

type Rect = (i32, i32, i32, i32);
type Button = (&'static str, isize, isize);
thread_local! {
    // 同进程有阅读、设置、图片编辑三扇窗口，分别记录最后一次 paint 的按钮中心。
    static BUTTONS: RefCell<HashMap<HWND, Button>> = RefCell::default();
}

pub(crate) fn probe(button: gpui::Stateful<Div>, name: &'static str) -> gpui::Stateful<Div> {
    if !matches!(name, "max" | "restore") {
        return button;
    }
    button.relative().child(
        gpui::canvas(
            |_, _, _| (),
            move |b, _, w, _| {
                let pt = b.center();
                let device = |p| (f32::from(p) * w.scale_factor()).round() as isize;
                let pos = device(pt.x) | device(pt.y) << 16;
                let width = device(w.viewport_size().width);
                BUTTONS.with_borrow_mut(|m| m.insert(frame::hwnd(w).unwrap(), (name, pos, width)));
            },
        )
        .absolute()
        .inset_0(),
    )
}

fn outer(h: HWND) -> Result<Rect> {
    let mut r = RECT::default();
    ensure!(unsafe { GetWindowRect(h, &mut r) } != 0);
    Ok((r.left, r.top, r.right, r.bottom))
}

/// 不用固定延时猜动画何时结束，等原生状态和已呈现按钮都到达目标。
async fn wait(h: HWND, zoom: bool, cx: &mut gpui::AsyncApp) -> Result<Rect> {
    let start = Instant::now();
    let expected = if zoom { "restore" } else { "max" };
    loop {
        let current = BUTTONS.with_borrow(|m| m.get(&h).copied());
        let actual = unsafe { IsZoomed(h) != 0 };
        // 隐藏建窗已绘制过一次默认尺寸，不能把那一帧的位置当作显示后的点击坐标。
        let mut client = RECT::default();
        ensure!(unsafe { GetClientRect(h, &mut client) } != 0);
        if actual == zoom
            && current
                .is_some_and(|(name, _, width)| name == expected && width == client.right as isize)
        {
            let r = outer(h)?;
            eprintln!("HWND={h:?} IsZoomed={zoom} 图标={expected} 外框={r:?}");
            return Ok(r);
        }
        ensure!(
            start.elapsed() < Duration::from_secs(5),
            "等待 {expected} 超时，IsZoomed={actual}，实绘={current:?}，外框={:?}",
            outer(h)?
        );
        cx.background_executor()
            .timer(Duration::from_millis(25))
            .await;
    }
}

fn click(h: HWND) -> Result<()> {
    let (_, pos, _) = BUTTONS.with_borrow(|m| m[&h]);
    unsafe {
        // 从标题拖带快速移到按钮时，Windows 在首个客户区 MouseMove 之前先问命中。
        // 这条路径可复现 GPUI 还持有上一次悬停位置的情况。
        let mut client = RECT::default();
        ensure!(GetClientRect(h, &mut client) != 0);
        let over_bar = (pos & !0xffff) | (client.right as isize / 2);
        SendMessageW(h, WM_MOUSEMOVE, 0, over_bar);
        let mut pt = windows_sys::Win32::Foundation::POINT {
            x: pos as u16 as i32,
            y: (pos >> 16) as i32,
        };
        ensure!(windows_sys::Win32::Graphics::Gdi::ClientToScreen(h, &mut pt) != 0);
        let screen = pt.x as u16 as isize | (pt.y as isize) << 16;
        let first = SendMessageW(h, WM_NCHITTEST, 0, screen);
        SendMessageW(h, WM_MOUSEMOVE, 0, pos);
        let hit = SendMessageW(h, WM_NCHITTEST, 0, screen);
        ensure!(
            first == HTCLIENT as isize && hit == HTCLIENT as isize,
            "按钮屏幕坐标=({}, {})，移入前命中={first}，移入后命中={hit}",
            pt.x,
            pt.y
        );
    }
    // 依次走 Windows 鼠标消息、GPUI 命中和应用 on_click，不直接调用被测的切换函数。
    for (msg, key) in [(WM_LBUTTONDOWN, 1), (WM_LBUTTONUP, 0)] {
        ensure!(unsafe { PostMessageW(h, msg, key, pos) } != 0);
    }
    Ok(())
}

/// 真正读回 WebView2 位置。若只看到 GPUI 的目标矩形或旧窗口的子控件，不能通过。
async fn web_bounds(id: TabId, cx: &mut gpui::AsyncApp) -> Result<Rect> {
    let start = Instant::now();
    loop {
        if let Some(r) = cx.update(|cx| tab(cx, id).text().unwrap().page.live_bounds()) {
            eprintln!(
                "WebView2=({}, {}, {}, {})",
                r.left, r.top, r.right, r.bottom
            );
            return Ok((r.left, r.top, r.right, r.bottom));
        }
        ensure!(
            start.elapsed() < Duration::from_secs(15),
            "WebView2 可见区域未同步"
        );
        cx.background_executor()
            .timer(Duration::from_millis(25))
            .await;
    }
}

async fn cycle(h: HWND, page: Option<TabId>, cx: &mut gpui::AsyncApp) -> Result<Rect> {
    // 测试模式的默认窗口是隐藏的。指定非零原点和小于工作区的尺寸，用四条边验证还原。
    unsafe {
        ShowWindow(h, SW_SHOW);
        ensure!(SetWindowPos(h, std::ptr::null_mut(), 38, 44, 920, 650, SWP_SHOWWINDOW) != 0);
    }
    let normal = wait(h, false, cx).await?;
    let web = if let Some(id) = page {
        Some(web_bounds(id, cx).await?)
    } else {
        None
    };
    click(h)?;
    let full = wait(h, true, cx).await?;
    ensure!(full != normal);
    if let (Some(id), Some(before)) = (page, web) {
        let after = web_bounds(id, cx).await?;
        ensure!(after.2 - after.0 > before.2 - before.0, "网页仍是原宽度");
    }
    click(h)?;
    ensure!(wait(h, false, cx).await? == normal, "还原位置或尺寸不同");
    if let (Some(id), Some(before)) = (page, web) {
        ensure!(web_bounds(id, cx).await? == before, "网页还原后错位");
    }
    click(h)?;
    ensure!(wait(h, true, cx).await? == full, "再次最大化尺寸不同");
    Ok(normal)
}

async fn exercise(reader: WindowHandle<WorkspaceWindow>, cx: &mut gpui::AsyncApp) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let html = tmp.path().join("页面.html");
    let css = tmp.path().join("reader.css");
    std::fs::write(&css, "h1{color:green}")?;
    std::fs::write(
        &html,
        "<!doctype html><link rel=stylesheet href='reader.css'><h1>AsakoView</h1>",
    )?;
    let file = Rc::new(RefCell::new(TextFile::load(Some(html.clone()))?));
    let (h, id) = reader.update(cx, |v, w, cx| {
        v.add_text(file, true, false, None, w, cx);
        (frame::hwnd(w).unwrap(), v.nav.reading().unwrap())
    })?;
    let normal = cycle(h, Some(id), cx).await?;

    // 系统恢复最小化的窗口应回到先前的最大化状态，再次点还原仍须找到原矩形。
    unsafe {
        ShowWindow(h, SW_MINIMIZE);
        ensure!(IsIconic(h) != 0);
        ShowWindow(h, SW_RESTORE);
    }
    wait(h, true, cx).await?;
    for bare in [true, false] {
        reader.update(cx, |v, w, cx| v.act(Cmd::Borderless, w, cx))?;
        let start = Instant::now();
        while reader.update(cx, |v, _, _| v.frame.moving() || v.frame.bare != bare)? {
            ensure!(start.elapsed() < Duration::from_secs(5), "无边框切换超时");
            cx.background_executor()
                .timer(Duration::from_millis(20))
                .await;
        }
    }
    wait(h, true, cx).await?;
    click(h)?;
    ensure!(wait(h, false, cx).await? == normal, "无边框覆盖了正常矩形");
    // 模拟系统已经命中标题拖动区后的原生双击，不借用中间按钮的回调。
    for zoom in [true, false] {
        unsafe {
            SendMessageW(h, WM_NCLBUTTONDBLCLK, HTCAPTION as usize, 0);
        }
        wait(h, zoom, cx).await?;
    }
    ensure!(outer(h)? == normal);

    // 用真实工作区的左半屏复现贴边后的几何，再由系统命令而非应用按钮最大化。
    // 不代替用户拖动桌面上的其他窗口，也不触发 Shell 的多窗口布局选择器。
    let mut area = RECT::default();
    unsafe {
        ensure!(SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0) != 0);
        ensure!(
            SetWindowPos(
                h,
                std::ptr::null_mut(),
                area.left,
                area.top,
                (area.right - area.left) / 2,
                area.bottom - area.top,
                SWP_NOZORDER
            ) != 0
        );
    }
    let docked = wait(h, false, cx).await?;
    unsafe {
        SendMessageW(h, WM_SYSCOMMAND, SC_MAXIMIZE as usize, 0);
    }
    wait(h, true, cx).await?;
    click(h)?;
    ensure!(wait(h, false, cx).await? == docked, "未还原至贴边矩形");

    // CSS 的关联页在窄窗和宽窗会切换上下/左右布局，不能只验全宽 HTML。
    let style = Rc::new(RefCell::new(TextFile::load(Some(css))?));
    let id = reader.update(cx, |v, w, cx| {
        v.add_text(style, true, false, None, w, cx);
        let id = v.nav.reading().unwrap();
        tab_mut(cx, id).text_mut().unwrap().page.select(html);
        cx.notify();
        id
    })?;
    cycle(h, Some(id), cx).await?;

    show_settings(None, SettingsPage::Reading, None, cx).await;
    let settings = cx
        .update(|cx| {
            cx.windows()
                .into_iter()
                .find_map(|h| h.downcast::<SettingsHost>())
        })
        .context("未创建独立设置窗")?;
    let hwnd = settings.update(cx, |_, w, _| frame::hwnd(w).unwrap())?;
    cycle(hwnd, None, cx).await?;

    // 使用独立图片编辑的真实入口和随仓库提供的图标，不必读取个人图片。
    let editor = cx.update(|cx| open_window(None, None, false, cx)).await?;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon.png");
    routing::open_editor(Some(editor), picture::EditRequest::Images(vec![path]), cx).await;
    let (hwnd, active) = editor.update(cx, |v, w, cx| {
        (frame::hwnd(w).unwrap(), v.has_image_editor(cx))
    })?;
    ensure!(active);
    cycle(hwnd, None, cx).await?;
    Ok(())
}

#[test]
#[ignore = "需要独立的 GPUI 消息循环和可见 Windows 桌面"]
fn saved_placement_roundtrip() -> Result<()> {
    run(async |reader, cx| {
        // 隔离配置默认隐藏原生窗口，只显示本测试创建的阅读窗；不读写用户的 settings.toml。
        let (h, scale) = reader.update(cx, |_, w, cx| {
            state(cx).config.remember_window_bounds = true;
            (frame::hwnd(w).unwrap(), w.scale_factor())
        })?;
        // 隐藏建窗的 CW_USEDEFAULT 不是最终布局。只由一次原生放置设置已知的四条边，
        // 不同时安排 GPUI 的异步初始放置，以免刚量完正常尺寸便又收到另一次移动。
        unsafe {
            ShowWindow(h, SW_SHOW);
            ensure!(
                SetWindowPos(
                    h,
                    std::ptr::null_mut(),
                    91,
                    77,
                    (810. * scale) as i32,
                    (570. * scale) as i32,
                    SWP_SHOWWINDOW
                ) != 0
            );
        }
        wait(h, false, cx).await?;
        let normal = reader
            .update(cx, |v, w, _| {
                v.sample_bounds(w);
                v.closing_bounds()
            })?
            .context("未采集普通窗口")?;
        click(h)?;
        wait(h, true, cx).await?;
        reader.update(cx, |v, w, cx| -> Result<()> {
            v.sample_bounds(w);
            let mut expected = normal;
            expected.maximized = true;
            ensure!(
                v.closing_bounds() == Some(expected),
                "最大化前后：{normal:?} → {:?}，系统还原矩形：{:?}",
                v.closing_bounds(),
                w.window_bounds()
            );
            v.frame.bare = true;
            ensure!(v.closing_bounds().is_none());
            v.frame.bare = false;
            let snapshot = v.session_snapshot(true, cx);
            state(cx).record_closing_windows(vec![snapshot], false);
            ensure!(app(cx).config.last_window_bounds == Some(expected));
            Ok(())
        })??;
        unsafe {
            ShowWindow(h, SW_MINIMIZE);
        }
        let minimized = reader.update(cx, |v, w, _| {
            v.sample_bounds(w);
            v.closing_bounds()
        })?;
        ensure!(minimized.is_none(), "最小化窗口不应提交几何");
        let restored = cx.update(|cx| open_window(None, None, false, cx)).await?;
        let h = restored.update(cx, |_, w, _| {
            w.activate_window();
            frame::hwnd(w).unwrap()
        })?;
        wait(h, true, cx).await?;
        click(h)?;
        wait(h, false, cx).await?;
        let actual = restored
            .update(cx, |v, w, _| {
                v.sample_bounds(w);
                v.closing_bounds()
            })?
            .context("恢复后未采集普通窗口")?;
        ensure!(normal == actual, "还原矩形不一致：{normal:?} → {actual:?}");
        Ok(())
    })
}

#[test]
#[ignore = "需要独立的 GPUI 消息循环、可见 Windows 桌面和 WebView2"]
fn native_zoom_roundtrip() -> Result<()> {
    run(exercise)
}

/// 每个真窗测试单独启动，只共用隔离配置和销毁顺序，不跨进程共享 UI 状态。
pub(crate) fn run(
    exercise: impl AsyncFnOnce(WindowHandle<WorkspaceWindow>, &mut gpui::AsyncApp) -> Result<()>
    + 'static,
) -> Result<()> {
    run_with(gpui_platform::application(), exercise)
}

fn run_with(
    application: gpui::Application,
    exercise: impl AsyncFnOnce(WindowHandle<WorkspaceWindow>, &mut gpui::AsyncApp) -> Result<()>
    + 'static,
) -> Result<()> {
    let done = Rc::new(RefCell::new(None));
    let result = done.clone();
    application.with_assets(icons::Assets).run(move |cx| {
        cx.set_global(AppState::new(true));
        state(cx).config.reduce_motion = true;
        let open = open_window(None, None, false, cx);
        cx.spawn(async move |cx| {
            *done.borrow_mut() = Some(async { exercise(open.await?, cx).await }.await);
            // 必须在 STA 消息泵仍工作时释放控制器和可见窗口。否则 COM 退出期间的
            // WM_ACTIVATE 还可能调用已经销毁线程局部缓存的 AccessKit。
            cx.update(AppState::shutdown);
            for window in cx.update(|cx| cx.windows()) {
                let _ = window.update(cx, |_, w, _| w.remove_window());
            }
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    result.take().context("窗口回归未结束")?
}
