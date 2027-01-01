//! 自定义菜单只编辑节点差量。历史记录也只保存当前作用域的补丁，撤销独立项
//! 不会把后来修改的母版值“烘焙”进工作区，更不会回滚文档会话。
use super::*;
use config::workbench::{LayoutNode, LayoutPatch, NodeDelta, SURFACES, Surface};
use context::catalog::{describe, nodes};

pub(crate) struct Editor {
    pub surface: Surface,
    pub naming: Option<String>,
    owner: Option<String>,
    undo: Vec<LayoutPatch>,
    redo: Vec<LayoutPatch>,
    moving: Option<String>,
    chooser: bool,
    scopes: bool,
    details: bool,
}
impl Default for Editor {
    fn default() -> Self {
        Self {
            surface: Surface::PictureToolbar,
            naming: None,
            owner: None,
            undo: vec![],
            redo: vec![],
            moving: None,
            chooser: false,
            scopes: false,
            details: false,
        }
    }
}
#[derive(Clone)]
enum Edit {
    Delta(String, NodeDelta),
    Move(String, String, usize),
    Delete(String),
    Reset(String),
    Surface,
    All,
    Undo,
    Redo,
}
fn patch<'a>(c: &'a AppConfig, name: Option<&str>) -> &'a LayoutPatch {
    let p = c.prefs(name);
    if name.is_some() {
        &p.state.overrides.workbench
    } else {
        &p.workbench
    }
}
fn title(n: &LayoutNode) -> String {
    n.title.clone().unwrap_or_else(|| describe(&n.id).0.into())
}
fn descendants<'a>(items: &'a [LayoutNode], id: &str, mut parent: &'a str) -> bool {
    while !parent.is_empty() {
        if parent == id {
            return true;
        }
        let Some(p) = items.iter().find(|n| n.id == parent) else {
            break;
        };
        parent = &p.parent;
    }
    false
}
/// 插入时优先取相邻键的中值，只有整数槽耗尽才重排同层。移动不涉及显隐或标题。
fn move_to(
    c: &mut AppConfig,
    name: Option<&str>,
    surface: Surface,
    items: &[LayoutNode],
    id: &str,
    parent: &str,
    pos: usize,
) -> anyhow::Result<()> {
    let Some(item) = items.iter().find(|n| n.id == id) else {
        return Ok(());
    };
    if surface.is_window_bar() && (item.group || !matches!(parent, "left" | "right")) {
        return Ok(());
    }
    if descendants(items, id, parent)
        || (!parent.is_empty() && !items.iter().any(|n| n.group && n.id == parent))
    {
        return Ok(());
    }
    let mut siblings = items
        .iter()
        .filter(|n| n.parent == parent && n.id != id)
        .collect::<Vec<_>>();
    let pos = pos.min(siblings.len());
    let order = match (
        pos.checked_sub(1).map(|i| siblings[i].order),
        siblings.get(pos).map(|n| n.order),
    ) {
        (Some(a), Some(b)) => Some(a.midpoint(b)).filter(|&v| a < v && v < b),
        (Some(a), None) => a.checked_add(1024),
        (None, Some(b)) => b.checked_sub(1024),
        _ => Some(1024),
    };
    let parent = (item.parent != parent).then(|| parent.to_owned());
    if order.is_some() {
        return c.set_node_delta(
            name,
            surface,
            id,
            NodeDelta {
                order,
                parent,
                ..Default::default()
            },
        );
    }
    siblings.insert(pos, item);
    for (i, sibling) in siblings.into_iter().enumerate() {
        c.set_node_delta(
            name,
            surface,
            &sibling.id,
            NodeDelta {
                order: Some((i as i64 + 1) * 1024),
                parent: if sibling.id == id {
                    parent.clone()
                } else {
                    None
                },
                ..Default::default()
            },
        )?;
    }
    Ok(())
}
fn restore_patch(
    c: &mut AppConfig,
    name: Option<&str>,
    layout: &LayoutPatch,
) -> anyhow::Result<()> {
    c.revert_workbench(name)?;
    for (&s, p) in &layout.surfaces {
        for (id, d) in &p.nodes {
            c.set_node_delta(name, s, id, d.clone())?;
        }
    }
    Ok(())
}
impl Editor {
    fn apply(&mut self, a: &mut AppState, name: Option<&str>, op: Edit) -> anyhow::Result<()> {
        // 外部删除工作区后设置窗口会回落母版，不得把原变体的撤销栈写进母版。
        let owner = name.map(|_| a.config.prefs(name).state.id.clone());
        if owner != self.owner {
            self.undo.clear();
            self.redo.clear();
            self.owner = owner;
        }
        let s = self.surface;
        let items = nodes(a, name, s);
        let mut c = a.config.clone();
        let before = patch(&c, name).clone();
        match op {
            Edit::Undo | Edit::Redo => {
                let (from, to) = if matches!(op, Edit::Undo) {
                    (&mut self.undo, &mut self.redo)
                } else {
                    (&mut self.redo, &mut self.undo)
                };
                let Some(next) = from.last() else {
                    return Ok(());
                };
                restore_patch(&mut c, name, next)?;
                from.pop();
                to.push(before);
                a.config = c;
                return Ok(());
            }
            Edit::Delta(id, d) => c.set_node_delta(name, s, &id, d)?,
            Edit::Move(id, parent, i) => move_to(&mut c, name, s, &items, &id, &parent, i)?,
            Edit::Reset(id) => c.revert_node(name, s, &id)?,
            Edit::Surface => c.revert_surface(name, s)?,
            Edit::All => c.revert_workbench(name)?,
            Edit::Delete(id) => {
                // 只移动直接成员，嵌套组内部的顺序保持不变。
                for n in items.iter().filter(|n| n.parent == id) {
                    c.set_node_delta(
                        name,
                        s,
                        &n.id,
                        NodeDelta {
                            parent: Some(String::new()),
                            ..Default::default()
                        },
                    )?;
                }
                c.revert_node(name, s, &id)?;
                if c.resolve_surface(name, s).iter().any(|n| n.id == id) {
                    // 母版分组只能在变体中隐藏，不能从母版移除。
                    c.set_node_delta(
                        name,
                        s,
                        &id,
                        NodeDelta {
                            visible: Some(false),
                            ..Default::default()
                        },
                    )?;
                }
            }
        }
        if patch(&c, name) != &before {
            self.undo.push(before);
            self.redo.clear();
            a.config = c;
        }
        Ok(())
    }
}
fn surface_title(s: Surface) -> String {
    use Surface::*;
    let label = match s {
        WindowBar => tr("顶部窗口栏"),
        HomeToolbar | HomeMenu => tr("主页"),
        PdfToolbar | PdfMenu => "PDF",
        PictureToolbar | PictureMenu => tr("图片浏览"),
        GalleryToolbar | GalleryMenu => tr("图集"),
        TextToolbar | TextMenu => tr("文本"),
        OfficeToolbar | OfficeMenu => "Office",
        PresentationToolbar | PresentationMenu => tr("演示文稿"),
        EbookToolbar | EbookMenu => tr("电子书"),
        EditorToolbar | EditorMenu => tr("图片编辑"),
        BatchToolbar | BatchMenu => tr("批量编辑"),
        ExtensionToolbar | ExtensionMenu => tr("扩展视图"),
        TabMenu => tr("标签页"),
        TreeMenu => tr("文件树"),
        SelectionMenu => tr("选区"),
        PageMenu => tr("页面"),
        RecentMenu => tr("最近文件"),
        FavoriteMenu => tr("收藏夹"),
        WorkspaceMenu => tr("工作区"),
        ToolbarMenu => tr("工具栏"),
    };
    format!(
        "{} · {label}",
        if s.is_toolbar() {
            tr("工具栏")
        } else {
            tr("右键菜单")
        }
    )
}
fn pill(key: impl Into<String>, label: impl Into<String>, active: bool, t: Theme) -> Stateful<Div> {
    row()
        .id(gpui::SharedString::from(key.into()))
        .h(px(29.))
        .px(px(8.))
        .gap_1()
        .flex_none()
        .rounded(px(7.))
        .cursor_pointer()
        .justify_center()
        .text_size(ui_size(12.))
        .text_color(if active { t.accent } else { t.ink })
        .when(active, |d| d.bg(t.soft).font_weight(FontWeight::SEMIBOLD))
        .hover(move |s| s.bg(mix(t.surface, t.soft, 0.65)))
        .active(move |s| s.bg(t.soft))
        .child(label.into())
}
#[derive(Clone)]
struct Reorder {
    id: String,
    name: String,
    surface: Surface,
    owner: gpui::EntityId,
}
impl Render for Reorder {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _ = cx;
        row()
            .rounded_md()
            .bg(rgb(0x245caa))
            .text_color(rgb(0xffffff))
            .px_3()
            .py_1()
            .child(self.name.clone())
    }
}
impl WorkspaceWindow {
    pub(crate) fn switch_surface(&mut self, s: Surface, cx: &mut Cx) {
        self.bench.surface = s;
        self.bench.naming = None;
        self.bench.moving = None;
        self.bench.chooser = false;
        self.settings_scroll[SettingsPage::Workbench as usize].set_offset(Default::default());
        self.scroll_motion = None;
        cx.notify();
    }
    fn modify(&mut self, op: Edit, cx: &mut Cx) {
        let a = state(cx);
        let scope = a.routing.scope(self.entity_id).map(str::to_owned);
        if let Err(e) = self.bench.apply(a, scope.as_deref(), op) {
            return self.notify(e.to_string(), cx);
        }
        a.save();
        self.bench.moving = None;
        cx.refresh_windows();
    }
    fn save_name(&mut self, cx: &mut Cx) {
        let title = self.field.value.trim().to_owned();
        if title.is_empty() {
            return;
        }
        let Some(mut id) = self.bench.naming.take() else {
            return;
        };
        let new = id.is_empty();
        if new {
            let a = app(cx);
            let items = nodes(a, a.routing.scope(self.entity_id), self.bench.surface);
            id = (1..)
                .map(|i| format!("custom-{i}"))
                .find(|id| !items.iter().any(|n| n.id == *id))
                .unwrap();
            if a.routing.scope(self.entity_id).is_some() {
                let w = &a.config.prefs(a.routing.scope(self.entity_id)).state.id;
                id = format!("{w}-{id}");
                while items.iter().any(|n| n.id == id) {
                    id.push('_');
                }
            }
        }
        self.modify(
            Edit::Delta(
                id,
                NodeDelta {
                    title: Some(title),
                    group: new.then_some(true),
                    order: new.then_some(60000),
                    ..Default::default()
                },
            ),
            cx,
        );
        self.field = Default::default();
    }
    pub(crate) fn bench_key(&mut self, k: &gpui::Keystroke, cx: &mut Cx) -> bool {
        if self.field.is_composing() {
            return false;
        }
        match k.key.as_str() {
            "escape" if self.bench.naming.is_some() => {
                self.bench.naming = None;
                self.field = Default::default();
                cx.notify();
            }
            "enter" if self.bench.naming.is_some() => self.save_name(cx),
            "z" if k.modifiers.control && self.bench.naming.is_none() => self.modify(
                if k.modifiers.shift {
                    Edit::Redo
                } else {
                    Edit::Undo
                },
                cx,
            ),
            "y" if k.modifiers.control && self.bench.naming.is_none() => {
                self.modify(Edit::Redo, cx)
            }
            _ => return false,
        }
        true
    }
    pub(super) fn workbench_page(&self, live: bool, cx: &Cx) -> Div {
        use Edit::*;
        let a = app(cx);
        let t = theme(cx);
        let scope = a.routing.scope(self.entity_id);
        let s = self.bench.surface;
        let all = nodes(a, scope, s);
        let patch = patch(&a.config, scope);
        let button = |key: &str, label: &'static str, edit: Edit, enabled: bool| {
            pill(key, label, false, t)
                .when(enabled && live, |d| {
                    d.on_click(cx.listener(move |v, _, _, cx| v.modify(edit.clone(), cx)))
                })
                .when(!enabled, |d| d.opacity(0.4).cursor_default())
        };
        let mut page = col()
            .p(px(14.))
            .gap(px(9.))
            .flex_none()
            .text_size(ui_size(13.));
        page = page.child(
            row()
                .flex_wrap()
                .gap_1()
                .child(
                    pill("surface", surface_title(s), true, t)
                        .child(icon("down", 14.).text_color(t.accent))
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.bench.chooser ^= true;
                            cx.notify();
                        })),
                )
                .child(div().flex_1())
                .child(button(
                    "undo",
                    tr("撤销"),
                    Undo,
                    !self.bench.undo.is_empty(),
                ))
                .child(button(
                    "redo",
                    tr("重做"),
                    Redo,
                    !self.bench.redo.is_empty(),
                ))
                .child(button(
                    "reset-bar",
                    tr("还原此栏"),
                    Surface,
                    patch.surfaces.contains_key(&s),
                ))
                .child(button(
                    "reset-page",
                    tr("还原自定义菜单"),
                    All,
                    !patch.is_empty(),
                )),
        );
        if self.bench.chooser {
            for toolbar in [true, false] {
                let mut list = row().flex_wrap().gap_1();
                for &surface in SURFACES.iter().filter(|&&x| x.is_toolbar() == toolbar) {
                    let label = surface_title(surface);
                    let label = label.split_once(" · ").unwrap().1;
                    list = list.child(
                        pill(format!("choose-{surface:?}"), label, surface == s, t).on_click(
                            cx.listener(move |v, _, _, cx| v.switch_surface(surface, cx)),
                        ),
                    );
                }
                page = page.child(
                    section(t)
                        .gap_1()
                        .child(caption(
                            t,
                            if toolbar {
                                tr("工具栏")
                            } else {
                                tr("右键菜单")
                            },
                        ))
                        .child(list),
                );
            }
        }
        let add = row()
            .gap_2()
            .child(
                pill("create", tr("新建子菜单"), true, t)
                    .child(icon("plus", 14.).text_color(t.accent))
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.bench.naming = Some(String::new());
                        v.field = Default::default();
                        w.focus(&v.focus, cx);
                        cx.notify();
                    })),
            )
            .child(caption(t, tr("拖动排序，或点分组名称更改位置")));
        page = if s.is_window_bar() {
            page.child(caption(t, tr("拖动排序，或点分组名称更改位置")))
        } else {
            page.child(add)
        };
        if self.bench.naming.as_deref() == Some("") {
            page = page.child(self.name_box(cx));
        }
        let mut list = section(t).gap(px(2.));
        let mut stack = all
            .iter()
            .filter(|n| n.parent.is_empty())
            .rev()
            .map(|n| (0, n))
            .collect::<Vec<_>>();
        while let Some((depth, n)) = stack.pop() {
            let name = title(n);
            let id = &n.id;
            if s.is_window_bar() && n.group {
                // 分区标题也接受放置，尤其是最后一个图标移走之后。
                let owner = self.entity_id;
                let side = id.clone();
                list = list.child(
                    row()
                        .id(gpui::SharedString::from(format!("zone-{id}")))
                        .h(px(32.))
                        .flex_none()
                        .px_2()
                        .bg(t.chrome)
                        .rounded_md()
                        .child(caption(t, describe(id).0))
                        .drag_over::<Reorder>(move |d, _, _, _| d.bg(t.soft))
                        .on_drop(cx.listener(move |v, drag: &Reorder, _, cx| {
                            if drag.owner == owner && drag.surface == s {
                                v.modify(Move(drag.id.clone(), side.clone(), usize::MAX), cx);
                            }
                        })),
                );
                stack.extend(all.iter().rev().filter(|a| a.parent == *id).map(|n| (1, n)));
                continue;
            }
            let custom = patch
                .surfaces
                .get(&s)
                .is_some_and(|p| p.nodes.contains_key(id));
            let parent = all
                .iter()
                .find(|a| a.id == n.parent)
                .map(title)
                .unwrap_or_else(|| tr("根层").into());
            let peers = all
                .iter()
                .filter(|a| a.parent == n.parent)
                .collect::<Vec<_>>();
            let pos = peers.iter().position(|a| a.id == *id).unwrap();
            let delta = |d| Delta(id.clone(), d);
            let mov = |i| Move(id.clone(), n.parent.clone(), i);
            let target = n.clone();
            let owner = self.entity_id;
            let drag = Reorder {
                id: id.clone(),
                name: name.clone(),
                surface: s,
                owner,
            };
            let mut item = row()
                .id(gpui::SharedString::from(format!("node-{id}")))
                .w_full()
                .h(px(39.))
                .flex_none()
                .rounded(px(7.))
                .gap(px(3.))
                .pl(px((depth * 16).min(86) as f32))
                .when(n.group, |d| d.bg(t.chrome))
                .hover(move |d| d.bg(t.canvas))
                .drag_over::<Reorder>(move |d, _, _, _| {
                    d.border_t_2().border_color(t.accent).bg(t.soft)
                })
                .on_drop(cx.listener(move |v, drag: &Reorder, _, cx| {
                    if drag.owner == owner && drag.surface == s && drag.id != target.id {
                        v.modify(Move(drag.id.clone(), target.parent.clone(), pos), cx);
                    }
                }))
                .child(
                    row()
                        .id("grip")
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .gap(px(7.))
                        .cursor(CursorStyle::OpenHand)
                        .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                        .child(div().text_color(t.muted).child("⠿"))
                        .child(icon(describe(id).1, 16.).text_color(if n.visible {
                            t.accent
                        } else {
                            t.muted
                        }))
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .when(!n.visible, |d| d.text_color(t.muted))
                                .child(name.clone()),
                        )
                        .tooltip(move |_, cx| cx.new(|_| Tip::text(name.clone())).into()),
                );
            let icon_btn = |key: &str, glyph, hint: &'static str, op, enabled| {
                button(key, "", op, enabled)
                    .w(px(27.))
                    .px_0()
                    .child(icon(glyph, 15.).text_color(if key == "reset" && enabled {
                        rgb(0x368ce6)
                    } else {
                        t.ink
                    }))
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(hint.into())).into())
            };
            if n.group {
                let rename = id.clone();
                let old = title(n);
                item = item
                    .child(icon_btn(
                        "fold",
                        if n.collapsed { "next" } else { "down" },
                        tr("折叠或展开"),
                        delta(NodeDelta {
                            collapsed: Some(!n.collapsed),
                            ..Default::default()
                        }),
                        true,
                    ))
                    .child(pill("rename", tr("改名"), false, t).on_click(cx.listener(
                        move |v, _, w, cx| {
                            v.bench.naming = Some(rename.clone());
                            v.field.set(&old);
                            w.focus(&v.focus, cx);
                            cx.notify();
                        },
                    )))
                    .when(id != "more", |d| {
                        d.child(icon_btn(
                            "delete",
                            "delete",
                            tr("删除分组，成员移回根层"),
                            Delete(id.clone()),
                            true,
                        ))
                    });
            }
            let location = id.clone();
            item = item
                .child(
                    pill("relocate", "", !n.parent.is_empty(), t)
                        .max_w(px(110.))
                        .child(div().min_w_0().truncate().child(parent))
                        .child(icon("down", 12.))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.bench.moving = (v.bench.moving.as_ref() != Some(&location))
                                .then(|| location.clone());
                            cx.notify();
                        })),
                )
                .child(icon_btn("first", "top", tr("移到最前"), mov(0), pos > 0))
                .child(icon_btn(
                    "up",
                    "up",
                    tr("上移"),
                    mov(pos.saturating_sub(1)),
                    pos > 0,
                ))
                .child(icon_btn(
                    "down",
                    "down",
                    tr("下移"),
                    mov(pos + 1),
                    pos + 1 < peers.len(),
                ))
                .child(
                    button(
                        "visible",
                        "",
                        delta(NodeDelta {
                            visible: Some(!n.visible),
                            ..Default::default()
                        }),
                        true,
                    )
                    // 眼睛和文字都表示当前状态，隐藏项即使无彩色也能辨认。
                    .border_1()
                    .when(n.visible, |d| {
                        d.bg(t.soft)
                            .border_color(mix(t.soft, t.accent, 0.3))
                            .text_color(t.ink)
                    })
                    .when(!n.visible, |d| d.border_color(t.line).text_color(t.muted))
                    .child(if n.visible {
                        icon("eye", 15.).text_color(t.accent)
                    } else {
                        icon("eye-off", 15.).text_color(t.muted)
                    })
                    .child(if n.visible {
                        tr("已显示")
                    } else {
                        tr("已隐藏")
                    })
                    .map(smoke_ui!(
                        app(cx).isolated() && depth == 0 && pos == 0,
                        |b| { b.relative().child(self.probe_exact(smoke::BENCH_VISIBLE)) }
                    )),
                )
                .child(icon_btn(
                    "reset",
                    if custom { "restore" } else { "check" },
                    if custom {
                        tr("还原此项")
                    } else {
                        tr("跟随默认")
                    },
                    Reset(id.clone()),
                    custom,
                ));
            list = list.child(item);
            if self.bench.naming.as_ref() == Some(id) {
                list = list.child(self.name_box(cx));
            }
            if self.bench.moving.as_ref() == Some(id) {
                let mut choices = row()
                    .flex_wrap()
                    .gap_1()
                    .pl_4()
                    .when(!s.is_window_bar(), |d| {
                        d.child(button(
                            "root",
                            tr("移回根层"),
                            Move(id.clone(), String::new(), usize::MAX),
                            !n.parent.is_empty(),
                        ))
                    });
                for g in all
                    .iter()
                    .filter(|g| g.group && !descendants(&all, id, &g.id))
                {
                    let op = Move(id.clone(), g.id.clone(), usize::MAX);
                    choices = choices.child(
                        pill(
                            format!("destination-{}", g.id),
                            title(g),
                            n.parent == g.id,
                            t,
                        )
                        .on_click(cx.listener(move |v, _, _, cx| v.modify(op.clone(), cx))),
                    );
                }
                list = list.child(choices);
            }
            if n.group && !n.collapsed {
                stack.extend(
                    all.iter()
                        .rev()
                        .filter(|a| a.parent == *id)
                        .map(|n| (depth + 1, n)),
                );
            }
        }
        page.child(list)
    }
    fn name_box(&self, cx: &Cx) -> Div {
        let t = theme(cx);
        row()
            .flex_none()
            .h(px(38.))
            .gap_2()
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .p_1()
                    .bg(t.canvas)
                    .border_1()
                    .border_color(t.accent)
                    .rounded_md()
                    .child(self.editor(tr("子菜单名称"), cx)),
            )
            .child(
                pill("save", tr("保存"), true, t)
                    .on_click(cx.listener(|v, _, _, cx| v.save_name(cx))),
            )
            .child(
                pill("cancel", tr("取消"), false, t).on_click(cx.listener(|v, _, _, cx| {
                    v.bench.naming = None;
                    cx.notify();
                })),
            )
    }

    /// 设置窗重新绑定自己的 scope，不改变任何阅读窗口的路由或会话。
    pub(super) fn scope_picker(&self, live: bool, cx: &Cx) -> Div {
        let a = app(cx);
        let scope = a.routing.scope(self.entity_id);
        let t = theme(cx);
        let mut head = row().px_4().gap_2().h(px(43.)).flex_none().child(
            pill("scope", "", true, t)
                .max_w(px(230.))
                .child(icon(
                    if scope.is_some() { "workspace" } else { "home" },
                    15.,
                ))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(scope.unwrap_or_else(|| tr("默认窗口")).to_owned()),
                )
                .when(self.settings_only && live, |d| {
                    d.child(icon("down", 13.))
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.bench.scopes ^= true;
                            cx.notify();
                        }))
                }),
        );
        if scope.is_some() {
            let count = patch(&a.config, scope).len() + prefs(cx).state.overrides.fields.len();
            if self.settings_page != SettingsPage::Workbench {
                let label = if count == 0 {
                    tr("跟随默认").to_owned()
                } else {
                    format!("{} · {count}", tr("独立覆盖"))
                };
                head = head.child(
                    pill("variants", label, count > 0, t)
                        .child(icon("down", 12.))
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.bench.details ^= true;
                            cx.notify();
                        })),
                );
            } else {
                head = head.child(caption(t, tr("蓝色还原键表示独立覆盖")));
            }
        }
        let mut wrap = col().flex_none().border_b_1().border_color(t.line).child(
            head.child(div().flex_1()).child(action(
                live,
                if scope.is_some() {
                    tr("全部跟随默认")
                } else {
                    tr("还原默认值")
                },
                Cmd::ResetPrefs(false),
                false,
                cx,
            )),
        );
        if self.bench.scopes && self.settings_only && live {
            let mut options = row().px_4().pb_2().gap_1().flex_wrap();
            for (i, name) in std::iter::once(None)
                .chain(a.config.workspaces.iter().map(|g| Some(g.name.clone())))
                .enumerate()
            {
                options = options.child(
                    pill(
                        format!("scope-{i}"),
                        name.clone().unwrap_or_else(|| tr("默认窗口").into()),
                        scope == name.as_deref(),
                        t,
                    )
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.commit_margin(cx);
                        let a = state(cx);
                        let id = w.window_handle().window_id();
                        if let Some(name) = name.as_ref() {
                            if !a.config.workspaces.iter().any(|g| g.name == *name) {
                                return;
                            }
                            a.routing.panels.insert(id, (name.clone(), v.entity_id));
                        } else {
                            a.routing.panels.remove(&id);
                        }
                        w.set_window_title(&format!(
                            "{} · {} — AsakoView",
                            tr("设置"),
                            name.as_deref().unwrap_or_else(|| tr("默认窗口"))
                        ));
                        v.bench = Editor {
                            surface: v.bench.surface,
                            ..Default::default()
                        };
                        v.picture_binding = None;
                        v.scroll_motion = None;
                        cx.notify();
                    })),
                );
            }
            wrap = wrap.child(options);
        }
        wrap
    }
    pub(super) fn variant_fields(&self, cx: &Cx) -> Div {
        let t = theme(cx);
        let c = prefs(cx);
        let mut panel = col().flex_none().px_4().gap_1();
        if !self.bench.details {
            return panel;
        }
        // 以真实叶子为行而非按控件猜测；组合控件（配色、快捷键）也能逐槽还原。
        let mut fields = Vec::new();
        match self.settings_page {
            SettingsPage::Appearance => fields.extend([
                "paper_preset",
                "theme_id",
                "follow_system_theme",
                "dark_mode",
                "theme_before_mod",
                "ui_font_scale",
                "fonts.ui_font",
                "fonts.reading_font",
                "fonts.heading_font",
                "fonts.mono_font",
                "reduce_motion",
                "window_shadow",
            ]),
            SettingsPage::System => fields.extend([
                "tabs.axis",
                "tabs.pinned",
                "tabs.width",
                "tabs.hover_expand",
                // 与标签栏宽度并列，但单独继承，不受「恢复标签栏默认值」影响。
                "tree_width",
                "open_in_new_window",
                "edit_image_in_new_window",
                "double_click_close",
                "show_recent_on_home",
                "keep_open_files",
                "restore_last_session",
                "restore_reading_position",
            ]),
            SettingsPage::Mods => fields.extend(["extension_bar", "extension_bar_side"]),
            SettingsPage::Components => fields.push("ebook_engine"),
            _ => fields.extend([
                "escape_action",
                "ebook_engine",
                "source_word_wrap",
                "reading_line_numbers",
                "content_font_size",
                "reading_margin_pct",
                "pictures.default_zoom_mode",
                "pictures.zoom_mode_scope",
                "pictures.remember_file_zoom",
                "pictures.fit_margin",
                "pictures.double_click_return",
                "pictures.show_boundary_hint",
                "pictures.ground",
                "pictures.confined",
                "pictures.classic_bar",
                "pictures.window_grip",
                "pictures.keep_rotation_zoom",
                "pictures.keep_file_zoom",
                "pictures.color_target",
                "pictures.pinned_bar",
                "pictures.sort",
                "pictures.descending",
                "pictures.layout",
                "pictures.cover_page",
                "pictures.order",
                "pictures.sampling",
                "pictures.hover_thumbnail",
                "pictures.map_online_enabled",
                "pictures.minimap",
                "pictures.keys.0",
                "pictures.keys.1",
                "pictures.keys.2",
                "pictures.keys.3",
                "pictures.wheel",
                "pictures.zoom_wheel",
                "toolbar",
                "hud",
                "bars_collapsed",
                "swap_wheel_zoom",
                "free_zoom_anchor",
                "minimap_rail",
                "show_scrollbar_outline_ticks",
                "show_selection_bar",
                "fullscreen_bottom_bar_hover",
                "show_hud_on_page_change",
                "show_toolbar_collapse_button",
                "show_hud_collapse_button",
                "markdown_format_folded",
                "toolbar_folded",
                "pdf_hud_folded",
                "ebook_hud_folded",
                "sidebar_open",
                "sidebar_panel",
                "presentation_notes_open",
                "pictures.classic_bar_folded",
                "pictures.filmstrip_open",
                "pictures.layers_open",
                "pictures.editor_sidebar_folded",
                "pictures.batch_sidebar_folded",
                "show_toolbar_page_counter",
                "pdf_hud_pinned",
                "ebook_hud_pinned",
                "page_layout",
                "double_cover_page",
                "spread_order",
                "scroll_mode",
                "page_gap",
                "paper_preset",
            ]),
        }
        let mut names = fields.into_iter().map(str::to_owned).collect::<Vec<_>>();
        if self.settings_page == SettingsPage::Appearance {
            names.extend(
                c.state
                    .overrides
                    .fields
                    .keys()
                    .filter(|k| k.starts_with("syntax_colors."))
                    .cloned(),
            );
        }
        let mut buttons = row().flex_wrap().gap_1();
        let overrides = names
            .iter()
            .filter(|k| c.state.overrides.fields.contains_key(*k))
            .cloned()
            .collect::<Vec<_>>();
        for section in ["pictures", "fonts", "syntax_colors", "tabs"] {
            if overrides.iter().any(|k| {
                if section == "pictures" {
                    config::picture_only(k)
                } else {
                    k.starts_with(section)
                }
            }) {
                let label = match section {
                    "tabs" => tr("恢复标签栏默认值"),
                    "pictures" => tr("恢复看图默认值"),
                    "fonts" => tr("还原字体"),
                    _ => tr("恢复默认配色"),
                };
                buttons = buttons.child(pill(section, label, true, t).on_click(
                    cx.listener(move |v, _, _, cx| v.restore_preferences(Some(section), cx)),
                ));
            }
        }
        if !overrides.is_empty() {
            buttons = buttons.child(pill("page-reset", tr("本页跟随默认"), true, t).on_click(
                cx.listener(move |v, _, _, cx| {
                    v.clear_fields(&overrides, cx);
                }),
            ));
        }
        panel = panel.child(buttons);
        for key in names {
            let changed = c.state.overrides.fields.contains_key(&key);
            let name = leaf_title(&key);
            let mut line = row()
                .flex_none()
                .h(px(32.))
                .gap_2()
                .child(div().size(px(7.)).rounded_full().bg(if changed {
                    rgb(0x368ce6)
                } else {
                    t.line
                }))
                .child(div().flex_1().min_w_0().truncate().child(name));
            if changed {
                line = line.child(pill(key.clone(), tr("还原为跟随默认"), true, t).on_click(
                    cx.listener(move |v, _, _, cx| v.clear_fields(std::slice::from_ref(&key), cx)),
                ));
            } else {
                line = line.child(caption(t, tr("跟随默认")));
            }
            panel = panel.child(line);
        }
        panel
    }
    pub(super) fn clear_fields(&mut self, fields: &[String], cx: &mut Cx) {
        let a = state(cx);
        let scope = a.routing.scope(self.entity_id);
        let previous = a.config.clone();
        for key in fields {
            if let Err(e) = a.config.clear_override(scope, key) {
                a.config = previous;
                return self.notify(e.to_string(), cx);
            }
        }
        a.sync_preferences(&previous);
        a.save();
        cx.refresh_windows();
    }
}
fn leaf_title(k: &str) -> String {
    match k {
        "theme_id" => tr("主题"),
        "follow_system_theme" => tr("跟随系统主题"),
        "dark_mode" => tr("手动深色"),
        "theme_before_mod" => tr("扩展主题回退点"),
        "ui_font_scale" => tr("界面字号"),
        "fonts.ui_font" => tr("界面字体"),
        "fonts.reading_font" => tr("正文字体"),
        "fonts.heading_font" => tr("标题字体"),
        "fonts.mono_font" => tr("等宽字体"),
        "reduce_motion" => tr("减少动画"),
        "window_shadow" => tr("窗口阴影"),
        "open_in_new_window" => tr("在新窗口打开"),
        "edit_image_in_new_window" => tr("独立窗口编辑图片"),
        "tabs.axis" => tr("垂直标签页"),
        "tabs.pinned" => tr("固定展开"),
        "tabs.width" => tr("标签栏宽度"),
        "tree_width" => tr("文件树宽度"),
        "tabs.hover_expand" => tr("悬停临时展开"),
        "double_click_close" => tr("双击关闭标签页"),
        "show_recent_on_home" => tr("最近文件"),
        "keep_open_files" => tr("记住打开的文件"),
        "restore_last_session" => tr("恢复上次会话"),
        "restore_reading_position" => tr("恢复阅读位置"),
        "extension_bar" => tr("扩展图标栏"),
        "extension_bar_side" => tr("扩展栏位置"),
        "source_word_wrap" => tr("自动换行"),
        "reading_line_numbers" => tr("阅览模式显示行号"),
        "content_font_size" => tr("默认阅读字号"),
        "reading_margin_pct" => tr("左右留白"),
        "ebook_engine" => tr("电子书引擎"),
        "pictures.default_zoom_mode" => tr("默认缩放模式"),
        "pictures.remember_file_zoom" => tr("记住每个文件的缩放大小"),
        "pictures.zoom_mode_scope" => tr("缩放模式切换范围"),
        "escape_action" => tr("按 Esc 时的行为"),
        "fullscreen_bottom_bar_hover" => tr("沉浸全屏鼠标靠近底部浮现下方栏"),
        "pictures.double_click_return" => tr("从实际大小双击返回"),
        "pictures.show_boundary_hint" => tr("首尾图片边界提示"),
        "show_scrollbar_outline_ticks" => tr("滚动条显示章节与大纲刻度"),
        "pictures.fit_margin" => tr("适应时留白"),
        "pictures.ground" => tr("图片背景"),
        "pictures.confined" => tr("限制移动范围"),
        "pictures.classic_bar" => tr("经典底栏"),
        "pictures.window_grip" => tr("窗口拖动"),
        "pictures.keep_rotation_zoom" => tr("旋转时保留缩放"),
        "pictures.keep_file_zoom" => tr("切图时保留缩放"),
        "pictures.color_target" => tr("颜色管理"),
        "pictures.pinned_bar" => tr("锁定底栏"),
        "pictures.sort" => tr("文件夹排序"),
        "pictures.descending" => tr("降序 ↓"),
        "pictures.layout" => tr("图片布局"),
        "pictures.cover_page" => tr("双页首页独立成页"),
        "pictures.order" => tr("双页顺序"),
        "pictures.sampling" => tr("缩放采样"),
        "pictures.map_online_enabled" => tr("启用在线地图与地名"),
        "pictures.hover_thumbnail" => tr("进度条悬停显示缩略图"),
        "pictures.minimap" => tr("定位小窗"),
        "pictures.wheel" => tr("滚轮翻页"),
        "pictures.zoom_wheel" => tr("滚轮缩放"),
        "toolbar" => tr("工具栏"),
        "hud" => tr("底部阅读栏"),
        "bars_collapsed" => tr("收起工具栏与底栏"),
        "swap_wheel_zoom" => tr("交换滚轮与缩放"),
        "free_zoom_anchor" => tr("自由缩放锚点"),
        "minimap_rail" => tr("缩略图条"),
        "show_selection_bar" => tr("划词悬浮工具条"),
        "show_hud_on_page_change" => tr("翻页唤醒底栏"),
        "show_toolbar_collapse_button" => tr("显示上方工具栏收起按钮"),
        "show_hud_collapse_button" => tr("显示下方工具栏收起按钮"),
        "markdown_format_folded" => tr("收起 Markdown 格式栏"),
        "toolbar_folded" => tr("收起顶部工具栏"),
        "pdf_hud_folded" => tr("收起 PDF 底栏"),
        "ebook_hud_folded" => tr("收起电子书底栏"),
        "sidebar_open" => tr("展开文档侧边栏"),
        "sidebar_panel" => tr("上次选择的侧边栏面板"),
        "presentation_notes_open" => tr("展开演讲者备注"),
        "pictures.classic_bar_folded" => tr("收起图片经典底栏"),
        "pictures.filmstrip_open" => tr("展开图片胶片条"),
        "pictures.layers_open" => tr("展开图片图层面板"),
        "pictures.editor_sidebar_folded" => tr("收起图片编辑侧栏"),
        "pictures.batch_sidebar_folded" => tr("收起批处理侧栏"),
        "show_toolbar_page_counter" => tr("在顶部工具栏显示页码和翻页箭头"),
        "pdf_hud_pinned" => tr("锁定 PDF 底栏"),
        "ebook_hud_pinned" => tr("锁定电子书底栏"),
        "page_layout" => tr("页面布局"),
        "double_cover_page" => tr("双页首页独立成页"),
        "spread_order" => tr("双页顺序"),
        "scroll_mode" => tr("翻页方式"),
        "page_gap" => tr("页间距"),
        "paper_preset" => tr("纸面颜色"),
        _ if k.starts_with("pictures.keys.") => {
            return format!(
                "{} {}",
                tr("快捷键"),
                1 + k.as_bytes().last().unwrap() - b'0'
            );
        }
        _ => return k.replace("syntax_colors", tr("语法")),
    }
    .into()
}

#[test]
fn variant_history_restores_only_layout_not_parent_or_session() -> anyhow::Result<()> {
    let mut a = AppState::new(true);
    let scope = Some("A");
    a.config.add_workspace("A", vec![]);
    let mut ed = Editor::default();
    let surface = ed.surface;
    let id = nodes(&a, scope, surface)
        .into_iter()
        .find(|n| !n.group && n.parent.is_empty())
        .unwrap()
        .id;
    let group = "custom-1".to_owned();
    ed.apply(
        &mut a,
        scope,
        Edit::Delta(
            group.clone(),
            NodeDelta {
                title: Some("Quick".into()),
                group: Some(true),
                ..Default::default()
            },
        ),
    )?;
    ed.apply(&mut a, scope, Edit::Move(id.clone(), group.clone(), 0))?;
    ed.apply(
        &mut a,
        scope,
        Edit::Delta(
            group.clone(),
            NodeDelta {
                title: Some("Star".into()),
                ..Default::default()
            },
        ),
    )?;
    ed.apply(&mut a, scope, Edit::Delete(group.clone()))?;
    let node = |a: &AppState| {
        nodes(a, scope, surface)
            .into_iter()
            .find(|n| n.id == id)
            .unwrap()
    };
    assert!(node(&a).parent.is_empty());
    a.config.set_leaf(None, "pictures.fit_margin", true)?;
    a.config.set_node_delta(
        None,
        surface,
        &id,
        NodeDelta {
            visible: Some(false),
            ..Default::default()
        },
    )?;
    ed.apply(&mut a, scope, Edit::Undo)?;
    assert_eq!(node(&a).parent, group);
    assert!(
        nodes(&a, scope, surface)
            .iter()
            .any(|n| n.title.as_deref() == Some("Star"))
    );
    assert!(!node(&a).visible && a.config.prefs(scope).pictures.fit_margin);
    ed.apply(&mut a, scope, Edit::Redo)?;
    assert!(node(&a).parent.is_empty());
    ed.apply(&mut a, scope, Edit::Move(id.clone(), String::new(), 0))?;
    assert_eq!(nodes(&a, scope, surface)[0].id, id);
    ed.apply(&mut a, scope, Edit::Reset(id.clone()))?;
    ed.apply(&mut a, scope, Edit::Surface)?;
    assert_eq!(patch(&a.config, scope).len(), 0);
    assert!(!node(&a).visible);
    Ok(())
}

#[test]
fn reader_preferences_follow_per_leaf_even_after_rename() -> anyhow::Result<()> {
    let mut a = AppState::new(true);
    a.config.add_workspace("A", vec![]);
    a.config.add_workspace("B", vec![]);
    assert_eq!(a.config.override_count(Some("A"), ""), 0);
    Preference::RememberZoom.apply(&mut a, Some("A"))?;
    assert!(!a.config.prefs(Some("A")).pictures.remember_file_zoom);
    assert!(a.config.prefs(Some("B")).pictures.remember_file_zoom);
    a.config.reset_picture_only(Some("A"))?;
    assert!(!a.config.prefs(Some("A")).pictures.remember_file_zoom);
    a.config
        .clear_override(Some("A"), "pictures.remember_file_zoom")?;
    assert!(a.config.prefs(Some("A")).pictures.remember_file_zoom);
    Preference::OutlineTicks.apply(&mut a, Some("A"))?;
    Preference::BoundaryHint.apply(&mut a, Some("A"))?;
    let p = a.config.prefs(Some("A"));
    assert!(p.show_scrollbar_outline_ticks && !p.pictures.show_boundary_hint);
    let other = a.config.prefs(Some("B"));
    assert!(!other.show_scrollbar_outline_ticks && other.pictures.show_boundary_hint);
    a.config
        .clear_override(Some("A"), "show_scrollbar_outline_ticks")?;
    a.config
        .clear_override(Some("A"), "pictures.show_boundary_hint")?;
    Preference::FitMargin.apply(&mut a, Some("A"))?;
    Preference::WindowShadow.apply(&mut a, None)?;
    let shadow = a.config.ordinary.window_shadow;
    assert!(a.config.prefs(Some("A")).pictures.fit_margin);
    assert!(!a.config.prefs(Some("B")).pictures.fit_margin);
    assert_eq!(a.config.prefs(Some("A")).window_shadow, shadow);
    a.config.workspaces[0].name = "Renamed".to_owned();
    let scope = Some("Renamed");
    assert_eq!(a.config.override_count(scope, "pictures"), 1);
    a.config.set_leaf(None, "pictures.fit_margin", true)?;
    a.config.set_leaf(None, "pictures.fit_margin", false)?;
    assert!(a.config.prefs(scope).pictures.fit_margin);
    a.config.clear_override(scope, "pictures.fit_margin")?;
    assert!(!a.config.prefs(scope).pictures.fit_margin);
    a.config
        .set_leaf(scope, "extension_bar_side", config::DockSide::Left)?;
    a.config.set_leaf(scope, "pictures.keep_file_zoom", true)?;
    a.config.revert_section(scope, "pictures")?;
    assert_eq!(a.config.override_count(scope, ""), 1);
    a.config.revert_workspace("Renamed")?;
    assert_eq!(a.config.override_count(scope, ""), 0);
    Ok(())
}

#[test]
fn window_zones_support_empty_targets_undo_and_restore() -> anyhow::Result<()> {
    let mut a = AppState::new(true);
    let surface = Surface::WindowBar;
    let mut ed = Editor {
        surface,
        ..Default::default()
    };
    let zone = |a: &AppState, parent: &str| {
        nodes(a, None, surface)
            .into_iter()
            .filter(|n| n.parent == parent && n.visible)
            .map(|n| n.id)
            .collect::<Vec<_>>()
    };
    let original = zone(&a, "left");
    for id in &original {
        ed.apply(&mut a, None, Edit::Move(id.clone(), "right".into(), 0))?;
    }
    assert!(zone(&a, "left").is_empty());
    assert_eq!(zone(&a, "right")[0], "vertical_tabs");
    ed.apply(
        &mut a,
        None,
        Edit::Move("settings".into(), "left".into(), 0),
    )?;
    ed.apply(&mut a, None, Edit::Move("settings".into(), "".into(), 0))?;
    assert_eq!(zone(&a, "left"), ["settings"]);
    ed.apply(
        &mut a,
        None,
        Edit::Delta(
            "settings".into(),
            NodeDelta {
                visible: Some(false),
                ..Default::default()
            },
        ),
    )?;
    assert!(zone(&a, "left").is_empty());
    ed.apply(&mut a, None, Edit::Undo)?;
    assert_eq!(zone(&a, "left"), ["settings"]);
    ed.apply(&mut a, None, Edit::Redo)?;
    assert!(zone(&a, "left").is_empty());
    ed.apply(&mut a, None, Edit::Reset("settings".into()))?;
    assert!(zone(&a, "right").contains(&"settings".into()));
    ed.apply(&mut a, None, Edit::Surface)?;
    assert_eq!(zone(&a, "left"), original);
    Ok(())
}
