//! 只接受清单本地页的消息（来源校验在 webhost）。不向页面注入 HWND、全盘文件 API、
//! eval 或任意脚本函数。Rhai 后端必须由作者在清单单独声明，且按本机脚本授权。
use super::*;
use anyhow::{Context as _, Result, ensure};
use base64::prelude::*;
use std::io::{Read, Seek, SeekFrom};
use webhost::{Event, WebHost};

#[derive(PartialEq)]
pub(super) struct Stamp {
    theme: String,
    language: usize,
    doc: Option<(TabId, usize, usize, ViewMode)>,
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

/// 单次只读用户交给当前标签的文件的一小段；避免在 UI 线程映射、复制整本模型。
fn chunk(path: &Path, offset: u64, length: u64) -> Result<Value> {
    ensure!((1..=1 << 20).contains(&length), "invalid_length");
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    ensure!(offset <= size, "invalid_offset");
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0; length.min(size - offset) as usize];
    file.read_exact(&mut bytes)?;
    Ok(json!({"base64":BASE64_STANDARD.encode(bytes),"size":size,"offset":offset}))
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
        // 目录名不含原始 ID；逐字节编码，避免 Windows 对大小写、尾点或保留设备名的折叠。
        let name: String = p
            .manifest
            .id
            .as_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let profile = a
            .data_dir
            .as_deref()
            .context(tr("系统数据目录不可用"))?
            .join("view-data")
            .join(name);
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
    fn active_surface(&self, slot: Slot, cx: &App) -> bool {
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
                    && !self.opening.visible()
            } else {
                self.main_surface(cx)
                    .is_some_and(|(s, k)| s == slot && k == m.key)
            }
    }
    pub(super) fn update_context(&mut self, slot: Slot, cx: &Cx) {
        let Some(m) = self.extensions.mounts.get_mut(&slot).filter(|m| m.ready) else {
            return;
        };
        let Some((i, _, view)) = app(cx).mods.catalog.view(&m.key) else {
            return;
        };
        let plugin = &app(cx).mods.catalog.installed[i].plugin.manifest;
        let reader = plugin.capabilities.iter().any(|s| s == "reader");
        let doc = self.nav.reading().filter(|_| reader).map(|id| {
            let e = tab(cx, id);
            let page = e
                .pdf()
                .map(|s| {
                    if s.source.active {
                        s.source.current()
                    } else {
                        s.current()
                    }
                })
                .or_else(|| e.picture().map(|p| p.index))
                .unwrap_or(0);
            (id, page + 1, e.page_count().max(1), e.mode())
        });
        let swatch = active_theme(cx, prefs(cx));
        let language = i18n::column();
        if m.context
            .as_ref()
            .is_some_and(|s| s.doc == doc && s.theme == swatch.id && s.language == language)
        {
            return;
        }
        let t = swatch.colors;
        let file = if let Slot::Tab(id) = slot {
            tab(cx, id)
                .path()
                .map(|p| json!({"name":p.file_name().unwrap_or_default().to_string_lossy()}))
        } else {
            None
        };
        let data = json!({
            "type":if m.context.is_none() {"init"}else{"context"},"api":2,
            "view":view.id,"theme":swatch.id,"language":(["zh-CN","zh-TW","en","ja"][language]),"file":file,
            "colors":{"canvas":hex(t.canvas),"chrome":hex(t.chrome),"surface":hex(t.surface),"elevated":hex(t.elevated),
                "line":hex(t.line),"ink":hex(t.ink),"muted":hex(t.muted),"accent":hex(t.accent),"soft":hex(t.soft)},
            "document":doc.map(|(id,page,count,mode)|json!({"id":id,"title":tab(cx,id).title(),"page":page,"count":count,
                "mode":if mode==ViewMode::Source{"source"}else{"reading"}})),
        });
        if let Some(host) = &m.host
            && host.post(&data.to_string()).is_ok()
        {
            m.context = Some(Stamp {
                theme: swatch.id.clone(),
                language,
                doc,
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
        // 原生菜单遮挡、已切走的标签都不能接管阅读器。自己的文件读取可以继续。
        let op = msg["type"].as_str().context("missing_type")?;
        if op != "read" {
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
                    m.tasks.iter().filter(|t| t.strong_count() > 0).count() < 8,
                    "busy"
                );
                let entry = view.handler.clone().context("no_handler")?;
                let req = Request {
                    serial,
                    id: id.to_owned(),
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
            "open_view" => {
                let key = format!(
                    "{}/{}",
                    manifest.id,
                    msg["view"].as_str().context("missing_view")?
                );
                let (i, j, _) = catalog.view(&key).context("view_not_found")?;
                self.act(Cmd::OpenView(i, j), w, cx);
            }
            "selection" | "goto_page" | "zoom_in" | "zoom_out" if reader => {
                let tab_id = self.nav.reading().context("no_document")?;
                ensure!(
                    msg["document"].as_u64() == Some(tab_id as u64),
                    "stale_document"
                );
                let e = tab(cx, tab_id);
                if op == "selection" {
                    m.respond(id, Ok(json!(e.selection())));
                } else {
                    let cmd = match op {
                        "goto_page" => {
                            let page = msg["page"].as_u64().context("invalid_page")?;
                            ensure!(page > 0 && page <= e.page_count() as u64, "invalid_page");
                            Cmd::Jump(page as usize - 1)
                        }
                        "zoom_in" => Cmd::Scale(1.25),
                        _ => Cmd::Scale(0.8),
                    };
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
