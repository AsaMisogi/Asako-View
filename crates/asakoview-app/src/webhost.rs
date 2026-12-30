//! 扩展与文档共用无特权 WebSurface；WebHost 只负责扩展策略。GPUI 已在窗口线程 OleInitialize，复用其 STA 消息循环；
//! 创建环境、创建控制器、导航都是异步的。回调只发消息，不在 COM 回调里重入 GPUI。
//! 不保留全局浏览器：同一插件的视图共享独立的 profile，最后一个视图释放后允许进程退出。
use crate::{Cmd, keymap};
use anyhow::{Context as _, Result, ensure};
use async_channel::Sender;
use gpui::{Bounds, Pixels, Window};
use std::{
    cell::{Cell, OnceCell},
    path::Path,
    rc::Rc,
};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    Win32::Foundation::{HWND, RECT},
    core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w},
};
use windows_sys::Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::IsChild};

/// 原生子窗只接收安全矩形和显式的 Esc 所有权；普通把手也有上边距。
#[derive(Clone, Copy, Default)]
pub(crate) struct SafeArea {
    pub capture_escape: bool,
    pub top: f32,
    pub bottom: f32,
    pub side: f32,
}
impl SafeArea {
    fn clip(self, mut b: Bounds<Pixels>) -> Bounds<Pixels> {
        let dy = (gpui::px(self.top) - b.top()).clamp(gpui::px(0.), b.size.height);
        let dx = gpui::px(self.side).min(b.size.width / 2.);
        b.origin.y += dy;
        b.origin.x += dx;
        b.size.width -= dx * 2.;
        b.size.height = (b.size.height - dy - gpui::px(self.bottom)).max(gpui::px(0.));
        b
    }
}
#[derive(Debug)]
pub enum Event {
    Ready,
    // WebView2 的原生通知只触发复核退出，绝不作为用户请求进入全屏的依据。
    FullscreenChanged,
    Message(String),
    Failed(String),
    // 仅来自控制器的原生按键事件。焦点和样式通知不再冒充快捷键。
    Shortcut(Cmd),
    // 异步抵达时只允许退出，不能用过期 Esc 关闭另一个标签。
    ImmersiveEscape,
    // 普通 Esc 先交给网页。仅原生按键能发起复核，回包不能跨导航或焦点。
    CheckEscape(u64),
    PageEscape(u64),
    DocumentFocus,
    CheckRenameFocus,
    StyleInjected(bool),
    FitWidth(u64, f64),
}

pub(crate) mod document;
pub struct WebHost(Rc<State>);
struct State {
    // Some 表示接入宿主工具栏，值表示是否处于扩展沉浸/DOM 全屏。
    view_keys: Cell<Option<bool>>,
    /// 仅有真实文件的主槽设置此值；扩展的工具页和侧栏不接收文档缩放快捷键。
    file_zoom: Cell<Option<f64>>,
    entry: String,
    shared: Cell<bool>,
    login: OnceCell<bool>,
    surface: WebSurface,
}
impl std::ops::Deref for State {
    type Target = WebSurface;
    fn deref(&self) -> &WebSurface {
        &self.surface
    }
}
/// 纯机械层。不含插件目录映射、SDK、登录或文件能力。
struct WebSurface {
    events: Sender<Event>,
    extension: bool,
    capture_escape: Cell<bool>,
    parent: Cell<HWND>,
    origin: Cell<gpui::Point<Pixels>>,
    bounds: Cell<Option<RECT>>,
    controller: OnceCell<Controller>,
    navigation: Cell<Option<u64>>,
    focused: Cell<bool>,
    focus_epoch: Cell<u64>,
    ready: Cell<bool>,
    failed: Cell<bool>,
}

/// 控制器创建成功就接管所有权，即使用户已经关签或后续初始化失败也会 Close。
/// COM 持有的回调只弱引用 State，绝不能让 controller → handler → controller 形成环。
struct Controller(ICoreWebView2Controller);
impl Drop for Controller {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.Close();
        }
    }
}

/// 与插件清单使用同一套相对路径约束。逐段编码，防止 #、% 等文件名被当作 URL 语法。
fn entry_url(path: &Path) -> Result<String> {
    ensure!(
        path.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("html")),
        "WebView2: HTML"
    );
    let mut url = url::Url::parse("https://asako.invalid/")?;
    {
        let mut segments = url.path_segments_mut().expect("HTTPS");
        for part in path.components() {
            let s = part.as_os_str().to_str().context("WebView2: UTF-8")?;
            ensure!(asakoview_core::storage::valid_component(s), "WebView2: {s}");
            segments.push(s);
        }
    }
    Ok(url.into())
}

/// 校验收发消息时的文档身份。允许 history API 和锚点改变本页 URL，但不授权重新导航。
fn matches_entry(url: &str, entry: &str) -> bool {
    url.split(['?', '#']).next() == Some(entry)
}

fn trusted(web: &ICoreWebView2, entry: &str) -> bool {
    let mut source = PWSTR::null();
    unsafe { web.Source(&mut source) }.is_ok() && matches_entry(&take_pwstr(source), entry)
}

/// WebView2 交出的缓冲区由 COM 分配。先查 UTF-16 长度，再拷贝到 Rust 消息队列；
/// 即使拒绝超长消息，RAII 也会释放原始缓冲区。限制只针对页面发来的单条 JSON。
fn message(json: CoTaskMemPWSTR<'_>) -> Result<String> {
    let guard = json.as_ref();
    let ptr = guard.as_pcwstr();
    ensure!(!ptr.is_null(), "WebView2: JSON");
    // SAFETY: WebMessageAsJson 返回以 0 结束的字符串，guard 和 json 持有它直到复制完毕。
    let units = unsafe { ptr.as_wide() };
    ensure!(units.len() <= 1 << 20, "WebView2: JSON > 1 Mi UTF-16");
    Ok(String::from_utf16_lossy(units))
}

#[test]
fn safe_area_clips_all_sides_without_claiming_escape() {
    use gpui::{point, px, size};
    let b = Bounds::new(point(px(50.), px(36.)), size(px(600.), px(300.)));
    let safe = SafeArea {
        top: 84.,
        side: 5.,
        bottom: 80.,
        capture_escape: false,
    };
    assert!(!safe.capture_escape);
    assert_eq!(
        safe.clip(b),
        Bounds::new(point(px(55.), px(84.)), size(px(590.), px(172.)))
    );
    let below = Bounds::new(point(px(50.), px(400.)), b.size);
    assert_eq!(safe.clip(below).top(), below.top());
    assert_eq!(SafeArea::default().clip(b), b);
}

fn physical(bounds: Bounds<Pixels>, scale: f32) -> Option<RECT> {
    let pixel = |v: Pixels| (f32::from(v) * scale).round() as i32;
    let rect = RECT {
        left: pixel(bounds.origin.x),
        top: pixel(bounds.origin.y),
        right: pixel(bounds.origin.x + bounds.size.width),
        bottom: pixel(bounds.origin.y + bounds.size.height),
    };
    (rect.left < rect.right && rect.top < rect.bottom).then_some(rect)
}

impl WebHost {
    pub fn new(
        w: &Window,
        directory: &Path,
        entry: &Path,
        profile: &Path,
        events: Sender<Event>,
    ) -> Result<Self> {
        let parent = crate::tray::native(w).context("WebView2: HWND")?;
        Self::start(HWND(parent), directory, entry, profile, events)
    }

    fn start(
        parent: HWND,
        directory: &Path,
        entry: &Path,
        profile: &Path,
        events: Sender<Event>,
    ) -> Result<Self> {
        ensure!(
            directory.is_absolute() && profile.is_absolute(),
            "WebView2: path"
        );
        let state = Rc::new(State {
            view_keys: Cell::new(None),
            file_zoom: Cell::new(None),
            entry: entry_url(entry)?,
            surface: WebSurface::new(parent, events, true),
            shared: Cell::default(),
            login: OnceCell::default(),
        });
        let weak = Rc::downgrade(&state);
        let root = HSTRING::from(directory.as_os_str());
        let created =
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, env| {
                if let Some(state) = weak.upgrade() {
                    state.check(|| {
                        result?;
                        state.create_controller(env.context("WebView2: environment")?, root)
                    });
                }
                Ok(())
            }));
        // 使用系统安装的 Runtime；不附带 Chromium，也不在扫描清单时探测、下载组件。
        unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                &HSTRING::from(profile.as_os_str()),
                None,
                &created,
            )?;
        }
        Ok(Self(state))
    }

    pub fn file_zoom(&self, zoom: f64) {
        if self.0.file_zoom.replace(Some(zoom)) != Some(zoom)
            && let Some(c) = self.0.controller.get()
        {
            self.0.check(|| unsafe {
                c.0.SetZoomFactor(zoom)?;
                Ok(())
            });
        }
    }
    pub fn view_keys(&self, immersive: bool) {
        self.0.view_keys.set(Some(immersive));
    }
    pub fn check_escape(&self, epoch: u64) {
        self.0.check_escape(epoch);
    }
    pub fn accepts_escape(&self, epoch: u64) -> bool {
        self.0.accepts_escape(epoch) && self.visible()
    }

    pub fn visible(&self) -> bool {
        let state = &self.0;
        let mut shown = BOOL::default();
        state.ready.get()
            && !state.failed.get()
            && state.bounds.get().is_some()
            && state
                .controller
                .get()
                .is_some_and(|c| unsafe { c.0.IsVisible(&mut shown).is_ok() && shown.as_bool() })
    }

    /// 网页消息只提示检查；进入全屏必须由 WebView2 确认已接受用户手势。
    pub fn fullscreen_element(&self) -> Result<bool> {
        let ctrl = self.0.controller.get().context("not_ready")?;
        let mut value = BOOL::default();
        unsafe {
            ctrl.0
                .CoreWebView2()?
                .ContainsFullScreenElement(&mut value)?
        };
        Ok(value.as_bool())
    }

    /// 鼠标按了原生收起按钮后把按键还给正文。绝不跨窗口激活，也不抢侧栏焦点。
    pub fn resume_input(&self) {
        let state = &self.0;
        if state.bounds.get().is_some()
            && let Some(ctrl) = state.controller.get()
            && unsafe { GetFocus() } == state.parent.get().0
        {
            unsafe {
                let _ = ctrl
                    .0
                    .MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            }
        }
    }
    pub fn place(&self, w: &Window, bounds: Option<Bounds<Pixels>>) {
        self.0.place(w, bounds, SafeArea::default());
    }
    #[cfg(test)]
    pub(crate) fn live_top(&self) -> Option<i32> {
        let mut b = RECT::default();
        unsafe {
            self.0.controller.get()?.0.Bounds(&mut b).ok()?;
        }
        self.visible().then_some(b.top)
    }
    #[cfg(test)]
    pub(crate) fn focus_for_test(&self) -> Result<()> {
        self.0.focus_for_test()
    }
    #[cfg(test)]
    pub(crate) fn focused_for_test(&self) -> bool {
        self.0.focused.get()
    }
    #[cfg(test)]
    pub(crate) fn click_for_test(&self) -> Result<()> {
        self.0.focus_for_test()?;
        unsafe {
            let web = self.0.controller.get().unwrap().0.CoreWebView2()?;
            for kind in ["mousePressed", "mouseReleased"] {
                let data =
                    serde_json::json!({"type":kind,"x":30,"y":30,"button":"left","clickCount":1});
                web.CallDevToolsProtocolMethod(
                    &HSTRING::from("Input.dispatchMouseEvent"),
                    &HSTRING::from(data.to_string()),
                    &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|status, _| {
                        status
                    })),
                )?;
            }
        }
        Ok(())
    }

    pub fn place_content(&self, w: &Window, bounds: Bounds<Pixels>, safe: SafeArea) {
        self.0.place(w, Some(bounds), safe);
    }
    #[cfg(test)]
    fn place_native(&self, parent: HWND, origin: gpui::Point<Pixels>, rect: Option<RECT>) {
        self.0.place_native(parent, origin, rect);
    }
}
impl WebSurface {
    #[cfg(test)]
    fn focus_for_test(&self) -> Result<()> {
        unsafe {
            self.controller
                .get()
                .context("WebView2")?
                .0
                .MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)?;
        }
        Ok(())
    }
    fn new(parent: HWND, events: Sender<Event>, extension: bool) -> Self {
        Self {
            parent: Cell::new(parent),
            events,
            extension,
            capture_escape: Cell::default(),
            origin: Cell::default(),
            bounds: Cell::default(),
            controller: OnceCell::new(),
            navigation: Cell::default(),
            focused: Cell::default(),
            focus_epoch: Cell::default(),
            ready: Cell::default(),
            failed: Cell::default(),
        }
    }
    /// GPUI 的遮罩画不到原生子窗口之上。打开菜单或切到别签时，调用方传 None。
    /// 创建尚未完成时也记录最后一次布局，避免首帧闪到原父窗口或覆盖菜单。
    pub fn place(&self, w: &Window, bounds: Option<Bounds<Pixels>>, safe: SafeArea) {
        self.capture_escape.set(safe.capture_escape);
        let bounds = bounds.map(|b| safe.clip(b));
        let Some(parent) = crate::tray::native(w) else {
            return;
        };
        let rect = bounds.and_then(|b| physical(b, w.scale_factor()));
        self.place_native(HWND(parent), w.bounds().origin, rect);
    }

    fn place_native(&self, parent: HWND, origin: gpui::Point<Pixels>, rect: Option<RECT>) {
        let state = self;
        let old_parent = state.parent.replace(parent);
        let moved = state.origin.replace(origin) != origin;
        let old_rect = state.bounds.replace(rect);
        if old_parent == parent && old_rect == rect && !moved {
            return;
        }
        if let Some(controller) = state.controller.get() {
            state.check(|| unsafe {
                if state.focused.get() && (rect.is_none() || old_parent != parent) {
                    return_focus(old_parent);
                }
                if old_parent != parent {
                    controller.0.SetParentWindow(parent)?;
                }
                if let Some(new_rect) = rect {
                    if old_rect != rect || old_parent != parent {
                        controller.0.SetBounds(new_rect)?;
                    }
                    // 移动窗口时子控件本身尺寸可能没变，但 IME 等候选弹层须重新定位。
                    if moved || old_parent != parent {
                        controller.0.NotifyParentWindowPositionChanged()?;
                    }
                }
                if old_rect.is_some() != rect.is_some() && (state.ready.get() || rect.is_none()) {
                    visibility(&controller.0, rect.is_some(), state.extension)?;
                }
                Ok(())
            });
        }
    }
}
impl WebHost {
    /// 纯 Web 视图和未声明 handler 的包无需探测登录策略。
    pub fn can_login(&self, root: &Path, id: &str) -> bool {
        *self.0.login.get_or_init(|| {
            crate::web_login::valid_root(root, id)
                && self.0.controller.get().is_some_and(|ctrl| unsafe {
                    ctrl.0
                        .CoreWebView2()
                        .is_ok_and(|web| crate::web_login::supported(&web))
                })
        })
    }
    pub fn shared(&self) -> bool {
        self.0.shared.get()
    }

    pub fn post_bytes(&self, id: &str, bytes: &[u8]) -> Result<()> {
        let state = &self.0;
        ensure!(self.shared() && state.ready.get() && !state.failed.get() && !bytes.is_empty());
        // SAFETY: 仅在控制器所属 STA 上访问指针，映射恰有 bytes.len() 字节。
        // 投递后渲染进程持有自己的引用；不重复写入或复用旧映射。
        unsafe {
            let web = state
                .controller
                .get()
                .context("not_ready")?
                .0
                .CoreWebView2()?;
            ensure!(trusted(&web, &state.entry), "origin");
            let env = web
                .cast::<ICoreWebView2_2>()?
                .Environment()?
                .cast::<ICoreWebView2Environment12>()?;
            let web = web.cast::<ICoreWebView2_17>()?;
            let buffer = env.CreateSharedBuffer(bytes.len() as u64)?;
            let mut dest = std::ptr::null_mut();
            buffer.Buffer(&mut dest)?;
            ensure!(!dest.is_null());
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dest, bytes.len());
            let info = serde_json::json!({"type":"asako:bytes","id":id}).to_string();
            let sent = web.PostSharedBufferToScript(
                &buffer,
                COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_ONLY,
                &HSTRING::from(info),
            );
            let _ = buffer.Close();
            sent?;
        }
        Ok(())
    }
    pub fn post(&self, json: &str) -> Result<()> {
        let state = &self.0;
        ensure!(
            state.ready.get() && !state.failed.get(),
            "WebView2: not ready"
        );
        let controller = state.controller.get().context("WebView2: controller")?;
        unsafe {
            let web = controller.0.CoreWebView2()?;
            ensure!(trusted(&web, &state.entry), "WebView2: origin");
            web.PostWebMessageAsJson(&HSTRING::from(json))?;
        }
        Ok(())
    }

    /// GPUI 自己的 FocusHandle 不控制 WebView2 的子 HWND。处理 Esc 等宿主快捷键时，
    /// 从接收事件的 GPUI 任务把原生焦点交还父窗，不能在同步 COM 输入回调里操作。
    pub fn blur(&self) {
        if self.0.focused.get() {
            return_focus(self.0.parent.get());
        }
    }
}

impl Drop for WebHost {
    fn drop(&mut self) {
        self.blur();
    }
}

fn return_focus(hwnd: HWND) {
    // 只取回这个窗口的键盘焦点，不激活后台窗口或抢走独立设置窗口的焦点。
    unsafe {
        if IsChild(hwnd.0, GetFocus()) != 0 {
            SetFocus(hwnd.0);
        }
    }
}

fn visibility(controller: &ICoreWebView2Controller, visible: bool, extension: bool) -> Result<()> {
    unsafe {
        controller.SetIsVisible(visible)?;
        // 只在子窗口真正显示或收起时通知 SDK。遮罩和切签不一定改变顶层窗口焦点。
        if extension {
            controller
                .CoreWebView2()?
                .PostWebMessageAsJson(if visible {
                    w!(r#"{"type":"asako:visibility","active":true}"#)
                } else {
                    w!(r#"{"type":"asako:visibility","active":false}"#)
                })?;
        } else if let Ok(web) = controller.CoreWebView2()?.cast::<ICoreWebView2_3>() {
            // 文档被遮挡时挂起脚本；快速往返时由完成回调补一次恢复。
            if visible {
                let _ = web.Resume();
            } else {
                let ctrl = controller.clone();
                let _ = web.TrySuspend(&TrySuspendCompletedHandler::create(Box::new(
                    move |_, _| {
                        let mut shown = BOOL::default();
                        if ctrl.IsVisible(&mut shown).is_ok() && shown.as_bool() {
                            let _ = ctrl.CoreWebView2()?.cast::<ICoreWebView2_3>()?.Resume();
                        }
                        Ok(())
                    },
                )));
            }
        }
        // 低内存目标只是提示；不挂起脚本，切回标签时不用重建 DOM、重跑下载。
        if let Ok(web) = controller.CoreWebView2()?.cast::<ICoreWebView2_19>() {
            let _ = web.SetMemoryUsageTargetLevel(if visible {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
            } else {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
            });
        }
    }
    Ok(())
}

impl WebSurface {
    fn set_focused(&self, focused: bool) {
        self.focused.set(focused);
        if !focused {
            self.focus_epoch.set(self.focus_epoch.get().wrapping_add(1));
        }
    }
    fn accepts_escape(&self, epoch: u64) -> bool {
        self.focus_epoch.get() == epoch
            && self.focused.get()
            && self.ready.get()
            && self.bounds.get().is_some()
            && !self.failed.get()
    }
    fn observe_escape(web: &ICoreWebView2, scripts: bool) {
        let script = format!("({})({scripts})", include_str!("webhost/escape.js"));
        unsafe {
            let _ = web.ExecuteScript(
                &HSTRING::from(script),
                &ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(()))),
            );
        }
    }
    fn check_escape(&self, epoch: u64) {
        // 紧跟点按的第一键可能早于 GotFocus 通知；返回时再核实焦点。
        if self.focus_epoch.get() != epoch || !self.ready.get() || self.bounds.get().is_none() {
            return;
        }
        let Some(ctrl) = self.controller.get() else {
            return;
        };
        let Ok(web) = (unsafe { ctrl.0.CoreWebView2() }) else {
            return;
        };
        let events = self.events.clone();
        let done = ExecuteScriptCompletedHandler::create(Box::new(move |hr, raw| {
            if hr.is_ok() && raw == "true" {
                let _ = events.try_send(Event::PageEscape(epoch));
            }
            Ok(())
        }));
        unsafe {
            let _ = web.ExecuteScript(w!("window.__asakoTakeEscape()"), &done);
        }
    }
    fn check(&self, f: impl FnOnce() -> Result<()>) {
        if !self.failed.get()
            && let Err(error) = f()
        {
            self.failed.set(true);
            let _ = self.events.try_send(Event::Failed(format!("{error:#}")));
        }
    }

    /// 每次宿主主动发起导航前清空代数，拒绝同页脚本、链接和重定向抢占。
    fn accept(&self, id: u64) -> bool {
        if self.navigation.get().is_some() {
            return false;
        }
        self.navigation.set(Some(id));
        self.focus_epoch.set(self.focus_epoch.get().wrapping_add(1));
        true
    }
}
impl State {
    fn create_controller(
        self: &Rc<Self>,
        env: ICoreWebView2Environment,
        root: HSTRING,
    ) -> Result<()> {
        let parent = self.parent.get();
        let weak = Rc::downgrade(self);
        let created = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |result, controller| {
                let controller = controller.map(Controller);
                if let Some(state) = weak.upgrade() {
                    state.check(|| {
                        result?;
                        let ctrl = controller.context("WebView2: controller")?;
                        state.install(&ctrl.0, parent, &root)?;
                        let _ = state.controller.set(ctrl);
                        Ok(())
                    });
                }
                Ok(())
            },
        ));
        unsafe { env.CreateCoreWebView2Controller(parent, &created)? };
        Ok(())
    }

    fn install(
        self: &Rc<Self>,
        ctrl: &ICoreWebView2Controller,
        parent: HWND,
        root: &HSTRING,
    ) -> Result<()> {
        unsafe {
            ctrl.SetIsVisible(false)?;
            if let Some(z) = self.file_zoom.get() {
                ctrl.SetZoomFactor(z)?;
            }
            if self.parent.get() != parent {
                ctrl.SetParentWindow(self.parent.get())?;
            }
            if let Some(rect) = self.bounds.get() {
                ctrl.SetBounds(rect)?;
            }
            ctrl.cast::<ICoreWebView2Controller4>()?
                .SetAllowExternalDrop(false)?;
            let web = ctrl.CoreWebView2()?;
            // 不使用 file:// 或本地 HTTP 服务，JS 模块、WebGL、同源相对资源仍可正常使用。
            web.cast::<ICoreWebView2_3>()?
                .SetVirtualHostNameToFolderMapping(
                    w!("asako.invalid"),
                    root,
                    COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_DENY,
                )?;
            restrict(&web)?;
            // 利用已创建的本地环境探测接口，启动和目录扫描阶段不创建浏览器。
            self.shared.set(
                web.cast::<ICoreWebView2_17>().is_ok()
                    && web
                        .cast::<ICoreWebView2_2>()?
                        .Environment()?
                        .cast::<ICoreWebView2Environment12>()
                        .and_then(|env| env.CreateSharedBuffer(1))
                        .and_then(|b| b.Close())
                        .is_ok(),
            );
            self.connect(&web, ctrl)?;
            // 注册是异步操作，确认完成才导航。入口 HTML 的第一段脚本就能使用 SDK；
            // 不等待同步回调、不依赖远程 CDN，旧的 chrome.webview 消息接口照常可用。
            let weak = Rc::downgrade(self);
            web.AddScriptToExecuteOnDocumentCreated(
                &HSTRING::from(include_str!("extensions/sdk.js")),
                &AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
                    move |result, _| {
                        if let Some(state) = weak.upgrade() {
                            state.check(|| {
                                result?;
                                let controller =
                                    state.controller.get().context("WebView2: controller")?;
                                controller
                                    .0
                                    .CoreWebView2()?
                                    .Navigate(&HSTRING::from(&state.entry))?;
                                Ok(())
                            });
                        }
                        Ok(())
                    },
                )),
            )?;
        }
        Ok(())
    }

    fn connect(self: &Rc<Self>, web: &ICoreWebView2, ctrl: &ICoreWebView2Controller) -> Result<()> {
        // 回调与控制器同寿命，Close 一并解除订阅；不长期保存事件令牌。
        unsafe {
            let weak = Rc::downgrade(self);
            web.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    // 一个宿主只对应一份文档。即使重载的是同一个 URL，新页面也可能复用
                    // 旧请求的 id，收到上次读取或脚本的回包。重试必须通过宿主重新挂载。
                    let mut id = 0;
                    let mut url = PWSTR::null();
                    if let Some(state) = weak.upgrade()
                        && state.navigation.get().is_none()
                        && args.NavigationId(&mut id).is_ok()
                        && args.Uri(&mut url).is_ok()
                        && take_pwstr(url) == state.entry
                        && state.accept(id)
                    {
                        return Ok(());
                    }
                    args.SetCancel(true)
                })),
                &mut 0,
            )?;
            let weak = Rc::downgrade(self);
            web.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |web, args| {
                    if let (Some(state), Some(args), Some(web)) = (weak.upgrade(), args, web) {
                        state.check(|| {
                            // 被拦截的后续导航仍可能产生完成事件；其取消不代表初次加载失败。
                            let mut id = 0;
                            args.NavigationId(&mut id)?;
                            if state.navigation.get() != Some(id) || state.ready.get() {
                                return Ok(());
                            }
                            let mut success = BOOL::default();
                            args.IsSuccess(&mut success)?;
                            if !success.as_bool() {
                                let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                                args.WebErrorStatus(&mut status)?;
                                anyhow::bail!("WebView2: {:?}", status);
                            }
                            // 本地文件在扫描后被移除时，HTTP 404 也可能是一次“导航成功”。
                            let mut status = 0;
                            args.cast::<ICoreWebView2NavigationCompletedEventArgs2>()?
                                .HttpStatusCode(&mut status)?;
                            ensure!(status < 400, "WebView2: HTTP {status}");
                            ensure!(trusted(&web, &state.entry), "WebView2: origin");
                            WebSurface::observe_escape(&web, true);
                            let ctrl = state.controller.get().context("WebView2: controller")?;
                            visibility(&ctrl.0, state.bounds.get().is_some(), true)?;
                            state.ready.set(true);
                            let _ = state.events.try_send(Event::Ready);
                            Ok(())
                        });
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            let weak = Rc::downgrade(self);
            web.add_WebMessageReceived(
                &WebMessageReceivedEventHandler::create(Box::new(move |web, args| {
                    // 仅订阅顶层消息；同时核对发件页面和当前页面，防止导航在队列中跨页。
                    if let (Some(state), Some(args), Some(web)) = (weak.upgrade(), args, web)
                        && !state.failed.get()
                    {
                        let mut source = PWSTR::null();
                        args.Source(&mut source)?;
                        if matches_entry(&take_pwstr(source), &state.entry)
                            && trusted(&web, &state.entry)
                        {
                            let mut json = PWSTR::null();
                            args.WebMessageAsJson(&mut json)?;
                            let json = CoTaskMemPWSTR::from(json);
                            state.check(|| {
                                // 再忙也给初始化/错误通知预留位置。连续过载显式报错，而不是
                                // 让页面无限等待已被丢弃的请求或在 UI 线程阻塞发送。
                                if let Some(n) = state.events.capacity() {
                                    ensure!(state.events.len() + 2 < n, "WebView2: IPC queue full");
                                }
                                let _ = state.events.try_send(Event::Message(message(json)?));
                                Ok(())
                            });
                        }
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            let weak = Rc::downgrade(self);
            web.add_ContainsFullScreenElementChanged(
                &ContainsFullScreenElementChangedEventHandler::create(Box::new(move |web, _| {
                    // COM 回调里只排队，不重入 GPUI。原生退出可能早于网页消息，
                    // 也可能发生在页面被命令面板遮住、无法发送消息的时候。
                    if let (Some(state), Some(web)) = (weak.upgrade(), web)
                        && state.ready.get()
                        && !state.failed.get()
                        && trusted(&web, &state.entry)
                    {
                        let _ = state.events.try_send(Event::FullscreenChanged);
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            let weak = Rc::downgrade(self);
            web.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                    if let (Some(state), Some(args)) = (weak.upgrade(), args) {
                        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                        args.ProcessFailedKind(&mut kind)?;
                        // GPU 等辅助进程由浏览器自行恢复；仅宣布主进程或本页渲染进程退出。
                        if matches!(
                            kind,
                            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                                | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                        ) {
                            state.check(|| anyhow::bail!("WebView2: {:?}", kind));
                        }
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            let weak = Rc::downgrade(self);
            ctrl.add_AcceleratorKeyPressed(
                &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                    if let (Some(state), Some(args)) = (weak.upgrade(), args) {
                        accelerator(&args, &state, Some(&state))?;
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            // 主视图、侧栏可同时存在。隐藏其中一个时不能抢走另一个的键盘焦点。
            let focus = |value| {
                let weak = Rc::downgrade(self);
                FocusChangedEventHandler::create(Box::new(move |_, _| {
                    if let Some(state) = weak.upgrade() {
                        state.set_focused(value);
                    }
                    Ok(())
                }))
            };
            ctrl.add_GotFocus(&focus(true), &mut 0)?;
            ctrl.add_LostFocus(&focus(false), &mut 0)?;
        }
        Ok(())
    }
}

/// 不授予页面本机对象、浏览器弹窗、下载或设备权限；与阅读器的通信只走 JSON。
/// 拒绝外部协议和框架导航，避免其他页面借本地页面的身份与宿主交互。
pub(crate) fn restrict(web: &ICoreWebView2) -> Result<()> {
    unsafe {
        let settings = web.Settings()?.cast::<ICoreWebView2Settings4>()?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetAreBrowserAcceleratorKeysEnabled(false)?;
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        settings.SetIsPasswordAutosaveEnabled(false)?;
        settings.SetIsGeneralAutofillEnabled(false)?;
        settings.SetIsBuiltInErrorPageEnabled(false)?;
        web.add_FrameNavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetCancel(true)?;
                }
                Ok(())
            })),
            &mut 0,
        )?;
        web.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut 0,
        )?;
        web.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                }
                Ok(())
            })),
            &mut 0,
        )?;
        web.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
            &DownloadStartingEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetCancel(true)?;
                }
                Ok(())
            })),
            &mut 0,
        )?;
        web.cast::<ICoreWebView2_18>()?
            .add_LaunchingExternalUriScheme(
                &LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
                    if let Some(args) = args {
                        args.SetCancel(true)?;
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
    }
    Ok(())
}

/// 子 HWND 不经过 GPUI 的键盘解析器。按同一键盘布局取键名，再复用录制时的规范化规则，
/// 不把用户的键位翻译成美式键盘上的物理位置。普通输入、Tab 焦点导航等留给网页。
fn web_chord(key: u16, mut m: gpui::Modifiers) -> Option<String> {
    if m.platform || (!m.control && !m.alt && !matches!(key, VK_ESCAPE | VK_F1..=VK_F24)) {
        return None;
    }
    let name = match key {
        VK_ESCAPE => "escape",
        VK_TAB => "tab",
        VK_BACK => "backspace",
        VK_DELETE => "delete",
        VK_INSERT => "insert",
        VK_RETURN => "enter",
        VK_SPACE => "space",
        VK_HOME => "home",
        VK_END => "end",
        VK_PRIOR => "pageup",
        VK_NEXT => "pagedown",
        VK_UP => "up",
        VK_DOWN => "down",
        VK_LEFT => "left",
        VK_RIGHT => "right",
        VK_APPS => "menu",
        VK_BROWSER_BACK => "back",
        VK_BROWSER_FORWARD => "forward",
        VK_ADD => "=",
        VK_SUBTRACT => "-",
        VK_NUMPAD0 => "0",
        VK_NUMPAD1 => "1",
        VK_NUMPAD2 => "2",
        VK_F1..=VK_F24 => return Some(keymap::chord(&m, &format!("f{}", key - VK_F1 + 1))),
        // GPUI 0.3 将 Shift + 数字或标点折成一个字符（例如 Ctrl+Shift+, → Ctrl+<）。
        // ToUnicode 的 0x04 位保证不改变输入法/死键状态；这里只模拟 Shift，不带 Ctrl/Alt。
        VK_0..=VK_9 | VK_OEM_1..=VK_OEM_3 | VK_OEM_4..=VK_OEM_8 | VK_OEM_102 | VK_ABNT_C1
            if m.shift =>
        {
            let mut state = [0u8; 256];
            state[VK_SHIFT as usize] = 0x80;
            let mut chars = [0u16; 8];
            let len = unsafe {
                let scan = MapVirtualKeyW(key.into(), MAPVK_VK_TO_VSC);
                ToUnicode(
                    key.into(),
                    scan,
                    state.as_ptr(),
                    chars.as_mut_ptr(),
                    chars.len() as i32,
                    0x05,
                )
            };
            if len == 0 {
                return None;
            }
            m.shift = false;
            let name = String::from_utf16(chars.get(..len.unsigned_abs() as usize)?).ok()?;
            return Some(keymap::chord(&m, &name));
        }
        _ => {
            // 高位可能携带死键标志，低 16 位才是未按 Shift 时的字符。
            let code = unsafe { MapVirtualKeyW(key.into(), MAPVK_VK_TO_CHAR) } & 0xffff;
            let ch = char::from_u32(code)?.to_ascii_lowercase();
            return (!ch.is_control()).then(|| keymap::chord(&m, ch.encode_utf8(&mut [0; 4])));
        }
    };
    Some(keymap::chord(&m, name))
}

/// 控制器和 GPUI 共用 STA，读取最新绑定后只转发原有宿主命令。扩展不能触发底层文档的
/// 编辑、保存或打印；Ctrl+Z 等页面编辑命令仍交给页面。两种宿主统一在这里解析一次。
fn shortcut(raw: &str, document: bool, view_keys: Option<bool>) -> Option<Cmd> {
    Some(match keymap::resolve_web(raw)? {
        "ctrl+w" => Cmd::Close,
        "ctrl+k" => Cmd::Palette,
        "ctrl+shift+," => Cmd::ToggleVerticalTabs,
        "ctrl+," => Cmd::Reading,
        "ctrl+tab" => Cmd::NextTab(false),
        "ctrl+shift+tab" => Cmd::NextTab(true),
        "ctrl+t" => Cmd::NewHome,
        "ctrl+o" => Cmd::Open,
        "escape" => Cmd::Cancel,
        "f10" => Cmd::Borderless,
        "ctrl+shift+f11" => Cmd::ImmersiveFullscreen,
        "ctrl+shift+f" | "ctrl+shift+b" | "f11" if document || view_keys.is_some() => {
            Cmd::BarsToggle
        }
        _ if !document => return None,
        "f2" => Cmd::RenameFile,
        "ctrl+e" => Cmd::Mode,
        "ctrl+shift+e" => Cmd::Tree,
        "ctrl+s" => Cmd::SaveText(false),
        "ctrl+shift+s" => Cmd::SaveAs,
        "ctrl+p" => Cmd::Print,
        "ctrl+f" => Cmd::Search,
        "ctrl+=" => Cmd::Scale(1.2),
        "ctrl+-" => Cmd::Scale(1. / 1.2),
        "ctrl+0" => Cmd::Zoom(1.),
        "ctrl+1" => Cmd::Fit(true),
        "ctrl+2" => Cmd::Fit(false),
        _ => return None,
    })
}

/// AcceleratorKeyPressed 阻塞浏览器的输入线程，先告知已消费，再通过通道异步派发。
fn accelerator(
    args: &ICoreWebView2AcceleratorKeyPressedEventArgs,
    surface: &WebSurface,
    view: Option<&State>,
) -> windows::core::Result<()> {
    unsafe {
        let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
        args.KeyEventKind(&mut kind)?;
        let down = |key| GetKeyState(i32::from(key)) < 0;
        // 不丢弃整个 SYSKEYDOWN：除 F10 外，用户也能录制 Alt 组合。AltGr 输入优先。
        if !matches!(
            kind,
            COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN | COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
        ) || (down(VK_CONTROL) && down(VK_RMENU))
        {
            return Ok(());
        }
        let mut key = 0;
        args.VirtualKey(&mut key)?;
        let mods = gpui::Modifiers {
            control: down(VK_CONTROL),
            shift: down(VK_SHIFT),
            alt: down(VK_MENU),
            platform: down(VK_LWIN) || down(VK_RWIN),
            ..Default::default()
        };
        let escape = key == u32::from(VK_ESCAPE);
        let exit = escape
            && (surface.capture_escape.get()
                || view.is_some_and(|s| s.view_keys.get() == Some(true)));
        let Some(action) = exit.then_some(Cmd::Cancel).or_else(|| {
            web_chord(key as u16, mods).and_then(|raw| {
                shortcut(&raw, view.is_none(), view.and_then(|s| s.view_keys.get())).or_else(|| {
                    view?.file_zoom.get()?;
                    shortcut(&raw, true, None)
                        .filter(|cmd| matches!(cmd, Cmd::Zoom(_) | Cmd::Fit(_) | Cmd::Scale(_)))
                })
            })
        }) else {
            return Ok(());
        };
        let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
        args.PhysicalKeyStatus(&mut status)?;
        if escape && action == Cmd::Cancel && !exit {
            // 不截断网页真正的 keydown。回到 STA 消息泵后再检查冒泡与 preventDefault。
            args.SetHandled(false)?;
            if !status.WasKeyDown.as_bool() {
                let _ = surface
                    .events
                    .try_send(Event::CheckEscape(surface.focus_epoch.get()));
            }
            return Ok(());
        }
        args.SetHandled(true)?;
        if !status.WasKeyDown.as_bool() {
            // AcceleratorKeyPressed 正在阻塞浏览器线程，此处不回调 WebView 做 DOM 查询。
            let _ = surface.events.try_send(if exit {
                Event::ImmersiveEscape
            } else if action == Cmd::RenameFile {
                Event::CheckRenameFocus
            } else {
                Event::Shortcut(action)
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    #[test]
    fn page_identity_is_not_a_prefix() -> Result<()> {
        let entry = entry_url(Path::new("ui/星 图#%.html"))?;
        assert_eq!(
            entry,
            "https://asako.invalid/ui/%E6%98%9F%20%E5%9B%BE%23%25.html"
        );
        assert!(matches_entry(&format!("{entry}?v=1#top"), &entry));
        assert!(!matches_entry(&format!("{entry}.html"), &entry));
        assert!(!matches_entry(
            "https://asako.invalid.evil/ui/index.html",
            &entry
        ));
        for path in [
            "../escape.html",
            "C:/index.html",
            "\\index.html",
            "file:page.html",
            "note.txt",
        ] {
            assert!(entry_url(Path::new(path)).is_err(), "{path}");
        }
        Ok(())
    }

    #[test]
    fn dpi_rounds_edges_not_sizes() {
        let bounds = Bounds::new(point(px(3.), px(1.)), size(px(3.), px(5.)));
        let rect = physical(bounds, 1.5).unwrap();
        assert_eq!((rect.left, rect.top, rect.right, rect.bottom), (5, 2, 9, 9));
        assert!(physical(Bounds::default(), 1.5).is_none());
    }

    #[test]
    fn message_budget_counts_utf16_units() {
        let text = "🪐".repeat(1 << 19);
        assert_eq!(message(text.as_str().into()).unwrap(), text);
        let too_long = text + "0";
        assert!(message(too_long.as_str().into()).is_err());
    }

    #[test]
    fn host_shortcuts_leave_page_editing_and_tab_order_alone() {
        keymap::sync(&crate::AppConfig::default());
        // 焦点在子 HWND 时也必须区分“保存/另存为”和“切视图/文件树”。
        for (key, cmd) in [
            ("ctrl+0", Cmd::Zoom(1.)),
            ("ctrl+1", Cmd::Fit(true)),
            ("ctrl+2", Cmd::Fit(false)),
            ("ctrl+s", Cmd::SaveText(false)),
            ("ctrl+shift+s", Cmd::SaveAs),
            ("f2", Cmd::RenameFile),
            ("ctrl+e", Cmd::Mode),
            ("ctrl+shift+e", Cmd::Tree),
            ("ctrl+f", Cmd::Search),
            ("ctrl+shift+f", Cmd::BarsToggle),
            ("ctrl+p", Cmd::Print),
        ] {
            assert_eq!(shortcut(key, true, None), Some(cmd));
            assert_eq!(shortcut(key, false, None), None);
        }
        assert_eq!(shortcut("escape", false, Some(false)), Some(Cmd::Cancel));
        assert_eq!(shortcut("escape", false, Some(true)), Some(Cmd::Cancel));
        for key in ["ctrl+shift+b", "ctrl+shift+f", "f11"] {
            assert_eq!(shortcut(key, false, Some(false)), Some(Cmd::BarsToggle));
            assert_eq!(shortcut(key, false, None), None);
        }
        for document in [false, true] {
            for (key, cmd) in [
                ("ctrl+tab", Cmd::NextTab(false)),
                ("ctrl+shift+tab", Cmd::NextTab(true)),
                ("ctrl+shift+,", Cmd::ToggleVerticalTabs),
                ("ctrl+t", Cmd::NewHome),
                ("ctrl+o", Cmd::Open),
                ("escape", Cmd::Cancel),
                ("f10", Cmd::Borderless),
                ("ctrl+shift+f11", Cmd::ImmersiveFullscreen),
            ] {
                assert_eq!(shortcut(key, document, None), Some(cmd));
            }
            for key in [
                "ctrl+c",
                "ctrl+v",
                "ctrl+x",
                "ctrl+z",
                "ctrl+y",
                "ctrl+shift+z",
                "ctrl+shift+w",
            ] {
                assert_eq!(shortcut(key, document, None), None);
            }
        }
        for shift in [false, true] {
            let m = gpui::Modifiers {
                shift,
                ..Default::default()
            };
            assert_eq!(web_chord(VK_TAB, m), None);
            assert_eq!(web_chord(VK_P, m), None);
        }
    }

    #[test]
    fn document_print_follows_rebinding_without_giving_extensions_print_access() {
        let mut config = crate::AppConfig::default();
        config
            .shortcuts
            .insert("print".into(), "ctrl+shift+p".into());
        keymap::sync(&config);
        let mods = gpui::Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        let raw = web_chord(VK_P, mods).unwrap();
        assert_eq!(shortcut(&raw, true, None), Some(Cmd::Print));
        assert_eq!(shortcut(&raw, false, None), None);
        assert_eq!(shortcut("ctrl+p", true, None), None);
        keymap::sync(&crate::AppConfig::default());
    }

    /// 独立 STA 测试线程自带唯一消息循环，不在 GPUI 或 WebView 回调中嵌套等待。
    /// 不依赖用户安装的插件、用户配置或网络；持续集成机可不装 WebView2。
    #[test]
    #[ignore = "需要本机 WebView2 Runtime"]
    fn native_round_trip() -> Result<()> {
        round_trip(false)
    }

    #[test]
    #[ignore = "需要本机 WebView2 Runtime 和可见桌面"]
    fn native_dom_fullscreen_events() -> Result<()> {
        round_trip(true)
    }

    fn round_trip(check_fullscreen: bool) -> Result<()> {
        use std::{
            fs,
            time::{Duration, Instant},
        };
        use windows::Win32::System::Com::*;
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        struct Parents(Vec<HWND>);
        impl Drop for Parents {
            fn drop(&mut self) {
                unsafe {
                    for hwnd in &self.0 {
                        DestroyWindow(hwnd.0);
                    }
                    CoUninitialize();
                }
            }
        }
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("视图");
        let profile = dir.path().join("data");
        fs::create_dir(&root)?;
        let entry = Path::new("测试 页.html");
        fs::write(
            root.join(entry),
            r#"<script type="module" src="./main.js"></script>"#,
        )?;
        fs::write(
            root.join("main.js"),
            r#"
            document.addEventListener("click", async () => {
                try { await document.documentElement.requestFullscreen(); }
                catch (e) { chrome.webview.postMessage({error:e.message,focus:document.hasFocus(),visibility:document.visibilityState}); }
            }, {once:true});
            chrome.webview.addEventListener("message", async e => {
                if (e.data.type==="exit_fullscreen") {
                    if (document.fullscreenElement) await document.exitFullscreen();
                    return;
                }
                if (e.data.type==="asako:visibility") return;
                if (e.data.type==="init") {
                    // 两种传输均模拟取消以后迟到的回复，不能串到下一个请求。
                    const ctl=new AbortController();
                    const pending=asako.readBytes({offset:1,length:3,signal:ctl.signal});
                    ctl.abort();
                    if (!await pending.then(()=>false,err=>err.name==="AbortError")) return;
                    const data = new Uint8Array(await asako.readBytes({offset:1,length:3}));
                    if (e.data.capabilities.read_bytes) {
                        const asset = new Uint8Array(await asako.readAsset("sample",{offset:1,length:2}));
                        if(asset.length!==2 || asset[0]!==42 || asset[1]!==255) return;
                    }
                    const ok = data.length===3 && data[0]===255 && data[1]===2 && data[2]===3;
                    data[0]=0;
                    chrome.webview.postMessage({ok:ok && data[0]===0, via:e.data.capabilities.read_bytes});
                    return;
                }
                if (e.data.type==="reply") return;
                location.href = "other.html";
                setTimeout(() => location.reload(), 80);
                setTimeout(() => chrome.webview.postMessage(e.data), 160);
            });
        "#,
        )?;
        fs::write(
            root.join("other.html"),
            "<script>chrome.webview.postMessage('blocked')</script>",
        )?;
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        let mut parents = Parents(Vec::new());
        for _ in 0..2 {
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    windows_sys::w!("STATIC"),
                    std::ptr::null(),
                    WS_OVERLAPPEDWINDOW,
                    0,
                    0,
                    400,
                    300,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                )
            };
            ensure!(!hwnd.is_null(), "{}", std::io::Error::last_os_error());
            parents.0.push(HWND(hwnd));
        }
        let (tx, rx) = async_channel::bounded(64);
        if check_fullscreen {
            // 原生全屏需要一个真正激活的父窗；隐藏场景从进入之后才开始。
            unsafe {
                ShowWindow(parents.0[0].0, SW_SHOW);
            }
        }
        let host = WebHost::start(parents.0[0], &root, entry, &profile, tx)?;
        // 模拟用户点开另一视图又立刻关签，晚到的环境回调必须自行退出。
        let (tx2, rx2) = async_channel::bounded(64);
        drop(WebHost::start(parents.0[1], &root, entry, &profile, tx2)?);
        assert!(rx2.is_closed());
        let rect = Some(RECT {
            right: 320,
            bottom: 240,
            ..Default::default()
        });
        host.place_native(parents.0[0], Default::default(), rect);
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut ready = false;
        let mut entered = false;
        let mut cancellations = 0;
        loop {
            ensure!(Instant::now() < deadline, "WebView2 timeout");
            let mut msg = MSG::default();
            unsafe {
                if PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                } else {
                    MsgWaitForMultipleObjects(0, std::ptr::null(), 0, 5, QS_ALLINPUT);
                }
            }
            match rx.try_recv() {
                Ok(Event::Ready) => {
                    ensure!(!ready, "同一视图不应重载入口文档");
                    ready = true;
                    if check_fullscreen {
                        // 只在此隔离测试页模拟用户手势，不控制鼠标、不激活外部窗口。
                        // JS 不发送 view_fullscreen，确保确实收到了原生事件。
                        host.click_for_test()?;
                        continue;
                    }
                    host.place_native(parents.0[0], Default::default(), None);
                    host.place_native(parents.0[1], Default::default(), rect);
                    ensure!(host.shared(), "Runtime 不支持 SharedBuffer");
                    host.post(r#"{"type":"init","capabilities":{"read_bytes":true}}"#)?;
                }
                Ok(Event::FullscreenChanged) if check_fullscreen => {
                    if !entered {
                        ensure!(host.fullscreen_element()?);
                        entered = true;
                        // 与命令面板相同，先隐藏 WebView，再让 DOM 退出。
                        host.place_native(parents.0[0], Default::default(), None);
                        host.post(r#"{"type":"exit_fullscreen"}"#)?;
                    } else {
                        ensure!(!host.fullscreen_element()?);
                        break;
                    }
                }
                Ok(Event::Message(json)) if check_fullscreen => anyhow::bail!("{json}"),
                Ok(Event::Message(json)) => {
                    let m = serde_json::from_str::<serde_json::Value>(&json)?;
                    let id = m["id"].as_str().unwrap_or_default();
                    match m["type"].as_str(){
                        Some("cancel")=>{cancellations+=1;},
                        Some("read_asset") if m["assetId"]=="sample" =>host.post_bytes(id,&[42,255])?,
                        Some("read_bytes")=>host.post_bytes(id,&[255,2,3])?,
                        Some("read")=>host.post(&serde_json::json!({"type":"reply","id":id,"data":{"offset":1,"size":4,"base64":"/wID"}}).to_string())?,
                        _ if m["via"]==true=>{
                            ensure!(m["ok"]==true);
                            host.post(r#"{"type":"init","capabilities":{"read_bytes":false}}"#)?;
                        }
                        _ if m["via"]==false=>{
                            ensure!(m["ok"]==true);
                            ensure!(cancellations==2);
                            host.post(r#"{"value":"回声"}"#)?;
                        }
                        _=>{assert_eq!(m["value"],"回声");break;}
                    }
                }
                Ok(other) => anyhow::bail!("{other:?}"),
                Err(_) => {}
            }
        }
        drop(host);
        assert!(rx.is_closed(), "回调不应在关签后继续持有宿主");
        Ok(())
    }
}
