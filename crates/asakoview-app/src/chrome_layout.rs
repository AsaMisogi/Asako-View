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
    // 保存这次实际绘制的规格。F10 从它起步，不用已切换的模式重新猜上一帧。
    pub spec: ChromeSpec,
    pub title: Rect,
    pub toolbar: Option<Rect>,
    pub below: Rect,
    pub tab_rail: Option<Rect>,
    pub tab_visual: Option<Rect>,
    pub tab_overlay_rect: Option<Rect>,
    pub split_head: f32,
    pub reader: ReaderViewport,
    pub launcher: Option<Rect>,
    pub ext_l: Option<Rect>,
    pub ext_r: Option<Rect>,
    pub pane_host: Rect,
    pub drawer: Option<Rect>,
    pub rail: Option<Rect>,
    pub find: Option<Rect>,
    pub content: Rect,
}
/// content 是阅读器外壳；actual 才是图片、纸面、列表使用的矩形。
/// 顶端时间轴和底部 HUD 也属于 chrome，反求外框时不能漏算。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ReaderViewport {
    pub actual: Rect,
    pub top: f32,
    pub bottom: f32,
    pub film: f32,
    pub film_gap: f32,
    pub layers: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ChromeSpec {
    pub width: f32,
    pub height: f32,
    title: f32,
    toolbar: f32,
    tab: f32,
    visual: f32,
    launcher: f32,
    left: bool,
    side: f32,
    side_left: bool,
    /// 文件树内层始终按展开端点排版；只有下面的 drawer（外层占位）参与动画采样。
    pub tree: TreeWidth,
    drawer: f32,
    rail: f32,
    find: f32,
    pub split_head: f32,
    top: f32,
    bottom: f32,
    film: f32,
    film_gap: f32,
    layers: f32,
}

/// cap 可以低于磁盘下限。这里和指针预览都以整逻辑像素为单位，不能向上取整侵占正文。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TreeWidth {
    pub expanded: u16,
    pub cap: u16,
}
impl TreeWidth {
    pub fn fit(requested: u16, available: f32, slim: f32) -> Self {
        let cap = (available - 220. - slim)
            .floor()
            .clamp(0., config::TREE_WIDTH_MAX as f32) as u16;
        Self {
            expanded: requested.max(config::TREE_WIDTH_MIN).min(cap),
            cap,
        }
    }
}

impl ChromeSpec {
    /// 先按固定参考端点给扩展定预算，再排文件树，最后让导航轨按余量折叠。
    /// 左右停靠只改变切分方向。预览和偏好都不能参与扩展预算，否则拖动会推回分隔条。
    fn allocate_sides(
        &mut self,
        requested_side: f32,
        kind: Option<RailKind>,
        progress: f32,
        tree: Option<u16>,
        open: f32,
    ) -> f32 {
        let host = (self.width - self.tab - self.launcher).max(1.);
        let reference = tree.map_or(self.drawer, |_| config::TREE_WIDTH_DEFAULT as f32);
        let rail = kind.map_or(0., |k| k.width(host - reference, progress));
        let limit = (host - reference - rail - 260.).max(host * 0.32);
        self.side = requested_side.min(limit);
        if let Some(requested) = tree {
            let slim = kind.map_or(0., |_| rail::width(0.));
            // 极窄时先让扩展和图片图层让出一个最小树宽。图层只在图片上出现，与轨道互斥。
            let extra = (host - 220. - slim - config::TREE_WIDTH_MIN as f32).max(0.);
            self.side = self.side.min(extra);
            self.layers = self.layers.min((extra - self.side).max(0.));
            self.tree = TreeWidth::fit(requested, host - self.side - self.layers, slim);
            self.drawer = self.tree.expanded as f32 * open;
        }
        let outer = host - self.side - self.drawer;
        self.rail = kind.map_or(0., |k| k.width(outer, progress));
        outer - self.rail
    }

    /// 从完整策略裁出本帧占位。窗口过渡使用已经解过窄窗限制的端点，
    /// 不在途中反复跨越查找栏、动图双行等断点。
    pub fn sampled(mut self, width: f32, height: f32, open: f32) -> Self {
        self.width = width;
        self.height = height;
        for value in [
            &mut self.title,
            &mut self.toolbar,
            &mut self.tab,
            &mut self.visual,
            &mut self.launcher,
            &mut self.side,
            &mut self.drawer,
            &mut self.rail,
            &mut self.find,
            &mut self.split_head,
            &mut self.top,
            &mut self.bottom,
            &mut self.film,
            &mut self.film_gap,
            &mut self.layers,
        ] {
            *value *= open;
        }
        self
    }
    pub fn solve(self) -> ChromeLayout {
        let i = self;
        let h = (i.title + i.toolbar).min(i.height);
        let title = Rect {
            x: 0.,
            y: 0.,
            w: i.width,
            h: h.min(i.title),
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
        let tab_visual = (i.visual > 0.).then_some(Rect {
            w: i.visual.min(i.width),
            ..below
        });
        let tab_overlay_rect = tab_visual.filter(|r| r.w > pane_host.x).map(|r| Rect {
            x: pane_host.x,
            w: r.w - pane_host.x,
            ..r
        });
        let launcher = pane_host.take(i.launcher, i.left);
        let side = pane_host.take(i.side, i.side_left);
        let (ext_l, ext_r) = if i.side_left {
            (side, None)
        } else {
            (None, side)
        };
        let mut content = pane_host;
        let drawer = content.take(i.drawer, true);
        let find = content.take(i.find, false);
        let rail = content.take(i.rail, false);
        let top = i.top.min((content.h - 1.).max(0.));
        let bottom = i.bottom.min((content.h - top - 1.).max(0.));
        let layers = i.layers.min((content.w - 1.).max(0.));
        let remaining = (content.h - top - bottom - 1.).max(0.);
        let film_gap = i.film_gap.min(remaining);
        let film = i.film.min(remaining - film_gap);
        let reader = ReaderViewport {
            top,
            film,
            film_gap,
            layers,
            bottom,
            actual: Rect {
                y: content.y + top,
                h: (content.h - top - bottom - film - film_gap).max(1.),
                w: (content.w - layers).max(1.),
                ..content
            },
        };
        ChromeLayout {
            spec: i,
            title,
            toolbar,
            below,
            tab_rail,
            tab_visual,
            tab_overlay_rect,
            launcher,
            ext_l,
            ext_r,
            pane_host,
            drawer,
            rail,
            find,
            content,
            reader,
            split_head: i.split_head,
        }
    }
}
impl ChromeLayout {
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RailKind {
    Paper,
    Extract,
    Flow,
}
impl RailKind {
    pub(crate) fn of(e: &TabEntry) -> Option<Self> {
        match &e.content {
            TabContent::Pdf(s) if s.source.active => Some(Self::Extract),
            TabContent::Pdf(_) => Some(Self::Paper),
            TabContent::Text(_) if e.visual_route().is_none() => Some(Self::Flow),
            _ => None,
        }
    }
    fn expanded(self) -> f32 {
        if self == Self::Flow {
            108.
        } else {
            rail::width(1.)
        }
    }
    // 以完整展开宽度判断断点，不用动画中的宽度反推，否则临界处会反复开合。
    pub(crate) fn fits(self, outer: f32) -> bool {
        outer - self.expanded() >= 220.
    }
    pub(crate) fn width(self, outer: f32, progress: f32) -> f32 {
        self.sample(outer, progress * f32::from(self.fits(outer)))
    }
    fn sample(self, outer: f32, k: f32) -> f32 {
        let slim = rail::width(0.);
        // 收起途中先保护 220px 正文；若用户一次缩得很窄，立即退到细轨。
        (slim + (self.expanded() - slim) * k)
            .min((outer - 220.).max(slim))
            .min((outer - 1.).max(0.))
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct PaneRail {
    pub width: f32,
    pub mini: bool,
}

/// 主栏、格式栏、状态栏使用各自的高度；这里只定义 Markdown 两行的共同量尺。
/// UI 放大时留足按钮行高，缩小时仍有稳定命中范围。
pub(crate) fn format_height(scale: f32) -> f32 {
    (26. * scale + 8.).ceil().max(34.)
}
pub(crate) fn status_height(scale: f32) -> f32 {
    (22. * scale + 4.).ceil().max(26.)
}

impl TextSession {
    pub(crate) fn format_span(&self, scale: f32, bars: f32, target: bool) -> f32 {
        let f = self.file.borrow();
        if !f.writing_markdown() || f.preview.md.is_none() {
            return 0.;
        }
        let open = if target {
            f32::from(!self.format_folded)
        } else {
            self.format_open.value()
        };
        format_height(scale) * bars * open
    }
}
impl WorkspaceWindow {
    /// 分栏的 pane_host 未扣任何轨道；单栏由 ChromeSpec 扣过，只取结果，绝不再减一次。
    pub(crate) fn pane_rail(&self, id: TabId, w: &Window, cx: &App) -> PaneRail {
        let Some(kind) = RailKind::of(tab(cx, id)) else {
            return PaneRail::default();
        };
        let outer = self.pane_width(id, w);
        if self.app_fullscreen() {
            return PaneRail {
                width: kind.width(outer, 0.),
                mini: false,
            };
        }
        let progress = self.ui.rail.value();
        let width = if let Some(split) = &self.split {
            let k = split.rail_fraction(id, kind, outer);
            kind.sample(outer, progress * k) * self.frame.open()
        } else if self.chrome.title.w == 0. {
            kind.width(outer, progress) * self.frame.open()
        } else {
            self.chrome.rail_width()
        };
        // 收起即撤销缩略页请求，不等宽度动画结束。
        PaneRail {
            width,
            mini: width > 20.
                && kind.fits(outer)
                && self.preferences(cx).minimap_rail
                && !self.frame.bare,
        }
    }

    /// target 只读最终政策，普通绘制则读同一个 Frame 已采样的各条轨道。
    /// 无边框是外层裁剪，不能污染目标值，否则退出时会反求到全零边距。
    pub(crate) fn chrome_spec(
        &self,
        width: f32,
        height: f32,
        target: bool,
        cx: &App,
    ) -> ChromeSpec {
        let c = self.preferences(cx);
        let single = self.nav.reading().filter(|_| self.split.is_none());
        let reader = single.filter(|&i| tab(cx, i).picture().is_none());
        if self.app_fullscreen() && !target {
            // 只覆盖本帧几何，不动抽屉、缩略轨、工具栏和扩展各自的开关与动画。
            let rail = reader
                .and_then(|id| RailKind::of(tab(cx, id)))
                .map_or(0., |kind| kind.width(width, 0.));
            return ChromeSpec {
                width,
                height,
                rail,
                ..Default::default()
            };
        }
        let tabs = &self.ui.tab_rail;
        let tab_width = if target {
            self.tab_span(cx)
        } else {
            tabs.reserved.value()
        };
        let launcher = if target {
            self.launcher_span(cx)
        } else {
            self.ui.launcher_width.value()
        };
        let bars = if target {
            f32::from(!self.bars_collapsed(cx))
        } else {
            self.ui.bars_open.value()
        };
        let immersive = self.immersive_view(cx);
        let tiny = width < 260. || height < 180.;
        let toolbar = if !tiny && self.toolbar_allowed(cx) {
            self.pdf_toolbar_height(cx)
                .unwrap_or(42. * bars * self.toolbar_progress(target, cx))
        } else {
            0.
        };
        let drawer_tab = single.filter(|&i| {
            tab(cx, i)
                .picture()
                .is_none_or(|p| !p.editor.active() && !p.online())
        });
        let open = if target {
            f32::from(self.side && !self.clean)
        } else {
            self.ui.drawer.value()
        };
        // 切回图片时 drawer 下标仍可能指向上一本书的目录，按实际显示内容分流。
        let tree = drawer_tab
            .filter(|_| open > 0. && self.tree_visible(cx))
            .map(|id| self.requested_tree_width(id, target, cx));
        let progress = if target {
            f32::from(c.minimap_rail)
        } else {
            self.ui.rail.value()
        };
        let kind = reader.and_then(|id| RailKind::of(tab(cx, id)));
        let view = self
            .extensions
            .side
            .as_ref()
            .filter(|_| !self.clean && !self.opening.visible() && !immersive)
            .and_then(|k| app(cx).mods.catalog.view(k))
            .map(|(_, _, v)| v);
        let side = view.map_or(0., |v| {
            v.width
                .map_or_else(|| (width * 0.38).clamp(272., 408.), f32::from)
        });
        let mut spec = ChromeSpec {
            width,
            height,
            title: if immersive { 0. } else { 36. },
            toolbar,
            tab: tab_width,
            visual: if target {
                tab_width
            } else {
                tabs.visual.value()
            },
            launcher,
            left: c.extension_bar_side == config::DockSide::Left,
            side_left: view.is_some_and(|v| v.dock == Some(asakoview_plugin::Dock::Left)),
            // 非文件树保持原来的固定抽屉契约。图层在树展开时先取期望宽，再统一限宽。
            drawer: drawer_tab.map_or(0., |_| {
                if target {
                    anim::SIDE * open
                } else {
                    self.sidebar_width()
                }
            }),
            layers: drawer_tab
                .filter(|_| tree.is_some())
                .and_then(|id| tab(cx, id).picture())
                .map_or(0., |p| p.layer_width(width, target)),
            split_head: if immersive {
                0.
            } else if target {
                32. * f32::from(tab_width == 0.)
            } else {
                32. * (1. - tabs.axis_mix.value())
            },
            ..Default::default()
        };
        // 页眉面板暂借左抽屉，不修改用户的抽屉开关或文件树宽度。纸张适配剩余空间。
        let header = self.modal == Modal::PdfPanel(pdf_edit::Menu::Header) && reader.is_some();
        if header {
            spec.drawer = 410f32.min((width - tab_width - launcher - 200.).max(0.));
        }
        let available =
            spec.allocate_sides(side, kind, progress, if header { None } else { tree }, open);
        let find = if available >= 565.
            && reader
                .and_then(|i| tab(cx, i).find())
                .is_some_and(|p| p.expanded)
        {
            (available * 0.31).clamp(270., 322.)
        } else {
            0.
        };
        spec.find = find;
        let hud = if !tiny && c.hud.visible(self.clean) {
            bars
        } else {
            0.
        };
        if let Some(id) = single {
            if let Some(p) = tab(cx, id).picture() {
                if tree.is_none() {
                    spec.layers = p.layer_width(available, target);
                }
                spec.film = p.film_height(target);
                if !c.pictures.classic_bar && !self.hud_for(id).dismissed {
                    spec.film_gap = p.film_gap(target) * hud;
                }
                spec.top = p
                    .timeline_height((available - find - spec.layers).max(1.), c.ui_font_scale)
                    * toolbar
                    / 42.;
                if c.pictures.classic_bar {
                    spec.bottom = 54. * hud * p.bar_fraction(target);
                }
            } else if tab(cx, id).flow().is_some() {
                // 原生书底栏浮在正文上。其它流式视图（含提取文字）仍保留固定状态栏。
                if let Some(s) = tab(cx, id)
                    .text()
                    .filter(|s| s.file.borrow().writing_markdown())
                {
                    // 个人折叠、全局收栏和 F10 各采样一次。F10 的外层采样由
                    // sampled_spec 负责；目标几何不能被当前 bare 状态清零。
                    if !tiny && !immersive && available - find >= 116. {
                        spec.top = s.format_span(c.ui_font_scale, bars, target);
                    }
                    spec.bottom = status_height(c.ui_font_scale) * hud;
                } else if !tab(cx, id).native_book() {
                    spec.bottom = 55. * hud;
                }
            } else {
                (spec.top, spec.bottom) = self.deck_insets(id, cx);
            }
        }
        spec
    }

    pub(crate) fn arrange_chrome(&mut self, w: &Window, cx: &Context<Self>) {
        let screen = w.viewport_size();
        let (width, height) = (screen.width.into(), screen.height.into());
        let spec = self.chrome_spec(width, height, false, cx);
        self.chrome = self.frame.sampled_spec(spec).solve();
        // 分栏和原生扩展在绘制前就要拿到同一份绝对正文框。
        self.arrange_panes(cx);
        self.find_width = self.chrome.find.map_or(0., |r| r.w);
        debug_assert!(self.chrome.below.y == self.chrome.content.y);
    }
}
#[test]
fn tree_limits_are_local_to_the_drawer_and_preserve_reader_space() {
    let layout = |width, dock, side, layers, kind, requested, open| {
        let mut spec = ChromeSpec {
            width,
            height: 720.,
            tab: 180.,
            launcher: 38.,
            side_left: dock,
            layers,
            drawer: anim::SIDE * open,
            ..Default::default()
        };
        spec.allocate_sides(side, kind, 1., requested, open);
        spec.solve()
    };
    let paper = Some(RailKind::Paper);
    // 基线与 smoke 中的 268 + 306 + 86 + 38 相同，这里另外打开了 180px 垂直标签。
    let fixed = layout(878., false, 0., 0., paper, None, 1.);
    assert_eq!(
        (fixed.drawer_width(), fixed.content.w, fixed.rail_width()),
        (268., 306., 86.)
    );
    for (outer, expected) in [(1300., 480.), (840.9, 390.), (620., 170.), (1300., 480.)] {
        let frame = layout(outer, true, 0., 0., paper, Some(480), 1.);
        assert_eq!(frame.drawer_width(), expected);
        assert!(frame.reader.actual.w >= 220.);
    }
    for dock in [true, false] {
        for (kind, layers) in [(paper, 0.), (Some(RailKind::Flow), 0.), (None, 252.)] {
            for width in [690., 980., 1230., 1650.] {
                let a = layout(width, dock, 360., layers, kind, Some(200), 1.);
                let b = layout(width, dock, 360., layers, kind, Some(480), 1.);
                assert_eq!(a.pane_host, b.pane_host);
                assert!(b.reader.actual.w >= 220.);
                assert_eq!(a.reader.layers, b.reader.layers);
            }
        }
    }
    // 抽屉过渡与 F10 均只裁外层，保留内层排版宽。
    let frame = layout(1300., false, 0., 0., paper, Some(440), 0.5);
    assert_eq!(frame.drawer_width(), 220.);
    let sampled = frame.spec.sampled(1000., 720., 0.5).solve();
    assert_eq!(
        (sampled.spec.tree.expanded, sampled.drawer_width()),
        (440, 110.)
    );
}

#[test]
fn columns_partition_screen() {
    for width in [480., 1160., 1920.] {
        for left in [false, true] {
            let c = ChromeSpec {
                width,
                height: 900.,
                title: 36.,
                toolbar: 42.,
                tab: 44.,
                launcher: 38.,
                left,
                side: 360.,
                side_left: !left,
                drawer: 120.,
                rail: 86.,
                find: 270.,
                ..Default::default()
            }
            .solve();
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

#[test]
fn reader_pixels_survive_outer_expansion_and_tab_hover() {
    let spec = ChromeSpec {
        width: 1120.,
        height: 892.,
        title: 36.,
        toolbar: 42.,
        tab: 44.,
        visual: 240.,
        launcher: 38.,
        drawer: 268.,
        rail: 70.,
        top: 40.,
        bottom: 54.,
        ..Default::default()
    };
    let c = spec.solve();
    assert_eq!(c.tab_overlay_rect.unwrap().w, 196.);
    assert_eq!(
        c.reader.actual,
        Rect {
            x: 312.,
            y: 118.,
            w: 700.,
            h: 720.
        }
    );
    for open in [0., 0.125, 0.5, 0.75, 1.] {
        let sample = spec
            .sampled(700. + 420. * open, 720. + 172. * open, open)
            .solve();
        assert_eq!(
            sample.reader.actual,
            Rect {
                x: 312. * open,
                y: 118. * open,
                w: 700.,
                h: 720.
            }
        );
    }
}

#[test]
fn picture_docks_and_filmstrip_restore_after_borderless() {
    // F10 过渡以外框反算，图层栏从右侧收起，胶片条和浮动底栏从下方收起。
    for (bottom, gap) in [(54., 0.), (0., 80.)] {
        let spec = ChromeSpec {
            width: 1152.,
            height: 748. + bottom + gap,
            layers: 252.,
            film: 48.,
            bottom,
            film_gap: gap,
            ..Default::default()
        };
        for open in [1., 0.5, 0., 0.5, 1.] {
            let c = spec
                .sampled(900. + 252. * open, 700. + (48. + bottom + gap) * open, open)
                .solve();
            assert_eq!((c.reader.actual.w, c.reader.actual.h), (900., 700.));
            assert_eq!(c.reader.film, 48. * open);
            assert_eq!(c.reader.layers, 252. * open);
        }
    }
}

#[test]
fn pane_rail_routes_follow_preview_not_source_buffers() -> anyhow::Result<()> {
    use std::{cell::RefCell, rc::Rc};
    let mut entry = TabEntry {
        owner: 1u64.into(),
        tree: None,
        content: TabContent::Home,
    };
    assert_eq!(RailKind::of(&entry), None);
    entry.content = TabContent::Pdf(test_session());
    assert_eq!(RailKind::of(&entry), Some(RailKind::Paper));
    let s = entry.pdf_mut().unwrap();
    s.source.active = true;
    s.source.target = Some((5, 1));
    assert_eq!(RailKind::of(&entry), Some(RailKind::Extract));
    entry.manual_scroll().unwrap();
    assert_eq!(entry.pdf().unwrap().source.target, None);
    let file = Rc::new(RefCell::new(TextFile::draft("test.txt".into())?));
    entry.content = TabContent::Text(TextSession::new(file.clone(), &AppConfig::default(), false));
    for rich in [RichViewKind::Svg, RichViewKind::Html, RichViewKind::Css] {
        file.borrow_mut().rich = rich;
        entry.text_mut().unwrap().mode = ViewMode::Reading;
        assert!(entry.flow().is_some());
        assert_eq!(RailKind::of(&entry), None);
        assert_eq!(entry.picture_minimap(), rich == RichViewKind::Svg);
        entry.text_mut().unwrap().mode = ViewMode::Source;
        assert_eq!(RailKind::of(&entry), Some(RailKind::Flow));
        assert!(!entry.picture_minimap());
    }
    Ok(())
}

#[test]
fn markdown_chrome_preserves_the_content_anchor_and_minimum() {
    for scale in [0.85, 1., 1.4] {
        let top = format_height(scale);
        let bottom = status_height(scale);
        let c = ChromeSpec {
            width: 1040.,
            height: 640. + 78. + top + bottom,
            title: 36.,
            toolbar: 42.,
            top,
            bottom,
            ..Default::default()
        };
        for k in [0., 0.25, 0.5, 1.] {
            let frame = c.sampled(1040., 640. + (78. + top + bottom) * k, k).solve();
            assert_eq!(frame.reader.actual.y, (78. + top) * k);
            assert_eq!(frame.reader.actual.h, 640.);
        }
        let tiny = ChromeSpec { height: 87., ..c }.solve();
        assert_eq!(tiny.reader.actual.h, 1.);
        assert_eq!(tiny.reader.bottom, 0.);
    }
}
