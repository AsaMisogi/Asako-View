//! 退出是两阶段操作：先取得每个「最后视图」的许可，再一次性移除。
//! 许可只适用于被询问的修订。另一窗口继续编辑，必须重新确认。
use super::*;
use asakoview_text::{FileFormat, SyntaxLang, TextEncoding};
use std::rc::Rc;
pub enum Target {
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

pub struct ClosePlan {
    target: Target,
    pictures: Vec<(TabId, u64)>,
    discarded: Vec<(SharedFile, u64, FileFormat)>,
    ask: TabId,
    busy: bool,
}
impl ClosePlan {
    fn next(&self, nav: &Navigation, a: &AppState) -> Option<TabId> {
        let mut ids = match &self.target {
            Target::Quit | Target::Update => a.sessions.keys().copied().collect(),
            Target::Window => nav.tabs.clone(),
            Target::Tabs(ids) => ids.clone(),
        };
        ids.sort_unstable();
        ids.iter().copied().find(|id| {
            if let Some(s) = a.sessions.get(id).and_then(TabEntry::picture) {
                // 导出中不可关闭；同一修订已经确认丢弃才可越过这一步。
                return s.editor.busy()
                    || (s.editor.dirty() && !self.pictures.contains(&(*id, s.editor.revision())));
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
    pub fn close_plan(&mut self, target: Target, w: &mut Window, cx: &mut Context<Self>) {
        if app(cx).backup_busy {
            return;
        }
        if self.closing.is_some() {
            return;
        }
        self.cancel_tab_drag(cx);
        self.closing = Some(ClosePlan {
            pictures: vec![],
            target,
            discarded: vec![],
            ask: 0,
            busy: false,
        });
        self.advance_close(w, cx);
    }
    fn advance_close(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(mut plan) = self.closing.take() else {
            return;
        };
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
            plan.busy = false;
            self.closing = Some(plan);
            cx.notify();
            return;
        }
        match plan.target {
            Target::Quit => cx.quit(),
            Target::Update => self.apply_update(cx),
            Target::Window => {
                let last = reader_count(cx) == 1;
                let snapshot = self.session_snapshot(true, cx);
                state(cx).record_windows(vec![snapshot], last);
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
                    self.parked = true;
                    if tray::hide(w, cx, true) {
                        return;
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
    pub fn confirm_close(&mut self, keep: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(plan) = &mut self.closing else {
            return;
        };
        if plan.busy {
            return;
        }
        let id = plan.ask;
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
                            if !app(cx).test {
                                #[cfg(windows)]
                                tray::reveal(other);
                                other.activate_window();
                            }
                        });
                    }
                    return;
                }
                plan.pictures.push((id, s.editor.revision()));
            } else if let Some(s) = entry.text() {
                if s.file.borrow().saving {
                    return;
                }
                if keep {
                    plan.busy = true;
                    cx.notify();
                    return self.save_text(id, false, w, cx);
                }
                let file = s.file.borrow();
                plan.discarded
                    .push((s.file.clone(), file.buf.revision(), file.format.clone()));
            }
        }
        self.advance_close(w, cx);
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
        let labels = if image.is_some() {
            [tr("丢弃编辑"), tr("取消"), tr("继续编辑")]
        } else {
            [tr("不保存"), tr("取消"), tr("保存")]
        };
        for (n, label) in labels.into_iter().enumerate() {
            if n == 1 {
                actions = actions.child(div().flex_1());
            }
            let disabled = busy && n != 1;
            actions = actions.child(
                row()
                    .id(("confirm-save", n))
                    .justify_center()
                    .h(px(34.))
                    .px_4()
                    .rounded(px(9.))
                    .bg(if n == 2 { t.accent } else { t.chrome })
                    .text_color(if n == 2 { t.elevated } else { t.ink })
                    .when(disabled, |b| b.opacity(0.4))
                    .when(!disabled, |b| {
                        b.cursor_pointer()
                            .hover(|s| s.opacity(0.78))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                if n == 1 {
                                    this.closing = None;
                                    cx.notify();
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
                                .child(if image.is_some() {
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
                                .child(if image.is_some() {
                                    name
                                } else {
                                    trf!("保存对「{name}」的修改？", [name])
                                }),
                        )
                        .child(div().text_color(t.muted).child(if busy {
                            tr("正在保存…")
                        } else if image.is_some() {
                            tr("尚未导出的编辑将丢失。继续编辑后可导出副本。")
                        } else {
                            tr("如果不保存，上次保存后的修改将会丢失。")
                        }))
                        .child(actions),
                ),
        )
    }
    fn save_error(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.closing = None;
        self.notify(msg, cx);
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
            return self.write_text(id, file, path, None, w, cx);
        }
        let dir = path
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or(Path::new("."));
        let mut name = file.borrow().title();
        if legacy {
            name.push('x');
        }
        if export.is_some() {
            name.insert_str(name.rfind('.').unwrap_or(name.len()), tr(" - 副本"));
        }
        let picker = cx.prompt_for_new_path(dir, Some(&name));
        cx.spawn_in(w, async move |this, cx| {
            let result = picker.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update_in(cx, |this, w, cx| match result {
                Ok(Some(mut path)) => {
                    if path.extension().is_none() && DocumentKind::from_path(&path).is_none() {
                        let suggested = file.borrow().title();
                        let ext = match file.borrow().kind {
                            DocumentKind::Word => "docx",
                            DocumentKind::Workbook => "xlsx",
                            _ => suggested.rsplit_once('.').map_or("txt", |(_, ext)| ext),
                        };
                        path.set_extension(ext);
                        if path.exists() {
                            return this.save_error(tr("同名文件已存在，请指定完整文件名"), cx);
                        }
                    }
                    this.write_text(id, file, path, export, w, cx)
                }
                Ok(None) => {
                    this.closing = None;
                    cx.notify();
                }
                Err(e) => this.save_error(trf!("另存为失败：{e}", [e]), cx),
            });
        })
        .detach();
    }
    pub fn write_text(
        &mut self,
        id: TabId,
        file: SharedFile,
        path: PathBuf,
        export: Option<TextEncoding>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
            return self.save_error(tr("请选择受支持的文本扩展名，不能用纯文本覆盖其他文档"), cx);
        }
        if app(cx).shared(&key).is_some_and(|s| !Rc::ptr_eq(&file, &s))
            || app(cx).writing.contains(&key)
            || file.borrow().saving
        {
            return self.save_error(tr("另一个文档正在使用这个路径"), cx);
        }
        let mut f = file.borrow_mut();
        let format = if let Some(encoding) = export {
            if f.path.is_some()
                && (f.key == key
                    || std::fs::canonicalize(&path).ok().is_some_and(|p| {
                        f.path
                            .as_ref()
                            .and_then(|old| std::fs::canonicalize(old).ok())
                            == Some(p)
                    }))
            {
                return self.save_error(tr("副本不能覆盖原文件，请选择其他路径"), cx);
            }
            FileFormat {
                encoding,
                lossy: false,
                ..f.format.clone()
            }
        } else if f.format.lossy {
            if f.key == key {
                return self
                    .save_error(tr("原文解码有损，请用 Ctrl+Shift+S 另存为 UTF-8 副本"), cx);
            }
            FileFormat::default()
        } else {
            f.format.clone()
        };
        f.saving = true;
        f.buf.end_edit_group();
        let revision = f.buf.revision();
        let text = f.buf.text().to_owned();
        let office = f.office.clone();
        let expected = f.stamp.filter(|_| f.key == key);
        drop(f);
        state(cx).writing.insert(key.clone());
        let task = cx.background_spawn(async move {
            let result = if let Some(office) = office {
                office
                    .save(&path, &text)
                    .map(|book| (Some(Arc::new(book)), None))
            } else {
                asakoview_text::encoding::save_checked(&path, &text, &format, expected)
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
                if let Ok((office, stamp)) = &result
                    && export.is_none()
                {
                    f.office = office.clone();
                    f.stamp = *stamp;
                    f.buf.saved_snapshot(revision);
                    let old_lang = f.lang;
                    let changed = f.path.as_ref() != Some(&path);
                    f.key = key;
                    f.lang = if f.office.is_some() {
                        SyntaxLang::Plain
                    } else {
                        f.manual_lang
                            .unwrap_or_else(|| SyntaxLang::detect(&path, f.buf.text()))
                    };
                    f.kind = DocumentKind::from_path(&path).unwrap_or(DocumentKind::PlainText);
                    if changed {
                        f.block = None;
                    }
                    f.path = Some(path.clone());
                    // 只提交实际写出的格式；写入期间的后续选择不能被旧任务回滚。
                    if f.format.lossy {
                        f.format = format.clone();
                    }
                    f.saved_format = format;
                    let recolor = f.lang != old_lang;
                    drop(f);
                    if changed {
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
                    return this.save_error(trf!("保存失败：{e:#}", [e]), cx);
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
    fn quit_rechecks_discarded_revision_and_last_window() {
        let mut a = AppState::new(true);
        let file = Rc::new(RefCell::new(TextFile::load(None).unwrap()));
        a.sessions.insert(1, entry(&file, 1));
        a.sessions.insert(2, entry(&file, 2));
        file.borrow_mut().buf.replace(0..0, "草稿");
        let nav = Navigation {
            tabs: vec![1],
            active: Some(1),
            home: false,
        };
        let mut plan = ClosePlan {
            pictures: vec![],
            target: Target::Window,
            discarded: vec![],
            ask: 0,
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
        file.borrow_mut().buf.replace(0..0, "新");
        assert_eq!(plan.next(&nav, &a), Some(1));
        a.sessions.remove(&1);
        assert_eq!(plan.next(&nav, &a), Some(2));
    }
}
