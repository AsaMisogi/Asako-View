//! 鼠标由源窗捕获。先在屏幕坐标中找可见的目标，再以目标窗的逻辑像素算插槽。
use super::*;
use gpui::{WindowHandle, WindowId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabDockTarget {
    pub source_window: WindowId,
    pub target_window: WindowId,
    pub insert_index: usize,
    // None：目标标签栏插槽。Some：保留原活动内容，在正文插入指定栏。
    pub column: Option<usize>,
    pub tab_id: TabId,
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

fn insertion(
    p: Point<Pixels>,
    width: Pixels,
    left: f32,
    offset: Pixels,
    span: f32,
    count: usize,
) -> Option<usize> {
    if p.x < px(-8.) || p.x > width + px(8.) || !(px(-12.)..=px(64.)).contains(&p.y) {
        return None;
    }
    // 以标签中点为分界；最左、最右和空栏也有合法插槽。
    let slot = ((f32::from(p.x - offset) - left) / span).round();
    Some((slot as usize).min(count))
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

pub(super) fn hit(
    source: &WorkspaceWindow,
    id: TabId,
    p: Point<Pixels>,
    w: &Window,
    cx: &mut App,
) -> Option<TabDockTarget> {
    let screen = origin(w)? + p.map(f32::from) * scale(w);
    // 两个窗口并排时，指针正下方的标签栏优先于邻窗的 ±8px 扩展区。
    let mut edge = None;
    for h in others(w, cx) {
        let Ok(Some((direct, target))) = h.update(cx, |target, other, cx| {
            let base = origin(other)?;
            let p = local(screen, base, scale(other));
            let width = other.viewport_size().width;
            // 紧凑栏没有可重排标签，不能用上次宽窗留下的滚动偏移命中隐藏槽。
            let bar = (!target.title_metrics.compact && !target.frame.bare)
                .then(|| {
                    insertion(
                        p,
                        width,
                        target.tabs_left(),
                        target.tab_scroll.offset().x,
                        target.last_tab_span(),
                        target.nav.tabs.len(),
                    )
                })
                .flatten();
            if bar.is_none()
                && (p.x < px(0.) || p.x >= width || p.y >= other.viewport_size().height)
            {
                return None;
            }
            // 冒烟使用真实隐藏 HWND；正常交互不能隔着前景窗口命中后面的正文。
            #[cfg(windows)]
            if !app(cx).test && !exposed(other, screen, base) {
                return None;
            }
            let (insert_index, column) = if let Some(slot) = bar {
                (slot, None)
            } else {
                (
                    target.nav.tabs.len(),
                    Some(target.column_slot(id, p, other, cx)?),
                )
            };
            let direct = p.y >= px(0.) && p.x >= px(0.) && p.x < width;
            target.accepts_tab(id).then_some((
                direct,
                TabDockTarget {
                    source_window: w.window_handle().window_id(),
                    target_window: other.window_handle().window_id(),
                    insert_index,
                    column,
                    tab_id: id,
                },
            ))
        }) else {
            continue;
        };
        if direct {
            return Some(target);
        }
        edge.get_or_insert(target);
    }
    let window = w.window_handle().window_id();
    source
        .column_slot(id, p, w, cx)
        .map(|slot| TabDockTarget {
            source_window: window,
            target_window: window,
            insert_index: 0,
            tab_id: id,
            column: Some(slot),
        })
        .or(edge)
}

impl WorkspaceWindow {
    fn accepts_tab(&self, id: TabId) -> bool {
        self.closing.is_none() && self.transferring.is_none() && !self.nav.tabs.contains(&id)
    }

    pub fn merge_destination(&self, id: TabId, w: &Window, cx: &App) -> Option<TabDockTarget> {
        others(w, cx).find_map(|h| {
            let target = h.read(cx).ok()?;
            target.accepts_tab(id).then_some(TabDockTarget {
                source_window: w.window_handle().window_id(),
                target_window: gpui::AnyWindowHandle::from(h).window_id(),
                insert_index: target.nav.tabs.len(),
                column: None,
                tab_id: id,
            })
        })
    }

    pub fn merge_tab(&mut self, d: TabDockTarget, w: &mut Window, cx: &mut Context<Self>) {
        let id = d.tab_id;
        if d.source_window != w.window_handle().window_id()
            || d.source_window == d.target_window
            || self.closing.is_some()
            || self.transferring.is_some()
            || app(cx).backup_busy
            || !self.nav.tabs.contains(&id)
            || !app(cx)
                .sessions
                .get(&id)
                .is_some_and(|s| s.owner == cx.entity_id())
        {
            return;
        }
        let handle = WindowHandle::<WorkspaceWindow>::new(d.target_window);
        // 同一轮主线程更新完成交接。先让新窗接管两个 owner（含在途 PDF 回调），
        // 再移除源窗的引用；不 retire 移动中的会话，也不让失败的接收吞掉标签。
        let moved = handle.update(cx, |target, other, cx| {
            if !target.accepts_tab(id) {
                return false;
            }
            let index = d.insert_index.min(target.nav.tabs.len());
            target.nav.tabs.insert(index, id);
            let owner = cx.entity_id();
            let a = state(cx);
            a.sessions
                .get_mut(&id)
                .unwrap()
                .transfer_to(owner, a.config.prefs(a.routing.scope(owner)));
            if let Some(slot) = d.column {
                target.insert_column(id, slot, other, cx);
            } else {
                target.activate(id, other, cx);
            }
            other.focus(&target.focus, cx);
            if !app(cx).test {
                other.activate_window();
            }
            true
        });
        if matches!(moved, Ok(true)) {
            state(cx).focused = Some(d.target_window);
            self.remove(id, true, w, cx);
        } else {
            self.message = Some(tr("无法合并，目标窗口已关闭或正忙").into());
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tab_slots_round_at_midpoints_and_respect_scrolled_hidden_toolbar() {
        let slot = |x, y, n| {
            insertion(
                point(px(x), px(y)),
                px(880.),
                TitleMetrics::measure(880., false, true, false, false).left,
                px(-TAB),
                TAB,
                n,
            )
        };
        assert_eq!(slot(129., 18., 5), Some(1));
        assert_eq!(slot(241., 18., 5), Some(1));
        assert_eq!(slot(242., 18., 5), Some(2));
        assert_eq!(slot(888., 64., 3), Some(3));
        assert_eq!(slot(-8., -12., 0), Some(0));
        for (x, y) in [(-9., 0.), (889., 0.), (20., -13.), (20., 65.)] {
            assert_eq!(slot(x, y, 5), None);
        }
    }
    #[test]
    fn tab_crosses_negative_origin_and_different_dpi() {
        let screen = point(150., 30.) + point(-1200., 72.) * 1.5;
        let p = local(screen, point(-1920., 108.), 1.25);
        assert_eq!(p, point(px(216.), px(24.)));
        assert_eq!(insertion(p, px(900.), LEFT, px(0.), TAB, 4), Some(1));
        // 窄窗当前只显示一格，已经横滚一格；右半侧插入点在第三格前面。
        assert_eq!(
            insertion(
                point(px(LEFT + 90.), px(10.)),
                px(660.),
                LEFT,
                px(-139.),
                139.,
                4
            ),
            Some(2)
        );
    }
}
