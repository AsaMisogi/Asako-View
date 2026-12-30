//! 窗口几何只在主阅读窗内采样。拖动期间不写盘，关窗通过原有会话快照一次提交。
use super::*;
use config::SavedWindowBounds;

/// displays 的首项是主屏工作区，其余项可有负坐标。返回下标而不只返回矩形：
/// GPUI Windows 会按指定显示器的 DPI 创建窗口，中心不在该屏时甚至会改用默认位置。
fn clamp_restored_bounds(
    saved: SavedWindowBounds,
    displays: &[Bounds<Pixels>],
) -> Option<(usize, WindowBounds)> {
    if ![saved.x, saved.y, saved.width, saved.height]
        .into_iter()
        .all(f32::is_finite)
        || saved.width <= 0.
        || saved.height <= 0.
    {
        return None;
    }
    let mut primary = None;
    let mut best = None;
    let mut score = 0.;
    for (i, area) in displays.iter().enumerate() {
        let (l, t) = (f32::from(area.left()), f32::from(area.top()));
        let (r, b) = (f32::from(area.right()), f32::from(area.bottom()));
        if ![l, t, r, b].into_iter().all(f32::is_finite) || r <= l || b <= t {
            continue;
        }
        let width = saved.width.max(480.).min(r - l);
        let height = saved.height.max(360.).min(b - t);
        let size = size(px(width), px(height));
        primary.get_or_insert((
            i,
            Bounds::new(
                point(px(l + (r - l - width) / 2.), px(t + (b - t - height) / 2.)),
                size,
            ),
        ));
        // 至少露出一段可拖动的标题栏。跨屏时优先选覆盖面积大的工作区，
        // 若中心已越界，仅将中心拉回屏内，避免 GPUI 丢弃仍可用的原位置。
        let overlap = (saved.x + width).min(r) - saved.x.max(l);
        if overlap < 160. || saved.y < t || saved.y + 32. > b {
            continue;
        }
        let visible = overlap * height.min(b - saved.y);
        if visible > score {
            score = visible;
            let resized = width != saved.width || height != saved.height;
            // 尺寸异常、分辨率下降时要把缩小后的整个窗口放回屏内，而不只留下标题栏。
            let (x, y) = if resized {
                (
                    saved.x.clamp(l, (r - width).max(l)),
                    saved.y.clamp(t, (b - height).max(t)),
                )
            } else {
                (
                    saved.x.clamp(l + 1. - width / 2., r - 1. - width / 2.),
                    saved.y.min(b - 1. - height / 2.),
                )
            };
            best = Some((i, Bounds::new(point(px(x), px(y)), size)));
        }
    }
    let (i, bounds) = best.or(primary)?;
    Some((
        i,
        if saved.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        },
    ))
}

pub(super) fn restore(cx: &App) -> Option<(gpui::DisplayId, WindowBounds)> {
    let config = &app(cx).config;
    if !config.remember_window_bounds {
        return None;
    }
    let saved = config.last_window_bounds?;
    let mut displays = cx.displays();
    if let Some(primary) = cx.primary_display() {
        displays.sort_by_key(|d| d.id() != primary.id());
    }
    let work: Vec<_> = displays.iter().map(|d| d.visible_bounds()).collect();
    let (index, bounds) = clamp_restored_bounds(saved, &work)?;
    Some((displays[index].id(), bounds))
}

#[derive(Default)]
pub(super) struct Placement {
    normal: Option<SavedWindowBounds>,
    hidden: bool,
    pub(super) editor: bool,
    pub(super) pending_show: bool,
}

impl Placement {
    fn observe(&mut self, bounds: WindowBounds) {
        let maximized = matches!(bounds, WindowBounds::Maximized(_));
        if maximized && let Some(normal) = &mut self.normal {
            normal.maximized = true;
            return;
        }
        // 首帧就已最大化时，window_bounds 内含原生还原矩形，不能用铺满屏幕的 bounds()。
        let (WindowBounds::Windowed(b) | WindowBounds::Maximized(b)) = bounds else {
            return;
        };
        if b.size.width >= px(480.) && b.size.height >= px(360.) {
            self.normal = Some(SavedWindowBounds {
                x: b.origin.x.into(),
                y: b.origin.y.into(),
                width: b.size.width.into(),
                height: b.size.height.into(),
                maximized,
            });
        }
    }
}

impl WorkspaceWindow {
    pub(crate) fn mark_editor_window(&mut self) {
        self.window_placement.editor = true;
    }

    fn normal_reader(&self) -> bool {
        !self.settings_only
            && !self.window_placement.editor
            && !self.parked
            && self.frame.normal_geometry()
    }

    pub(crate) fn sample_bounds(&mut self, w: &Window) {
        #[cfg(windows)]
        let hidden = tray::hidden(w);
        #[cfg(not(windows))]
        let hidden = !w.is_visible();
        self.window_placement.hidden =
            hidden || w.is_fullscreen() || self.fullscreen.protects_geometry();
        if !self.window_placement.hidden && self.normal_reader() {
            self.window_placement.observe(w.window_bounds());
        }
    }

    pub(crate) fn closing_bounds(&self) -> Option<SavedWindowBounds> {
        self.window_placement
            .normal
            .filter(|_| self.normal_reader() && !self.window_placement.hidden)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }
    const SAVED: SavedWindowBounds = SavedWindowBounds {
        x: 80.,
        y: 40.,
        width: 800.,
        height: 640.,
        maximized: false,
    };
    #[test]
    fn restore_primary_secondary_unplugged_and_hidden_titlebar() {
        let screens = [rect(0., 20., 1600., 1000.), rect(-1280., -60., 1280., 960.)];
        let check = |s, d: &[_], i, b| {
            let (index, WindowBounds::Windowed(actual)) = clamp_restored_bounds(s, d).unwrap()
            else {
                panic!()
            };
            assert_eq!((index, actual), (i, b));
        };
        check(SAVED, &screens[..1], 0, rect(80., 40., 800., 640.));
        let left = SavedWindowBounds { x: -1190., ..SAVED };
        check(left, &screens, 1, rect(-1190., 40., 800., 640.));
        let safe = rect(400., 200., 800., 640.);
        check(left, &screens[..1], 0, safe);
        check(SavedWindowBounds { y: -100., ..SAVED }, &screens, 0, safe);
        check(SavedWindowBounds { x: 1570., ..SAVED }, &screens, 0, safe);
        assert!(clamp_restored_bounds(SAVED, &[]).is_none());
    }

    #[test]
    fn invalid_and_extreme_sizes_never_escape_work_area() {
        let screens = [rect(0., 0., 1024., 768.)];
        for width in [0., -1., f32::INFINITY, f32::NAN] {
            assert!(
                clamp_restored_bounds(SavedWindowBounds { width, ..SAVED }, &screens).is_none()
            );
        }
        for (n, width, height) in [(1., 480., 360.), (1e9, 1024., 768.)] {
            let s = SavedWindowBounds {
                width: n,
                height: n,
                x: -5000.,
                ..SAVED
            };
            let (_, b) = clamp_restored_bounds(s, &screens).unwrap();
            assert_eq!(
                b.get_bounds(),
                rect((1024. - width) / 2., (768. - height) / 2., width, height)
            );
        }
        let oversized = SavedWindowBounds {
            width: 9000.,
            height: 8000.,
            ..SAVED
        };
        assert_eq!(
            clamp_restored_bounds(oversized, &screens)
                .unwrap()
                .1
                .get_bounds(),
            screens[0]
        );
    }

    #[test]
    fn maximized_uses_last_normal_rect_not_current_screen() {
        let screen = rect(0., 0., 1920., 1040.);
        let normal = rect(80., 40., 800., 640.);
        let mut p = Placement::default();
        p.observe(WindowBounds::Windowed(normal));
        p.observe(WindowBounds::Maximized(screen));
        let (_, WindowBounds::Maximized(b)) =
            clamp_restored_bounds(p.normal.unwrap(), &[screen]).unwrap()
        else {
            panic!()
        };
        assert_eq!(b, normal);
        p.observe(WindowBounds::Windowed(normal));
        assert_eq!(p.normal, Some(SAVED));
    }
}
