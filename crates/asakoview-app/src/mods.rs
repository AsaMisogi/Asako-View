//! 目录扫描、Rhai 编译/执行在后台。发布目录快照时一次替换主题与命令，
//! 跨窗口统一刷新；旧命令回到 UI 时，原插件须未被卸下、标签与选区须仍相同。
use super::*;
use asakoview_core::annotation::Color;
use asakoview_plugin::{Anchor, Hook};
use std::rc::Rc;
/// 页面和 Rhai 的私有目录必须完全相同，不能从 WebMessage 接受根路径。
pub(crate) fn private_root(a: &AppState, id: &str) -> Option<String> {
    Some(
        a.data_dir
            .as_ref()?
            .join("plugin-data")
            .join(extensions::data_key(id))
            .display()
            .to_string(),
    )
}
/// 每个请求只有一把取消开关。Rhai 和后台 I/O 只看到原子位；STA 还会立即
/// 关闭登录提交门并唤醒窗口，避免关签后恰好完成的那批 Cookie 重新登录。
#[derive(Default)]
pub struct Stop {
    pub flag: Arc<AtomicBool>,
    pub on_stop: std::cell::RefCell<Option<Box<dyn Fn()>>>,
}
impl Stop {
    pub fn stopped(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
    pub fn stop(&self) {
        self.flag.store(true, Ordering::Release);
        if let Some(f) = self.on_stop.take() {
            f();
        }
    }
}

use asakoview_plugin::{Action, Catalog, Snapshot};
use std::sync::atomic::{AtomicBool, Ordering};
pub enum Trigger {
    Command(Snapshot),
    File(PathBuf, Option<usize>),
    Hook(Hook),
    View(extensions::Request),
}
pub struct Running {
    pub plugin: String,
    pub cancel: Rc<Stop>,
}
pub struct Mods {
    pub running: HashMap<usize, Running>,
    serial: usize,
    next_activation: u64,
    pub activations: HashMap<String, u64>,
    pub anchors: HashMap<Anchor, Vec<(usize, usize)>>,
    pub cleaning: HashSet<String>,
    pub logins: HashMap<(String, String), usize>,
    pending: Vec<(TabId, Hook)>,
    pub catalog: Catalog,
    pub launchers: Vec<extensions::bar::Launcher>,
    pub tab_styles: HashMap<String, (u64, extensions::TabLook)>,
    pub themes: Vec<ThemeFamily>,
    // 命令可跨帧存活，保留只增不改的 ID 表，绝不以本轮扫描的位置代表主题。
    pub theme_ids: Vec<String>,
    pub generation: usize,
    pub loading: bool,
    /// 仅陌生格式在第一次扫描期间等候注册表发布，不拖延 PDF、图片等原生路径。
    pub discovery: Option<async_channel::Receiver<()>>,
}
impl Mods {
    pub fn view_activation(&self, key: &str) -> Option<u64> {
        let (i, _, _) = self.catalog.view(key)?;
        self.activations
            .get(&self.catalog.installed[i].plugin.manifest.id)
            .copied()
    }
    pub fn reserve_login(
        &mut self,
        key: (String, String),
        serial: usize,
        active: bool,
    ) -> Result<(), &'static str> {
        use std::collections::hash_map::Entry;
        let Entry::Vacant(slot) = self.logins.entry(key) else {
            return Err("busy");
        };
        if !active {
            return Err("inactive");
        }
        slot.insert(serial);
        Ok(())
    }
    pub fn finish_login(&mut self, serial: usize) {
        self.running.remove(&serial);
        self.logins.retain(|_, run| *run != serial);
    }
    pub fn cancel_logins(&self) {
        for serial in self.logins.values() {
            if let Some(run) = self.running.get(serial) {
                run.cancel.stop();
            }
        }
    }
    /// 下标只在当前目录快照内部使用。未受影响的插件保留原激活号，停用再开、
    /// 升级和重新扫描均分配新号，即使 ID 和版本完全一样也不能接收旧回调。
    pub(crate) fn index(&mut self) {
        let mut old = std::mem::take(&mut self.activations);
        self.anchors.clear();
        self.tab_styles.clear();
        for (i, item) in self
            .catalog
            .installed
            .iter()
            .enumerate()
            .filter(|(_, x)| x.plugin.enabled)
        {
            let m = &item.plugin.manifest;
            self.activations.insert(
                m.id.clone(),
                old.remove(&m.id).unwrap_or_else(|| {
                    self.next_activation += 1;
                    self.next_activation
                }),
            );
            extensions::TabLook::index(m, self.activations[&m.id], &mut self.tab_styles);
            for (j, c) in m.contributions.iter().enumerate() {
                self.anchors.entry(c.anchor).or_default().push((i, j));
            }
        }
        for items in self.anchors.values_mut() {
            items.sort_by_key(|&(i, j)| {
                let c = &self.catalog.installed[i].plugin.manifest.contributions[j];
                (&c.group, c.order)
            });
        }
    }
}
impl Default for Mods {
    fn default() -> Self {
        Self {
            running: Default::default(),
            serial: 0,
            next_activation: 0,
            activations: Default::default(),
            anchors: Default::default(),
            logins: Default::default(),
            cleaning: Default::default(),
            pending: vec![],
            catalog: Catalog::default(),
            launchers: Vec::new(),
            tab_styles: HashMap::new(),
            themes: themes().into(),
            theme_ids: themes().map(|t| t.id).into(),
            generation: 0,
            loading: false,
            discovery: None,
        }
    }
}
/// 脚本状态只影响正在显示的插件面板。等当前窗口更新退出再读，避免重入；
/// 正文由 text_editor::replace 按 SharedFile 单独通知，主题和配置仍全局刷新。
fn notify_consoles(cx: &mut App) {
    cx.defer(|cx| {
        for h in cx.windows() {
            let view = if let Some(host) = h.downcast::<SettingsHost>() {
                host.read(cx).ok().map(|v| v.panel.clone())
            } else {
                h.downcast::<WorkspaceWindow>()
                    .and_then(|h| h.entity(cx).ok())
            };
            if let Some(view) = view {
                let window = view.read(cx);
                if window.modal == Modal::Settings && window.settings_page == SettingsPage::Mods {
                    cx.notify(view.entity_id());
                }
            }
        }
    });
}
fn roots(user: Option<PathBuf>) -> Vec<PathBuf> {
    let mut dirs = vec![];
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin) = exe.parent()
    {
        dirs.push(bin.join("plugins"));
        if let Some(root) = development_root(bin) {
            dirs.push(root.join("plugins"));
        }
    }
    if let Some(path) = user {
        dirs.push(path.join("plugins"));
    }
    dirs
}

/// 仅从本项目的 Cargo 构建目录直接运行时加载仓库示例。便携包即便解压到
/// target/packages 下，也不能误把源码目录当成已安装插件，更不能执行其中的旧版脚本。
fn development_root(bin: &Path) -> Option<&Path> {
    if !bin.ends_with("debug") && !bin.ends_with("release") {
        return None;
    }
    let target = bin.ancestors().find(|p| p.ends_with("target"))?;
    if bin.strip_prefix(target).ok()?.starts_with("packages") {
        return None;
    }
    let root = target.parent()?;
    root.join("crates/asakoview-app/Cargo.toml")
        .is_file()
        .then_some(root)
}
/// 同步所有依赖启用状态的入口，返回是否修复了主题设置（含独立工作区）。
fn sync(a: &mut AppState) -> bool {
    let mods = &mut a.mods;
    mods.generation += 1;
    mods.index();
    mods.launchers = extensions::bar::launchers(&mods.catalog);
    a.config.extension_overrides.retain(|ext, key| {
        mods.catalog
            .view(key)
            .is_some_and(|(_, _, v)| v.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)))
    });
    if a.config.extension_home.as_deref().is_some_and(|key| {
        mods.catalog
            .view(key)
            .is_none_or(|(_, _, v)| v.location != asakoview_plugin::Location::Tab)
    }) {
        a.config.extension_home = None;
    }
    a.refresh_themes()
}
pub fn reload(cx: &mut App) {
    let a = state(cx);
    if a.safe_mode || a.mods.loading || !a.mods.cleaning.is_empty() {
        return;
    }
    a.mods.cancel_logins();
    a.mods.loading = true;
    let (done, wait) = async_channel::bounded(1);
    a.mods.discovery = Some(wait);
    let user = a.data_dir.clone();
    let disabled = a.config.disabled_plugins.clone();
    let isolated = a.isolated() && a.testing_extensions();
    let task = cx.background_spawn(async move {
        let dirs = if isolated {
            user.map(|p| p.join("plugins")).into_iter().collect()
        } else {
            roots(user)
        };
        Catalog::discover(&dirs, &disabled)
    });
    cx.spawn(async move |cx| {
        let mut catalog = task.await;
        cx.update(|cx| {
            let a = state(cx);
            let mut migrated = false;
            for p in &mut catalog.installed {
                let plugin = &mut p.plugin;
                if !plugin.pending
                    && plugin.manifest.api == 2
                    && plugin.manifest.contributions.is_empty()
                    && plugin.manifest.gallery_provider.is_none()
                {
                    let legacy = extensions::grant(&plugin.manifest);
                    if let Some(old) = a.config.extension_grants.iter_mut().find(|s| **s == legacy)
                    {
                        *old = extensions::bound_grant(plugin);
                        migrated = true;
                    }
                }
                plugin.enabled = !plugin.pending
                    && !a.config.disabled_plugins.contains(&plugin.manifest.id)
                    && (plugin.manifest.api == 1
                        || a.config
                            .extension_grants
                            .contains(&extensions::bound_grant(plugin)));
            }
            for r in a.mods.running.values() {
                r.cancel.stop();
            }
            a.mods.activations.clear();
            a.mods.catalog = catalog;
            a.mods.loading = false;
            a.mods.discovery = None;
            drop(done);
            let old_overrides = a.config.extension_overrides.len();
            let old_grants = a.config.extension_grants.len();
            // 移除包或更换权限后，旧授权不应在下一次安装同名插件时自动恢复。
            let mut grants = HashSet::new();
            for p in &a.mods.catalog.installed {
                if p.plugin.manifest.api == 2 && p.plugin.enabled {
                    grants.insert(extensions::bound_grant(&p.plugin));
                }
            }
            a.config.extension_grants.retain(|g| grants.contains(g));
            let old_home = a.config.extension_home.clone();
            if sync(a)
                || migrated
                || old_home != a.config.extension_home
                || old_overrides != a.config.extension_overrides.len()
                || old_grants != a.config.extension_grants.len()
            {
                a.save();
            }
            let pending = std::mem::take(&mut a.mods.pending);
            for h in cx
                .windows()
                .into_iter()
                .filter_map(|h| h.downcast::<WorkspaceWindow>())
            {
                let _ = h.update(cx, |v, w, cx| {
                    v.reconcile_views(true, w, cx);
                    for &(id, hook) in &pending {
                        if v.nav.tabs.contains(&id) {
                            v.hook(id, hook, w, cx);
                        }
                    }
                });
            }
            cx.refresh_windows();
        });
    })
    .detach();
}
/// 管理页和主窗可能不是同一个窗口。退出当前更新后再清理受影响的视图，
/// 不像“重新扫描”那样重建无关插件的页面，避免丢失未保存的输入。
fn reconcile(cx: &mut App) {
    cx.defer(|cx| {
        for h in cx
            .windows()
            .into_iter()
            .filter_map(|h| h.downcast::<WorkspaceWindow>())
        {
            let _ = h.update(cx, |v, w, cx| v.reconcile_views(false, w, cx));
        }
        cx.refresh_windows();
    });
}

/// 已把插件移出扫描目录才调用。卸载待启用包不能借道 toggle：
/// 否则旧版脚本可能在删除前被短暂启用。清理授权和格式接管后再刷新窗口。
pub fn forget(index: usize, cx: &mut App) {
    let item = state(cx).mods.catalog.installed.remove(index);
    retire(item, cx);
}

/// 升级与卸载都只撤销旧实例的授权和任务。新包已占用原来的索引，但仍为待启用，
/// 不能调用 toggle，也不能按索引删除它。其它插件的视图、控制台和脚本缓存保持原样。
pub fn retire(item: asakoview_plugin::Installed, cx: &mut App) {
    let a = state(cx);
    let manifest = &item.plugin.manifest;
    for task in a.mods.running.values().filter(|r| r.plugin == manifest.id) {
        task.cancel.stop();
    }
    a.config.disabled_plugins.retain(|id| id != &manifest.id);
    let grant = extensions::bound_grant(&item.plugin);
    a.config.extension_grants.retain(|g| g != &grant);
    sync(a);
    a.save();
    reconcile(cx);
}

pub fn toggle(index: usize, cx: &mut App) {
    let a = state(cx);
    if let Some(item) = a.mods.catalog.installed.get_mut(index) {
        let p = &mut item.plugin;
        if a.mods.cleaning.contains(&p.manifest.id) {
            return;
        }
        if p.pending {
            if let Err(e) = p.clear_pending() {
                a.settings_error = Some(e.to_string());
                cx.refresh_windows();
                return;
            }
            p.pending = false;
        }
        p.enabled = !p.enabled;
        if p.manifest.api == 2 {
            let grant = extensions::bound_grant(p);
            a.config.extension_grants.retain(|g| g != &grant);
            if p.enabled {
                a.config.extension_grants.push(grant);
            }
        }
        let disabled = &mut a.config.disabled_plugins;
        disabled.retain(|id| id != &p.manifest.id);
        if !p.enabled {
            for r in a
                .mods
                .running
                .values()
                .filter(|r| r.plugin == p.manifest.id)
            {
                r.cancel.stop();
            }
            if p.manifest.api == 1 {
                disabled.push(p.manifest.id.clone());
            }
            if let Some(script) = item.script() {
                script.drain_logs();
            }
            item.unload();
        }
        sync(a);
        a.save();
        reconcile(cx);
    }
}
pub struct Toast {
    pub message: String,
    leaving: bool,
    alpha: anim::Tween,
    _timer: gpui::Task<()>,
}
impl WorkspaceWindow {
    pub fn notify(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        let delay = Duration::from_millis(2450);
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                // 定时器只唤醒一次，直接切换目标；不依赖回调与系统时钟恰好同刻。
                if let Some(toast) = &mut this.toast {
                    toast.leaving = true;
                    cx.notify();
                }
            });
        });
        self.toast = Some(Toast {
            message: msg.into(),
            leaving: false,
            alpha: Default::default(),
            _timer: timer,
        });
        cx.notify();
    }
    pub fn paint_toast(&mut self, root: Div, frame: &mut anim::Frame, cx: &App) -> Div {
        // 窄窗或居中的标签上，上一条临时提示会遮住菜单和拖拽卡片。
        if matches!(self.modal, Modal::Tab(..) | Modal::Bars(_))
            || matches!(self.drag, Some(Drag::Tab(_)))
        {
            return root;
        }
        let Some(toast) = &mut self.toast else {
            return root;
        };
        let leaving = toast.leaving;
        let alpha = toast.alpha.to(f32::from(!leaving), 150, frame);
        if leaving && alpha == 0. {
            self.toast = None;
            return root;
        }
        let message = toast.message.clone();
        let t = colors(cx, self.preferences(cx));
        root.child(
            row()
                .absolute()
                .left_0()
                .right_0()
                // 查找浮层在当前栏的右上角；双栏时正好与居中提示交叠。
                .when_else(
                    self.find_open(cx),
                    |d| d.bottom(px(72. + 6. * (1. - alpha))),
                    |d| d.top(px(self.header(cx) + 16. + 6. * (1. - alpha))),
                )
                .justify_center()
                .px(px(14.))
                .child(
                    row()
                        // 随界面字号放宽；窄窗允许折行，保证备份汇总、回滚位置都能读完。
                        .max_w(gpui::rems(32.))
                        .px_4()
                        .py_2()
                        .rounded(px(11.))
                        .shadow_md()
                        .opacity(alpha)
                        .bg(t.ink)
                        .text_color(t.elevated)
                        .gap_2()
                        .child(div().flex_none().size(px(6.)).rounded_full().bg(t.soft))
                        .child(div().min_w_0().line_clamp(3).child(message)),
                ),
        )
    }
    pub fn open_folder(&mut self, cx: &mut Context<Self>) {
        let Some(path) = app(cx).data_dir.as_ref().map(|d| d.join("plugins")) else {
            return self.notify(tr("系统数据目录不可用"), cx);
        };
        match std::fs::create_dir_all(&path) {
            Ok(()) => cx.open_with_system(&path),
            Err(e) => self.notify(trf!("无法打开目录：{e}", [e]), cx),
        }
    }
    pub fn run_plugin(&mut self, i: usize, j: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some((script, entry)) = app(cx).mods.catalog.script(i, j) else {
            return;
        };
        let id = self.nav.reading();
        let m = &app(cx).mods.catalog.installed[i].plugin.manifest;
        let cmd = &m.commands[j];
        if id.is_none() && m.requires_document(cmd) {
            return self.notify(tr("请先打开文档"), cx);
        }
        self.launch(
            id,
            (i, script, entry),
            Trigger::Command(cmd.context.unwrap_or_else(|| m.snapshot())),
            w,
            cx,
        );
    }
    pub fn hook(&mut self, id: TabId, hook: Hook, w: &mut Window, cx: &mut Context<Self>) {
        if app(cx).blocked() || app(cx).safe_mode || !app(cx).sessions.contains_key(&id) {
            return;
        }
        if app(cx).mods.loading {
            state(cx).mods.pending.push((id, hook));
            return;
        }
        let scripts = app(cx).mods.catalog.hooks(hook).collect::<Vec<_>>();
        for (i, script, entry) in scripts {
            self.launch(Some(id), (i, script, entry), Trigger::Hook(hook), w, cx);
        }
    }
    pub fn launch(
        &mut self,
        id: Option<TabId>,
        (i, script, entry): (usize, asakoview_plugin::Script, String),
        trigger: Trigger,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if app(cx).blocked() {
            return;
        }
        let m = &app(cx).mods.catalog.installed[i].plugin.manifest;
        let resolved = active_theme(cx, prefs(cx));
        let mut ctx = asakoview_plugin::Context {
            theme_id: resolved.family.id.clone(),
            theme_variant: resolved.variant().into(),
            data_dir: app(cx)
                .data_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            ..Default::default()
        };
        if m.api == 2 {
            ctx.plugin_data_dir = private_root(app(cx), &m.id).unwrap_or_default();
        }
        let checkpoint = script.session_checkpoint();
        let root = ctx.plugin_data_dir.clone();
        let Some(&activation) = app(cx).mods.activations.get(&m.id) else {
            return;
        };
        let snapshot = match &trigger {
            Trigger::View(req) if req.data["op"] == "web_login" => Snapshot::Metadata,
            Trigger::Command(snapshot) => *snapshot,
            _ => m.snapshot(),
        };
        let (hook, request) = match trigger {
            Trigger::View(mut request) => {
                ctx.message = request.data.take();
                ctx.view_id = request.view.clone();
                ctx.doc_path = request.path.clone().unwrap_or_default();
                (None, Some(request))
            }
            Trigger::File(path, page) => {
                ctx.doc_title = filename(&path);
                ctx.doc_kind = extensions::slots::file_kind(&path)
                    .unwrap_or_default()
                    .into();
                ctx.doc_path = path.display().to_string();
                ctx.page_number = page.unwrap_or(1);
                (None, None)
            }
            Trigger::Hook(h) => (Some(h), None),
            _ => (None, None),
        };
        let login_op = ctx.message["op"] == "web_login";
        let token = id.map(|id| selection_token(tab(cx, id)));
        if let Some(id) = id {
            let e = tab(cx, id);
            ctx.doc_title = e.title();
            ctx.doc_path = e
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            if snapshot != Snapshot::Metadata {
                ctx.selected_text = e.selection();
            }
            ctx.view_mode = if e.mode() == ViewMode::Source {
                "source"
            } else {
                "reading"
            }
            .into();
            if let Some(s) = e.pdf() {
                ctx.doc_kind = if s.meta.kind == DocumentKind::Presentation {
                    "presentation"
                } else if s.meta.kind == DocumentKind::Epub {
                    "ebook"
                } else {
                    "pdf"
                }
                .into();
                if let Some(title) = s.meta.title.as_ref().filter(|t| !t.trim().is_empty()) {
                    ctx.doc_title = title.clone();
                }
                let page = if s.source.active {
                    s.source.current()
                } else {
                    s.selection.start.map_or_else(|| s.current(), |p| p.0)
                };
                ctx.page_number = page + 1;
                ctx.page_count = s.meta.pages.len();
                ctx.zoom_percent = e.flow().map_or(s.view.zoom(), |f| f.zoom) * 100.;
                // PDF 的上下文只提供当前页，禁止钩子在打开时读取整本书。
                if snapshot == Snapshot::Document {
                    ctx.document_text = s
                        .source
                        .pages
                        .get(&page)
                        .map(|p| p.formatted_text().to_owned())
                        .or_else(|| {
                            s.selection
                                .text
                                .as_ref()
                                .filter(|p| p.0 == page)
                                .map(|p| p.1.text())
                        })
                        .unwrap_or_default();
                }
            } else if let Some(s) = e.picture() {
                ctx.doc_kind = "image".into();
                ctx.page_count = s.files.len();
                ctx.page_number = s.index + 1;
                ctx.zoom_percent = s.zoom_percent();
            } else if let Some(s) = e.text() {
                let f = s.file.borrow();
                ctx.doc_kind = match f.kind {
                    DocumentKind::Epub => "ebook",
                    DocumentKind::Markdown => "markdown",
                    DocumentKind::Code => "code",
                    DocumentKind::Word => "word",
                    DocumentKind::Workbook => "excel",
                    _ => "text",
                }
                .into();
                if snapshot == Snapshot::Document {
                    ctx.document_text = f.buf.text().into();
                }
                ctx.zoom_percent = e.zoom_factor() * 100.;
                ctx.page_count = 1;
                ctx.page_number = 1;
            }
        }
        let page_text = id.and_then(|id| {
            let pdf = tab(cx, id).pdf()?;
            if snapshot != Snapshot::Document || !ctx.document_text.is_empty() {
                return None;
            }
            Some(
                app(cx)
                    .engine
                    .as_ref()?
                    .page_text(pdf.meta.id, ctx.page_number - 1),
            )
        });
        let plugin_id = m.id.clone();
        let mods = &mut state(cx).mods;
        mods.serial += 1;
        let serial = mods.serial;
        let stop = Rc::new(Stop::default());
        let cancel = stop.flag.clone();
        if let Some(req) = &request {
            self.extensions.track(req, &stop);
        }
        mods.running.insert(
            serial,
            Running {
                plugin: mods.catalog.installed[i].plugin.manifest.id.clone(),
                cancel: stop.clone(),
            },
        );
        notify_consoles(cx);
        // 没订阅进度的调用不建通道。慢帧只需要最新数字，不让网络线程排队等 UI。
        let channel = request
            .as_ref()
            .is_some_and(|r| r.progress)
            .then(|| async_channel::bounded(1));
        let (progress, events) = if let Some((tx, rx)) = channel {
            let progress: asakoview_plugin::DownloadProgress = Arc::new(move |received, total| {
                let _ = tx.force_send((received, total));
            });
            (Some(progress), Some(rx))
        } else {
            (None, None)
        };
        let worker = script.clone();
        let task = cx.background_spawn(async move {
            if let Some(rx) = page_text
                && let Ok(Ok(text)) = rx.recv().await
            {
                ctx.document_text = text.text();
            }
            worker.run_observed(&entry, ctx, cancel, progress)
        });
        // 退出、拆窗、重载或选择变化后，后台回调不能改写另一份文档。
        let handle = w.window_handle().downcast::<WorkspaceWindow>().unwrap();
        cx.spawn(async move |_, cx| {
            if let (Some(req), Some(rx)) = (&request, events) {
                // 由本次 Rhai 引擎持有发送端。引擎释放时通道关闭，最后一条进度先于 reply。
                while let Ok((received, total)) = rx.recv().await {
                    let _ = handle.update(cx, |this, _, _| {
                        this.extensions.report(req, received, total)
                    });
                }
            }
            let result = task.await;
            // 登录是唯一异步终态：脚本至此已释放，原请求及任务占位保留到关窗。
            #[cfg(windows)]
            if let Ok(actions) = &result
                && let [Action::WebLogin(spec)] = actions.as_slice()
            {
                if let Some(req) = request {
                    let login = web_login::Login {
                        run: serial,
                        plugin: plugin_id,
                        activation,
                        script,
                        spec: spec.clone(),
                        root,
                        stop,
                        handle,
                        req,
                    };
                    let reply = login.run(checkpoint, cx).await;
                    let _ = handle.update(cx, |v, _, _| v.extensions.reply(&login.req, reply));
                }
                cx.update(|cx| {
                    state(cx).mods.finish_login(serial);
                    picture::revoke_stale(cx);
                    notify_consoles(cx);
                });
                return;
            }
            let apply = cx.update(|cx| {
                picture::revoke_stale(cx);
                notify_consoles(cx);
                let mods = &mut state(cx).mods;
                let run = mods.running.remove(&serial);
                // 只有整库重扫或本包停用会取消此令牌。别的包卸载会改变下标，
                // 但这里到执行结束只认已捕获的插件 ID、请求序号和原标签，不再读旧下标。
                !app(cx).updates.restarting
                    && app(cx).mods.activations.get(&plugin_id) == Some(&activation)
                    && run.is_some_and(|r| !r.cancel.stopped())
            });
            if !apply {
                // 管理器里停止任务时，原页面仍在等待，需显式结束这次请求。
                if let Some(req) = &request {
                    let _ = handle.update(cx, |this, _, _| {
                        this.extensions.reply(req, Err("cancelled".into()))
                    });
                }
                return;
            }
            let _ = handle.update(cx, |this, w, cx| {
                if request
                    .as_ref()
                    .is_some_and(|req| !this.extensions.live(req))
                {
                    return;
                }
                let unchanged = id.is_none_or(|id| {
                    app(cx).sessions.get(&id).is_some_and(|e| {
                        e.owner == cx.entity_id() && Some(selection_token(e)) == token
                    })
                });
                if !unchanged {
                    if let Some(req) = &request {
                        this.extensions.reply(req, Err("stale_context".into()));
                    }
                    return;
                }
                let actions = match result {
                    Ok(a) => a,
                    Err(e) => {
                        if let Some(req) = &request {
                            this.extensions.reply(
                                req,
                                Err(if login_op {
                                    "login_failed".into()
                                } else {
                                    e.to_string()
                                }),
                            );
                            return;
                        }
                        return this.notify(trf!("Mod 执行失败：{e}", [e]), cx);
                    }
                };
                let mut reply = serde_json::Value::Null;
                if let Some(req) = &request
                    && !this.request_visible(req, cx)
                    && actions.iter().any(|a| {
                        matches!(
                            a,
                            Action::OpenFile(_)
                                | Action::OpenView(_)
                                | Action::OpenGallery(..)
                                | Action::OpenOnlineGallery(_)
                                | Action::OpenDynamicGallery(_)
                                | Action::OpenUrl(_)
                        )
                    })
                {
                    this.extensions.reply(req, Err("inactive".into()));
                    return;
                }
                let generation = app(cx).mods.generation;
                for action in actions {
                    // 每个动作都重新检查。第一条可能关闭标签或切换目录，下一条不能借用新的焦点。
                    if app(cx).mods.generation != generation {
                        break;
                    }
                    if let Action::Reply(data) = action {
                        reply = data;
                        continue;
                    }
                    let current = id.filter(|&id| {
                        this.nav.reading() == Some(id) && app(cx).sessions.contains_key(&id)
                    });
                    if id.is_some()
                        && current.is_none()
                        && !matches!(
                            action,
                            Action::Toast(_)
                                | Action::Log(_)
                                | Action::SetConfig(..)
                                | Action::SetTheme(_)
                                | Action::OpenView(_)
                                | Action::OpenFile(_)
                                | Action::OpenGallery(..)
                                | Action::OpenOnlineGallery(..)
                                | Action::OpenDynamicGallery(..)
                                | Action::OpenUrl(_)
                                | Action::Copy(..)
                        )
                    {
                        continue;
                    }
                    let outcome = match action {
                        Action::OpenDynamicGallery(spec) if !app(cx).blocked() => this
                            .open_dynamic_gallery(
                                &plugin_id,
                                activation,
                                script.clone(),
                                spec,
                                w,
                                cx,
                            ),
                        _ => this.apply_action(current, &plugin_id, action, hook, w, cx),
                    };
                    if let Err(err) = outcome {
                        if let Some(req) = &request {
                            this.extensions.reply(req, Err(err.to_string()));
                            return;
                        }
                        this.notify(format!("Mod：{err}"), cx);
                        break;
                    }
                }
                if let Some(req) = &request {
                    this.extensions.reply(req, Ok(reply));
                }
            });
        })
        .detach();
    }
    fn apply_action(
        &mut self,
        id: Option<TabId>,
        plugin_id: &str,
        action: Action,
        hook: Option<Hook>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        use anyhow::{Context as _, ensure};
        if app(cx).blocked() {
            return Ok(());
        }
        let document = || id.context(tr("请先打开文档"));
        let msg = match action {
            Action::OpenView(view) => {
                let key = format!("{plugin_id}/{view}");
                let (i, j, _) = app(cx)
                    .mods
                    .catalog
                    .view(&key)
                    .context(tr("找不到扩展视图"))?;
                self.open_view(i, j, w, cx);
                return Ok(());
            }
            Action::Reply(_) => return Ok(()),
            Action::Toast(msg) => msg,
            // 运行时将 Log/print/debug 统一记录在 Installed::script().logs()。
            Action::Log(_) => return Ok(()),
            Action::OpenFile(path) => {
                self.open_files(vec![path.into()], false, w, cx);
                return Ok(());
            }
            Action::OpenGallery(paths, page) => {
                return self.open_gallery(paths, page, w, cx);
            }
            Action::OpenOnlineGallery(gallery) => {
                return self.open_online_gallery(plugin_id, gallery, w, cx);
            }
            // 异步专用动作必须保留原始脚本/请求，禁止走同步动作循环。
            Action::OpenDynamicGallery(_) | Action::WebLogin(_) => {
                anyhow::bail!("invalid_async_action");
            }
            Action::OpenUrl(url) => {
                // 仅放行 http/https 链接，避免插件脚本通过 file:// 或自定义协议意外执行本机程序。
                ensure!(
                    url.starts_with("http://") || url.starts_with("https://"),
                    tr("仅支持打开 http 或 https 链接")
                );
                if !app(cx).isolated() {
                    cx.open_url(&url);
                }
                return Ok(());
            }
            Action::ReplaceSelection(_) | Action::InsertText(_) | Action::SetDocumentText(_) => {
                let id = document()?;
                ensure!(tab(cx, id).text().is_some(), tr("PDF 正文只读"));
                if !tab(cx, id).text().unwrap().editable() {
                    self.toggle_mode(w, cx);
                }
                let s = tab(cx, id).text().unwrap();
                let (r, value) = match action {
                    Action::ReplaceSelection(value) => (s.flow.range(), value),
                    Action::InsertText(value) => (s.flow.head..s.flow.head, value),
                    Action::SetDocumentText(value) => {
                        (0..s.file.borrow().display(s.mode).text().len(), value)
                    }
                    _ => unreachable!(),
                };
                text_editor::replace(id, r, &value, false, cx);
                return Ok(());
            }
            Action::SaveDocument => {
                let id = document()?;
                ensure!(
                    hook != Some(Hook::SaveDocument),
                    tr("不能从保存钩子重复保存")
                );
                self.act(
                    if tab(cx, id).text().is_some() {
                        Cmd::SaveText(false)
                    } else {
                        Cmd::SavePdf(false)
                    },
                    w,
                    cx,
                );
                return Ok(());
            }
            Action::SetTheme(name) => {
                ensure!(
                    app(cx).mods.themes.iter().any(|t| t.id == name),
                    tr("找不到指定主题")
                );
                self.act(theme_command(&name, cx), w, cx);
                return Ok(());
            }
            Action::SetViewMode(mode) => {
                let id = document()?;
                if (mode == "source") != (tab(cx, id).mode() == ViewMode::Source) {
                    ensure!(hook != Some(Hook::ModeChange), tr("模式钩子不能递归切换"));
                    self.act(Cmd::Mode, w, cx);
                }
                return Ok(());
            }
            Action::SetConfig(key, value) => {
                apply_config(&key, value, w, cx)?;
                return Ok(());
            }
            Action::RunCommand(key) => {
                let command = match key.as_str() {
                    "file.save" | "save" | "save_document" => {
                        let id = document()?;
                        if tab(cx, id).text().is_some() {
                            Cmd::SaveText(false)
                        } else {
                            Cmd::SavePdf(false)
                        }
                    }
                    "view.toggle_mode" | "toggle_mode" | "toggle_view_mode" => Cmd::Mode,
                    "view.toggle_wrap" | "toggle_wrap" => Cmd::Wrap,
                    "file.open" | "open" => Cmd::Open,
                    "view.zoom_in" | "zoom_in" => Cmd::Scale(1.25),
                    "view.zoom_out" | "zoom_out" => Cmd::Scale(0.8),
                    "view.zoom_reset" | "zoom_reset" => Cmd::Zoom(1.),
                    "file.new" | "new" | "new_document" => Cmd::NewDraft("md"),
                    "file.close" | "close" => Cmd::Close,
                    "edit.find" | "search" => Cmd::Search,
                    "app.settings" | "settings" => Cmd::Settings,
                    "edit.undo" | "undo" => Cmd::Undo(false),
                    "edit.redo" | "redo" => Cmd::Undo(true),
                    "reader.next" => Cmd::Next,
                    "reader.previous" => Cmd::Prev,
                    "view.fit_width" => Cmd::Fit(true),
                    "view.fit_page" => Cmd::Fit(false),
                    "app.home" => Cmd::NewHome,
                    "app.plugins" => Cmd::Mods,
                    "app.palette" => Cmd::Palette,
                    "edit.copy" => Cmd::Copy,
                    "edit.select_all" => Cmd::All,
                    // 稳定 ID 在先；保留旧版按名称调用的兼容路径。
                    _ => {
                        self.commands(cx)
                            .into_iter()
                            .find(|(c, label, tag, _)| {
                                !matches!(c, Cmd::Run(..) | Cmd::OpenView(..))
                                    && (label == &key
                                        || *tag == key
                                        || format!("{c:?}").eq_ignore_ascii_case(&key))
                            })
                            .context(tr("找不到内置命令"))?
                            .0
                    }
                };
                // 从主页启动时没有绑定文档，不能把迟到的撤销、关闭等命令用到新标签。
                if id.is_none()
                    && !matches!(
                        command,
                        Cmd::Open
                            | Cmd::Settings
                            | Cmd::NewDraft(_)
                            | Cmd::NewHome
                            | Cmd::Mods
                            | Cmd::Palette
                    )
                {
                    document()?;
                }
                ensure!(
                    !matches!(
                        (hook, command),
                        (Some(Hook::ModeChange), Cmd::Mode)
                            | (
                                Some(Hook::SaveDocument),
                                Cmd::SaveAs | Cmd::SaveText(_) | Cmd::SavePdf(_)
                            )
                    ),
                    tr("钩子不能递归触发自身")
                );
                self.act(command, w, cx);
                return Ok(());
            }
            Action::Copy(text, msg) => {
                if !app(cx).isolated() {
                    state(cx).next_copy();
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                }
                if msg.is_empty() {
                    tr("已复制").into()
                } else {
                    msg
                }
            }
            Action::Goto(page, msg) => {
                let id = document()?;
                if let Some(s) = tab_mut(cx, id).text_mut() {
                    let at = s
                        .file
                        .borrow()
                        .display(s.mode)
                        .line_start(page - 1)
                        .context(tr("行号超出范围"))?;
                    s.locate(at);
                    cx.notify();
                } else {
                    ensure!(page <= tab(cx, id).page_count(), tr("页码超出范围"));
                    self.act(Cmd::Jump(page - 1), w, cx);
                }
                msg
            }
            Action::AddNote(text, color, msg) => {
                let id = document()?;
                let color = match color.as_str() {
                    "rose" => Color::Rose,
                    "sage" => Color::Sage,
                    "sky" => Color::Sky,
                    _ => Color::Amber,
                };
                let a = state(cx);
                let s = a.sessions[&id]
                    .pdf()
                    .filter(|s| !s.source.active && s.capabilities().canvas_annotations)
                    .context(tr("请先在 PDF 纸面选中文字"))?;
                // 一次命令只入栈一次；撤销和本地落盘都不会留下半套标注。
                a.notes.commit(
                    s,
                    annotations::Annotate::HighlightNote(color),
                    Some((None, text)),
                    None,
                )?;
                edit(cx, id).selection.clear();
                cx.refresh_windows();
                if msg.is_empty() {
                    tr("已添加高亮与批注").into()
                } else {
                    msg
                }
            }
        };
        if !msg.is_empty() {
            self.notify(msg, cx);
        }
        Ok(())
    }
}
pub(crate) type SelectionToken = (ViewMode, u64, usize, usize, Option<(usize, f64, f64)>);
pub(crate) fn selection_token(e: &TabEntry) -> SelectionToken {
    if let Some(f) = e.flow() {
        (
            e.mode(),
            e.text().map_or(0, |s| s.file.borrow().buf.revision()),
            f.head,
            f.anchor,
            None,
        )
    } else if let Some(s) = e.pdf() {
        let r = &s.selection;
        (e.mode(), 0, r.range.start, r.range.end, r.start)
    } else if let Some(p) = e.picture() {
        (e.mode(), 0, p.index, p.index, None)
    } else {
        (e.mode(), 0, 0, 0, None)
    }
}
fn apply_config(
    key: &str,
    value: serde_json::Value,
    w: &mut Window,
    cx: &mut App,
) -> anyhow::Result<()> {
    use anyhow::{Context as _, ensure};
    let a = state(cx);
    ensure!(
        !matches!(
            key.split('.').next(),
            Some(
                "custom_themes"
                    | "paper_presets"
                    | "obsidian_default_migrated"
                    | "theme_before_mod"
                    | "extension_grants"
                    | "extension_home"
                    | "extension_overrides"
                    | "external_image_editor"
            )
        ),
        tr("不存在这个配置项")
    );
    let scope = a.routing.name(w).map(str::to_owned);
    let mut scoped = serde_json::to_value(a.config.prefs(scope.as_deref()))?;
    let local = scoped
        .get(key.split('.').next().unwrap_or_default())
        .is_some();
    if !local {
        scoped = serde_json::to_value(&a.config)?;
    }
    let mut config = scoped;
    let mut slot = &mut config;
    for field in key.split('.') {
        slot = slot.get_mut(field).context(tr("不存在这个配置项"))?;
    }
    *slot = value;
    let mut next = a.config.clone();
    if key == "theme_id" {
        choose_theme(
            &mut next,
            scope.as_deref(),
            slot.as_str().context(tr("配置超出有效范围"))?,
        )?;
    } else if local {
        next.set_leaf(scope.as_deref(), key, slot.clone())?;
    } else {
        next = serde_json::from_value(config)?;
    }
    let c = next.prefs(scope.as_deref());
    // 只校验本次写入的引用；导入时暂缺的另一项不妨碍用户修复设置。
    let paper = match key {
        "paper_preset" => c.paper_preset,
        "pictures.ground" | "pictures" => match c.pictures.ground {
            config::PictureGround::Paper(id) => PaperChoice::Preset(id),
            _ => PaperChoice::Original,
        },
        _ => PaperChoice::Original,
    };
    if let PaperChoice::Preset(id) = paper {
        ensure!(next.has_paper(id), tr("找不到此纸面预设，暂用默认显示。"));
    }
    ensure!(
        (0.85..=1.4).contains(&c.ui_font_scale)
            && (9.0..=48.).contains(&c.content_font_size)
            && (0.0..=24.).contains(&c.page_gap)
            && (128..=1024).contains(&next.cache_limit_mb),
        tr("配置超出有效范围")
    );
    let previous = std::mem::replace(&mut a.config, next);
    a.sync_preferences(&previous);
    let mb = a.config.cache_limit_mb;
    let plugins = previous.disabled_plugins != a.config.disabled_plugins;
    a.save();
    if previous.cache_limit_mb != mb {
        TextureCache::resize(mb, w, cx);
    }
    if plugins {
        reload(cx);
    }
    cx.refresh_windows();
    Ok(())
}
// 由设置真窗用例传入刚创建的自定义 ID，通过真实的插件设置路径验证保护边界。
#[cfg(all(test, windows))]
pub(crate) fn exercise_paper_access(
    id: PaperId,
    w: &mut Window,
    cx: &mut App,
) -> anyhow::Result<()> {
    use serde_json::json;
    let before = app(cx).config.clone();
    let missing = PaperId::fresh();
    for (key, value) in [
        ("paper_presets", json!([])),
        ("paper_preset", json!(missing)),
        (
            "pictures.ground",
            json!(config::PictureGround::Paper(missing)),
        ),
    ] {
        anyhow::ensure!(apply_config(key, value, w, cx).is_err());
        anyhow::ensure!(app(cx).config == before);
    }
    apply_config(
        "pictures.ground",
        json!(config::PictureGround::Paper(id)),
        w,
        cx,
    )?;
    anyhow::ensure!(app(cx).config.pictures.ground == config::PictureGround::Paper(id));
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unpacked_packages_do_not_inherit_development_plugins() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        assert_eq!(development_root(&root.join("target/debug")), Some(root));
        assert_eq!(
            development_root(&root.join("target/x86_64-pc-windows-msvc/release")),
            Some(root)
        );
        assert_eq!(
            development_root(&root.join("target/packages/1.3.0/portable")),
            None
        );
        assert_eq!(
            development_root(&root.join("target/packages/release")),
            None
        );
    }
    #[test]
    fn disabled_theme_falls_back() {
        let mut a = AppState::new(true);
        a.mods.catalog = Catalog::discover(
            &[Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")],
            &[],
        );
        a.config.theme_id = "matcha-paper".into();
        sync(&mut a);
        assert_eq!(a.config.theme_id, "matcha-paper");
        for m in &mut a.mods.catalog.installed {
            m.plugin.enabled = false;
        }
        sync(&mut a);
        assert_eq!(a.config.theme_id, "matcha-paper");
        assert_eq!(
            theme::resolve_theme(&a, &a.config).family.id,
            config::DEFAULT_THEME_ID
        );
        assert!(!a.mods.themes.iter().any(|t| t.id == "matcha-paper"));
        for m in &mut a.mods.catalog.installed {
            m.plugin.enabled = true;
        }
        sync(&mut a);
        assert!(a.mods.themes.iter().any(|t| t.id == a.config.theme_id));
    }
}
