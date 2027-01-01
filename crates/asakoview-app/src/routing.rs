//! 文件归属由独立工作区决定，不由「哪扇窗刚好在前台」决定。
//! 串行完成选窗/建窗，再交给原有后台加载器；并行双击不会同时判断“还没有普通窗口”。
use super::*;
use gpui::{WindowHandle, WindowId};

type Handle = WindowHandle<WorkspaceWindow>;

#[derive(Default)]
pub struct Router {
    named: HashMap<WindowId, (String, gpui::EntityId)>,
    // 设置使用同一工作区的偏好，但不算已打开的阅读器，也不接收文件。
    pub(super) panels: HashMap<WindowId, (String, gpui::EntityId)>,
    ordinary: Option<WindowId>,
    sender: Option<async_channel::Sender<Request>>,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Intent {
    #[default]
    Open,
    Edit,
    Batch,
    Settings(SettingsPage),
}
#[derive(Default)]
struct Request {
    intent: Intent,
    paths: Vec<PathBuf>,
    // 只有用户明确点击「打开工作区」时，才覆盖自动分流偏好。
    group: Option<String>,
}

impl Router {
    pub fn is_open(&self, name: &str) -> bool {
        self.named.values().any(|(n, _)| n == name)
    }
    pub fn closed(&mut self, id: WindowId) {
        self.named.remove(&id);
        self.panels.remove(&id);
        if self.ordinary == Some(id) {
            self.ordinary = None;
        }
    }
    pub fn rename(&mut self, old: &str, new: &str) {
        for (name, _) in self
            .named
            .values_mut()
            .chain(self.panels.values_mut())
            .filter(|(name, _)| name == old)
        {
            *name = new.to_owned();
        }
    }
    pub fn reconcile(&mut self, config: &AppConfig) {
        self.panels
            .retain(|_, (name, _)| config.workspaces.iter().any(|g| g.name == *name));
        self.named
            .retain(|_, (name, _)| config.workspaces.iter().any(|g| g.name == *name));
    }
    pub fn scope(&self, id: gpui::EntityId) -> Option<&str> {
        self.named
            .values()
            .chain(self.panels.values())
            .find(|(_, entity)| *entity == id)
            .map(|(name, _)| name.as_str())
    }
    pub fn name(&self, w: &Window) -> Option<&str> {
        self.named
            .get(&w.window_handle().window_id())
            .or_else(|| self.panels.get(&w.window_handle().window_id()))
            .map(|(name, _)| name.as_str())
    }
    pub fn settings(&self, name: String) {
        self.open_settings(Some(name), SettingsPage::System);
    }
    pub fn open_settings(&self, group: Option<String>, page: SettingsPage) -> bool {
        self.sender.as_ref().is_some_and(|tx| {
            tx.try_send(Request {
                intent: Intent::Settings(page),
                group,
                paths: vec![],
            })
            .is_ok()
        })
    }
    pub fn request(&self, paths: Vec<PathBuf>, group: Option<String>) {
        if let Some(tx) = &self.sender {
            let _ = tx.try_send(Request {
                paths,
                group,
                ..Default::default()
            });
        }
    }
}

// 按路径组件比较，D:\Bookshelf 不属于 D:\Books。最长路径优先，同一路径按分组顺序。
// 不在 UI 线程做 canonicalize 或访问断开的网络共享。
pub fn owner(c: &AppConfig, path: &Path) -> Option<String> {
    if !c.route_workspaces {
        return None;
    }
    let key = file_key(path);
    let mut best = None;
    let mut depth = 0;
    for g in &c.workspaces {
        for root in &g.paths {
            let root = file_key(root);
            if key.starts_with(&root) && root.components().count() > depth {
                depth = root.components().count();
                best = Some(g.name.clone());
            }
        }
    }
    best
}

// 0.12 的收藏分组只迁移一次。复制路径，之后两边编辑互不影响。
pub fn migrate(c: &mut AppConfig) {
    let legacy: Vec<_> = c
        .favorites
        .iter_mut()
        .filter(|g| g.workspace)
        .map(|g| {
            g.workspace = false;
            (g.name.clone(), g.paths.clone())
        })
        .collect();
    let mut upgraded = false;
    for (name, paths) in legacy {
        if c.workspaces.iter().any(|g| g.name == name) {
            continue;
        }
        // 旧版分组强制记住并恢复会话，母版不同才需补差；其余字段留空。
        c.add_workspace(&name, paths);
        for (key, enabled) in [
            ("keep_open_files", c.keep_open_files),
            ("restore_last_session", c.restore_last_session),
        ] {
            if !enabled {
                c.set_leaf(Some(&name), key, true).expect("迁移会话开关");
            }
        }
        upgraded = true;
    }
    if upgraded && c.keep_open_files {
        let previous = std::mem::take(&mut c.last_session);
        let mut scopes: HashMap<Option<String>, Vec<usize>> = HashMap::new();
        for (index, path) in previous.files.iter().enumerate() {
            let name = owner(c, path);
            if index == previous.active {
                c.focused_workspace.clone_from(&name);
            }
            scopes.entry(name).or_default().push(index);
        }
        for (name, indices) in scopes {
            let prefs = c.prefs_mut(name.as_deref());
            prefs.resume_on_start = true;
            prefs.store_snapshot(previous.project_indices(&indices));
        }
    }
}

#[derive(Default)]
struct Batch {
    windows: Vec<config::SavedSegment>,
    slots: tabbar::model::Restore,
    name: Option<String>,
    paths: Vec<PathBuf>,
    active: Option<usize>,
    separate: bool,
}
// 旧版无窗口段时整批恢复；段内重新编号，焦点窗最后呈现。未覆盖区间也不能丢文件。
fn segments(name: Option<String>, saved: config::LastSession) -> Vec<Batch> {
    let multi = !saved.windows.is_empty();
    let mut parts = vec![];
    let mut start = 0;
    for w in &saved.windows {
        if start < w.first {
            parts.push((start, w.first, None, false));
        }
        start = w.first + w.len;
        parts.push((w.first, start, w.active, w.focused));
    }
    if start < saved.files.len() || parts.is_empty() {
        parts.push((start, saved.files.len(), None, false));
    }
    parts.sort_by_key(|p| p.3);
    parts
        .into_iter()
        .map(|(a, b, active, _)| {
            let projected = saved.project_indices(&(a..b).collect::<Vec<_>>());
            let mut batch = Batch {
                name: name.clone(),
                paths: projected.files,
                active: Some(active.map_or(projected.active, |i| i - a)),
                separate: multi,
                ..Default::default()
            };
            batch.slots.runs = projected.groups;
            batch
        })
        .collect()
}
fn resume(c: &AppConfig) -> Vec<Batch> {
    let mut groups = vec![];
    for (name, p) in std::iter::once((None, &c.ordinary)).chain(
        c.workspaces
            .iter()
            .map(|g| (Some(g.name.clone()), &g.prefs)),
    ) {
        if !p.resume_on_start {
            continue;
        }
        let saved = p.startup(vec![]);
        if !saved.files.is_empty()
            || (name.is_some() && p.keep_open_files && p.restore_last_session)
        {
            groups.extend(segments(name, saved));
        }
    }
    groups.sort_by_key(|b| b.name == c.focused_workspace);
    if groups.is_empty() {
        groups.push(Batch::default());
    }
    groups
}
fn batches(c: &AppConfig, req: Request) -> Vec<Batch> {
    if req.group.is_some() {
        let name = req
            .group
            .or_else(|| req.paths.first().and_then(|p| owner(c, p)));
        return vec![Batch {
            name,
            paths: req.paths,
            ..Default::default()
        }];
    }
    let mut groups: Vec<Batch> = vec![];
    for path in req.paths {
        let name = owner(c, &path);
        let separate = c.prefs(name.as_deref()).open_in_new_window;
        if let Some(b) = groups.iter_mut().find(|b| !separate && b.name == name) {
            b.paths.push(path);
        } else {
            groups.push(Batch {
                name,
                paths: vec![path],
                separate,
                ..Default::default()
            });
        }
    }
    if groups.is_empty() {
        groups.push(Batch::default());
    }
    groups
}
// 手动打开已有工作区只聚焦。首次打开优先上次标签；显式文件必须可见且不重复添加。
fn prepare(c: &AppConfig, b: &mut Batch, already_open: bool) {
    let Some(name) = &b.name else { return };
    if already_open || b.active.is_some() {
        return;
    }
    let Some(g) = c.workspaces.iter().find(|g| g.name == *name) else {
        return;
    };
    let saved = g.prefs.startup(vec![]);
    if saved.files.is_empty() {
        if b.paths.is_empty() {
            b.paths.clone_from(&g.paths);
        }
        return;
    }
    if b.paths.iter().any(|p| DocumentKind::from_path(p).is_none()) {
        return;
    }
    b.windows = saved.windows;
    b.slots.runs = saved.groups;
    let requested = std::mem::replace(&mut b.paths, saved.files);
    b.active = Some(saved.active);
    for path in requested {
        let key = file_key(&path);
        let index = b
            .paths
            .iter()
            .position(|p| file_key(p) == key)
            .unwrap_or_else(|| {
                b.paths.push(path);
                b.paths.len() - 1
            });
        b.active = Some(index);
        if let Some(last) = b.windows.last_mut() {
            // 用户显式打开的新文件附到最后一段；已有同路径签只改相应段的活动项。
            last.len = b.paths.len() - last.first;
            for segment in &mut b.windows {
                segment.focused = (segment.first..segment.first + segment.len).contains(&index);
                if segment.focused {
                    segment.active = Some(index);
                }
            }
        }
    }
}

fn find(b: &Batch, cx: &App) -> Option<Handle> {
    if b.separate {
        return None;
    }
    let r = &app(cx).routing;
    cx.windows()
        .into_iter()
        .filter(|h| r.named.get(&h.window_id()).map(|(n, _)| n) == b.name.as_ref())
        .filter_map(|h| {
            h.downcast::<WorkspaceWindow>()
                .map(|win| (h.window_id(), win))
        })
        .filter(|(_, h)| {
            h.read(cx)
                .is_ok_and(|view| view.closing.is_none() && !view.has_image_editor(cx))
        })
        .max_by_key(|(id, _)| (Some(*id) == r.ordinary, Some(*id) == app(cx).focused))
        .map(|(_, h)| h)
}

fn deliver(
    view: &mut WorkspaceWindow,
    mut b: Batch,
    dirs: Vec<PathBuf>,
    w: &mut Window,
    cx: &mut Context<WorkspaceWindow>,
) {
    if app(cx).updates.restarting {
        return;
    }
    let id = w.window_handle().window_id();
    let entity = cx.entity_id();
    view.parked = false;
    let r = &mut state(cx).routing;
    if let Some(name) = b.name {
        // open_window 时路由尚未绑定，首次投递才知道命名工作区的有效值。
        // 向同一窗口继续投递文件不能重置刚刚手动改变的栏。
        if r.named.insert(id, (name, entity)).is_none() {
            view.init_window_panels(cx);
        }
    } else if !b.separate || r.ordinary.is_none() {
        r.ordinary = Some(id);
    }
    for path in dirs.iter().filter(|_| b.active.is_none()).cloned() {
        if let Some(&tab_id) = view.nav.tabs.iter().find(|&&i| {
            let item = tab(cx, i);
            matches!(item.content, TabContent::Home)
                && item
                    .tree
                    .as_ref()
                    .is_some_and(|t| file_key(&t.root) == file_key(&path))
        }) {
            view.activate(tab_id, w, cx);
        } else {
            view.show_directory(path, false, w, cx);
        }
    }
    if b.active.is_none() && !b.separate {
        let mut focus = None;
        let mut seen = HashSet::new();
        b.paths.retain(|p| {
            let k = file_key(p);
            if let Some(&tab_id) = view
                .nav
                .tabs
                .iter()
                .find(|&&i| tab(cx, i).path().is_some_and(|p| file_key(&p) == k))
            {
                focus = Some(tab_id);
                false
            } else {
                seen.insert(k) && !view.pending.contains_key(&file_key(p))
            }
        });
        if b.paths.is_empty()
            && let Some(tab_id) = focus
        {
            view.modal = Modal::None;
            view.activate(tab_id, w, cx);
        }
    }
    view.load_batch(
        b.paths,
        b.active,
        tree::OpenAt::Folders(dirs),
        b.slots,
        w,
        cx,
    );
    cx.notify();
}

/// 编辑请求绕过普通文件去重、工作区恢复和停放窗口复用。冷启动的首窗本身就是
/// 刚创建的空窗，只有它可以直接接手；后续每次明确发起编辑都创建独立原生窗口。
pub(crate) async fn open_editor(
    initial: Option<Handle>,
    request: picture::EditRequest,
    cx: &mut gpui::AsyncApp,
) -> Option<TabId> {
    let h = match initial {
        Some(h) => h,
        None => match cx
            .update(|cx| open_window(Some(default_window_bounds(cx)), None, false, cx))
            .await
        {
            Ok(h) => h,
            Err(e) => {
                #[cfg(windows)]
                instance::alert(&e);
                #[cfg(not(windows))]
                eprintln!("{e}");
                return None;
            }
        },
    };
    let batch = h
        .update(cx, |v, w, cx| v.open_image_editor(request, w, cx))
        .ok()?;
    present(h, cx);
    batch
}

fn present(h: Handle, cx: &mut gpui::AsyncApp) {
    // ShowWindow 会同步派发 WM_SIZE / WM_ACTIVATE，在 GPUI 的 update 借用结束后再调用。
    #[cfg(windows)]
    if let Ok(Some(hwnd)) = h.update(cx, |_, w, cx| {
        sample_system_theme(cx);
        (!app(cx).isolated()).then(|| tray::native(w)).flatten()
    }) {
        tray::present(hwnd, true);
    }
}

pub fn start(
    first: Handle,
    files: Vec<PathBuf>,
    intent: Intent,
    hidden: bool,
    incoming: async_channel::Receiver<(Intent, Vec<PathBuf>)>,
    cx: &mut App,
) {
    let (tx, rx) = async_channel::unbounded();
    state(cx).routing.sender = Some(tx.clone());
    cx.spawn(async move |_| {
        while let Ok((intent, paths)) = incoming.recv().await {
            if tx
                .send(Request {
                    paths,
                    group: None,
                    intent,
                })
                .await
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        let mut initial = Some(first);
        let mut first_request = Some(Request {
            paths: files,
            group: None,
            intent,
        });
        let mut collecting: Option<(Instant, TabId)> = None;
        loop {
            let job = match first_request.take() {
                Some(first) => first,
                None => match rx.recv().await {
                    Ok(next) => next,
                    Err(_) => break,
                },
            };
            if cx.update(|cx| app(cx).updates.restarting) {
                continue;
            }
            if let Intent::Settings(page) = job.intent {
                show_settings(job.group, page, None, cx).await;
                continue;
            }
            // 经典菜单多选可能逐张启动进程；首项不等待，后续只追加到原有且尚未操作的队列。
            let previous = collecting.take();
            if matches!(job.intent, Intent::Edit | Intent::Batch) {
                let single = job.intent == Intent::Batch && job.paths.len() == 1;
                if single
                    && let Some((start, id)) = previous
                    && start.elapsed() < Duration::from_millis(350)
                    && cx.update(|cx| WorkspaceWindow::extend_explorer_batch(id, &job.paths[0], cx))
                {
                    collecting = previous;
                    continue;
                }
                let request = if job.intent == Intent::Batch {
                    picture::EditRequest::batch(job.paths)
                } else {
                    picture::EditRequest::Images(job.paths)
                };
                let opened = open_editor(initial.take(), request, cx).await;
                if single && let Some(id) = opened {
                    collecting = Some((Instant::now(), id));
                }
                continue;
            }
            let startup = initial.is_some();
            let mut parked = cx.update(|cx| {
                cx.windows()
                    .into_iter()
                    .filter_map(|h| h.downcast::<WorkspaceWindow>())
                    .find(|h| h.read(cx).is_ok_and(|v| v.parked))
            });
            let wake = (startup || parked.is_some()) && job.group.is_none() && job.paths.is_empty();
            let groups = cx.update(|cx| {
                if wake {
                    resume(&app(cx).config)
                } else {
                    batches(&app(cx).config, job)
                }
            });
            let mut queue = std::collections::VecDeque::from(groups);
            while let Some(mut b) = queue.pop_front() {
                if !cx.update(|cx| {
                    let a = app(cx);
                    if let Some(name) = &b.name
                        && !a.config.workspaces.iter().any(|g| g.name == *name)
                    {
                        return false;
                    }
                    let open = b.name.as_deref().is_some_and(|n| a.routing.is_open(n));
                    prepare(&a.config, &mut b, open);
                    true
                }) {
                    continue;
                }
                if b.windows.len() > 1 {
                    // 手动重开多窗工作区与冷启动走同一投影；已经拆过的批次不再二次拆分。
                    let snapshot = config::LastSession {
                        files: b.paths,
                        active: b.active.unwrap_or(0),
                        windows: b.windows,
                        groups: b.slots.runs,
                    };
                    for part in segments(b.name, snapshot).into_iter().rev() {
                        queue.push_front(part);
                    }
                    continue;
                }
                let minimized = startup && hidden;
                let dirs = if !b.paths.is_empty() {
                    let paths = std::mem::take(&mut b.paths);
                    let active = b.active;
                    let runs = std::mem::take(&mut b.slots.runs);
                    let (dirs, files, positions, active, runs) = cx
                        .background_spawn(async move {
                            // 清理确实丢失的成员时同时投影组和活动项。读盘竞态仍由 load_batch 的原序号保护。
                            let (paths, active, runs) = if let Some(active) = active {
                                let kept = paths
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, p)| p.exists())
                                    .map(|(i, _)| i)
                                    .collect::<Vec<_>>();
                                let saved = config::LastSession {
                                    files: paths,
                                    active,
                                    groups: runs,
                                    ..Default::default()
                                }
                                .project_indices(&kept);
                                (saved.files, Some(saved.active), saved.groups)
                            } else {
                                (paths, None, runs)
                            };
                            let mut dirs = vec![];
                            let mut files = vec![];
                            let mut positions = HashSet::new();
                            for (i, p) in paths.into_iter().enumerate() {
                                if p.is_dir() {
                                    dirs.push(p.clone());
                                    if active.is_none() {
                                        continue;
                                    }
                                    positions.insert(i);
                                }
                                files.push(p);
                            }
                            (dirs, files, positions, active, runs)
                        })
                        .await;
                    b.slots.runs = runs;
                    b.active = active;
                    b.slots.directories = positions;
                    b.paths = files;
                    dirs
                } else {
                    vec![]
                };
                let existing = initial
                    .take()
                    .or_else(|| cx.update(|cx| find(&b, cx)))
                    .or_else(|| parked.take());
                let h = match existing {
                    Some(h) => h,
                    None => match cx.update(|cx| open_window(None, None, minimized, cx)).await {
                        Ok(h) => h,
                        Err(e) => {
                            #[cfg(windows)]
                            instance::alert(&e);
                            continue;
                        }
                    },
                };
                let _ = h.update(cx, |v, w, cx| deliver(v, b, dirs, w, cx));
                if !minimized {
                    present(h, cx);
                }
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use asakoview_core::config::Workspace;
    fn config() -> AppConfig {
        let mut c = AppConfig::default();
        for path in ["books", "books/math", "books/math/one.pdf"] {
            c.workspaces.push(Workspace {
                prefs: WindowPrefs::workspace(),
                name: path.into(),
                paths: vec![path.into()],
            });
        }
        c
    }
    #[test]
    fn routing_is_component_aware_and_optional() {
        let mut c = config();
        assert_eq!(owner(&c, Path::new("bookshelf/x.pdf")), None);
        assert_eq!(
            owner(&c, Path::new("books/math/x.pdf")).as_deref(),
            Some("books/math")
        );
        assert_eq!(
            owner(&c, Path::new("books/math/one.pdf")).as_deref(),
            Some("books/math/one.pdf")
        );
        c.route_workspaces = false;
        assert_eq!(owner(&c, Path::new("books/x.pdf")), None);
    }
    #[test]
    fn only_active_workspaces_resume_and_explicit_file_wins() {
        let mut c = config();
        c.keep_open_files = true;
        c.ordinary.store_session(vec!["temp.pdf".into()], 0);
        let p = &mut c.workspaces[0].prefs;
        p.store_session(vec!["books/a.pdf".into(), "books/c.pdf".into()], 1);
        assert_eq!(resume(&c).len(), 1);
        c.workspaces[0].prefs.resume_on_start = true;
        c.focused_workspace = Some("books".into());
        let groups = resume(&c);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[1].active, Some(1));
        let mut b = batches(
            &c,
            Request {
                paths: vec!["books/a.pdf".into()],
                ..Default::default()
            },
        )
        .remove(0);
        prepare(&c, &mut b, false);
        assert_eq!(b.active, Some(0));
        assert_eq!(b.paths.len(), 2);
        c.workspaces[0].prefs.keep_open_files = false;
        let mut b = Batch {
            name: Some("books".into()),
            paths: vec!["books/new.pdf".into()],
            ..Default::default()
        };
        prepare(&c, &mut b, false);
        assert_eq!(b.paths.len(), 1);
    }

    #[test]
    fn split_duplicate_paths_into_focused_segments() {
        let s = config::LastSession {
            files: vec![
                "a.pdf".into(),
                "folder".into(),
                "a.pdf".into(),
                "missing".into(),
            ],
            active: 0,
            groups: vec![
                config::SavedRun {
                    first: 0,
                    len: 2,
                    ..Default::default()
                },
                config::SavedRun {
                    first: 2,
                    len: 2,
                    ..Default::default()
                },
            ],
            windows: vec![
                config::SavedSegment {
                    first: 0,
                    len: 2,
                    active: Some(0),
                    focused: true,
                },
                config::SavedSegment {
                    first: 2,
                    len: 2,
                    active: Some(3),
                    focused: false,
                },
            ],
        };
        let batches = segments(None, s);
        assert_eq!(batches.len(), 2);
        assert!(
            batches
                .iter()
                .all(|b| b.separate && b.slots.runs[0].first == 0)
        );
        assert_eq!(batches[0].active, Some(1));
        assert_eq!(batches[1].active, Some(0));
        assert_eq!(batches[1].paths[1], PathBuf::from("folder"));
    }
    #[test]
    fn legacy_favorites_split_once_without_aliasing() {
        let mut c = AppConfig::default();
        c.favorites[0].workspace = true;
        c.favorites[0].paths.push("reading".into());
        c.keep_open_files = true;
        c.store_session(vec!["temp.pdf".into(), "reading/book.pdf".into()], 1);
        migrate(&mut c);
        assert_eq!(c.focused_workspace.as_deref(), Some("我的收藏"));
        assert_eq!(c.last_session.files, vec![PathBuf::from("temp.pdf")]);
        assert_eq!(
            c.workspaces[0].prefs.last_session.files,
            vec![PathBuf::from("reading/book.pdf")]
        );
        c.favorites[0].paths.clear();
        migrate(&mut c);
        assert_eq!(c.workspaces.len(), 1);
        assert_eq!(
            owner(&c, Path::new("reading/new.pdf")).as_deref(),
            Some("我的收藏")
        );
        c.workspaces.clear();
        migrate(&mut c);
        assert!(c.workspaces.is_empty());
    }

    #[test]
    fn explicit_workspace_is_independent_of_auto_route_and_regular_window() {
        let mut c = config();
        c.route_workspaces = false;
        c.open_in_new_window = true;
        let mut b = batches(
            &c,
            Request {
                group: Some("books".into()),
                ..Default::default()
            },
        )
        .remove(0);
        assert!(!b.separate);
        prepare(&c, &mut b, true);
        assert!(b.paths.is_empty());
        prepare(&c, &mut b, false);
        assert_eq!(b.paths, vec![PathBuf::from("books")]);
        let explicit = batches(
            &c,
            Request {
                paths: vec!["books/a.pdf".into(), "books/b.pdf".into()],
                ..Default::default()
            },
        );
        assert_eq!(explicit.len(), 2);
        assert_eq!(explicit[0].name, None);
    }
}

/// 不能只测 WindowPrefs：生产路由在构造器返回以后才知道窗口属于哪个工作区。
#[cfg(windows)]
#[test]
#[ignore = "Windows GPUI：命名工作区首次投递及草稿另存为 Markdown"]
fn workspace_panel_defaults() -> anyhow::Result<()> {
    use anyhow::ensure;
    use std::{
        cell::RefCell,
        rc::Rc,
        time::{Duration, Instant},
    };
    crate::window::native_tests::run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let file = Rc::new(RefCell::new(TextFile::draft("未命名.txt".into())?));
        let scope = Some("写作");
        let id = reader.update(cx, |v, w, cx| -> anyhow::Result<_> {
            let a = state(cx);
            a.config.add_workspace("写作", vec![]);
            a.config.set_leaf(scope, "toolbar_folded", true)?;
            a.config.set_leaf(scope, "sidebar_open", true)?;
            a.config
                .set_leaf(scope, "sidebar_panel", config::SidebarPanel::Thumbnails)?;
            Preference::ToolbarCollapseButton.apply(a, scope)?;
            deliver(
                v,
                Batch {
                    name: Some("写作".into()),
                    ..Default::default()
                },
                vec![],
                w,
                cx,
            );
            ensure!(v.toolbar_folded && v.side && v.drawer == 1);
            ensure!(
                !v.preferences(cx).show_toolbar_collapse_button
                    && app(cx).config.show_toolbar_collapse_button
            );
            v.add_text(file.clone(), true, false, None, w, cx);
            let id = v.nav.reading().unwrap();
            ensure!(
                v.toolbar_progress(false, cx) == 0.
                    && v.drawer != 1
                    && v.preferences(cx).sidebar_panel == config::SidebarPanel::Thumbnails
            );
            // 草稿打开后才更新工作区初值。另存成功时应取最新值，而不是构造时的旧值。
            state(cx)
                .config
                .set_leaf(scope, "markdown_format_folded", true)?;
            v.write_text(
                id,
                file.clone(),
                save::Destination::picked(tmp.path().join("记事.md"), true)?,
                None,
                w,
                cx,
            );
            Ok(id)
        })??;
        let start = Instant::now();
        while file.borrow().saving {
            ensure!(start.elapsed() < Duration::from_secs(8));
            cx.background_executor()
                .timer(Duration::from_millis(20))
                .await;
        }
        reader.update(cx, |v, w, cx| -> anyhow::Result<()> {
            let s = tab(cx, id).text().unwrap();
            ensure!(
                s.file.borrow().writing_markdown()
                    && s.format_folded
                    && s.format_open.value() == 0.
            );
            v.set_toolbar_folded(false, cx);
            ensure!(!v.preferences(cx).toolbar_folded && !app(cx).config.toolbar_folded);
            // F11 只改总开关和本窗临时展开；同一作用域再投递不能重种上栏。
            v.set_toolbar_folded(true, cx);
            v.act(Cmd::BarsToggle, w, cx);
            v.act(Cmd::BarsToggle, w, cx);
            deliver(
                v,
                Batch {
                    name: Some("写作".into()),
                    ..Default::default()
                },
                vec![],
                w,
                cx,
            );
            ensure!(
                !v.toolbar_folded
                    && v.preferences(cx).toolbar_folded
                    && !app(cx).config.toolbar_folded
            );
            Ok(())
        })??;
        Ok(())
    })
}
