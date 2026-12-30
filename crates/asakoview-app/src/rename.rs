//! 文件重命名的唯一入口。编辑框只保存捕获的原件和版本；确认时再次核对，
//! 操作系统成功后才一起切换会话、持久化键和目录。目标决不交给覆盖式 rename。
use super::*;
use asakoview_image::edit::SourceStamp;
use std::io;
type Cx<'a> = Context<'a, WorkspaceWindow>;

pub(crate) struct Draft {
    path: PathBuf,
    stamp: SourceStamp,
    panel: Option<(TabId, Pixels)>,
    pub(crate) error: Option<&'static str>,
}

fn validate(name: &str) -> Result<(), &'static str> {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c))
    {
        return Err(tr("文件名无效：请去掉特殊字符、末尾的点或空格"));
    }
    if name.encode_utf16().count() > 255 {
        return Err(tr("文件名过长"));
    }
    // Windows 在第一个点之前识别设备名（包括上标数字和设备名后的空格）。
    let dev = name
        .split('.')
        .next()
        .unwrap()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(
        dev.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || dev
        .strip_prefix("COM")
        .or_else(|| dev.strip_prefix("LPT"))
        .is_some_and(|s| {
            matches!(
                s,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    {
        return Err(tr("这是系统保留名称，请换一个名称"));
    }
    Ok(())
}

#[cfg(windows)]
fn move_file(old: &Path, new: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    // 同目录且标志为零：不允许替换已有目标，也不启用跨卷复制。NTFS 可直接改大小写。
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let (from, to) = (wide(old), wide(new));
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
#[cfg(not(windows))]
fn move_file(_old: &Path, _new: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

fn describe(e: &anyhow::Error) -> &'static str {
    let Some(e) = e.downcast_ref::<io::Error>() else {
        return tr("文件已更改，请重新打开后再试");
    };
    match e.raw_os_error() {
        Some(32 | 33) => tr("文件正在使用，请关闭占用它的程序后重试"),
        Some(206) => tr("完整路径过长，请缩短文件名"),
        Some(80 | 183) => tr("文件已存在，请换一个名称"),
        _ => match e.kind() {
            io::ErrorKind::AlreadyExists => tr("文件已存在，请换一个名称"),
            io::ErrorKind::PermissionDenied => tr("没有重命名权限，请检查文件夹权限"),
            io::ErrorKind::NotFound => tr("文件不存在或已移动"),
            _ => tr("重命名失败，请检查文件名与磁盘状态"),
        },
    }
}

fn remap_config(c: &mut AppConfig, key: &Path, new: &Path) {
    // 会话允许多窗口重复打开同一文件，按位置改值，不能去重或改变组/分栏的序号。
    let update = |p: &mut PathBuf| {
        if file_key(p) == key {
            *p = new.into();
        }
    };
    c.recent_files.iter_mut().for_each(update);
    // F2 提交成功才迁移。新文件名可能曾属于已删除的图片，须以当前图片为准。
    if let Some(i) = c.picture_zoom_modes.iter().position(|m| m.path == key) {
        let mut record = c.picture_zoom_modes.remove(i);
        record.path = file_key(new);
        c.picture_zoom_modes.retain(|m| m.path != record.path);
        c.picture_zoom_modes.insert(0, record);
    }
    for b in &mut c.bookmarks {
        update(&mut b.path);
    }
    for b in &mut c.text_bookmarks {
        update(&mut b.path);
    }
    for b in &mut c.spread_bookmarks {
        update(&mut b.path);
    }
    for group in &mut c.favorites {
        group.paths.iter_mut().for_each(update);
    }
    c.last_session.files.iter_mut().for_each(update);
    for ws in &mut c.workspaces {
        ws.paths.iter_mut().for_each(update);
        ws.prefs.last_session.files.iter_mut().for_each(update);
    }
}

fn remap_sessions(a: &mut AppState, key: &Path, new: &Path) {
    let next = file_key(new);
    // 同一 Rc 的多个标签只更新一次文件，但每个视图都要重置自己的 HTML/CSS 资源上下文。
    let mut shared = HashSet::new();
    for entry in a.sessions.values_mut() {
        match &mut entry.content {
            TabContent::Text(s) => {
                let mut f = s.file.borrow_mut();
                let ptr = std::rc::Rc::as_ptr(&s.file);
                if f.key == key && f.path.is_some() && shared.insert(ptr) {
                    if let Some(office) = &f.office {
                        office.rebind_source(f.path.as_deref().unwrap(), new);
                    }
                    f.path = Some(new.into());
                    f.key = next.clone();
                    if let Some(notes) = &mut f.flow_notes {
                        notes.rename(&next)
                    }
                }
                let web = shared.contains(&ptr)
                    && matches!(f.rich, RichViewKind::Html | RichViewKind::Css);
                s.page.rebind_path(key, new, web);
            }
            TabContent::Pdf(s) if file_key(&s.meta.path) == key => {
                Arc::make_mut(&mut s.meta).path = new.into();
            }
            TabContent::Extension(s) if s.path.as_deref().is_some_and(|p| file_key(p) == key) => {
                s.path = Some(new.into());
            }
            _ => {}
        }
    }
    for e in a.notes.edits.values_mut() {
        e.rename_source(key, new);
    }
    remap_config(&mut a.config, key, new);
}

fn apply(d: &Draft, name: &str, cx: &mut App) -> Result<(), &'static str> {
    validate(name)?;
    let old = &d.path;
    if old.file_name() == Some(name.as_ref()) {
        return Ok(());
    }
    let new = old.with_file_name(name);
    let (key, next) = (file_key(old), file_key(&new));
    let a = app(cx);
    let busy = a.blocked()
        || a.writing.contains(&key)
        || a.writing.contains(&next)
        || a.notes.saving.iter().any(|p| file_key(p) == key)
        || a.notes.edits.values().any(|e| e.busy())
        || a.sessions.values().any(|e| {
            e.picture().is_some_and(|p| p.rename_locked(&key))
                || e.text().is_some_and(|s| {
                    let f = s.file.borrow();
                    f.key == key && f.saving
                })
                || e.pdf().is_some_and(|s| {
                    file_key(&s.meta.path) == key && s.deck.as_ref().is_some_and(|d| d.busy)
                })
        });
    if busy {
        return Err(tr("请先完成保存、导出或对比操作"));
    }
    let flow_root = a
        .data_dir
        .clone()
        .filter(|_| DocumentKind::from_path(old) == Some(DocumentKind::Epub));
    if let Some(root) = &flow_root {
        if a.sessions
            .values()
            .any(|e| e.flow_dirty() && e.path().is_some_and(|p| file_key(&p) == key))
        {
            return Err(tr("请先保存或放弃电子书备注草稿"));
        }
        a.flow_writer.flush().map_err(|_| tr("本地标注未保存"))?;
        if key != next
            && root
                .join(flow::DIR)
                .join(flow::filename(&next))
                .try_exists()
                .unwrap_or(true)
        {
            return Err(tr("目标名称已被打开的文件或已有批注占用"));
        }
    }
    let note = a.notes.book_key(&key);
    if key != next
        && (a.notes.book_key(&next).is_some()
            || a.sessions
                .values()
                .any(|e| e.path().is_some_and(|p| file_key(&p) == next)))
    {
        return Err(tr("目标名称已被打开的文件或已有批注占用"));
    }
    let copy = if DocumentKind::from_path(old) == Some(DocumentKind::Epub)
        && let Some(dir) = &a.data_dir
    {
        ebook::copy_move(old, &new, &dir.join("books")).map_err(|e| describe(&e))?
    } else {
        None
    };
    // 演示文稿引擎打开的是只读转换副本；电子书引擎打开的是可写分页副本，不能改指原书。
    let mut books = Vec::new();
    for doc in a
        .sessions
        .values()
        .filter_map(TabEntry::pdf)
        .filter(|s| file_key(&s.meta.path) == key)
    {
        let path = match doc.meta.kind {
            DocumentKind::Pdf => new.clone(),
            DocumentKind::Epub => copy.as_ref().ok_or(tr("文件不存在或已移动"))?.1.clone(),
            _ => continue,
        };
        books.push((doc.meta.id, path));
    }
    let engine = a.engine.clone();
    let (from, to, stamp) = (old.clone(), new.clone(), d.stamp);
    let commit = move || -> anyhow::Result<()> {
        // PDF 队列等待及重建句柄期间原件可能已变化。每次真正动盘前再确认一次。
        anyhow::ensure!(
            std::fs::metadata(&from)?.is_file() && SourceStamp::read(&from)? == stamp,
            "源文件已改变"
        );
        // 先移动独立缓存文件；原件失败则原路无覆盖回滚，绝不删文件。
        if let Some((src, dst)) = &copy {
            move_file(src, dst)?;
        }
        if let Err(e) = move_file(&from, &to) {
            if let Some((src, dst)) = &copy {
                move_file(dst, src)?;
            }
            return Err(e.into());
        }
        Ok(())
    };
    let (old_key, new_key) = (key.clone(), next.clone());
    let commit = move || match &flow_root {
        Some(root) => flow::rename(root, &old_key, &new_key, &commit),
        None => commit(),
    };
    picture::prepare_move(&key, cx);
    let result = if books.is_empty() {
        commit()
    } else {
        engine
            .ok_or(tr("请先完成当前操作"))?
            .rename_sources(books, commit)
            .recv_blocking()
            .map_err(|_| tr("请先完成当前操作"))?
    };
    cx.refresh_windows();
    result.map_err(|e| describe(&e))?;
    let a = state(cx);
    remap_sessions(a, &key, &new);
    if let Some(book) = note
        && let Err(e) = a.notes.rename_book(book, new.clone())
    {
        a.notes.write_error = Some(e.to_string());
    }
    a.save();
    picture::finish_move(old, &new, d.stamp, cx);
    tree::renamed(&key, &new, cx);
    Ok(())
}

fn field_for(name: &str) -> input::Field {
    let mut field = input::Field::default();
    field.set(name);
    field.select(
        0,
        Path::new(name).file_stem().map_or(name.len(), |s| s.len()),
    );
    field
}

impl WorkspaceWindow {
    pub(crate) fn renaming_details(&self) -> bool {
        self.modal == Modal::Rename && self.rename.as_ref().is_some_and(|d| d.panel.is_some())
    }
    pub(crate) fn quick_rename(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.typing()
            || self.field.is_composing()
            || self.pdf_input_active(cx)
            || self.cell_focused(cx)
            || self.closing.is_some()
            || self.settings_only
        {
            return;
        }
        if matches!(self.modal, Modal::Bars(_) | Modal::Tab(..)) {
            if let Some(path) = self.popup.path().map(Path::to_owned) {
                self.close_popup(cx);
                self.start_rename(path, None, w, cx);
            }
            return;
        }
        if self.modal == Modal::None
            && let Some(path) = self.focused_tree_file(cx)
        {
            self.start_rename(path, None, w, cx);
            return;
        }
        let Some(id) = self.nav.reading() else { return };
        let entry = tab(cx, id);
        if entry
            .text()
            .is_some_and(|s| s.input_flow().marked.is_some() || s.reading.viewing())
        {
            return;
        }
        if let Modal::PictureMenu(picture::Tool::Details, _) = self.modal {
            if let Some((path, stamp)) = entry.picture().and_then(|p| p.detail_target(id)) {
                self.start_rename(path, stamp, w, cx);
            }
            return;
        }
        if self.modal != Modal::None {
            return;
        }
        let target = if let Some(p) = entry.picture() {
            if p.online() {
                self.notify(tr("在线图集为只读"), cx);
                return;
            }
            p.editor.rename_path(&p.path).map(|path| {
                let stamp = p.stamp_for(&path);
                (path, stamp)
            })
        } else {
            entry.path().map(|p| (p, None))
        };
        if let Some((path, stamp)) = target {
            self.start_rename(path, stamp, w, cx);
        } else {
            self.notify(tr("请先将草稿保存到磁盘"), cx);
        }
    }
    pub(crate) fn start_rename(
        &mut self,
        path: PathBuf,
        stamp: Option<SourceStamp>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(name) = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|_| path.is_file())
        else {
            self.notify(tr("文件不存在或无法读取"), cx);
            return;
        };
        let Some(stamp) = stamp.or_else(|| SourceStamp::read(&path).ok()) else {
            self.notify(tr("文件不存在或无法读取"), cx);
            return;
        };
        let panel = match (self.modal, self.nav.reading()) {
            (Modal::PictureMenu(picture::Tool::Details, x), Some(id)) => Some((id, x)),
            _ => None,
        };
        if app(cx)
            .sessions
            .values()
            .filter_map(TabEntry::picture)
            .any(|p| p.rename_locked(&file_key(&path)))
        {
            self.notify(tr("请先完成保存、导出或对比操作"), cx);
            return;
        }
        self.field = field_for(name);
        self.rename = Some(Draft {
            path,
            stamp,
            panel,
            error: None,
        });
        self.modal = Modal::Rename;
        w.focus(&self.focus, cx);
        w.notify_text_input_changed(&self.focus);
        cx.notify();
    }
    pub(crate) fn cancel_rename(&mut self, cx: &mut Cx) {
        self.modal = self
            .rename
            .take()
            .and_then(|d| d.panel)
            .filter(|(id, _)| self.nav.reading() == Some(*id))
            .map_or(Modal::None, |(_, x)| {
                Modal::PictureMenu(picture::Tool::Details, x)
            });
        self.field = Default::default();
        cx.notify();
    }
    pub(crate) fn confirm_rename(&mut self, _w: &mut Window, cx: &mut Cx) {
        if self.field.is_composing() {
            return;
        }
        let Some(d) = &mut self.rename else { return };
        if let Err(error) = apply(d, &self.field.value, cx) {
            d.error = Some(error);
            cx.notify();
            return;
        }
        self.cancel_rename(cx);
    }
    pub(crate) fn rename_field(&self, cx: &Cx) -> Div {
        let t = theme(cx);
        let d = self.rename.as_ref().unwrap();
        let changed = d.path.extension() != Path::new(&self.field.value).extension();
        col()
            .gap_1()
            .child(
                row()
                    .px_2()
                    .rounded_md()
                    .border_1()
                    .border_color(t.accent)
                    .bg(t.surface)
                    .child(self.editor(tr("文件名"), cx)),
            )
            .when(changed, |v| {
                v.child(
                    div()
                        .text_color(t.muted)
                        .child(tr("更改扩展名不会转换文件内容")),
                )
            })
            .when_some(d.error, |v, msg| {
                v.child(div().text_color(t.accent).child(msg))
            })
            .child(
                row()
                    .gap_2()
                    .justify_end()
                    .child(
                        picture::chip("rename-cancel", tr("取消"), false, t)
                            .on_click(cx.listener(|v, _, _, cx| v.cancel_rename(cx))),
                    )
                    .child(
                        picture::chip("rename-ok", tr("确认"), true, t)
                            .on_click(cx.listener(|v, _, w, cx| v.confirm_rename(w, cx))),
                    ),
            )
    }
    pub(crate) fn rename_panel(&self, w: &Window, cx: &Cx) -> Div {
        if let Some((id, x)) = self.rename.as_ref().and_then(|d| d.panel)
            && self.nav.reading() == Some(id)
        {
            return self.picture_menu(id, picture::Tool::Details, x, w, cx);
        }
        let width = px(420.).min(w.viewport_size().width - px(20.));
        panel(theme(cx))
            .absolute()
            .top(px(self.header(cx) + 8.))
            .left((w.viewport_size().width - width) * 0.5)
            .w(width)
            .occlude()
            .child(
                col()
                    .gap_2()
                    .p_3()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("重命名文件")),
                    )
                    .child(self.rename_field(cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_names_and_ime_selection() {
        for name in [
            "",
            ".",
            "..",
            "a/b",
            "a\\b",
            "c:d",
            "a\n",
            "a*",
            "?",
            "<",
            ">",
            "|",
            "a.",
            "a ",
            "con",
            "PrN.t",
            "NUL.txt",
            "COM9",
            "com¹.jpg",
            "lpt8.dat",
            "AUX .pdf",
            "LPT³",
        ] {
            assert!(validate(name).is_err(), "{name}");
        }
        assert!(validate(&"📷".repeat(128)).is_err());
        for (name, stem) in [
            ("旧图.修订.03.png", "旧图.修订.03"),
            (".env", ".env"),
            ("无后缀", "无后缀"),
            ("COM10.md", "COM10"),
            (".a.b", ".a"),
        ] {
            assert_eq!(validate(name), Ok(()));
            let f = field_for(name);
            assert_eq!(&f.value[f.selected], stem);
        }
    }
    #[cfg(windows)]
    #[test]
    fn atomic_no_replace_and_case_only() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let old = dir.path().join("Alpha.png");
        let other = dir.path().join("B.png");
        let next = dir.path().join("ALPHA.png");
        std::fs::write(&old, b"a")?;
        std::fs::write(&other, b"b")?;
        assert!(move_file(&old, &other).is_err());
        assert_eq!(std::fs::read(&other)?, b"b");
        move_file(&old, &next)?;
        assert!(
            dir.path()
                .read_dir()?
                .flatten()
                .any(|e| e.file_name() == "ALPHA.png")
        );
        assert_eq!(std::fs::read(next)?, b"a");
        Ok(())
    }
    #[cfg(windows)]
    #[test]
    fn paginated_book_new_key_reuses_annotations() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let old = dir.path().join("before.epub");
        let new = dir.path().join("after.epub");
        std::fs::write(&old, b"book")?;
        let key = ebook::stable_identity(&old)?;
        let copy = dir.path().join(format!("{key:016x}.pdf"));
        std::fs::write(&copy, b"annotated")?;
        let (from, to) = ebook::copy_move(&old, &new, dir.path())?.unwrap();
        move_file(&from, &to)?;
        move_file(&old, &new)?;
        assert_eq!(ebook::paginate(&new, dir.path())?, to);
        assert_eq!(std::fs::read(to)?, b"annotated");
        Ok(())
    }
    #[test]
    fn f2_moves_only_the_renamed_images_zoom_memory() -> anyhow::Result<()> {
        use config::PictureZoomMode::*;
        let dir = tempfile::tempdir()?;
        let old = file_key(&dir.path().join("原图.jpg"));
        let new = dir.path().join("新图.jpg");
        let other = file_key(&dir.path().join("另一张.jpg"));
        let mut config = AppConfig::default();
        config.remember_picture_zoom(old.clone(), ActualSize);
        config.remember_picture_zoom(other.clone(), FitWidth);
        config.set_file_zoom(old.clone(), config::ZoomSlot::Picture, Some(1.25));
        config.set_file_zoom(old.clone(), config::ZoomSlot::Source, Some(0.85));
        config.remember_picture_zoom(file_key(&new), FitWindow);
        remap_config(&mut config, &old, &new);
        let restored: AppConfig = toml::from_str(&toml::to_string(&config)?)?;
        assert_eq!(restored.picture_zoom(&old), None);
        assert_eq!(restored.picture_zoom(&file_key(&new)), Some(ActualSize));
        assert_eq!(restored.picture_zoom(&other), Some(FitWidth));
        assert_eq!(restored.picture_zoom_modes.len(), 2);
        assert_eq!(
            restored.file_zoom(&file_key(&new), config::ZoomSlot::Picture),
            Some(1.25)
        );
        assert_eq!(
            restored.file_zoom(&file_key(&new), config::ZoomSlot::Source),
            Some(0.85)
        );
        assert_eq!(restored.file_zoom(&old, config::ZoomSlot::Picture), None);
        Ok(())
    }

    #[test]
    fn keep_live_buffer_and_session_slots() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let old = dir.path().join("原稿.md");
        let new = dir.path().join("新文件.md");
        std::fs::write(&old, "hello")?;
        let mut a = AppState::new(true);
        let file = std::rc::Rc::new(std::cell::RefCell::new(TextFile::load(Some(old.clone()))?));
        file.borrow_mut().buf.replace(0..0, "修改");
        for i in [1, 2] {
            let mut s = TextSession::new(file.clone(), &a.config, false);
            s.flow.head = i * 3;
            a.sessions.insert(
                i as TabId,
                TabEntry {
                    owner: 1u64.into(),
                    tree: None,
                    content: TabContent::Text(s),
                },
            );
        }
        let mut pdf = test_session();
        Arc::make_mut(&mut pdf.meta).path = old.clone();
        a.sessions.insert(
            3,
            TabEntry {
                owner: 1u64.into(),
                tree: None,
                content: TabContent::Pdf(pdf),
            },
        );
        a.config.recent_files.push(old.clone());
        a.config.bookmarks.push(Bookmark {
            path: old.clone(),
            page: 3,
            page_count: 10,
            zoom: 1.5,
            rotation: Default::default(),
            page_offset_x: None,
            page_offset_y: Some(-8.),
        });
        a.config.text_bookmarks.push(TextBookmark {
            path: old.clone(),
            byte_offset: 5,
            ..Default::default()
        });
        a.config.spread_bookmarks.push(config::SpreadBookmark {
            path: old.clone(),
            mode: config::PageLayoutMode::Double,
            order: config::SpreadOrder::RightToLeft,
            cover: true,
        });
        a.config.keep_open_files = true;
        a.config.store_session(vec![old.clone(), old.clone()], 1);
        a.config.add_workspace("A", vec![old.clone()]);
        a.config.workspaces[0].prefs.keep_open_files = true;
        a.config.workspaces[0]
            .prefs
            .store_session(vec![old.clone()], 0);
        a.config.favorites[0].paths.push(old.clone());
        remap_sessions(&mut a, &file_key(&old), &new);
        assert_eq!(a.config.last_session.files, [new.clone(), new.clone()]);
        assert_eq!(a.config.last_session.active, 1);
        assert_eq!(a.config.workspaces[0].paths[0], new);
        assert_eq!(a.config.workspaces[0].prefs.last_session.files[0], new);
        assert_eq!(a.config.favorites[0].paths[0], new);
        assert_eq!(a.config.recent_files[0], new);
        assert_eq!(a.config.bookmarks[0].path, new);
        assert_eq!(a.config.bookmarks[0].page_offset_y, Some(-8.));
        assert_eq!(a.config.text_bookmarks[0].path, new);
        assert_eq!(a.config.text_bookmarks[0].byte_offset, 5);
        assert_eq!(a.config.spread_bookmarks[0].path, new);
        assert_eq!(
            a.config.spread_bookmarks[0].order,
            config::SpreadOrder::RightToLeft
        );
        assert_eq!(file.borrow().buf.text(), "修改hello");
        assert_eq!(file.borrow().key, file_key(&new));
        assert!(file.borrow().is_dirty());
        file.borrow_mut().buf.undo();
        assert_eq!(file.borrow().buf.text(), "hello");
        assert_eq!(a.sessions[&1].text().unwrap().flow.head, 3);
        assert_eq!(a.sessions[&2].text().unwrap().flow.head, 6);
        assert_eq!(a.sessions[&3].pdf().unwrap().meta.path, new);
        Ok(())
    }
}
