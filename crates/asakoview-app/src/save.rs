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
            Target::Window => w.remove_window(),
            Target::Tabs(ids) => {
                for id in ids {
                    self.remove_confirmed(id, false, w, cx);
                }
            }
        }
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
            ["丢弃编辑", "取消", "继续编辑"]
        } else {
            ["不保存", "取消", "保存"]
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
                                let Some(p) = &mut this.closing else { return };
                                if let Some(s) =
                                    app(cx).sessions.get(&id).and_then(TabEntry::picture)
                                {
                                    if n == 2 {
                                        this.closing = None;
                                        if this.nav.tabs.contains(&id) {
                                            this.activate(id, w, cx);
                                        }
                                        cx.notify();
                                        return;
                                    }
                                    if s.editor.busy() {
                                        return;
                                    }
                                    p.pictures.push((id, s.editor.revision()));
                                }
                                if let Some(s) = app(cx).sessions.get(&id).and_then(TabEntry::text)
                                {
                                    if n == 2 {
                                        p.busy = true;
                                        return this.save_text(id, false, w, cx);
                                    }
                                    p.discarded.push((
                                        s.file.clone(),
                                        s.file.borrow().buf.revision(),
                                        s.file.borrow().format.clone(),
                                    ));
                                }
                                this.advance_close(w, cx);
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
                                .child("未保存的更改"),
                        )
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(ui_size(17.))
                                .truncate()
                                .child(format!("保存对「{name}」的修改？")),
                        )
                        .child(div().text_color(t.muted).child(if busy {
                            "正在保存…"
                        } else if image.is_some() {
                            "尚未导出的编辑将丢失。继续编辑后可导出副本。"
                        } else {
                            "如果不保存，上次保存后的修改将会丢失。"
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
                self.save_error("请等本次保存结束再另存为", cx);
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
            name.insert_str(name.rfind('.').unwrap_or(name.len()), " - 副本");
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
                            return this.save_error("同名文件已存在，请指定完整文件名", cx);
                        }
                    }
                    this.write_text(id, file, path, export, w, cx)
                }
                Ok(None) => {
                    this.closing = None;
                    cx.notify();
                }
                Err(e) => this.save_error(format!("另存为失败：{e}"), cx),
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
            return self.save_error("原标签已关闭", cx);
        }
        let dest = DocumentKind::from_path(&path);
        if file.borrow().office.is_some() {
            if dest != Some(file.borrow().kind)
                || export.is_some()
                || asakoview_office::OfficeFile::legacy(&path)
            {
                return self.save_error("Word 请另存为 .docx，Excel 请另存为 .xlsx", cx);
            }
        } else if !dest.is_some_and(|k| k.capabilities().text_encoding) {
            return self.save_error("请选择受支持的文本扩展名，不能用纯文本覆盖其他文档", cx);
        }
        if app(cx).shared(&key).is_some_and(|s| !Rc::ptr_eq(&file, &s))
            || app(cx).writing.contains(&key)
            || file.borrow().saving
        {
            return self.save_error("另一个文档正在使用这个路径", cx);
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
                return self.save_error("副本不能覆盖原文件，请选择其他路径", cx);
            }
            FileFormat {
                encoding,
                lossy: false,
                ..f.format.clone()
            }
        } else if f.format.lossy {
            if f.key == key {
                return self.save_error("原文解码有损，请用 Ctrl+Shift+S 另存为 UTF-8 副本", cx);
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
        drop(f);
        state(cx).writing.insert(key.clone());
        let task = cx.background_spawn(async move {
            let result = if let Some(office) = office {
                office.save(&path, &text).map(|book| Some(Arc::new(book)))
            } else {
                asakoview_text::save_atomic(&path, &text, &format).map(|_| None)
            };
            (path, format, result)
        });
        let handle = w.window_handle().downcast::<WorkspaceWindow>().unwrap();
        cx.spawn(async move |_, cx| {
            let (path, format, result) = task.await;
            // 共享视图可能已拆窗，写入结果必须独立于发起窗口回收。
            let target = cx.update(|cx| {
                state(cx).writing.remove(&key);
                let mut f = file.borrow_mut();
                f.saving = false;
                if let Ok(office) = &result
                    && export.is_none()
                {
                    f.office = office.clone();
                    f.buf.saved_snapshot(revision);
                    let changed = f.path.as_ref() != Some(&path);
                    f.key = key;
                    f.lang = SyntaxLang::from_path(&path);
                    f.kind = DocumentKind::from_path(&path).unwrap();
                    f.path = Some(path.clone());
                    // 只提交实际写出的格式；写入期间的后续选择不能被旧任务回滚。
                    if f.format.lossy {
                        f.format = format.clone();
                    }
                    f.saved_format = format;
                    drop(f);
                    if changed {
                        state(cx).recent(path);
                    }
                    if changed || office.is_some() {
                        text_editor::rebuild(&file, cx);
                    }
                }
                cx.refresh_windows();
                // 保存中的发起视图可以先于另一份共享视图关闭，交给仍存活的文件所有者。
                if handle.read(cx).is_ok_and(|v| v.nav.tabs.contains(&id)) {
                    return Some((handle, id));
                }
                // 发起窗口仍在、标签却已合并到别处时，先跟随原标签的新 owner。
                let sessions = &app(cx).sessions;
                let (&remaining, e) = sessions.get_key_value(&id).or_else(|| {
                    sessions
                        .iter()
                        .find(|(_, e)| e.text().is_some_and(|s| Rc::ptr_eq(&s.file, &file)))
                })?;
                cx.windows()
                    .into_iter()
                    .filter_map(|h| h.downcast::<WorkspaceWindow>())
                    .find(|h| h.entity(cx).is_ok_and(|v| v.entity_id() == e.owner))
                    .map(|h| (h, remaining))
            });
            let Some((handle, id)) = target else { return };
            let _ = handle.update(cx, |this, w, cx| {
                let queued = std::mem::take(&mut file.borrow_mut().queued);
                if let Err(e) = result {
                    return this.save_error(format!("保存失败：{e:#}"), cx);
                }
                if queued && file.borrow().is_dirty() {
                    return this.save_text(id, false, w, cx);
                }
                if let Some(encoding) = export {
                    this.notify(format!("已另存 {} 副本", encoding.short_label()), cx);
                    if this.closing.as_ref().is_some_and(|p| p.ask == id) {
                        this.advance_close(w, cx);
                    }
                    return;
                }
                if this.nav.reading() == Some(id) {
                    w.set_window_title(&format!("{}  —  AsakoView", file.borrow().title()));
                }
                this.hook(id, asakoview_plugin::Hook::SaveDocument, w, cx);
                this.notify("已保存", cx);
                if this.closing.as_ref().is_some_and(|p| p.ask == id) {
                    this.advance_close(w, cx);
                }
            });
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
            content: TabContent::Text(TextSession::new(file.clone(), &AppConfig::default())),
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
