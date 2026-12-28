//! 独立 STA 串行使用一个不可见的 WebView2。消息泵在等待时休眠，超时退出
//! 当前控制器而不是中断 COM 回调；迟到的回包只会进入已经废弃的通道。
use anyhow::{Context, Result, bail, ensure};
use std::{
    cell::Cell,
    io::Read,
    path::PathBuf,
    sync::{Mutex, mpsc},
    time::{Duration, Instant},
};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        UI::Shell::SHCreateMemStream,
    },
    core::{HSTRING, Interface, PCWSTR, PWSTR, w},
};
use windows_sys::Win32::{
    Foundation::WAIT_FAILED, System::Threading::GetCurrentThreadId, UI::WindowsAndMessaging::*,
};

// 端到端测试记录实际脚本请求，而非仅凭 WebView 能否打开来判断是否依赖分块。
#[cfg(test)]
pub(super) static SCRIPT_REQUESTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

const INDEX: &str = "https://mermaid.asako.invalid/index.html";
const SCRIPT: &str = "https://mermaid.asako.invalid/mermaid.min.js";
const HTML: &[u8] =
    br#"<!doctype html><meta charset="utf-8"><script src="/mermaid.min.js"></script>"#;
const COLD: Duration = Duration::from_secs(12);
const HOT: Duration = Duration::from_secs(4);
const RUNTIME: &str = "无法启动离线图表引擎，请安装或更新 Microsoft Edge WebView2 运行时后重试";

struct Job {
    request: String,
    reply: mpsc::Sender<Result<String>>,
    expires: Instant,
}
struct Queue {
    jobs: mpsc::SyncSender<Job>,
    thread: u32,
}

pub(super) fn render(request: String) -> Result<String> {
    // 媒体调度器通常只放行一张图。额外入口也有背压和总截止时间，不能无限累积源码。
    static QUEUE: Mutex<Option<Queue>> = Mutex::new(None);
    let (reply, result) = mpsc::channel();
    let expires = Instant::now() + COLD + HOT;
    {
        let mut queue = QUEUE.lock().unwrap();
        if queue.is_none() {
            let (jobs, rx) = mpsc::sync_channel(4);
            let (sender, ready) = mpsc::channel();
            std::thread::Builder::new()
                .name("mermaid-sta".into())
                .spawn(move || {
                    // PostThreadMessage 要求接收线程已经建立 USER 消息队列。
                    unsafe {
                        PeekMessageW(&mut MSG::default(), std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
                        if sender.send(GetCurrentThreadId()).is_err() {
                            return;
                        }
                        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() {
                            run(rx);
                            CoUninitialize();
                        }
                    }
                })?;
            *queue = Some(Queue {
                jobs,
                thread: ready.recv_timeout(COLD)?,
            });
        }
        let q = queue.as_ref().unwrap();
        match q.jobs.try_send(Job {
            request,
            reply,
            expires,
        }) {
            Ok(()) if unsafe { PostThreadMessageW(q.thread, WM_NULL, 0, 0) } != 0 => {}
            Err(mpsc::TrySendError::Full(_)) => bail!("图表排版队列已满，请稍后重试"),
            _ => {
                *queue = None;
                bail!("{RUNTIME}");
            }
        }
    }
    result
        .recv_timeout(expires.saturating_duration_since(Instant::now()))
        .context("图表排版线程未响应，请重试")?
}

fn run(rx: mpsc::Receiver<Job>) {
    let mut host = None;
    loop {
        match rx.try_recv() {
            Ok(job) => {
                if Instant::now() >= job.expires {
                    continue;
                }
                let answer = (|| {
                    if host.is_none() {
                        host = Some(
                            Host::open((Instant::now() + COLD).min(job.expires))
                                .context(RUNTIME)?,
                        );
                    }
                    let h = host.as_ref().unwrap();
                    unsafe {
                        h.web.PostWebMessageAsJson(&HSTRING::from(&job.request))?;
                    }
                    receive(&h.messages, (Instant::now() + HOT).min(job.expires))
                })();
                // 语法错误已经在 JS 的 finally 中清空画布；只在进程/通信故障时重启。
                let result = match answer {
                    Ok(s) if s.starts_with("error:") => Err(anyhow::anyhow!("{}", &s[6..])),
                    Ok(s) => Ok(s),
                    Err(e) => {
                        host = None;
                        Err(e)
                    }
                };
                let _ = job.reply.send(result);
            }
            Err(mpsc::TryRecvError::Disconnected) => return,
            Err(mpsc::TryRecvError::Empty) => unsafe {
                let mut msg = MSG::default();
                if GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) <= 0 {
                    return;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            },
        }
    }
}

/// 等环境、控制器和排版回包时都要继续派发 STA 的原生消息。每派发一次就重查
/// 截止时间，既不靠轮询空转，也不让连续消息掩盖超时。
fn receive<T>(rx: &mpsc::Receiver<T>, deadline: Instant) -> Result<T> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        ensure!(!remaining.is_zero(), "图表排版超时，请简化图表后重试");
        match rx.try_recv() {
            Ok(value) => return Ok(value),
            Err(mpsc::TryRecvError::Disconnected) => bail!("图表排版器已关闭"),
            Err(mpsc::TryRecvError::Empty) => {}
        }
        unsafe {
            let mut msg = MSG::default();
            if PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                ensure!(msg.message != WM_QUIT);
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            } else {
                ensure!(
                    MsgWaitForMultipleObjectsEx(
                        0,
                        std::ptr::null(),
                        remaining.as_millis() as u32 + 1,
                        QS_ALLINPUT,
                        MWMO_INPUTAVAILABLE
                    ) != WAIT_FAILED
                );
            }
        }
    }
}

struct Hidden(HWND);
impl Drop for Hidden {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.0.0);
        }
    }
}
struct Controller(ICoreWebView2Controller);
impl Drop for Controller {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.Close();
        }
    }
}

struct Host {
    web: ICoreWebView2,
    messages: mpsc::Receiver<String>,
    // 字段按声明顺序释放：先关闭控制器，再销毁 HWND，最后释放独占目录。
    _controller: Controller,
    _window: Hidden,
    _profile: crate::web_login::Profile,
}

impl Host {
    fn open(deadline: Instant) -> Result<Self> {
        let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA")?)
            .join("AsakoView/webview-mermaid");
        ensure!(root.is_absolute());
        // 上次退出时 Chromium 可能尚未释放文件；只回收失去独占锁的自有目录。
        crate::web_login::sweep_in(&root, "diagram-");
        let profile = crate::web_login::Profile::create_in(&root, "diagram-")?;
        unsafe {
            // 系统 STATIC 类不注册自定义窗口过程。没有 WS_VISIBLE、ShowWindow 或焦点切换；
            // 工具窗在屏幕外，控制器自身也不显示。
            let parent = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC").as_ptr(),
                std::ptr::null(),
                WS_POPUP,
                -32000,
                -32000,
                1,
                1,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            ensure!(!parent.is_null());
            let window = Hidden(HWND(parent));
            let options = CoreWebView2EnvironmentOptions::default();
            options.set_exclusive_user_data_folder_access(true);
            // 禁止预取和域名解析作为纵深防护。资源是否允许只由下面的精确匹配决定。
            options.set_additional_browser_arguments(
                r#"--disable-background-networking --disable-quic --dns-prefetch-disable --host-resolver-rules="MAP * ~NOTFOUND""#.into());
            let options: ICoreWebView2EnvironmentOptions = options.into();
            let (tx, rx) = mpsc::channel();
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                &HSTRING::from(profile.path().as_os_str()),
                &options,
                &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, env| {
                    let _ = tx.send(hr.map(|_| env));
                    Ok(())
                })),
            )?;
            let env = receive(&rx, deadline)??
                .context("environment")?
                .cast::<ICoreWebView2Environment10>()?;
            // 即使机器策略覆盖 UDF，也绝不在其他用户目录中创建控制器。
            let mut path = PWSTR::null();
            env.UserDataFolder(&mut path)?;
            ensure!(
                PathBuf::from(take_pwstr(path)).canonicalize()? == profile.path().canonicalize()?
            );
            let private = env.CreateCoreWebView2ControllerOptions()?;
            private.SetIsInPrivateModeEnabled(true)?;
            let (tx, rx) = mpsc::channel();
            env.CreateCoreWebView2ControllerWithOptions(
                window.0,
                &private,
                &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, ctrl| {
                    let _ = tx.send(hr.map(|_| ctrl.map(Controller)));
                    Ok(())
                })),
            )?;
            let controller = receive(&rx, deadline)??.context("controller")?;
            controller.0.SetIsVisible(false)?;
            controller.0.SetBounds(RECT {
                left: 0,
                top: 0,
                right: 1024,
                bottom: 768,
            })?;
            controller
                .0
                .cast::<ICoreWebView2Controller4>()?
                .SetAllowExternalDrop(false)?;
            let web = controller.0.CoreWebView2()?;
            // 只复用拒绝权限、下载、框架、弹窗、外部协议及宿主对象的策略，不创建插件宿主。
            crate::webhost::restrict(&web)?;
            resources(&web)?;
            let first = Cell::new(true);
            web.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    if let Some(a) = args {
                        let mut uri = PWSTR::null();
                        if !first.replace(false)
                            || a.Uri(&mut uri).is_err()
                            || take_pwstr(uri) != INDEX
                        {
                            a.SetCancel(true)?;
                        }
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            let (tx, messages) = mpsc::channel();
            web.add_WebMessageReceived(
                &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                    if let Some(a) = args {
                        let mut uri = PWSTR::null();
                        a.Source(&mut uri)?;
                        if take_pwstr(uri) == INDEX {
                            let mut raw = PWSTR::null();
                            a.TryGetWebMessageAsString(&mut raw)?;
                            let _ = tx.send(take_pwstr(raw));
                        }
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            // 之后被策略取消的导航同样会发完成事件，不能因此重复注入或重复回复。
            let initialized = Cell::new(false);
            web.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |web, _| {
                    if let Some(web) = web
                        && !initialized.replace(true)
                    {
                        let mut uri = PWSTR::null();
                        web.Source(&mut uri)?;
                        if take_pwstr(uri) == INDEX {
                            web.ExecuteScript(&HSTRING::from(include_str!("render.js")), None)?;
                        }
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            web.Navigate(&HSTRING::from(INDEX))?;
            ensure!(
                receive(&messages, deadline)? == "ready",
                "内置 Mermaid 加载失败"
            );
            Ok(Self {
                web,
                messages,
                _controller: controller,
                _window: window,
                _profile: profile,
            })
        }
    }
}

/// 官方 npm mermaid@13.0.0 的 dist/mermaid.min.js，原字节用 flate2 最佳 gzip 压缩。
/// 只在首图启动时解压；内存响应禁止磁盘缓存，HTML 也不允许加载内联或异源脚本。
fn resources(web: &ICoreWebView2) -> Result<()> {
    let mut js = Vec::new();
    flate2::read::GzDecoder::new(&include_bytes!("../../assets/mermaid.min.js.gz")[..])
        .read_to_end(&mut js)?;
    unsafe {
        let web = web.cast::<ICoreWebView2_22>()?;
        let env = web.Environment()?;
        web.AddWebResourceRequestedFilterWithRequestSourceKinds(
            w!("*"),
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
            COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
        )?;
        web.add_WebResourceRequested(&WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(a) = args else { return Ok(()) };
            // 先给拒绝响应。读取 URI 或建立流失败时不能回落到真正的网络请求。
            a.SetResponse(&env.CreateWebResourceResponse(None, 403, w!("Forbidden"), PCWSTR::null())?)?;
            let mut uri = PWSTR::null();
            a.Request()?.Uri(&mut uri)?;
            let uri = take_pwstr(uri);
            #[cfg(test)]
            {
                let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
                a.ResourceContext(&mut context)?;
                if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT {
                    SCRIPT_REQUESTS.lock().unwrap().push(uri.clone());
                }
            }
            let (bytes, mime) = match uri.as_str() {
                INDEX => (HTML, "text/html"),
                SCRIPT => (js.as_slice(), "application/javascript"),
                _ => return Ok(()),
            };
            let Some(stream) = SHCreateMemStream(Some(bytes)) else { return Ok(()) };
            let headers = HSTRING::from(format!(
                "Content-Type: {mime}; charset=utf-8\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; script-src {SCRIPT}; base-uri 'none'; form-action 'none'"));
            a.SetResponse(&env.CreateWebResourceResponse(&stream, 200, w!("OK"), &headers)?)
        })), &mut 0)?;
    }
    Ok(())
}
