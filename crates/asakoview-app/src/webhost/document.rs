//! 私密文档宿主。与扩展共享的只有 HWND/STA、事件转发和拒绝策略。
//! 不注册消息接收器，不放开宿主对象、权限、弹窗、下载或真实目录映射。
use super::*;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct WebPaper([u32; 5]);
impl WebPaper {
    pub fn from_theme(t: crate::Theme) -> Option<Self> {
        let p = t.reading?;
        Some(Self(
            [t.surface, t.ink, p.selection, t.accent, p.code]
                .map(|c| crate::paper::packed(crate::paper::bytes(c))),
        ))
    }
}
#[cfg(test)]
mod tests;
use crate::{
    document_preview::resources::{Route, Site},
    web_login::Profile,
};
use std::{cell::RefCell, path::PathBuf};
use windows::Win32::UI::Shell::SHCreateMemStream;
#[derive(Clone)]
pub(crate) struct DocumentPreview(Rc<Document>);
struct Document {
    surface: WebSurface,
    profile: Option<Profile>,
    site: RefCell<Site>,
    vars: RefCell<Vec<(String, String)>>,
    serial: Cell<u64>,
    // 取得滚动量再导航、热换样式都是异步的；仅 surface.ready 为真时仍可能显示上一版。
    applied: Cell<u64>,
    allowed: Cell<bool>,
    ratio: Cell<f64>,
    zoom: Cell<f64>,
    probe: Cell<Option<(u64, i32, i32, f32)>>,
    probe_epoch: Cell<u64>,
    natural_width: Cell<Option<(u64, f64)>>,
    // 只通知独立文档配置的明暗偏好，不能用阅读器的深色纸替换网页默认白底。
    dark: Cell<bool>,
    // 与文档 serial 分开：换色不算一次导航，也不得打乱打印可用性或样式关联提示。
    paper: Cell<Option<WebPaper>>,
    paper_revision: Cell<u64>,
    paper_failed: Cell<bool>,
}
impl Drop for Document {
    fn drop(&mut self) {
        if self.surface.focused.get() {
            return_focus(self.surface.parent.get());
        }
        drop(self.surface.controller.take());
        if let Some(p) = self.profile.take() {
            p.release();
        }
    }
}
impl DocumentPreview {
    pub fn new(w: &Window, site: Site, events: Sender<Event>) -> Result<Self> {
        Self::start(HWND(crate::tray::native(w).context("HWND")?), site, events)
    }
    fn start(parent: HWND, site: Site, events: Sender<Event>) -> Result<Self> {
        let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA")?)
            .join("AsakoView/webview-documents");
        ensure!(root.is_absolute());
        crate::web_login::sweep_in(&root, "document-");
        let profile = Profile::create_in(&root, "document-")?;
        let path = HSTRING::from(profile.path().as_os_str());
        let options = CoreWebView2EnvironmentOptions::default();
        unsafe {
            options.set_exclusive_user_data_folder_access(true);
        }
        let mut flags = String::from(
            "--disable-background-networking --disable-quic --dns-prefetch-disable --disable-features=SpeculationRulesPrefetch,Prerender2 --force-webrtc-ip-handling-policy=disable_non_proxied_udp",
        );
        if !site.policy.network {
            flags.push_str(
                r#" --host-resolver-rules="MAP * ~NOTFOUND" --proxy-server="127.0.0.1:0""#,
            );
        }
        unsafe {
            options.set_additional_browser_arguments(flags);
        }
        let options: ICoreWebView2EnvironmentOptions = options.into();
        let doc = Rc::new(Document {
            surface: WebSurface::new(parent, events, false),
            profile: Some(profile),
            site: RefCell::new(site),
            serial: Cell::new(1),
            applied: Cell::new(0),
            vars: Default::default(),
            allowed: Default::default(),
            ratio: Default::default(),
            zoom: Cell::new(1.),
            probe: Default::default(),
            probe_epoch: Default::default(),
            natural_width: Default::default(),
            dark: Cell::new(false),
            paper: Default::default(),
            paper_revision: Default::default(),
            paper_failed: Default::default(),
        });
        let weak = Rc::downgrade(&doc);
        unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                &path,
                &options,
                &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, env| {
                    if let Some(d) = weak.upgrade() {
                        d.surface.check(|| {
                            hr?;
                            d.controller(env.context("WebView2")?)
                        });
                    }
                    Ok(())
                })),
            )?;
        }
        Ok(Self(doc))
    }
    pub fn place(&self, w: &Window, bounds: Option<Bounds<Pixels>>) {
        self.0.surface.place(w, bounds, SafeArea::default());
    }
    pub fn place_content(&self, w: &Window, bounds: Option<Bounds<Pixels>>, safe: SafeArea) {
        self.0.surface.place(w, bounds, safe);
    }
    #[cfg(test)]
    pub(crate) fn bounds(&self) -> Option<RECT> {
        self.0.surface.bounds.get()
    }
    /// 测试须从 WebView2 控制器读回位置，不能只检查宿主上次请求的缓存值。
    #[cfg(test)]
    pub(crate) fn live_bounds(&self) -> Option<RECT> {
        let surface = &self.0.surface;
        let controller = &surface.controller.get()?.0;
        let mut rect = RECT::default();
        let mut visible = BOOL::default();
        // 控制器只在创建它的窗口 STA 上访问，读不到或页面尚未显示时继续等待。
        unsafe {
            controller.Bounds(&mut rect).ok()?;
            controller.IsVisible(&mut visible).ok()?;
        }
        visible.as_bool().then_some(rect)
    }
    #[cfg(test)]
    pub(crate) fn captures_fullscreen_escape(&self) -> bool {
        self.0.surface.capture_escape.get()
    }
    #[cfg(test)]
    pub(crate) fn focus_for_test(&self) -> Result<()> {
        self.0.surface.focus_for_test()
    }
    #[cfg(test)]
    pub(crate) fn focused_for_test(&self) -> bool {
        self.0.surface.focused.get()
    }
    pub fn visible(&self) -> bool {
        self.0.surface.bounds.get().is_some()
    }
    pub fn check_escape(&self, epoch: u64) {
        self.0.surface.check_escape(epoch);
    }
    pub fn accepts_escape(&self, epoch: u64) -> bool {
        self.0.surface.accepts_escape(epoch) && self.printable()
    }
    pub fn printable(&self) -> bool {
        let d = &self.0;
        self.visible()
            && d.surface.ready.get()
            && !d.surface.failed.get()
            && d.applied.get() == d.serial.get()
    }
    /// 让当前 WebView2 按网页的打印样式排版，保留表单和本地样式，不重载、不开浏览器。
    /// 控制器只在所属 STA 上调用。系统面板没有完工回调，返回成功仅代表请求已提交。
    pub fn show_print_dialog(&self) -> Result<()> {
        unsafe {
            self.0
                .web()?
                .cast::<ICoreWebView2_16>()?
                .ShowPrintUI(COREWEBVIEW2_PRINT_DIALOG_KIND_SYSTEM)?;
        }
        Ok(())
    }
    pub fn blur(&self) {
        if self.0.surface.focused.get() {
            return_focus(self.0.surface.parent.get());
        }
    }
    /// 每个导航版本和视口尺寸最多测一次。静态文档只读两个数；脚本页和
    /// 不可信尺寸保留原生响应式排版，不开放网页消息，也不使用整页高度。
    pub fn fit_width(&self, enabled: bool, dpi: f32) {
        let d = &self.0;
        let key = d
            .surface
            .bounds
            .get()
            .filter(|_| enabled && self.printable() && !d.site.borrow().policy.scripts)
            .map(|r| (d.serial.get(), r.right - r.left, r.bottom - r.top, dpi));
        if d.probe.replace(key) == key {
            return;
        }
        let epoch = d.probe_epoch.get().wrapping_add(1);
        d.probe_epoch.set(epoch);
        if key.is_none() {
            return;
        }
        let Ok(web) = d.web() else { return };
        let weak = Rc::downgrade(d);
        let zoom = d.zoom.get();
        let done = ExecuteScriptCompletedHandler::create(Box::new(move |hr, raw| {
            if hr.is_ok()
                && let Some(d) = weak.upgrade()
                && d.probe_epoch.get() == epoch
                && let Ok([client, scroll]) = serde_json::from_str::<[f64; 2]>(&raw)
                && client > 1.
                && scroll >= client
                && scroll <= 1_000_000.
            {
                let width = client * zoom;
                // 视口扩大后可能已不溢出，仍需用同一版本测得的固有宽度恢复到 1×。
                if scroll > client + 1. {
                    d.natural_width.set(Some((d.serial.get(), scroll)));
                }
                let z = d
                    .natural_width
                    .get()
                    .filter(|(rev, _)| *rev == d.serial.get())
                    .map_or(1., |(_, intrinsic)| (width / intrinsic).clamp(0.25, 1.));
                let _ = d.surface.events.try_send(Event::FitWidth(epoch, z));
            }
            Ok(())
        }));
        unsafe {
            let _ = web.ExecuteScript(
                w!("[document.documentElement.clientWidth,document.documentElement.scrollWidth]"),
                &done,
            );
        }
    }
    pub fn accepts_width(&self, epoch: u64) -> bool {
        self.printable()
            && self.0.probe_epoch.get() == epoch
            && self
                .0
                .probe
                .get()
                .is_some_and(|k| k.0 == self.0.serial.get())
    }
    pub fn paper_failed(&self) -> bool {
        self.0.paper_failed.get()
    }
    pub fn sync(&self, zoom: f64, dark: bool, paper: Option<WebPaper>) {
        let d = &self.0;
        let zoomed = d.zoom.replace(zoom) != zoom;
        let changed = d.dark.replace(dark) != dark;
        let recolor = d.paper.replace(paper) != paper;
        if let Some(ctrl) = d.surface.controller.get() {
            d.surface.check(|| unsafe {
                if zoomed {
                    ctrl.0.SetZoomFactor(zoom)?;
                }
                if changed {
                    // 原地触发媒体查询更新，不重新导航，保留滚动位置和表单输入。
                    d.apply_scheme(&ctrl.0);
                }
                if recolor || (changed && paper.is_some()) {
                    d.apply_paper();
                }
                Ok(())
            });
        }
    }
    /// 样式热更新绝不重新导航。HTML 则在旧页获取滚动比例，回调必须仍属当前代。
    pub fn update(&self, site: Site, vars: Vec<(String, String)>, sheet_only: bool) {
        let d = &self.0;
        d.site.replace(site);
        d.vars.replace(vars);
        let serial = d.serial.get() + 1;
        d.serial.set(serial);
        if d.surface.controller.get().is_none() {
            return;
        }
        d.surface.check(|| {
            if sheet_only {
                if d.surface.ready.get() {
                    d.apply(true)?;
                }
                return Ok(());
            }
            if !d.surface.ready.get() {
                return d.navigate();
            }
            let weak = Rc::downgrade(d);
            unsafe {
                d.web()?.ExecuteScript(
                    w!("scrollY / Math.max(1,document.documentElement.scrollHeight-innerHeight)"),
                    &ExecuteScriptCompletedHandler::create(Box::new(move |_, raw| {
                        if let Some(d) = weak.upgrade()
                            && d.serial.get() == serial
                        {
                            d.ratio.set(raw.parse::<f64>().unwrap_or(0.).clamp(0., 1.));
                            d.surface.check(|| d.navigate());
                        }
                        Ok(())
                    })),
                )?;
            }
            Ok(())
        });
    }
    /// 子窗口焦点不经过 GPUI。仅在原文档仍聚焦且不是表单/可编辑区域时投递重命名；
    /// 不读取输入内容，不开放网页消息通道。页面切换或脚本查询失败都放弃本次按键。
    pub fn check_rename_focus(&self) {
        let d = &self.0;
        if !self.printable() || !d.surface.focused.get() {
            return;
        }
        let Ok(web) = d.web() else { return };
        let serial = d.serial.get();
        let weak = Rc::downgrade(d);
        let complete = ExecuteScriptCompletedHandler::create(Box::new(move |hr, raw| {
            if hr.is_ok()
                && raw == "true"
                && let Some(d) = weak.upgrade()
                && d.surface.focused.get()
                && serial == d.serial.get()
            {
                let _ = d.surface.events.try_send(Event::Shortcut(Cmd::RenameFile));
            }
            Ok(())
        }));
        let js = w!(
            "(()=>{let e=document.activeElement;while(e?.shadowRoot?.activeElement)e=e.shadowRoot.activeElement;return !!e&&!e.isContentEditable&&!e.matches('input,textarea,select,iframe,[role=textbox]');})()"
        );
        unsafe {
            let _ = web.ExecuteScript(js, &complete);
        }
    }
    pub fn computed(&self) {
        let d = &self.0;
        if !d.surface.ready.get() {
            return;
        }
        d.surface.check(|| {
            let serial = d.serial.get();
            // 数据经 JSON 编码，不把变量名/选择器直接拼成 JS 表达式。作用域在
            // 当前 DOM 没有实例时返回空值，不能冒用 :root 计算结果。
            let args = serde_json::to_string(&*d.vars.borrow())?;
            let js = format!(
                r#"(()=>{{
                const rows={args};
                return rows.map(([scope,key])=>{{
                    try {{
                        const el=document.querySelector(scope);
                        return el ? getComputedStyle(el).getPropertyValue(key).trim() : "";
                    }} catch {{ return "" }}
                }})
            }})()"#
            );
            let weak = Rc::downgrade(d);
            let completed = ExecuteScriptCompletedHandler::create(Box::new(move |hr, value| {
                if let Some(d) = weak.upgrade()
                    && hr.is_ok()
                    && serial == d.serial.get()
                {
                    let _ = d.surface.events.try_send(Event::Message(value));
                }
                Ok(())
            }));
            unsafe {
                d.web()?.ExecuteScript(&HSTRING::from(js), &completed)?;
            }
            Ok(())
        });
    }
}
impl Document {
    /// WebView2 的默认背景位于透明网页背后，并不会改变网页本身的文字颜色。
    /// 保留浏览器默认画布，支持明暗的作者样式通过 prefers-color-scheme 自行切换。
    /// InPrivate 的 Profile 写入成功也不保证已打开页面收到通知；只覆盖此文档的
    /// 媒体特性，不开启调试端口，不依赖网页脚本，也不影响登录窗口或系统浏览器。
    fn apply_scheme(&self, ctrl: &ICoreWebView2Controller) {
        let value = if self.dark.get() { "dark" } else { "light" };
        let params = serde_json::json!({
            "features": [{"name": "prefers-color-scheme", "value": value}]
        });
        // 偏好只是提示。若运行时不接受该特性，让浏览器继续使用其默认配色，
        // 不能令整个文档进入不可恢复的 Failed，也不该触发重载而清空表单。
        unsafe {
            if let Ok(web) = ctrl.CoreWebView2() {
                let _ = web.CallDevToolsProtocolMethod(
                    w!("Emulation.setEmulatedMedia"),
                    &HSTRING::from(params.to_string()),
                    &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(()))),
                );
            }
        }
    }

    fn web(&self) -> Result<ICoreWebView2> {
        Ok(unsafe {
            self.surface
                .controller
                .get()
                .context("WebView2")?
                .0
                .CoreWebView2()?
        })
    }
    fn controller(self: &Rc<Self>, env: ICoreWebView2Environment) -> Result<()> {
        let weak = Rc::downgrade(self);
        unsafe {
            let env = env.cast::<ICoreWebView2Environment10>()?;
            let mut path = PWSTR::null();
            env.UserDataFolder(&mut path)?;
            ensure!(
                PathBuf::from(take_pwstr(path)).canonicalize()?
                    == self.profile.as_ref().unwrap().path().canonicalize()?
            );
            let private = env.CreateCoreWebView2ControllerOptions()?;
            private.SetIsInPrivateModeEnabled(true)?;
            env.CreateCoreWebView2ControllerWithOptions(
                self.surface.parent.get(),
                &private,
                &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, ctrl| {
                    let ctrl = ctrl.map(Controller);
                    if let Some(d) = weak.upgrade() {
                        d.surface.check(|| {
                            hr?;
                            let ctrl = ctrl.context("WebView2")?;
                            ctrl.0.SetIsVisible(false)?;
                            ctrl.0.SetParentWindow(d.surface.parent.get())?;
                            if let Some(b) = d.surface.bounds.get() {
                                ctrl.0.SetBounds(b)?;
                            }
                            ctrl.0.SetZoomFactor(d.zoom.get())?;
                            // 异步建窗期间用户可能已切换主题，首航前使用最新值。
                            d.apply_scheme(&ctrl.0);
                            ctrl.0
                                .cast::<ICoreWebView2Controller4>()?
                                .SetAllowExternalDrop(false)?;
                            d.install(&ctrl.0)?;
                            let _ = d.surface.controller.set(ctrl);
                            d.navigate()
                        });
                    }
                    Ok(())
                })),
            )?;
        }
        Ok(())
    }
    fn navigate(&self) -> Result<()> {
        self.surface.navigation.set(None);
        self.surface.ready.set(false);
        self.allowed.set(true);
        unsafe {
            self.web()?
                .Navigate(&HSTRING::from(self.site.borrow().entry.as_str()))?;
        }
        Ok(())
    }
    fn install(self: &Rc<Self>, ctrl: &ICoreWebView2Controller) -> Result<()> {
        unsafe {
            let web = ctrl.CoreWebView2()?;
            restrict(&web)?;
            let settings = web.Settings()?;
            settings.SetIsWebMessageEnabled(false)?;
            settings.SetIsScriptEnabled(self.site.borrow().policy.scripts)?;
            settings.SetIsZoomControlEnabled(false)?;
            let web = web.cast::<ICoreWebView2_22>()?;
            let env = web.Environment()?;
            web.AddWebResourceRequestedFilterWithRequestSourceKinds(
                w!("*"),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
            )?;
            let weak = Rc::downgrade(self);
            let handle = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(a) = args else { return Ok(()) };
                let reject = || {
                    a.SetResponse(&env.CreateWebResourceResponse(
                        None,
                        403,
                        w!("Forbidden"),
                        PCWSTR::null(),
                    )?)
                };
                let Some(d) = weak.upgrade() else {
                    return reject();
                };
                // 即使 COM 未能提供请求元数据也须拒绝，不能把失败解释为“交给网络”。
                let mut uri = PWSTR::null();
                let mut method = PWSTR::null();
                let Ok(request) = a.Request() else {
                    return reject();
                };
                if request.Uri(&mut uri).is_err() {
                    return reject();
                }
                let uri = take_pwstr(uri);
                if request.Method(&mut method).is_err() {
                    return reject();
                }
                let method = take_pwstr(method);
                let site = d.site.borrow();
                match site.route(&uri) {
                    Route::Network => Ok(()),
                    Route::Local(r) if method == "GET" => {
                        // 在创建流之前设置缺省拒绝；内存分配失败时不回落到网络。
                        reject()?;
                        let Some(stream) = SHCreateMemStream(Some(&r.bytes)) else {
                            return Ok(());
                        };
                        let headers = HSTRING::from(format!(
                            concat!(
                                "Content-Type: {}\r\nCache-Control: no-store\r\n",
                                "X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n",
                                "Content-Security-Policy: {}"
                            ),
                            r.mime,
                            site.policy.csp()
                        ));
                        let response =
                            env.CreateWebResourceResponse(&stream, 200, w!("OK"), &headers)?;
                        a.SetResponse(&response)
                    }
                    _ => reject(),
                }
            }));
            web.add_WebResourceRequested(&handle, &mut 0)?;
            let weak = Rc::downgrade(self);
            web.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    let Some(a) = args else { return Ok(()) };
                    let mut id = 0;
                    let mut uri = PWSTR::null();
                    if let Some(d) = weak.upgrade()
                        && d.allowed.get()
                        && a.NavigationId(&mut id).is_ok()
                        && a.Uri(&mut uri).is_ok()
                        && take_pwstr(uri) == d.site.borrow().entry.as_str()
                        && d.surface.accept(id)
                    {
                        d.allowed.set(false);
                        return Ok(());
                    }
                    a.SetCancel(true)
                })),
                &mut 0,
            )?;
            let weak = Rc::downgrade(self);
            web.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                    if let (Some(d), Some(a)) = (weak.upgrade(), args) {
                        d.surface.check(|| {
                            let mut id = 0;
                            a.NavigationId(&mut id)?;
                            if Some(id) != d.surface.navigation.get() {
                                return Ok(());
                            }
                            let mut ok = BOOL::default();
                            a.IsSuccess(&mut ok)?;
                            ensure!(ok.as_bool(), "WebView2 navigation");
                            let ctrl = &d.surface.controller.get().context("WebView2")?.0;
                            WebSurface::observe_escape(
                                &ctrl.CoreWebView2()?,
                                d.site.borrow().policy.scripts,
                            );
                            d.surface.ready.set(true);
                            visibility(ctrl, d.surface.bounds.get().is_some(), false)?;
                            d.apply(false)
                        });
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            let weak = Rc::downgrade(self);
            ctrl.add_AcceleratorKeyPressed(
                &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                    if let (Some(d), Some(a)) = (weak.upgrade(), args) {
                        accelerator(&a, &d.surface, None)?;
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            let focus = |on| {
                let weak = Rc::downgrade(self);
                FocusChangedEventHandler::create(Box::new(move |_, _| {
                    if let Some(d) = weak.upgrade() {
                        d.surface.set_focused(on);
                        if on {
                            let _ = d.surface.events.try_send(Event::DocumentFocus);
                        }
                    }
                    Ok(())
                }))
            };
            ctrl.add_GotFocus(&focus(true), &mut 0)?;
            ctrl.add_LostFocus(&focus(false), &mut 0)?;
            let weak = Rc::downgrade(self);
            web.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(move |_, _| {
                    if let Some(d) = weak.upgrade() {
                        d.surface.check(|| anyhow::bail!("WebView2 process"));
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
        }
        Ok(())
    }
    fn apply_paper(self: &Rc<Self>) {
        let Some(nav) = self
            .surface
            .navigation
            .get()
            .filter(|_| self.surface.ready.get())
        else {
            return;
        };
        let serial = self.serial.get();
        let rev = self.paper_revision.get() + 1;
        self.paper_revision.set(rev);
        let args = self.paper.get().map(|p| p.0.map(|c| format!("#{c:06X}")));
        let js = format!(
            "({})({},{rev})",
            include_str!("document/paper.js"),
            serde_json::json!(args)
        );
        let weak = Rc::downgrade(self);
        let done = ExecuteScriptCompletedHandler::create(Box::new(move |hr, raw| {
            if let Some(d) = weak.upgrade()
                && d.surface.navigation.get() == Some(nav)
                && d.serial.get() == serial
                && d.paper_revision.get() == rev
            {
                let failed = d.paper.get().is_some() && (hr.is_err() || raw != "true");
                if d.paper_failed.replace(failed) != failed {
                    let _ = d.surface.events.try_send(Event::Ready);
                }
            }
            Ok(())
        }));
        if self
            .web()
            .and_then(|web| unsafe {
                web.ExecuteScript(&HSTRING::from(js), &done)?;
                Ok(())
            })
            .is_err()
        {
            self.paper_failed.set(true);
            let _ = self.surface.events.try_send(Event::Ready);
        }
    }
    fn apply(self: &Rc<Self>, hot: bool) -> Result<()> {
        let site = self.site.borrow();
        let serial = self.serial.get();
        let css = serde_json::to_string(&site.css.as_ref().map(|u| u.as_str()))?;
        // 保留 link 所在层级、media 与相对 url 基准；新版加载成功才移除旧表，表单/滚动不动。
        let js = format!(
            r#"(()=>{{
            const target={css}, rev={serial}, hot={hot};
            if(!hot)scrollTo(0,Math.max(0,document.documentElement.scrollHeight-innerHeight)*{ratio});
            if(!target)return false;
            const url=new URL(target);
            const links=[...document.querySelectorAll('link[rel~="stylesheet" i]')].filter(l=>{{
                try{{const u=new URL(l.href);return u.origin===url.origin&&decodeURI(u.pathname).toLowerCase()===decodeURI(url.pathname).toLowerCase()}}catch{{return false}}
            }});
            const injected=!links.length || links.some(l=>l.hasAttribute('data-asako-preview'));
            if(!links.length){{
                const l=document.createElementNS('http://www.w3.org/1999/xhtml','link');
                l.rel='stylesheet';l.href=target;l.dataset.asakoPreview='';document.head.append(l);
            }}else if(hot){{
                for(const old of links){{
                    if(old.dataset.asakoPending){{old.remove();continue}}
                    const l=old.cloneNode(false),u=new URL(old.href);
                    u.searchParams.set('__asako',rev);
                    l.removeAttribute('integrity');l.dataset.asakoPending='1';
                    l.onload=()=>{{delete l.dataset.asakoPending;old.remove()}};
                    l.onerror=()=>l.remove();l.href=u.href;old.after(l);
                }}
            }}
            return injected;
        }})()"#,
            ratio = self.ratio.get()
        );
        let weak = Rc::downgrade(self);
        unsafe {
            self.web()?.ExecuteScript(
                &HSTRING::from(js),
                &ExecuteScriptCompletedHandler::create(Box::new(move |hr, raw| {
                    if let Some(d) = weak.upgrade()
                        && serial == d.serial.get()
                    {
                        if hr.is_ok() {
                            d.applied.set(serial);
                            if d.paper.get().is_some() || d.paper_failed.get() {
                                d.apply_paper();
                            }
                        }
                        let _ = d
                            .surface
                            .events
                            .try_send(Event::StyleInjected(raw == "true"));
                        let _ = d.surface.events.try_send(Event::Ready);
                    }
                    Ok(())
                })),
            )?;
        }
        Ok(())
    }
}
