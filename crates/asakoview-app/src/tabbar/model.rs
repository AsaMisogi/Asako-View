//! 标签序列的唯一写入口。组表只给成员着色，不另存成员数组。
//! 这里既不持有 Window，也不调用 activate：排签不应打断编辑、分栏或解码。
use super::*;
use config::{SavedRun, TabGroupColor as Color, TabGroupOrigin as Origin};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GroupId(pub u64);
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabGroup {
    pub id: GroupId,
    pub title: String,
    pub color: Color,
    pub collapsed: bool,
    // 与持久化共用 Manual / FileType / Smart 枚举，后两者是自动组。
    pub origin: Origin,
    pub semantic_key: Option<String>,
}

pub const COLORS: [Color; 8] = [
    Color::Blue,
    Color::Teal,
    Color::Green,
    Color::Yellow,
    Color::Orange,
    Color::Red,
    Color::Pink,
    Color::Purple,
];
impl TabGroup {
    pub fn paint(&self, t: Theme) -> gpui::Rgba {
        // 同一个语义 token 在深浅主题都向当前前景轻微收敛。
        let i = COLORS.iter().position(|c| *c == self.color).unwrap();
        mix(
            rgb([
                0x448bfa, 0x129b9a, 0x42a35c, 0xd3a220, 0xed812e, 0xe55658, 0xd96aa0, 0x9167de,
            ][i]),
            t.ink,
            0.14,
        )
    }
    pub fn saved(&self, first: usize) -> SavedRun {
        SavedRun {
            first,
            len: 1,
            title: self.title.clone(),
            color: self.color,
            collapsed: self.collapsed,
            origin: self.origin,
            semantic_key: self.semantic_key.clone(),
        }
    }
}
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Membership {
    pub of: HashMap<TabId, GroupId>,
    pub groups: HashMap<GroupId, TabGroup>,
}
#[derive(Clone, Default)]
pub struct GroupState {
    pub live: Membership,
    next: u64,
    pub revision: u64,
    // 单层还原点，存稳定 id；新建、移走、关闭不改变这个历史截面。
    pub undo: Option<Arc<(Vec<TabId>, Membership)>>,
}
impl GroupState {
    pub fn of(&self, id: TabId) -> Option<GroupId> {
        self.live.of.get(&id).copied()
    }
    pub fn group(&self, g: GroupId) -> Option<&TabGroup> {
        self.live.groups.get(&g)
    }
    pub fn create(&mut self, run: SavedRun) -> GroupId {
        self.next += 1;
        let id = GroupId(self.next);
        self.live.groups.insert(
            id,
            TabGroup {
                id,
                title: run.title,
                color: run.color,
                collapsed: run.collapsed,
                origin: run.origin,
                semantic_key: run.semantic_key,
            },
        );
        id
    }
    pub fn change(&mut self, id: GroupId, manual: bool, change: impl FnOnce(&mut TabGroup)) {
        if let Some(group) = self.live.groups.get_mut(&id) {
            change(group);
            if manual {
                group.origin = Origin::Manual;
                group.semantic_key = None;
            }
            self.revision += 1;
        }
    }
}

/// index 一律指删除源项之前的缝隙。显式 join 才能改变归属。
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Placement {
    pub index: usize,
    pub join: Option<GroupId>,
}

impl Navigation {
    pub fn changed(&mut self) {
        let used: HashSet<_> = self.groups.live.of.values().copied().collect();
        self.groups.live.groups.retain(|g, _| used.contains(g));
        self.groups.revision += 1;
        debug_assert!(self.valid_groups());
    }
    fn valid_groups(&self) -> bool {
        let mut seen = HashSet::new();
        let mut runs = HashSet::new();
        let mut last = None;
        for &id in &self.tabs {
            if !seen.insert(id) {
                return false;
            }
            let g = self.groups.of(id);
            if g != last
                && let Some(g) = g
                && (!runs.insert(g) || self.groups.group(g).is_none())
            {
                return false;
            }
            last = g;
        }
        runs.len() == self.groups.live.groups.len()
            && self.groups.live.of.keys().all(|t| seen.contains(t))
    }
    /// 分栏期间窗口列表仍保留所有会话；合回单栏时才按可见栏序展平。
    /// 若手动拖放切断一个颜色组，为后续连续段复制组元数据，避免把无关标签吞进组。
    pub fn merge_panes(&mut self, split: split::Split) {
        let order: Vec<_> = split.panes.into_iter().flat_map(|p| p.tabs).collect();
        debug_assert_eq!(order.len(), self.tabs.len());
        debug_assert_eq!(
            order.iter().collect::<HashSet<_>>(),
            self.tabs.iter().collect()
        );
        self.tabs = order;
        let mut seen = HashSet::new();
        let mut previous = None;
        let mut run = None;
        for &id in &self.tabs {
            let group = self.groups.of(id);
            if group != previous {
                previous = group;
                run = group.map(|g| {
                    if seen.insert(g) {
                        g
                    } else {
                        self.groups.create(self.groups.group(g).unwrap().saved(0))
                    }
                });
            }
            if let Some(g) = run {
                self.groups.live.of.insert(id, g);
            }
        }
        self.changed();
    }
    pub fn append_tab(&mut self, id: TabId) {
        self.tabs.push(id);
        self.changed();
    }
    pub fn replace_tab(&mut self, i: usize, id: TabId) {
        let old = std::mem::replace(&mut self.tabs[i], id);
        if let Some(g) = self.groups.live.of.remove(&old) {
            self.groups.live.of.insert(id, g);
        }
        // 树内原位打开沿用槽位；关闭后再打开同路径则是全新的标签。
        if let Some(undo) = &mut self.groups.undo {
            let (tabs, m) = Arc::make_mut(undo);
            if let Some(old_id) = tabs.iter_mut().find(|v| **v == old) {
                *old_id = id;
            }
            if let Some(g) = m.of.remove(&old) {
                m.of.insert(id, g);
            }
        }
        self.changed();
    }
    pub fn remove_tab(&mut self, i: usize) {
        self.groups.live.of.remove(&self.tabs.remove(i));
        self.changed();
    }
    pub fn members(&self, g: GroupId) -> Vec<TabId> {
        self.tabs
            .iter()
            .copied()
            .filter(|&id| self.groups.of(id) == Some(g))
            .collect()
    }
    pub fn group_end(&self, g: GroupId) -> usize {
        self.tabs
            .iter()
            .rposition(|&id| self.groups.of(id) == Some(g))
            .map_or(self.tabs.len(), |i| i + 1)
    }
    // 不允许把一个新组插入另一个组中间。组外的拖放自动贴到最近边界。
    pub fn boundary(&self, index: usize) -> usize {
        let i = index.min(self.tabs.len());
        if i > 0
            && i < self.tabs.len()
            && let Some(g) = self.groups.of(self.tabs[i])
            && self.groups.of(self.tabs[i - 1]) == Some(g)
        {
            let first = self
                .tabs
                .iter()
                .position(|&t| self.groups.of(t) == Some(g))
                .unwrap();
            let end = self.group_end(g);
            if i - first < end - i { first } else { end }
        } else {
            i
        }
    }
    pub fn place(&mut self, ids: &[TabId], mut at: Placement, bundle: Option<&TabGroup>) {
        if ids.is_empty() {
            return;
        }
        // 整组交接由接收窗分配本地 id；同窗重排复用原组。永不靠标题合并。
        let moving: HashSet<_> = ids.iter().copied().collect();
        let local = self.tabs.contains(&ids[0]);
        let join = if let Some(group) = bundle {
            at.index = self.boundary(at.index);
            Some(if local {
                group.id
            } else {
                // 两个新窗的计数器可能相同，迁入组连数字编号也与来源分离。
                if self.groups.next + 1 == group.id.0 {
                    self.groups.next += 1;
                }
                self.groups.create(group.saved(0))
            })
        } else if let Some(g) = at.join.filter(|g| self.groups.group(*g).is_some()) {
            let first = self
                .tabs
                .iter()
                .position(|&id| self.groups.of(id) == Some(g))
                .unwrap();
            at.index = at.index.clamp(first, self.group_end(g));
            Some(g)
        } else {
            at.index = self.boundary(at.index);
            None
        };
        let index = self.tabs[..at.index]
            .iter()
            .filter(|id| !moving.contains(id))
            .count();
        if local {
            self.tabs.retain(|t| !moving.contains(t));
        }
        for &id in ids {
            self.groups.live.of.remove(&id);
            if let Some(g) = join {
                self.groups.live.of.insert(id, g);
            }
        }
        self.tabs.splice(index..index, ids.iter().copied());
        self.changed();
    }
    pub fn assign(&mut self, id: TabId, g: Option<GroupId>) {
        if !self.tabs.contains(&id) || self.groups.of(id) == g {
            return;
        }
        let index = g
            .or_else(|| self.groups.of(id))
            .map_or(self.tabs.len(), |g| self.group_end(g));
        self.place(&[id], Placement { index, join: g }, None);
        if let Some(g) = g {
            self.groups.change(g, true, |_| {});
        }
    }
    pub fn new_group(&mut self, id: TabId) -> GroupId {
        if self.groups.of(id).is_some() {
            self.assign(id, None);
        }
        let g = self.groups.create(SavedRun {
            title: tr("新分组").into(),
            color: COLORS[self.groups.next as usize % 8],
            ..Default::default()
        });
        self.groups.live.of.insert(id, g);
        self.changed();
        g
    }
    pub fn dissolve(&mut self, g: Option<GroupId>) {
        self.groups
            .live
            .of
            .retain(|_, v| g.is_some_and(|id| id != *v));
        self.changed();
    }
    pub fn undo_groups(&mut self) {
        let Some(history) = self.groups.undo.take() else {
            return;
        };
        let (order, mut m) = Arc::unwrap_or_clone(history);
        let mut tail: HashSet<_> = self.tabs.iter().copied().collect();
        let mut restored: Vec<_> = order.into_iter().filter(|t| tail.remove(t)).collect();
        let live: HashSet<_> = restored.iter().copied().collect();
        m.of.retain(|id, _| live.contains(id));
        restored.extend(self.tabs.iter().filter(|t| tail.contains(t)));
        self.tabs = restored;
        self.groups.live = m;
        self.changed();
    }
}

/// 活动项先读，目录和异步回调也按原始序号入列。缺席者不占位；用户
/// 同时拖走、关闭的成员不会被迟到的回调复活。
#[derive(Default)]
pub struct Restore {
    pub runs: Vec<SavedRun>,
    pub directories: HashSet<usize>,
    placed: std::collections::BTreeMap<usize, TabId>,
    ids: HashMap<usize, GroupId>,
}
impl Restore {
    pub fn loaded(&mut self, nav: &mut Navigation, active: Option<usize>, index: usize, id: TabId) {
        if active.is_none() || !nav.tabs.contains(&id) {
            return;
        }
        let run = self
            .runs
            .iter()
            .find(|r| (r.first..r.first + r.len).contains(&index));
        let join = run
            .and_then(|r| self.ids.get(&r.first))
            .copied()
            .filter(|g| nav.groups.group(*g).is_some());
        let positions: HashMap<_, _> = nav.tabs.iter().enumerate().map(|(i, t)| (*t, i)).collect();
        let before = self
            .placed
            .range(index..)
            .find_map(|(_, t)| positions.get(t).copied());
        let after = self
            .placed
            .range(..index)
            .rev()
            .find_map(|(_, t)| positions.get(t).map(|i| i + 1));
        let slot = before.or(after).unwrap_or(positions[&id]);
        nav.place(&[id], Placement { index: slot, join }, None);
        if let Some(r) = run
            && join.is_none()
        {
            let g = nav.groups.create(r.clone());
            self.ids.insert(r.first, g);
            nav.groups.live.of.insert(id, g);
            nav.changed();
        }
        self.placed.insert(index, id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn atomic_bundle_has_own_identity_and_contiguous_order() {
        let mut nav = Navigation::new(Some(1));
        for i in 2..=6 {
            nav.append_tab(i);
        }
        let g = nav.new_group(1);
        nav.assign(3, Some(g));
        nav.assign(5, Some(g));
        nav.groups.change(g, true, |m| {
            m.color = Color::Pink;
            m.collapsed = true;
        });
        nav.replace_tab(1, 7);
        assert_eq!(nav.members(g), [1, 7, 5]);
        let meta = nav.groups.group(g).unwrap().clone();
        nav.place(
            &nav.members(g),
            Placement {
                index: 6,
                join: None,
            },
            Some(&meta),
        );
        assert_eq!(nav.tabs, [2, 4, 6, 1, 7, 5]);
        let mut dest = Navigation::new(Some(9));
        let other = dest.new_group(9);
        dest.place(
            &nav.members(g),
            Placement {
                index: 1,
                join: None,
            },
            Some(&meta),
        );
        let received = dest.groups.of(7).unwrap();
        assert_ne!(received, other);
        assert_eq!(dest.groups.live.groups[&received].saved(0), meta.saved(0));
        assert_eq!(dest.members(received), [1, 7, 5]);
        for _ in 0..3 {
            nav.remove_tab(3);
        }
        assert!(nav.groups.group(g).is_none());
        dest.assign(7, None);
        dest.assign(1, None);
        assert_eq!(dest.members(received), [5]);
        assert!(dest.valid_groups());
    }
    #[test]
    fn restores_by_ordinal_even_when_callbacks_arrive_out_of_order() {
        let mut nav = Navigation::new(None);
        let mut restore = Restore {
            runs: vec![
                SavedRun {
                    first: 0,
                    len: 3,
                    ..Default::default()
                },
                SavedRun {
                    first: 3,
                    len: 2,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        for i in [4, 2, 3, 0] {
            nav.append_tab(10 + i);
            restore.loaded(&mut nav, Some(4), i, 10 + i);
        }
        assert_eq!(nav.tabs, [10, 12, 13, 14]);
        assert_eq!(nav.groups.of(10), nav.groups.of(12));
        assert_eq!(nav.groups.of(13), nav.groups.of(14));
        assert_ne!(nav.groups.of(12), nav.groups.of(13));
    }
    #[test]
    fn prefab_axis_pin_width_and_hover_are_independent() -> anyhow::Result<()> {
        let mut c = AppConfig::default();
        c.add_workspace("B", vec![]);
        let scope = Some("B");
        c.set_leaf(None, "tabs.axis", config::TabAxis::Vertical)?;
        c.set_leaf(scope, "tabs.width", 330)?;
        c.set_leaf(scope, "tabs.pinned", false)?;
        c.set_leaf(scope, "tabs.hover_expand", false)?;
        assert_eq!(c.prefs(scope).tabs.axis, config::TabAxis::Vertical);
        c.set_leaf(scope, "tabs.axis", config::TabAxis::Horizontal)?;
        for key in [
            "tabs.axis",
            "tabs.pinned",
            "tabs.width",
            "tabs.hover_expand",
        ] {
            assert!(c.is_overridden(scope, key));
            c.clear_override(scope, key)?;
        }
        assert_eq!(c.prefs(scope).tabs, c.ordinary.tabs);
        Ok(())
    }
}
