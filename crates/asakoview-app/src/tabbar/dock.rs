//! 鼠标由源窗捕获。先在屏幕坐标中找可见的目标，再以目标窗的逻辑像素算插槽。
use super::*;
use gpui::{WindowHandle, WindowId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabDockTarget {
    pub source_window: WindowId,
    pub target_window: WindowId,
    pub insert_index: usize,
    /// Some 表示现有栏的局部缝隙，区别于正文边缘的新增栏 column。
    pub pane: Option<usize>,
    // None：目标标签栏插槽。Some：保留原活动内容，在正文插入指定栏。
    pub column: Option<usize>,
    pub tab_id: TabId,
    // 跨窗只传插入线颜色；目标窗不借用源窗的 Mount，也不把临时样式带到新页面。
    pub accent: Option<u32>,
    pub join: Option<GroupId>,
    pub bundle: Option<GroupId>,
    pub stacked: bool,
}

pub(super) fn set_target(next: Option<TabDockTarget>, cx: &mut App) {
    if app(cx).tab_dock != next {
        state(cx).tab_dock = next;
        // 只在切换目标、插槽或取消时重绘其他窗口，不跟着每次鼠标移动全局重绘。
        cx.refresh_windows();
    }
}

pub fn window_closed(cx: &mut App, id: WindowId) {
    state(cx).routing.closed(id);
    if app(cx)
        .tab_dock
        .is_some_and(|d| d.source_window == id || d.target_window == id)
    {
        set_target(None, cx);
    }
}

// WM_MOVE 和 WM_MOUSEMOVE 中的像素分别除过本窗的 DPI。跨屏时不能直接
// 减两扇窗的 bounds().origin；取客户区原点也能避开最大化窗口的隐形边框。
#[cfg(windows)]
fn origin(w: &Window) -> Option<Point<f32>> {
    use windows_sys::Win32::{Foundation::POINT, Graphics::Gdi::ClientToScreen};
    let hwnd = tray::native(w)?;
    let mut p = POINT::default();
    (unsafe { ClientToScreen(hwnd, &mut p) } != 0).then(|| point(p.x as f32, p.y as f32))
}

#[cfg(not(windows))]
fn origin(w: &Window) -> Option<Point<f32>> {
    Some(w.bounds().origin.map(f32::from))
}

fn scale(w: &Window) -> f32 {
    if cfg!(windows) { w.scale_factor() } else { 1. }
}

fn local(screen: Point<f32>, origin: Point<f32>, scale: f32) -> Point<Pixels> {
    ((screen - origin) / scale).map(px)
}

#[cfg(windows)]
fn exposed(w: &Window, screen: Point<f32>, origin: Point<f32>) -> bool {
    use windows_sys::Win32::{Foundation::POINT, UI::WindowsAndMessaging::*};
    let Some(hwnd) = tray::native(w) else {
        return false;
    };
    // 宽容区落在客户区外时，检查最靠近指针的栏内像素，不能穿透前景窗口。
    let width = f32::from(w.viewport_size().width) * scale(w);
    let p = POINT {
        x: screen
            .x
            .clamp(origin.x, origin.x + (width - 1.).max(0.))
            .round() as i32,
        y: screen.y.max(origin.y).round() as i32,
    };
    unsafe {
        IsIconic(hwnd) == 0
            && IsWindowVisible(hwnd) != 0
            && GetAncestor(WindowFromPoint(p), GA_ROOT) == hwnd
    }
}

fn others(w: &Window, cx: &App) -> impl Iterator<Item = WindowHandle<WorkspaceWindow>> + use<> {
    let source = w.window_handle().window_id();
    cx.windows()
        .into_iter()
        .filter(move |h| h.window_id() != source)
        .filter_map(|h| h.downcast::<WorkspaceWindow>())
}

impl Navigation {
    pub(super) fn apply_drop(&mut self, d: TabDockTarget) {
        if !self.tabs.contains(&d.tab_id) {
            return;
        }
        let group = d.bundle.and_then(|g| self.groups.group(g)).cloned();
        let ids = group
            .as_ref()
            .map_or_else(|| vec![d.tab_id], |g| self.members(g.id));
        if ids.len() == 1
            && group.is_none()
            && d.join.is_none()
            && self.tabs.get(d.insert_index) == Some(&d.tab_id)
            && self.groups.of(d.tab_id).is_none()
        {
            return;
        }
        self.place(
            &ids,
            Placement {
                index: d.insert_index,
                join: d.join,
            },
            group.as_ref(),
        );
        if let Some(g) = d.join {
            self.groups.change(g, true, |_| {});
        }
    }
}
impl WorkspaceWindow {
    fn accepts_tab(&self, id: TabId) -> bool {
        !self.parked
            && self.closing.is_none()
            && self.transferring.is_none()
            && !self.nav.tabs.contains(&id)
    }
    fn bar_slot(&self, p: Point<Pixels>, bundle: bool) -> Option<(Placement, Option<usize>)> {
        if self.strip.vertical
            && self.strip.view.w > 44.
            && !self.searches.query(SearchTarget::Tabs).is_empty()
            && p.x <= px(self.strip.view.w)
        {
            return None;
        }
        if let Some(split) = &self.split {
            if self.frame.bare {
                return None;
            }
            let (i, index) = if self.strip.vertical && self.strip.bounds().contains(&p) {
                self.strip.pane_hit(p, None)?
            } else {
                let i = split
                    .rects
                    .iter()
                    .position(|b| b.contains(&p) && p.y < b.top() + px(split.bar))?;
                self.tab_ui.panes.get(i)?.pane_hit(p, Some(i))?
            };
            return Some((Placement { index, join: None }, Some(i)));
        }
        if self.frame.bare
            || self.chrome.title.h == 0.
            || self.title_metrics.compact && !self.strip.vertical
        {
            return None;
        }
        self.strip.hit(&self.nav, p, bundle).map(|at| (at, None))
    }
    // 每个目标窗口用自己的 DPI 和几何，屏幕坐标只用于换窗。
    fn dock_at(
        &mut self,
        d: TabDrag,
        w: &Window,
        cx: &mut Context<Self>,
        tick: bool,
    ) -> Option<TabDockTarget> {
        let source_window = w.window_handle().window_id();
        let p = d.p;
        let id = d.id;
        let bundle = d.bundle.is_some();
        let accent = self.tab_look(id, cx).accent.map(u32::from);
        let make = |target_window, at: Placement, pane, column, stacked| TabDockTarget {
            source_window,
            target_window,
            tab_id: id,
            accent,
            insert_index: at.index,
            pane,
            join: at.join,
            column,
            bundle: d.bundle,
            stacked,
        };
        // 邻窗的容差区不得抢走指针已经离开源窗的真实目标。
        if p.x >= px(0.)
            && p.y >= px(0.)
            && let Some((at, pane)) = self.bar_slot(p, bundle)
        {
            self.dock_hover(p, at, pane, tick, cx);
            return Some(make(source_window, at, pane, None, false));
        }
        let screen = origin(w)? + p.map(f32::from) * scale(w);
        for h in others(w, cx) {
            let Ok(Some(dest)) = h.update(cx, |target, other, cx| {
                if !target.accepts_tab(id) {
                    return None;
                }
                let base = origin(other)?;
                let pos = local(screen, base, scale(other));
                #[cfg(windows)]
                if !app(cx).isolated() && !exposed(other, screen, base) {
                    return None;
                }
                let window = other.window_handle().window_id();
                if let Some((at, pane)) = target.bar_slot(pos, bundle) {
                    target.dock_hover(pos, at, pane, tick, cx);
                    return Some(make(window, at, pane, None, false));
                }
                if bundle {
                    return None;
                }
                let slot = target.column_slot(id, pos, other, cx)?;
                Some(make(
                    window,
                    Placement {
                        index: target.nav.tabs.len(),
                        join: None,
                    },
                    None,
                    Some(slot),
                    target.drop_stacked(pos),
                ))
            }) else {
                continue;
            };
            return Some(dest);
        }
        if bundle {
            return None;
        }
        self.column_slot(id, p, w, cx).map(|slot| {
            make(
                source_window,
                Placement::default(),
                None,
                Some(slot),
                self.drop_stacked(p),
            )
        })
    }
    fn dock_hover(
        &mut self,
        p: Point<Pixels>,
        at: Placement,
        pane: Option<usize>,
        tick: bool,
        cx: &mut Context<Self>,
    ) {
        // 边缘自动滚动只驱动指针所在栏，不改变另一栏的标签位置。
        let strip = pane
            .and_then(|i| self.tab_ui.panes.get_mut(i))
            .unwrap_or(&mut self.strip);
        if tick {
            let a = strip.coord(p);
            let speed =
                ((a - 28.).min(0.) + (28. + a - strip.span()).max(0.)).clamp(-28., 28.) * 0.45;
            let offset = (strip.offset + speed).clamp(0., strip.max);
            if offset != strip.offset {
                strip.offset = offset;
                cx.notify();
            }
        }
        let ui = &mut self.tab_ui;
        if let Some(g) = at.join {
            if let Some((old, start)) = ui.hovered
                && old == g
            {
                if start.elapsed() >= Duration::from_millis(400) && ui.preview != Some(g) {
                    ui.preview = Some(g);
                    cx.notify();
                }
            } else {
                ui.hovered = Some((g, Instant::now()));
            }
        } else {
            ui.hovered = None;
        }
    }
    pub(super) fn track_dock(&mut self, mut d: TabDrag, w: &Window, cx: &mut Context<Self>) {
        let dest = self.dock_at(d, w, cx, false);
        d.detach = dest.is_none_or(|t| t.target_window != t.source_window || t.column.is_some());
        set_target(dest, cx);
        self.drag = Some(Drag::Tab(d));
    }
    // 只有拖拽期间订阅节拍，鼠标静止在边缘也会连续滚动。
    pub(super) fn drag_ticks(&mut self, w: &Window, cx: &mut Context<Self>) {
        cx.spawn_in(w, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                if !this
                    .update_in(cx, |v, w, cx| {
                        let Some(Drag::Tab(d)) = v.drag else {
                            return false;
                        };
                        if !d.started {
                            return false;
                        }
                        let dest = v.dock_at(d, w, cx, true);
                        set_target(dest, cx);
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
    }
    pub(super) fn drop_tab(
        &mut self,
        mut d: TabDrag,
        p: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        d.p = p;
        let dest = d.started.then(|| self.dock_at(d, w, cx, false)).flatten();
        set_target(None, cx);
        self.tab_ui.preview = None;
        self.tab_ui.hovered = None;
        if !self.nav.tabs.contains(&d.id) {
            return;
        }
        if !d.started {
            if let Some(g) = d.bundle {
                self.nav
                    .groups
                    .change(g, false, |m| m.collapsed = !m.collapsed);
                self.reveal = true;
            } else if self.nav.reading() != Some(d.id) {
                self.activate(d.id, w, cx);
            }
        } else if let Some(dest) = dest {
            if dest.target_window != dest.source_window {
                self.merge_tab(dest, w, cx);
            } else if let Some(slot) = dest.column {
                self.insert_column(d.id, slot, dest.stacked, w, cx);
            } else if let Some(i) = dest.pane {
                self.move_to_pane(d.id, i, dest.insert_index, w, cx);
            } else {
                self.nav.apply_drop(dest);
            }
        } else if d.bundle.is_none() && self.nav.tabs.len() > 1 {
            self.tear(d.id, p, w, cx);
        }
    }
    pub fn merge_destination(&self, id: TabId, w: &Window, cx: &App) -> Option<TabDockTarget> {
        others(w, cx).find_map(|h| {
            let target = h.read(cx).ok()?;
            target.accepts_tab(id).then_some(TabDockTarget {
                source_window: w.window_handle().window_id(),
                target_window: gpui::AnyWindowHandle::from(h).window_id(),
                insert_index: target.nav.tabs.len(),
                column: None,
                pane: target.split.as_ref().map(|s| s.active),
                tab_id: id,
                accent: None,
                bundle: None,
                join: None,
                stacked: false,
            })
        })
    }
    pub fn merge_tab(&mut self, d: TabDockTarget, w: &mut Window, cx: &mut Context<Self>) {
        if d.source_window != w.window_handle().window_id()
            || d.source_window == d.target_window
            || self.closing.is_some()
            || self.transferring.is_some()
            || app(cx).backup_busy
        {
            return;
        }
        let group = d.bundle.and_then(|g| self.nav.groups.group(g)).cloned();
        if d.bundle.is_some() && group.is_none() {
            return;
        }
        let mut ids = group
            .as_ref()
            .map_or_else(|| vec![d.tab_id], |g| self.nav.members(g.id));
        if !ids.contains(&d.tab_id)
            || ids.iter().any(|id| {
                !self.nav.tabs.contains(id)
                    || app(cx)
                        .sessions
                        .get(id)
                        .is_none_or(|e| e.owner != cx.entity_id())
            })
        {
            return;
        }
        let focus = self
            .nav
            .active
            .filter(|id| ids.contains(id))
            .unwrap_or(d.tab_id);
        // 一次主线程事务：先验证所有成员及目标，再移交全部 owner；中途没有异步回调。
        let handle = WindowHandle::<WorkspaceWindow>::new(d.target_window);
        let moved = handle.update(cx, |target, other, cx| {
            if !ids.iter().all(|id| target.accepts_tab(*id))
                || d.join.is_some_and(|g| target.nav.groups.group(g).is_none())
            {
                return false;
            }
            target.nav.place(
                &ids,
                Placement {
                    // 分栏停靠的序号是局部序号，全窗登记先追加，归并时才按栏序排列。
                    index: if target.split.is_some() {
                        target.nav.tabs.len()
                    } else {
                        d.insert_index
                    },
                    join: d.join,
                },
                group.as_ref(),
            );
            if let Some(g) = d.join {
                target.nav.groups.change(g, true, |_| {});
            }
            let owner = cx.entity_id();
            let a = state(cx);
            for id in &ids {
                let entry = a.sessions.get_mut(id).unwrap();
                entry.transfer_to(owner, a.config.prefs(a.routing.scope(owner)));
                if *id != focus
                    && let Some(pdf) = entry.pdf_mut()
                {
                    pdf.park();
                }
            }
            for &id in &ids {
                target.init_reader_fold(id, cx);
            }
            // 跨窗先转移所有权，再把整批标签一次插入目标栏，避免分组成员遗漏。
            if let Some(s) = &mut target.split {
                let i = d.pane.unwrap_or(s.active);
                let tabs = &mut s.panes[i].tabs;
                let at = d.insert_index.min(tabs.len());
                tabs.splice(at..at, ids.iter().copied());
            }
            if let Some(slot) = d.column {
                target.insert_column(focus, slot, d.stacked, other, cx);
            } else {
                target.activate(focus, other, cx);
            }
            state(cx).cache.dirty = true;
            dispatch(cx);
            other.focus(&target.focus, cx);
            if !app(cx).isolated() {
                other.activate_window();
            }
            true
        });
        if matches!(moved, Ok(true)) {
            state(cx).focused = Some(d.target_window);
            // 活动签最后离开，避免依次激活已经交给目标窗口的文档。
            ids.sort_by_key(|id| Some(*id) == self.nav.active);
            for id in ids {
                self.remove(id, true, w, cx);
            }
        } else {
            self.message = Some(tr("无法合并，目标窗口已关闭或正忙").into());
            cx.notify();
        }
    }
}

#[test]
fn tab_crosses_negative_origin_and_different_dpi() {
    let screen = point(150., 30.) + point(-1200., 72.) * 1.5;
    assert_eq!(
        local(screen, point(-1920., 108.), 1.25),
        point(px(216.), px(24.))
    );
}
