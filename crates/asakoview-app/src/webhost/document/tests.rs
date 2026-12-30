//! STA 真机回归：宿主即使关闭页面脚本仍应取得滚动量、计算样式，且不丢 DOM 状态。
use super::*;
use std::{
    fs,
    time::{Duration, Instant},
};
use windows::Win32::System::Com::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

fn pump<T>(mut poll: impl FnMut() -> Option<T>) -> Result<T> {
    let until = Instant::now() + Duration::from_secs(18);
    loop {
        if let Some(value) = poll() {
            return Ok(value);
        }
        ensure!(Instant::now() < until, "WebView2 timeout");
        let mut msg = MSG::default();
        unsafe {
            if PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            } else {
                std::thread::sleep(Duration::from_millis(4));
            }
        }
    }
}
fn evaluate(host: &DocumentPreview, js: &str) -> Result<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    unsafe {
        host.0.web()?.ExecuteScript(
            &HSTRING::from(js),
            &ExecuteScriptCompletedHandler::create(Box::new(move |_, data| {
                let _ = tx.send(data);
                Ok(())
            })),
        )?;
    }
    pump(|| rx.try_recv().ok())
}
#[test]
#[ignore = "独立 STA，需要本机 WebView2 Runtime"]
fn document_native_roundtrip() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let html = tmp.path().join("网页 1.html");
    let css = tmp.path().join("主题 1.css");
    fs::write(&html, "saved")?;
    fs::write(&css, "body{color:black}")?;
    struct WindowGuard(HWND);
    impl Drop for WindowGuard {
        fn drop(&mut self) {
            unsafe {
                DestroyWindow(self.0.0);
                CoUninitialize();
            }
        }
    }
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let parent = WindowGuard(HWND(unsafe {
        CreateWindowExW(
            0,
            windows_sys::w!("STATIC"),
            std::ptr::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            600,
            400,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    }));
    let mut site = Site::new(
        "preview-native",
        &html,
        tmp.path(),
        Some(&css),
        Default::default(),
    )?;
    site.page=std::sync::Arc::from("<!doctype html><meta charset=utf-8><link rel=stylesheet href='主题 1.css?v=2'><body style='height:5000px'><input><script>window.ran=1</script>".as_bytes());
    site.sheet = Some(std::sync::Arc::from(
        ":root{--tone:red}body{color:var(--tone)}".as_bytes(),
    ));
    for scripts in [false, true] {
        site.policy.scripts = scripts;
        let (tx, rx) = async_channel::unbounded();
        let host = DocumentPreview::start(parent.0, site.clone(), tx)?;
        host.0.surface.place_native(
            parent.0,
            Default::default(),
            Some(RECT {
                right: 480,
                bottom: 320,
                ..Default::default()
            }),
        );
        let ready = || -> Result<()> {
            pump(|| match rx.try_recv() {
                Ok(Event::Ready) => Some(Ok(())),
                Ok(Event::Failed(e)) => Some(Err(anyhow::anyhow!(e))),
                _ => None,
            })?
        };
        ensure!(!host.printable());
        ready()?;
        // 验证实际控制器具有系统打印接口，但自动测试绝不弹出对话框或提交纸张。
        ensure!(host.printable());
        host.0.web()?.cast::<ICoreWebView2_16>()?;
        let js = "[!!window.ran,typeof window.asako,getComputedStyle(document.body).color]";
        let data = evaluate(&host, js)?;
        ensure!(
            data == format!(r#"[{scripts},"undefined","rgb(255, 0, 0)"]"#),
            "静态/脚本策略：{data}"
        );
        evaluate(
            &host,
            "document.querySelector('input').value='retained';scrollTo(0,300)",
        )?;
        if !scripts {
            evaluate(&host, "document.body.style.minWidth='1600px'")?;
            host.fit_width(true, 1.);
            let z = pump(|| match rx.try_recv() {
                Ok(Event::FitWidth(epoch, z)) if host.accepts_width(epoch) => Some(z),
                _ => None,
            })?;
            ensure!((0.25..1.).contains(&z));
            host.sync(z, false, None);
            let mut actual = 0.;
            unsafe {
                host.0
                    .surface
                    .controller
                    .get()
                    .unwrap()
                    .0
                    .ZoomFactor(&mut actual)?;
            }
            ensure!(
                (actual - z).abs() < 0.001,
                "WebView2 倍率 {actual}，期望 {z}"
            );
            host.fit_width(false, 1.);
            host.sync(1., false, None);
            evaluate(&host, "document.body.style.minWidth='';scrollTo(0,300)")?;
        }
        let green = Some(WebPaper([0xd2e3c7, 0x18221b, 0xc6d6bc, 0x004477, 0xc6d6bc]));
        host.sync(1., false, green);
        let bg = "getComputedStyle(document.body).backgroundColor";
        ensure!(evaluate(&host, bg)?.contains("210, 227, 199"));
        ensure!(
            evaluate(
                &host,
                "getComputedStyle(document.documentElement).getPropertyValue('--tone')"
            )?
            .contains("red")
        );
        let mut changed = site.clone();
        changed.sheet = Some(std::sync::Arc::from("body{color:blue}".as_bytes()));
        host.update(changed, vec![], true);
        ensure!(!host.printable(), "样式热换时不应打印旧版");
        ready()?;
        ensure!(host.printable());
        pump(|| {
            evaluate(&host, "getComputedStyle(document.body).color")
                .ok()
                .filter(|s| s.contains("0, 0, 255"))
        })?;
        ensure!(evaluate(&host, bg)?.contains("210, 227, 199"));
        host.sync(1., false, None);
        let after = evaluate(&host, "[document.querySelector('input').value,scrollY]")?;
        ensure!(after == r#"["retained",300]"#, "热换丢失页面：{after}");
        host.update(site.clone(), vec![], false);
        ready()?;
        ensure!(evaluate(&host, "scrollY")?.parse::<i32>()? > 290);
        // 没有 link 时只在预览 DOM 的 head 追加，不落盘。
        let mut no_link = site.clone();
        no_link.page = std::sync::Arc::from("<!doctype html><body>injection test".as_bytes());
        host.update(no_link, vec![], false);
        ready()?;
        ensure!(
            evaluate(
                &host,
                "document.head.querySelectorAll('link[data-asako-preview]').length"
            )? == "1"
        );
        ensure!(fs::read_to_string(&html)? == "saved");

        // 无样式网页仍由浏览器配对黑字白底；支持媒体查询的页面则原地跟随明暗。
        // 同时覆盖禁脚本与开脚本，确认没有为切色重载页面或丢掉用户输入。
        let mut plain = site.clone();
        plain.css = None;
        plain.sheet = None;
        plain.page = std::sync::Arc::from("<!doctype html><style>@media (prefers-color-scheme:dark){h2{color:orange}}</style><body>Plain<h2>CSS</h2><input>".as_bytes());
        host.update(plain, vec![], false);
        ready()?;
        evaluate(&host, "document.querySelector('input').value='still here'")?;
        for dark in [true, false] {
            host.sync(1., dark, None);
            let expected = if dark {
                "rgb(255, 165, 0)"
            } else {
                "rgb(0, 0, 0)"
            };
            // 失败时保留网页实际报告的偏好和色值，区分媒体查询未触发与样式未应用。
            let mut last = String::new();
            if let Err(err) = pump(|| {
                last = evaluate(&host, "[matchMedia('(prefers-color-scheme:dark)').matches,getComputedStyle(document.querySelector('h2')).color]").ok()?;
                (last == format!(r#"[{dark},"{expected}"]"#)).then_some(())
            }) {
                anyhow::bail!("切换 dark={dark}，脚本={scripts}，网页={last}：{err}");
            }
            let text = evaluate(
                &host,
                "[getComputedStyle(document.body).color,document.querySelector('input').value]",
            )?;
            ensure!(
                text == r#"["rgb(0, 0, 0)","still here"]"#,
                "默认字色或表单异常：{text}"
            );
            let mut bg = COREWEBVIEW2_COLOR::default();
            unsafe {
                host.0
                    .surface
                    .controller
                    .get()
                    .unwrap()
                    .0
                    .cast::<ICoreWebView2Controller2>()?
                    .DefaultBackgroundColor(&mut bg)?;
            }
            ensure!([bg.A, bg.R, bg.G, bg.B] == [255; 4], "默认黑字页面失去白底");
            host.sync(1., dark, green);
            let probe = "[getComputedStyle(document.body).backgroundColor,getComputedStyle(document.body).color,document.querySelectorAll('style[media=screen]').length]";
            let result = evaluate(&host, probe)?;
            ensure!(
                result == r#"["rgb(210, 227, 199)","rgb(24, 34, 27)",1]"#,
                "{result}"
            );
            unsafe {
                host.0.web()?.CallDevToolsProtocolMethod(
                    w!("Emulation.setEmulatedMedia"),
                    w!("{\"media\":\"print\"}"),
                    &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(()))),
                )?;
            }
            pump(|| {
                evaluate(&host, probe)
                    .ok()
                    .filter(|s| s.contains("rgb(0, 0, 0)") && !s.contains("210, 227, 199"))
            })?;
            unsafe {
                host.0.web()?.CallDevToolsProtocolMethod(
                    w!("Emulation.setEmulatedMedia"),
                    w!("{\"media\":\"screen\"}"),
                    &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(()))),
                )?;
            }
            host.sync(1., dark, None);
            ensure!(
                evaluate(
                    &host,
                    "document.querySelectorAll('style[media=screen]').length"
                )? == "0"
            );
            ensure!(
                evaluate(&host, "document.querySelector('input').value")?.contains("still here")
            );
        }
    }
    Ok(())
}
