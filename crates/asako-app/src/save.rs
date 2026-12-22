//! 退出是两阶段操作：先取得每个「最后视图」的许可，再一次性移除。
//! 许可只适用于被询问的修订。另一窗口继续编辑，必须重新确认。
use super::*;
use asako_text::{FileFormat, SyntaxLang};
use std::rc::Rc;
pub enum Target {
    Tabs(Vec<TabId>),
    Window,
    Quit,
}
pub struct ClosePlan {
    target: Target,
    discarded: Vec<(SharedFile, u64)>,
    ask: TabId,
    busy: bool,
}
impl ClosePlan {
    fn next(&self, nav: &Navigation, a: &AppState) -> Option<TabId> {
        let mut ids = match &self.target {
            Target::Quit => a.sessions.keys().copied().collect(),
            Target::Window => nav.tabs.clone(),
            Target::Tabs(ids) => ids.clone(),
        };
        ids.sort_unstable();
        ids.iter().copied().find(|id| {
            let Some(s) = a.sessions.get(id).and_then(TabEntry::text) else {
                return false;
            };
            let f = s.file.borrow();
            (f.buf.is_dirty() || f.saving)
                && !self.discarded.iter().any(|(file, rev)| {
                    Rc::ptr_eq(file, &s.file) && *rev == f.buf.revision() && !f.saving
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
        self.closing = Some(ClosePlan {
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
        let name = file
            .as_ref()
            .map(|f| f.borrow().title())
            .unwrap_or_default();
        let busy = plan.busy || file.as_ref().is_some_and(|f| f.borrow().saving);
        let mut actions = row().mt_5().gap_2();
        for (n, label) in ["不保存", "取消", "保存"].into_iter().enumerate() {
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
                                if let Some(s) = app(cx).sessions.get(&id).and_then(TabEntry::text)
                                {
                                    if n == 2 {
                                        p.busy = true;
                                        return this.save_text(id, false, w, cx);
                                    }
                                    p.discarded
                                        .push((s.file.clone(), s.file.borrow().buf.revision()));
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
        if !copy && let Some(path) = path {
            return self.write_text(id, file, path, w, cx);
        }
        let dir = path
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or(Path::new("."));
        let picker = cx.prompt_for_new_path(dir, Some(&file.borrow().title()));
        cx.spawn_in(w, async move |this, cx| {
            let result = picker.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update_in(cx, |this, w, cx| match result {
                Ok(Some(mut path)) => {
                    if path.extension().is_none() && DocumentKind::from_path(&path).is_none() {
                        path.set_extension("md");
                        if path.exists() {
                            return this.save_error("同名文件已存在，请指定完整文件名", cx);
                        }
                    }
                    this.write_text(id, file, path, w, cx)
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
    fn write_text(
        &mut self,
        id: TabId,
        file: SharedFile,
        path: PathBuf,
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
        if DocumentKind::from_path(&path).is_none_or(|k| k == DocumentKind::Pdf) {
            return self.save_error("请选择受支持的文本扩展名，不能覆盖 PDF", cx);
        }
        if app(cx).shared(&key).is_some_and(|s| !Rc::ptr_eq(&file, &s))
            || app(cx).writing.contains(&key)
            || file.borrow().saving
        {
            return self.save_error("另一个文档正在使用这个路径", cx);
        }
        let mut f = file.borrow_mut();
        let format = if f.format.lossy {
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
        drop(f);
        state(cx).writing.insert(key.clone());
        let task = cx.background_spawn(async move {
            let result = asako_text::save_atomic(&path, &text, &format);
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
                if result.is_ok() {
                    f.buf.saved_snapshot(revision);
                    let changed = f.path.as_ref() != Some(&path);
                    f.key = key;
                    f.lang = SyntaxLang::from_path(&path);
                    f.kind = DocumentKind::from_path(&path).unwrap();
                    f.path = Some(path.clone());
                    f.format = format;
                    drop(f);
                    if changed {
                        state(cx).recent(path);
                        text_editor::rebuild(&file, cx);
                    }
                }
                cx.refresh_windows();
                // 保存中的发起视图可以先于另一份共享视图关闭，交给仍存活的文件所有者。
                if handle.read(cx).is_ok() && app(cx).sessions.contains_key(&id) {
                    return Some((handle, id));
                }
                let (&remaining, e) = app(cx)
                    .sessions
                    .iter()
                    .find(|(_, e)| e.text().is_some_and(|s| Rc::ptr_eq(&s.file, &file)))?;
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
                if queued && file.borrow().buf.is_dirty() {
                    return this.save_text(id, false, w, cx);
                }
                if this.nav.reading() == Some(id) {
                    w.set_window_title(&format!("{}  —  AsakoView", file.borrow().title()));
                }
                this.hook(id, asako_plugin::Hook::SaveDocument, w, cx);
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
            content: TabContent::Text(TextSession::new(file.clone(), &AppConfig::default())),
        }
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
            target: Target::Window,
            discarded: vec![],
            ask: 0,
            busy: false,
        };
        assert_eq!(plan.next(&nav, &a), None);
        plan.target = Target::Tabs(vec![1, 2]);
        assert_eq!(plan.next(&nav, &a), Some(1));
        plan.target = Target::Quit;
        plan.discarded
            .push((file.clone(), file.borrow().buf.revision()));
        assert_eq!(plan.next(&nav, &a), None);
        file.borrow_mut().buf.replace(0..0, "新");
        assert_eq!(plan.next(&nav, &a), Some(1));
        a.sessions.remove(&1);
        assert_eq!(plan.next(&nav, &a), Some(2));
    }
}
