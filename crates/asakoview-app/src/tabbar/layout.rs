//! 纯几何：所有槽沿主轴展开，用同一组逻辑像素做虚拟化、停靠和插线。
//! 悬浮活动签只改变显示位置，逻辑序号永远指向原始 tabs。
use super::*;
use chrome_layout::Rect;
pub(super) const DRAG_WIDTH: f32 = 80.;
pub(super) const TAB_TOP: f32 = 10.;

/// 只保存当前帧能放下的命令；折叠不是一次布局编辑。
#[derive(Default, Clone)]
pub(crate) struct TitleMetrics {
    pub left: f32,
    pub slots: f32,
    pub named: bool,
    pub compact: bool,
    pub key: f32,
    pub system: f32,
    pub badge: f32,
    pub workspace: f32,
    pub logo: f32,
    pub arrows: bool,
    pub more: bool,
    pub start: Vec<Cmd>,
    pub end: Vec<Cmd>,
    pub overflow: Vec<Cmd>,
}
impl TitleMetrics {
    pub(crate) const SPLIT_MIN: f32 = 96.;
    // 紧凑标题优先保留系统按钮和原生拖窗区，其余按净预算逐个加入。
    pub fn compact_system(width: f32) -> (usize, f32) {
        if width < 160. {
            (2, ((width - 64.) / 2.).clamp(24., 32.))
        } else if width < 390. {
            (3, 32.)
        } else {
            (3, 46.)
        }
    }
    pub fn compact_budget(width: f32) -> f32 {
        let (count, key) = Self::compact_system(width);
        (width - key * count as f32 - DRAG_WIDTH).max(0.)
    }

    pub fn button(&self, cmd: Cmd) -> f32 {
        if cmd == Cmd::WorkspaceMenu {
            self.workspace
        } else {
            self.key
        }
    }

    pub fn measure(
        width: f32,
        nodes: &[config::workbench::LayoutNode],
        named: bool,
        update: bool,
        trial: bool,
        split: bool,
        vertical: bool,
        multiple: bool,
        home_fullscreen: bool,
    ) -> Self {
        use Cmd::*;
        let compact = width < 660.;
        let k = ((width - 660.) / 240.).clamp(0., 1.);
        let key = if compact { 30. } else { 26. + 4. * k };
        let system = if compact {
            Self::compact_system(width).1
        } else {
            30. + 16. * k
        };
        let budget = if compact {
            Self::compact_budget(width)
        } else {
            width - 3. * system - DRAG_WIDTH
        };
        let logo = if budget >= key + 6. + key {
            key + 6.
        } else {
            0.
        };
        let mut m = Self {
            compact,
            key,
            system,
            logo,
            workspace: 42.,
            ..Default::default()
        };
        for n in nodes.iter().filter(|n| n.visible && !n.group) {
            let cmd = match n.id.as_str() {
                "desk" => Desk,
                "workspace" => WorkspaceMenu,
                "vertical_tabs" => ToggleVerticalTabs,
                "new_tab" if !vertical && !split => NewHome,
                "all_tabs" => AllTabs,
                "favorites" => Favorites,
                "fold_extensions" => FoldExtensions,
                "settings" => Settings,
                "bars_toggle" => BarsToggle,
                _ => continue,
            };
            if n.parent == "left" {
                m.start.push(cmd)
            } else {
                m.end.push(cmd)
            }
        }
        if home_fullscreen {
            // 主页借用标题栏；不要把插件、设置和收放按钮挤离其它页面的固定位置。
            let after_tabs = m
                .end
                .iter()
                .take_while(|cmd| matches!(cmd, NewHome | AllTabs))
                .count();
            m.end.insert(after_tabs, ImmersiveFullscreen);
        }
        // 确保普通横签有滚动箭头和关闭键，紧凑时让出文件名但不挤占原生拖带。
        let center = if split {
            Self::SPLIT_MIN
        } else if compact {
            48.
        } else {
            160.
        };
        let count = (u8::from(update) + u8::from(trial)) as f32;
        let badges = if budget - logo - center - key >= count * 24. {
            count
        } else {
            0.
        };
        let mut spare = budget
            - logo
            - center
            - badges * 24.
            - m.start
                .iter()
                .chain(&m.end)
                .map(|&cmd| m.button(cmd))
                .sum::<f32>();
        if spare < 0. {
            m.more = budget - logo >= key;
            spare -= if m.more { key } else { 0. };
            // 保留两侧相对次序；优先留住插件的双键入口和主页。
            let mut hidden = vec![];
            for cmd in [
                NewHome,
                ToggleVerticalTabs,
                WorkspaceMenu,
                Favorites,
                BarsToggle,
                Settings,
                ImmersiveFullscreen,
                AllTabs,
                FoldExtensions,
                Desk,
            ] {
                if spare >= 0. {
                    break;
                }
                if m.start.contains(&cmd) || m.end.contains(&cmd) {
                    spare += m.button(cmd);
                    hidden.push(cmd);
                }
            }
            for side in [&mut m.start, &mut m.end] {
                side.retain(|cmd| {
                    if hidden.contains(cmd) {
                        m.overflow.push(*cmd);
                        false
                    } else {
                        true
                    }
                });
            }
            if m.overflow.is_empty() {
                m.more = false;
            }
        }
        let span = |side: &[Cmd]| side.iter().map(|&cmd| m.button(cmd)).sum::<f32>();
        let mut slots =
            budget - logo - span(&m.start) - span(&m.end) - if m.more { key } else { 0. };
        m.named = named
            && width >= 900.
            && slots - 78. - badges * 24. >= 204.
            && (m.start.contains(&WorkspaceMenu) || m.end.contains(&WorkspaceMenu));
        if m.named {
            m.workspace = 120.;
            slots -= 78.;
        }
        m.left = logo + m.start.iter().map(|&cmd| m.button(cmd)).sum::<f32>();
        if badges > 0. {
            m.badge = (24. + 88. * k).min(((slots - 204.) / badges).max(24.));
            slots -= badges * m.badge;
        }
        m.arrows = compact && !split && !vertical && multiple && slots >= 108.;
        m.slots = (slots - if m.arrows { key * 2. } else { 0. }).max(0.);
        m
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Tab(TabId),
    Header(GroupId),
    Pane(usize),
}
#[derive(Clone, Copy, Debug)]
pub struct Slot {
    pub item: Item,
    pub index: usize,
    pub end: usize,
    pub start: f32,
    pub length: f32,
}
#[derive(Clone, Default)]
pub struct StripLayout {
    pub view: Rect,
    pub vertical: bool,
    pub slots: Vec<Slot>,
    pub offset: f32,
    pub max: f32,
    active: Option<usize>,
}
impl StripLayout {
    pub fn solve(
        nav: &Navigation,
        mut view: Rect,
        vertical: bool,
        offset: f32,
        reveal: bool,
        expand: Option<GroupId>,
    ) -> Self {
        let mut slots = Vec::new();
        let mut active = None;
        let mut i = 0;
        let mut minimum = 0.;
        while i < nav.tabs.len() {
            let id = nav.tabs[i];
            let mut end = i + 1;
            let mut collapsed = false;
            if let Some(g) = nav.groups.of(id) {
                let meta = &nav.groups.live.groups[&g];
                while end < nav.tabs.len() && nav.groups.of(nav.tabs[end]) == Some(g) {
                    end += 1;
                }
                collapsed = meta.collapsed && expand != Some(g);
                slots.push(Slot {
                    item: Item::Header(g),
                    index: i,
                    end,
                    start: 0.,
                    length: 52.,
                });
                minimum += 52.;
            }
            for j in i..end {
                let id = nav.tabs[j];
                let selected = Some(id) == nav.active;
                if collapsed && !selected {
                    continue;
                }
                if selected {
                    active = Some(slots.len());
                }
                let length = if selected { 112. } else { 44. };
                minimum += length;
                slots.push(Slot {
                    item: Item::Tab(id),
                    index: j,
                    end: j + 1,
                    start: 0.,
                    length,
                });
            }
            i = end;
        }
        if !vertical && minimum > view.w {
            // 双徽标与极窄横栏同时出现时，箭头先让出几像素，活动签始终保留 112。
            let arrow = ((view.w - 112.) / 2.).clamp(0., 24.);
            view.x += arrow;
            view.w -= 2. * arrow;
        }
        // 先按同一水位压缩普通签，活动签保底。组头在 52..112 之间参与分配。
        let span = if vertical { view.h } else { view.w };
        let mut lo = 44f32;
        let mut hi = 200f32;
        let width = |s: &Slot, v: f32| {
            if matches!(s.item, Item::Header(_)) {
                v.clamp(52., 112.)
            } else {
                v.max(s.length)
            }
        };
        if !vertical {
            let heads = slots
                .iter()
                .filter(|s| matches!(s.item, Item::Header(_)))
                .count() as f32;
            let selected = f32::from(active.is_some());
            let others = slots.len() as f32 - heads - selected;
            for _ in 0..22 {
                let mid = (lo + hi) / 2.;
                if heads * mid.clamp(52., 112.) + selected * mid.max(112.) + others * mid <= span {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
        }
        let mut total = 0.;
        for slot in &mut slots {
            slot.start = total;
            slot.length = if vertical { 34. } else { width(slot, lo) };
            total += slot.length;
        }
        if !vertical {
            view.w = view.w.min(total);
        }
        let max = if total - span > 0.05 {
            total - span
        } else {
            0.
        };
        let mut offset = offset.clamp(0., max);
        if reveal && let Some(i) = active {
            let s = slots[i];
            offset = offset
                .min(s.start)
                .max(s.start + s.length - span)
                .clamp(0., max);
        }
        Self {
            view,
            vertical,
            slots,
            offset,
            max,
            active,
        }
    }
    /// 分栏的横签与竖签仍复用同一套槽位、裁剪和滚轮逻辑。横签保留关闭键的
    /// 最小空间；竖签使用同一滚动容器，栏头不占标签序号，也不改变已有颜色组。
    pub fn pane_strip(
        split: &split::Split,
        pane: Option<usize>,
        view: Rect,
        offset: f32,
        reveal: bool,
    ) -> Self {
        let vertical = pane.is_none();
        let span = if vertical { view.h } else { view.w };
        let mut start = 0.;
        let mut slots = Vec::new();
        let mut selected = None;
        for (i, p) in split.panes.iter().enumerate() {
            if pane.is_some_and(|n| n != i) {
                continue;
            }
            if vertical {
                slots.push(Slot {
                    item: Item::Pane(i),
                    start,
                    length: 28.,
                    index: 0,
                    end: 0,
                });
                start += 28.;
            }
            let length = if vertical {
                34.
            } else {
                (span / p.tabs.len() as f32)
                    .clamp(104., 200.)
                    .min(span.max(1.))
            };
            for (index, &id) in p.tabs.iter().enumerate() {
                if id == p.active && (!vertical || split.active == i) {
                    selected = Some((start, length));
                }
                slots.push(Slot {
                    item: Item::Tab(id),
                    start,
                    length,
                    index,
                    end: index + 1,
                });
                start += length;
            }
        }
        let max = (start - span).max(0.);
        let mut offset = offset.clamp(0., max);
        if reveal && let Some((x, len)) = selected {
            offset = offset.min(x).max(x + len - span).clamp(0., max);
        }
        Self {
            view,
            vertical,
            slots,
            offset,
            max,
            active: None,
        }
    }
    /// 横签的栏号由外框确定，竖签取所在栏头。返回的缝隙是栏内下标，
    /// 不能用窗口全局下标（左栏末尾和右栏开头在全局会重合）。
    pub fn pane_hit(&self, p: Point<Pixels>, pane: Option<usize>) -> Option<(usize, usize)> {
        let a = self.coord(p) + self.offset;
        let slot = self.slots.partition_point(|s| s.start + s.length <= a);
        let s = self.slots.get(slot).or_else(|| self.slots.last())?;
        let i = pane.or_else(|| {
            self.slots[..(slot + 1).min(self.slots.len())]
                .iter()
                .rev()
                .find_map(|s| {
                    if let Item::Pane(i) = s.item {
                        Some(i)
                    } else {
                        None
                    }
                })
        })?;
        Some((
            i,
            if a < s.start + s.length * 0.5 {
                s.index
            } else {
                s.end
            },
        ))
    }
    pub fn pane_line(&self, pane: usize, index: usize) -> f32 {
        let first = if self.vertical {
            self.slots
                .iter()
                .position(|s| s.item == Item::Pane(pane))
                .unwrap_or_default()
                + 1
        } else {
            0
        };
        let pos = self.slots.get(first + index).map_or_else(
            || self.slots.last().map_or(0., |s| s.start + s.length),
            |s| s.start,
        );
        (pos - self.offset).clamp(0., self.span())
    }
    pub fn span(&self) -> f32 {
        if self.vertical {
            self.view.h
        } else {
            self.view.w
        }
    }
    pub fn coord(&self, p: Point<Pixels>) -> f32 {
        if self.vertical {
            f32::from(p.y) - self.view.y
        } else {
            f32::from(p.x) - self.view.x
        }
    }
    fn sticky(&self) -> Option<usize> {
        self.active.filter(|&i| {
            !self.vertical
                && (self.slots[i].start < self.offset
                    || self.slots[i].start + self.slots[i].length > self.offset + self.span())
        })
    }
    pub fn position(&self, i: usize) -> f32 {
        let s = self.slots[i];
        let pos = s.start - self.offset;
        if Some(i) == self.sticky() {
            pos.clamp(0., (self.span() - s.length).max(0.))
        } else {
            pos
        }
    }
    pub fn visible(&self) -> impl Iterator<Item = usize> + '_ {
        let first = self
            .slots
            .partition_point(|s| s.start + s.length < self.offset)
            .saturating_sub(1);
        let end = (self
            .slots
            .partition_point(|s| s.start < self.offset + self.span())
            + 1)
        .min(self.slots.len());
        let sticky = self.sticky();
        (first..end)
            .filter(move |&i| Some(i) != sticky)
            .chain(sticky)
    }
    pub fn bounds(&self) -> Bounds<Pixels> {
        self.view.bounds()
    }
    pub fn tab_bounds(&self, id: TabId) -> Option<Bounds<Pixels>> {
        let i = self.slots.iter().position(|s| s.item == Item::Tab(id))?;
        let mut r = self.view;
        if self.vertical {
            r.y += self.position(i);
            r.h = self.slots[i].length;
        } else {
            r.x += self.position(i);
            r.w = self.slots[i].length;
        }
        Some(r.bounds())
    }
    pub fn line(&self, index: usize) -> f32 {
        self.slots
            .iter()
            .enumerate()
            .find(|(_, s)| s.index >= index)
            .map_or(self.span(), |(i, _)| self.position(i))
            .clamp(0., self.span())
    }
    pub fn hit(&self, nav: &Navigation, p: Point<Pixels>, bundle: bool) -> Option<Placement> {
        let a = self.coord(p);
        if self.vertical {
            if p.x < px(-8.) || p.x > px(self.view.w) || a < -36. || a > self.span() + 40. {
                return None;
            }
        } else if p.y < px(-12.) || p.y > px(56.) || a < -32. || a > self.view.w + 60. {
            return None;
        }
        let slot = self
            .sticky()
            .filter(|&i| (self.position(i)..self.position(i) + self.slots[i].length).contains(&a))
            .unwrap_or_else(|| {
                self.slots
                    .partition_point(|s| s.start + s.length <= a + self.offset)
            });
        let Some(s) = self.slots.get(slot) else {
            return Some(Placement {
                index: nav.tabs.len(),
                join: None,
            });
        };
        let frac = (a - self.position(slot)) / s.length;
        let mut at = Placement {
            index: if frac <= 0.5 { s.index } else { s.end },
            join: None,
        };
        match s.item {
            Item::Header(g) if !bundle && (0.2..=0.8).contains(&frac) => {
                at.index = s.end;
                at.join = Some(g);
            }
            Item::Tab(id) if !bundle => {
                // 组首前、组尾后是脱组的缝隙；内部插入延续颜色。
                if let Some(g) = nav.groups.of(id)
                    && at.index > 0
                    && at.index < nav.tabs.len()
                    && nav.groups.of(nav.tabs[at.index - 1]) == Some(g)
                    && nav.groups.of(nav.tabs[at.index]) == Some(g)
                {
                    at.join = Some(g);
                }
            }
            _ => at.index = nav.boundary(at.index),
        }
        Some(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn defaults() -> Vec<config::workbench::LayoutNode> {
        config::workbench::resolve_surface(
            &Default::default(),
            &Default::default(),
            config::Surface::WindowBar,
        )
    }

    #[test]
    fn window_bar_hidden_moved_and_overflow() {
        let mut nodes = defaults();
        let measure = |nodes: &[_]| {
            TitleMetrics::measure(1050., nodes, true, false, false, false, false, true, false)
        };
        let before = measure(&nodes);
        let workspace = nodes.iter().position(|n| n.id == "workspace").unwrap();
        nodes[workspace].parent = "right".into();
        let moved = measure(&nodes);
        assert_eq!(before.left - moved.left, 120.);
        assert_eq!(before.slots, moved.slots);
        nodes[workspace].visible = false;
        let hidden = measure(&nodes);
        assert_eq!(hidden.slots, moved.slots + 120.);
        assert!(!hidden.named);
        for width in 112..960 {
            for (split, vertical) in [(false, false), (true, false), (false, true), (true, true)] {
                let w = width as f32;
                let m = TitleMetrics::measure(
                    w, &nodes, true, true, true, split, vertical, true, !split,
                );
                let total = m.left
                    + m.slots
                    + m.end.iter().map(|&cmd| m.button(cmd)).sum::<f32>()
                    + m.key * (2. * f32::from(m.arrows) + f32::from(m.more))
                    + 2. * m.badge
                    + m.system * TitleMetrics::compact_system(w).0 as f32;
                assert!(
                    total <= w - if width >= 176 { 79.99 } else { 63.99 },
                    "{width}: {total}"
                );
                assert_eq!(
                    m.start.len() + m.end.len() + m.overflow.len(),
                    (if split || vertical { 7 } else { 8 }) + usize::from(!split)
                );
                assert!(!m.overflow.contains(&Cmd::WorkspaceMenu));
                if width == 420 {
                    assert!(m.more && !m.overflow.is_empty());
                }
            }
        }
        assert!(measure(&nodes).overflow.is_empty());
    }

    #[test]
    fn compact_controls_leave_native_drag_space() {
        for width in 112..660 {
            let w = width as f32;
            let (n, key) = TitleMetrics::compact_system(w);
            let space = w - n as f32 * key - TitleMetrics::compact_budget(w);
            assert!(space >= if w >= 176. { DRAG_WIDTH } else { 64. });
        }
    }
    #[test]
    fn pressure_matrix_keeps_drag_region_and_sticky_close() {
        for width in [660., 720., 899., 900., 1024., 1160., 1280., 1440., 1920.] {
            for n in [0, 1, 5, 10, 25, 50, 100] {
                for badges in [false, true] {
                    let m = TitleMetrics::measure(
                        width,
                        &defaults(),
                        true,
                        badges,
                        badges,
                        false,
                        false,
                        n > 1,
                        false,
                    );
                    let drag = width
                        - m.left
                        - m.slots
                        - 6. * m.key
                        - 3. * m.system
                        - if badges { 2. * m.badge } else { 0. };
                    assert!((drag - DRAG_WIDTH).abs() < 0.01);
                    let mut nav = Navigation::new(None);
                    for i in 0..n {
                        nav.append_tab(i);
                    }
                    nav.active = nav.tabs.last().copied();
                    for state in 0..3 {
                        if n > 0 && state == 1 {
                            let g = nav.new_group(n - 1);
                            if n >= 5 {
                                nav.assign(n - 2, Some(g));
                            }
                        }
                        if n > 0 && state == 2 {
                            nav.groups
                                .change(nav.groups.of(n - 1).unwrap(), false, |g| {
                                    g.collapsed = true
                                });
                        }
                        let view = Rect {
                            x: m.left,
                            w: m.slots,
                            h: 36.,
                            ..Default::default()
                        };
                        for offset in [0., 137., 99999.] {
                            let l = StripLayout::solve(&nav, view, false, offset, false, None);
                            assert!(l.view.w >= 0. && l.view.w <= m.slots);
                            for s in &l.slots {
                                match s.item {
                                    Item::Pane(_) => unreachable!(),
                                    Item::Header(_) => assert!((52.0..=112.0).contains(&s.length)),
                                    Item::Tab(id) => assert!(
                                        s.length >= if nav.active == Some(id) { 112. } else { 44. }
                                    ),
                                }
                            }
                            if let Some(id) = nav.active {
                                let r = l.tab_bounds(id).unwrap();
                                assert!(
                                    r.left() >= l.bounds().left() - px(0.01)
                                        && r.right() <= l.bounds().right() + px(0.01),
                                    "{width} {n}: {r:?}"
                                );
                                assert_eq!(
                                    l.visible()
                                        .filter(|&i| l.slots[i].item == Item::Tab(id))
                                        .count(),
                                    1
                                );
                            }
                            if n == 100 {
                                assert!(l.visible().count() < 45);
                            }
                            if state == 2 && n >= 5 {
                                assert!(l.tab_bounds(n - 2).is_none());
                            }
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn vertical_hit_accounts_for_header_scroll_and_collapsed_members() {
        let mut nav = Navigation::new(Some(1));
        for id in 2..12 {
            nav.append_tab(id);
        }
        let g = nav.new_group(2);
        nav.assign(3, Some(g));
        nav.groups.change(g, false, |m| m.collapsed = true);
        let l = StripLayout::solve(
            &nav,
            Rect {
                x: 0.,
                y: 114.,
                w: 240.,
                h: 170.,
            },
            true,
            34.,
            false,
            None,
        );
        let p = point(px(55.), px(131.));
        assert_eq!(
            l.hit(&nav, p, false),
            Some(Placement {
                index: 3,
                join: Some(g)
            })
        );
        assert_eq!(l.hit(&nav, p, true).unwrap().join, None);
        assert_eq!(l.tab_bounds(4).unwrap().top(), px(148.));
    }
}

#[test]
fn split_horizontal_and_vertical_hits_are_pane_local() {
    let mut nav = Navigation::new(Some(1));
    nav.tabs.extend([2, 3, 4]);
    let mut split = split::Split::from_nav(&nav);
    split.insert_column(1, 1, false);
    let view = Rect {
        x: 44.,
        y: 78.,
        w: 360.,
        h: 32.,
    };
    let left = StripLayout::pane_strip(&split, Some(0), view, 0., true);
    let right = StripLayout::pane_strip(&split, Some(1), Rect { x: 450., ..view }, 0., true);
    assert_eq!(
        left.pane_hit(point(px(400.), px(91.)), Some(0)),
        Some((0, 3))
    );
    assert_eq!(
        right.pane_hit(point(px(456.), px(91.)), Some(1)),
        Some((1, 0))
    );
    assert!(left.tab_bounds(1).is_none() && right.tab_bounds(2).is_none());
    let rail = StripLayout::pane_strip(&split, None, Rect { h: 350., ..view }, 0., true);
    assert_eq!(rail.slots[0].item, Item::Pane(0));
    assert_eq!(rail.slots[4].item, Item::Pane(1));
    assert_eq!(rail.pane_hit(point(px(80.), px(220.)), None), Some((1, 0)));
    assert_eq!(rail.pane_line(0, 3), 130.);
    assert_eq!(rail.pane_line(1, 0), 158.);
}
