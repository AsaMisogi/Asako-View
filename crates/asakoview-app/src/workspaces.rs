//! 工作区有自己的打开规则、会话和偏好。导入只添加一份副本，不自动访问文件。
use super::*;
use asakoview_core::config::Workspace;

type Cx<'a> = Context<'a, WorkspaceWindow>;

#[derive(Default)]
pub struct Manager {
    selected: String,
    rename: bool,
    deleting: bool,
    scroll: gpui::ScrollHandle,
}

fn button(label: &'static str, primary: bool, t: Theme) -> gpui::Stateful<Div> {
    row()
        .id(label)
        .h(px(31.))
        .flex_none()
        .px_2()
        .rounded_md()
        .gap_1()
        .text_size(ui_size(13.))
        .cursor_pointer()
        .when(primary, |r| r.bg(t.accent).text_color(t.on_accent()))
        .when(!primary, |r| {
            r.text_color(t.ink).hover(move |r| r.bg(t.line))
        })
        .active(move |r| r.bg(t.soft).text_color(t.accent))
        .child(label)
}

fn unique(base: &str, list: &[Workspace]) -> String {
    let mut name = base.to_string();
    let mut i = 2;
    while list.iter().any(|g| g.name == name) {
        let suffix = format!(" ({i})");
        name = base.chars().take(40 - suffix.len()).collect::<String>() + suffix.as_str();
        i += 1;
    }
    name
}

impl WorkspaceWindow {
    pub(crate) fn remove_member(&mut self, path: &Path, cx: &mut Cx) {
        let a = state(cx);
        if let Some(g) = a
            .config
            .workspaces
            .iter_mut()
            .find(|g| g.name == self.spaces.selected)
        {
            g.paths.retain(|p| p != path);
            let keep = g
                .prefs
                .last_session
                .files
                .iter()
                .enumerate()
                .filter_map(|(i, p)| (p != path).then_some(i))
                .collect::<Vec<_>>();
            let projected = g.prefs.last_session.project_indices(&keep);
            g.prefs.store_snapshot(projected);
            a.save();
            cx.refresh_windows();
        }
    }
    pub fn show_workspaces(&mut self, w: &mut Window, cx: &mut Cx) {
        self.modal = Modal::Workspaces;
        self.toast = None;
        let a = app(cx);
        let name = a
            .routing
            .name(w)
            .map(str::to_owned)
            .or_else(|| {
                a.config
                    .workspaces
                    .iter()
                    .find(|g| g.name == self.spaces.selected)
                    .or(a.config.workspaces.first())
                    .map(|g| g.name.clone())
            })
            .unwrap_or_default();
        self.select_space(name, cx);
        w.focus(&self.focus, cx);
    }
    fn select_space(&mut self, name: String, cx: &mut Cx) {
        self.spaces = Manager {
            selected: name,
            ..Default::default()
        };
        self.field = Default::default();
        cx.notify();
    }
    pub fn save_workspace_name(&mut self, cx: &mut Cx) {
        let name = self.field.value.trim().to_owned();
        if name.is_empty() || name.chars().count() > 40 || name.chars().any(char::is_control) {
            return self.notify(tr("工作区名称需为 1–40 个字符"), cx);
        }
        let old = &self.spaces.selected;
        if self.spaces.rename && old == &name {
            return self.select_space(name, cx);
        }
        let a = state(cx);
        if a.config.workspaces.iter().any(|g| g.name == name) {
            return self.notify(tr("已有同名工作区"), cx);
        }
        if self.spaces.rename {
            let Some(g) = a.config.workspaces.iter_mut().find(|g| &g.name == old) else {
                return;
            };
            g.name = name.clone();
            if a.config.focused_workspace.as_ref() == Some(old) {
                a.config.focused_workspace = Some(name.clone());
            }
            a.routing.rename(old, &name);
        } else {
            a.config.add_workspace(name.clone(), vec![]);
        }
        a.save();
        self.select_space(name, cx);
        cx.refresh_windows();
    }
    fn add_members(&mut self, name: &str, paths: Vec<PathBuf>, cx: &mut Cx) {
        let a = state(cx);
        let Some(g) = a.config.workspaces.iter_mut().find(|g| g.name == name) else {
            return;
        };
        let mut keys: HashSet<_> = g.paths.iter().map(|p| file_key(p)).collect();
        let before = g.paths.len();
        g.paths
            .extend(paths.into_iter().filter(|p| keys.insert(file_key(p))));
        let count = g.paths.len() - before;
        a.save();
        self.notify(trf!("已添加 {count} 项到「{name}」", [count, name]), cx);
        cx.refresh_windows();
    }
    fn pick_members(&self, dir: bool, cx: &mut Cx) {
        let name = self.spaces.selected.clone();
        let dialog = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: !dir,
            directories: dir,
            multiple: true,
            prompt: Some(tr("添加到工作区").into()),
        });
        cx.spawn(async move |this, cx| {
            let result = dialog.await.map_err(anyhow::Error::from).and_then(|v| v);
            let _ = this.update(cx, |this, cx| match result {
                Ok(Some(paths)) => {
                    this.add_members(&name, paths, cx);
                }
                Err(e) => this.notify(diagnostics::reason(&e), cx),
                _ => {}
            });
        })
        .detach();
    }
    fn import_space(&self, cx: &mut Cx) {
        let dialog = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("导入工作区文件").into()),
        });
        let mut base = app(cx).config.clone();
        cx.spawn(async move |this, cx| {
            let result: anyhow::Result<Option<Workspace>> = async {
                let Some(path) = dialog.await??.and_then(|mut v| v.pop()) else {
                    return Ok(None);
                };
                cx.background_spawn(
                    async move { base.import_workspace(&path).map(|g| Some(g.clone())) },
                )
                .await
            }
            .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(Some(mut g)) => {
                    let a = state(cx);
                    // 读盘期间可能改名或调整过母版。只合入新定义，按当前母版重新解析。
                    g.name = unique(&g.name, &a.config.workspaces);
                    let name = g.name.clone();
                    a.config.workspaces.push(g);
                    if let Err(err) = a.config.normalize() {
                        a.config.workspaces.pop();
                        return this.notify(err.to_string(), cx);
                    }
                    a.save();
                    this.select_space(name, cx);
                    cx.refresh_windows();
                }
                Err(e) => this.notify(diagnostics::reason(&e), cx),
                _ => {}
            });
        })
        .detach();
    }
    fn export_space(&self, w: &Window, cx: &mut Cx) {
        let name = &self.spaces.selected;
        let Some(mut group) = app(cx)
            .config
            .workspaces
            .iter()
            .find(|g| &g.name == name)
            .cloned()
        else {
            return;
        };
        // 已打开的工作区导出当前标签，而不是上一次退出时的旧副本。
        let mut snapshot = config::LastSession::default();
        let mut open = false;
        let mut loading = false;
        let mut collect = |view: &Self, focused: bool| {
            if app(cx).routing.scope(view.entity_id) == Some(name) {
                open = true;
                loading |= app(cx).restoring.contains(&view.entity_id);
                view.session_snapshot(focused, cx)
                    .append(&mut snapshot, |id| tab(cx, id).session_path());
            }
        };
        for h in cx
            .windows()
            .into_iter()
            .filter(|h| h.window_id() != w.window_handle().window_id())
        {
            if let Some(h) = h.downcast::<Self>()
                && let Ok(v) = h.read(cx)
            {
                collect(
                    v,
                    app(cx).focused == Some(gpui::AnyWindowHandle::from(h).window_id()),
                );
            }
        }
        collect(self, app(cx).focused == Some(w.window_handle().window_id()));
        if open && !loading {
            group.prefs.store_snapshot(snapshot);
        }
        let file = format!(
            "{}.asakoworkspace",
            name.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_")
        );
        let dir = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_default();
        let dialog = cx.prompt_for_new_path(&dir, Some(&file));
        cx.spawn(async move |this, cx| {
            let result: anyhow::Result<bool> = async {
                let Some(mut path) = dialog.await?? else {
                    return Ok(false);
                };
                if !path
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("asakoworkspace"))
                {
                    path.as_mut_os_string().push(".asakoworkspace");
                    anyhow::ensure!(!path.exists(), tr("文件已存在，请换一个名称"));
                }
                cx.background_spawn(async move { group.save_as(&path) })
                    .await?;
                Ok(true)
            }
            .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(true) => this.notify(tr("已保存工作区文件"), cx),
                Err(e) => this.notify(diagnostics::reason(&e), cx),
                _ => {}
            });
        })
        .detach();
    }
    fn delete_space(&mut self, cx: &mut Cx) {
        if !self.spaces.deleting {
            self.spaces.deleting = true;
            cx.notify();
            return;
        }
        let a = state(cx);
        let name = &self.spaces.selected;
        a.config.workspaces.retain(|g| &g.name != name);
        if a.config.focused_workspace.as_ref() == Some(name) {
            a.config.focused_workspace = None;
        }
        a.routing.reconcile(&a.config);
        let next = a
            .config
            .workspaces
            .first()
            .map(|g| g.name.clone())
            .unwrap_or_default();
        a.save();
        self.select_space(next, cx);
        cx.refresh_windows();
    }

    pub fn workspace_menu(&self, w: &Window, cx: &Cx) -> Div {
        let t = theme(cx);
        let a = app(cx);
        let current = a.routing.name(w);
        let mut list = col()
            .id("switch-list")
            .max_h((w.viewport_size().height - px(158.)).clamp(px(36.), px(360.)))
            .overflow_y_scroll();
        for (i, group) in std::iter::once(None)
            .chain(a.config.workspaces.iter().map(Some))
            .enumerate()
        {
            let name = group.map(|g| g.name.clone());
            let selected = current == name.as_deref();
            let label = name.clone().unwrap_or_else(|| tr("普通窗口").to_owned());
            list = list.child(
                row()
                    .id(("switch-space", i))
                    .h(px(36.))
                    .flex_none()
                    .px_2()
                    .cursor_pointer()
                    .rounded_md()
                    .gap_2()
                    .hover(move |r| r.bg(t.chrome))
                    .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                    .when(selected, |r| r.bg(t.soft).text_color(t.accent))
                    .child(
                        icon(if i == 0 { "home" } else { "workspace" }, 16.)
                            .text_color(if selected { t.accent } else { t.ink }),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .when(selected, |r| {
                        r.child(icon("check", 15.).text_color(t.accent))
                    })
                    .when(
                        !selected && name.as_ref().is_some_and(|n| a.routing.is_open(n)),
                        |r| r.child(div().size(px(6.)).rounded_full().bg(t.accent)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.modal = Modal::None;
                        if !selected {
                            app(cx).routing.request(vec![], name.clone());
                        }
                        cx.notify();
                    })),
            );
        }
        panel(t)
            .absolute()
            .left(
                (if self.tab_ui.badge.get().size.width > px(0.) {
                    self.tab_ui.badge.get().left()
                } else {
                    self.tab_ui.workspace_fallback
                })
                .min((w.viewport_size().width - px(246.)).max(px(0.))),
            )
            .top(px(37.))
            .w(px(246.))
            .p(px(6.))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_size(ui_size(12.))
                    .text_color(t.muted)
                    .child(tr("切换工作区")),
            )
            .child(list)
            .child(div().h(px(1.)).my_1().bg(t.line))
            .child(
                row()
                    .id("manage-workspaces")
                    .h(px(36.))
                    .rounded_md()
                    .px_2()
                    .gap_2()
                    .text_color(t.accent)
                    .cursor_pointer()
                    .hover(move |r| r.bg(t.soft))
                    .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                    .child(icon("settings", 16.))
                    .child(tr("管理工作区"))
                    .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::Workspaces, w, cx))),
            )
    }
    pub(crate) fn open_member(&mut self, path: PathBuf, cx: &mut Cx) {
        app(cx)
            .routing
            .request(vec![path], Some(self.spaces.selected.clone()));
        self.modal = Modal::None;
        cx.notify();
    }
    pub fn workspace_panel(&self, w: &Window, cx: &Cx) -> Div {
        let t = theme(cx);
        let a = app(cx);
        let dims = w.viewport_size();
        let width = (dims.width - px(36.)).min(px(816.));
        let height = (dims.height - px(46.)).min(px(548.));
        let mut nav = col()
            .id("space-list")
            .w((width * 0.245).min(px(198.)))
            .h_full()
            .flex_none()
            .gap_1()
            .overflow_y_scroll();
        for (i, g) in a.config.workspaces.iter().enumerate() {
            let name = g.name.clone();
            nav = nav.child(
                row()
                    .id(("workspace", i))
                    .px_2()
                    .gap_2()
                    .h(px(40.))
                    .rounded_md()
                    .flex_none()
                    .cursor_pointer()
                    .when(name == self.spaces.selected, |r| {
                        r.bg(t.soft)
                            .text_color(t.accent)
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .hover(move |r| r.bg(t.line))
                    .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                    .child(icon("workspace", 16.))
                    .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .when(a.routing.is_open(&name), |r| {
                        r.child(div().size(px(6.)).rounded_full().bg(t.accent))
                    })
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.select_space(name.clone(), cx)),
                    ),
            );
        }
        let mut body = col().flex_1().min_w_0().h_full().gap_2();
        if let Some(g) = a
            .config
            .workspaces
            .iter()
            .find(|g| g.name == self.spaces.selected)
        {
            let open = a.routing.is_open(&g.name);
            let mut rows = col()
                .id("space-members")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.spaces.scroll);
            for (i, p) in g.paths.iter().enumerate() {
                let path = p.clone();
                let remove = p.clone();
                let full = p.display().to_string();
                rows = rows.child(
                    row()
                        .flex_none()
                        .gap_1()
                        .child(
                            col()
                                .id(("space-path", i))
                                .on_mouse_down(
                                    MouseButton::Right,
                                    Self::popup_row(
                                        overlays::context::Source::Workspace,
                                        p.clone(),
                                        None,
                                        cx,
                                    ),
                                )
                                .flex_1()
                                .min_w_0()
                                .px_2()
                                .py_2()
                                .rounded_md()
                                .cursor_pointer()
                                .hover(move |r| r.bg(t.soft))
                                .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                                .child(div().truncate().child(path.file_name().map_or_else(
                                    || full.clone(),
                                    |f| f.to_string_lossy().into_owned(),
                                )))
                                .child(
                                    div()
                                        .truncate()
                                        .text_color(t.muted)
                                        .text_size(ui_size(12.))
                                        .child(full.clone()),
                                )
                                .tooltip(move |_, cx| cx.new(|_| Tip::text(full.clone())).into())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_member(path.clone(), cx);
                                })),
                        )
                        .child(
                            button(tr("移除"), false, t)
                                .id(("remove-member", i))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.remove_member(&remove, cx);
                                })),
                        ),
                );
            }
            if g.paths.is_empty() {
                rows = rows.child(
                    col()
                        .flex_1()
                        .justify_center()
                        .items_center()
                        .gap_2()
                        .p_4()
                        .text_color(t.muted)
                        .child(icon("open", 28.))
                        .child(tr("添加文件或文件夹，或把当前窗口的标签加入这里。")),
                );
            }
            body = body
                .child(
                    row()
                        .gap_2()
                        .flex_none()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(ui_size(18.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(g.name.clone()),
                        )
                        .child(button(tr("偏好设置"), false, t).on_click(cx.listener(
                            |this, _, _, cx| {
                                app(cx).routing.settings(this.spaces.selected.clone());
                                this.modal = Modal::None;
                                cx.notify();
                            },
                        )))
                        .child(
                            button(
                                if open {
                                    tr("切换到工作区")
                                } else {
                                    tr("打开工作区")
                                },
                                true,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                app(cx)
                                    .routing
                                    .request(vec![], Some(this.spaces.selected.clone()));
                                this.modal = Modal::None;
                                cx.notify();
                            })),
                        ),
                )
                .child(
                    row()
                        .flex_none()
                        .flex_wrap()
                        .gap_1()
                        .border_b_1()
                        .border_color(t.line)
                        .pb_2()
                        .child(
                            button(tr("添加文件"), false, t).on_click(
                                cx.listener(|this, _, _, cx| this.pick_members(false, cx)),
                            ),
                        )
                        .child(
                            button(tr("添加文件夹"), false, t).on_click(
                                cx.listener(|this, _, _, cx| this.pick_members(true, cx)),
                            ),
                        )
                        .child(button(tr("加入全部标签"), false, t).on_click(cx.listener(
                            |this, _, _, cx| {
                                let paths = this
                                    .nav
                                    .tabs
                                    .iter()
                                    .filter_map(|id| tab(cx, *id).session_path())
                                    .collect();
                                this.add_members(&this.spaces.selected.clone(), paths, cx);
                            },
                        ))),
                )
                .child(rows)
                .child(
                    row()
                        .flex_none()
                        .flex_wrap()
                        .gap_1()
                        .pt_2()
                        .border_t_1()
                        .border_color(t.line)
                        .child(
                            button(tr("另存为工作区文件…"), false, t)
                                .on_click(cx.listener(|this, _, w, cx| this.export_space(w, cx))),
                        )
                        .child(div().flex_1())
                        .child(button(tr("改名"), false, t).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.spaces.rename = true;
                                this.spaces.deleting = false;
                                this.field.set(&this.spaces.selected);
                                cx.notify();
                            },
                        )))
                        .child(
                            button(
                                if self.spaces.deleting {
                                    tr("确认删除工作区")
                                } else {
                                    tr("删除工作区")
                                },
                                false,
                                t,
                            )
                            .when(self.spaces.deleting, |r| r.text_color(t.accent).bg(t.soft))
                            .on_click(cx.listener(|this, _, _, cx| this.delete_space(cx))),
                        )
                        .when(self.spaces.deleting, |r| {
                            r.child(button(tr("取消"), false, t).id("cancel-delete").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.spaces.deleting = false;
                                    cx.notify();
                                }),
                            ))
                        }),
                );
        } else {
            body = body
                .justify_center()
                .items_center()
                .gap_3()
                .text_color(t.muted)
                .child(icon("workspace", 36.).text_color(t.accent))
                .child(
                    div()
                        .text_size(ui_size(17.))
                        .text_color(t.ink)
                        .child(tr("每个工作区都有独立的窗口、标签和偏好。")),
                )
                .child(tr("输入名称新建工作区，或导入工作区文件。"));
        }
        let form = row()
            .gap_2()
            .flex_none()
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .bg(t.canvas)
                    .rounded_md()
                    .px_2()
                    .py_1()
                    .child(self.editor(tr("工作区名称"), cx)),
            )
            .child(
                button(
                    if self.spaces.rename {
                        tr("保存名称")
                    } else {
                        tr("新建工作区")
                    },
                    true,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| this.save_workspace_name(cx))),
            )
            .when(self.spaces.rename, |r| {
                r.child(
                    button(tr("取消"), false, t).on_click(cx.listener(|this, _, _, cx| {
                        this.select_space(this.spaces.selected.clone(), cx)
                    })),
                )
            });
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
                    .child(icon("workspace", 20.).text_color(t.accent))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(ui_size(18.))
                            .child(tr("工作区")),
                    )
                    .child(div().flex_1())
                    .child(
                        button(tr("导入工作区文件"), false, t)
                            .on_click(cx.listener(|this, _, _, cx| this.import_space(cx))),
                    )
                    .child(self.button("close", tr("关闭工作区管理|Esc"), Cmd::Cancel, false, cx)),
            )
            .child(form)
            .child(
                row()
                    .flex_1()
                    .min_h_0()
                    .gap_3()
                    .when(!a.config.workspaces.is_empty(), |r| {
                        r.child(nav).child(div().w(px(1.)).h_full().bg(t.line))
                    })
                    .child(body),
            )
    }
}

#[test]
fn importing_twice_never_overwrites_a_workspace() {
    let name = "读".repeat(40);
    let g = Workspace {
        name: name.clone(),
        paths: vec![],
        prefs: WindowPrefs::workspace(),
    };
    let copy = unique(&name, &[g]);
    assert_ne!(copy, name);
    assert_eq!(copy.chars().count(), 40);
    assert!(copy.ends_with(" (2)"));
}
