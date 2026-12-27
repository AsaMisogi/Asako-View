//! 所有面板都是同一遮罩上的兄弟节点。弹出时冻结命令树与目标；
//! 各级只持当前选中项、滚动位置和父项锚点，父菜单不会被子菜单替换。
use super::*;
use asakoview_plugin::Anchor;
use config::workbench::Surface;
use extensions::slots::Target;
#[path = "catalog.rs"]
pub(crate) mod catalog;
use catalog::Build;
type Pos = Point<Pixels>;
type BoxPx = Bounds<Pixels>;
const HOVER: u64 = 120;
const LEAVE: u64 = 220;
const GUARD: u64 = 300;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Source {
    #[default]
    Canvas,
    Toolbar,
    Home,
    Tab(TabId),
    Recent,
    Tree(TabId, bool, bool),
    Favorite,
    Workspace,
    Batch,
}

#[derive(Default, Clone)]
struct CapturedTarget {
    source: Source,
    plugin: Target,
    path: Option<PathBuf>,
    output: Option<PathBuf>,
    document: Option<TabId>,
}
impl CapturedTarget {
    fn capture(
        v: &WorkspaceWindow,
        source: Source,
        path: Option<PathBuf>,
        output: Option<PathBuf>,
        cx: &App,
    ) -> Self {
        let document = v.nav.reading();
        let id = match source {
            Source::Tab(id) => Some(id),
            Source::Canvas | Source::Toolbar => document,
            _ => None,
        };
        Self {
            source,
            plugin: Target::capture(id, path.clone(), cx),
            path,
            output,
            document,
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Action {
    Format(text_view::formatting::Target, text_view::formatting::Choice),
    NewGroup,
    Assign(Option<tabbar::model::GroupId>),
    Command(Cmd),
    Group,
    Slot(Anchor, Cmd),
    Reveal,
    CopyPath,
    Output,
    Open(bool),
    Directory,
    Root,
    Forget,
    Tear,
    Merge,
    Close,
    CloseOthers(i8),
    Notes,
    Colors,
    RecentFile(usize),
    Customize(Surface),
    Syntax,
    RefreshTree,
    RemoveMember,
    Favorite,
    ReloadView,
    Editor(&'static str),
}
#[derive(Clone)]
struct Row {
    label: String,
    glyph: &'static str,
    key: &'static str,
    action: Action,
    bucket: u8,
    on: bool,
    children: Vec<Row>,
}
impl Row {
    /// 仅给易混淆的图标配短名；完整标题和快捷键仍保留在提示中。
    fn short(&self) -> Option<&'static str> {
        Some(match self.action {
            Action::Command(Cmd::Borderless) => tr("无边框"),
            Action::Command(Cmd::Topmost) => tr("置顶"),
            Action::Command(Cmd::LockWindow) => tr("锁定"),
            Action::Command(Cmd::Split(_)) => tr("分栏"),
            Action::Command(Cmd::Clean) => tr("纯净"),
            Action::Command(Cmd::Go) => tr("跳页"),
            Action::Command(Cmd::Order(_)) => tr("页序"),
            Action::Command(Cmd::Layout(PageLayoutMode::Double)) => tr("双页"),
            Action::Command(Cmd::Layout(PageLayoutMode::Single)) => tr("单页"),
            _ => return None,
        })
    }
    fn simple(label: impl Into<String>, glyph: &'static str, action: Action) -> Self {
        Self {
            label: label.into(),
            glyph,
            key: "",
            bucket: 0,
            on: false,
            action,
            children: vec![],
        }
    }
}
#[derive(Default)]
struct Level {
    items: Vec<Row>,
    selected: Option<usize>,
    anchor: Option<usize>,
    scroll: gpui::ScrollHandle,
    bounds: BoxPx,
    lines: Vec<usize>,
    left: bool,
}
impl Level {
    fn new(items: Vec<Row>, anchor: Option<usize>, keyboard: bool) -> Self {
        Self {
            items,
            anchor,
            selected: keyboard.then_some(0),
            ..Default::default()
        }
    }
    fn select(&mut self, key: &str) {
        let n = self.items.len();
        if n == 0 {
            return;
        }
        let i = match (self.selected, key) {
            (Some(i), "up") => (i + n - 1) % n,
            (None, "up") => n - 1,
            (Some(i), _) => (i + 1) % n,
            _ => 0,
        };
        self.selected = Some(i);
        if let Some(line) = self.lines.get(i) {
            self.scroll.scroll_to_item(*line);
        }
    }
}
#[derive(Default)]
pub(crate) struct MenuSession {
    epoch: u64,
    origin: Pos,
    target: CapturedTarget,
    chain: Vec<Level>,
    focus_depth: usize,
    pointer: Option<Pos>,
    keyboard: bool,
    intent: Option<(usize, Option<usize>)>,
    timer: Option<gpui::Task<()>>,
    status: bool,
    guard: Option<(Pos, Instant)>,
    recent: Vec<PathBuf>,
    trigger: Option<BoxPx>,
}
impl MenuSession {
    pub(crate) fn status(&mut self) {
        self.status = true;
    }
    pub(crate) fn path(&self) -> Option<&Path> {
        self.target.path.as_deref()
    }
    pub(super) fn parent(&self) -> Modal {
        match self.target.source {
            Source::Favorite => Modal::Favorites,
            Source::Workspace => Modal::Workspaces,
            _ => Modal::None,
        }
    }
    fn cancel(&mut self) {
        self.timer = None;
        self.intent = None;
    }
    fn enter(&mut self, depth: usize, index: usize, keyboard: bool) {
        self.cancel();
        let Some(level) = self.chain.get_mut(depth) else {
            return;
        };
        let Some(item) = level.items.get(index) else {
            return;
        };
        level.selected = Some(index);
        let children = item.children.clone();
        self.chain.truncate(depth + 1);
        self.focus_depth = depth;
        if !children.is_empty() {
            self.chain.push(Level::new(children, Some(index), keyboard));
            self.focus_depth += 1;
        }
    }
    fn back(&mut self) -> bool {
        self.cancel();
        if self.chain.len() < 2 {
            return false;
        }
        self.chain.pop();
        self.focus_depth = self.chain.len() - 1;
        true
    }
}
/// 用到子面板近边的插值判断三角形；同一顶点最长只保护 300ms，
// 签名方向随左右翻转自动镜像，不因每个 move 刷新期限。
fn corridor(start: Pos, p: Pos, child: BoxPx, left: bool, elapsed: Duration) -> bool {
    let edge = if left { child.right() } else { child.left() };
    if elapsed >= Duration::from_millis(GUARD) || (edge - start.x).abs() < px(1.) {
        return false;
    }
    let k = (p.x - start.x) / (edge - start.x);
    (0.0..=1.0).contains(&k)
        && p.y >= start.y + (child.top() - start.y) * k - px(10.)
        && p.y <= start.y + (child.bottom() - start.y) * k + px(10.)
}
fn place(
    origin: Pos,
    screen: gpui::Size<Pixels>,
    dims: gpui::Size<Pixels>,
    parent: Option<(BoxPx, bool)>,
) -> (BoxPx, bool) {
    let pad = px(6.);
    let width = dims.width.min((screen.width - pad * 2.).max(px(1.)));
    let height = dims.height.min((screen.height - pad * 2.).max(px(1.)));
    let (x, left) = if let Some((b, prefer_left)) = parent {
        let l = b.left() - width - px(3.);
        let r = b.right() + px(3.);
        let left = if l >= pad && prefer_left {
            true
        } else if r + width <= screen.width - pad {
            false
        } else {
            l >= pad || b.left() > screen.width - b.right()
        };
        (if left { l } else { r }, left)
    } else {
        (origin.x, false)
    };
    (
        Bounds::new(
            point(
                x.min(screen.width - width - pad).max(pad),
                origin.y.min(screen.height - height - pad).max(pad),
            ),
            size(width, height),
        ),
        left,
    )
}
impl WorkspaceWindow {
    pub(crate) fn show_popup(
        &mut self,
        source: Source,
        pos: Pos,
        path: Option<PathBuf>,
        output: Option<PathBuf>,
        cx: &mut Cx,
    ) {
        let target = CapturedTarget::capture(self, source, path, output, cx);
        let recent = if matches!(source, Source::Home | Source::Toolbar) && self.nav.home {
            app(cx).config.recent_files.clone()
        } else {
            vec![]
        };
        self.popup = MenuSession {
            recent,
            origin: pos,
            epoch: self.popup.epoch.wrapping_add(1),
            target,
            ..Default::default()
        };
        self.modal = match source {
            Source::Recent => Modal::Recent(pos),
            Source::Tab(id) => Modal::Tab(id, pos.x.into(), pos.y.into()),
            _ => Modal::Bars(pos),
        };
        cx.stop_propagation();
        cx.notify();
    }
    pub(crate) fn popup_row(
        source: Source,
        path: PathBuf,
        output: Option<PathBuf>,
        cx: &Cx,
    ) -> impl Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + use<> {
        let view = cx.weak_entity();
        move |e, _, cx| {
            let _ = view.update(cx, |this, cx| {
                this.show_popup(source, e.position, Some(path.clone()), output.clone(), cx)
            });
        }
    }

    pub(crate) fn popup_at_tree(&self, path: &Path) -> bool {
        matches!(self.modal, Modal::Bars(_))
            && matches!(self.popup.target.source, Source::Tree(..))
            && self.popup.path() == Some(path)
    }
    pub(crate) fn menu_depth(&self) -> usize {
        self.popup.chain.len()
    }
    pub(crate) fn popup_valid(&self) -> bool {
        let Some(root) = self.popup.chain.first() else {
            return false;
        };
        root.items.iter().any(|r| r.action == Action::Reveal)
            && (self.popup.target.output.is_none()
                || root.items.iter().any(|r| r.action == Action::Output))
    }
    pub(crate) fn close_popup(&mut self, cx: &mut Cx) {
        self.modal = self.popup.parent();
        self.popup = MenuSession {
            epoch: self.popup.epoch.wrapping_add(1),
            ..Default::default()
        };
        cx.notify();
    }
    fn invoke_popup(&mut self, action: Action, w: &mut Window, cx: &mut Cx) {
        if app(cx).blocked() || self.closing.is_some() {
            return;
        }
        let target = &self.popup.target;
        let source = target.source;
        if matches!(source, Source::Canvas | Source::Toolbar | Source::Batch)
            && target.document != self.nav.reading()
            || matches!(source,Source::Tab(id) if !self.nav.tabs.contains(&id))
            || matches!(source,Source::Tree(id,..) if self.nav.active!=Some(id))
        {
            return self.close_popup(cx);
        }
        self.popup.cancel();
        match action {
            Action::Slot(anchor, cmd) => {
                let target = self.popup.target.plugin.clone();
                self.close_popup(cx);
                if let Some(entry) = target.entries(anchor, cx).iter().find(|e| e.cmd == cmd) {
                    target.execute(entry, self, w, cx);
                }
                return;
            }
            Action::Command(cmd) => {
                // act 先取旧模态；提前 close 会使 action_hit 退回左图。
                if cmd == Cmd::ThemeMenu {
                    self.theme_anchor
                        .set(Bounds::new(self.popup.origin, size(px(1.), px(1.))));
                }
                if cmd == Cmd::ViewMenu {
                    self.view_anchor
                        .set(Bounds::new(self.popup.origin, size(px(1.), px(1.))));
                }
                // 工具栏下拉不沿用上一次右键留下的双页命中。
                if source == Source::Toolbar {
                    self.close_popup(cx);
                }
                self.act(cmd, w, cx);
                return;
            }
            _ => {}
        }
        let path = self.popup.target.path.take();
        let output = self.popup.target.output.take();
        let old = self.modal;
        let recent = std::mem::take(&mut self.popup.recent);
        self.close_popup(cx);
        match (action, source) {
            (Action::Format(target, choice), Source::Canvas) => {
                self.format_markdown(target, choice, w, cx)
            }
            (Action::RecentFile(i), _) => {
                if let Some(path) = recent.get(i) {
                    self.open_files(vec![path.clone()], false, w, cx);
                }
            }
            (Action::Customize(surface), _) => self.act(Cmd::Workbench(surface), w, cx),
            (Action::Syntax, _) => {
                self.finish_block(cx);
                self.modal = Modal::Syntax(None);
                w.focus(&self.focus, cx);
            }
            (Action::RefreshTree, Source::Tree(id, ..)) => self.refresh_tree_item(id, cx),
            (Action::Favorite, _) => {
                if let Some(path) = path {
                    self.save_favorite_path(path, cx);
                }
            }
            (Action::RemoveMember, Source::Workspace) => {
                if let Some(path) = path {
                    self.remove_member(&path, cx);
                }
            }
            (Action::RemoveMember, Source::Favorite) => {
                if let Some(path) = path {
                    self.remove_saved_path(&path, cx);
                }
            }
            (Action::ReloadView, _) => self.reload_current_view(cx),
            (Action::Editor(key), _) => {
                if let Some(id) = self.nav.reading() {
                    self.editor_command(
                        id,
                        key,
                        if source == Source::Batch {
                            path.as_deref()
                        } else {
                            None
                        },
                        w,
                        cx,
                    );
                }
            }
            (Action::Reveal, _) => {
                if let Some(path) = path {
                    cx.reveal_path(&path);
                }
            }
            (Action::Output, _) => {
                if let Some(path) = output {
                    cx.reveal_path(&path);
                }
            }
            (Action::CopyPath, _) => {
                if let Some(path) = path {
                    state(cx).next_copy();
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                        path.display().to_string(),
                    ));
                    self.notify(tr("已复制文件路径"), cx);
                }
            }
            (Action::Directory, _) => {
                if let Some(dir) = path {
                    cx.open_with_system(&dir);
                }
            }
            (Action::Root, Source::Tree(id, ..)) => {
                if let Some(dir) = path
                    && self.nav.active == Some(id)
                {
                    self.change_root(id, dir, w, cx);
                }
            }
            (Action::Open(new), _) => {
                if let Some(path) = path {
                    match source {
                        Source::Favorite => self.open_favorite(path, w, cx),
                        Source::Workspace => self.open_member(path, cx),
                        Source::Tree(id, ..) => self.pick_path(id, &path, new, w, cx),
                        _ => self.open_files(vec![path], new, w, cx),
                    }
                }
            }
            (Action::Forget, _) => {
                if let Some(path) = path {
                    self.recent_target = path;
                    self.forget_recent(false, cx);
                }
            }
            (Action::Notes, _) => {
                if let Some(id) = self.nav.reading() {
                    self.toggle_notes(id, cx);
                }
            }
            (_, Source::Tab(id)) if self.nav.tabs.contains(&id) => match action {
                Action::NewGroup => {
                    let g = self.nav.new_group(id);
                    self.reveal = true;
                    self.edit_group(g, self.popup.origin, w, cx);
                }
                Action::Assign(group) => {
                    if group.is_none_or(|g| self.nav.groups.group(g).is_some()) {
                        self.nav.assign(id, group);
                        self.reveal = true;
                        cx.notify();
                    }
                }
                Action::Tear => {
                    if let Modal::Tab(_, x, y) = old {
                        self.tear(id, point(px(x), px(y + 55.)), w, cx);
                    }
                }
                Action::Merge => {
                    if let Some(dest) = self.merge_destination(id, w, cx) {
                        self.merge_tab(dest, w, cx);
                    }
                }
                Action::Close => self.remove(id, false, w, cx),
                Action::CloseOthers(direction) => {
                    let current = self.nav.tabs.iter().position(|&t| t == id).unwrap();
                    let tabs = self
                        .nav
                        .tabs
                        .iter()
                        .enumerate()
                        .filter_map(|(i, &t)| {
                            (t != id
                                && match direction {
                                    -1 => i < current,
                                    1 => i > current,
                                    _ => true,
                                })
                            .then_some(t)
                        })
                        .collect();
                    self.close_plan(save::Target::Tabs(tabs), w, cx);
                }
                _ => {}
            },
            _ => {}
        }
    }

    pub(crate) fn popup_key(&mut self, key: &str, w: &mut Window, cx: &mut Cx) -> bool {
        if !matches!(
            self.modal,
            Modal::Bars(_) | Modal::Recent(_) | Modal::Tab(..)
        ) {
            return false;
        }
        self.ensure_menu(w, cx);
        let m = &mut self.popup;
        m.cancel();
        m.keyboard = true;
        m.pointer = Some(w.mouse_position());
        m.guard = None;
        let d = m.focus_depth;
        let level = &mut m.chain[d];
        match key {
            "escape" | "left" => {
                if !m.back() {
                    self.close_popup(cx);
                }
            }
            "down" | "up" => level.select(key),
            "enter" | "right" => {
                let index = level.selected.unwrap_or(0);
                if let Some(row) = level.items.get(index) {
                    if !row.children.is_empty() {
                        m.enter(d, index, true);
                    } else if key == "enter" {
                        let action = row.action;
                        self.invoke_popup(action, w, cx);
                    }
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }
    fn ensure_menu(&mut self, w: &Window, cx: &Cx) {
        if !self.popup.chain.is_empty() {
            return;
        }
        let target = &self.popup.target;
        let surface = self.surface_for(target.source, cx);
        let build = Build {
            view: self,
            surface,
            target,
            w: Some(w),
            cx,
        };
        let items = if self.popup.status {
            build.slots(Anchor::StatusTrailing)
        } else {
            build.rows()
        };
        self.popup.chain.push(Level::new(items, None, false));
    }
    /// 只有目标发生变化才排一个定时器。悬停、键盘和鼠标按下都能撤销旧意图。
    fn menu_intent(&mut self, depth: usize, index: Option<usize>, delay: u64, cx: &mut Cx) {
        let m = &mut self.popup;
        let intent = (depth, index);
        if m.intent == Some(intent) {
            return;
        }
        m.intent = Some(intent);
        let epoch = m.epoch;
        m.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
            let _ = this.update(cx, |v, cx| {
                let m = &mut v.popup;
                if m.epoch != epoch || m.intent != Some(intent) || m.keyboard {
                    return;
                }
                if let Some(i) = index {
                    m.enter(depth, i, false);
                } else if m.trigger.is_some() {
                    v.close_popup(cx);
                    return;
                } else {
                    m.chain.truncate(1);
                    m.focus_depth = 0;
                    m.chain[0].selected = None;
                    m.intent = None;
                }
                cx.notify();
            });
        }));
    }
    pub(super) fn menu_motion(&mut self, p: Pos, hit: Option<(usize, usize)>, cx: &mut Cx) {
        let m = &mut self.popup;
        if m.chain.is_empty() || m.pointer == Some(p) {
            return;
        }
        m.pointer = Some(p);
        m.keyboard = false;
        let Some((depth, i)) = hit else {
            if m.trigger.is_some_and(|b| b.contains(&p))
                || m.chain.iter().any(|l| l.bounds.contains(&p))
            {
                m.cancel();
                return;
            }
            self.menu_intent(0, None, LEAVE, cx);
            return;
        };
        let Some(level) = m.chain.get(depth) else {
            return;
        };
        let Some(item) = level.items.get(i) else {
            return;
        };
        let child = m.chain.get(depth + 1);
        let now = Instant::now();
        if child.is_some_and(|c| c.anchor == Some(i)) {
            m.cancel();
            m.guard = Some((p, now));
            return;
        }
        let group = !item.children.is_empty();
        if let Some(c) = child
            && let Some((start, at)) = m.guard
            && corridor(start, p, c.bounds, c.left, now - at)
        {
            let remaining = GUARD.saturating_sub((now - at).as_millis() as u64);
            self.menu_intent(depth, Some(i), remaining, cx);
            return;
        }
        if level.selected == Some(i) && m.intent == Some((depth, Some(i))) {
            return;
        }
        if child.is_none() && level.selected == Some(i) && m.intent.is_none() && !group {
            return;
        }
        m.cancel();
        m.guard = group.then_some((p, now));
        m.chain.truncate(depth + 1);
        m.focus_depth = depth;
        m.chain[depth].selected = Some(i);
        if group {
            self.menu_intent(depth, Some(i), HOVER, cx);
        }
        cx.notify();
    }

    pub(super) fn context_menu(&mut self, w: &Window, cx: &Cx) -> Div {
        self.ensure_menu(w, cx);
        let t = theme(cx);
        let mut root = div().absolute().inset_0();
        let scale = prefs(cx).ui_font_scale.max(1.);
        let height = 32. * scale;
        let mut origin = self.popup.origin;
        let mut parent = None;
        let epoch = self.popup.epoch;
        for depth in 0..self.popup.chain.len() {
            let l = &mut self.popup.chain[depth];
            let mut lines: Vec<Vec<usize>> = Vec::new();
            let mut last = None;
            let mut offsets = Vec::new();
            let mut total = 0.;
            l.lines.clear();
            // 横排热区仍逐个占据键盘序号，ScrollHandle 则按真实行号滚动。
            for (i, r) in l.items.iter().enumerate() {
                if last != Some(r.bucket)
                    || !matches!(r.bucket, 2..=4 | 6 | 10 | 11 | 13)
                    || lines.last().is_none_or(|line| line.len() >= 5)
                {
                    let gap = if last.is_some() && last != Some(r.bucket) {
                        6.
                    } else {
                        0.
                    };
                    // 窗口态一排五键，图标下直接标明动作，比只靠相近图形和提示可靠。
                    let h = if r.bucket == 6 { 48. * scale } else { height };
                    total += gap;
                    offsets.push((total, gap, h));
                    lines.push(vec![]);
                    total += h;
                }
                last = Some(r.bucket);
                l.lines.push(lines.len() - 1);
                lines.last_mut().unwrap().push(i);
            }
            let (b, left) = place(
                origin,
                w.viewport_size(),
                size(px(288. * scale), px(total + 14.)),
                parent,
            );
            l.bounds = b;
            l.left = left;
            parent = Some((b, left));
            let level = &self.popup.chain[depth];
            if let Some(i) = self.popup.chain.get(depth + 1).and_then(|c| c.anchor) {
                origin.y = (b.top() + px(offsets[level.lines[i]].0) + level.scroll.offset().y)
                    .clamp(b.top(), (b.bottom() - px(height)).max(b.top()));
            }
            let mut content = col()
                .id(("context-options", depth))
                .w_full()
                .min_h_0()
                .flex_1()
                .overflow_y_scroll()
                .track_scroll(&level.scroll);
            for (n, line) in lines.iter().enumerate() {
                let compact = line.len() > 1;
                let (_, gap, height) = offsets[n];
                let mut strip = row().flex_none().w_full().h(px(height)).gap(px(2.));
                for &i in line {
                    let r = &level.items[i];
                    let selected = level.selected == Some(i);
                    let group = !r.children.is_empty();
                    let label = r.label.clone();
                    let hint = if r.key.is_empty() {
                        label.clone()
                    } else {
                        format!("{}   {}", label, r.key)
                    };
                    let mut entry = row()
                        .id(("menu-cell", i))
                        .flex_1()
                        .min_w_0()
                        .h(px(height))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(t.soft).text_color(t.accent))
                        .when(r.on && !selected, |d| {
                            d.text_color(t.accent)
                                .when(compact, |d| d.bg(mix(t.elevated, t.soft, 0.65)))
                        })
                        .active(move |s| s.bg(t.line))
                        .when(compact, |d| d.justify_center())
                        .when(!compact, |d| d.px(px(9.)).gap(px(9.)))
                        .when(compact && r.bucket == 6, |d| d.flex_col().gap(px(2.)))
                        .when(!compact || r.bucket != 4 || r.short().is_none(), |d| {
                            d.child(
                                icon(r.glyph, if compact && r.bucket != 6 { 18. } else { 16. })
                                    .text_color(if selected || r.on { t.accent } else { t.muted }),
                            )
                        })
                        .when(compact, |d| {
                            d.when_some(r.short(), |d, label| {
                                d.child(
                                    div()
                                        .max_w_full()
                                        .truncate()
                                        .text_size(ui_size(11.5))
                                        .child(label),
                                )
                            })
                        })
                        .tooltip(move |_, cx| cx.new(|_| Tip::text(hint.clone())).into())
                        .on_mouse_move(cx.listener(move |v, e: &gpui::MouseMoveEvent, _, cx| {
                            if v.popup.epoch == epoch {
                                v.menu_motion(e.position, Some((depth, i)), cx);
                            }
                        }))
                        .on_click(cx.listener(move |v, _, w, cx| {
                            if v.popup.epoch != epoch {
                                return;
                            }
                            if group {
                                v.popup.enter(depth, i, false);
                                cx.notify();
                            } else if let Some(r) =
                                v.popup.chain.get(depth).and_then(|l| l.items.get(i))
                            {
                                v.invoke_popup(r.action, w, cx);
                            }
                        }));
                    if !compact {
                        entry = entry.child(div().flex_1().min_w_0().truncate().child(label));
                        if r.action == Action::Colors {
                            entry = entry.child(annotations::swatches(self, cx));
                        } else if group {
                            entry = entry.child(
                                icon(
                                    if self
                                        .popup
                                        .chain
                                        .get(depth + 1)
                                        .is_some_and(|c| c.left && c.anchor == Some(i))
                                    {
                                        "prev"
                                    } else {
                                        "next"
                                    },
                                    14.,
                                )
                                .text_color(t.muted),
                            );
                        } else if r.on {
                            entry = entry.child(icon("check", 14.).text_color(t.accent));
                        } else {
                            entry = entry.child(
                                mono(cx)
                                    .text_size(ui_size(12.))
                                    .text_color(t.muted)
                                    .child(r.key),
                            );
                        }
                    }
                    if app(cx).test {
                        let probe = match r.action {
                            Action::Command(Cmd::Hud(_)) => Some(smoke::MENU_HUD),
                            Action::Command(Cmd::FindSelection) => Some(smoke::MENU_FIND),
                            Action::Merge => Some(smoke::MERGE_TAB),
                            Action::Group => Some(smoke::MORE),
                            Action::Forget => Some(smoke::REMOVE_RECENT),
                            Action::NewGroup => Some(smoke::NEW_GROUP),
                            Action::Reveal => Some(smoke::MENU_REVEAL),
                            _ => None,
                        };
                        entry =
                            entry.when_some(probe, |d, k| d.relative().child(self.probe_exact(k)));
                    }
                    if app(cx).test {
                        entry = self.mark_tool_path(entry, r);
                    }
                    strip = strip.child(entry);
                }
                content = content.child(
                    col()
                        .flex_none()
                        .w_full()
                        .h(px(height + gap))
                        .when(gap > 0., |d| {
                            d.child(divider(t).mx_2().mt(px(2.)).mb(px(3.)))
                        })
                        .child(strip),
                );
            }
            root = root.child(
                panel(t)
                    .absolute()
                    .left(b.left())
                    .top(b.top())
                    .w(b.size.width)
                    .h(b.size.height)
                    .p(px(6.))
                    .occlude()
                    .child(content)
                    .when(app(cx).test && depth == 0, |d| {
                        d.child(self.probe_exact(smoke::MENU_PANEL))
                    }),
            );
        }
        root
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flip_clamp_and_protect_diagonals() {
        let p = point(px(769.), px(585.));
        let screen = size(px(800.), px(600.));
        let (root, _) = place(p, screen, size(px(288.), px(360.)), None);
        let (child, left) = place(p, screen, size(px(288.), px(940.)), Some((root, false)));
        assert!(
            left && child.right() < root.left()
                && child.bottom() <= screen.height
                && child.top() >= px(0.)
        );
        let a = root.center();
        let b = point(a.x - px(90.), a.y - px(60.));
        assert!(corridor(a, b, child, left, Duration::from_millis(201)));
        assert!(!corridor(a, b, child, left, Duration::from_millis(300)));
        assert!(!corridor(
            a,
            point(a.x + px(10.), a.y),
            child,
            left,
            Duration::ZERO
        ));
    }
    #[test]
    fn keyboard_retains_parent_and_target() {
        let mut m = MenuSession::default();
        let mut group = Row::simple("g", "more", Action::Group);
        group
            .children
            .push(Row::simple("copy", "copy", Action::CopyPath));
        m.target.source = Source::Tab(31);
        m.chain.push(Level::new(vec![group], None, false));
        m.chain[0].select("up");
        m.enter(0, 0, true);
        assert_eq!(m.focus_depth, 1);
        assert_eq!(m.chain[1].selected, Some(0));
        assert!(m.back() && !m.back());
        assert_eq!(m.chain[0].selected, Some(0));
        assert_eq!(m.target.source, Source::Tab(31));
    }
}

// 工具栏按实际像素做一次前缀装箱，只有尾项确实放不下时才为溢出按钮留位。
// 触发器记录最终绘制矩形，不从鼠标当前位置倒推菜单锚点。
fn fit_count(costs: &[f32], available: f32) -> usize {
    if costs.iter().sum::<f32>() <= available {
        return costs.len();
    }
    let mut room = available - 34.;
    costs
        .iter()
        .take_while(|&&cost| {
            room -= cost;
            room >= 0.
        })
        .count()
}
impl WorkspaceWindow {
    // 跟随工作台布局验证真实可点击入口，含预算溢出后多出来的一级。
    fn mark_tool_path(&self, mut button: gpui::Stateful<Div>, r: &Row) -> gpui::Stateful<Div> {
        fn leads(r: &Row, cmd: Cmd) -> bool {
            r.action == Action::Command(cmd) || r.children.iter().any(|c| leads(c, cmd))
        }
        for (cmd, k) in [
            (Cmd::ViewMenu, smoke::VIEW_PATH),
            (Cmd::ThemeMenu, smoke::THEME_PATH),
        ] {
            if leads(r, cmd) {
                button = button.relative().child(self.probe_exact(k));
            }
        }
        button
    }
    fn trigger_tools(&mut self, anchor: BoxPx, rows: Vec<Row>, cx: &mut Cx) {
        if self.modal != Modal::None || self.drag.is_some() {
            return;
        }
        let path = self.toolbar_path(cx);
        self.show_popup(
            Source::Toolbar,
            point(anchor.left(), anchor.bottom() + px(3.)),
            path,
            None,
            cx,
        );
        self.popup.trigger = Some(anchor);
        self.popup.chain.push(Level::new(rows, None, false));
    }
    pub(crate) fn toolbar_path(&self, cx: &App) -> Option<PathBuf> {
        let id = self.nav.active?;
        if self.nav.reading().is_none() && !matches!(&tab(cx, id).content, TabContent::Extension(_))
        {
            return None;
        }
        tab(cx, id).path()
    }
    pub(crate) fn workbench_tools(&self, width: f32, cx: &Cx) -> Div {
        let surface = self.doc_surface(true, cx);
        let path = self.toolbar_path(cx);
        let target = CapturedTarget::capture(self, Source::Toolbar, path, None, cx);
        let build = Build {
            view: self,
            target: &target,
            surface,
            w: None,
            cx,
        };
        let mut items = build.rows();
        let mut costs = vec![];
        let mut last = None;
        let mut gaps = vec![];
        let slot = if width < 820. { 29. } else { 33. };
        for r in &items {
            let gap = last.is_some() && last != Some(r.bucket);
            gaps.push(gap);
            last = Some(r.bucket);
            let scale = prefs(cx).ui_font_scale.max(1.);
            let span = match r.action {
                Action::Command(Cmd::Mode) => 164. * scale,
                Action::Command(Cmd::Go | Cmd::Order(_) | Cmd::Split(_)) => 48. * scale,
                Action::Editor("save" | "run") => {
                    (if i18n::column() == 2 { 152. } else { 122. }) * scale
                }
                Action::Group if r.label != tr("更多") => 94. * scale,
                _ => slot,
            };
            costs.push(span + if gap { 11. } else { 0. });
        }
        let n = fit_count(&costs, width - 16.);
        if n < items.len() {
            let mut overflow = Row::simple(tr("更多操作"), "more", Action::Group);
            overflow.children = items.split_off(n);
            items.push(overflow);
        }
        let t = theme(cx);
        let mut bar = row()
            .w_full()
            .h(px(42.))
            .flex_none()
            .px(px(8.))
            .whitespace_nowrap()
            .bg(t.surface)
            .border_b_1()
            .border_color(t.line)
            .on_mouse_down(MouseButton::Right, cx.listener(Self::toolbar_menu));
        for (i, r) in items.into_iter().enumerate() {
            let gap = gaps.get(i) == Some(&true);
            let span = if i == n {
                slot
            } else {
                costs[i] - if gap { 11. } else { 0. }
            };
            if i == n {
                bar = bar.child(div().flex_1());
            } else if gap {
                bar = bar.child(div().mx(px(5.)).w(px(1.)).h(px(18.)).flex_none().bg(t.line));
            }
            if r.action == Action::Command(Cmd::Mode)
                && let Some(id) = self.nav.reading()
            {
                bar = bar.child(div().w(px(span)).flex_none().child(self.mode_pill(id, cx)));
                continue;
            }
            let text = match r.action {
                Action::Command(Cmd::Go | Cmd::Order(_) | Cmd::Split(_)) => {
                    r.short().map(str::to_owned)
                }
                Action::Editor("save" | "run") => Some(r.label.clone()),
                Action::Group if i != n && r.label != tr("更多") => Some(r.label.clone()),
                _ => None,
            };
            let label = if r.key.is_empty() {
                r.label.clone()
            } else {
                format!("{}   {}", r.label, r.key)
            };
            let on = r.on;
            let mut button = row()
                .id(("work-tool", i))
                .flex_none()
                .w(px(span - 2.))
                .mr(px(2.))
                .h(px(29.))
                .rounded(px(7.))
                .cursor_pointer()
                .justify_center()
                .when(on, |d| d.bg(t.soft).text_color(t.accent))
                .hover(move |d| d.bg(t.soft).text_color(t.accent))
                .active(move |d| d.bg(t.line))
                .tooltip(move |_, cx| cx.new(|_| Tip::text(label.clone())).into())
                .when(text.is_none(), |d| {
                    d.child(icon(r.glyph, 17.).text_color(if on { t.accent } else { t.ink }))
                })
                .when_some(text, |d, text| {
                    d.px(px(4.))
                        .gap(px(3.))
                        .text_size(ui_size(12.))
                        .when(matches!(r.action, Action::Editor(_)), |d| {
                            d.bg(t.soft)
                                .text_color(t.accent)
                                .child(icon("save", 15.).text_color(t.accent))
                        })
                        .child(div().min_w_0().truncate().child(text))
                        .when(!r.children.is_empty(), |d| d.child(icon("down", 12.)))
                });
            if app(cx).test {
                button = self.mark_tool_path(button, &r);
            }
            if r.children.is_empty() {
                let action = r.action;
                let target = target.clone();
                button = button.on_click(cx.listener(move |v, _, w, cx| {
                    if v.nav.reading() != target.document {
                        return;
                    }
                    if let Action::Command(cmd) = action {
                        if cmd == Cmd::ThemeMenu {
                            v.theme_anchor
                                .set(Bounds::new(w.mouse_position(), size(px(1.), px(1.))));
                        }
                        v.act(cmd, w, cx);
                    } else {
                        v.popup.target = target.clone();
                        v.invoke_popup(action, w, cx);
                    }
                }));
            } else {
                let bounds = std::rc::Rc::new(std::cell::Cell::new(BoxPx::default()));
                let b = bounds.clone();
                let hover = b.clone();
                let group = r.children;
                let children = group.clone();
                button = button
                    .relative()
                    .child(
                        gpui::canvas(move |rect, _, _| b.set(rect), |_, _, _, _| {})
                            .absolute()
                            .inset_0(),
                    )
                    .on_hover(cx.listener(move |v, inside: &bool, _, cx| {
                        if v.modal != Modal::None {
                            return;
                        }
                        v.popup.cancel();
                        if !inside {
                            return;
                        }
                        let rows = children.clone();
                        let rect = hover.get();
                        let document = v.nav.reading();
                        v.popup.timer = Some(cx.spawn(async move |this, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(HOVER))
                                .await;
                            let _ = this.update(cx, |v, cx| {
                                if v.nav.reading() == document {
                                    v.trigger_tools(rect, rows, cx);
                                }
                            });
                        }));
                    }))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.trigger_tools(bounds.get(), group.clone(), cx)
                    }));
            }
            bar = bar.child(button);
        }
        bar
    }
}
#[test]
fn exact_fit_never_hides_the_tail() {
    assert_eq!(fit_count(&[33., 44., 33.], 110.), 3);
    assert_eq!(fit_count(&[33., 44., 33.], 109.), 1);
    assert_eq!(fit_count(&[33., 44., 33.], 30.), 0);
}
