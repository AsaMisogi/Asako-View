//! 目录扫描、Rhai 编译/执行在后台。发布目录快照时一次替换主题与命令，
//! 跨窗口统一刷新；旧命令回到 UI 时必须仍属于同一代、同一标签与同一选区。
use super::*;
use asako_core::annotation::{Annotation, Color, Mark};
use asako_plugin::{Action, Catalog};
pub struct Mods {
    pub catalog: Catalog,
    pub themes: Vec<Swatch>,
    pub generation: usize,
    pub loading: bool,
}
impl Default for Mods {
    fn default() -> Self {
        Self {
            catalog: Catalog::default(),
            themes: themes().into(),
            generation: 0,
            loading: false,
        }
    }
}
fn folder() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("AsakoView/plugins")
}
fn roots(test: bool) -> Vec<PathBuf> {
    let mut dirs = vec![];
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin) = exe.parent()
    {
        dirs.push(bin.join("plugins"));
        if let Some(target) = bin.ancestors().find(|p| p.ends_with("target"))
            && let Some(root) = target.parent()
        {
            dirs.push(root.join("plugins"));
        }
    }
    if !test {
        dirs.push(folder());
    }
    dirs
}
fn sync(a: &mut AppState) {
    let mods = &mut a.mods;
    mods.generation += 1;
    mods.themes = themes().into();
    mods.themes.extend(
        mods.catalog
            .themes()
            .map(|t| tokens(&t.id, &t.name, t.colors)),
    );
    if !mods.themes.iter().any(|t| t.id == a.config.theme_id) {
        a.config.theme_id = "paper".into();
    }
}
pub fn reload(cx: &mut App) {
    let a = state(cx);
    if a.mods.loading {
        return;
    }
    a.mods.loading = true;
    let test = a.test;
    let disabled = a.config.disabled_plugins.clone();
    let task = cx.background_spawn(async move { Catalog::discover(&roots(test), &disabled) });
    cx.spawn(async move |cx| {
        let mut catalog = task.await;
        cx.update(|cx| {
            let a = state(cx);
            for p in &mut catalog.installed {
                p.plugin.enabled = !a.config.disabled_plugins.contains(&p.plugin.manifest.id);
            }
            a.mods.catalog = catalog;
            a.mods.loading = false;
            let old_theme = a.config.theme_id.clone();
            sync(a);
            if old_theme != a.config.theme_id {
                a.save();
            }
            cx.refresh_windows();
        });
    })
    .detach();
}
pub fn toggle(index: usize, cx: &mut App) {
    let a = state(cx);
    if let Some(item) = a.mods.catalog.installed.get_mut(index) {
        let p = &mut item.plugin;
        p.enabled = !p.enabled;
        let disabled = &mut a.config.disabled_plugins;
        disabled.retain(|id| id != &p.manifest.id);
        if !p.enabled {
            disabled.push(p.manifest.id.clone());
        }
        sync(a);
        a.save();
        cx.refresh_windows();
    }
}
pub struct Toast {
    pub message: String,
    leaving: bool,
    alpha: anim::Tween,
    _timer: gpui::Task<()>,
}
impl WorkspaceWindow {
    pub fn notify(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        let delay = Duration::from_millis(2450);
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                // 定时器只唤醒一次，直接切换目标；不依赖回调与系统时钟恰好同刻。
                if let Some(toast) = &mut this.toast {
                    toast.leaving = true;
                    cx.notify();
                }
            });
        });
        self.toast = Some(Toast {
            message: msg.into(),
            leaving: false,
            alpha: Default::default(),
            _timer: timer,
        });
        cx.notify();
    }
    pub fn paint_toast(&mut self, root: Div, frame: &mut anim::Frame, cx: &App) -> Div {
        let Some(toast) = &mut self.toast else {
            return root;
        };
        let leaving = toast.leaving;
        let alpha = toast.alpha.to(f32::from(!leaving), 150, frame);
        if leaving && alpha == 0. {
            self.toast = None;
            return root;
        }
        let message = toast.message.clone();
        let t = theme(cx);
        root.child(
            row()
                .absolute()
                .left_0()
                .right_0()
                .top(px(self.header(cx) + 16. + 6. * (1. - alpha)))
                .justify_center()
                .child(
                    row()
                        .max_w(px(510.))
                        .px_4()
                        .py_2()
                        .rounded(px(11.))
                        .shadow_md()
                        .opacity(alpha)
                        .bg(t.ink)
                        .text_color(t.elevated)
                        .gap_2()
                        .child(div().size(px(6.)).rounded_full().bg(t.soft))
                        .child(div().min_w_0().truncate().child(message)),
                ),
        )
    }
    pub fn open_folder(&mut self, cx: &mut Context<Self>) {
        let path = folder();
        match std::fs::create_dir_all(&path) {
            Ok(()) => cx.open_with_system(&path),
            Err(e) => self.notify(format!("无法打开目录：{e}"), cx),
        }
    }
    pub fn run_plugin(&mut self, i: usize, j: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some((script, entry)) = app(cx).mods.catalog.script(i, j) else {
            return;
        };
        let Some(id) = self.nav.reading() else {
            return self.notify("请先打开文档", cx);
        };
        let generation = app(cx).mods.generation;
        let s = doc(cx, id);
        let sel = &s.selection;
        let token = (sel.start, sel.range.clone());
        let ctx = asako_plugin::Context {
            doc_title: s
                .meta
                .title
                .clone()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| filename(&s.meta.path)),
            doc_path: s.meta.path.display().to_string(),
            page_number: sel.start.map_or_else(|| s.current(), |p| p.0) + 1,
            page_count: s.meta.pages.len(),
            selected_text: sel
                .text
                .as_ref()
                .and_then(|(_, t)| t.selection(sel.range.clone()))
                .unwrap_or_default(),
            zoom_percent: s.view.zoom() * 100.,
        };
        let task = cx.background_spawn(async move { script.run(&entry, ctx) });
        cx.spawn_in(w, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, w, cx| {
                if this.nav.reading() != Some(id) || app(cx).mods.generation != generation {
                    return;
                }
                let sel = &doc(cx, id).selection;
                if (sel.start, sel.range.clone()) != token {
                    return;
                }
                match result {
                    Err(e) => this.notify(format!("Mod 执行失败：{e}"), cx),
                    Ok(actions) => {
                        for action in actions {
                            let text = match action {
                                Action::Toast(msg) => msg,
                                Action::Copy(text, msg) => {
                                    if !app(cx).test {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            text,
                                        ));
                                    }
                                    if msg.is_empty() {
                                        "已复制".into()
                                    } else {
                                        msg
                                    }
                                }
                                Action::Goto(page, msg) => {
                                    if page > doc(cx, id).meta.pages.len() {
                                        return this.notify("Mod 指定的页码超出范围", cx);
                                    }
                                    this.act(Cmd::Jump(page - 1), w, cx);
                                    msg
                                }
                                Action::AddNote(text, color, msg) => {
                                    let color = match color.as_str() {
                                        "rose" => Color::Rose,
                                        "sage" => Color::Sage,
                                        "sky" => Color::Sky,
                                        _ => Color::Amber,
                                    };
                                    let a = state(cx);
                                    let s = &a.sessions[&id];
                                    let Some((page, _)) = &s.selection.text else {
                                        return this.notify("请先选中文字", cx);
                                    };
                                    let Some(b) = s.selection.lines.first() else {
                                        return this.notify("请先选中文字", cx);
                                    };
                                    let note = Annotation {
                                        id: 0,
                                        page: *page,
                                        color,
                                        mark: Mark::Note {
                                            position: (b.x, b.y),
                                            text,
                                        },
                                    };
                                    use annotations::Annotate::*;
                                    if let Err(e) = a
                                        .notes
                                        .commit(s, Highlight(color), None, None)
                                        .and_then(|_| a.notes.commit(s, Save, None, Some(note)))
                                    {
                                        return this.notify(format!("标注失败：{e}"), cx);
                                    }
                                    edit(cx, id).selection.clear();
                                    cx.refresh_windows();
                                    if msg.is_empty() {
                                        "已添加高亮与批注".into()
                                    } else {
                                        msg
                                    }
                                }
                            };
                            if !text.is_empty() {
                                this.notify(text, cx);
                            }
                        }
                    }
                }
            });
        })
        .detach();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_theme_falls_back() {
        let mut a = AppState::new(true);
        a.mods.catalog = Catalog::discover(
            &[Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")],
            &[],
        );
        a.config.theme_id = "matcha-paper".into();
        sync(&mut a);
        assert_eq!(a.config.theme_id, "matcha-paper");
        for m in &mut a.mods.catalog.installed {
            m.plugin.enabled = false;
        }
        sync(&mut a);
        assert_eq!(a.config.theme_id, "paper");
    }
}
