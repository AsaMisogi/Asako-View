//! 只接受清单本地页的消息（来源校验在 webhost）。不向页面注入 HWND、全盘文件 API、
//! eval 或任意脚本函数。Rhai 后端必须由作者在清单单独声明，且按本机脚本授权。
use super::*;
use anyhow::{Context as _, Result, ensure};
use asakoview_plugin::{ByteChunk, read_bytes, read_chunk};
use std::cell::RefCell;
use webhost::{Event, WebHost};

/// 同名家族的两个面、拖动当中的改色都需要下发，静止帧则不分配字符串。
#[derive(PartialEq)]
struct ThemeStamp {
    id: String,
    palette: [u32; 9],
    is_dark: bool,
    revision: u64,
}
impl ThemeStamp {
    fn capture(t: &ResolvedTheme) -> Self {
        Self {
            id: t.family.id.clone(),
            palette: t.palette,
            is_dark: t.is_dark,
            revision: t.revision,
        }
    }
    fn matches(&self, t: &ResolvedTheme) -> bool {
        self.id == t.family.id
            && self.palette == t.palette
            && self.is_dark == t.is_dark
            && self.revision == t.revision
    }
}
#[derive(PartialEq)]
pub(super) struct Stamp {
    theme: ThemeStamp,
    language: usize,
    doc: Option<Document>,
    selection_version: u64,
    immersive: bool,
    fullscreen: bool,
    bars_collapsed: bool,
    peer: Option<(usize, u64)>,
    // 按页面和调用 ID 保存实际预算；普通 context 更新时沿用，收到 reply 即移除。
    // 仅供宿主补充超时信息，不参与页面状态判变，也不传给 Rhai。
    invoke_timeouts: RefCell<HashMap<String, u64>>,
}

/// 只比较数字状态，不为每一帧构造 JSON、复制选区或抽取 PDF 文字。
/// 像素位置、正文修订号等仅在本机用于判变，页面按需请求选区。
#[derive(PartialEq)]
struct Document {
    id: TabId,
    kind: &'static str,
    page: usize,
    count: usize,
    zoom: u32,
    selection: mods::SelectionToken,
}
impl Document {
    fn capture(id: TabId, cx: &App) -> Self {
        let e = tab(cx, id);
        let (kind, index, zoom) = if let Some(s) = e.pdf() {
            let kind = match s.meta.kind {
                DocumentKind::Comic => "comic",
                DocumentKind::Presentation => "presentation",
                DocumentKind::Epub => "ebook",
                _ => "pdf",
            };
            let page = if s.source.active {
                s.source.current()
            } else {
                s.current()
            };
            (
                kind,
                page,
                e.flow().map_or_else(|| s.view.zoom(), |f| f.zoom) * 100.,
            )
        } else if let Some(p) = e.picture() {
            ("image", p.index, p.zoom_percent())
        } else {
            let kind = match e.text().map(|s| s.file.borrow().kind) {
                Some(DocumentKind::Epub) => "ebook",
                Some(DocumentKind::Markdown) => "markdown",
                Some(DocumentKind::Code) => "code",
                Some(DocumentKind::Word) => "word",
                Some(DocumentKind::Workbook) => "excel",
                _ => "text",
            };
            (kind, 0, e.zoom_factor() * 100.)
        };
        Self {
            id,
            kind,
            page: index + 1,
            count: e.page_count().max(1),
            zoom: zoom.round() as u32,
            selection: mods::selection_token(e),
        }
    }
}

/// 工作台共享的是最新状态，而不是无界消息队列。拒绝把大模型或整本图集当作布局参数。
fn small_data(msg: &Value) -> Result<Value> {
    let data = &msg["data"];
    ensure!(serde_json::to_vec(data)?.len() <= 65536, "data_too_large");
    Ok(data.clone())
}
fn hex(v: gpui::Rgba) -> String {
    let channel = |x: f32| (x * 255.).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}",
        channel(v.r),
        channel(v.g),
        channel(v.b)
    )
}

enum Block {
    Legacy(Value),
    Shared(ByteChunk),
}
impl Mount {
    fn has_active_api2_handler(&self, i: usize, view: &asakoview_plugin::View, cx: &App) -> bool {
        let a = app(cx);
        let item = &a.mods.catalog.installed[i];
        view.handler.is_some()
            && item.plugin.enabled
            && item.plugin.manifest.api == 2
            && item.script().is_some()
            && a.mods.view_activation(&self.key) == Some(self.activation)
    }
    fn login_available(&self, i: usize, view: &asakoview_plugin::View, cx: &App) -> bool {
        let a = app(cx);
        let item = &a.mods.catalog.installed[i];
        self.has_active_api2_handler(i, view, cx)
            && a.data_dir.as_ref().is_some_and(|p| {
                self.host
                    .as_ref()
                    .is_some_and(|host| host.can_login(p, &item.plugin.manifest.id))
            })
    }
    pub(super) fn respond(&self, id: &str, result: Result<Value, String>) {
        if let Some(host) = &self.host {
            let timeout = self
                .context
                .as_ref()
                .and_then(|s| s.invoke_timeouts.borrow_mut().remove(id));
            let msg = match result {
                Ok(data) => json!({"type":"reply","id":id,"data":data}),
                Err(err) => {
                    // SDK 按完整错误码识别 Timeout，实际预算另放字段，不能拼进错误文本。
                    let mut reply = json!({"type":"reply","id":id,"error":err});
                    if err == "Timeout"
                        && let Some(ms) = timeout
                    {
                        reply["effectiveTimeoutMs"] = json!(ms);
                    }
                    reply
                }
            };
            let _ = host.post(&msg.to_string());
        }
    }
    pub(super) fn start(&mut self, slot: Slot, w: &mut Window, cx: &mut Cx) -> Result<()> {
        let a = app(cx);
        let (i, _, view) = a.mods.catalog.view(&self.key).context("view_not_found")?;
        let p = &a.mods.catalog.installed[i].plugin;
        let profile = a
            .data_dir
            .as_deref()
            .context(tr("系统数据目录不可用"))?
            .join("view-data")
            .join(data_key(&p.manifest.id));
        let (tx, rx) = async_channel::bounded(64);
        self.host = Some(WebHost::new(w, &p.directory, &view.page, &profile, tx)?);
        let serial = self.serial;
        cx.spawn_in(w, async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                let keep = this
                    .update_in(cx, |v, w, cx| {
                        if matches!(
                            &event,
                            Event::Shortcut(_)
                                | Event::ImmersiveEscape
                                | Event::CheckEscape(_)
                                | Event::PageEscape(_)
                        ) && !v.active_surface(slot, cx)
                        {
                            return true;
                        }
                        let Some(m) = v
                            .extensions
                            .mounts
                            .get_mut(&slot)
                            .filter(|m| m.serial == serial)
                        else {
                            return false;
                        };
                        match event {
                            // Ready 可能晚于切签。只由可见帧推送上下文，防止把后来打开的文档传给后台页。
                            Event::Ready => {
                                m.ready = true;
                                m.context = None;
                                m.tab_style = None;
                                cx.notify();
                            }
                            Event::Failed(error) => {
                                m.cancel_tasks();
                                m.tab_style = None;
                                m.bars = None;
                                m.host = None;
                                m.error = Some(error);
                                m.ready = false;
                                if v.fullscreen
                                    .dom()
                                    .is_some_and(|owner| owner.owns(slot, serial))
                                {
                                    v.leave_view_fullscreen(w);
                                }
                                cx.notify();
                                return false;
                            }
                            Event::FullscreenChanged => {
                                if v.fullscreen
                                    .dom()
                                    .is_some_and(|owner| owner.owns(slot, serial))
                                {
                                    let _ = v.sync_view_fullscreen(slot, false, w, cx);
                                }
                            }
                            Event::FitWidth(..)
                            | Event::DocumentFocus
                            | Event::CheckRenameFocus
                            | Event::StyleInjected(_) => {}
                            Event::ImmersiveEscape => {
                                if v.app_fullscreen() || v.immersive_view(cx) || v.frame.bare {
                                    v.act(Cmd::Cancel, w, cx);
                                }
                            }
                            Event::CheckEscape(epoch) => {
                                if let Some(host) = &m.host {
                                    host.check_escape(epoch);
                                }
                            }
                            Event::PageEscape(epoch) => {
                                if m.host
                                    .as_ref()
                                    .is_some_and(|host| host.accepts_escape(epoch))
                                {
                                    v.act(Cmd::Cancel, w, cx);
                                }
                            }
                            Event::Shortcut(cmd) => {
                                // 原地切换视图不应把下一次方向键留给父窗口。
                                if !(m.bars.is_some()
                                    && matches!(
                                        cmd,
                                        Cmd::BarsToggle | Cmd::Borderless | Cmd::Cancel
                                    ))
                                    && let Some(host) = &m.host
                                {
                                    host.blur();
                                }
                                // 子窗口只转发宿主命令。保留扩展侧栏自己的返回/关闭语义。
                                match cmd {
                                    Cmd::Close if slot == Slot::Side => {
                                        v.extensions.side = None;
                                        cx.notify();
                                    }
                                    Cmd::Borderless if v.main_surface(cx).is_none() => {}
                                    _ => v.act(cmd, w, cx),
                                }
                            }
                            Event::Message(raw) => {
                                if let Ok(msg) = serde_json::from_str::<Value>(&raw) {
                                    let id = msg["id"].as_str().unwrap_or_default();
                                    if id.len() <= 128
                                        && let Err(e) = v.receive(slot, &msg, id, w, cx)
                                        && let Some(m) = v
                                            .extensions
                                            .mounts
                                            .get(&slot)
                                            .filter(|m| m.serial == serial)
                                    {
                                        m.respond(id, Err(e.to_string()));
                                    }
                                }
                            }
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
        Ok(())
    }
}
impl WorkspaceWindow {
    /// 非当前标签页的 WebView 仍驻留。只在其调色板过期时补发一次上下文，
    /// 不在每个滚动帧给后台页发送文档事件，也不唤醒还没初始化的页面。
    pub(super) fn sync_mounted_themes(&mut self, cx: &Cx) {
        let current = active_theme(cx, prefs(cx));
        let stale: Vec<_> = self
            .extensions
            .mounts
            .iter()
            .filter(|(_, m)| {
                m.ready
                    && m.context
                        .as_ref()
                        .is_some_and(|s| !s.theme.matches(&current))
            })
            .map(|(&slot, _)| slot)
            .collect();
        for slot in stale {
            self.update_context(slot, cx);
        }
    }
    pub(super) fn active_surface(&self, slot: Slot, cx: &App) -> bool {
        let Some(m) = self.extensions.mounts.get(&slot) else {
            return false;
        };
        self.surfaces_visible(cx)
            && !app(cx).safe_mode
            && app(cx).mods.view_activation(&m.key) == Some(m.activation)
            && if slot == Slot::Side {
                self.extensions.side.as_ref() == Some(&m.key)
                    && !self.clean
                    && !self.frame.bare
                    && !self.app_fullscreen()
                    && !self.immersive_view(cx)
                    && !self.opening.visible()
            } else {
                self.main_surface(cx)
                    .is_some_and(|(s, k)| s == slot && k == m.key)
            }
    }
    /// 只连接当前窗口同一包的可见主画布与侧栏，绝不按裸 view ID 广播。
    /// 首次装载、切换模型和重建侧栏时重送最新状态；关页随 Mount 一起释放。
    fn peer(&self, slot: Slot, plugin: &str, cx: &App) -> Option<&Mount> {
        let target = if slot == Slot::Side {
            self.main_surface(cx)?.0
        } else {
            Slot::Side
        };
        let other = self.extensions.mounts.get(&target)?;
        (other.ready && other.key.split_once('/')?.0 == plugin && self.active_surface(target, cx))
            .then_some(other)
    }
    pub(super) fn update_context(&mut self, slot: Slot, cx: &Cx) {
        let Some(m) = self.extensions.mounts.get(&slot).filter(|m| m.ready) else {
            return;
        };
        let Some((i, _, view)) = app(cx).mods.catalog.view(&m.key) else {
            return;
        };
        let plugin = &app(cx).mods.catalog.installed[i].plugin.manifest;
        let reader = plugin.capabilities.iter().any(|s| s == "reader");
        let doc = self
            .nav
            .reading()
            .filter(|_| reader)
            .map(|id| Document::capture(id, cx));
        let peer = self.peer(slot, &plugin.id, cx);
        let peer_stamp = peer.map(|p| (p.serial, p.revision));
        let immersive = self.extensions.immersive == Some(slot);
        let fullscreen = self
            .fullscreen
            .dom()
            .is_some_and(|owner| owner.owns(slot, m.serial));
        // 本机按键路由不等待页面消息送达；即使 post 失败，Esc 也必须能归还窗口。
        if m.bars.is_some()
            && let Some(host) = &m.host
        {
            host.view_keys(immersive || fullscreen);
        }
        let bars_collapsed = m.bars.unwrap_or(self.preferences(cx).bars_collapsed);
        let swatch = active_theme(cx, prefs(cx));
        let language = i18n::column();
        let old = m.context.as_ref();
        if old.is_some_and(|s| {
            s.doc == doc
                && s.theme.matches(&swatch)
                && s.language == language
                && s.immersive == immersive
                && s.fullscreen == fullscreen
                && s.bars_collapsed == bars_collapsed
                && s.peer == peer_stamp
        }) {
            return;
        }
        let selection_version = old.map_or(1, |s| {
            let token = |d: &Document| (d.id, d.selection);
            s.selection_version + u64::from(s.doc.as_ref().map(token) != doc.as_ref().map(token))
        });
        let t = swatch.colors();
        let file = if let Slot::Tab(id) = slot {
            tab(cx, id)
                .path()
                .map(|p| json!({"name":p.file_name().unwrap_or_default().to_string_lossy()}))
        } else {
            None
        };
        let mut data = json!({
            "type":if old.is_none() {"init"}else{"context"},"api":2,
            "immersive":immersive, "fullscreen":fullscreen, "barsCollapsed":bars_collapsed,
            "peer":peer.map(|p| json!({"view":p.key.split_once('/').unwrap().1,
                "instance":p.serial, "revision":p.revision, "data":p.shared})),
            "view":view.id,"theme":swatch.family.id,"themeVariant":swatch.variant(),"isDark":swatch.is_dark,"themeRevision":swatch.revision,"language":(["zh-CN","zh-TW","en","ja"][language]),"file":file,
            "colors":{"canvas":hex(t.canvas),"chrome":hex(t.chrome),"surface":hex(t.surface),"elevated":hex(t.elevated),
                "line":hex(t.line),"ink":hex(t.ink),"muted":hex(t.muted),"accent":hex(t.accent),"soft":hex(t.soft)},
            "document":doc.as_ref().map(|d|json!({"id":d.id,"kind":d.kind,"title":tab(cx,d.id).title(),
                "page":d.page,"count":d.count,"zoomPercent":d.zoom,"selectionVersion":selection_version,
                "mode":d.selection.0})),
        });
        if old.is_none() {
            let mut caps = json!({"dynamic_gallery":true});
            if slot != Slot::Side {
                caps["view_controls"] = json!(true);
            }
            if matches!(slot, Slot::Tab(_)) {
                caps["tab_style"] = json!(true);
            }
            // 只收会话是 Rhai 的 HTTPS 能力，不依赖 SharedBuffer 或独立登录窗口。
            if m.has_active_api2_handler(i, view, cx)
                && mods::private_root(app(cx), &plugin.id).is_some()
            {
                caps["capture_session"] = json!(true);
            }
            if m.host.as_ref().is_some_and(WebHost::shared) {
                caps["read_bytes"] = json!(true);
                caps["read_asset"] =
                    json!(plugin.api == 2 && app(cx).mods.catalog.installed[i].script().is_some());
            }
            if m.login_available(i, view, cx) {
                caps["web_login"] = json!(true);
            }
            data["capabilities"] = caps;
        }
        if old.is_none()
            && let Slot::Tab(id) = slot
            && let TabContent::Extension(p) = &tab(cx, id).content
            && let Some(launch) = &p.launch
        {
            data["launch"] = launch.clone();
        }
        if let Some(host) = &m.host
            && host.post(&data.to_string()).is_ok()
        {
            let context = &mut self.extensions.mounts.get_mut(&slot).unwrap().context;
            *context = Some(Stamp {
                theme: ThemeStamp::capture(&swatch),
                language,
                doc,
                selection_version,
                immersive,
                fullscreen,
                bars_collapsed,
                peer: peer_stamp,
                invoke_timeouts: context
                    .take()
                    .map(|s| s.invoke_timeouts)
                    .unwrap_or_default(),
            });
        }
    }

    /// 消息和原生事件都只提示复核，不能用消息内容伪造 DOM 状态。
    /// 归还只认原挂载，不要求当前可交互；进入还需要真实可见、单窗格和协议请求。
    fn sync_view_fullscreen(
        &mut self,
        slot: Slot,
        request: bool,
        w: &Window,
        cx: &mut Cx,
    ) -> Result<()> {
        let m = self.extensions.mounts.get(&slot).context("inactive")?;
        ensure!(slot != Slot::Side && m.bars.is_some(), "not_main");
        ensure!(
            m.ready && app(cx).mods.view_activation(&m.key) == Some(m.activation),
            "inactive"
        );
        let host = m.host.as_ref().context("not_ready")?;
        if !host.fullscreen_element()? {
            if self
                .fullscreen
                .dom()
                .is_some_and(|owner| owner.owns(slot, m.serial))
            {
                self.leave_view_fullscreen(w);
                cx.notify();
            }
            return Ok(());
        }
        if !request || self.fullscreen.dom().is_some() {
            return Ok(());
        }
        if self.split.is_some()
            || (w.is_fullscreen() && !self.app_fullscreen())
            || !self.frame.ready_for_fullscreen(w)
            || self.fullscreen.restore_pending
            || tray::hidden(w)
            || !host.visible()
            || !self.active_surface(slot, cx)
        {
            host.post(if self.split.is_some() {
                r#"{"type":"exit_fullscreen","reason":"split"}"#
            } else {
                r#"{"type":"exit_fullscreen"}"#
            })?;
            return Ok(());
        }
        let owner = Fullscreen {
            slot,
            tab: self.nav.active,
            serial: m.serial,
        };
        host.view_keys(true);
        self.enter_dom_fullscreen(owner, w);
        cx.notify();
        Ok(())
    }

    pub(super) fn receive(
        &mut self,
        slot: Slot,
        msg: &Value,
        id: &str,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Result<()> {
        // 取消只可命中本页发出的请求，即使正在切签或宿主已打开遮罩也允许停止。
        if msg["type"] == "cancel" {
            if !id.is_empty() {
                for (key, token) in &self.extensions.mounts[&slot].tasks {
                    if key == id
                        && let Some(task) = token.upgrade()
                    {
                        task.stop();
                    }
                }
            }
            return Ok(());
        }
        let m = &self.extensions.mounts[&slot];
        // 冲突帧不能用相同 ID 回复错误，否则会提前终结真正的请求。
        if m.tasks
            .iter()
            .any(|(key, t)| key == id && t.strong_count() != 0)
        {
            return Ok(());
        }
        ensure!(
            m.ready && app(cx).mods.view_activation(&m.key) == Some(m.activation),
            "inactive"
        );
        // 在 busy / active_surface 之前处理退出；其它操作仍走原来的遮罩和来源校验。
        if msg["type"] == "view_fullscreen" {
            return self.sync_view_fullscreen(slot, true, w, cx);
        }
        ensure!(
            !app(cx).blocked() && self.closing.is_none() && !app(cx).safe_mode,
            "busy"
        );
        // 后台标签也可报告自己的进度。上游已核对回调的挂载序号；这里再核对
        // 宿主会话的窗口与页面，绝不以当前焦点或网页传来的标签编号作为目标。
        if msg["type"] == "tab_style" {
            let Slot::Tab(t) = slot else {
                anyhow::bail!("not_a_tab")
            };
            let entry = app(cx).sessions.get(&t).context("inactive")?;
            ensure!(
                entry.owner == cx.entity_id() && m.context.is_some(),
                "inactive"
            );
            let TabContent::Extension(page) = &entry.content else {
                anyhow::bail!("inactive")
            };
            let patch = msg.get("style").context("invalid_tab_style")?;
            if self
                .extensions
                .set_tab_style(slot, &page.key, patch, &app(cx).mods)?
            {
                cx.notify();
            }
            return Ok(());
        }
        let catalog = &app(cx).mods.catalog;
        let (i, _, view) = catalog.view(&m.key).context("view_not_found")?;
        let installed = &catalog.installed[i];
        let manifest = &installed.plugin.manifest;
        let reader = manifest.capabilities.iter().any(|s| s == "reader");
        let file = match slot {
            Slot::Tab(t) => app(cx).sessions.get(&t).and_then(TabEntry::path),
            _ => None,
        };
        let serial = m.serial;
        // 后台页可以读完自己的文件并更新本页的共享快照，不能接管阅读器。
        // 切回时再由 peer() 检查包和可见性，不为后台解析唤醒绘制。
        let op = msg["type"].as_str().context("missing_type")?;
        if !matches!(op, "read" | "read_bytes" | "read_asset" | "share") {
            ensure!(self.active_surface(slot, cx), "inactive");
        }
        match op {
            "view_bars" => {
                ensure!(slot != Slot::Side, "not_main");
                let collapsed = msg["collapsed"].as_bool().context("invalid_bars")?;
                let immersive = self.immersive_view(cx);
                let m = self.extensions.mounts.get_mut(&slot).unwrap();
                if m.bars.replace(collapsed) != Some(collapsed) {
                    if let Some(host) = &m.host {
                        host.view_keys(immersive);
                    }
                    cx.notify();
                }
            }
            "read" | "read_bytes" | "read_asset" => {
                ensure!(!m.reading, "busy");
                let binary = op != "read";
                let asset = op == "read_asset";
                ensure!(
                    !binary || m.host.as_ref().is_some_and(WebHost::shared),
                    "unsupported"
                );
                // 资产不依赖打开的文档，也绝不能污染 readBytes 的文件修订号。
                let private = if asset {
                    ensure!(
                        manifest.api == 2 && msg.get("path").is_none(),
                        "invalid_asset"
                    );
                    Some((
                        installed.script().context("no_script")?.clone(),
                        mods::private_root(app(cx), &manifest.id).context("invalid_asset")?,
                        msg["assetId"].as_str().context("invalid_asset")?.to_owned(),
                    ))
                } else {
                    None
                };
                let offset = msg["offset"].as_u64().context("invalid_offset")?;
                let length = msg["length"].as_u64().context("invalid_length")?;
                let rev = m.file_revision;
                let m = self.extensions.mounts.get_mut(&slot).unwrap();
                m.reading = true;
                let id = id.to_owned();
                let stop = Rc::new(mods::Stop::default());
                m.tasks.retain(|(_, t)| t.strong_count() > 0);
                m.tasks.push((id.clone(), Rc::downgrade(&stop)));
                let flag = stop.flag.clone();
                let job = cx.background_spawn(async move {
                    if flag.load(std::sync::atomic::Ordering::Acquire) {
                        anyhow::bail!("cancelled");
                    }
                    if let Some((script, root, key)) = private {
                        return script
                            .read_asset(&root, &key, offset, length)
                            .map(Block::Shared);
                    }
                    let path = file.context("no_file")?;
                    if binary {
                        read_bytes(&path, offset, length, rev.as_ref()).map(Block::Shared)
                    } else {
                        read_chunk(&path, offset, length).map(Block::Legacy)
                    }
                });
                cx.spawn(async move |this, cx| {
                    let result = job.await;
                    let _ = this.update(cx, |v, cx| {
                        if let Some(m) = v.extensions.mounts.get_mut(&slot).filter(|m| {
                            m.serial == serial
                                && app(cx).mods.view_activation(&m.key) == Some(m.activation)
                        }) {
                            m.reading = false;
                            if stop.stopped() {
                                return;
                            }
                            match result {
                                Ok(Block::Legacy(data)) => m.respond(&id, Ok(data)),
                                Ok(Block::Shared(block)) => {
                                    if !asset {
                                        m.file_revision = Some(block.revision);
                                    }
                                    if block.bytes.is_empty() {
                                        m.respond(&id, Ok(json!({"eof":true})));
                                    } else if let Some(host) = &m.host
                                        && host.post_bytes(&id, &block.bytes).is_err()
                                    {
                                        m.respond(&id, Err("transfer_failed".into()));
                                    }
                                }
                                Err(e) => m.respond(
                                    &id,
                                    Err(match e.to_string().as_str() {
                                        code @ ("invalid_asset" | "invalid_offset"
                                        | "invalid_length" | "file_changed") => code,
                                        _ => "read_failed",
                                    }
                                    .into()),
                                ),
                            }
                        }
                    });
                })
                .detach();
            }
            "invoke" => {
                ensure!(
                    m.tasks.iter().filter(|(_, t)| t.strong_count() > 0).count() < 8,
                    "busy"
                );
                let entry = view.handler.clone().context("no_handler")?;
                let budget = match msg.get("timeoutMs") {
                    Some(ms) => ms
                        .as_u64()
                        .filter(|n| (1..=2147483647).contains(n))
                        .context("invalid_timeout")?,
                    None => 35000,
                };
                let effective_timeout_ms = budget.min(300_000);
                let req = Request {
                    deadline: Instant::now() + Duration::from_millis(effective_timeout_ms),
                    login: !id.trim().is_empty() && m.login_available(i, view, cx),
                    serial,
                    id: id.to_owned(),
                    progress: msg["progress"] == true,
                    view: view.id.clone(),
                    data: msg["data"].clone(),
                    path: file.map(|p| p.display().to_string()),
                };
                let script = installed.script().context("no_script")?.clone();
                if let Some(stamp) = &m.context {
                    stamp
                        .invoke_timeouts
                        .borrow_mut()
                        .insert(req.id.clone(), effective_timeout_ms);
                }
                self.launch(
                    self.nav.reading(),
                    (i, script, entry),
                    mods::Trigger::View(req),
                    w,
                    cx,
                );
            }
            "open" => self.act(Cmd::Open, w, cx),
            "share" => {
                let data = small_data(msg)?;
                if m.shared != data {
                    let m = self.extensions.mounts.get_mut(&slot).unwrap();
                    m.shared = data;
                    m.revision += 1;
                    if self.active_surface(slot, cx) {
                        cx.notify();
                    }
                }
            }
            "set_title" => {
                let Slot::Tab(t) = slot else {
                    anyhow::bail!("not_a_tab")
                };
                ensure!(file.is_none(), "file_title_reserved");
                let title = msg["title"].as_str().unwrap_or_default().trim();
                ensure!(
                    !title.is_empty()
                        && title.chars().count() <= 100
                        && !title.contains(char::is_control),
                    "invalid_title"
                );
                if let TabContent::Extension(page) = &mut tab_mut(cx, t).content {
                    page.title = title.to_owned();
                    // 旧接口仍修改非文件页的基础标题及窗口标题，后一次显式改名优先。
                    if let Some(style) = self
                        .extensions
                        .mounts
                        .get_mut(&slot)
                        .unwrap()
                        .tab_style
                        .as_mut()
                    {
                        style.title = None;
                    }
                    w.set_window_title(&tab(cx, t).window_title());
                    cx.notify();
                }
            }
            "open_view" | "new_view" => {
                let key = format!(
                    "{}/{}",
                    manifest.id,
                    msg["view"].as_str().context("missing_view")?
                );
                let (i, j, target) = catalog.view(&key).context("view_not_found")?;
                if op == "open_view" {
                    self.act(Cmd::OpenView(i, j), w, cx);
                } else {
                    ensure!(target.location == Location::Tab, "not_a_tab");
                    let data = small_data(msg)?;
                    let t = self
                        .add_view(key, None, true, None, w, cx)
                        .context("view_not_found")?;
                    if let TabContent::Extension(page) = &mut tab_mut(cx, t).content {
                        page.launch = Some(data);
                    }
                }
            }
            "selection" | "goto_page" | "zoom_in" | "zoom_out" | "zoom_reset" | "next_page"
            | "prev_page"
                if reader =>
            {
                let tab_id = self.nav.reading().context("no_document")?;
                ensure!(
                    msg["document"].as_u64() == Some(tab_id as u64),
                    "stale_document"
                );
                let e = tab(cx, tab_id);
                if op == "selection" {
                    m.respond(id, Ok(json!(e.selection())));
                } else {
                    ensure!(!e.picture().is_some_and(|p| p.editor.active()), "busy");
                    let cmd = match op {
                        "goto_page" => {
                            let page = msg["page"].as_u64().context("invalid_page")?;
                            ensure!(page > 0 && page <= e.page_count() as u64, "invalid_page");
                            Cmd::Jump(page as usize - 1)
                        }
                        "zoom_in" => Cmd::Scale(1.25),
                        "zoom_out" => Cmd::Scale(0.8),
                        "zoom_reset" => Cmd::Zoom(1.),
                        "next_page" => Cmd::Next,
                        _ => Cmd::Prev,
                    };
                    ensure!(self.supports(cmd, cx), "unsupported_or_denied");
                    self.act(cmd, w, cx);
                }
            }
            _ => anyhow::bail!("unsupported_or_denied"),
        }
        Ok(())
    }
}

#[test]
fn chunks_are_binary_bounded_and_seekable() -> Result<()> {
    let file = tempfile::NamedTempFile::new()?;
    std::fs::write(file.path(), [0, 255, 2, 3])?;
    assert_eq!(
        read_chunk(file.path(), 1, 5)?,
        json!({"base64":"/wID","offset":1,"size":4})
    );
    assert!(read_chunk(file.path(), 0, 1048577).is_err());
    assert!(read_chunk(file.path(), 5, 1).is_err());
    let first = read_bytes(file.path(), 1, 2, None)?;
    assert_eq!(first.bytes, [255, 2]);
    assert!(
        read_bytes(file.path(), 4, 1, Some(&first.revision))?
            .bytes
            .is_empty()
    );
    std::fs::write(file.path(), [0, 1, 2])?;
    assert_eq!(
        read_bytes(file.path(), 1, 1, Some(&first.revision))
            .err()
            .unwrap()
            .to_string(),
        "file_changed"
    );
    Ok(())
}

#[test]
fn stamp_tracks_palette_face_and_revision_even_with_one_id() {
    let family = themes().into_iter().next().unwrap();
    let mut t = ResolvedTheme {
        family: &family,
        palette: family.light,
        is_dark: false,
        syntax: [0; 8],
        revision: 1,
    };
    let stamp = ThemeStamp::capture(&t);
    assert!(stamp.matches(&t));
    t.is_dark = true;
    assert!(!stamp.matches(&t));
    t.is_dark = false;
    for i in 0..9 {
        t.palette[i] ^= 1;
        assert!(!stamp.matches(&t));
        t.palette[i] ^= 1;
    }
    t.revision += 1;
    assert!(!stamp.matches(&t));
}
