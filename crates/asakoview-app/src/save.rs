//! 退出是两阶段操作：先取得每个「最后视图」的许可，再一次性移除。
//! 许可只适用于被询问的修订。另一窗口继续编辑，必须重新确认。
use super::*;
use asakoview_text::{FileFormat, SyntaxLang, TextEncoding};
use std::rc::Rc;
/// 路径和用户确认时的版本一起传递。None 是「只许新建」，不是「到写入时再看」。
pub struct Destination {
    pub path: PathBuf,
    pub baseline: Option<storage::Version>,
}
impl Destination {
    pub fn picked(path: PathBuf, appended: bool) -> std::io::Result<Self> {
        let baseline = if appended {
            None
        } else {
            storage::version(&path)?
        };
        Ok(Self { path, baseline })
    }
}

/// 比较键负责常规路径，真实路径再挡住目录联接、符号链接和 .. 别名。
pub fn same_original(old: &Path, new: &Path) -> bool {
    file_key(old) == file_key(new)
        || std::fs::canonicalize(new).is_ok_and(|target| {
            std::fs::canonicalize(old).is_ok_and(|source| file_key(&source) == file_key(&target))
        })
}

pub fn failure(e: &anyhow::Error) -> String {
    if e.is::<FileIssue>() || e.is::<asakoview_office::WriteIssue>() {
        let mut reason = diagnostics::reason(e);
        if let Some(copy) = e.downcast_ref::<storage::Changed>() {
            reason.push_str(" · ");
            reason.push_str(&trf!("临时副本：{}", copy.0.display()));
        }
        return reason;
    }
    if let Some(p) = e
        .downcast_ref::<storage::Changed>()
        .map(|v| &v.0)
        .or_else(|| e.downcast_ref::<asakoview_office::Changed>().map(|v| &v.0))
    {
        let path = p.display();
        trf!(
            "目标文件已变化，未覆盖。请按 Ctrl+Shift+S 另存为。临时副本：{path}",
            [path]
        )
    } else {
        let e = if let Some(io) = e.root_cause().downcast_ref::<std::io::Error>()
            && (io.kind() == std::io::ErrorKind::PermissionDenied
                || matches!(io.raw_os_error(), Some(32 | 33)))
        {
            let reason = diagnostics::reason(&FileIssue::WriteDenied.into());
            match io.raw_os_error() {
                Some(code) => format!("{reason} (OS {code})"),
                None => reason,
            }
        } else {
            diagnostics::reason(e)
        };
        trf!("保存失败：{e:#}", [e])
    }
}
pub enum Target {
    FinishPdf(DocumentId),
    Tabs(Vec<TabId>),
    Window,
    Quit,
    Update,
}
impl Target {
    fn exits_app(&self, windows: usize) -> bool {
        matches!(self, Self::Quit | Self::Update) || matches!(self, Self::Window) && windows == 1
    }
}

fn owner_window(owner: gpui::EntityId, cx: &App) -> Option<gpui::WindowHandle<WorkspaceWindow>> {
    cx.windows()
        .into_iter()
        .filter_map(|h| h.downcast::<WorkspaceWindow>())
        .find(|h| h.entity(cx).is_ok_and(|v| v.entity_id() == owner))
}

// 快照用强引用固定共享对象身份，不能只比较标题、路径或标签号。
enum Question {
    Text(SharedFile, u64, FileFormat),
    Picture(Arc<Vec<PathBuf>>, u64),
    Note(DocumentId, u64),
    Pdf(DocumentId, u64),
    Sidecar(u64),
}
impl Question {
    fn capture(id: TabId, a: &AppState) -> Option<Self> {
        let entry = a.sessions.get(&id)?;
        if let Some(s) = entry.text() {
            let f = s.file.borrow();
            return Some(Self::Text(
                s.file.clone(),
                f.buf.revision(),
                f.format.clone(),
            ));
        }
        if let Some(s) = entry.picture() {
            return Some(Self::Picture(s.files.clone(), s.editor.revision()));
        }
        let s = entry.pdf()?;
        if let Some(d) = &s.note_draft {
            return Some(Self::Note(s.meta.id, d.revision));
        }
        Some(Self::Pdf(
            s.meta.id,
            a.notes.edits.get(&s.meta.id)?.revision,
        ))
    }
    fn current(&self, id: TabId, a: &AppState) -> bool {
        match (self, Self::capture(id, a)) {
            (Self::Text(f, v, k), Some(Self::Text(g, w, j))) => {
                Rc::ptr_eq(f, &g) && *v == w && *k == j
            }
            (Self::Picture(f, v), Some(Self::Picture(g, w))) => Arc::ptr_eq(f, &g) && *v == w,
            (Self::Pdf(d, v), Some(Self::Pdf(e, w)))
            | (Self::Note(d, v), Some(Self::Note(e, w))) => *d == e && *v == w,
            (Self::Sidecar(v), _) => *v == a.notes.queued,
            _ => false,
        }
    }
}
pub struct ClosePlan {
    question: Option<Question>,
    pdf: Vec<(DocumentId, u64)>,
    notes: Vec<(TabId, u64)>,
    target: Target,
    pictures: Vec<(TabId, Arc<Vec<PathBuf>>, u64)>,
    discarded: Vec<(SharedFile, u64, FileFormat)>,
    ask: TabId,
    busy: bool,
    local_error: Option<String>,
    // 导出/放弃只对当时的代次有效；别窗再落笔必须重新确认。
    approved: Option<u64>,
    flow_approved: Option<u64>,
}
impl ClosePlan {
    fn next(&self, nav: &Navigation, a: &AppState) -> Option<TabId> {
        let mut ids = match &self.target {
            Target::FinishPdf(book) => a
                .sessions
                .iter()
                .filter_map(|(&id, e)| e.pdf().filter(|s| s.meta.id == *book).map(|_| id))
                .collect(),
            Target::Quit | Target::Update => a.sessions.keys().copied().collect(),
            Target::Window => nav.tabs.clone(),
            Target::Tabs(ids) => ids.clone(),
        };
        ids.sort_unstable();
        ids.iter().copied().find(|id| {
            if let Some(s) = a.sessions.get(id).and_then(TabEntry::pdf) {
                if let Some(d) = &s.note_draft {
                    return !self.notes.contains(&(*id, d.revision));
                }
                let book = s.meta.id;
                return a.notes.edits.get(&book).is_some_and(|e| {
                    (e.busy() || e.dirty() && !self.pdf.contains(&(book, e.revision)))
                        && !a.sessions.iter().any(|(other, t)| {
                            !ids.contains(other) && t.pdf().is_some_and(|p| p.meta.id == book)
                        })
                });
            }
            if let Some(s) = a.sessions.get(id).and_then(TabEntry::picture) {
                // 导出中不可关闭；同一修订已经确认丢弃才可越过这一步。
                return s.editor.busy()
                    || (s.editor.dirty()
                        && !self.pictures.iter().any(|(i, f, r)| {
                            i == id && Arc::ptr_eq(f, &s.files) && *r == s.editor.revision()
                        }));
            }
            let Some(s) = a.sessions.get(id).and_then(TabEntry::text) else {
                return false;
            };
            let f = s.file.borrow();
            (f.is_dirty() || f.saving)
                && !self.discarded.iter().any(|(file, rev, format)| {
                    Rc::ptr_eq(file, &s.file)
                        && *rev == f.buf.revision()
                        && *format == f.format
                        && !f.saving
                })
                && !a.sessions.iter().any(|(other, e)| {
                    !ids.contains(other) && e.text().is_some_and(|t| Rc::ptr_eq(&t.file, &s.file))
                })
        })
    }
}
impl WorkspaceWindow {
    pub(crate) fn resume_pdf_close(
        &mut self,
        book: DocumentId,
        next: DocumentId,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(p) = &mut self.closing
            && p.busy
            && matches!(p.question,Some(Question::Pdf(d,_)) if d==book)
        {
            if matches!(p.target, Target::FinishPdf(_)) {
                p.target = Target::FinishPdf(next)
            }
            self.advance_close(w, cx);
        }
    }
    pub fn close_plan(&mut self, target: Target, w: &mut Window, cx: &mut Context<Self>) {
        if app(cx).blocked() {
            return;
        }
        if self.closing.is_some() {
            return;
        }
        // 系统关闭、托盘退出也可能早于最后一个 MouseUp。
        self.finish_ink(cx);
        self.cancel_tab_drag(cx);
        self.closing = Some(ClosePlan {
            pdf: vec![],
            notes: vec![],
            question: None,
            pictures: vec![],
            target,
            discarded: vec![],
            ask: 0,
            local_error: None,
            approved: None,
            flow_approved: None,
            busy: false,
        });
        self.advance_close(w, cx);
    }
    pub(crate) fn advance_close(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if app(cx).blocked() {
            return;
        }
        let Some(mut plan) = self.closing.take() else {
            return;
        };
        // 只阻止将被关闭的草稿；其它窗口新写入的标注仍由同一屏障排空。
        let affected = |id: &TabId| match &plan.target {
            Target::FinishPdf(_) => false,
            Target::Tabs(ids) => ids.contains(id),
            Target::Window => self.nav.tabs.contains(id),
            Target::Quit | Target::Update => true,
        };
        if let Some((&id, _)) = app(cx)
            .sessions
            .iter()
            .find(|(id, e)| affected(id) && e.flow_dirty())
        {
            if !self.nav.tabs.contains(&id)
                && let Some(other) = owner_window(app(cx).sessions[&id].owner, cx)
            {
                let _ = other.update(cx, |v, w, cx| {
                    w.activate_window();
                    v.protect_flow(id, w, cx)
                });
                return;
            }
            return self.protect_flow(id, w, cx);
        }
        // 只有真实退出可由用户明确接受已同步的救援副本；新一笔会让旧授权失效。
        let rev = app(cx).flow_writer.revision.get();
        if !matches!(plan.target, Target::FinishPdf(_))
            && plan.flow_approved != Some(rev)
            && let Err(e) = app(cx).flow_writer.flush()
        {
            let mut exit = plan.target.exits_app(reader_count(cx));
            #[cfg(windows)]
            if matches!(plan.target, Target::Window) && tray::will_hide(cx, true) {
                exit = false;
            }
            if !exit
                || !e
                    .downcast_ref::<flow_notes::Failure>()
                    .is_some_and(|f| f.rescued)
            {
                return self.notify(e.to_string(), cx);
            }
            let answer = w.prompt(
                gpui::PromptLevel::Warning,
                tr("本地标注未保存"),
                Some(&e.to_string()),
                &[tr("取消"), tr("保留救援副本并退出")],
                cx,
            );
            cx.spawn_in(w, async move |this, cx| {
                if matches!(answer.await, Ok(1)) {
                    let _ = this.update_in(cx, |v, w, cx| {
                        if v.closing.is_none() {
                            plan.flow_approved = Some(rev);
                            v.closing = Some(plan);
                            v.advance_close(w, cx);
                        }
                    });
                }
            })
            .detach();
            return;
        }
        // 另一窗可能在确认期间开始写回；每次推进都重新判断，侧车脏点不参与。
        if app(cx).notes.busy() && plan.target.exits_app(reader_count(cx)) {
            return self.notify(tr(annotations::WRITING), cx);
        }
        if let Some(id) = plan.next(&self.nav, app(cx)) {
            // 小幅无边框图片的窗口可能窄于保存确认框，先恢复普通窗口。
            self.frame.bare = false;
            self.drag = None;
            self.modal = Modal::None;
            self.font_picker = None;
            plan.ask = id;
            plan.question = Question::capture(id, app(cx));
            if let Some(Question::Pdf(book, _)) = plan.question
                && app(cx).notes.edits[&book].busy()
            {
                return self.notify(tr("请等待文件保存完成"), cx);
            }
            plan.busy = false;
            self.closing = Some(plan);
            cx.notify();
            return;
        }
        let mut exiting = plan.target.exits_app(reader_count(cx));
        #[cfg(windows)]
        if matches!(plan.target, Target::Window) && tray::will_hide(cx, true) {
            exiting = false;
        }
        if exiting {
            if !app(cx).writing.is_empty() {
                return self.notify(tr("请等待文件保存完成"), cx);
            }
            let update = matches!(plan.target, Target::Update);
            if update {
                // 到这里所有草稿都已逐项确认。在第一次 await 之前关闭入口，
                // 包括可在嵌套消息泵中被同步调用的 WM_COPYDATA。
                state(cx).restart_gate(true);
            }
            if app(cx).notes.unpersisted() && plan.approved != Some(app(cx).notes.queued) {
                state(cx).draining_notes = true;
                plan.question = Some(Question::Sidecar(app(cx).notes.queued));
                let drain = state(cx).notes.pause();
                let task = cx.background_spawn(async move { drain() });
                cx.refresh_windows();
                let handle = w.window_handle();
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    cx.update(|cx| {
                        let a = state(cx);
                        a.draining_notes = false;
                        a.notes.write_error = result.as_ref().err().map(|e| format!("{e:#}"));
                        a.resume_notes();
                        if update {
                            if result.is_err() {
                                a.restart_gate(false);
                            } else {
                                a.notes.freeze(true);
                            }
                        }
                        annotations::observe_writes(cx);
                        cx.refresh_windows();
                    });
                    // 写者恢复不依赖发起窗口的存活。成功时直接交给助手准备，
                    // 不在排空与 UAC 之间短暂解锁，也不让旧的成功授权适用于新笔画。
                    let resumed = handle.update(cx, |_, w, cx| {
                        this.update(cx, |this, cx| {
                            if let Err(e) = result {
                                this.frame.bare = false;
                                this.modal = Modal::None;
                                plan.busy = false;
                                plan.local_error = Some(format!("{e:#}"));
                                this.closing = Some(plan);
                                cx.notify();
                            } else if update {
                                this.apply_update(w, cx);
                            } else {
                                this.closing = Some(plan);
                                this.advance_close(w, cx);
                            }
                        })
                    });
                    if update && !matches!(resumed, Ok(Ok(()))) {
                        cx.update(|cx| {
                            state(cx).restart_gate(false);
                            cx.refresh_windows();
                        });
                    }
                })
                .detach();
                return;
            }
        }
        // 保存询问全部通过后才采样；取消关闭不改变持久化位置。
        if matches!(plan.target, Target::Window | Target::Quit | Target::Update) {
            self.sample_bounds(w);
        }
        match plan.target {
            Target::FinishPdf(book) => self.finish_pdf_edit(book, w, cx),
            Target::Quit => cx.quit(),
            Target::Update => self.apply_update(w, cx),
            Target::Window => {
                self.opening.cancel_all();
                let last = reader_count(cx) == 1;
                let snapshot = self.session_snapshot(true, cx);
                state(cx).record_closing_windows(vec![snapshot], last);
                #[cfg(windows)]
                if tray::will_hide(cx, true) {
                    // 关闭不同于最小化：先通过保存检查，再释放标签及进行中的异步加载。
                    self.load_epoch += 1;
                    self.pending.clear();
                    self.retry_books.clear();
                    self.loading = 0;
                    self.opening.dismiss(w, cx);
                    self.modal = Modal::None;
                    self.font_picker = None;
                    for id in self.nav.tabs.clone() {
                        self.remove_confirmed(id, false, w, cx);
                    }
                    state(cx).restoring.remove(&self.entity_id);
                    state(cx).routing.closed(w.window_handle().window_id());
                    self.nav.groups.undo = None;
                    self.tab_ui = Default::default();
                    self.strip = Default::default();
                    self.parked = true;
                    self.hide_extensions(w);
                    if tray::hide(w, cx, true) {
                        return;
                    }
                    // 托盘不可用时，原本的驻留可能退化为真退出，不能绕开最后一笔检查。
                    self.parked = false;
                    if last && app(cx).notes.unpersisted() {
                        return self.close_plan(Target::Quit, w, cx);
                    }
                }
                if last {
                    // 设置不是驻留窗口；停用托盘后关闭最后一扇阅读窗仍应真正退出。
                    for h in cx
                        .windows()
                        .into_iter()
                        .filter_map(|h| h.downcast::<SettingsHost>())
                    {
                        let _ = h.update(cx, |_, w, _| w.remove_window());
                    }
                }
                w.remove_window()
            }
            Target::Tabs(ids) => {
                for id in ids {
                    self.remove_confirmed(id, false, w, cx);
                }
            }
        }
    }
    /// 鼠标和键盘共用校验；只有明确点击丢弃才传入 false。
    /// 关闭确认会盖住备注框；取消时仍按所属标签恢复，不能让用户误以为内容丢了。
    pub(crate) fn cancel_close(&mut self, cx: &mut Context<Self>) {
        self.closing = None;
        if let Some(id) = self.nav.reading() {
            self.restore_note(id, cx)
        }
        cx.notify();
    }
    pub fn confirm_close(&mut self, keep: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(plan) = &mut self.closing else {
            return;
        };
        if plan.busy {
            return;
        }
        if !plan
            .question
            .as_ref()
            .is_some_and(|q| q.current(plan.ask, app(cx)))
            || plan.local_error.is_none() && plan.next(&self.nav, app(cx)) != Some(plan.ask)
        {
            plan.local_error = None;
            return self.advance_close(w, cx);
        }
        if plan.local_error.take().is_some() {
            if !keep {
                plan.approved = Some(app(cx).notes.queued);
            }
            return self.advance_close(w, cx);
        }
        let id = plan.ask;
        if let Some(Question::Note(_, rev)) = plan.question {
            if keep {
                if let Err(e) = annotations::save_note(id, cx) {
                    self.closing = None;
                    if self.nav.reading() == Some(id) {
                        self.restore_note(id, cx)
                    }
                    return self.notify(trf!("标注未保存：{e:#}", [e]), cx);
                }
            } else {
                plan.notes.push((id, rev));
            }
            return self.advance_close(w, cx);
        }
        if let Some(Question::Pdf(book, rev)) = plan.question {
            // 另一窗口可能在弹窗期间开始导出：即使修订号没变也不能关掉它。
            if app(cx).notes.edits[&book].busy() {
                return self.advance_close(w, cx);
            }
            if keep {
                plan.busy = true;
                return self.commit_pdf_edit(book, w, cx);
            }
            plan.pdf.push((book, rev));
            return self.advance_close(w, cx);
        }
        if let Some(entry) = app(cx).sessions.get(&id) {
            if let Some(s) = entry.picture() {
                if s.editor.busy() {
                    return;
                }
                if keep {
                    let owner = entry.owner;
                    self.closing = None;
                    cx.notify();
                    if self.nav.tabs.contains(&id) {
                        self.activate(id, w, cx);
                    } else if let Some(handle) = owner_window(owner, cx) {
                        let _ = handle.update(cx, |target, other, cx| {
                            target.activate(id, other, cx);
                            other.focus(&target.focus, cx);
                            if !app(cx).isolated() {
                                #[cfg(windows)]
                                tray::reveal(other);
                                other.activate_window();
                            }
                        });
                    }
                    return;
                }
                plan.pictures
                    .push((id, s.files.clone(), s.editor.revision()));
            } else if let Some(s) = entry.text() {
                if s.file.borrow().saving {
                    return;
                }
                if keep {
                    plan.busy = true;
                    let copy = {
                        let f = s.file.borrow();
                        f.block.is_some() && f.format.lossy
                    };
                    cx.notify();
                    return self.save_text(id, copy, w, cx);
                }
                let file = s.file.borrow();
                plan.discarded
                    .push((s.file.clone(), file.buf.revision(), file.format.clone()));
            }
        }
        self.advance_close(w, cx);
    }
    fn export_local(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(plan) = self.closing.as_mut() else {
            return;
        };
        if plan.busy {
            return;
        }
        plan.busy = true;
        if !plan
            .question
            .as_ref()
            .is_some_and(|q| q.current(plan.ask, app(cx)))
        {
            plan.busy = false;
            plan.local_error = None;
            return self.advance_close(w, cx);
        }
        let generation = app(cx).notes.queued;
        let snapshot = app(cx).notes.export_snapshot();
        let picker = cx.prompt_for_new_path(Path::new("."), Some("AsakoView-notes.toml"));
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let result = async {
                let Some(path) = picker.await?? else {
                    return Ok::<_, anyhow::Error>(false);
                };
                cx.background_spawn(async move {
                    // 导出的是独立救援副本，不能覆盖活动侧车或另一份文件。
                    let mut tmp =
                        tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
                    use std::io::Write;
                    tmp.write_all(toml::to_string_pretty(&snapshot)?.as_bytes())?;
                    tmp.as_file().sync_all()?;
                    tmp.persist_noclobber(path)?;
                    Ok::<_, anyhow::Error>(true)
                })
                .await
            }
            .await;
            let _ = this.update_in(cx, |this, w, cx| {
                let Some(plan) = this
                    .closing
                    .as_mut()
                    .filter(|p| p.local_error.is_some() && p.busy)
                else {
                    return;
                };
                plan.busy = false;
                match result {
                    Ok(true) => {
                        plan.approved = Some(generation);
                        plan.local_error = None;
                        this.advance_close(w, cx);
                    }
                    Ok(false) => cx.notify(),
                    Err(e) => {
                        plan.local_error = Some(trf!("导出失败，请选用新文件名：{e}", [e]));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
    pub fn confirm_layer(&self, root: Div, cx: &Context<Self>) -> Div {
        let Some(plan) = &self.closing else {
            return root;
        };
        let id = plan.ask;
        let t = theme(cx);
        let file = app(cx)
            .sessions
            .get(&id)
            .and_then(TabEntry::text)
            .map(|s| s.file.clone());
        let entry = app(cx).sessions.get(&id);
        let image = entry.and_then(TabEntry::picture);
        let name = entry.map(TabEntry::title).unwrap_or_default();
        let busy = plan.busy
            || file.as_ref().is_some_and(|f| f.borrow().saving)
            || image.is_some_and(|s| s.editor.busy());
        let mut actions = row().mt_5().gap_2();
        let local = plan.local_error.is_some();
        let labels = if local {
            vec![tr("放弃"), tr("取消"), tr("重试"), tr("导出")]
        } else if image.is_some() {
            vec![tr("丢弃编辑"), tr("取消"), tr("继续编辑")]
        } else {
            let copy = file.as_ref().is_some_and(|f| {
                let f = f.borrow();
                f.format.lossy && f.block.is_some()
            });
            vec![
                tr("放弃"),
                tr("取消"),
                if copy {
                    tr("另存此段…")
                } else {
                    tr("保存")
                },
            ]
        };
        for (n, label) in labels.into_iter().enumerate() {
            if n == 1 {
                actions = actions.child(div().flex_1());
            }
            let disabled = busy && (local || n != 1);
            actions = actions.child(
                row()
                    .id(("confirm-save", n))
                    .justify_center()
                    .h(px(34.))
                    .px_4()
                    .rounded(px(9.))
                    .bg(if n == 2 { t.accent } else { t.chrome })
                    .text_color(if n == 2 { t.on_accent() } else { t.ink })
                    .when(disabled, |b| b.opacity(0.4))
                    .when(!disabled, |b| {
                        b.cursor_pointer()
                            .hover(|s| s.opacity(0.78))
                            .active(|s| s.opacity(0.60))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                if n == 3 {
                                    return this.export_local(w, cx);
                                }
                                if n == 1 {
                                    this.cancel_close(cx);
                                    return;
                                }
                                if this.closing.as_ref().is_some_and(|p| p.ask == id) {
                                    this.confirm_close(n == 2, w, cx);
                                }
                            }))
                    })
                    .child(label),
            );
        }
        root.child(
            row()
                .absolute()
                .inset_0()
                .occlude()
                .justify_center()
                .bg(rgba(0x0e141b55))
                .child(
                    panel(t)
                        .w(px(414.))
                        .p_5()
                        .gap_2()
                        .shadow_lg()
                        .child(
                            row()
                                .gap_2()
                                .text_color(t.accent)
                                .child(icon("save", 17.))
                                .child(if local {
                                    tr("本地标注未保存")
                                } else if matches!(plan.question, Some(Question::Note(..))) {
                                    tr("未保存的 PDF 备注")
                                } else if image.is_some() {
                                    tr("还有未导出的图片编辑")
                                } else {
                                    tr("未保存的更改")
                                }),
                        )
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(ui_size(17.))
                                .truncate()
                                .child(if local {
                                    tr("退出前请重试或导出标注副本").to_owned()
                                } else if image.is_some() {
                                    name
                                } else {
                                    trf!("保存对「{name}」的修改？", [name])
                                }),
                        )
                        .when_some(
                            entry.and_then(TabEntry::path).filter(|_| !local),
                            |d, path| {
                                d.child(
                                    div().text_size(ui_size(12.)).text_color(t.muted).child(
                                        path.parent().unwrap_or(&path).display().to_string(),
                                    ),
                                )
                            },
                        )
                        .child(div().text_color(t.muted).child(if busy {
                            tr("正在保存…")
                        } else if local {
                            tr("放弃后，未落盘的标注将丢失。")
                        } else if image.is_some_and(|s| s.editor.unfinished_batch()) {
                            tr("批量导出尚未完成。已成功的文件会保留，可返回重试未完成项。")
                        } else if image.is_some() {
                            tr("尚未导出的编辑将丢失。继续编辑后可导出副本。")
                        } else {
                            tr("如果不保存，上次保存后的修改将会丢失。")
                        }))
                        .when_some(plan.local_error.clone(), |v, msg| {
                            v.child(div().text_color(t.muted).child(msg))
                        })
                        .child(actions),
                ),
        )
    }
    pub(crate) fn save_error(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.closing = None;
        self.notify(msg, cx);
    }
    /// 路径选择、版本检查可能在派发写盘任务前失败，也必须回到同一份文件状态。
    fn text_save_error(
        &mut self,
        file: &SharedFile,
        export: Option<TextEncoding>,
        msg: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        let msg = msg.into();
        if export.is_none() {
            file.borrow_mut().save_failure = Some(msg.clone());
            text_editor::notify_file(file, cx);
        }
        self.save_error(msg, cx);
    }
    pub fn save_text(&mut self, id: TabId, copy: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.save_as(id, copy, None, w, cx)
    }
    // 普通「另存为」会切换当前路径；指定编码导出只写副本，不推进原缓冲保存点。
    pub fn save_as(
        &mut self,
        id: TabId,
        copy: bool,
        export: Option<TextEncoding>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(file) = app(cx)
            .sessions
            .get(&id)
            .and_then(TabEntry::text)
            .map(|s| s.file.clone())
        else {
            return;
        };
        if file.borrow().native_ebook() {
            return;
        }
        let path = file.borrow().path.clone();
        if file.borrow().saving {
            if !copy {
                file.borrow_mut().queued = true;
            } else {
                self.save_error(tr("请等本次保存结束再另存为"), cx);
            }
            return;
        }
        let legacy = path
            .as_deref()
            .is_some_and(asakoview_office::OfficeFile::legacy);
        if !copy
            && !legacy
            && let Some(path) = path
        {
            let stamp = file.borrow().stamp;
            let baseline = match stamp {
                Some(s) => Some(s.version()),
                None => match storage::version(&path) {
                    Ok(v) => v,
                    Err(e) => return self.text_save_error(&file, export, failure(&e.into()), cx),
                },
            };
            return self.write_text(id, file, Destination { path, baseline }, None, w, cx);
        }
        let dir = path
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or(Path::new("."));
        let mut name = file.borrow().title();
        if legacy {
            name.push('x');
        }
        if export.is_some() || file.borrow().format.lossy {
            name.insert_str(name.rfind('.').unwrap_or(name.len()), tr(" - 副本"));
        }
        let picker = cx.prompt_for_new_path(dir, Some(&name));
        cx.spawn_in(w, async move |this, cx| {
            let result = picker.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update_in(cx, |this, w, cx| match result {
                Ok(Some(mut path)) => {
                    let appended =
                        path.extension().is_none() && DocumentKind::from_path(&path).is_none();
                    if appended {
                        let suggested = file.borrow().title();
                        let ext = match file.borrow().kind {
                            DocumentKind::Word => "docx",
                            DocumentKind::Workbook => "xlsx",
                            _ => suggested.rsplit_once('.').map_or("txt", |(_, ext)| ext),
                        };
                        path.set_extension(ext);
                        if path.try_exists().unwrap_or(true) {
                            return this.text_save_error(
                                &file,
                                export,
                                tr("同名文件已存在，请指定完整文件名"),
                                cx,
                            );
                        }
                    }
                    if let Some(plan) = &this.closing
                        && plan.ask == id
                        && !plan
                            .question
                            .as_ref()
                            .is_some_and(|q| q.current(id, app(cx)))
                    {
                        return this.advance_close(w, cx);
                    }
                    match Destination::picked(path, appended) {
                        Ok(target) => this.write_text(id, file, target, export, w, cx),
                        Err(e) => this.text_save_error(&file, export, failure(&e.into()), cx),
                    }
                }
                Ok(None) => {
                    this.closing = None;
                    cx.notify();
                }
                Err(e) => this.text_save_error(&file, export, trf!("另存为失败：{e}", [e]), cx),
            });
        })
        .detach();
    }
    pub fn write_text(
        &mut self,
        id: TabId,
        file: SharedFile,
        Destination { path, baseline }: Destination,
        export: Option<TextEncoding>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if app(cx).blocked() || file.borrow().native_ebook() {
            return;
        }
        let key = file_key(&path);
        if !app(cx)
            .sessions
            .get(&id)
            .and_then(TabEntry::text)
            .is_some_and(|s| Rc::ptr_eq(&s.file, &file))
        {
            return self.save_error(tr("原标签已关闭"), cx);
        }
        let dest = DocumentKind::from_path(&path);
        if file.borrow().office.is_some() {
            if dest != Some(file.borrow().kind)
                || export.is_some()
                || asakoview_office::OfficeFile::legacy(&path)
            {
                return self.save_error(tr("Word 请另存为 .docx，Excel 请另存为 .xlsx"), cx);
            }
        } else if !(dest.is_some_and(|k| k.capabilities().text_encoding)
            || dest.is_none()
                && file.borrow().kind == DocumentKind::PlainText
                && (file.borrow().key == key || !path.exists()))
        {
            return self.text_save_error(
                &file,
                export,
                tr("请选择受支持的文本扩展名，不能用纯文本覆盖其他文档"),
                cx,
            );
        }
        if app(cx).shared(&key).is_some_and(|s| !Rc::ptr_eq(&file, &s))
            || app(cx).writing.contains(&key)
            || file.borrow().saving
        {
            return self.text_save_error(&file, export, tr("另一个文档正在使用这个路径"), cx);
        }
        let mut f = file.borrow_mut();
        if let RichViewKind::Delimited(old) = f.rich
            && let RichViewKind::Delimited(new) = RichViewKind::classify(&path, f.kind, false)
            && old != new
        {
            self.notify(tr("仅更改扩展名，保留原分隔符和内容"), cx);
        }
        let original = (export.is_some() || f.format.lossy)
            && f.path
                .as_deref()
                .is_some_and(|old| same_original(old, &path));
        let format = if let Some(encoding) = export {
            if original {
                return self.save_error(tr("副本不能覆盖原文件，请选择其他路径"), cx);
            }
            FileFormat {
                encoding,
                lossy: false,
                ..f.format.clone()
            }
        } else if f.format.lossy {
            if original {
                return self
                    .save_error(tr("原文解码有损，请用 Ctrl+Shift+S 另存为 UTF-8 副本"), cx);
            }
            FileFormat::default()
        } else {
            f.format.clone()
        };
        // 选回原文件时仍以打开时的版本为准，不能覆盖其他程序刚修改的内容。
        let baseline = if baseline.is_some() && f.key == key {
            f.stamp.map(|stamp| stamp.version()).or(baseline)
        } else {
            baseline
        };
        f.saving = true;
        f.buf.end_edit_group();
        let revision = f.buf.revision();
        let text = f.buf.text().to_owned();
        let office = f.office.clone();

        drop(f);
        text_editor::notify_file(&file, cx);
        state(cx).writing.insert(key.clone());
        let task = cx.background_spawn(async move {
            let result = if let Some(office) = office {
                office
                    .save_version(&path, &text, baseline)
                    .map(|book| (Some(Arc::new(book)), None))
            } else {
                asakoview_text::encoding::save_version(&path, &text, &format, baseline)
                    .map(|stamp| (None, Some(stamp)))
            };
            (path, format, result)
        });
        // 从独立设置窗口发起更新时，关闭计划归设置面板，文档仍归原阅读窗。
        let initiator = cx.weak_entity();
        let source = w.window_handle();
        cx.spawn(async move |_, cx| {
            let (path, format, result) = task.await;
            // 共享视图可能已拆窗，写入结果必须独立于发起窗口回收。
            let target = cx.update(|cx| {
                state(cx).writing.remove(&key);
                let mut f = file.borrow_mut();
                f.saving = false;
                // 只有原文件保存的真实完成结果可以清除或替换上次错误。
                if export.is_none() {
                    f.save_failure = result.as_ref().err().map(failure);
                }
                if let Ok((office, stamp)) = &result
                    && export.is_none()
                {
                    f.office = office.clone();
                    f.stamp = *stamp;
                    f.buf.saved_snapshot(revision);
                    let was_markdown = f.writing_markdown();
                    let old_lang = f.lang;
                    let changed = f.path.as_ref() != Some(&path);
                    f.key = key;
                    f.lang = if f.office.is_some() {
                        SyntaxLang::Plain
                    } else {
                        f.manual_lang
                            .unwrap_or_else(|| SyntaxLang::detect(&path, f.buf.text()))
                    };

                    if changed {
                        f.block = None;
                        f.fallback = None;
                    }
                    f.path = Some(path.clone());
                    // 只提交实际写出的格式；写入期间的后续选择不能被旧任务回滚。
                    if f.format.lossy {
                        f.format = format.clone();
                    }
                    if changed {
                        // 另存副本仍按原始字节写出，不暗中把逗号换成 Tab 或反向改写。
                        f.forced_text = false;
                        f.reclassify(&path);
                    }
                    f.saved_format = format;
                    let recolor = f.lang != old_lang;
                    drop(f);
                    if changed {
                        // 同一草稿可在不同工作区各有视图；仅首次适用时分别读取当前 owner，
                        // 普通 Markdown 改名或再次保存不能覆盖这些标签各自的折叠状态。
                        let first_markdown = !was_markdown && file.borrow().writing_markdown();
                        let a = state(cx);
                        for e in a.sessions.values_mut() {
                            let owner = e.owner;
                            if let Some(s) = e.text_mut().filter(|s| Rc::ptr_eq(&s.file, &file)) {
                                s.reset_route();
                                if first_markdown {
                                    s.init_format_bar(a.config.prefs(a.routing.scope(owner)));
                                }
                            }
                        }
                        state(cx).sync_document_zoom();
                        state(cx).recent(path);
                    }
                    if changed || recolor || office.is_some() {
                        text_editor::rebuild(&file, cx);
                    }
                }
                cx.refresh_windows();
                // 文档跟随标签移动；关闭计划始终留在发起窗口。
                let sessions = &app(cx).sessions;
                let (&remaining, e) = sessions.get_key_value(&id).or_else(|| {
                    sessions
                        .iter()
                        .find(|(_, e)| e.text().is_some_and(|s| Rc::ptr_eq(&s.file, &file)))
                })?;
                owner_window(e.owner, cx).map(|h| (h, remaining))
            });
            let queued = std::mem::take(&mut file.borrow_mut().queued);
            let Some((owner, remaining)) = target else {
                let _ = initiator.update(cx, |this, cx| {
                    if this.closing.as_ref().is_some_and(|p| p.ask == id) {
                        this.save_error(tr("原标签已关闭，已取消退出"), cx);
                    }
                });
                return;
            };
            let retry = queued && file.borrow().is_dirty();
            if result.is_ok() && !retry && export.is_none() {
                let _ = owner.update(cx, |this, w, cx| {
                    if this.nav.reading() == Some(remaining) {
                        w.set_window_title(&format!("{}  —  AsakoView", file.borrow().title()));
                    }
                    this.hook(remaining, asakoview_plugin::Hook::SaveDocument, w, cx);
                });
            }
            // 即使原标签已关闭，共享视图仍可接续排队的保存。进度和错误交还正在等待的窗口。
            let waiting = cx.update(|cx| {
                initiator.upgrade().is_some_and(|v| {
                    v.read(cx)
                        .closing
                        .as_ref()
                        .is_some_and(|p| p.ask == id && p.busy)
                })
            });
            let resume = move |this: &mut WorkspaceWindow,
                               w: &mut Window,
                               cx: &mut Context<WorkspaceWindow>| {
                if let Err(e) = result {
                    return this.save_error(failure(&e), cx);
                }
                if retry {
                    if waiting && let Some(plan) = &mut this.closing {
                        plan.ask = remaining;
                    }
                    return this.save_text(remaining, false, w, cx);
                }
                if let Some(encoding) = export {
                    this.notify(trf!("已另存 {} 副本", encoding.short_label()), cx);
                } else {
                    this.notify(tr("已保存"), cx);
                }
                if this.closing.as_ref().is_some_and(|p| p.ask == id) {
                    this.advance_close(w, cx);
                }
            };
            if waiting {
                let _ = source.update(cx, |_, w, cx| {
                    initiator.update(cx, |this, cx| resume(this, w, cx))
                });
            } else {
                let _ = owner.update(cx, resume);
            }
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    fn entry(file: &SharedFile, owner: u64) -> TabEntry {
        TabEntry {
            owner: owner.into(),
            tree: None,
            content: TabContent::Text(TextSession::new(file.clone(), &AppConfig::default(), true)),
        }
    }
    #[test]
    fn tab_dot_tracks_unsaved_draft_undo_and_format_save_point() {
        let notes = annotations::Notes::default();
        let file = Rc::new(RefCell::new(TextFile::load(None).unwrap()));
        let tab = entry(&file, 1);
        assert!(!tab.dirty(&notes));
        file.borrow_mut().buf.replace(0..0, "草稿");
        assert!(tab.dirty(&notes));
        file.borrow_mut().buf.undo();
        assert!(!tab.dirty(&notes));
        file.borrow_mut().format.encoding = TextEncoding::Utf16Be;
        assert!(tab.dirty(&notes));
        let mut f = file.borrow_mut();
        f.saved_format = f.format.clone();
        drop(f);
        assert!(!tab.dirty(&notes));
        file.borrow_mut().format.line_ending = asakoview_text::LineEnding::CrLf;
        assert!(tab.dirty(&notes));
    }
    #[test]
    fn format_only_change_is_dirty() {
        let mut f = TextFile::load(None).unwrap();
        assert!(!f.is_dirty());
        f.format.encoding = TextEncoding::Big5;
        assert!(f.is_dirty() && !f.buf.is_dirty());
        f.format.encoding = TextEncoding::Utf8;
        assert!(!f.is_dirty());
        f.format.line_ending = asakoview_text::LineEnding::CrLf;
        assert!(f.is_dirty());
    }
    #[test]
    fn only_process_exit_waits_for_document_writes() {
        assert!(Target::Window.exits_app(1));
        assert!(!Target::Window.exits_app(2));
        assert!(Target::Quit.exits_app(2));
        assert!(Target::Update.exits_app(2));
        assert!(!Target::Tabs(vec![1]).exits_app(1));
    }
    #[test]
    fn dirty_group_is_not_partially_closed_before_all_approvals() {
        let mut a = AppState::new(true);
        let mut nav = Navigation::new(Some(1));
        nav.append_tab(2);
        let g = nav.new_group(1);
        nav.assign(2, Some(g));
        for i in 1..=2 {
            let file = Rc::new(RefCell::new(TextFile::load(None).unwrap()));
            file.borrow_mut().buf.replace(0..0, "草稿");
            a.sessions.insert(i, entry(&file, 1));
        }
        let mut plan = ClosePlan {
            target: Target::Tabs(nav.members(g)),
            pdf: vec![],
            notes: vec![],
            question: None,
            pictures: vec![],
            discarded: vec![],
            ask: 0,
            busy: false,
            local_error: None,
            approved: None,
            flow_approved: None,
        };
        for i in 1..=2 {
            assert_eq!(plan.next(&nav, &a), Some(i));
            assert_eq!(nav.members(g), [1, 2]);
            let file = &a.sessions[&i].text().unwrap().file;
            plan.discarded.push((
                file.clone(),
                file.borrow().buf.revision(),
                file.borrow().format.clone(),
            ));
        }
        assert_eq!(plan.next(&nav, &a), None);
    }
    #[test]
    fn quit_rechecks_discarded_revision_and_last_window() {
        let mut a = AppState::new(true);
        let file = Rc::new(RefCell::new(TextFile::load(None).unwrap()));
        a.sessions.insert(1, entry(&file, 1));
        a.sessions.insert(2, entry(&file, 2));
        file.borrow_mut().buf.replace(0..0, "草稿");
        let nav = Navigation {
            groups: Default::default(),
            tabs: vec![1],
            active: Some(1),
            home: false,
        };
        let mut plan = ClosePlan {
            pdf: vec![],
            notes: vec![],
            question: None,
            pictures: vec![],
            target: Target::Window,
            discarded: vec![],
            ask: 0,
            local_error: None,
            approved: None,
            flow_approved: None,
            busy: false,
        };
        assert_eq!(plan.next(&nav, &a), None);
        plan.target = Target::Tabs(vec![1, 2]);
        assert_eq!(plan.next(&nav, &a), Some(1));
        plan.target = Target::Quit;
        plan.discarded.push((
            file.clone(),
            file.borrow().buf.revision(),
            file.borrow().format.clone(),
        ));
        assert_eq!(plan.next(&nav, &a), None);
        let question = Question::capture(1, &a).unwrap();
        assert!(question.current(1, &a));
        file.borrow_mut().buf.replace(0..0, "新");
        assert!(!question.current(1, &a));
        assert_eq!(plan.next(&nav, &a), Some(1));
        a.sessions.remove(&1);
        assert_eq!(plan.next(&nav, &a), Some(2));
    }
}

#[test]
fn appended_target_never_upgrades_to_overwrite() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("new.txt");
    std::fs::write(&path, "other")?;
    let target = Destination::picked(path.clone(), true)?;
    assert_eq!(
        asakoview_pdf::SaveTargetExpectation::from(target.baseline),
        asakoview_pdf::SaveTargetExpectation::CreateNewOnly
    );
    assert!(
        asakoview_text::encoding::save_version(
            &path,
            "mine",
            &FileFormat::default(),
            target.baseline
        )
        .is_err()
    );
    assert_eq!(std::fs::read_to_string(&path)?, "other");
    assert!(Destination::picked(path.clone(), false)?.baseline.is_some());
    std::fs::create_dir(dir.path().join("nested"))?;
    assert!(same_original(&path, &dir.path().join("nested/../new.txt")));
    Ok(())
}
