//! 收藏只记路径，不搬文件，也不在启动时探测磁盘或网络共享。
//! 分组以唯一名称定位：文件选择器返回前别的窗口可能已删除或重命名该组。
use super::*;
use asakoview_core::config::FavoriteGroup;
type Cx<'a> = Context<'a, WorkspaceWindow>;

#[derive(Default)]
pub struct Shelf {
    group: String,
    rename: bool,
    scroll: gpui::ScrollHandle,
}
fn button(label: &'static str, primary: bool, t: Theme) -> gpui::Stateful<Div> {
    row()
        .id(label)
        .h(px(29.))
        .flex_none()
        .rounded_md()
        .px_2()
        .cursor_pointer()
        .text_size(ui_size(12.))
        .text_color(if primary { t.accent } else { t.ink })
        .when(primary, |d| d.bg(t.soft))
        .hover(move |d| d.bg(t.line))
        .child(label)
}
fn add(group: &mut FavoriteGroup, paths: Vec<PathBuf>) -> usize {
    let mut seen: HashSet<_> = group.paths.iter().cloned().collect();
    let before = group.paths.len();
    for path in paths {
        let path = std::path::absolute(&path).unwrap_or(path);
        if seen.insert(path.clone()) {
            group.paths.push(path);
        }
    }
    group.paths.len() - before
}
impl Shelf {
    pub fn select_workspace(&mut self, name: String) {
        self.group = name;
    }
    fn unchanged_name(&self, name: &str) -> bool {
        self.rename && self.group == name
    }
}

impl WorkspaceWindow {
    pub fn show_shelf(&mut self, w: &mut Window, cx: &mut Cx) {
        self.toast = None;
        self.modal = Modal::Favorites;
        self.field = Default::default();
        self.shelf.rename = false;
        w.focus(&self.focus, cx);
        let groups = &app(cx).config.favorites;
        if !groups.iter().any(|g| g.name == self.shelf.group) {
            self.shelf.group = groups.first().map(|g| g.name.clone()).unwrap_or_default();
        }
    }
    fn choose_group(&mut self, name: String, cx: &mut Cx) {
        self.shelf.group = name;
        self.shelf.scroll = Default::default();
        self.shelf.rename = false;
        self.field = Default::default();
        cx.notify();
    }
    pub fn save_group(&mut self, cx: &mut Cx) {
        let name = self.field.value.trim().to_owned();
        if self.shelf.unchanged_name(&name) {
            self.shelf.rename = false;
            self.field = Default::default();
            cx.notify();
            return;
        }
        let a = state(cx);
        if name.is_empty() || name.chars().count() > 40 {
            self.notify(tr("分组名称需为 1–40 个字符"), cx);
            return;
        }
        if a.config.favorites.iter().any(|g| g.name == name) {
            self.notify(tr("已有同名分组"), cx);
            return;
        }
        if self.shelf.rename {
            let Some(g) = a
                .config
                .favorites
                .iter_mut()
                .find(|g| g.name == self.shelf.group)
            else {
                return;
            };
            g.name = name.clone();
            a.routing.rename(&self.shelf.group, &name);
        } else {
            a.config.favorites.push(FavoriteGroup {
                name: name.clone(),
                paths: vec![],
                workspace: false,
            });
        }
        a.save();
        self.choose_group(name, cx);
        cx.refresh_windows();
    }
    fn collect_paths(&mut self, name: &str, paths: Vec<PathBuf>, cx: &mut Cx) {
        if app(cx).backup_busy {
            return;
        }
        let a = state(cx);
        let Some(group) = a.config.favorites.iter_mut().find(|g| g.name == name) else {
            self.notify(tr("分组已改变，请重新选择"), cx);
            return;
        };
        let count = add(group, paths);
        if count > 0 {
            a.save();
            cx.refresh_windows();
        }
        self.notify(
            if count > 0 {
                trf!("已添加 {count} 项到「{name}」", [count, name])
            } else {
                tr("已在本组，或格式暂不支持").to_string()
            },
            cx,
        );
    }
    fn collect_dialog(&self, dir: bool, cx: &mut Cx) {
        let name = self.shelf.group.clone();
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: !dir,
            directories: dir,
            multiple: true,
            prompt: Some(tr("加入收藏").into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picker.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update(cx, |this, cx| match result {
                Ok(Some(mut paths)) => {
                    if !dir {
                        paths.retain(|p| DocumentKind::from_path(p).is_some());
                    }
                    this.collect_paths(&name, paths, cx);
                }
                Err(e) => this.notify(e.to_string(), cx),
                _ => {}
            });
        })
        .detach();
    }
    fn open_favorite(&mut self, path: PathBuf, w: &mut Window, cx: &mut Cx) {
        let task = cx.background_spawn(async move {
            let info = path.metadata();
            (path, info)
        });
        cx.spawn_in(w, async move |this, cx| {
            let (path, info) = task.await;
            let _ = this.update_in(cx, |this, w, cx| {
                if this.modal != Modal::Favorites || this.closing.is_some() || app(cx).backup_busy {
                    return;
                }
                let Ok(meta) = info else {
                    this.notify(tr("找不到或无法访问此路径，收藏已保留"), cx);
                    return;
                };
                this.modal = Modal::None;
                let a = app(cx);
                if a.routing.name(w).is_some() || routing::owner(&a.config, &path).is_some() {
                    a.routing.request(vec![path], None);
                } else if meta.is_dir() {
                    this.show_directory(path, false, w, cx);
                } else if let Some(&id) = this
                    .nav
                    .tabs
                    .iter()
                    .find(|&&i| tab(cx, i).path().as_ref() == Some(&path))
                {
                    this.activate(id, w, cx);
                } else {
                    this.open_files(vec![path], false, w, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub fn shelf_panel(&self, w: &Window, cx: &Cx) -> Div {
        let t = theme(cx);
        let dims = w.viewport_size();
        let width = (dims.width - px(36.)).min(px(740.));
        let height = (dims.height - px(54.)).min(px(510.));
        let groups = &app(cx).config.favorites;
        let selected = groups.iter().find(|g| g.name == self.shelf.group);
        let mut nav = col()
            .id("favorite-groups")
            .w(px(160.))
            .h_full()
            .overflow_y_scroll()
            .gap_1();
        for (i, g) in groups.iter().enumerate() {
            let name = g.name.clone();
            nav = nav.child(
                row()
                    .id(("group", i))
                    .flex_none()
                    .gap_1()
                    .rounded_md()
                    .px_2()
                    .h(px(35.))
                    .cursor_pointer()
                    .when(name == self.shelf.group, |r| {
                        r.bg(t.soft).text_color(t.accent)
                    })
                    .hover(move |r| r.bg(t.line))
                    .when(g.workspace, |r| {
                        r.child(icon("pair", 14.).text_color(t.accent))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(if name == "我的收藏" {
                                tr("我的收藏").to_owned()
                            } else {
                                name.clone()
                            }),
                    )
                    .child(div().text_color(t.muted).child(g.paths.len().to_string()))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.choose_group(name.clone(), cx)),
                    ),
            );
        }
        let mut list = col().flex_1().min_w_0().h_full().gap_2();
        if let Some(group) = selected {
            let current = self
                .nav
                .reading()
                .and_then(|i| tab(cx, i).path())
                .or_else(|| {
                    self.folder_home(cx)
                        .and_then(|id| tab(cx, id).tree.as_ref().map(|t| t.root.clone()))
                });
            let is_space = group.workspace;
            let mut workspace = row()
                .flex_none()
                .gap_1()
                .pb_2()
                .border_b_1()
                .border_color(t.line)
                .child(
                    button(
                        if is_space {
                            tr("✓ 工作区")
                        } else {
                            tr("设为工作区")
                        },
                        is_space,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        let a = state(cx);
                        if let Some(g) = a
                            .config
                            .favorites
                            .iter_mut()
                            .find(|g| g.name == this.shelf.group)
                        {
                            g.workspace = !g.workspace;
                            a.routing.reconcile(&a.config);
                            a.save();
                            cx.refresh_windows();
                        }
                    })),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(ui_size(12.))
                        .text_color(t.muted)
                        .child(if !is_space {
                            tr("为这组文件和文件夹保留独立窗口")
                        } else if app(cx).config.route_workspaces {
                            tr("双击组内文件会回到此窗口")
                        } else {
                            tr("自动分流已关闭")
                        }),
                );
            if is_space {
                workspace = workspace.child(button(tr("打开工作区"), true, t).on_click(
                    cx.listener(|this, _, _, cx| {
                        let a = app(cx);
                        if let Some(group) = a
                            .config
                            .favorites
                            .iter()
                            .find(|g| g.name == this.shelf.group && g.workspace)
                        {
                            a.routing
                                .request(group.paths.clone(), Some(group.name.clone()));
                            this.modal = Modal::None;
                            cx.notify();
                        }
                    }),
                ));
            }
            list = list.child(workspace);
            let mut actions = row().flex_none().gap_1().flex_wrap();
            if let Some(path) = current {
                actions = actions.child(button(tr("收藏当前"), true, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.collect_paths(&this.shelf.group.clone(), vec![path.clone()], cx)
                    },
                )));
            }
            if self.nav.tabs.len() > 1 {
                actions = actions.child(button(tr("收藏全部标签"), false, t).on_click(
                    cx.listener(|this, _, _, cx| {
                        let paths = this
                            .nav
                            .tabs
                            .iter()
                            .filter_map(|&id| tab(cx, id).path())
                            .collect();
                        this.collect_paths(&this.shelf.group.clone(), paths, cx);
                    }),
                ));
            }
            for (label, dir) in [(tr("添加文件"), false), (tr("添加文件夹"), true)] {
                actions = actions.child(
                    button(label, false, t)
                        .on_click(cx.listener(move |this, _, _, cx| this.collect_dialog(dir, cx))),
                );
            }
            actions = actions
                .child(div().flex_1())
                .child(
                    button(tr("改名"), false, t).on_click(cx.listener(|this, _, _, cx| {
                        this.shelf.rename = true;
                        this.field.set(&this.shelf.group);
                        cx.notify();
                    })),
                );
            if group.paths.is_empty() {
                actions = actions.child(button(tr("删除空组"), false, t).on_click(cx.listener(
                    |this, _, _, cx| {
                        let a = state(cx);
                        a.config
                            .favorites
                            .retain(|g| g.name != this.shelf.group || !g.paths.is_empty());
                        a.routing.reconcile(&a.config);
                        let next = a
                            .config
                            .favorites
                            .first()
                            .map(|g| g.name.clone())
                            .unwrap_or_default();
                        a.save();
                        this.choose_group(next, cx);
                        cx.refresh_windows();
                    },
                )));
            }
            list = list.child(actions);
            let mut rows = col()
                .id("favorite-paths")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.shelf.scroll);
            for (i, path) in group.paths.iter().enumerate() {
                let open = path.clone();
                let remove = path.clone();
                let full = path.display().to_string();
                rows = rows.child(
                    row()
                        .flex_none()
                        .gap_1()
                        .child(
                            col()
                                .id(("saved-path", i))
                                .flex_1()
                                .min_w_0()
                                .rounded_md()
                                .px_2()
                                .py_2()
                                .cursor_pointer()
                                .hover(move |r| r.bg(t.soft))
                                .child(div().truncate().child(path.file_name().map_or_else(
                                    || full.clone(),
                                    |n| n.to_string_lossy().into_owned(),
                                )))
                                .child(
                                    div()
                                        .truncate()
                                        .text_color(t.muted)
                                        .text_size(ui_size(12.))
                                        .child(full),
                                )
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.open_favorite(open.clone(), w, cx)
                                })),
                        )
                        .child(button(tr("移除"), false, t).id(("unstar", i)).on_click(
                            cx.listener(move |this, _, _, cx| {
                                let a = state(cx);
                                if let Some(g) = a
                                    .config
                                    .favorites
                                    .iter_mut()
                                    .find(|g| g.name == this.shelf.group)
                                {
                                    g.paths.retain(|p| p != &remove);
                                    a.save();
                                    cx.refresh_windows();
                                }
                            }),
                        )),
                );
            }
            if group.paths.is_empty() {
                rows = rows.child(
                    div()
                        .p_4()
                        .text_color(t.muted)
                        .child(tr("这一组还没有收藏，添加文件或文件夹后就能在这里打开。")),
                );
            }
            list = list.child(rows);
        } else {
            list = list.child(
                div()
                    .p_4()
                    .text_color(t.muted)
                    .child(tr("输入分组名称，按 Enter 新建分组。")),
            );
        }
        let mut tools = row()
            .flex_none()
            .gap_2()
            .child(
                row()
                    .flex_1()
                    .bg(t.canvas)
                    .rounded_md()
                    .px_2()
                    .py_1()
                    .child(self.editor(
                        if self.shelf.rename {
                            tr("新的分组名称")
                        } else {
                            tr("新分组名称")
                        },
                        cx,
                    )),
            )
            .child(
                button(
                    if self.shelf.rename {
                        tr("保存名称")
                    } else {
                        tr("新建分组")
                    },
                    true,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| this.save_group(cx))),
            );
        if self.shelf.rename {
            tools = tools.child(button(tr("取消"), false, t).on_click(
                cx.listener(|this, _, _, cx| this.choose_group(this.shelf.group.clone(), cx)),
            ));
        }
        panel(t)
            .flex()
            .flex_col()
            .absolute()
            .w(width)
            .h(height)
            .left((dims.width - width) / 2.)
            .top((dims.height - height) / 2.)
            .p_4()
            .gap_3()
            .child(
                row()
                    .flex_none()
                    .gap_2()
                    .child(icon("star", 20.).text_color(t.accent))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(ui_size(17.))
                            .child(tr("收藏夹与工作区")),
                    )
                    .child(div().flex_1())
                    .child(self.button("close", tr("关闭收藏夹|Esc"), Cmd::Cancel, false, cx)),
            )
            .child(tools)
            .child(
                row()
                    .flex_1()
                    .min_h_0()
                    .gap_3()
                    .child(nav)
                    .child(div().w(px(1.)).h_full().bg(t.line))
                    .child(list),
            )
    }
}
#[test]
fn favorites_are_paths_not_copies() -> anyhow::Result<()> {
    let mut config = AppConfig::default();
    let g = &mut config.favorites[0];
    assert_eq!(
        add(g, vec!["书.pdf".into(), "书.pdf".into(), "文件夹".into()]),
        2
    );
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("settings.toml");
    config.save(&path)?;
    assert_eq!(AppConfig::load(&path)?.favorites, config.favorites);
    Ok(())
}

#[test]
fn unchanged_rename_is_not_a_duplicate_group() {
    let mut shelf = Shelf {
        group: "书架".into(),
        rename: true,
        ..Shelf::default()
    };
    assert!(shelf.unchanged_name("书架"));
    assert!(!shelf.unchanged_name("另一组"));
    shelf.rename = false;
    assert!(!shelf.unchanged_name("书架"));
}
