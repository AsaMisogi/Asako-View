//! 复用现有的单行 IME 编辑器和遮罩。搜索枚举真实 tabs 而非可见槽，
//! 所以折叠组成员、同名文件和未保存草稿也可以准确命中。
use super::*;
use model::GroupId;
type Cx<'a> = Context<'a, WorkspaceWindow>;
impl WorkspaceWindow {
    pub(crate) fn all_tabs(&mut self, w: &mut Window, cx: &mut Cx) {
        self.finish_block(cx);
        self.tab_ui.include = false;
        self.tab_ui.results = Default::default();
        self.field.set("");
        self.choice = 0;
        self.modal = Modal::AllTabs;
        w.focus(&self.focus, cx);
        cx.notify();
    }
    pub(crate) fn edit_group(
        &mut self,
        g: GroupId,
        pos: Point<Pixels>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.finish_block(cx);
        let Some(group) = self.nav.groups.group(g) else {
            return;
        };
        self.field.set(&group.title);
        self.tab_ui.anchor = pos;
        self.modal = Modal::Group(g);
        w.focus(&self.focus, cx);
        cx.notify();
    }
    fn matches_tabs(&self, cx: &App) -> Vec<(TabId, String, String)> {
        self.match_tabs(self.field.value.trim(), cx)
    }
    pub(crate) fn match_tabs(&self, query: &str, cx: &App) -> Vec<(TabId, String, String)> {
        self.nav
            .tabs
            .iter()
            .filter_map(|&id| {
                let item = tab(cx, id);
                let title = self.tab_look(id, cx).title(item);
                let group = self
                    .nav
                    .groups
                    .of(id)
                    .and_then(|g| self.nav.groups.group(g))
                    .map(|g| g.title.clone());
                // 扩展可替换标题；真实文件名和目录主页的根仍然可搜。
                let path = item
                    .path()
                    .or_else(|| item.tree.as_ref().map(|t| t.root.clone()));
                let details = group
                    .into_iter()
                    .chain(path.map(|p| p.display().to_string()))
                    .collect::<Vec<_>>()
                    .join(" · ");
                (search_input::matches(&title, query) || search_input::matches(&details, query))
                    .then_some((id, title, details))
            })
            .collect()
    }
    pub(crate) fn tab_panel_key(&mut self, key: &str, w: &mut Window, cx: &mut Cx) {
        if self.field.is_composing() {
            return;
        }
        if let Modal::Group(g) = self.modal {
            if key == "enter" {
                self.group_action(g, 0, w, cx);
            }
        } else {
            let results = self.matches_tabs(cx);
            let n = results.len();
            if n == 0 {
                return;
            }
            match key {
                "enter" => self.activate(results[self.choice.min(n - 1)].0, w, cx),
                "up" => self.choice = (self.choice + n - 1) % n,
                "down" => self.choice = (self.choice + 1) % n,
                _ => {}
            }
            self.tab_ui.results.scroll_to_item(self.choice);
        }
    }
    fn group_action(&mut self, g: GroupId, action: usize, w: &mut Window, cx: &mut Cx) {
        if self.field.is_composing() || self.nav.groups.group(g).is_none() {
            return;
        }
        let name = self.field.value.trim();
        if !name.is_empty() && self.nav.groups.live.groups[&g].title != name {
            self.nav
                .groups
                .change(g, true, |m| m.title = name.to_owned());
        }
        self.modal = Modal::None;
        match action {
            1 => self
                .nav
                .groups
                .change(g, false, |m| m.collapsed = !m.collapsed),
            2 => {
                let before = self.nav.active;
                self.act(Cmd::NewHome, w, cx);
                if let Some(id) = self.nav.active.filter(|id| Some(*id) != before) {
                    self.nav.assign(id, Some(g));
                }
            }
            3 => self.nav.dissolve(Some(g)),
            // 只冻结一次成员列表。ClosePlan 全部通过后才会删除第一张。
            4 => self.close_plan(save::Target::Tabs(self.nav.members(g)), w, cx),
            _ => {}
        }
        self.reveal = true;
        cx.notify();
    }
    pub(crate) fn group_panel(&self, g: GroupId, w: &Window, cx: &Cx) -> Div {
        let Some(meta) = self.nav.groups.group(g) else {
            return div();
        };
        let t = theme(cx);
        let pos = self.tab_ui.anchor;
        let dims = w.viewport_size();
        let mut palette = row().flex_none().h(px(38.)).justify_between();
        for (i, color) in COLORS.into_iter().enumerate() {
            let mut swatch = meta.clone();
            swatch.color = color;
            // 色组在暗色模式会提亮，白色勾在浅橙和浅绿上几乎不可见。
            let fill = swatch.paint(t);
            palette = palette.child(
                row()
                    .id(("group-color", i))
                    .size(px(23.))
                    .justify_center()
                    .rounded_full()
                    .bg(fill)
                    .cursor_pointer()
                    .when(meta.color == color, |r| {
                        r.child(icon("check", 14.).text_color(on_color(fill)))
                    })
                    .hover(move |r| r.border_2().border_color(t.ink))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.nav.groups.change(g, true, |m| m.color = color);
                        cx.notify();
                    })),
            );
        }
        let mut p = panel(t)
            .absolute()
            .w(px(258.))
            .p_2()
            .left(pos.x.clamp(px(4.), (dims.width - px(264.)).max(px(4.))))
            .top(pos.y.clamp(px(4.), (dims.height - px(264.)).max(px(4.))))
            .child(
                row()
                    .h(px(34.))
                    .px_2()
                    .bg(t.soft)
                    .rounded_md()
                    .child(self.editor(tr("分组名称"), cx)),
            )
            .child(palette);
        for (i, label) in [
            tr("完成"),
            if meta.collapsed {
                tr("展开分组")
            } else {
                tr("折叠分组")
            },
            tr("组内新建标签页"),
            tr("取消分组"),
            tr("关闭整组"),
        ]
        .into_iter()
        .enumerate()
        {
            p = p.child(
                row()
                    .id(("group-op", i))
                    .px_2()
                    .h(px(33.))
                    .rounded_md()
                    .gap_2()
                    .cursor_pointer()
                    .hover(move |r| r.bg(t.soft))
                    .child(icon(
                        ["check", "down", "plus", "workspace", "close"][i],
                        15.,
                    ))
                    .child(label)
                    .on_click(cx.listener(move |v, _, w, cx| v.group_action(g, i, w, cx))),
            );
        }
        p
    }
    pub(crate) fn tabs_panel(&self, w: &Window, cx: &Cx) -> Div {
        let t = theme(cx);
        let dims = w.viewport_size();
        let width = (dims.width - px(16.)).min(px(464.));
        let left = if self.strip.vertical {
            px(8.)
        } else {
            (dims.width - width - px(260.)).max(px(8.))
        };
        let mut menu = panel(t)
            .absolute()
            .top(px(38.))
            .left(left)
            .w(width)
            .max_h(dims.height - px(46.))
            .p_2()
            .gap_1()
            .child(
                row()
                    .flex_none()
                    .h(px(35.))
                    .rounded_md()
                    .px_2()
                    .gap_2()
                    .bg(t.soft)
                    .child(icon("search", 16.))
                    .child(self.editor(tr("搜索标签、目录或分组"), cx)),
            );
        for (n, pair) in [
            [tr("按文件类型分组"), tr("智能分组")],
            [tr("还原分组前顺序"), tr("取消全部分组")],
        ]
        .into_iter()
        .enumerate()
        {
            let mut line = row().flex_none().gap_1();
            for (j, label) in pair.into_iter().enumerate() {
                let i = n * 2 + j;
                let enabled = match i {
                    2 => self.nav.groups.undo.is_some(),
                    3 => !self.nav.groups.live.groups.is_empty(),
                    _ => true,
                };
                line = line.child(
                    row()
                        .id(("organize", i))
                        .h(px(32.))
                        .flex_1()
                        .rounded_md()
                        .px_2()
                        .gap_2()
                        .text_size(ui_size(12.))
                        .when(i < 2, |r| r.bg(t.soft).text_color(t.accent))
                        .child(icon(["file", "workspace", "refresh", "close"][i], 14.))
                        .child(label)
                        .when(!enabled, |r| r.opacity(0.42))
                        .when(enabled, |r| {
                            r.cursor_pointer()
                                .hover(move |r| r.bg(t.line))
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.modal = Modal::None;
                                    v.tab_ui.notice = None;
                                    match i {
                                        0 | 1 => v.organize_tabs(i == 1, v.tab_ui.include, cx),
                                        2 => v.nav.undo_groups(),
                                        _ => v.nav.dissolve(None),
                                    }
                                    v.reveal = true;
                                    cx.notify();
                                }))
                        }),
                );
            }
            menu = menu.child(line);
        }
        menu = menu.child(
            row()
                .id("include-manual")
                .flex_none()
                .h(px(28.))
                .px_2()
                .gap_2()
                .cursor_pointer()
                .text_size(ui_size(12.))
                .text_color(t.muted)
                .child(
                    row()
                        .size(px(15.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(t.muted)
                        .when(self.tab_ui.include, |r| {
                            r.bg(t.accent)
                                .child(icon("check", 13.).text_color(t.on_accent()))
                        }),
                )
                .child(tr("包括手工组重新整理"))
                .on_click(cx.listener(|v, _, _, cx| {
                    v.tab_ui.include = !v.tab_ui.include;
                    cx.notify();
                })),
        );
        let mut list = col()
            .id("all-tab-results")
            .min_h_0()
            .max_h(px(410.))
            .overflow_y_scroll()
            .track_scroll(&self.tab_ui.results)
            .border_t_1()
            .border_color(t.line);
        let hits = self.matches_tabs(cx);
        if hits.is_empty() {
            list = list.child(search_input::empty(t));
        }
        for (i, (id, title, detail)) in hits.into_iter().enumerate() {
            let entry = tab(cx, id);
            let look = self.tab_look(id, cx);
            let hover = look.background(t.line);
            let color = self
                .nav
                .groups
                .of(id)
                .and_then(|g| self.nav.groups.group(g))
                .map_or(t.muted, |g| g.paint(t));
            list = list.child(
                row()
                    .id(("result", id))
                    .flex_none()
                    .h(px(44.))
                    .gap_2()
                    .px_2()
                    .rounded_md()
                    .cursor_pointer()
                    .when(look.tint.is_some(), |r| r.bg(look.background(t.elevated)))
                    .when(i == self.choice, |r| r.bg(look.background(t.soft)))
                    .hover(move |r| r.bg(hover))
                    .child(look.icon(16., color))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(title))
                            .when(!detail.is_empty(), |r| {
                                r.child(
                                    div()
                                        .truncate()
                                        .text_size(ui_size(11.))
                                        .text_color(t.muted)
                                        .child(detail),
                                )
                            }),
                    )
                    .children(look.badge(t, 90., false))
                    .when(entry.dirty(&app(cx).notes), |r| {
                        r.child(div().size(px(7.)).rounded_full().bg(t.accent))
                    })
                    .on_click(cx.listener(move |v, _, w, cx| v.activate(id, w, cx))),
            );
        }
        menu.child(list)
    }
    pub(super) fn tab_notice(&mut self, count: usize, cx: &mut Cx) {
        let stamp = Instant::now();
        self.tab_ui.notice = Some((count, stamp));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let _ = this.update(cx, |v, cx| {
                if v.tab_ui.notice == Some((count, stamp)) {
                    v.tab_ui.notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
    pub(crate) fn tab_feedback(&self, cx: &Cx) -> Option<Div> {
        if self.modal != Modal::None || self.drag.is_some() {
            return None;
        }
        let t = theme(cx);
        if let Some(id) = self.tab_ui.tip
            && let Some(rect) = self.tab_bounds(id)
        {
            let left = if self.strip.vertical {
                rect.right()
            } else {
                rect.left()
            };
            let top = if self.strip.vertical {
                rect.top()
            } else {
                rect.bottom()
            };
            return Some(
                panel(t)
                    .absolute()
                    .top(top.min(px(
                        (self.chrome.below.y + self.chrome.below.h - 96.).max(0.),
                    )))
                    .left(left.min(px((self.chrome.title.w - 384.).max(0.))))
                    .max_w(px(380.))
                    .p_2()
                    .text_size(ui_size(12.))
                    .child(vertical::tab_info(tab(cx, id), &self.tab_look(id, cx), cx)),
            );
        }
        let (n, _) = self.tab_ui.notice?;
        let text = if n == 0 {
            tr("没有找到可合并的标签").into()
        } else {
            trf!("已整理为 {n} 组", [n])
        };
        Some(
            row()
                .absolute()
                .top(px(self.chrome.below.y + 10.))
                .left(px(self.chrome.pane_host.x + 12.))
                .occlude()
                .rounded_md()
                .shadow_md()
                .bg(t.elevated)
                .px_3()
                .h(px(38.))
                .gap_2()
                .child(text)
                .when(n > 0 && self.nav.groups.undo.is_some(), |r| {
                    r.child(
                        row()
                            .id("undo-tabs")
                            .cursor_pointer()
                            .text_color(t.accent)
                            .child(tr("还原"))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.nav.undo_groups();
                                v.reveal = true;
                                v.tab_ui.notice = None;
                                cx.notify();
                            })),
                    )
                }),
        )
    }
}
