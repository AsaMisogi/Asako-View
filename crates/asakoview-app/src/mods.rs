//! 目录扫描、Rhai 编译/执行在后台。发布目录快照时一次替换主题与命令，
//! 跨窗口统一刷新；旧命令回到 UI 时必须仍属于同一代、同一标签与同一选区。
use super::*;
use asakoview_core::annotation::{Annotation, Color, Mark};
use asakoview_plugin::Hook;
use asakoview_plugin::{Action, Catalog};
use std::sync::atomic::{AtomicBool, Ordering};
pub struct Running {
    pub plugin: String,
    pub cancel: Arc<AtomicBool>,
}
pub struct Mods {
    pub running: HashMap<usize, Running>,
    serial: usize,
    pending: Vec<(TabId, Hook)>,
    pub catalog: Catalog,
    pub themes: Vec<Swatch>,
    // 命令可跨帧存活，保留只增不改的 ID 表，绝不以本轮扫描的位置代表主题。
    pub theme_ids: Vec<String>,
    pub generation: usize,
    pub loading: bool,
}
impl Default for Mods {
    fn default() -> Self {
        Self {
            running: Default::default(),
            serial: 0,
            pending: vec![],
            catalog: Catalog::default(),
            themes: themes().into(),
            theme_ids: themes().map(|t| t.id).into(),
            generation: 0,
            loading: false,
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
        if let Some(target) = bin.ancestors().find(|p| p.ends_with("target"))
            && let Some(root) = target.parent()
        {
            dirs.push(root.join("plugins"));
        }
    }
    if let Some(path) = user {
        dirs.push(path.join("plugins"));
    }
    dirs
}
fn sync(a: &mut AppState) {
    let mods = &mut a.mods;
    mods.generation += 1;
    mods.themes = themes().into();
    mods.themes.extend(
        mods.catalog
            .themes()
            .map(|t| tokens(&t.id, &t.name, t.colors)),
    );
    for swatch in &mods.themes {
        if !mods.theme_ids.contains(&swatch.id) {
            mods.theme_ids.push(swatch.id.clone());
        }
    }
    if !mods.themes.iter().any(|t| t.id == a.config.theme_id) {
        a.config.theme_id = "paper".into();
    }
}
pub fn reload(cx: &mut App) {
    let a = state(cx);
    if a.safe_mode || a.mods.loading {
        return;
    }
    a.mods.loading = true;
    let user = a.data_dir.clone();
    let disabled = a.config.disabled_plugins.clone();
    let task = cx.background_spawn(async move { Catalog::discover(&roots(user), &disabled) });
    cx.spawn(async move |cx| {
        let mut catalog = task.await;
        cx.update(|cx| {
            let a = state(cx);
            for p in &mut catalog.installed {
                p.plugin.enabled =
                    !p.plugin.pending && !a.config.disabled_plugins.contains(&p.plugin.manifest.id);
            }
            for r in a.mods.running.values() {
                r.cancel.store(true, Ordering::Relaxed);
            }
            a.mods.catalog = catalog;
            a.mods.loading = false;
            let old_theme = a.config.theme_id.clone();
            sync(a);
            if old_theme != a.config.theme_id {
                a.save();
            }
            let pending = std::mem::take(&mut a.mods.pending);
            for h in cx
                .windows()
                .into_iter()
                .filter_map(|h| h.downcast::<WorkspaceWindow>())
            {
                let _ = h.update(cx, |v, w, cx| {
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
pub fn toggle(index: usize, cx: &mut App) {
    let a = state(cx);
    if let Some(item) = a.mods.catalog.installed.get_mut(index) {
        let p = &mut item.plugin;
        if p.pending {
            if let Err(e) =
                std::fs::remove_file(p.directory.join(asakoview_plugin::manifest::PENDING))
            {
                a.settings_error = Some(e.to_string());
                cx.refresh_windows();
                return;
            }
            p.pending = false;
        }
        p.enabled = !p.enabled;
        let disabled = &mut a.config.disabled_plugins;
        disabled.retain(|id| id != &p.manifest.id);
        if !p.enabled {
            for r in a
                .mods
                .running
                .values()
                .filter(|r| r.plugin == p.manifest.id)
            {
                r.cancel.store(true, Ordering::Relaxed);
            }
            disabled.push(p.manifest.id.clone());
        }
        sync(a);
        a.save();
        cx.refresh_windows();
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
        let Some(id) = self.nav.reading() else {
            return self.notify(tr("请先打开文档"), cx);
        };
        self.launch(id, (i, script, entry), None, w, cx);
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
            self.launch(id, (i, script, entry), Some(hook), w, cx);
        }
    }
    fn launch(
        &mut self,
        id: TabId,
        (i, script, entry): (usize, asakoview_plugin::Script, String),
        hook: Option<Hook>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if app(cx).blocked() {
            return;
        }
        let generation = app(cx).mods.generation;
        let e = tab(cx, id);
        let token = selection_token(e);
        let mut ctx = asakoview_plugin::Context {
            doc_title: e.title(),
            doc_path: e
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            selected_text: e.selection(),
            theme_id: prefs(cx).theme_id.clone(),
            view_mode: if e.mode() == ViewMode::Source {
                "source"
            } else {
                "reading"
            }
            .into(),
            data_dir: app(cx)
                .data_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            ..Default::default()
        };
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
        } else if let Some(s) = e.picture() {
            ctx.doc_kind = "image".into();
            ctx.page_count = s.files.len();
            ctx.page_number = s.index + 1;
            ctx.zoom_percent = s.zoom_percent();
        } else if let Some(s) = e.text() {
            let f = s.file.borrow();
            ctx.doc_kind = match f.kind {
                DocumentKind::Markdown => "markdown",
                DocumentKind::Code => "code",
                DocumentKind::Word => "word",
                DocumentKind::Workbook => "excel",
                _ => "text",
            }
            .into();
            ctx.document_text = f.buf.text().into();
            ctx.zoom_percent = s.flow.zoom * 100.;
            ctx.page_count = 1;
            ctx.page_number = 1;
        }
        let page_text = if e.pdf().is_some() && ctx.document_text.is_empty() {
            app(cx)
                .engine
                .as_ref()
                .map(|engine| engine.page_text(doc(cx, id).meta.id, ctx.page_number - 1))
        } else {
            None
        };
        let mods = &mut state(cx).mods;
        mods.serial += 1;
        let serial = mods.serial;
        let cancel = Arc::new(AtomicBool::new(false));
        mods.running.insert(
            serial,
            Running {
                plugin: mods.catalog.installed[i].plugin.manifest.id.clone(),
                cancel: cancel.clone(),
            },
        );
        notify_consoles(cx);
        let task = cx.background_spawn(async move {
            if let Some(rx) = page_text
                && let Ok(Ok(text)) = rx.recv().await
            {
                ctx.document_text = text.text();
            }
            script.run_cancellable(&entry, ctx, cancel)
        });
        // 退出、拆窗、重载或选择变化后，后台回调不能改写另一份文档。
        let handle = w.window_handle().downcast::<WorkspaceWindow>().unwrap();
        cx.spawn(async move |_, cx| {
            let result = task.await;
            let apply = cx.update(|cx| {
                notify_consoles(cx);
                let mods = &mut state(cx).mods;
                let run = mods.running.remove(&serial);
                mods.generation == generation
                    && !app(cx).updates.restarting
                    && run.is_some_and(|r| !r.cancel.load(Ordering::Relaxed))
            });
            if !apply {
                return;
            }
            let _ = handle.update(cx, |this, w, cx| {
                let Some(e) = app(cx).sessions.get(&id) else {
                    return;
                };
                if e.owner != cx.entity_id() || selection_token(e) != token {
                    return;
                }
                let actions = match result {
                    Ok(a) => a,
                    Err(e) => return this.notify(trf!("Mod 执行失败：{e}", [e]), cx),
                };
                for action in actions {
                    if this.nav.reading() != Some(id)
                        && !matches!(
                            action,
                            Action::Toast(_)
                                | Action::Log(_)
                                | Action::SetConfig(..)
                                | Action::SetTheme(_)
                                | Action::OpenFile(_)
                                | Action::OpenUrl(_)
                                | Action::Copy(..)
                        )
                    {
                        continue;
                    }
                    if let Err(err) = this.apply_action(id, action, hook, w, cx) {
                        this.notify(format!("Mod：{err}"), cx);
                        break;
                    }
                }
            });
        })
        .detach();
    }
    fn apply_action(
        &mut self,
        id: TabId,
        action: Action,
        hook: Option<Hook>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        use anyhow::{Context as _, ensure};
        if app(cx).blocked() {
            return Ok(());
        }
        let msg = match action {
            Action::Toast(msg) => msg,
            // 运行时将 Log/print/debug 统一记录在 Installed::script().logs()。
            Action::Log(_) => return Ok(()),
            Action::OpenFile(path) => {
                self.open_files(vec![path.into()], false, w, cx);
                return Ok(());
            }
            Action::OpenUrl(url) => {
                // 仅放行 http/https 链接，避免插件脚本通过 file:// 或自定义协议意外执行本机程序。
                ensure!(
                    url.starts_with("http://") || url.starts_with("https://"),
                    tr("仅支持打开 http 或 https 链接")
                );
                if !app(cx).test {
                    cx.open_url(&url);
                }
                return Ok(());
            }
            Action::ReplaceSelection(_) | Action::InsertText(_) | Action::SetDocumentText(_) => {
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
                    "save" | "save_document" => {
                        if tab(cx, id).text().is_some() {
                            Cmd::SaveText(false)
                        } else {
                            Cmd::SavePdf(false)
                        }
                    }
                    "toggle_mode" | "toggle_view_mode" => Cmd::Mode,
                    "toggle_wrap" => Cmd::Wrap,
                    "open" => Cmd::Open,
                    "zoom_in" => Cmd::Scale(1.25),
                    "zoom_out" => Cmd::Scale(0.8),
                    "zoom_reset" => Cmd::Zoom(1.),
                    "new" | "new_document" => Cmd::NewDraft("md"),
                    "close" => Cmd::Close,
                    "search" => Cmd::Search,
                    "settings" => Cmd::Settings,
                    "undo" => Cmd::Undo(false),
                    "redo" => Cmd::Undo(true),
                    _ => {
                        self.commands(cx)
                            .into_iter()
                            .find(|(c, label, tag, _)| {
                                !matches!(c, Cmd::Run(..))
                                    && (label == &key
                                        || *tag == key
                                        || format!("{c:?}").eq_ignore_ascii_case(&key))
                            })
                            .context(tr("找不到内置命令"))?
                            .0
                    }
                };
                ensure!(
                    !matches!(
                        (hook, command),
                        (Some(Hook::ModeChange), Cmd::Mode)
                            | (Some(Hook::SaveDocument), Cmd::SaveText(_) | Cmd::SavePdf(_))
                    ),
                    tr("钩子不能递归触发自身")
                );
                self.act(command, w, cx);
                return Ok(());
            }
            Action::Copy(text, msg) => {
                if !app(cx).test {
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
                let (page, _) = s.selection.text.as_ref().context(tr("请先选中文字"))?;
                let b = s.selection.lines.first().context(tr("请先选中文字"))?;
                let note = Annotation {
                    id: 0,
                    page: *page,
                    color,
                    mark: Mark::Note {
                        position: (b.x, b.y),
                        text,
                    },
                };
                use annotations::Annotate::*;
                a.notes.commit(s, Highlight(color), None, None)?;
                a.notes.commit(s, Save, None, Some(note))?;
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
type SelectionToken = (ViewMode, u64, usize, usize, Option<(usize, f64, f64)>);
fn selection_token(e: &TabEntry) -> SelectionToken {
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
    if local {
        *next.prefs_mut(scope.as_deref()) = serde_json::from_value(config)?;
    } else {
        next = serde_json::from_value(config)?;
    }
    let c = next.prefs(scope.as_deref());
    ensure!(
        (0.85..=1.4).contains(&c.ui_font_scale)
            && (9.0..=48.).contains(&c.content_font_size)
            && (0.0..=24.).contains(&c.page_gap)
            && (128..=1024).contains(&next.cache_limit_mb),
        tr("配置超出有效范围")
    );
    let previous = std::mem::replace(&mut a.config, next);
    let old = previous.prefs(scope.as_deref());
    if old.fonts != a.config.prefs(scope.as_deref()).fonts {
        a.invalidate_fonts();
    }
    let c = a.config.prefs(scope.as_deref());
    for s in a
        .sessions
        .values_mut()
        .filter(|e| a.routing.scope(e.owner) == scope.as_deref())
        .filter_map(TabEntry::pdf_mut)
    {
        if (old.page_layout, old.scroll_mode, old.spread_order)
            != (c.page_layout, c.scroll_mode, c.spread_order)
        {
            s.arrange(c);
        }
        if old.page_gap != c.page_gap {
            s.gap(c.page_gap);
        }
        if old.dark_invert != c.dark_invert {
            s.invalidate_content();
        }
        s.free_anchor = c.free_zoom_anchor;
    }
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
#[cfg(test)]
mod tests {
    use super::*;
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
        assert_eq!(a.config.theme_id, "paper");
    }
}
