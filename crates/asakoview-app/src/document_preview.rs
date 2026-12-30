//! 文档预览按标签持有，不是扩展槽。每帧以实际画布的裁剪矩形挂载，分栏不要求焦点。
//! 只在文件后台解析通过修订检查后提交页面，快速输入不会向网页泄漏半个旧版本。
use super::*;
use text_view::{strip, tool};
pub(crate) mod resources;
#[cfg(test)]
mod tests;
use resources::{Candidate, Policy, Site};
#[cfg(windows)]
use webhost::{Event, document::DocumentPreview};

#[derive(Default)]
pub(crate) struct Page {
    pub zoom: f64,
    pub enabled: bool,
    pub selected: Option<PathBuf>,
    pub options: Vec<Candidate>,
    pub selecting: bool,
    pub discovering: bool,
    pub computed: Vec<String>,
    pub injected: bool,
    policy: Policy,
    root: Option<PathBuf>,
    loaded: Option<ParseKey>,
    error: Option<&'static str>,
    refresh: bool,
    touched: Option<Instant>,
    blocked: bool,
    serial: u64,
    #[cfg(windows)]
    mount: Option<(DocumentPreview, Site)>,
}
impl Page {
    #[cfg(all(windows, test))]
    pub(crate) fn bounds(&self) -> Option<windows::Win32::Foundation::RECT> {
        self.mount.as_ref()?.0.bounds()
    }
    /// 同时核对本帧裁剪结果与原生子窗口，避免最大化后只更新了 GPUI 布局。
    #[cfg(all(windows, test))]
    pub(crate) fn live_bounds(&self) -> Option<windows::Win32::Foundation::RECT> {
        let rect = self.mount.as_ref()?.0.live_bounds()?;
        (self.bounds() == Some(rect)).then_some(rect)
    }
    #[cfg(all(test, windows))]
    pub(crate) fn captures_fullscreen_escape(&self) -> bool {
        self.mount
            .as_ref()
            .is_some_and(|(host, _)| host.captures_fullscreen_escape())
    }
    #[cfg(all(test, windows))]
    pub(crate) fn focus_for_test(&self) -> anyhow::Result<()> {
        self.mount.as_ref().unwrap().0.focus_for_test()
    }
    #[cfg(all(test, windows))]
    pub(crate) fn focused_for_test(&self) -> bool {
        self.mount
            .as_ref()
            .is_some_and(|(host, _)| host.focused_for_test())
    }
    pub fn zoom(&self) -> f64 {
        if self.zoom == 0. { 1. } else { self.zoom }
    }
    pub fn enabled(&self, rich: RichViewKind) -> bool {
        rich == RichViewKind::Html
            || rich == RichViewKind::Css && self.enabled && self.selected.is_some()
    }
    pub fn detach(&mut self) {
        #[cfg(windows)]
        {
            self.mount = None;
        }
        self.loaded = None;
        self.serial = 0;
        self.error = None;
        self.computed.clear();
        self.injected = false;
    }
    /// 改名不等于用户换了一份关联网页。保留项目根、访问策略、缩放和宿主；
    /// refresh 会让 mount_document 重建 Site，并从旧页面提取滚动比例再导航。
    pub(crate) fn rebind_path(&mut self, key: &Path, new: &Path, document: bool) {
        let mut refresh = document;
        if self.selected.as_deref().is_some_and(|p| file_key(p) == key) {
            self.selected = Some(new.into());
            refresh = true;
        }
        for item in &mut self.options {
            if file_key(&item.path) == key {
                item.path = new.into();
            }
        }
        if refresh {
            self.refresh = true;
            self.loaded = None;
            self.computed.clear();
            self.error = None;
        }
    }
    pub fn select(&mut self, path: PathBuf) {
        self.detach();
        self.selected = Some(path);
        self.selecting = false;
        self.root = None;
        self.policy = Default::default();
        self.enabled = true;
    }
}
fn page(cx: &App, id: TabId) -> &Page {
    &tab(cx, id).text().unwrap().page
}
fn edit_page(cx: &mut App, id: TabId) -> &mut Page {
    &mut tab_mut(cx, id).text_mut().unwrap().page
}

/// 遮挡策略独立于 active：另一个 pane 仍可滚动、填写表单并成为快捷键来源。
fn allowed(visible: bool, reading: bool, enabled: bool, overlay: bool) -> bool {
    visible && reading && enabled && !overlay
}

impl WorkspaceWindow {
    /// 文件菜单和命令面板会临时隐藏、挂起 WebView2。GPUI 的下一帧回调在绘制前执行，
    /// 先让菜单收起并完成一帧布局，再在下一次回调中打开系统打印框，不用定时猜测。
    #[cfg(windows)]
    pub(crate) fn print_html(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = tab(cx, id).text() else { return };
        let key = s.file.borrow().parse_key();
        let serial = s.page.serial;
        cx.notify();
        cx.on_next_frame(w, move |_, w, cx| {
            cx.on_next_frame(w, move |this, _, cx| {
                // 等待期间切签、切视图或重载了文件，均不把请求转给另一份内容。
                if this.nav.reading() != Some(id) || !this.surfaces_visible(cx) {
                    return;
                }
                let Some(s) = app(cx).sessions.get(&id).and_then(TabEntry::text) else {
                    return;
                };
                let p = &s.page;
                if s.mode != ViewMode::Reading
                    || p.serial != serial
                    || s.file.borrow().parse_key() != key
                {
                    return;
                }
                let Some((host, _)) = p
                    .mount
                    .as_ref()
                    .filter(|(h, _)| !p.blocked && p.loaded == Some(key) && h.printable())
                else {
                    this.notify(
                        p.error
                            .unwrap_or_else(|| tr("网页预览尚未就绪，请稍后再试")),
                        cx,
                    );
                    return;
                };
                if let Err(e) = host.show_print_dialog() {
                    this.notify(trf!("打印失败：{}", diagnostics::reason(&e)), cx);
                }
            });
        });
    }

    #[cfg(windows)]
    pub(crate) fn blur_documents(&self, cx: &App) {
        for id in &self.nav.tabs {
            if let Some((host, _)) = app(cx)
                .sessions
                .get(id)
                .and_then(TabEntry::text)
                .and_then(|s| s.page.mount.as_ref())
            {
                host.blur();
            }
        }
    }
    #[cfg(windows)]
    pub(crate) fn hide_documents(&self, w: &Window, cx: &App) {
        for id in &self.nav.tabs {
            if let Some((host, _)) = app(cx)
                .sessions
                .get(id)
                .and_then(TabEntry::text)
                .and_then(|s| s.page.mount.as_ref())
            {
                host.place(w, None);
            }
        }
    }
    pub(crate) fn sync_documents(&self, w: &Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        {
            let mask = !self.surfaces_visible(cx)
                || self.find_open(cx)
                || self.toast.is_some()
                || (tray::hidden(w) && !(cfg!(test) && app(cx).isolated()));
            let owner = cx.entity_id();
            let mut parked = vec![];
            for (&id, e) in &mut state(cx).sessions {
                if e.owner != owner {
                    continue;
                }
                let Some(s) = e.text_mut() else {
                    continue;
                };
                let p = &mut s.page;
                let visible = !self.nav.home
                    && self
                        .split
                        .as_ref()
                        .map_or(self.nav.reading() == Some(id), |split| {
                            split.visible_ids().any(|t| t == id)
                        });
                p.blocked = !allowed(
                    visible,
                    s.mode == ViewMode::Reading,
                    p.enabled(s.file.borrow().rich),
                    mask || p.selecting,
                );
                if let Some((host, _)) = &p.mount
                    && p.blocked
                {
                    host.place(w, None);
                    if !visible {
                        parked.push((p.touched, id));
                    }
                }
            }
            // 两份最近的后台页面可以快速往返；其余释放独占 profile，回到前台按当前源码重建。
            parked.sort_unstable_by(|a, b| b.cmp(a));
            for (_, id) in parked.into_iter().skip(2) {
                edit_page(cx, id).detach();
            }
        }
    }
    fn project_root(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr("项目根目录").into()),
        });
        cx.spawn_in(w, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = prompt.await
                && let Some(root) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    let Some(s) = app(cx).sessions.get(&id).and_then(TabEntry::text) else {
                        return;
                    };
                    let f = s.file.borrow();
                    let file = s.page.selected.as_ref().or(f.path.as_ref());
                    if file.is_none() {
                        drop(f);
                        this.notify(tr("请先保存文件以确定项目根目录"), cx);
                        return;
                    }
                    let valid = file.is_some_and(|p| p.starts_with(&root));
                    drop(f);
                    if !valid {
                        this.notify(tr("项目根目录必须包含网页"), cx);
                        return;
                    }
                    let p = edit_page(cx, id);
                    p.detach();
                    p.root = Some(root);
                    cx.notify();
                });
            }
        })
        .detach();
    }
    pub(crate) fn document_body(
        &mut self,
        id: TabId,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme(cx);
        #[cfg(windows)]
        if !page(cx, id).blocked && page(cx, id).error.is_none() {
            self.mount_document(id, w, cx);
        }
        let p = page(cx, id);
        let zoom = p.zoom();
        let mut bar = strip("preview-controls", t)
            .child(tool(tr("刷新"), false, cx, move |_, _, cx| {
                let p = edit_page(cx, id);
                p.error = None;
                p.refresh = true;
            }))
            .child(tool("−", false, cx, move |v, w, cx| {
                v.focus_pane(id, w, cx);
                v.act(Cmd::Scale(1. / 1.2), w, cx);
            }))
            .child(
                div()
                    .id("web-zoom")
                    .px_1()
                    .cursor_pointer()
                    .child(format!("{:.0}%", zoom * 100.))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.focus_pane(id, w, cx);
                        v.act(Cmd::Zoom(1.), w, cx);
                    })),
            )
            .child(tool("+", false, cx, move |v, w, cx| {
                v.focus_pane(id, w, cx);
                v.act(Cmd::Scale(1.2), w, cx);
            }));
        for (cmd, label) in [
            (Cmd::Fit(true), tr("适应宽度")),
            (Cmd::Fit(false), tr("适应窗口")),
            (Cmd::Zoom(1.), tr("实际大小")),
        ] {
            bar = bar.child(tool(
                label,
                tab(cx, id).zoom_active(cmd),
                cx,
                move |v, w, cx| {
                    v.focus_pane(id, w, cx);
                    v.act(cmd, w, cx);
                },
            ));
        }
        for (script, on, label) in [
            (
                true,
                p.policy.scripts,
                if p.policy.scripts {
                    tr("脚本：开")
                } else {
                    tr("脚本：关")
                },
            ),
            (
                false,
                p.policy.network,
                if p.policy.network {
                    tr("联网：开")
                } else {
                    tr("联网：关")
                },
            ),
        ] {
            bar = bar.child(
                tool(label, on, cx, move |_, _, cx| {
                    // 收回权限直接销毁控制器与临时数据，不能只改下一次请求的 CSP。
                    let p = edit_page(cx, id);
                    p.detach();
                    if script {
                        p.policy.scripts = !on;
                    } else {
                        p.policy.network = !on;
                    }
                })
                .rounded_full()
                .border_1()
                .border_color(if on { t.accent } else { t.line }),
            );
        }
        bar = bar.child(tool(
            tr("项目根目录"),
            p.root.is_some(),
            cx,
            move |v, w, cx| v.project_root(id, w, cx),
        ));
        if let Some(root) = &p.root {
            bar = bar.child(root.display().to_string()).child(tool(
                tr("重置"),
                false,
                cx,
                move |_, _, cx| {
                    let p = edit_page(cx, id);
                    p.detach();
                    p.root = None;
                },
            ));
        }
        let mut body = col()
            .min_w_0()
            .min_h_0()
            .flex_1()
            .size_full()
            .overflow_hidden()
            .when(!self.app_fullscreen(), |d| d.child(bar));
        if p.injected && !self.app_fullscreen() {
            body = body.child(
                div()
                    .px_3()
                    .py_1()
                    .text_size(ui_size(12.))
                    .text_color(t.muted)
                    .child(tr("网页未引用此样式表，已在预览中追加")),
            );
        }
        #[cfg(windows)]
        if let Some((host, _)) = &p.mount
            && !p.blocked
        {
            // 不把纸面明暗当成系统明暗；保持作者媒体查询与打印的原有输入。
            host.sync(
                zoom,
                t.is_dark,
                webhost::document::WebPaper::from_theme(reading_theme(cx)),
            );
            if host.paper_failed() {
                body = body.child(
                    div()
                        .px_3()
                        .text_color(t.muted)
                        .child(tr("此网页无法应用纸面颜色")),
                );
            }
            let fit_width = tab(cx, id).zoom_active(Cmd::Fit(true));
            let host = host.clone();
            let safe = self.web_safe_area(Some(id), cx);
            let mask = self.chrome.tab_overlay_rect.map(|r| r.bounds());
            // WebView 是独立子窗口；给任务条留出空间，后台导出期间仍可滚动正文。
            if self.output.bar_visible() {
                body = body.pb(px(88.));
            }
            return body.child(
                div().flex_1().w_full().min_h_0().bg(t.surface).child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |b, _, w, _| {
                            let b = b.intersect(&w.content_mask().bounds);
                            let covered = mask.is_some_and(|r| {
                                b.right() > r.left()
                                    && b.left() < r.right()
                                    && b.bottom() > r.top()
                                    && b.top() < r.bottom()
                            });
                            host.place_content(w, (!covered).then_some(b), safe);
                            host.fit_width(fit_width, w.scale_factor());
                        },
                    )
                    .size_full(),
                ),
            );
        }
        #[cfg(not(windows))]
        let error = Some(tr("此预览需要 WebView2 运行时，仍可编辑和保存源码"));
        #[cfg(windows)]
        let error = p.error;
        let mut notice = col()
            .flex_1()
            .w_full()
            .items_center()
            .justify_center()
            .gap_2()
            .bg(t.canvas)
            .text_color(t.muted);
        if let Some(error) = error {
            notice = notice.child(panel(t).p_4().child(col().gap_2().child(error).child(tool(
                tr("源码"),
                true,
                cx,
                move |v, w, cx| v.act(Cmd::Mode, w, cx),
            ))));
        } else if !p.blocked {
            notice = notice.child(tr("正在解析…"));
        }
        body.child(notice)
    }
    #[cfg(windows)]
    fn mount_document(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        let s = tab(cx, id).text().unwrap();
        let p = &s.page;
        let f = s.file.borrow();
        let key = f.parse_key();
        if !f.fresh() || (!p.refresh && p.loaded == Some(key)) {
            return;
        }
        let css = f.rich == RichViewKind::Css;
        let snapshot: Arc<[u8]> = Arc::from(f.buf.text().as_bytes());
        let vars = f
            .preview
            .css
            .as_ref()
            .map(|doc| {
                doc.variables
                    .iter()
                    .map(|v| {
                        let rule = &doc.rules[doc.declarations[v.definition].rule];
                        (
                            if rule.property.is_some() {
                                ":root".to_string()
                            } else {
                                f.buf.text()[rule.header.clone()].to_owned()
                            },
                            v.name.clone(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let path = f.path.clone();
        let title = f.title();
        drop(f);
        let p = edit_page(cx, id);
        let refresh = std::mem::take(&mut p.refresh);
        p.loaded = Some(key);
        p.touched = Some(Instant::now());
        if let Some((host, site)) = &mut p.mount
            && !refresh
        {
            if css {
                site.sheet = Some(snapshot);
                p.computed.clear();
            } else {
                site.page = snapshot;
            }
            host.update(site.clone(), vars, css);
            return;
        }
        let page = if css {
            p.selected.clone()
        } else {
            path.clone()
        };

        // 代号不能仅由 TabId 派生：另存和重新解码都会在同一标签替换 Page。
        if p.mount.is_none() {
            use std::sync::atomic::{AtomicU64, Ordering};
            static SERIAL: AtomicU64 = AtomicU64::new(1);
            p.serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        }
        let name = if let Some((_, old)) = &p.mount {
            old.entry
                .host_str()
                .unwrap()
                .split('.')
                .next()
                .unwrap()
                .to_owned()
        } else {
            format!("preview-{}-{id}-{}", std::process::id(), p.serial)
        };
        let site = if let Some(page) = page.as_ref() {
            let root = p
                .root
                .as_deref()
                .or_else(|| page.parent())
                .unwrap_or(Path::new(""));
            Site::new(&name, page, root, path.as_deref().filter(|_| css), p.policy)
        } else {
            Site::draft(&name, &title, p.policy)
        };
        let Ok(mut site) = site else {
            p.detach();
            p.error = Some(tr("项目根目录必须包含网页"));
            return;
        };
        if css {
            // 草稿样式表没有磁盘路径，仅挂载在当前私密来源中。
            if site.css.is_none() {
                site.css = site.entry.join("/__asako_preview__/linked.css").ok();
            }
            let Ok(html) = asakoview_text::load(page.as_deref().unwrap()) else {
                p.detach();
                p.error = Some(tr("无法读取关联网页"));
                return;
            };
            site.page = Arc::from(html.text.as_bytes());
            site.sheet = Some(snapshot);
        } else {
            site.page = snapshot;
        }
        if let Some((host, old)) = &mut p.mount {
            *old = site.clone();
            host.update(site, vars, false);
            return;
        }
        let (tx, rx) = async_channel::unbounded();
        let Ok(host) = DocumentPreview::new(w, site.clone(), tx) else {
            p.error = Some(tr("此预览需要 WebView2 运行时，仍可编辑和保存源码"));
            return;
        };
        host.update(site.clone(), vars, false);
        p.mount = Some((host, site));
        let serial = p.serial;
        // 媒体查询、表单和脚本都可能让计算值改变。只在变量页可见时采样，
        // 用弱标签身份检查退出条件，任务本身不持有控制器或临时目录。
        if css {
            cx.spawn(async move |_, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(420))
                        .await;
                    if !cx.update(|cx| {
                        let Some(s) = app(cx).sessions.get(&id).and_then(TabEntry::text) else {
                            return false;
                        };
                        if s.page.serial != serial {
                            return false;
                        }
                        let Some((host, _)) = &s.page.mount else {
                            return false;
                        };
                        if host.visible() && s.css.showing_vars() {
                            host.computed();
                        }
                        true
                    }) {
                        break;
                    }
                }
            })
            .detach();
        }
        // 回调只投递给最初的窗口和标签；不从网页接收任何命令或任意消息。
        cx.spawn_in(w, async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                if matches!(event, Event::Ready) {
                    cx.background_executor()
                        .timer(Duration::from_millis(70))
                        .await;
                }
                let keep = this
                    .update_in(cx, |v, w, cx| {
                        if !app(cx).sessions.get(&id).is_some_and(|e| {
                            e.owner == cx.entity_id()
                                && e.text().is_some_and(|s| {
                                    s.page.serial == serial && s.page.mount.is_some()
                                })
                        }) {
                            return false;
                        }
                        let fitting = tab(cx, id).zoom_active(Cmd::Fit(true));
                        let p = edit_page(cx, id);
                        let host = &p.mount.as_ref().unwrap().0;
                        match event {
                            Event::Failed(_) => {
                                p.detach();
                                p.error =
                                    Some(tr("此预览需要 WebView2 运行时，仍可编辑和保存源码"));
                                cx.notify();
                                return false;
                            }
                            Event::FitWidth(epoch, z)
                                if fitting && !p.blocked && host.accepts_width(epoch) =>
                            {
                                p.zoom = z;
                                cx.notify();
                            }
                            Event::Ready => {
                                if p.selected.is_some() {
                                    host.computed();
                                }
                                cx.notify();
                            }
                            Event::Message(data) => {
                                if let Ok(values) = serde_json::from_str::<Vec<String>>(&data)
                                    && values != p.computed
                                {
                                    p.computed = values;
                                    cx.notify();
                                }
                            }
                            Event::StyleInjected(injected) => {
                                p.injected = injected;
                                cx.notify();
                            }
                            Event::DocumentFocus if host.visible() && !p.blocked => {
                                v.blur_search(w, cx);
                                v.focus_pane(id, w, cx);
                            }
                            Event::CheckRenameFocus if host.visible() && !p.blocked => {
                                host.check_rename_focus();
                            }
                            Event::CheckEscape(epoch) if host.visible() && !p.blocked => {
                                host.check_escape(epoch);
                            }
                            Event::PageEscape(epoch)
                                if !p.blocked && host.accepts_escape(epoch) =>
                            {
                                if v.nav.reading() == Some(id) && v.surfaces_visible(cx) {
                                    v.act(Cmd::Cancel, w, cx);
                                }
                            }
                            Event::ImmersiveEscape if host.visible() && !p.blocked => {
                                if v.app_fullscreen() || v.frame.bare {
                                    v.act(Cmd::Cancel, w, cx);
                                }
                            }
                            Event::Shortcut(cmd) if host.visible() && !p.blocked => {
                                // 只把键盘命令交给实际发起它的可见分栏，避免保存或打印到另一份文档。
                                host.blur();
                                v.focus_pane(id, w, cx);
                                if v.nav.reading() == Some(id) {
                                    v.act(cmd, w, cx);
                                }
                            }
                            _ => {}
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
    }
}
