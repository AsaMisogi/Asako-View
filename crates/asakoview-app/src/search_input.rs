//! 面板搜索只共享单行编辑算法，不共享输入状态。显示草稿与已提交查询分开，
//! Windows 组词期间的临时拼音不会触发目录扫描或改变菜单选择。
use super::*;
use gpui::{FocusHandle, HighlightStyle, KeyDownEvent, ScrollHandle, StyledText};
use input::Field;
use std::{cell::Cell, rc::Rc};
type Cx<'a> = Context<'a, WorkspaceWindow>;
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum SearchTarget {
    Home,
    File,
    Recent,
    Tabs,
    Tree(u64),
}
use SearchTarget::*;
pub(crate) struct Input {
    field: Field,
    focus: FocusHandle,
    query: String,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    pub cursor: usize,
    pub scroll: ScrollHandle,
}
#[derive(Default)]
pub(crate) struct Searches {
    fields: HashMap<SearchTarget, Input>,
    pub active: Option<SearchTarget>,
}
impl Searches {
    pub fn get(&self, k: SearchTarget) -> &Input {
        &self.fields[&k]
    }
    pub fn query(&self, k: SearchTarget) -> &str {
        self.fields.get(&k).map_or("", |i| i.query.trim())
    }
    pub fn reset(&mut self, k: SearchTarget) {
        if let Some(i) = self.fields.get_mut(&k)
            && (!i.field.value.is_empty()
                || !i.query.is_empty()
                || i.cursor > 0
                || i.scroll.offset() != Default::default())
        {
            i.field.set("");
            i.query.clear();
            i.cursor = 0;
            i.scroll.set_offset(Default::default());
        }
    }
}
pub(crate) fn matches(text: &str, q: &str) -> bool {
    q.is_empty() || !ranges(text, q).is_empty()
}
fn ranges(text: &str, q: &str) -> Vec<asakoview_text::TextMatch> {
    if q.is_empty() {
        return vec![];
    }
    // 两种分隔符都是单字节，替换只用于搜索，不改变原串字节位置。
    if q.contains('/') || q.contains('\\') {
        asakoview_text::TextBuffer::search_text(&text.replace('\\', "/"), &q.replace('\\', "/"))
    } else {
        asakoview_text::TextBuffer::search_text(text, q)
    }
}
pub(crate) fn highlighted(text: String, q: &str, t: Theme) -> StyledText {
    let hits = ranges(&text, q);
    StyledText::new(text).with_highlights(hits.into_iter().map(move |hit| {
        (
            hit.range,
            HighlightStyle {
                background_color: Some(mix(t.surface, t.accent, 0.25).into()),
                ..Default::default()
            },
        )
    }))
}
/// 先编号再筛选。即使菜单打开期间另一个窗口重排了历史，动作仍指向原快照。
pub(crate) fn recent(paths: &[PathBuf], q: &str, file_menu: bool) -> Vec<usize> {
    paths
        .iter()
        .enumerate()
        .filter(|(_, p)| q.is_empty() || matches(&p.to_string_lossy(), q))
        .map(|(i, _)| i)
        .take(if file_menu && q.is_empty() {
            5
        } else {
            usize::MAX
        })
        .collect()
}
pub(crate) fn recent_label(path: &Path, q: &str) -> String {
    let title = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    if matches(&title, q) {
        title
    } else {
        path.display().to_string()
    }
}
pub(crate) fn empty(t: Theme) -> Div {
    div()
        .flex_none()
        .px_2()
        .py_1()
        .text_color(t.muted)
        .text_size(ui_size(12.))
        .child(tr("没有匹配项"))
}
fn commit(field: &Field, query: &mut String) -> bool {
    if field.is_composing() || *query == field.value {
        return false;
    }
    query.clone_from(&field.value);
    true
}
impl WorkspaceWindow {
    pub(crate) fn input_focus(&self, k: Option<SearchTarget>) -> &FocusHandle {
        k.map_or(&self.focus, |k| &self.searches.get(k).focus)
    }
    pub(crate) fn input_field_mut(&mut self, k: Option<SearchTarget>) -> &mut Field {
        if let Some(k) = k {
            &mut self.searches.fields.get_mut(&k).unwrap().field
        } else {
            &mut self.field
        }
    }
    pub(crate) fn current_field(&self) -> &Field {
        self.searches
            .active
            .map_or(&self.field, |k| &self.searches.get(k).field)
    }
    pub(crate) fn current_field_mut(&mut self) -> &mut Field {
        self.input_field_mut(self.searches.active)
    }
    pub(crate) fn input_live(&self, w: &Window) -> bool {
        self.searches.active.map_or_else(
            || self.typing(),
            |k| self.searches.get(k).focus.is_focused(w),
        )
    }
    pub(crate) fn sync_searches(&mut self, w: &mut Window, cx: &mut Cx) {
        let trees = self.sync_tree_searches(cx);
        if let Some(k) = self.searches.active {
            let visible = match k {
                Recent => matches!(self.modal, Modal::Bars(_)) && self.popup.has_recent(),
                File => self.modal == Modal::FileMenu,
                Home => {
                    self.modal == Modal::None
                        && self.nav.home
                        && prefs(cx).show_recent_on_home
                        && !app(cx).config.recent_files.is_empty()
                }
                Tabs => self.modal == Modal::None && self.tab_span(cx) > 0.,
                Tree(serial) => {
                    self.modal == Modal::None && trees.iter().any(|(s, _)| *s == serial)
                }
            };
            if !visible || !self.input_live(w) || self.closing.is_some() {
                self.blur_search(w, cx);
            }
        }
        if self.modal != Modal::FileMenu {
            self.searches.reset(File);
        }
        if !matches!(self.modal, Modal::Bars(_)) || !self.popup.has_recent() {
            self.searches.reset(Recent);
        }
        self.searches
            .fields
            .retain(|k, _| !matches!(k,Tree(s) if !trees.iter().any(|(id,_)|id==s)));
        for (key, value) in [Home, File, Recent, Tabs]
            .into_iter()
            .map(|k| (k, String::new()))
            .chain(trees.into_iter().map(|(s, q)| (Tree(s), q)))
        {
            self.searches.fields.entry(key).or_insert_with(|| {
                let mut field = Field::default();
                field.set(&value);
                Input {
                    field,
                    focus: cx.focus_handle(),
                    query: value,
                    bounds: Default::default(),
                    cursor: 0,
                    scroll: Default::default(),
                }
            });
        }
    }
    pub(crate) fn outside_search(&mut self, p: Point<Pixels>, w: &mut Window, cx: &mut Cx) {
        // 浮动栏的结果在抬起鼠标时才激活；按下瞬间收成细轨会丢掉整次点击。
        if self.searches.active == Some(Tabs)
            && self
                .chrome
                .tab_visual
                .is_some_and(|r| r.bounds().contains(&p))
        {
            return;
        }
        if self
            .searches
            .active
            .is_some_and(|k| !self.searches.get(k).bounds.get().contains(&p))
        {
            self.blur_search(w, cx);
        }
    }
    pub(crate) fn blur_search(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(k) = self.searches.active.take() {
            let i = self.searches.fields.get_mut(&k).unwrap();
            if i.field.is_composing() {
                i.field.set(&i.query);
            }
            if i.focus.is_focused(w) {
                w.focus(&self.focus, cx);
            }
            if k == Tabs && !prefs(cx).tabs.pinned {
                self.tab_ui.floating = false;
            }
            cx.notify();
        }
    }
    pub(crate) fn focus_search(&mut self, k: SearchTarget, w: &mut Window, cx: &mut Cx) {
        if !self.searches.fields.contains_key(&k) {
            return;
        }
        if self.searches.active != Some(k) {
            self.blur_search(w, cx);
        }
        if self.modal == Modal::Search {
            self.modal = Modal::None;
        }
        if let Tree(serial) = k
            && let Some(id) = self.search_tree_id(serial, cx)
            && self.nav.active != Some(id)
        {
            self.focus_pane(id, w, cx);
        }
        self.finish_block(cx);
        #[cfg(windows)]
        {
            self.blur_documents(cx);
            self.blur_extensions();
        }
        if k == Tabs && self.tab_span(cx) == 44. {
            self.tab_ui.floating = true;
            self.tab_ui.hover += 1;
        }
        self.searches.active = Some(k);
        w.focus(&self.searches.get(k).focus, cx);
        cx.notify();
    }
    pub(crate) fn search_box(&self, k: SearchTarget, cx: &Cx) -> Div {
        let t = theme(cx);
        // 侧栏收起的最后几帧仍可绘制，但输入实体和扫描器已释放。
        let Some(input) = self.searches.fields.get(&k) else {
            return div();
        };
        let active = self.searches.active == Some(k);
        let hint = match k {
            Tree(_) => tr("搜索文件名或路径"),
            Tabs => tr("搜索标签、目录或分组"),
            _ => tr("搜索最近阅读"),
        };
        let bounds = input.bounds.clone();
        let id = match k {
            Home => 0,
            File => 1,
            Recent => 2,
            Tabs => 3,
            Tree(s) => s as usize + 4,
        };
        row()
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(28.))
            .gap(px(6.))
            .px(px(7.))
            .rounded(px(7.))
            .border_1()
            .border_color(if active { t.accent } else { t.line })
            .bg(t.elevated)
            .child(
                gpui::canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(icon("search", 14.).text_color(if active { t.accent } else { t.muted }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, w, cx| {
                    v.focus_search(k, w, cx);
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .id(("panel-search", id))
                    .track_focus(&input.focus)
                    .flex_1()
                    .min_w_0()
                    .child(self.single_line(hint, &input.field, active, Some(k), cx)),
            )
            .when(!input.field.value.is_empty(), |r| {
                r.child(
                    row()
                        .id(("clear-search", id))
                        .size(px(18.))
                        .justify_center()
                        .rounded_full()
                        .cursor_pointer()
                        .hover(move |r| r.bg(t.soft))
                        .child(icon("close", 12.).text_color(t.muted))
                        .tooltip(|_, cx| cx.new(|_| Tip::text(tr("清空搜索").into())).into())
                        .on_click(cx.listener(move |v, _, w, cx| {
                            cx.stop_propagation();
                            v.focus_search(k, w, cx);
                            v.clear_search(k, w, cx);
                        })),
                )
            })
    }
    pub(crate) fn clear_search(&mut self, k: SearchTarget, w: &mut Window, cx: &mut Cx) {
        if !self.searches.fields.contains_key(&k) {
            return;
        }
        self.input_field_mut(Some(k)).set("");
        self.search_changed(k, cx);
        w.notify_text_input_changed(self.input_focus(Some(k)));
        cx.notify();
    }
    pub(crate) fn search_changed(&mut self, k: SearchTarget, cx: &mut Cx) {
        let i = self.searches.fields.get_mut(&k).unwrap();
        if !commit(&i.field, &mut i.query) {
            return;
        }
        i.cursor = 0;
        i.scroll.set_offset(Default::default());
        let q = i.query.trim().to_owned();
        match k {
            Tree(serial) => self.query_tree(serial, q, cx),
            Recent => self.popup.filter_recent(&q),
            _ => {}
        }
        cx.notify();
    }
    /// 返回 true 表示不再派发给阅读器；普通字符和 IME 仍由系统提交，不能 prevent_default。
    pub(crate) fn search_key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Cx) -> bool {
        let Some(k) = self.searches.active else {
            return false;
        };
        let key = e.keystroke.key.as_str();
        let m = e.keystroke.modifiers;
        let ctrl = m.control && !m.alt;
        if self.current_field().is_composing() {
            return true;
        }
        if ctrl && matches!(key, "f" | "tab" | "w" | "q") {
            self.blur_search(w, cx);
            if matches!(k, Recent | File) {
                self.modal = Modal::None;
            }
            return false;
        }
        match key {
            "escape" if !e.is_held => {
                if !self.current_field().value.is_empty() {
                    self.clear_search(k, w, cx);
                } else {
                    self.blur_search(w, cx);
                    if k == Recent {
                        self.popup_key("left", w, cx);
                    } else if k == File {
                        self.modal = Modal::None;
                    }
                }
            }
            "escape" => {}
            "up" | "down" | "enter" | "f2" => self.search_result_key(k, key, ctrl, w, cx),
            _ if self.current_field_mut().edit(key, ctrl, w, cx) => {
                self.search_changed(k, cx);
                w.notify_text_input_changed(self.input_focus(Some(k)));
            }
            _ => return true,
        }
        w.prevent_default();
        cx.stop_propagation();
        cx.notify();
        true
    }
    fn search_result_key(
        &mut self,
        k: SearchTarget,
        key: &str,
        ctrl: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if k == Recent {
            self.popup_key(key, w, cx);
            return;
        }
        if let Tree(s) = k {
            self.tree_result_key(s, key, ctrl, w, cx);
            return;
        }
        let q = self.searches.query(k);
        let ids = if k == Tabs {
            self.match_tabs(q, cx)
                .into_iter()
                .map(|x| x.0)
                .collect::<Vec<_>>()
        } else {
            recent(&app(cx).config.recent_files, q, k == File)
        };
        if ids.is_empty() {
            return;
        }
        let input = self.searches.fields.get_mut(&k).unwrap();
        let n = ids.len();
        if key == "enter" {
            let id = ids[input.cursor.min(n - 1)];
            self.blur_search(w, cx);
            if k == Tabs {
                self.activate(id, w, cx);
            } else {
                self.modal = Modal::None;
                self.open_files(vec![app(cx).config.recent_files[id].clone()], ctrl, w, cx);
            }
        } else if key != "f2" {
            input.cursor = (input.cursor + if key == "up" { n - 1 } else { 1 }) % n;
            input.scroll.scroll_to_item(input.cursor);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_ime_isolated_and_unicode_ranges() {
        let mut field = Field::default();
        let mut query = String::new();
        field.insert(None, "📚xuan");
        field.marked = Some(field.index(2..6));
        assert!(!commit(&field, &mut query));
        field.insert(None, "宣");
        assert!(commit(&field, &mut query));
        assert_eq!(query, "📚宣");
        assert!(!commit(&field, &mut query));
        assert!(matches("İς文件", "σ文"));
        let text = "İς文件";
        let h = asakoview_text::TextBuffer::search_text(text, "σ文");
        assert_eq!(&text[h[0].range.clone()], "ς文");
    }
    #[test]
    fn welcome_recent_snapshot_indices_survive_filter() {
        let p = (0..100)
            .map(|i| PathBuf::from(format!("目录/{i}/同名.txt")))
            .collect::<Vec<_>>();
        assert_eq!(recent(&p, "", true), [0, 1, 2, 3, 4]);
        assert_eq!(recent(&p, "目录\\79", true), [79]);
        assert_eq!(recent(&p, "目录/79", false), [79]);
        assert!(recent(&p, "空结果", false).is_empty());
    }
}

/// 真实窗口覆盖热区、IME、焦点切换和虚拟列表共存，独占一次 GPUI 消息循环。
#[cfg(all(test, windows))]
#[test]
#[ignore = "需独立的 Windows GPUI 消息循环"]
fn panel_search_zoom_native() -> anyhow::Result<()> {
    use anyhow::{Context as _, Result, ensure};
    use gpui::EntityInputHandler;
    use test_input::{click, draw, shortcut};
    crate::window::native_tests::run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let mut paths = vec![];
        for name in [
            "中国游记.md",
            "章节.txt",
            "索引.csv",
            "计划.md",
            "英语笔记.txt",
            "旅行指南.md",
        ] {
            let p = tmp.path().join(name);
            std::fs::write(&p, "# 阅读计划\n\n清晨出发，傍晚抵达。")?;
            paths.push(p);
        }
        let sub = tmp.path().join("未展开");
        std::fs::create_dir(&sub)?;
        std::fs::write(sub.join("中国旅行.txt"), "")?;
        let handle = reader.update(cx, |v, w, cx| {
            w.resize(size(px(1100.), px(760.)));
            state(cx).config.recent_files = paths.clone();
            state(cx).config.show_recent_on_home = true;
            v.field.set("文内查找");
            w.window_handle()
        })?;
        let focus = |w: &mut Window, cx: &mut App, k: SearchTarget| -> Result<()> {
            draw(w, cx);
            let panel = w.root::<WorkspaceWindow>().flatten().unwrap();
            let p = panel
                .read(cx)
                .searches
                .get(k)
                .field
                .field_point(0)
                .context("未绘制搜索框")?;
            click(w, cx, p);
            draw(w, cx);
            ensure!(
                panel.read(cx).searches.active == Some(k),
                "未聚焦 {k:?} {p:?}"
            );
            Ok(())
        };
        handle.update(cx, |_, w, cx| -> Result<()> {
            draw(w, cx);

            focus(w, cx, Home)?;
            let panel = w.root::<WorkspaceWindow>().flatten().unwrap();
            panel.update(cx, |v, cx| {
                v.replace_and_mark_text_in_range(None, "zhong", Some(5..5), w, cx)
            });
            draw(w, cx);
            ensure!(panel.read(cx).searches.query(Home).is_empty());
            panel.update(cx, |v, cx| v.replace_text_in_range(None, "中", w, cx));
            draw(w, cx);
            ensure!(
                panel.read(cx).searches.query(Home) == "中"
                    && panel.read(cx).field.value == "文内查找"
            );
            shortcut(w, cx, "escape");
            draw(w, cx);
            ensure!(
                panel.read(cx).searches.active == Some(Home)
                    && panel.read(cx).searches.query(Home).is_empty()
            );
            shortcut(w, cx, "escape");
            draw(w, cx);
            ensure!(panel.read(cx).searches.active.is_none());
            panel.update(cx, |v, cx| {
                state(cx).config.show_recent_on_home = false;
                v.modal = Modal::FileMenu;
            });
            for k in [File, Recent] {
                if k == Recent {
                    panel.update(cx, |v, cx| v.test_recent_tools(cx));
                }
                focus(w, cx, k)?;
                panel.update(cx, |v, cx| v.replace_text_in_range(None, "指南", w, cx));
                draw(w, cx);
                ensure!(panel.read(cx).searches.query(k) == "指南");
                shortcut(w, cx, "escape");
                draw(w, cx);
                shortcut(w, cx, "escape");
                draw(w, cx);
                ensure!(
                    panel.read(cx).modal == Modal::None && app(cx).config.recent_files == paths
                );
            }
            Ok(())
        })??;
        let (id, group, order) = reader.update(cx, |v, w, cx| -> Result<_> {
            state(cx).config.tabs.axis = config::TabAxis::Vertical;
            state(cx).config.tabs.pinned = true;
            let mut ids = vec![];
            for p in &paths[0..2] {
                let f = TextFile::load(Some(p.clone()))?;
                v.add_text(
                    Rc::new(std::cell::RefCell::new(f)),
                    true,
                    false,
                    None,
                    w,
                    cx,
                );
                ids.push(v.nav.reading().unwrap());
            }
            v.drawer = tree::DRAWER;
            v.side = true;
            let group = v.nav.new_group(ids[0]);
            v.nav.assign(ids[1], Some(group));
            v.nav.groups.change(group, true, |g| {
                g.title = "出行".into();
                g.collapsed = true;
            });
            ensure!(v.match_tabs("出行", cx).len() == 2);
            ensure!(v.match_tabs("国游", cx)[0].0 == ids[0]);
            Ok((ids[1], group, v.nav.tabs.clone()))
        })??;
        handle.update(cx, |_, w, cx| -> Result<()> {
            focus(w, cx, Tabs)?;
            let panel = w.root::<WorkspaceWindow>().flatten().unwrap();
            panel.update(cx, |v, cx| v.replace_text_in_range(None, "出行", w, cx));
            draw(w, cx);
            ensure!(
                panel.read(cx).nav.tabs == order
                    && panel.read(cx).nav.groups.group(group).unwrap().collapsed
            );
            let k = Tree(tab(cx, id).tree.as_ref().context("未建立文件树")?.serial);
            focus(w, cx, k)?;
            panel.update(cx, |v, cx| v.replace_text_in_range(None, "国", w, cx));
            draw(w, cx);
            ensure!(
                panel.read(cx).searches.query(Tabs) == "出行"
                    && panel.read(cx).searches.query(k) == "国"
            );
            Ok(())
        })??;
        // 等待真实磁盘结果，不假设 CI 慢盘和本机有相同的扫描耗时。
        for _ in 0..100 {
            if reader.update(cx, |v, _, cx| {
                v.test_tree_hit(id, &sub.join("中国旅行.txt"), cx)
            })? {
                break;
            }
            cx.background_executor()
                .timer(Duration::from_millis(30))
                .await;
        }
        handle.update(cx, |_, w, cx| -> Result<()> {
            draw(w, cx);

            let panel = w.root::<WorkspaceWindow>().flatten().unwrap();
            ensure!(
                panel
                    .read(cx)
                    .test_tree_hit(id, &sub.join("中国旅行.txt"), cx),
                "应找到未展开目录里的文件"
            );
            shortcut(w, cx, "escape");
            draw(w, cx);
            shortcut(w, cx, "escape");
            draw(w, cx);
            for (key, cmd) in [
                ("ctrl-1", Cmd::Fit(true)),
                ("ctrl-0", Cmd::Zoom(1.)),
                ("ctrl-2", Cmd::Fit(false)),
            ] {
                shortcut(w, cx, key);
                draw(w, cx);
                ensure!(tab(cx, id).zoom_active(cmd), "文本快捷键 {key}");
                panel.update(cx, |v, cx| v.test_zoom_tools(cmd, cx));
            }
            state(cx).config.tabs.pinned = false;
            state(cx).config.tabs.hover_expand = false;
            draw(w, cx);
            let rail = panel.read(cx).chrome.tab_visual.context("未显示细轨")?;
            ensure!(rail.w == 44.);
            click(w, cx, point(px(rail.x + 22.), px(rail.y + 54.)));
            draw(w, cx);
            ensure!(
                panel.read(cx).searches.active == Some(Tabs)
                    && panel.read(cx).chrome.tab_visual.unwrap().w > 44.,
                "关闭悬停后仍应能临时展开搜索"
            );
            shortcut(w, cx, "escape");
            draw(w, cx);
            w.dispatch_keystroke(gpui::Keystroke::parse("a").unwrap(), cx);
            draw(w, cx);
            ensure!(
                panel.read(cx).searches.query(Tabs) == "a",
                "字符键应由输入框接收"
            );
            shortcut(w, cx, "ctrl-f");
            draw(w, cx);
            let panel = w.root::<WorkspaceWindow>().flatten().unwrap();
            ensure!(panel.read(cx).searches.active.is_none() && panel.read(cx).find_open(cx));
            ensure!(panel.read(cx).chrome.tab_visual.unwrap().w == 44.);
            shortcut(w, cx, "escape");
            draw(w, cx);
            state(cx).config.tabs.pinned = true;
            focus(w, cx, Tabs)?;
            shortcut(w, cx, "ctrl-tab");
            draw(w, cx);
            ensure!(
                panel.read(cx).searches.active.is_none() && panel.read(cx).nav.active != Some(id),
                "搜索时 Ctrl+Tab 应切签"
            );
            Ok(())
        })??;
        Ok(())
    })
}
