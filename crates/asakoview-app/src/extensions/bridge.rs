//! 只接受清单本地页的消息（来源校验在 webhost）。不向页面注入 HWND、全盘文件 API、
//! eval 或任意脚本函数。Rhai 后端必须由作者在清单单独声明，且按本机脚本授权。
use super::*;
use anyhow::{Context as _, Result, ensure};
use asakoview_plugin::read_chunk as chunk;
use webhost::{Event, WebHost};

#[derive(PartialEq)]
pub(super) struct Stamp {
    theme: String,
    language: usize,
    doc: Option<Document>,
    selection_version: u64,
    immersive: bool,
    peer: Option<(usize, u64)>,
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
                Some(DocumentKind::Markdown) => "markdown",
                Some(DocumentKind::Code) => "code",
                Some(DocumentKind::Word) => "word",
                Some(DocumentKind::Workbook) => "excel",
                _ => "text",
            };
            (kind, 0, e.flow().map_or(100., |f| f.zoom * 100.))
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

impl Mount {
    pub(super) fn respond(&self, id: &str, result: Result<Value, String>) {
        if let Some(host) = &self.host {
            let msg = match result {
                Ok(data) => json!({"type":"reply","id":id,"data":data}),
                Err(err) => json!({"type":"reply","id":id,"error":err}),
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
                        if matches!(&event, Event::Shortcut(_)) && !v.active_surface(slot, cx) {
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
                                cx.notify();
                            }
                            Event::Failed(error) => {
                                m.cancel_tasks();
                                m.host = None;
                                m.error = Some(error);
                                m.ready = false;
                                cx.notify();
                                return false;
                            }
                            Event::Shortcut(s) => {
                                if let Some(host) = &m.host {
                                    host.blur();
                                }
                                let cmd = match s {
                                    "ctrl-w" if slot == Slot::Side => {
                                        v.extensions.side = None;
                                        cx.notify();
                                        return true;
                                    }
                                    "ctrl-w" => Cmd::Close,
                                    "ctrl-," => Cmd::Reading,
                                    "ctrl-k" => Cmd::Palette,
                                    "ctrl-o" => Cmd::Open,
                                    "ctrl-t" => Cmd::NewHome,
                                    "ctrl-tab" => Cmd::NextTab(false),
                                    "ctrl-shift-tab" => Cmd::NextTab(true),
                                    "f10" if v.main_surface(cx).is_some() => Cmd::Borderless,
                                    "escape" if v.immersive_view(cx) => Cmd::Cancel,
                                    "escape" if slot == Slot::Side => {
                                        v.extensions.side = None;
                                        cx.notify();
                                        return true;
                                    }
                                    "escape" => {
                                        w.focus(&v.focus, cx);
                                        return true;
                                    }
                                    _ => return true,
                                };
                                v.act(cmd, w, cx);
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
    pub(super) fn active_surface(&self, slot: Slot, cx: &App) -> bool {
        let Some(m) = self.extensions.mounts.get(&slot) else {
            return false;
        };
        self.surfaces_visible(cx)
            && !app(cx).safe_mode
            && app(cx).mods.catalog.view(&m.key).is_some()
            && if slot == Slot::Side {
                self.extensions.side.as_ref() == Some(&m.key)
                    && !self.clean
                    && !self.frame.bare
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
        let immersive = self.immersive_view(cx);
        let swatch = active_theme(cx, prefs(cx));
        let language = i18n::column();
        let old = m.context.as_ref();
        if old.is_some_and(|s| {
            s.doc == doc
                && s.theme == swatch.id
                && s.language == language
                && s.immersive == immersive
                && s.peer == peer_stamp
        }) {
            return;
        }
        let selection_version = old.map_or(1, |s| {
            let token = |d: &Document| (d.id, d.selection);
            s.selection_version + u64::from(s.doc.as_ref().map(token) != doc.as_ref().map(token))
        });
        let t = swatch.colors;
        let file = if let Slot::Tab(id) = slot {
            tab(cx, id)
                .path()
                .map(|p| json!({"name":p.file_name().unwrap_or_default().to_string_lossy()}))
        } else {
            None
        };
        let mut data = json!({
            "type":if old.is_none() {"init"}else{"context"},"api":2,
            "immersive":immersive,
            "peer":peer.map(|p| json!({"view":p.key.split_once('/').unwrap().1,
                "instance":p.serial, "revision":p.revision, "data":p.shared})),
            "view":view.id,"theme":swatch.id,"language":(["zh-CN","zh-TW","en","ja"][language]),"file":file,
            "colors":{"canvas":hex(t.canvas),"chrome":hex(t.chrome),"surface":hex(t.surface),"elevated":hex(t.elevated),
                "line":hex(t.line),"ink":hex(t.ink),"muted":hex(t.muted),"accent":hex(t.accent),"soft":hex(t.soft)},
            "document":doc.as_ref().map(|d|json!({"id":d.id,"kind":d.kind,"title":tab(cx,d.id).title(),
                "page":d.page,"count":d.count,"zoomPercent":d.zoom,"selectionVersion":selection_version,
                "mode":d.selection.0})),
        });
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
            self.extensions.mounts.get_mut(&slot).unwrap().context = Some(Stamp {
                theme: swatch.id.clone(),
                language,
                doc,
                selection_version,
                immersive,
                peer: peer_stamp,
            });
        }
    }

    fn receive(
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
                        task.store(true, Ordering::Relaxed);
                    }
                }
            }
            return Ok(());
        }
        ensure!(
            !app(cx).blocked() && self.closing.is_none() && !app(cx).safe_mode,
            "busy"
        );
        let m = &self.extensions.mounts[&slot];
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
        if !matches!(op, "read" | "share") {
            ensure!(self.active_surface(slot, cx), "inactive");
        }
        match op {
            "read" => {
                ensure!(!m.reading, "busy");
                let path = file.context("no_file")?;
                let offset = msg["offset"].as_u64().context("invalid_offset")?;
                let length = msg["length"].as_u64().context("invalid_length")?;
                self.extensions.mounts.get_mut(&slot).unwrap().reading = true;
                let id = id.to_owned();
                let job = cx.background_spawn(async move {
                    chunk(&path, offset, length).map_err(|e| e.to_string())
                });
                cx.spawn(async move |this, cx| {
                    let result = job.await;
                    let _ = this.update(cx, |v, _| {
                        if let Some(m) = v
                            .extensions
                            .mounts
                            .get_mut(&slot)
                            .filter(|m| m.serial == serial)
                        {
                            m.reading = false;
                            m.respond(&id, result);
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
                let req = Request {
                    serial,
                    id: id.to_owned(),
                    progress: msg["progress"] == true,
                    view: view.id.clone(),
                    data: msg["data"].clone(),
                    path: file.map(|p| p.display().to_string()),
                };
                let script = installed.script().context("no_script")?.clone();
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
        chunk(file.path(), 1, 5)?,
        json!({"base64":"/wID","offset":1,"size":4})
    );
    assert!(chunk(file.path(), 0, 1048577).is_err());
    assert!(chunk(file.path(), 5, 1).is_err());
    Ok(())
}
