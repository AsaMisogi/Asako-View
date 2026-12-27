//! 每帧只切分一次客户区。坐标均为窗口逻辑像素；仅在 WebHost::place
//! 转成物理像素。横向先留标签、启动栏和扩展，再从 pane_host 内部分配阅读器。
use super::*;
#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
impl Rect {
    pub fn bounds(self) -> Bounds<Pixels> {
        Bounds::new(point(px(self.x), px(self.y)), size(px(self.w), px(self.h)))
    }
    pub fn host(self) -> Div {
        col()
            .absolute()
            .left(px(self.x))
            .top(px(self.y))
            .w(px(self.w))
            .h(px(self.h))
            .overflow_hidden()
    }
    fn take(&mut self, span: f32, left: bool) -> Option<Self> {
        let w = span.min((self.w - 1.).max(0.));
        if w <= 0. {
            return None;
        }
        self.w -= w;
        let x = if left {
            self.x += w;
            self.x - w
        } else {
            self.x + self.w
        };
        Some(Self { x, w, ..*self })
    }
}
#[derive(Default, Debug, Clone, Copy)]
pub(crate) struct ChromeLayout {
    pub title: Rect,
    pub toolbar: Option<Rect>,
    pub below: Rect,
    pub tab_rail: Option<Rect>,
    pub launcher: Option<Rect>,
    pub ext_l: Option<Rect>,
    pub ext_r: Option<Rect>,
    pub pane_host: Rect,
    pub drawer: Option<Rect>,
    pub rail: Option<Rect>,
    pub find: Option<Rect>,
    pub content: Rect,
}
#[derive(Default)]
struct Input {
    width: f32,
    height: f32,
    header: f32,
    tab: f32,
    launcher: f32,
    left: bool,
    side: f32,
    side_left: bool,
    drawer: f32,
    rail: f32,
    find: bool,
}
impl ChromeLayout {
    fn solve(i: Input) -> Self {
        let h = i.header.min(i.height);
        let title = Rect {
            x: 0.,
            y: 0.,
            w: i.width,
            h: h.min(36.),
        };
        let toolbar = (h > title.h).then_some(Rect {
            y: title.h,
            h: h - title.h,
            ..title
        });
        let below = Rect {
            y: h,
            h: i.height - h,
            ..title
        };
        let mut pane_host = below;
        let tab_rail = pane_host.take(i.tab, true);
        let launcher = pane_host.take(i.launcher, i.left);
        // 小窗仍能关扩展，同时给分栏、文件树和阅读区保留操作空间。
        let limit = (pane_host.w - i.drawer - i.rail - 260.).max(pane_host.w * 0.32);
        let side = pane_host.take(i.side.min(limit), i.side_left);
        let (ext_l, ext_r) = if i.side_left {
            (side, None)
        } else {
            (None, side)
        };
        let mut content = pane_host;
        let drawer = content.take(i.drawer, true);
        let find = if i.find && content.w - i.rail >= 565. {
            content.take(((content.w - i.rail) * 0.31).clamp(270., 322.), false)
        } else {
            None
        };
        let rail = content.take(i.rail, false);
        Self {
            title,
            toolbar,
            below,
            tab_rail,
            launcher,
            ext_l,
            ext_r,
            pane_host,
            drawer,
            rail,
            find,
            content,
        }
    }
    pub fn right(&self) -> f32 {
        self.title.w - self.content.x - self.content.w
    }
    pub fn drawer_width(&self) -> f32 {
        self.drawer.map_or(0., |r| r.w)
    }
    pub fn rail_width(&self) -> f32 {
        self.rail.map_or(0., |r| r.w)
    }
}
impl WorkspaceWindow {
    pub(crate) fn arrange_chrome(&mut self, w: &Window, cx: &Context<Self>) {
        let screen = w.viewport_size();
        let width = f32::from(screen.width);
        let launcher = self.launcher_span(cx);
        let id = self.nav.reading();
        let single = id.filter(|_| self.split.is_none() && !self.frame.bare);
        let reader = single.filter(|&id| tab(cx, id).picture().is_none());
        let side = self
            .extensions
            .side
            .as_ref()
            .filter(|_| {
                !self.frame.bare
                    && !self.clean
                    && !self.opening.visible()
                    && !self.immersive_view(cx)
            })
            .and_then(|k| app(cx).mods.catalog.view(k))
            .map(|(_, _, v)| v);
        self.chrome = ChromeLayout::solve(Input {
            width,
            height: screen.height.into(),
            header: self.header(cx),
            tab: self.tab_span(cx),
            launcher,
            left: prefs(cx).extension_bar_side == config::DockSide::Left,
            side: side.map_or(0., |v| {
                v.width
                    .map_or_else(|| (width * 0.38).clamp(272., 408.), f32::from)
            }),
            side_left: side.is_some_and(|v| v.dock == Some(asakoview_plugin::Dock::Left)),
            drawer: single
                .filter(|&i| tab(cx, i).picture().is_none_or(|p| !p.editor.active()))
                .map_or(0., |_| self.sidebar_width()),
            rail: reader.map_or(0., |i| self.flow_rail_width(i, cx)),
            find: reader
                .and_then(|i| tab(cx, i).find())
                .is_some_and(|p| p.expanded),
        });
        // 分栏和原生扩展在绘制前就要拿到同一份绝对正文框。
        self.arrange_panes(cx);
        self.find_width = self.chrome.find.map_or(0., |r| r.w);
        debug_assert!(self.chrome.below.y == self.chrome.content.y);
    }
}
#[test]
fn columns_partition_screen() {
    for width in [480., 1160., 1920.] {
        for left in [false, true] {
            let c = ChromeLayout::solve(Input {
                width,
                height: 900.,
                header: 78.,
                tab: 44.,
                launcher: 38.,
                left,
                side: 360.,
                side_left: !left,
                drawer: 120.,
                rail: 86.,
                find: true,
            });
            let mut regions = [
                c.tab_rail,
                c.launcher,
                c.ext_l,
                c.ext_r,
                c.drawer,
                c.rail,
                c.find,
                Some(c.content),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
            regions.sort_by(|a, b| a.x.total_cmp(&b.x));
            let mut x = 0.;
            for r in regions {
                assert!((x - r.x).abs() < 0.01 && r.w > 0. && r.y == 78.);
                x += r.w;
            }
            assert!((width - x).abs() < 0.01);
        }
    }
}
