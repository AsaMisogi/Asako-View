//! 文件归属由收藏分组决定，不由「哪扇窗刚好在前台」决定。
//! 串行完成选窗/建窗，再交给原有后台加载器；并行双击不会同时判断“还没有普通窗口”。
use super::*;
use gpui::{WindowHandle, WindowId};

type Handle = WindowHandle<WorkspaceWindow>;

#[derive(Default)]
pub struct Router {
    named: HashMap<WindowId, String>,
    ordinary: Option<WindowId>,
    sender: Option<async_channel::Sender<Request>>,
}

struct Request {
    paths: Vec<PathBuf>,
    // 只有用户在收藏夹明确点击「打开工作区」时，才覆盖自动分流偏好。
    group: Option<String>,
}

impl Router {
    pub fn closed(&mut self, id: WindowId) {
        self.named.remove(&id);
        if self.ordinary == Some(id) {
            self.ordinary = None;
        }
    }
    pub fn rename(&mut self, old: &str, new: &str) {
        for name in self.named.values_mut().filter(|name| *name == old) {
            *name = new.to_owned();
        }
    }
    pub fn reconcile(&mut self, config: &AppConfig) {
        self.named.retain(|_, name| {
            config
                .favorites
                .iter()
                .any(|g| g.workspace && g.name == *name)
        });
    }
    pub fn name(&self, w: &Window) -> Option<&str> {
        self.named
            .get(&w.window_handle().window_id())
            .map(String::as_str)
    }
    pub fn request(&self, paths: Vec<PathBuf>, group: Option<String>) {
        if let Some(tx) = &self.sender {
            let _ = tx.try_send(Request { paths, group });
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
    for g in c.favorites.iter().filter(|g| g.workspace) {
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

#[derive(Default)]
struct Batch {
    name: Option<String>,
    paths: Vec<PathBuf>,
    active: Option<usize>,
    separate: bool,
}

fn batches(c: &AppConfig, req: Request, restore: Option<usize>) -> Vec<Batch> {
    let mut groups: Vec<Batch> = vec![];
    let separate = req.group.is_none() && restore.is_none() && c.open_in_new_window;
    for (i, path) in req.paths.into_iter().enumerate() {
        let name = req.group.clone().or_else(|| owner(c, &path));
        let pos = groups.iter().position(|b| !separate && b.name == name);
        let batch = if let Some(pos) = pos {
            &mut groups[pos]
        } else {
            groups.push(Batch {
                name,
                separate,
                ..Default::default()
            });
            groups.last_mut().unwrap()
        };
        if restore == Some(i) {
            batch.active = Some(batch.paths.len());
        }
        batch.paths.push(path);
    }
    if groups.is_empty() {
        groups.push(Batch {
            name: req.group,
            ..Default::default()
        });
    }
    // 恢复时最后激活原来正在读的那一组，组内仍用原下标，保留重复标签。
    if restore.is_some() {
        groups.sort_by_key(|g| g.active.is_some());
        for g in &mut groups {
            g.active.get_or_insert(0);
        }
    }
    groups
}

fn find(b: &Batch, cx: &App) -> Option<Handle> {
    if b.separate {
        return None;
    }
    let r = &app(cx).routing;
    cx.windows()
        .into_iter()
        .filter(|h| r.named.get(&h.window_id()) == b.name.as_ref())
        .filter_map(|h| {
            h.downcast::<WorkspaceWindow>()
                .map(|win| (h.window_id(), win))
        })
        .filter(|(_, h)| h.read(cx).is_ok_and(|view| view.closing.is_none()))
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
    let id = w.window_handle().window_id();
    let r = &mut state(cx).routing;
    if let Some(name) = b.name {
        r.named.insert(id, name.clone());
        view.shelf.select_workspace(name);
    } else if !b.separate || r.ordinary.is_none() {
        r.ordinary = Some(id);
    }
    for path in dirs {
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
    view.load_tabs(b.paths, b.active, w, cx);
    cx.notify();
}

pub fn start(
    first: Handle,
    files: Vec<PathBuf>,
    restore: Option<usize>,
    hidden: bool,
    incoming: async_channel::Receiver<Vec<PathBuf>>,
    cx: &mut App,
) {
    let (tx, rx) = async_channel::unbounded();
    state(cx).routing.sender = Some(tx.clone());
    cx.spawn(async move |_| {
        while let Ok(paths) = incoming.recv().await {
            if tx.send(Request { paths, group: None }).await.is_err() {
                break;
            }
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        let mut initial = Some(first);
        let mut job = Request {
            paths: files,
            group: None,
        };
        loop {
            let startup = initial.is_some();
            let groups =
                cx.update(|cx| batches(&app(cx).config, job, if startup { restore } else { None }));
            for mut b in groups {
                let minimized = startup && hidden;
                let dirs = if b.active.is_none() && !b.paths.is_empty() {
                    let paths = std::mem::take(&mut b.paths);
                    let (dirs, files) = cx
                        .background_spawn(async move {
                            paths.into_iter().partition::<Vec<_>, _>(|p| p.is_dir())
                        })
                        .await;
                    b.paths = files;
                    dirs
                } else {
                    vec![]
                };
                let existing = initial.take().or_else(|| cx.update(|cx| find(&b, cx)));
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
                #[cfg(windows)]
                if !minimized && let Ok(Some(hwnd)) = h.update(cx, |_, w, _| tray::native(w)) {
                    // ShowWindow 可同步触发窗口回调，必须在 GPUI update 借用之外。
                    use windows_sys::Win32::UI::WindowsAndMessaging::*;
                    unsafe {
                        ShowWindow(
                            hwnd,
                            if IsIconic(hwnd) != 0 {
                                SW_RESTORE
                            } else {
                                SW_SHOW
                            },
                        );
                        SetForegroundWindow(hwnd);
                    }
                }
            }
            let Ok(next) = rx.recv().await else {
                break;
            };
            job = next;
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use asakoview_core::config::FavoriteGroup;
    fn config() -> AppConfig {
        let mut c = AppConfig::default();
        for path in ["books", "books/math", "books/math/one.pdf"] {
            c.favorites.push(FavoriteGroup {
                name: path.into(),
                workspace: true,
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
    fn restore_groups_without_losing_order_or_active_slot() {
        let mut c = config();
        c.open_in_new_window = true;
        let req = || Request {
            paths: ["books/a.pdf", "b.pdf", "books/c.pdf"]
                .map(PathBuf::from)
                .to_vec(),
            group: None,
        };
        let groups = batches(&c, req(), Some(2));
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[1].active, Some(1));
        assert_eq!(batches(&c, req(), None).len(), 3);
    }
}
