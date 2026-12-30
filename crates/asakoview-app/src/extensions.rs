//! 扩展表面：同一套生命周期服务于主页、标签页、文件渲染器和侧栏。
//! 标签只保存可迁移的数据；WebView、请求和取消令牌归窗口所有，不混入阅读器会话。
use super::*;
use asakoview_plugin::{Location, manifest::Manifest};
use serde_json::{Value, json};
use std::rc::{Rc, Weak};

pub mod bar;
#[cfg(windows)]
mod bridge;
pub(crate) mod slots;
#[cfg(feature = "smoke")]
pub mod smoke;
mod tab_style;
pub(crate) use tab_style::TabLook;
type Cx<'a> = Context<'a, WorkspaceWindow>;

/// 脚本数据和 WebView 使用不同的根目录、相同的 ID 编码。避免大小写、
/// 设备名和尾点在 Windows 路径中折叠，也不把用户收藏写进可卸载的程序目录。
pub fn data_key(id: &str) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(id.len() * 2);
    for b in id.bytes() {
        write!(result, "{b:02x}").unwrap();
    }
    result
}

/// 许可不是脚本沙箱。更换版本、增加本机脚本或扩大可读文件范围都需重新启用。
pub fn grant(m: &Manifest) -> String {
    let formats: Vec<_> = m.views.iter().flat_map(|v| &v.extensions).collect();
    json!([
        m.id,
        m.version,
        m.scripted(),
        !m.views.is_empty(),
        m.grant_capabilities(),
        formats
    ])
    .to_string()
}
/// 已授权的同名同版本包换目录、换市场来源也不可复用授权。旧版只有能力
/// 摘要，首次扫描在完全匹配且非待启用时迁移一次，后续只保存新版凭据。
pub fn bound_grant(plugin: &asakoview_plugin::manifest::Plugin) -> String {
    use std::os::windows::ffi::OsStrExt;
    let directory = plugin
        .directory
        .as_os_str()
        .encode_wide()
        .collect::<Vec<_>>();
    json!([grant(&plugin.manifest), directory, plugin.origin]).to_string()
}
fn key(i: usize, j: usize, cx: &App) -> Option<String> {
    let p = &app(cx).mods.catalog.installed.get(i)?.plugin;
    if !p.enabled {
        return None;
    }
    Some(format!("{}/{}", p.manifest.id, p.manifest.views.get(j)?.id))
}
pub fn preferred<'a>(path: &Path, cx: &'a App) -> Option<&'a str> {
    let a = app(cx);
    if a.safe_mode || a.config.extension_overrides.is_empty() {
        return None;
    }
    a.config
        .extension_overrides
        .get(&path.extension()?.to_str()?.to_ascii_lowercase())
        .map(String::as_str)
}
pub fn choose_default(i: usize, j: usize, cx: &mut App) {
    let Some(key) = key(i, j, cx) else {
        return;
    };
    let a = state(cx);
    let view = &a.mods.catalog.installed[i].plugin.manifest.views[j];
    let prefs = &mut a.config.extension_overrides;
    let reset = view
        .extensions
        .iter()
        .all(|ext| prefs.get(&ext.to_ascii_lowercase()) == Some(&key));
    for ext in &view.extensions {
        let ext = ext.to_ascii_lowercase();
        if reset {
            prefs.remove(&ext);
        } else {
            prefs.insert(ext, key.clone());
        }
    }
    a.save();
    cx.refresh_windows();
}
pub fn renderer(path: &Path, cx: &App) -> Option<String> {
    if let Some(key) = preferred(path, cx)
        && app(cx).mods.catalog.view(key).is_some()
    {
        return Some(key.into());
    }
    let (i, j) = app(cx).mods.catalog.renderer(path.extension()?.to_str()?)?;
    key(i, j, cx)
}
pub fn choose_home(i: usize, j: usize, cx: &mut App) {
    let Some(key) = key(i, j, cx) else { return };
    if app(cx)
        .mods
        .catalog
        .view(&key)
        .is_none_or(|(_, _, v)| v.location != Location::Tab)
    {
        return;
    }
    let a = state(cx);
    a.config.extension_home = (a.config.extension_home.as_ref() != Some(&key)).then_some(key);
    a.save();
    cx.refresh_windows();
}

pub struct Page {
    pub(crate) zoom_state: zoom_policy::State,
    pub key: String,
    pub title: String,
    pub path: Option<PathBuf>,
    /// new_view 的启动参数随标签拆窗迁移；不是任意路径，也不写入最近文件或设置。
    pub launch: Option<Value>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    Home,
    Tab(TabId),
    Side,
}

/// 不能按页面名路由回复。同一模型可同时打开多次，关掉后还可能马上打开同名页面。
pub struct Request {
    pub deadline: Instant,
    pub login: bool,
    serial: usize,
    id: String,
    pub progress: bool,
    pub view: String,
    pub data: Value,
    pub path: Option<String>,
}

#[derive(Default)]
pub struct Surfaces {
    pub side: Option<String>,
    pub bar: bar::Bar,
    // F10 只对当前扩展页有效，不把无边框状态带给下一本书。
    pub immersive: Option<Slot>,
    // 仅记录主视图发起的整窗全屏。与 F10 分开，退出时恢复进入前的模式。
    fullscreen: Option<Fullscreen>,
    // SW_HIDE 下 GPUI 会忽略 toggle_fullscreen。逻辑所有权先归还，原生切换等可见时补做。
    restore_pending: bool,
    mounts: HashMap<Slot, Mount>,
    next: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fullscreen {
    slot: Slot,
    // 多个默认主页共享 Slot::Home；页面重载也会复用槽，必须同时核对标签与挂载序号。
    tab: Option<TabId>,
    serial: usize,
}
impl Fullscreen {
    fn owns(&self, slot: Slot, serial: usize) -> bool {
        self.slot == slot && self.serial == serial
    }
}
struct Mount {
    key: String,
    serial: usize,
    // 只随本次挂载存活：关签、拆窗、停用、重扫都走现有 Mount 销毁路径。
    tab_style: Option<TabLook>,
    // 只有主动接入的视图才有局部开关，随挂载释放，不落盘或改变其它标签的配置。
    bars: Option<bool>,
    #[cfg(windows)]
    host: Option<webhost::WebHost>,
    ready: bool,
    error: Option<String>,
    tasks: Vec<(String, Weak<mods::Stop>)>,
    #[cfg(windows)]
    context: Option<bridge::Stamp>,
    #[cfg(windows)]
    reading: bool,
    file_revision: Option<asakoview_plugin::FileRevision>,
    activation: u64,
    #[cfg(windows)]
    shared: Value,
    #[cfg(windows)]
    revision: u64,
}
impl Drop for Mount {
    fn drop(&mut self) {
        self.cancel_tasks();
    }
}
impl Mount {
    fn new(key: String, serial: usize, activation: u64) -> Self {
        Self {
            key,
            serial,
            activation,
            tab_style: None,
            bars: None,
            ready: false,
            error: None,
            tasks: vec![],
            file_revision: None,
            #[cfg(windows)]
            host: None,
            #[cfg(windows)]
            context: None,
            #[cfg(windows)]
            reading: false,
            #[cfg(windows)]
            shared: Value::Null,
            #[cfg(windows)]
            revision: 0,
        }
    }
    fn cancel_tasks(&mut self) {
        for task in self.tasks.drain(..).filter_map(|(_, weak)| weak.upgrade()) {
            task.stop();
        }
    }
}
impl Surfaces {
    pub(crate) fn exit_command(&self, cmd: Cmd, old: Modal) -> bool {
        self.fullscreen.is_some()
            && (cmd == Cmd::Borderless || cmd == Cmd::Cancel && old == Modal::None)
    }

    /// 每次进入只产生一次恢复；JS 退出、原生事件和切签可能在同一帧到达。
    fn take_restore(&mut self, visible: bool) -> bool {
        visible && std::mem::take(&mut self.restore_pending)
    }

    pub fn detach(&mut self, id: TabId) {
        self.mounts.remove(&Slot::Tab(id));
    }
    pub fn live(&self, req: &Request) -> bool {
        self.mounts
            .values()
            .any(|m| m.serial == req.serial && m.ready)
    }
    pub fn track(&mut self, req: &Request, cancel: &Rc<mods::Stop>) {
        if let Some(m) = self.mounts.values_mut().find(|m| m.serial == req.serial) {
            m.tasks.retain(|(_, t)| t.strong_count() > 0);
            m.tasks.push((req.id.clone(), Rc::downgrade(cancel)));
        }
    }
    pub fn reply(&self, req: &Request, result: Result<Value, String>) {
        #[cfg(windows)]
        if let Some(m) = self
            .mounts
            .values()
            .find(|m| m.serial == req.serial && m.ready)
        {
            m.respond(&req.id, result);
        }
    }
    pub fn report(&self, req: &Request, received: u64, total: Option<u64>) {
        #[cfg(windows)]
        if let Some(host) = self
            .mounts
            .values()
            .find(|m| m.serial == req.serial && m.ready)
            .and_then(|m| m.host.as_ref())
        {
            let msg = json!({"type":"progress","id":req.id,"received":received,"total":total});
            let _ = host.post(&msg.to_string());
        }
    }
}

impl WorkspaceWindow {
    // 回包可以发给仍存活的后台页面，但旧页面已不可见时，不再让慢响应抢开新标签。
    pub(crate) fn request_visible(&self, req: &Request, cx: &App) -> bool {
        #[cfg(windows)]
        return self
            .extensions
            .mounts
            .iter()
            .any(|(slot, m)| m.serial == req.serial && self.active_surface(*slot, cx));
        #[cfg(not(windows))]
        false
    }
    /// 只在真正的空白书桌显示默认扩展。启动恢复文件、打开文件夹、试读均优先。
    pub fn main_surface<'a>(&self, cx: &'a App) -> Option<(Slot, &'a str)> {
        if !self.nav.home || self.settings_only || self.opening.visible() {
            return None;
        }
        if let Some(id) = self.nav.active
            && let TabContent::Extension(page) = &tab(cx, id).content
        {
            return Some((Slot::Tab(id), &page.key));
        }
        // 分栏的空白页属于本栏，不能让全窗默认扩展覆盖其余文档。
        if self.split.is_some() {
            return None;
        }
        let key = app(cx).config.extension_home.as_deref()?;
        if self.folder_home(cx).is_some()
            || self.loading > 0
            || app(cx).safe_mode
            || app(cx).mods.catalog.view(key).is_none()
        {
            return None;
        }
        Some((Slot::Home, key))
    }

    pub fn add_view(
        &mut self,
        key: String,
        path: Option<PathBuf>,
        activate: bool,
        destination: Option<tree::Destination>,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Option<TabId> {
        let (_, _, view) = app(cx).mods.catalog.view(&key)?;
        let title = path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| view.title.clone());
        let owner = cx.entity_id();
        let a = state(cx);
        a.next_id += 1;
        let id = a.next_id;
        a.sessions.insert(
            id,
            TabEntry {
                owner,
                tree: None,
                content: TabContent::Extension(Page {
                    zoom_state: Default::default(),
                    key,
                    title,
                    path,
                    launch: None,
                }),
            },
        );
        self.attach(id, activate, destination, w, cx);
        Some(id)
    }
    pub(crate) fn reload_current_view(&mut self, w: &Window, cx: &mut Cx) {
        if let Some((slot, _)) = self.main_surface(cx) {
            self.leave_view_fullscreen(w);
            self.extensions.mounts.remove(&slot);
            cx.notify();
        }
    }
    pub fn open_view(&mut self, i: usize, j: usize, w: &mut Window, cx: &mut Cx) {
        let Some(key) = key(i, j, cx) else {
            return;
        };
        if self.settings_only {
            // 独立设置窗口没有阅读标签。把操作交给同工作区的阅读窗口，避免“打开”到不可见的后台。
            self.modal = Modal::Settings;
            let activation = app(cx).mods.view_activation(&key);
            let scope = app(cx).routing.scope(self.entity_id).map(str::to_owned);
            cx.defer(move |cx| {
                let target = cx
                    .windows()
                    .into_iter()
                    .filter_map(|h| h.downcast::<WorkspaceWindow>())
                    .filter(|h| {
                        h.read(cx)
                            .is_ok_and(|v| !v.parked && !v.has_image_editor(cx))
                    })
                    .max_by_key(|h| {
                        h.read(cx)
                            .is_ok_and(|v| app(cx).routing.scope(v.entity_id) == scope.as_deref())
                    });
                if let Some(h) = target {
                    let _ = h.update(cx, |v, w, cx| {
                        if app(cx).mods.view_activation(&key) == activation
                            && let Some((i, j, _)) = app(cx).mods.catalog.view(&key)
                        {
                            v.act(Cmd::OpenView(i, j), w, cx);
                            w.activate_window();
                        }
                    });
                } else {
                    let task = open_window(None, None, false, cx);
                    cx.spawn(async move |cx| {
                        if let Ok(h) = task.await {
                            let _ = h.update(cx, |v, w, cx| {
                                if app(cx).mods.view_activation(&key) == activation
                                    && let Some((i, j, _)) = app(cx).mods.catalog.view(&key)
                                {
                                    v.act(Cmd::OpenView(i, j), w, cx);
                                }
                            });
                        }
                    })
                    .detach();
                }
            });
            return;
        }
        let view = &app(cx).mods.catalog.installed[i].plugin.manifest.views[j];
        if view.location == Location::Sidebar {
            // F10/纯净阅读只把侧栏藏了起来。此时点“图层”应直接唤回，
            // 不能误判为再次点击已显示的侧栏而把它关闭。
            let hidden = self.frame.bare || self.clean || self.immersive_view(cx);
            self.leave_view_fullscreen(w);
            self.extensions.side =
                (hidden || self.extensions.side.as_ref() != Some(&key)).then_some(key);
            self.frame.bare = false;
            self.clean = false;
            self.extensions.immersive = None;
        } else if let Some(&existing) = self.nav.tabs.iter().find(|&&id| {
            matches!(&tab(cx,id).content, TabContent::Extension(p)
                if p.key == key && p.path.is_none() && p.launch.is_none())
        }) {
            self.activate(existing, w, cx);
        } else {
            self.add_view(key, None, true, None, w, cx);
        }
        cx.notify();
    }

    pub fn reconcile_views(&mut self, rescan: bool, w: &mut Window, cx: &mut Cx) {
        let catalog = &app(cx).mods.catalog;
        if rescan {
            self.leave_view_fullscreen(w);
            self.extensions.mounts.clear();
        }
        self.extensions
            .mounts
            .retain(|_, m| app(cx).mods.view_activation(&m.key) == Some(m.activation));
        if self.extensions.side.as_deref().is_some_and(|key| {
            catalog
                .view(key)
                .is_none_or(|(_, _, v)| v.location != Location::Sidebar)
        }) {
            self.extensions.side = None;
        }
        // 不用 remove_confirmed：删插件不应导致最后一个窗口消失，也不触碰其它未保存标签。
        let stale: Vec<_> = self
            .nav
            .tabs
            .iter()
            .copied()
            .filter(|&id| {
                match &tab(cx, id).content {
                    TabContent::Extension(p) => catalog.view(&p.key).is_none_or(|(_, _, v)| {
                        v.location != Location::Tab
                            || p.path.as_deref().is_some_and(|path| {
                                !path
                                    .extension()
                                    .and_then(|e| e.to_str())
                                    .is_some_and(|ext| {
                                        v.extensions.iter().any(|x| x.eq_ignore_ascii_case(ext))
                                    })
                            })
                    }),
                    // 远程页的授权随发起脚本撤销，不能让卸载前的凭据继续下载下一页。
                    TabContent::Picture(p) => !p.gallery_current(&app(cx).mods),
                    _ => false,
                }
            })
            .collect();
        for id in stale {
            if tab(cx, id).picture().is_some() {
                if self.nav.active == Some(id) {
                    self.cancel_interaction(cx);
                    self.tracks.reset();
                    self.hud_state = Default::default();
                    self.frame.bare = false;
                    self.nav.home = true;
                    self.modal = Modal::None;
                }
                picture::release_online(id, cx);
                self.notify(tr("图集会话已失效，请重新登录后打开。"), cx);
            }
            tab_mut(cx, id).content = TabContent::Home;
            if self.nav.active == Some(id) {
                w.set_window_title(&tab(cx, id).window_title());
            }
        }
        self.refresh_tree_formats(cx);
        cx.notify();
    }

    pub fn immersive_view(&self, cx: &App) -> bool {
        self.extensions
            .immersive
            .or(self.extensions.fullscreen.map(|owner| owner.slot))
            .is_some_and(|slot| self.main_surface(cx).is_some_and(|(s, _)| slot == s))
    }

    /// 返回挂载序号和本地开关。右键菜单会冻结目标，失效后不能把旧操作落到全局偏好。
    pub(crate) fn view_bars(&self, cx: &App) -> Option<(usize, bool)> {
        if !self.nav.home || self.extensions.mounts.is_empty() {
            return None;
        }
        let (slot, key) = self.main_surface(cx)?;
        let m = self.extensions.mounts.get(&slot)?;
        let bars = m.bars?;
        (m.ready && m.key == key && app(cx).mods.view_activation(key) == Some(m.activation))
            .then_some((m.serial, bars))
    }

    pub(crate) fn bars_collapsed(&self, cx: &App) -> bool {
        self.view_bars(cx)
            .map_or_else(|| self.preferences(cx).bars_collapsed, |(_, value)| value)
    }

    pub(crate) fn toggle_view_bars(&mut self, cx: &App) -> bool {
        if self.view_bars(cx).is_none() {
            return false;
        }
        let Some((slot, _)) = self.main_surface(cx) else {
            return false;
        };
        let Some(m) = self.extensions.mounts.get_mut(&slot) else {
            return false;
        };
        let Some(value) = &mut m.bars else {
            return false;
        };
        *value = !*value;
        #[cfg(windows)]
        if let Some(host) = &m.host {
            host.resume_input();
        }
        true
    }

    pub(crate) fn restore_view_window(&mut self, w: &Window) {
        if !self.extensions.restore_pending {
            return;
        }
        #[cfg(windows)]
        let visible = !tray::hidden(w);
        #[cfg(not(windows))]
        let visible = w.is_visible();
        if self.extensions.take_restore(visible) {
            // Windows 的切换为异步操作，按进入/退出配对，不依赖旧的窗口尺寸。
            w.toggle_fullscreen();
        }
    }

    pub(crate) fn leave_view_fullscreen(&mut self, w: &Window) {
        if let Some(owner) = self.extensions.fullscreen.take() {
            self.extensions.restore_pending = true;
            self.restore_view_window(w);
            #[cfg(windows)]
            if let Some(host) = self
                .extensions
                .mounts
                .get(&owner.slot)
                .filter(|m| m.serial == owner.serial)
                .and_then(|m| m.host.as_ref())
            {
                host.view_keys(self.extensions.immersive == Some(owner.slot));
                let _ = host.post(r#"{"type":"exit_fullscreen"}"#);
            }
        }
    }

    /// 在测量标题栏、侧栏之前复核持有者；临时遮罩、最小化、Alt+Tab 不改变归属。
    pub(crate) fn reconcile_view_modes(&mut self, w: &Window, cx: &App) {
        self.restore_view_window(w);
        if self.extensions.immersive.is_none() && self.extensions.fullscreen.is_none() {
            return;
        }
        let main = self.main_surface(cx);
        if let Some(owner) = self.extensions.fullscreen
            && (owner.tab != self.nav.active
                || self.split.is_some()
                || !main.is_some_and(|(slot, key)| {
                    self.extensions.mounts.get(&slot).is_some_and(|m| {
                        owner.owns(slot, m.serial)
                            && m.ready
                            && key == m.key
                            && app(cx).mods.view_activation(key) == Some(m.activation)
                    })
                }))
        {
            self.leave_view_fullscreen(w);
        }
        if self.extensions.immersive != main.map(|(slot, _)| slot) {
            self.extensions.immersive = None;
        }
    }

    /// GPUI 的顶栏永远由宿主管理，插件无法盖住关闭、文件菜单和恢复入口。
    /// 最小化与弹窗仅隐藏已创建的子窗口；关签、停用、重扫、撤换首页则真正销毁。
    #[cfg(windows)]
    pub(crate) fn hide_extensions(&self, w: &Window) {
        for m in self.extensions.mounts.values() {
            if let Some(host) = &m.host {
                host.place(w, None);
            }
        }
    }
    pub(crate) fn surfaces_visible(&self, cx: &App) -> bool {
        self.modal == Modal::None
            && self.closing.is_none()
            && !self.parked
            && !app(cx).blocked()
            && self.pdf_drag == 0
            && !matches!(&self.drag,Some(Drag::Tab(d)) if d.started)
    }
    /// 归属标签通常在图集背后；给仍挂载且已完成握手的同代视图投递，
    /// 不依赖 reader 文档广播。拆窗转移不是关闭，真实关签才发送最后页。
    pub(crate) fn gallery_event(
        &self,
        id: TabId,
        kind: asakoview_plugin::GalleryEventKind,
        cx: &mut App,
    ) {
        #[cfg(windows)]
        {
            let a = app(cx);
            let Some(p) = a.sessions.get(&id).and_then(TabEntry::picture) else {
                return;
            };
            let Some(identity) = p.gallery_identity() else {
                return;
            };
            let page = p.index + 1;
            self.deliver_gallery(identity, kind, page, cx);
            if let Some(origin) = p
                .gallery_origin()
                .filter(|o| o.entity_id() != self.entity_id)
            {
                let identity = identity.clone();
                // 拆窗回调可能仍在更新源窗口，延到本次 UI 事务之后再读；再核一次激活代。
                cx.defer(move |cx| {
                    if let Some(source) = origin.upgrade() {
                        source.read(cx).deliver_gallery(&identity, kind, page, cx);
                    }
                });
            }
        }
        #[cfg(not(windows))]
        let _ = (id, kind, cx);
    }
    #[cfg(windows)]
    fn deliver_gallery(
        &self,
        identity: &asakoview_plugin::GalleryIdentity,
        kind: asakoview_plugin::GalleryEventKind,
        page: usize,
        cx: &App,
    ) {
        let a = app(cx);
        for m in self
            .extensions
            .mounts
            .values()
            .filter(|m| m.ready && m.context.is_some())
        {
            if a.mods.view_activation(&m.key) == Some(m.activation)
                && let Some((i, _, _)) = a.mods.catalog.view(&m.key)
                && let Some(event) = a.mods.catalog.installed[i]
                    .script()
                    .and_then(|s| s.gallery_event(identity, kind, page))
                && let Some(host) = &m.host
                && let Ok(data) = serde_json::to_string(&event)
            {
                let _ = host.post(&data);
            }
        }
    }
    #[cfg(windows)]
    pub(crate) fn blur_extensions(&self) {
        for m in self.extensions.mounts.values() {
            if let Some(host) = &m.host {
                host.blur();
            }
        }
    }
    pub fn render_extensions(&mut self, w: &mut Window, cx: &mut Cx) -> (Option<Div>, Option<Div>) {
        let main = self.main_surface(cx).map(|(s, k)| (s, k.to_owned()));
        if main.is_none() && self.extensions.side.is_none() && self.extensions.mounts.is_empty() {
            return (None, None);
        }
        let panel = self.chrome.ext_l.or(self.chrome.ext_r);
        let side = self.extensions.side.clone().filter(|_| panel.is_some());
        // 细轨临展只遮住左侧相交的原生子窗。右侧面板继续显示，原布局和页面均不重建。
        let visible = self.surfaces_visible(cx);
        // 扩展集成测试的父窗刻意隐藏，仍需挂载沙箱中的真实 WebView 并收发消息。
        // 普通窗口最小化或收进托盘时仍暂停显示，不启动隐藏页面。
        #[cfg(windows)]
        let visible = visible && (app(cx).testing_extensions() || !tray::hidden(w));
        let main_rect = self
            .split
            .as_ref()
            .map_or_else(|| self.chrome.pane_host.bounds(), |s| s.content(s.active));
        let clear = |b: Bounds<Pixels>| {
            self.chrome.tab_overlay_rect.is_none_or(|r| {
                let mask = r.bounds();
                b.right() <= mask.left()
                    || b.left() >= mask.right()
                    || b.bottom() <= mask.top()
                    || b.top() >= mask.bottom()
            })
        };
        // 原生 HWND 只能整块隐藏，严格按本帧浮出部分和实际子窗求交。
        // WebHost::place 自身按矩形去重，贴边、不相交和固定展开都不闪切。
        let main_visible = visible && clear(main_rect);
        let side_visible = visible
            && panel.is_some_and(|r| {
                let mut b = r.bounds();
                let h = px(38.).min(b.size.height);
                b.origin.y += h;
                b.size.height -= h;
                clear(b)
            });
        self.extensions.mounts.retain(|slot, m| {
            let keep = app(cx).mods.view_activation(&m.key) == Some(m.activation)
                && match slot {
                    Slot::Tab(id) => self.nav.tabs.contains(id),
                    Slot::Home => app(cx).config.extension_home.as_ref() == Some(&m.key),
                    Slot::Side => self.extensions.side.as_ref() == Some(&m.key),
                };
            #[cfg(windows)]
            if let Some(host) = &m.host
                && (!keep
                    || !(main_visible && main.as_ref().is_some_and(|(s, _)| s == slot)
                        || (side_visible && *slot == Slot::Side && side.is_some())))
            {
                host.place(w, None);
            }
            keep
        });
        #[cfg(windows)]
        self.sync_mounted_themes(cx);
        // 原生子窗口和加载/出错时的 GPUI 占位共用同一份矩形。
        let page = main.map(|(slot, key)| self.surface(slot, key, main_rect, main_visible, w, cx));
        let drawer = side.and_then(|key| {
            let t = theme(cx);
            let title = app(cx).mods.catalog.view(&key)?.2.title.clone();
            let rect = panel?;
            let mut b = rect.bounds();
            let caption = px(38.).min(b.size.height);
            b.origin.y += caption;
            b.size.height -= caption;
            let view = self.surface(Slot::Side, key, b, side_visible, w, cx);
            Some(
                rect.host()
                    .occlude()
                    .bg(t.surface)
                    .shadow_md()
                    .child(
                        row()
                            .h(px(38.))
                            .flex_none()
                            .px_2()
                            .gap_2()
                            .child(icon("puzzle", 16.).text_color(t.accent))
                            .child(div().min_w_0().flex_1().truncate().child(title))
                            .child(
                                row()
                                    .id("extension-close")
                                    .size(px(26.))
                                    .justify_center()
                                    .cursor_pointer()
                                    .rounded_md()
                                    .hover(move |r| r.bg(t.line))
                                    .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                                    .child(icon("close", 14.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.extensions.side = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(view),
            )
        });
        (page, drawer)
    }

    fn surface(
        &mut self,
        slot: Slot,
        key: String,
        bounds: Bounds<Pixels>,
        visible: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Div {
        if !self.extensions.mounts.contains_key(&slot) && visible {
            self.extensions.next += 1;
            let serial = self.extensions.next;
            let Some(activation) = app(cx).mods.view_activation(&key) else {
                return div();
            };
            let mut mount = Mount::new(key, serial, activation);
            #[cfg(windows)]
            if let Err(e) = mount.start(slot, w, cx) {
                mount.error = Some(e.to_string());
            }
            #[cfg(not(windows))]
            {
                mount.error = Some("WebView2".into());
            }
            self.extensions.mounts.insert(slot, mount);
        }
        #[cfg(windows)]
        if visible {
            self.update_context(slot, cx);
            if let Some(host) = self
                .extensions
                .mounts
                .get(&slot)
                .and_then(|m| m.host.as_ref())
            {
                if let Slot::Tab(id) = slot
                    && tab(cx, id).file_plugin()
                {
                    // 文件扩展未提供可信的内容宽度时只使用视口重排，不读取其 DOM。
                    host.file_zoom(tab(cx, id).zoom_factor());
                }
                host.place(w, Some(bounds));
            }
        }
        let t = theme(cx);
        let mut body = col()
            .flex_1()
            .min_h_0()
            .w_full()
            .items_center()
            .justify_center()
            .gap_3()
            .bg(t.canvas)
            .text_color(t.muted);
        if let Some(m) = self.extensions.mounts.get(&slot) {
            if let Some(err) = &m.error {
                body = body
                    .child(icon("puzzle", 28.).text_color(t.accent))
                    .child(tr("无法加载扩展视图"))
                    .child(div().max_w_full().px_4().line_clamp(3).child(err.clone()))
                    .child(
                        row()
                            .gap_2()
                            .child(
                                row()
                                    .id(("retry-view", m.serial))
                                    .hover(move |s| s.bg(t.elevated))
                                    .active(move |s| s.bg(t.line))
                                    .cursor_pointer()
                                    .rounded_md()
                                    .px_3()
                                    .py_1()
                                    .bg(t.soft)
                                    .text_color(t.accent)
                                    .child(tr("重试"))
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.extensions.mounts.remove(&slot);
                                        cx.notify();
                                    })),
                            )
                            .child(self.button("settings", tr("插件与 Mod"), Cmd::Mods, false, cx)),
                    );
            } else if !m.ready {
                body = body.child(tr("正在加载视图…"));
            }
        }
        body
    }
}

#[test]
fn fullscreen_is_owned_and_hidden_restore_is_consumed_once() {
    let owner = Fullscreen {
        slot: Slot::Home,
        tab: Some(1),
        serial: 7,
    };
    let mut surfaces = Surfaces {
        fullscreen: Some(owner),
        ..Default::default()
    };
    assert!(owner.owns(Slot::Home, 7));
    assert!(!owner.owns(Slot::Tab(1), 7));
    assert!(!owner.owns(Slot::Home, 8));
    assert!(surfaces.exit_command(Cmd::Borderless, Modal::Palette));
    assert!(!surfaces.exit_command(Cmd::Cancel, Modal::Palette));
    assert!(surfaces.exit_command(Cmd::Cancel, Modal::None));
    surfaces.fullscreen = None;
    surfaces.restore_pending = true;
    assert!(!surfaces.exit_command(Cmd::Borderless, Modal::None));
    assert!(!surfaces.take_restore(false));
    assert!(surfaces.take_restore(true));
    assert!(!surfaces.take_restore(true));
}

#[test]
fn detach_cancels_only_the_original_mount() {
    let mut surfaces = Surfaces::default();
    let original = Rc::new(mods::Stop::default());
    let other = Rc::new(mods::Stop::default());
    for (id, stop) in [(1, &original), (2, &other)] {
        let mut mount = Mount::new("test".into(), id, 1);
        mount.ready = true;
        mount.tasks.push(("login".into(), Rc::downgrade(stop)));
        surfaces.mounts.insert(Slot::Tab(id), mount);
    }
    surfaces.detach(1);
    assert!(original.stopped());
    assert!(!other.stopped());
    drop(surfaces);
    assert!(other.stopped());
}
