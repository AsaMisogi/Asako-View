//! 远端网页登录。这里只持有一次性的 InPrivate 控制器；与本地扩展页没有
//! 消息、脚本、虚拟域或用户目录上的继承关系。所有 COM 操作留在窗口 STA。
use crate::{WorkspaceWindow, app, extensions, mods, state, tr};
use anyhow::{Context as _, Result, ensure};
use asakoview_plugin::{
    LoginCommitOutcome, LoginCookie, LoginLease, LoginSameSite, ProxyPlan, Script,
    SessionCheckpoint, WebLoginSpec,
};
use gpui::AppContext;
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    fs,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::Arc,
    time::Instant,
};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    Win32::Foundation::{HWND, RECT},
    core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR},
};
use windows_sys::Win32::Graphics::Gdi as gdi;
use windows_sys::Win32::{System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*};

pub struct Login {
    pub run: usize,
    pub plugin: String,
    pub activation: u64,
    pub script: Script,
    pub spec: WebLoginSpec,
    pub root: String,
    pub stop: Rc<mods::Stop>,
    pub handle: gpui::WindowHandle<WorkspaceWindow>,
    pub req: extensions::Request,
}

type Batch = Result<Vec<LoginCookie>, &'static str>;
type Signal = async_channel::Sender<Batch>;

fn elapsed(deadline: Instant) -> &'static str {
    if Instant::now() >= deadline {
        "Timeout"
    } else {
        "cancelled"
    }
}

impl Login {
    pub async fn run(
        &self,
        checkpoint: SessionCheckpoint,
        cx: &mut gpui::AsyncApp,
    ) -> Result<serde_json::Value, String> {
        let deadline = self.req.deadline;
        let key = (self.plugin.clone(), self.spec.session().to_owned());
        let current = |v: &WorkspaceWindow, cx: &gpui::App| {
            let a = app(cx);
            !a.blocked()
                && !a.shutting_down
                && !a.mods.loading
                && !self.stop.stopped()
                && a.mods.activations.get(&self.plugin) == Some(&self.activation)
                && v.extensions.live(&self.req)
                && v.request_visible(&self.req, cx)
        };
        // 先占位再异步读取 DPAPI，两个窗口同时请求也只会创建一个控制器。
        let (dir, name) = self
            .handle
            .update(cx, |v, w, cx| -> Result<_, &'static str> {
                if !self.req.login {
                    return Err("unsupported");
                }
                if !current(v, cx) || Instant::now() >= deadline {
                    return Err(elapsed(deadline));
                }
                let a = state(cx);
                let dir = a.data_dir.clone().ok_or("unavailable")?;
                let name = a
                    .mods
                    .catalog
                    .installed
                    .iter()
                    .find(|i| i.plugin.manifest.id == self.plugin)
                    .ok_or("cancelled")?
                    .plugin
                    .manifest
                    .name
                    .clone();
                a.mods.reserve_login(key, self.run, w.is_window_active())?;
                Ok((dir, name))
            })
            .map_err(|_| "cancelled")??;
        let (tx, rx) = async_channel::bounded(1);
        let wake = tx.clone();
        let (script, spec, root) = (self.script.clone(), self.spec.clone(), self.root.clone());
        let plugin = self.plugin.clone();
        let (lease, profile, args) = cx
            .background_spawn(async move {
                if !valid_root(&dir, &plugin) {
                    return Err("unavailable");
                }
                let lease = script
                    .prepare_login(
                        &root,
                        &spec,
                        &checkpoint,
                        Some(Arc::new(move || {
                            let _ = wake.try_send(Err("cancelled"));
                        })),
                    )
                    .map_err(|e| {
                        if e.to_string() == "login_busy" {
                            "busy"
                        } else {
                            "cancelled"
                        }
                    })?;
                let args = route(&spec).map_err(|_| "proxy_unsupported")?;
                let profile = Profile::create(&dir).map_err(|_| "profile_failed")?;
                Ok::<_, &'static str>((lease, profile, args))
            })
            .await?;
        let cancel = lease.clone();
        let stop = tx.clone();
        self.stop.on_stop.replace(Some(Box::new(move || {
            cancel.cancel();
            let _ = stop.try_send(Err("cancelled"));
        })));
        // 仅开窗前要求宿主为前台；之后焦点自然在登录窗中，不能拿失焦当取消。
        let dialog = self
            .handle
            .update(cx, |v, w, cx| -> Result<_, &'static str> {
                if !current(v, cx) || !lease.is_current() || Instant::now() >= deadline {
                    return Err(elapsed(deadline));
                }
                let parent = crate::tray::native(w).ok_or("unavailable")?;
                if !w.is_window_active() || unsafe { GetForegroundWindow() } != parent {
                    return Err("inactive");
                }
                let dialog = Dialog::new(
                    HWND(parent),
                    w.scale_factor(),
                    &name,
                    &self.plugin,
                    self.spec.clone(),
                    lease.clone(),
                    tx,
                )
                .map_err(|_| "window_failed")?;
                dialog.start(profile, args).map_err(|_| "browser_failed")?;
                Ok(dialog)
            })
            .map_err(|_| "cancelled")??;
        let timeout = Rc::downgrade(&dialog);
        let timer = cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(deadline.saturating_duration_since(Instant::now()))
                .await;
            if let Some(d) = timeout.upgrade() {
                d.fail("Timeout");
            }
        });
        let batch = rx.recv().await.map_err(|_| "cancelled")??;
        if !lease.is_current() || self.stop.stopped() || Instant::now() >= deadline {
            return Err(elapsed(deadline).into());
        }
        let flag = self.stop.flag.clone();
        let result = cx
            .background_spawn(async move { lease.commit_login(&batch, deadline, &flag) })
            .await;
        drop(timer);
        drop(dialog);
        match result {
            LoginCommitOutcome::Committed => Ok(serde_json::json!({"ok":true})),
            LoginCommitOutcome::Stale => Err(elapsed(deadline).into()),
            LoginCommitOutcome::Failed => Err("commit_failed".into()),
        }
    }
}

// WebView2 支持从环境及策略追加浏览器参数（末项生效），也能覆盖用户目录。
// 不能证明隔离或代理唯一时，拒绝打开，不尝试让 Chromium 自行决定下一条线路。
fn no_overrides() -> bool {
    use windows_sys::Win32::System::Registry::*;
    for key in [
        "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
        "WEBVIEW2_USER_DATA_FOLDER",
        "WEBVIEW2_BROWSER_EXECUTABLE_FOLDER",
        "WEBVIEW2_PIPE_FOR_SCRIPT_DEBUGGER",
    ] {
        if std::env::var_os(key).is_some_and(|s| !s.is_empty()) {
            return false;
        }
    }
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for path in [
            r"Software\Policies\Microsoft\EdgeWebView",
            r"Software\Policies\Microsoft\Edge",
        ] {
            // 只检测策略是否存在，不读取或输出代理的值。
            for name in [
                "ProxySettings",
                "ProxyMode",
                "ProxyServer",
                "ProxyPacUrl",
                "ProxyBypassList",
            ] {
                let result = unsafe {
                    RegGetValueW(
                        hive,
                        HSTRING::from(path).as_ptr(),
                        HSTRING::from(name).as_ptr(),
                        RRF_RT_ANY,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    )
                };
                if !matches!(result, 2 | 3) {
                    return false;
                }
            }
        }
        for item in [
            "AdditionalBrowserArguments",
            "BrowserExecutableFolder",
            "UserDataFolder",
        ] {
            let path = HSTRING::from(format!(r"Software\Policies\Microsoft\Edge\WebView2\{item}"));
            let mut h = std::ptr::null_mut();
            let result = unsafe { RegOpenKeyExW(hive, path.as_ptr(), 0, KEY_READ, &mut h) };
            if result == 0 {
                unsafe {
                    RegCloseKey(h);
                }
            }
            if !matches!(result, 2 | 3) {
                return false;
            }
        }
    }
    true
}
struct Route {
    args: String,
    // 显式指定的代理或直连对整个隔离浏览器生效；默认代理还可能有逐域例外。
    check_resources: Option<ProxyPlan>,
}
fn route(spec: &WebLoginSpec) -> Result<Route> {
    ensure!(no_overrides());
    let plan = spec.proxy().for_url(spec.url().as_str())?;
    for target in spec
        .allowed_origins()
        .iter()
        .map(String::as_str)
        .chain([spec.cookie_url().as_str()])
    {
        ensure!(spec.proxy().for_url(target)? == plan);
    }
    let check_resources = matches!(spec.proxy(), ProxyPlan::Default).then(|| plan.clone());
    let args = match plan {
        ProxyPlan::Default => anyhow::bail!("proxy_unsupported"),
        ProxyPlan::Direct => "--no-proxy-server".into(),
        ProxyPlan::Proxy(proxy) => {
            // 单一已规范化 HTTP(S) 端点，无 PAC、无 DIRECT 候选；移除浏览器隐式
            // 本机地址绕过规则。参数只传专属环境，不修改进程和系统代理。
            let host = proxy.host();
            ensure!(
                host.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".-_[]:".contains(&c))
            );
            format!(
                "--proxy-server={}://{}:{} --proxy-bypass-list=<-loopback> --disable-quic --force-webrtc-ip-handling-policy=disable_non_proxied_udp",
                proxy.scheme(),
                host,
                proxy.port()
            )
        }
    };
    Ok(Route {
        args,
        check_resources,
    })
}

/// 一个 WebView 环境只能使用一条浏览器线路。第三方验证框架本身不受顶层
/// 白名单限制，但若默认代理按域给它指定了另一条线路，就在发出请求前拒绝。
/// 只缓存当前登录窗已检查的来源；不记录含参数的请求地址。
fn guard_resources(web: &ICoreWebView2, dialog: Weak<Dialog>, plan: ProxyPlan) -> Result<()> {
    let checked = RefCell::new(std::collections::HashSet::new());
    unsafe {
        let web = web.cast::<ICoreWebView2_22>()?;
        let env = web.Environment()?;
        web.AddWebResourceRequestedFilterWithRequestSourceKinds(
            windows::core::w!("https://*"),
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
            COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
        )?;
        web.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let permitted = || -> Result<()> {
                    let mut uri = PWSTR::null();
                    args.Request()?.Uri(&mut uri)?;
                    let origin = url::Url::parse(&take_pwstr(uri))?
                        .origin()
                        .ascii_serialization();
                    if !checked.borrow().contains(&origin) {
                        ensure!(ProxyPlan::Default.for_url(&origin)? == plan);
                        checked.borrow_mut().insert(origin);
                    }
                    Ok(())
                };
                if permitted().is_err() {
                    if let Some(d) = dialog.upgrade() {
                        d.fail("proxy_unsupported");
                    }
                    args.SetResponse(&env.CreateWebResourceResponse(
                        None,
                        403,
                        windows::core::w!("Forbidden"),
                        PCWSTR::null(),
                    )?)?;
                }
                Ok(())
            })),
            &mut 0,
        )?;
    }
    Ok(())
}
pub fn supported(web: &ICoreWebView2) -> bool {
    let check = || -> Result<()> {
        unsafe {
            web.cast::<ICoreWebView2_22>()?;
            web.cast::<ICoreWebView2_14>()?;
            web.cast::<ICoreWebView2_13>()?.Profile()?;
            let w = web.cast::<ICoreWebView2_2>()?;
            w.CookieManager()?;
            let env = w.Environment()?.cast::<ICoreWebView2Environment10>()?;
            let opt = env.CreateCoreWebView2ControllerOptions()?;
            opt.SetIsInPrivateModeEnabled(true)?;
            let mut yes = BOOL::default();
            opt.IsInPrivateModeEnabled(&mut yes)?;
            ensure!(yes.as_bool());
            Ok(())
        }
    };
    check().is_ok() && no_overrides()
}

// 每次登录在宿主的独立临时根创建随机目录，锁文件在 UDF 外部；浏览器退出
// 事件之前不能删除目录。崩溃后只清理带本协议锁且已不被任何实例持有的目录。
fn real_dir(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.is_dir() && m.file_attributes() & 0x400 == 0)
}
/// 首次授权时子目录允许尚未创建；已有目录不能是文件、联接或符号链接。
/// 探测时检查一次，提交脚本会话给后台前重新核实，避免缓存旧挂载的检查结果。
pub(crate) fn valid_root(base: &Path, id: &str) -> bool {
    let data = base.join("plugin-data");
    base.is_absolute()
        && base.to_str().is_some()
        && real_dir(base)
        && [
            data.join(extensions::data_key(id)),
            data,
            base.join("login-temp"),
        ]
        .iter()
        .all(|p| match p.symlink_metadata() {
            Ok(m) => m.is_dir() && m.file_attributes() & 0x400 == 0,
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        })
}
pub(crate) struct Profile {
    lock: fs::File,
    dir: tempfile::TempDir,
}
impl Profile {
    fn create(base: &Path) -> Result<Self> {
        Self::create_in(&base.join("login-temp"), "login-")
    }

    /// 只共享临时目录的锁与回收协议。不同用途传入不同根目录，每次新建独占的 UDF。
    pub(crate) fn create_in(root: &Path, prefix: &str) -> Result<Self> {
        fs::create_dir_all(root)?;
        ensure!(real_dir(root));
        let dir = tempfile::Builder::new()
            .prefix(prefix)
            .rand_bytes(20)
            .tempdir_in(root)?;
        let lock = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .share_mode(0)
            .open(dir.path().join("active.lock"))?;
        fs::create_dir(dir.path().join("profile"))?;
        Ok(Self { lock, dir })
    }
    pub(crate) fn path(&self) -> PathBuf {
        self.dir.path().join("profile")
    }
    pub(crate) fn release(self) {
        // WebView 偶尔仍在收尾文件。删不掉时下次启动仍可回收。
        let _ = std::thread::Builder::new()
            .name("login-clean".into())
            .spawn(move || {
                let Self { lock, dir } = self;
                // 保留锁标记直到实际删除成功；失败的目录必须能被下一次启动识别。
                let path = dir.keep();
                let cleaned = fs::remove_dir_all(path.join("profile")).is_ok();
                drop(lock);
                if cleaned {
                    let _ = fs::remove_dir_all(path);
                }
            });
    }
}
pub fn sweep(base: &Path) {
    if real_dir(base) {
        sweep_in(&base.join("login-temp"), "login-");
    }
}

/// 只清理自身前缀、随机名长度和独占锁均符合协议的临时目录。
pub(crate) fn sweep_in(root: &Path, prefix: &str) {
    if !real_dir(root) {
        return;
    }
    let Ok(dirs) = fs::read_dir(root) else { return };
    for item in dirs.flatten() {
        let path = item.path();
        if !real_dir(&path)
            || !item
                .file_name()
                .to_str()
                .and_then(|n| n.strip_prefix(prefix))
                .is_some_and(|n| n.len() == 20 && n.bytes().all(|c| c.is_ascii_alphanumeric()))
        {
            continue;
        }
        let Ok(lock) = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path.join("active.lock"))
        else {
            continue;
        };
        let profile = path.join("profile");
        if let Err(e) = fs::remove_dir_all(profile)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            continue;
        }
        drop(lock);
        let _ = fs::remove_dir_all(path);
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
// 登录窗口的原生控件不经过 GPUI 布局。用实际显示器缩放创建字体，跨屏时
// 必须先为控件切换到新字体，再释放旧 GDI 对象，不能复用位图系统字体。
struct Font(gdi::HFONT);
impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            gdi::DeleteObject(self.0);
        }
    }
}
impl Font {
    fn new(height: i32, weight: u32) -> Result<Self> {
        let font = unsafe {
            gdi::CreateFontW(
                -height,
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                gdi::DEFAULT_CHARSET.into(),
                0,
                0,
                gdi::CLEARTYPE_QUALITY.into(),
                0,
                windows_sys::w!("Segoe UI"),
            )
        };
        ensure!(!font.is_null());
        Ok(Self(font))
    }
}

// 先按租约和顶层导航号过滤事件，再读取完成状态。宿主拒绝资源时会先撤销
// 租约再返回 403，因而迟到的完成事件不能让这类拒绝重新进入就绪状态。
fn current_navigation(live: bool, submitted: bool, current: u64, id: u64) -> bool {
    live && !submitted && current == id
}

fn allowed_origin(spec: &WebLoginSpec, uri: &str) -> Option<url::Origin> {
    // 在规范化之前用原始地址做完整校验，不能用解析后丢失用户信息的 origin 代替。
    if !spec.allows_navigation(uri) {
        return None;
    }
    Some(url::Url::parse(uri).ok()?.origin())
}

#[derive(Clone, Copy, Default)]
struct NavigationStatus {
    success: bool,
    error: COREWEBVIEW2_WEB_ERROR_STATUS,
    http: Option<i32>,
}

/// 只判断用户能否继续操作当前页面，返回值是可显示的来源，不代表已登录。
/// 成功的同文档导航可能没有 HTTP 状态码；失败时则必须有真正的 HTTP 响应。
fn classify_navigation_outcome(
    spec: &WebLoginSpec,
    target: &str,
    source: Option<&str>,
    status: NavigationStatus,
    has_document: bool,
) -> Result<url::Origin, &'static str> {
    if !status.success {
        // TLS、传输和代理错误优先于 HTTP 状态。失败时 Source 可能仍指向上一页，
        // 即使它在白名单中或同时收到了 403，也不能据此把网络故障当成验证页。
        match status.error {
            COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT
            | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED
            | COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS
            | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED
            | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID => {
                return Err("certificate_error");
            }
            COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED
            | COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT
            | COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE
            | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET
            | COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED
            | COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT
            | COREWEBVIEW2_WEB_ERROR_STATUS_REDIRECT_FAILED => return Err("navigation_failed"),
            COREWEBVIEW2_WEB_ERROR_STATUS_VALID_PROXY_AUTHENTICATION_REQUIRED => {
                return Err("authentication_failed");
            }
            _ if status.http == Some(407) => return Err("authentication_failed"),
            // 这些状态也可能只是中途取消。只有本跳确实开始装入非错误文档才采信
            // 其 4xx/5xx；普通 HTTP 响应不依赖额外事件（包括没有认证弹窗的 401）。
            COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED
            | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED
            | COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE
                if !has_document =>
            {
                return Err("navigation_failed");
            }
            _ => {}
        }
        if !matches!(status.http, Some(400..=599)) {
            return Err("navigation_failed");
        }
    }

    // 只有上面的硬失败都已排除，才处理读取 Source 的 COM 错误。
    let origin =
        allowed_origin(spec, source.ok_or("browser_failed")?).ok_or("navigation_blocked")?;
    // 重定向后只认最新批准的顶层目标。允许同源路径、查询串变化，但不能用
    // 白名单内另一个站点的旧 Source 为本次失败响应背书。
    if !status.success && allowed_origin(spec, target).as_ref() != Some(&origin) {
        return Err("navigation_blocked");
    }
    Ok(origin)
}

fn login_hint() -> &'static str {
    [
        "请在网页中完成验证并登录",
        "請在網頁中完成驗證並登入",
        "Complete verification and sign in on the page below.",
        "下のページで認証を完了し、ログインしてください。",
    ][crate::i18n::column()]
}

struct Dialog {
    hwnd: HWND,
    scale: Cell<f32>,
    fonts: Cell<Option<(Font, Font)>>,
    site: RefCell<String>,
    spec: WebLoginSpec,
    lease: LoginLease,
    events: Signal,
    controller: OnceCell<Controller>,
    navigation: Cell<u64>,
    target: RefCell<String>,
    has_document: Cell<bool>,
    loaded: Cell<bool>,
    checking: Cell<bool>,
    submitted: Cell<bool>,
}
thread_local! {
    static WINDOWS:RefCell<HashMap<isize,Weak<Dialog>>>=RefCell::default();
}

unsafe extern "system" fn proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wp: usize,
    lp: isize,
) -> isize {
    let dialog = WINDOWS.with(|all| all.borrow().get(&(hwnd as isize)).and_then(Weak::upgrade));
    if let Some(d) = dialog {
        match msg {
            WM_DESTROY => {
                WINDOWS.with(|all| all.borrow_mut().remove(&(hwnd as isize)));
                d.fail("cancelled");
                return 0;
            }
            WM_CLOSE => {
                d.fail("cancelled");
                return 0;
            }
            WM_COMMAND if wp & 0xffff == 1 => {
                d.fail("cancelled");
                return 0;
            }
            WM_CTLCOLORSTATIC => {
                // 静态来源栏与窗口共用系统底色，保留高对比度主题。
                unsafe {
                    gdi::SetBkColor(wp as _, gdi::GetSysColor(gdi::COLOR_WINDOW));
                    return gdi::GetSysColorBrush(gdi::COLOR_WINDOW) as isize;
                }
            }
            WM_DPICHANGED => {
                // SAFETY: WM_DPICHANGED 的 lParam 是系统给出的新窗口外框。
                let r = unsafe { *(lp as *const windows_sys::Win32::Foundation::RECT) };
                d.check(|| {
                    d.set_scale((wp & 0xffff) as f32 / 96.)?;
                    unsafe {
                        MoveWindow(hwnd, r.left, r.top, r.right - r.left, r.bottom - r.top, 1);
                    }
                    d.layout()
                });
                return 0;
            }
            WM_SIZE if wp != SIZE_MINIMIZED as usize => {
                d.check(|| d.layout());
                return 0;
            }
            WM_TIMER => {
                d.check(|| d.poll());
                return 0;
            }
            WM_GETMINMAXINFO => {
                // SAFETY: WM_GETMINMAXINFO 保证 lParam 指向本次消息可写的结构。
                unsafe {
                    (*(lp as *mut MINMAXINFO)).ptMinTrackSize =
                        windows_sys::Win32::Foundation::POINT {
                            x: d.px(510),
                            y: d.px(350),
                        };
                }
                return 0;
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}
impl Drop for Dialog {
    fn drop(&mut self) {
        self.lease.cancel();
        // owner 也可能先销毁了原生窗口，不能再操作已回收甚至已复用的 HWND。
        let alive = WINDOWS.with(|all| {
            let mut windows = all.borrow_mut();
            let key = self.hwnd.0 as isize;
            if windows
                .get(&key)
                .is_some_and(|d| std::ptr::eq(d.as_ptr(), self))
            {
                windows.remove(&key);
                true
            } else {
                false
            }
        });
        drop(self.controller.take());
        if alive {
            unsafe {
                DestroyWindow(self.hwnd.0);
            }
        }
    }
}
impl Dialog {
    fn new(
        parent: HWND,
        scale: f32,
        name: &str,
        id: &str,
        spec: WebLoginSpec,
        lease: LoginLease,
        events: Signal,
    ) -> Result<Rc<Self>> {
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let class = windows_sys::w!("AsakoView.PrivateLogin");
        unsafe {
            let wc = WNDCLASSW {
                hInstance: instance,
                lpszClassName: class,
                lpfnWndProc: Some(proc),
                hbrBackground: 6 as _,
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                ..Default::default()
            };
            RegisterClassW(&wc);
            let title = HSTRING::from(format!("AsakoView  ·  {}", tr("网页登录")));
            let screen = gdi::MonitorFromWindow(parent.0, gdi::MONITOR_DEFAULTTONEAREST);
            let mut info = gdi::MONITORINFO {
                cbSize: std::mem::size_of::<gdi::MONITORINFO>() as u32,
                ..Default::default()
            };
            ensure!(gdi::GetMonitorInfoW(screen, &mut info) != 0);
            let work = info.rcWork;
            let width = ((820. * scale) as i32).min(work.right - work.left);
            let height = ((720. * scale) as i32).min(work.bottom - work.top);
            let hwnd = CreateWindowExW(
                0,
                class,
                title.as_ptr(),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                work.left + (work.right - work.left - width) / 2,
                work.top + (work.bottom - work.top - height) / 2,
                width,
                height,
                parent.0,
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            );
            ensure!(!hwnd.is_null());
            let d = Rc::new(Self {
                hwnd: HWND(hwnd),
                scale: Cell::new(scale),
                fonts: Cell::default(),
                site: RefCell::default(),
                spec,
                lease,
                events,
                controller: OnceCell::new(),
                navigation: Cell::default(),
                target: RefCell::default(),
                has_document: Cell::default(),
                loaded: Cell::default(),
                checking: Cell::default(),
                submitted: Cell::default(),
            });
            WINDOWS.with(|all| all.borrow_mut().insert(hwnd as isize, Rc::downgrade(&d)));
            // 固定顶栏用宿主静态控件，绝不读取网页标题。插件名不能借控制字符
            // 改写来源或会话行；静态文本禁用 & 快捷键前缀。
            let label: String = name
                .chars()
                .filter(|c| {
                    !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                })
                .take(48)
                .collect();
            let app = format!(
                "{}: {}   ·   {}: {}   ·   {}\r\n{}",
                tr("插件"),
                id,
                tr("登录会话"),
                d.spec.session(),
                label,
                login_hint()
            );
            for (n, text) in [(1, tr("取消")), (2, app.as_str()), (3, "")] {
                let button = n == 1;
                let control = CreateWindowExW(
                    0,
                    if button {
                        windows_sys::w!("BUTTON")
                    } else {
                        windows_sys::w!("STATIC")
                    },
                    HSTRING::from(text).as_ptr(),
                    WS_CHILD | WS_VISIBLE | if button { WS_TABSTOP } else { 0x80 | 0x2000 },
                    0,
                    0,
                    0,
                    0,
                    hwnd,
                    n as _,
                    instance,
                    std::ptr::null(),
                );
                ensure!(!control.is_null());
            }
            d.set_scale(scale)?;
            d.origin(d.spec.url().origin())?;
            ensure!(SetTimer(hwnd, 1, 1500, None) != 0);
            ShowWindow(hwnd, SW_SHOW);
            Ok(d)
        }
    }
    fn px(&self, n: i32) -> i32 {
        (n as f32 * self.scale.get()).round() as i32
    }
    fn set_scale(&self, scale: f32) -> Result<()> {
        self.scale.set(scale);
        let body = Font::new(self.px(14), gdi::FW_NORMAL)?;
        let site = Font::new(self.px(17), gdi::FW_SEMIBOLD)?;
        unsafe {
            for id in 1..=3 {
                let font = if id == 3 { site.0 } else { body.0 };
                SendMessageW(GetDlgItem(self.hwnd.0, id), WM_SETFONT, font as usize, 1);
            }
        }
        self.fonts.set(Some((body, site)));
        Ok(())
    }
    fn origin(&self, origin: url::Origin) -> Result<()> {
        let text = origin.ascii_serialization();
        if self.site.borrow().as_str() == text {
            return Ok(());
        }
        unsafe {
            ensure!(SetWindowTextW(GetDlgItem(self.hwnd.0, 3), HSTRING::from(&text).as_ptr()) != 0);
        }
        self.site.replace(text);
        self.layout()
    }
    /// 按控件的真实字体计算行高。长域名和长插件 ID 必须能换行，不能只露出可信前缀。
    fn place_label(&self, id: i32, y: i32, width: i32) -> Result<i32> {
        unsafe {
            let label = GetDlgItem(self.hwnd.0, id);
            let mut text = vec![0; GetWindowTextLengthW(label) as usize + 1];
            let n = GetWindowTextW(label, text.as_mut_ptr(), text.len() as i32);
            let dc = gdi::GetDC(label);
            ensure!(!dc.is_null());
            let previous = gdi::SelectObject(dc, SendMessageW(label, WM_GETFONT, 0, 0) as _);
            let mut area = windows_sys::Win32::Foundation::RECT {
                right: width,
                ..Default::default()
            };
            let height = gdi::DrawTextW(
                dc,
                text.as_mut_ptr(),
                n,
                &mut area,
                gdi::DT_CALCRECT | gdi::DT_NOPREFIX | gdi::DT_WORDBREAK | gdi::DT_EDITCONTROL,
            );
            gdi::SelectObject(dc, previous);
            gdi::ReleaseDC(label, dc);
            ensure!(height > 0);
            MoveWindow(label, self.px(18), y, width, height + self.px(2), 1);
            Ok(y + height)
        }
    }
    fn layout(&self) -> Result<()> {
        unsafe {
            let mut area = windows_sys::Win32::Foundation::RECT::default();
            ensure!(GetClientRect(self.hwnd.0, &mut area) != 0);
            let r = area.right;
            let width = (r - self.px(140)).max(1);
            let site = self.place_label(3, self.px(10), width)?;
            let h = self.place_label(2, site + self.px(3), width)? + self.px(12);
            MoveWindow(
                GetDlgItem(self.hwnd.0, 1),
                r - self.px(106),
                (h - self.px(34)) / 2,
                self.px(88),
                self.px(34),
                1,
            );
            if let Some(ctrl) = self.controller.get() {
                ctrl.0.SetBounds(RECT {
                    left: 0,
                    top: h,
                    right: r,
                    bottom: area.bottom.max(h),
                })?;
            }
        }
        Ok(())
    }
    fn fail(&self, code: &'static str) {
        self.lease.cancel();
        let _ = self.events.try_send(Err(code));
    }
    fn check(&self, f: impl FnOnce() -> Result<()>) {
        if self.lease.is_current() && f().is_err() {
            self.fail("browser_failed");
        }
    }

    fn start(self: &Rc<Self>, profile: Profile, route: Route) -> Result<()> {
        let weak = Rc::downgrade(self);
        let folder = HSTRING::from(profile.path().as_os_str());
        let created =
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, env| {
                if let Some(d) = weak.upgrade() {
                    d.check(|| {
                        result?;
                        let env = env
                            .context("environment")?
                            .cast::<ICoreWebView2Environment10>()?;
                        unsafe {
                            let mut path = PWSTR::null();
                            env.UserDataFolder(&mut path)?;
                            let actual = PathBuf::from(take_pwstr(path));
                            ensure!(
                                real_dir(&actual)
                                    && actual.canonicalize()? == profile.path().canonicalize()?
                            );
                            let options = env.CreateCoreWebView2ControllerOptions()?;
                            options.SetIsInPrivateModeEnabled(true)?;
                            let mut enabled = BOOL::default();
                            options.IsInPrivateModeEnabled(&mut enabled)?;
                            ensure!(enabled.as_bool());

                            // 单独保活环境直到 BrowserProcessExited；不能把控制器也留在环里。
                            let keep = RefCell::new(Some((env.clone(), profile)));
                            env.add_BrowserProcessExited(
                                &BrowserProcessExitedEventHandler::create(Box::new(move |_, _| {
                                    if let Some((_, p)) = keep.take() {
                                        p.release();
                                    }
                                    Ok(())
                                })),
                                &mut 0,
                            )?;
                            let weak = Rc::downgrade(&d);
                            env.CreateCoreWebView2ControllerWithOptions(
                                d.hwnd,
                                &options,
                                &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                                    move |result, ctrl| {
                                        let ctrl = ctrl.map(Controller);
                                        if let Some(d) = weak.upgrade() {
                                            d.check(|| {
                                                result?;
                                                d.install(
                                                    ctrl.context("controller")?,
                                                    route.check_resources,
                                                )
                                            });
                                        }
                                        Ok(())
                                    },
                                )),
                            )?;
                        }
                        Ok(())
                    });
                }
                Ok(())
            }));
        unsafe {
            let options = CoreWebView2EnvironmentOptions::default();
            options.set_additional_browser_arguments(route.args);
            options.set_exclusive_user_data_folder_access(true);
            let options: ICoreWebView2EnvironmentOptions = options.into();
            CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &folder, &options, &created)?;
        }
        Ok(())
    }
    fn install(
        self: &Rc<Self>,
        ctrl: Controller,
        check_resources: Option<ProxyPlan>,
    ) -> Result<()> {
        unsafe {
            ctrl.0.SetIsVisible(false)?;
            ctrl.0
                .cast::<ICoreWebView2Controller4>()?
                .SetAllowExternalDrop(false)?;
            let web = ctrl.0.CoreWebView2()?;
            let mut private = BOOL::default();
            web.cast::<ICoreWebView2_13>()?
                .Profile()?
                .IsInPrivateModeEnabled(&mut private)?;
            ensure!(private.as_bool());
            let settings = web.Settings()?.cast::<ICoreWebView2Settings4>()?;
            settings.SetAreHostObjectsAllowed(false)?;
            settings.SetIsWebMessageEnabled(false)?;
            settings.SetAreDevToolsEnabled(false)?;
            settings.SetAreDefaultContextMenusEnabled(false)?;
            settings.SetAreBrowserAcceleratorKeysEnabled(false)?;
            settings.SetAreDefaultScriptDialogsEnabled(false)?;
            settings.SetIsStatusBarEnabled(false)?;
            settings.SetIsPasswordAutosaveEnabled(false)?;
            settings.SetIsGeneralAutofillEnabled(false)?;
            settings.SetIsBuiltInErrorPageEnabled(false)?;
            web.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(|_, a| {
                    if let Some(a) = a {
                        a.SetHandled(true)?;
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            web.add_PermissionRequested(
                &PermissionRequestedEventHandler::create(Box::new(|_, a| {
                    if let Some(a) = a {
                        a.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            if let Some(plan) = check_resources {
                guard_resources(&web, Rc::downgrade(self), plan)?;
            }
            let ext = web.cast::<ICoreWebView2_18>()?;
            ext.add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(|_, a| {
                    if let Some(a) = a {
                        a.SetCancel(true)?;
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            ext.add_LaunchingExternalUriScheme(
                &LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, a| {
                    if let Some(a) = a {
                        a.SetCancel(true)?;
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            ext.add_ClientCertificateRequested(
                &ClientCertificateRequestedEventHandler::create(Box::new(|_, a| {
                    if let Some(a) = a {
                        a.SetCancel(true)?;
                        a.SetHandled(true)?;
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            let weak = Rc::downgrade(self);
            ext.add_BasicAuthenticationRequested(
                &BasicAuthenticationRequestedEventHandler::create(Box::new(move |_, a| {
                    if let Some(a) = a {
                        a.SetCancel(true)?;
                    }
                    if let Some(d) = weak.upgrade() {
                        d.fail("authentication_failed");
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            let weak = Rc::downgrade(self);
            ext.add_ServerCertificateErrorDetected(
                &ServerCertificateErrorDetectedEventHandler::create(Box::new(move |_, a| {
                    if let Some(a) = a {
                        a.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL)?;
                        let mut uri = PWSTR::null();
                        a.RequestUri(&mut uri)?;
                        let uri = take_pwstr(uri);
                        if let Some(d) = weak.upgrade()
                            && uri == *d.target.borrow()
                        {
                            d.fail("certificate_error");
                        }
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            let weak = Rc::downgrade(self);
            web.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(move |_, _| {
                    if let Some(d) = weak.upgrade() {
                        d.fail("browser_failed");
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            // 只监听顶层导航。第三方人机验证框架既不触发顶层放行，也不能被当成登录来源。
            let weak = Rc::downgrade(self);
            web.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, a| {
                    let Some(a) = a else { return Ok(()) };
                    let Some(d) = weak
                        .upgrade()
                        .filter(|d| d.lease.is_current() && !d.submitted.get())
                    else {
                        return a.SetCancel(true);
                    };
                    let mut uri = PWSTR::null();
                    let mut id = 0;
                    if let Ok(uri) = a.Uri(&mut uri).map(|_| take_pwstr(uri))
                        && d.spec.allows_navigation(&uri)
                        && a.NavigationId(&mut id).is_ok()
                    {
                        // 重定向可能沿用同一导航号，每一跳都必须重新取得文档佐证。
                        d.loaded.set(false);
                        d.has_document.set(false);
                        d.navigation.set(id);
                        d.target.replace(uri);
                    } else {
                        // 读不到 URI 或导航号时也要通知等待方，不能只取消后等到超时。
                        d.fail("navigation_blocked");
                        a.SetCancel(true)?;
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            let weak = Rc::downgrade(self);
            web.add_ContentLoading(
                &ContentLoadingEventHandler::create(Box::new(move |_, a| {
                    // 只采信 WebView 顶层事件，不注册 FrameContentLoading，也不读取正文。
                    let mut id = 0;
                    let mut error_page = BOOL::default();
                    if let (Some(d), Some(a)) = (weak.upgrade(), a)
                        && a.NavigationId(&mut id).is_ok()
                        && d.is_current(id)
                        && a.IsErrorPage(&mut error_page).is_ok()
                    {
                        d.has_document.set(!error_page.as_bool());
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            let weak = Rc::downgrade(self);
            web.add_SourceChanged(
                &SourceChangedEventHandler::create(Box::new(move |w, _| {
                    if let Some(d) = weak.upgrade()
                        && !d.submitted.get()
                    {
                        d.check(|| d.source(&w.context("source")?).map(|_| ()));
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            let weak = Rc::downgrade(self);
            web.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |w, a| {
                    if let Some(d) = weak.upgrade()
                        && !d.submitted.get()
                    {
                        d.check(|| d.completed(&a.context("navigation")?, w.as_ref()));
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            self.controller.set(ctrl).ok().context("controller")?;
            self.layout()?;
            self.controller.get().unwrap().0.SetIsVisible(true)?;
            #[cfg(test)]
            if self.spec.url().host_str() == Some("signin.test") {
                tests::offline_pages(&web)?;
            }
            web.Navigate(&HSTRING::from(self.spec.url().as_str()))?;
        }
        Ok(())
    }
    fn is_current(&self, id: u64) -> bool {
        current_navigation(
            self.lease.is_current(),
            self.submitted.get(),
            self.navigation.get(),
            id,
        )
    }
    fn completed(
        self: &Rc<Self>,
        a: &ICoreWebView2NavigationCompletedEventArgs,
        web: Option<&ICoreWebView2>,
    ) -> Result<()> {
        let mut id = 0;
        let mut ok = BOOL::default();
        let mut status = NavigationStatus::default();
        unsafe {
            a.NavigationId(&mut id)?;
            if !self.is_current(id) {
                return Ok(());
            }
            a.IsSuccess(&mut ok)?;
            status.success = ok.as_bool();
            if !status.success {
                a.WebErrorStatus(&mut status.error)?;
                // 旧 Runtime 可能没有扩展接口。读不到状态就没有 HTTP 留窗例外，
                // 但仍须按已知的证书、代理等错误返回准确原因。
                let mut code = 0;
                status.http = a
                    .cast::<ICoreWebView2NavigationCompletedEventArgs2>()
                    .and_then(|args| args.HttpStatusCode(&mut code))
                    .ok()
                    .map(|_| code);
            }
        }
        let source = web.and_then(|web| Self::read_source(web).ok());
        let outcome = classify_navigation_outcome(
            &self.spec,
            &self.target.borrow(),
            source.as_deref(),
            status,
            self.has_document.get(),
        );
        match outcome {
            Ok(origin) => {
                self.origin(origin)?;
                self.loaded.set(true);
                self.poll()
            }
            Err(code) => {
                self.fail(code);
                Ok(())
            }
        }
    }
    fn read_source(web: &ICoreWebView2) -> Result<String> {
        let mut uri = PWSTR::null();
        unsafe {
            web.Source(&mut uri)?;
        }
        Ok(take_pwstr(uri))
    }
    // 来源越界是明确的策略拒绝，不把它当成 COM 异常交给 check 改报 browser_failed。
    fn source(&self, web: &ICoreWebView2) -> Result<bool> {
        let Some(origin) = allowed_origin(&self.spec, &Self::read_source(web)?) else {
            self.fail("navigation_blocked");
            return Ok(false);
        };
        self.origin(origin)?;
        Ok(true)
    }
    fn poll(self: &Rc<Self>) -> Result<()> {
        if !self.loaded.get() || self.submitted.get() || self.checking.replace(true) {
            return Ok(());
        }
        let nav = self.navigation.get();
        let weak = Rc::downgrade(self);
        unsafe {
            let web = self
                .controller
                .get()
                .context("controller")?
                .0
                .CoreWebView2()?;
            if !self.source(&web)? {
                return Ok(());
            }
            web.cast::<ICoreWebView2_2>()?.CookieManager()?.GetCookies(
                &HSTRING::from(self.spec.cookie_url().as_str()),
                &GetCookiesCompletedHandler::create(Box::new(move |result, list| {
                    if let Some(d) = weak.upgrade() {
                        d.checking.set(false);
                        if d.loaded.get() && nav != d.navigation.get() {
                            // 新文档就绪时旧轮询尚未退出：丢弃旧结果，只为最新导航补查一次。
                            // 同一页的缺项始终等下一次 1500 ms 定时器，不在回调里自旋。
                            d.check(|| d.poll());
                        } else if d.loaded.get() && d.is_current(nav) {
                            d.check(|| {
                                result?;
                                if !d.source(&web)? {
                                    return Ok(());
                                }
                                let batch =
                                    extract(&list.context("cookies")?, d.spec.required_cookies())?;
                                if d.lease.accepts(&batch) {
                                    d.submitted.set(true);
                                    let _ = d.events.try_send(Ok(batch));
                                }
                                Ok(())
                            });
                        }
                    }
                    Ok(())
                })),
            )?;
        }
        Ok(())
    }
}
fn extract(list: &ICoreWebView2CookieList, names: &[String]) -> Result<Vec<LoginCookie>> {
    let mut batch = vec![];
    unsafe {
        let mut count = 0;
        list.Count(&mut count)?;
        for i in 0..count {
            let c = list.GetValueAtIndex(i)?;
            let mut raw = PWSTR::null();
            c.Name(&mut raw)?;
            let name = take_pwstr(raw);
            if !names.contains(&name) {
                continue;
            }
            let (mut secure, mut http, mut session, mut same) = Default::default();
            c.IsSession(&mut session)?;
            c.IsSecure(&mut secure)?;
            c.IsHttpOnly(&mut http)?;
            c.SameSite(&mut same)?;
            let expires_at = if session.as_bool() {
                None
            } else {
                let mut at = 0.;
                c.Expires(&mut at)?;
                // 失效项使整批不合格；下一轮重新取齐，不能误判成会话 Cookie。
                let Ok(at) = LoginCookie::persistent_expiry(at) else {
                    return Ok(vec![]);
                };
                Some(at)
            };
            c.Value(&mut raw)?;
            let value = take_pwstr(raw);
            c.Domain(&mut raw)?;
            let domain = take_pwstr(raw);
            c.Path(&mut raw)?;
            let path = take_pwstr(raw);
            batch.push(LoginCookie {
                name,
                value,
                domain,
                path,
                expires_at,
                secure: secure.as_bool(),
                http_only: http.as_bool(),
                same_site: Some(match same {
                    COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE => LoginSameSite::None,
                    COREWEBVIEW2_COOKIE_SAME_SITE_KIND_STRICT => LoginSameSite::Strict,
                    COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX => LoginSameSite::Lax,
                    _ => return Ok(vec![]),
                }),
            });
        }
    }
    Ok(batch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use asakoview_plugin::{Action, Catalog, Context};
    use std::{sync::atomic::AtomicBool, time::Duration};
    use windows::Win32::System::Com::*;

    // 仅测试构建：保留域上的 HTML 和 fetch 都离线响应，顶层导航、脚本执行、
    // InPrivate、定时器及 CookieManager 仍由真实 WebView2 驱动。
    pub(super) fn offline_pages(web: &ICoreWebView2) -> Result<()> {
        use windows::Win32::UI::Shell::SHCreateMemStream;
        const VERIFY: &str = r#"<!doctype html><p>Verify</p><script>
            document.cookie = 'verification=synthetic; Secure; Path=/';
        </script>"#;
        const PARTIAL: &str = r#"<!doctype html><p>Sign in</p><script>
            document.cookie = 'ipb_member_id=42; Secure; Path=/';
            function signIn() {
                fetch('/ajax').then(r => {
                    if (r.ok) document.cookie = 'ipb_pass_hash=synthetic; Secure; Path=/';
                });
            }
        </script>"#;
        const FINISH: &str = r#"<!doctype html><p>Signed in</p><script>
            document.cookie = 'ipb_pass_hash=synthetic; Secure; Path=/';
        </script>"#;
        unsafe {
            let env = web.cast::<ICoreWebView2_2>()?.Environment()?;
            web.AddWebResourceRequestedFilter(
                windows::core::w!("https://signin.test/*"),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
            )?;
            web.add_WebResourceRequested(
                &WebResourceRequestedEventHandler::create(Box::new(move |_, a| {
                    let Some(a) = a else { return Ok(()) };
                    let mut uri = PWSTR::null();
                    a.Request()?.Uri(&mut uri)?;
                    let uri = take_pwstr(uri);
                    let (code, reason, html) = match uri.strip_prefix("https://signin.test/") {
                        Some("403") => (403, "Forbidden", PARTIAL),
                        Some("503") => (503, "Service Unavailable", VERIFY),
                        Some("429") => (429, "Too Many Requests", VERIFY),
                        // 普通 HTML 登录页，没有 WWW-Authenticate，不触发系统认证弹窗。
                        Some("401") => (401, "Unauthorized", VERIFY),
                        Some("200") => (200, "OK", FINISH),
                        _ => (200, "OK", "<!doctype html><p>OK</p>"),
                    };
                    let body = SHCreateMemStream(Some(html.as_bytes()))
                        .ok_or(windows::Win32::Foundation::E_OUTOFMEMORY)?;
                    let response = env.CreateWebResourceResponse(
                        &body,
                        code,
                        &HSTRING::from(reason),
                        windows::core::w!(
                            "Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store"
                        ),
                    )?;
                    a.SetResponse(&response)
                })),
                &mut 0,
            )?;
        }
        Ok(())
    }

    fn setup(base: &Path, url: &str, proxy: &str) -> Result<(Catalog, WebLoginSpec, String)> {
        let origin = url::Url::parse(url)?.origin().ascii_serialization();
        setup_with_origins(base, url, proxy, &[&origin])
    }
    fn setup_with_origins(
        base: &Path,
        url: &str,
        proxy: &str,
        origins: &[&str],
    ) -> Result<(Catalog, WebLoginSpec, String)> {
        let dir = base.join("test");
        fs::create_dir(&dir)?;
        fs::write(
            dir.join("plugin.toml"),
            "api=2\nid='test'\nname='Test'\nversion='1'\n[[views]]\nid='login'\npage='index.html'\ntitle='test'\nhandler='handle'",
        )?;
        fs::write(dir.join("index.html"), "")?;
        fs::write(
            dir.join("main.rhai"),
            r#"
            fn handle(ctx){ctx.message}
            fn clear(ctx){https_session_clear("forum")}
            fn status(ctx){#{action:"reply",data:https_session_cookie("forum","https://signin.test/").contains("ipb_member_id=42")}}
        "#,
        )?;
        let catalog = Catalog::discover(&[base.to_owned()], &[]);
        let root = base.join("data").display().to_string();
        let script = catalog.installed[0].script().unwrap();
        let mut message = serde_json::json!({"action":"web_login","url":url,"session":"forum","cookie_url":url,
            "allowed_origins":origins,"required_cookies":["ipb_member_id","ipb_pass_hash"],"proxy":proxy});
        if proxy.is_empty() {
            message.as_object_mut().unwrap().remove("proxy");
        }
        let actions = script.run(
            "handle",
            Context {
                message,
                view_id: "login".into(),
                plugin_data_dir: root.clone(),
                ..Default::default()
            },
        )?;
        let Some(Action::WebLogin(spec)) = actions.into_iter().next() else {
            anyhow::bail!("login")
        };
        Ok((catalog, spec, root))
    }
    fn reserve(c: &Catalog, spec: &WebLoginSpec, root: &str) -> Result<LoginLease> {
        let script = c.installed[0].script().unwrap();
        script.prepare_login(root, spec, &script.session_checkpoint(), None)
    }

    #[test]
    fn ignores_stale_submitted_and_revoked_navigation() {
        assert!(current_navigation(true, false, 9, 9));
        assert!(!current_navigation(true, false, 9, 8));
        assert!(!current_navigation(true, true, 9, 9));
        assert!(!current_navigation(false, false, 9, 9));
    }

    #[test]
    fn http_pages_can_be_interactive_even_when_navigation_fails() -> Result<()> {
        let base = tempfile::tempdir()?;
        let url = "https://signin.test/";
        let (_, spec, _) = setup(base.path(), url, "direct")?;
        let classify = |success, http, error, document| {
            let status = NavigationStatus {
                success,
                http,
                error,
            };
            classify_navigation_outcome(&spec, url, Some(url), status, document)
        };
        let ready = Ok(spec.url().origin());
        let failed = Err("navigation_failed");
        let unknown = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
        for http in [Some(200), Some(0), None] {
            assert_eq!(classify(true, http, unknown, false), ready);
        }
        for error in [unknown, COREWEBVIEW2_WEB_ERROR_STATUS_UNEXPECTED_ERROR] {
            for code in [400, 401, 403, 404, 429, 500, 503, 599] {
                assert_eq!(classify(false, Some(code), error, false), ready);
                assert_eq!(classify(false, Some(code), error, true), ready);
            }
            for http in [None, Some(0), Some(200), Some(399), Some(600)] {
                assert_eq!(classify(false, http, error, true), failed);
            }
        }
        assert_eq!(
            classify(
                false,
                Some(401),
                COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED,
                false
            ),
            ready
        );
        for error in [
            COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED,
            COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED,
            COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE,
        ] {
            for code in [401, 403, 429, 500, 503] {
                assert_eq!(classify(false, Some(code), error, false), failed);
                assert_eq!(classify(false, Some(code), error, true), ready);
            }
            assert_eq!(classify(false, Some(200), error, true), failed);
            assert_eq!(classify(false, Some(0), error, true), failed);
        }
        Ok(())
    }

    #[test]
    fn hard_failures_override_http_status_and_document_evidence() -> Result<()> {
        let base = tempfile::tempdir()?;
        let url = "https://signin.test/";
        let (_, spec, _) = setup(base.path(), url, "direct")?;
        let classify = |error, http| {
            let status = NavigationStatus {
                success: false,
                http,
                error,
            };
            // 既覆盖残留的可信 Source，也覆盖硬失败时根本读不到 Source 的情况。
            let outcome = classify_navigation_outcome(&spec, url, Some(url), status, true);
            assert_eq!(
                outcome,
                classify_navigation_outcome(&spec, url, None, status, true)
            );
            outcome
        };
        for error in [
            COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT,
            COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED,
            COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS,
            COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED,
            COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID,
        ] {
            assert_eq!(classify(error, Some(403)), Err("certificate_error"));
            assert_eq!(classify(error, None), Err("certificate_error"));
        }
        for error in [
            COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED,
            COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT,
            COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE,
            COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET,
            COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED,
            COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT,
            COREWEBVIEW2_WEB_ERROR_STATUS_REDIRECT_FAILED,
        ] {
            assert_eq!(classify(error, Some(403)), Err("navigation_failed"));
            assert_eq!(classify(error, Some(0)), Err("navigation_failed"));
        }
        assert_eq!(
            classify(COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN, Some(407)),
            Err("authentication_failed")
        );
        assert_eq!(
            classify(
                COREWEBVIEW2_WEB_ERROR_STATUS_VALID_PROXY_AUTHENTICATION_REQUIRED,
                Some(403)
            ),
            Err("authentication_failed")
        );
        Ok(())
    }

    #[test]
    fn http_error_requires_matching_approved_top_level_origins() -> Result<()> {
        let base = tempfile::tempdir()?;
        let site = "https://signin.test";
        let other = "https://other.test";
        let (_, spec, _) = setup_with_origins(base.path(), site, "direct", &[site, other])?;
        let classify = |target, source, success| {
            let status = NavigationStatus {
                success,
                http: Some(if success { 200 } else { 403 }),
                ..Default::default()
            };
            classify_navigation_outcome(&spec, target, Some(source), status, false)
        };
        assert_eq!(
            classify(
                "https://SIGNIN.test:443/start",
                "https://signin.test/check?a=1#step",
                false
            ),
            Ok(spec.url().origin())
        );
        let blocked = Err("navigation_blocked");
        assert_eq!(classify(site, other, false), blocked);
        assert_eq!(classify(other, site, false), blocked);
        assert_eq!(classify(other, site, true), Ok(spec.url().origin()));
        for bad in [
            "https://signin.test.invalid/",
            "https://signin.test:8443/",
            "http://signin.test/",
            "https://user@signin.test/",
            "about:blank",
            "",
        ] {
            assert_eq!(classify(site, bad, true), blocked);
            assert_eq!(classify(site, bad, false), blocked);
            assert_eq!(classify(bad, site, false), blocked);
        }
        Ok(())
    }

    #[test]
    fn cancelled_cleared_retired_and_busy_leases() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (mut c, spec, root) = setup(dir.path(), "https://signin.test", "direct")?;
        let lease = reserve(&c, &spec, &root)?;
        assert!(
            reserve(&c, &spec, &root)
                .err()
                .is_some_and(|e| e.to_string() == "login_busy")
        );
        let cancel = mods::Stop::default();
        let pending = lease.clone();
        cancel.on_stop.replace(Some(Box::new(move || {
            pending.cancel();
        })));
        cancel.stop();
        assert!(!lease.is_current());
        let lease = reserve(&c, &spec, &root)?;
        let ctx = Context {
            plugin_data_dir: root.clone(),
            ..Default::default()
        };
        c.installed[0].script().unwrap().run("clear", ctx)?;
        assert!(!lease.is_current());
        let lease = reserve(&c, &spec, &root)?;
        c.installed[0].unload();
        assert!(!lease.is_current());
        assert_eq!(elapsed(Instant::now()), "Timeout");
        assert_eq!(
            elapsed(Instant::now() + Duration::from_secs(5)),
            "cancelled"
        );
        Ok(())
    }
    #[test]
    fn orphan_cleanup_does_not_follow_active_windows_or_shared_profiles() -> Result<()> {
        let dir = tempfile::tempdir()?;
        ensure!(valid_root(dir.path(), "example"));
        fs::write(dir.path().join("plugin-data"), "not a directory")?;
        ensure!(!valid_root(dir.path(), "example"));
        let live = Profile::create(dir.path())?;
        let stale = Profile::create(dir.path())?;
        let orphan = stale.dir.keep();
        drop(stale.lock);
        let other = dir.path().join("view-data");
        fs::create_dir(&other)?;
        sweep(dir.path());
        ensure!(!orphan.exists() && live.path().is_dir() && other.is_dir());
        Ok(())
    }
    #[test]
    fn one_login_per_plugin_session_and_restart_cancels_only_logins() {
        let mut mods = mods::Mods::default();
        for n in 1..=3 {
            mods.running.insert(
                n,
                mods::Running {
                    plugin: "test".into(),
                    cancel: Rc::default(),
                },
            );
        }
        let key = || ("test".into(), "forum".into());
        assert_eq!(mods.reserve_login(key(), 1, false), Err("inactive"));
        assert_eq!(mods.reserve_login(key(), 1, true), Ok(()));
        // 前台已经是独立登录窗。第二个请求只能报告 busy，不能抢焦点。
        assert_eq!(mods.reserve_login(key(), 2, false), Err("busy"));
        assert_eq!(
            mods.reserve_login(("other".into(), "forum".into()), 2, true),
            Ok(())
        );
        mods.cancel_logins();
        assert!(mods.running[&1].cancel.stopped() && mods.running[&2].cancel.stopped());
        assert!(!mods.running[&3].cancel.stopped());
        mods.finish_login(1);
        assert_eq!(mods.reserve_login(key(), 3, true), Ok(()));
        assert_eq!(mods.logins.len(), 2);
    }
    struct Sta;
    impl Drop for Sta {
        fn drop(&mut self) {
            unsafe {
                CoUninitialize();
            }
        }
    }
    fn sta() -> Result<Sta> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        Ok(Sta)
    }
    fn pump(mut done: impl FnMut() -> bool) -> Result<()> {
        let start = Instant::now();
        while !done() {
            ensure!(
                start.elapsed() < Duration::from_secs(12),
                "WebView2 timeout"
            );
            let mut msg = MSG::default();
            unsafe {
                if PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                } else {
                    MsgWaitForMultipleObjects(0, std::ptr::null(), 0, 5, QS_ALLINPUT);
                }
            }
        }
        Ok(())
    }

    fn interactive_login(ajax: bool) -> Result<()> {
        let _sta = sta()?;
        let base = tempfile::tempdir()?;
        // 一条路径从正常页面进入验证，另一条首屏就是 403。
        let start = if ajax {
            "https://signin.test/"
        } else {
            "https://signin.test/403"
        };
        let (catalog, spec, root) = setup(base.path(), start, "direct")?;
        let lease = reserve(&catalog, &spec, &root)?;
        let profile = Profile::create(base.path())?;
        let path = profile.path();
        let (tx, rx) = async_channel::bounded(1);
        let d = Dialog::new(
            HWND::default(),
            1.,
            "Offline fixture",
            "test",
            spec.clone(),
            lease.clone(),
            tx,
        )?;
        d.start(profile, route(&spec)?)?;
        let ready = || -> Result<()> {
            pump(|| !rx.is_empty() || d.loaded.get() && !d.checking.get())?;
            ensure!(
                rx.is_empty() && !d.submitted.get() && lease.is_current(),
                "unexpected login result"
            );
            Ok(())
        };
        ready()?;
        let web = unsafe { d.controller.get().context("controller")?.0.CoreWebView2()? };
        // 独立观察 Runtime 实际交付的状态码，防止拦截路径拼错而用 200 误通过。
        let http = Rc::new(Cell::new(0));
        let observed = http.clone();
        unsafe {
            web.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |_, a| {
                    if let Some(a) = a {
                        let mut code = 0;
                        a.cast::<ICoreWebView2NavigationCompletedEventArgs2>()?
                            .HttpStatusCode(&mut code)?;
                        observed.set(code);
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
        }
        let wait_for_ticks = || -> Result<()> {
            let nav = d.navigation.get();
            // 首次立即查询已结束。观察两次真实 WM_TIMER 发起并完成 GetCookies，
            // 不能靠休眠、手动 poll 或只检查 HWND（测试本身还持有 Dialog）代替。
            for _ in 0..2 {
                pump(|| !rx.is_empty() || d.checking.get())?;
                ready()?;
                ensure!(d.navigation.get() == nav && unsafe { IsWindowVisible(d.hwnd.0) } != 0);
                ensure!(d.site.borrow().as_str() == "https://signin.test");
            }
            Ok(())
        };
        if ajax {
            for code in [503, 429, 401, 403] {
                let nav = d.navigation.get();
                unsafe {
                    web.Navigate(&HSTRING::from(format!("https://signin.test/{code}")))?;
                }
                pump(|| !rx.is_empty() || d.navigation.get() != nav)?;
                ready()?;
                assert_eq!(http.get(), code);
                wait_for_ticks()?;
            }
        } else {
            wait_for_ticks()?;
        }
        let challenge = d.navigation.get();
        unsafe {
            if ajax {
                // 仅调用测试页的同源 fetch，不导航、不读正文，也不主动触发 Cookie 检查。
                web.ExecuteScript(windows::core::w!("signIn()"), None)?;
            } else {
                web.Navigate(windows::core::w!("https://signin.test/200"))?;
            }
        }
        pump(|| !rx.is_empty())?;
        let batch = rx
            .try_recv()?
            .map_err(|code| anyhow::anyhow!("login failed: {code}"))?;
        ensure!(d.submitted.get() && batch.len() == 2 && lease.accepts(&batch));
        assert_eq!(challenge == d.navigation.get(), ajax);
        assert_eq!(http.get(), if ajax { 403 } else { 200 });
        // 先取走消息再投递定时器，避免有界队列满掩盖重复提交。
        unsafe { SendMessageW(d.hwnd.0, WM_TIMER, 1, 0) };
        ensure!(!d.checking.get() && rx.is_empty());
        ensure!(
            lease.commit_login(
                &batch,
                Instant::now() + Duration::from_secs(5),
                &AtomicBool::new(false)
            ) == LoginCommitOutcome::Committed
        );
        drop(web);
        drop(d);
        pump(|| !path.exists())?;
        Ok(())
    }

    #[test]
    #[ignore = "需要本机 WebView2 Runtime"]
    fn native_http_pages_wait_for_same_document_ajax_login() -> Result<()> {
        interactive_login(true)
    }

    #[test]
    #[ignore = "需要本机 WebView2 Runtime"]
    fn native_first_403_then_approved_200_commits_once() -> Result<()> {
        interactive_login(false)
    }

    #[test]
    #[ignore = "需要本机 WebView2 Runtime"]
    fn native_inprivate_commit_close_and_cleanup() -> Result<()> {
        let _sta = sta()?;
        let base = tempfile::tempdir()?;
        let (catalog, spec, root) = setup(base.path(), "https://signin.test", "")?;
        let lease = reserve(&catalog, &spec, &root)?;
        let profile = Profile::create(base.path())?;
        let path = profile.path();
        let (tx, rx) = async_channel::bounded(1);
        let d = Dialog::new(
            HWND::default(),
            2.,
            "Offline fixture",
            "test",
            spec.clone(),
            lease.clone(),
            tx,
        )?;
        d.start(profile, route(&spec)?)?;
        pump(|| !rx.is_empty() || d.loaded.get() && !d.checking.get())?;
        if let Ok(Err(code)) = rx.try_recv() {
            anyhow::bail!("login failed: {code}");
        }
        ensure!(!d.submitted.get(), "unexpected credentials");
        // 200% 缩放下检查原生控件的实际文本和屏幕坐标，避免页面能遮住来源或取消。
        unsafe {
            let label = |id| -> Result<_> {
                let hwnd = GetDlgItem(d.hwnd.0, id);
                ensure!(IsWindowVisible(hwnd) != 0);
                let mut area = windows_sys::Win32::Foundation::RECT::default();
                ensure!(
                    GetWindowRect(hwnd, &mut area) != 0
                        && area.bottom > area.top
                        && area.right > area.left
                );
                let mut text = [0u16; 256];
                let n = GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32);
                Ok((area, String::from_utf16(&text[..n as usize])?))
            };
            let (button, cancel) = label(1)?;
            let (source, plugin) = label(2)?;
            let (site, origin) = label(3)?;
            assert_eq!(cancel, tr("取消"));
            ensure!(
                plugin.contains("test")
                    && plugin.contains("forum")
                    && plugin.contains("Offline fixture")
                    && plugin.contains(login_hint())
            );
            assert_eq!(origin, "https://signin.test");
            ensure!(
                site.right <= button.left
                    && source.right <= button.left
                    && site.bottom <= source.top
            );
            let mut web = RECT::default();
            d.controller
                .get()
                .context("controller")?
                .0
                .Bounds(&mut web)?;
            let mut position = windows_sys::Win32::Foundation::POINT {
                x: web.left,
                y: web.top,
            };
            ensure!(gdi::ClientToScreen(d.hwnd.0, &mut position) != 0);
            ensure!(source.bottom <= position.y && button.bottom <= position.y);
        }
        unsafe {
            let web = d.controller.get().context("controller")?.0.CoreWebView2()?;
            ensure!(supported(&web));
            let mut enabled = BOOL::default();
            web.Settings()?.IsWebMessageEnabled(&mut enabled)?;
            ensure!(!enabled.as_bool());
            let manager = web.cast::<ICoreWebView2_2>()?.CookieManager()?;
            let add = |name: &str, value: &str| -> Result<()> {
                let cookie = manager.CreateCookie(
                    &HSTRING::from(name),
                    &HSTRING::from(value),
                    windows::core::w!("signin.test"),
                    windows::core::w!("/"),
                )?;
                cookie.SetIsSecure(true)?;
                cookie.SetIsHttpOnly(true)?;
                manager.AddOrUpdateCookie(&cookie)?;
                Ok(())
            };
            add("verification", "synthetic")?;
            add("ipb_member_id", "0")?;
            add("ipb_pass_hash", "synthetic")?;
            d.poll()?;
            pump(|| !d.checking.get())?;
            ensure!(rx.is_empty());
            add("ipb_member_id", "42")?;
            d.poll()?;
        }
        pump(|| !rx.is_empty())?;
        let batch = rx.try_recv()?.map_err(|_| anyhow::anyhow!("poll failed"))?;
        ensure!(batch.len() == 2 && !format!("{batch:?}").contains("synthetic"));
        ensure!(
            lease.commit_login(
                &batch,
                Instant::now() + Duration::from_secs(5),
                &AtomicBool::new(false)
            ) == LoginCommitOutcome::Committed
        );
        drop(d);
        pump(|| !path.exists())?;
        let script = catalog.installed[0].script().unwrap();
        let actions = script.run(
            "status",
            Context {
                plugin_data_dir: root.clone(),
                ..Default::default()
            },
        )?;
        ensure!(matches!(actions.as_slice(),[Action::Reply(data)] if data==true));
        let second = reserve(&catalog, &spec, &root)?;
        let (tx, rx) = async_channel::bounded(1);
        let d = Dialog::new(
            HWND::default(),
            2.,
            "Offline fixture",
            "test",
            spec,
            second.clone(),
            tx,
        )?;
        unsafe {
            SendMessageW(d.hwnd.0, WM_CLOSE, 0, 0);
        }
        assert!(matches!(rx.try_recv(), Ok(Err("cancelled"))));
        ensure!(!second.is_current());
        Ok(())
    }
    #[test]
    #[ignore = "需要本机 WebView2 Runtime"]
    fn native_navigation_cannot_escape_allowed_origins() -> Result<()> {
        let _sta = sta()?;
        let base = tempfile::tempdir()?;
        let (catalog, spec, root) = setup(base.path(), "https://signin.test", "direct")?;
        let lease = reserve(&catalog, &spec, &root)?;
        let profile = Profile::create(base.path())?;
        let path = profile.path();
        let (tx, rx) = async_channel::bounded(1);
        let d = Dialog::new(
            HWND::default(),
            2.,
            "Offline fixture",
            "test",
            spec.clone(),
            lease.clone(),
            tx,
        )?;
        d.start(profile, route(&spec)?)?;
        pump(|| !rx.is_empty() || d.loaded.get() && !d.checking.get())?;
        ensure!(rx.is_empty());
        unsafe {
            d.controller
                .get()
                .context("controller")?
                .0
                .CoreWebView2()?
                .Navigate(windows::core::w!("https://signin.test.invalid/"))?;
        }
        pump(|| !rx.is_empty())?;
        assert!(matches!(rx.try_recv(), Ok(Err("navigation_blocked"))));
        ensure!(!lease.is_current());
        drop(d);
        pump(|| !path.exists())?;
        Ok(())
    }
    #[test]
    #[ignore = "需要本机 WebView2 Runtime"]
    fn native_proxy_denial_never_contacts_target() -> Result<()> {
        use std::{
            io::{Read, Write},
            net::TcpListener,
        };
        let _sta = sta()?;
        let base = tempfile::tempdir()?;
        let target = TcpListener::bind("127.0.0.1:0")?;
        let proxy = TcpListener::bind("127.0.0.1:0")?;
        proxy.set_nonblocking(true)?;
        target.set_nonblocking(true)?;
        let url = format!("https://{}", target.local_addr()?);
        let connect = format!("CONNECT {} ", target.local_addr()?);
        let (catalog, spec, root) = setup(
            base.path(),
            &url,
            &format!("http://{}", proxy.local_addr()?),
        )?;
        let lease = reserve(&catalog, &spec, &root)?;
        let profile = Profile::create(base.path())?;
        let path = profile.path();
        let (tx, rx) = async_channel::bounded(1);
        let d = Dialog::new(
            HWND::default(),
            2.,
            "Proxy fixture",
            "test",
            spec.clone(),
            lease,
            tx,
        )?;
        d.start(profile, route(&spec)?)?;
        let mut routed = false;
        pump(|| {
            if let Ok((mut stream, _)) = proxy.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let mut buf = [0; 1024];
                if stream.read(&mut buf).is_ok() && buf.starts_with(connect.as_bytes()) {
                    routed = true;
                }
                let _ = stream.write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
            !rx.is_empty()
        })?;
        ensure!(routed, "proxy was not used");
        ensure!(matches!(rx.try_recv(), Ok(Err(_))));
        drop(d);
        pump(|| !path.exists())?;
        ensure!(target.accept().is_err(), "proxy bypassed");
        Ok(())
    }
}
