//! 五个声明式入口共用一份纯数据索引。构建菜单时不读盘、不调用脚本。
//! 菜单保存点击时的文件/选区，不能在执行时再从焦点推测操作对象。
use super::*;
use asakoview_plugin::{Anchor, ContributionContext, ContributionTarget, Placement};

pub(crate) struct Entry {
    pub cmd: Cmd,
    pub title: String,
    activation: u64,
}
#[derive(Clone, Default)]
pub(crate) struct Target {
    tab: Option<TabId>,
    token: Option<mods::SelectionToken>,
    path: Option<PathBuf>,
    original: Option<PathBuf>,
    page: Option<usize>,
    generation: usize,
}
fn kind(k: DocumentKind) -> &'static str {
    match k {
        DocumentKind::Pdf => "pdf",
        DocumentKind::Comic => "comic",
        DocumentKind::Epub => "ebook",
        DocumentKind::Presentation => "presentation",
        DocumentKind::Image => "image",
        DocumentKind::Word => "word",
        DocumentKind::Workbook => "excel",
        DocumentKind::Markdown => "markdown",
        DocumentKind::Code => "code",
        DocumentKind::PlainText => "text",
    }
}
pub(crate) fn file_kind(path: &Path) -> Option<&'static str> {
    DocumentKind::from_path(path).map(kind).or_else(|| {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "dxf" | "dwg" => Some("drawing"),
            "obj" | "stl" | "glb" | "gltf" => Some("model"),
            _ => None,
        }
    })
}
impl Target {
    pub fn capture(tab: Option<TabId>, path: Option<PathBuf>, cx: &App) -> Self {
        let e = tab.and_then(|id| app(cx).sessions.get(&id));
        let original = e.and_then(TabEntry::path);
        let page = e
            .and_then(TabEntry::picture)
            .and_then(|p| p.context_page(path.as_deref()));
        Self {
            tab,
            token: e.map(mods::selection_token),
            path: path.or_else(|| original.clone()),
            original,
            page,
            generation: app(cx).mods.generation,
        }
    }
    pub fn live(&self, v: &WorkspaceWindow, cx: &App) -> bool {
        let a = app(cx);
        !a.mods.loading
            && !a.safe_mode
            && !a.blocked()
            && a.mods.generation == self.generation
            && self.tab.is_none_or(|id| {
                v.nav.tabs.contains(&id)
                    && a.sessions.get(&id).is_some_and(|e| {
                        Some(mods::selection_token(e)) == self.token && e.path() == self.original
                    })
            })
    }
    pub fn entries(&self, anchor: Anchor, cx: &App) -> Vec<Entry> {
        let a = app(cx);
        if a.safe_mode || a.mods.loading || self.generation != a.mods.generation {
            return vec![];
        }
        let e = self.tab.and_then(|id| a.sessions.get(&id));
        let has_selection = e.is_some_and(|e| {
            e.flow().map_or_else(
                || e.pdf().is_some_and(|s| !s.selection.lines.is_empty()),
                |f| !f.range().is_empty(),
            )
        });
        if anchor == Anchor::SelectionContext && !has_selection {
            return vec![];
        }
        let doc_kind = e.and_then(|e| {
            e.pdf()
                .map(|s| s.meta.kind)
                .or_else(|| e.text().map(|s| s.file.borrow().kind))
                .or_else(|| e.picture().map(|_| DocumentKind::Image))
        });
        let context = ContributionContext {
            kind: doc_kind
                .map(kind)
                .or_else(|| file_kind(self.path.as_deref()?)),
            extension: self
                .path
                .as_deref()
                .and_then(Path::extension)
                .and_then(|e| e.to_str()),
            has_selection,
            editable: e.and_then(TabEntry::text).is_some_and(|s| s.editable()),
            is_local: self.path.is_some(),
        };
        entries(
            &a.mods,
            anchor,
            context,
            e.is_some(),
            e.and_then(TabEntry::picture)
                .and_then(|p| p.gallery_identity()),
            ["zh-CN", "zh-TW", "en", "ja"][i18n::column()],
        )
    }
    pub fn execute(&self, entry: &Entry, v: &mut WorkspaceWindow, w: &mut Window, cx: &mut Cx) {
        if !self.live(v, cx) {
            return;
        }
        let catalog = &app(cx).mods.catalog;
        let (Cmd::OpenView(i, j) | Cmd::Run(i, j)) = entry.cmd else {
            return;
        };
        let m = &catalog.installed[i].plugin.manifest;
        if app(cx).mods.activations.get(&m.id) != Some(&entry.activation) {
            return;
        }
        let attached = self.tab == v.nav.reading() && self.original == self.path;
        if let Cmd::OpenView(..) = entry.cmd {
            let view = &m.views[j];
            // 只有清单已声明该格式的标签页才可通过 readBytes 读取此文件。
            if let Some(path) = &self.path
                && view.location == Location::Tab
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| view.extensions.iter().any(|x| x.eq_ignore_ascii_case(e)))
            {
                v.add_view(
                    format!("{}/{}", m.id, view.id),
                    Some(path.clone()),
                    true,
                    None,
                    w,
                    cx,
                );
            } else {
                if !attached && view.location == Location::Sidebar {
                    if let Some(id) = self.tab.filter(|_| self.path == self.original) {
                        v.activate(id, w, cx);
                    } else {
                        return;
                    }
                }
                v.open_view(i, j, w, cx);
            }
        } else if let Some((script, func)) = catalog.script(i, j) {
            let snapshot = m.commands[j].context.unwrap_or_else(|| m.snapshot());
            // 未打开的树项、双页右图只提供点击文件的元数据。没有可编辑会话，
            // 因而迟到的保存、替换或跳转等动作不可能落到当前正在阅读的 A。
            let trigger = if let Some(path) = self
                .path
                .clone()
                .filter(|_| self.tab.is_none() || self.path != self.original)
            {
                mods::Trigger::File(path, self.page)
            } else {
                mods::Trigger::Command(snapshot)
            };
            let id = self.tab.filter(|_| self.path == self.original);
            v.launch(id, (i, script, func), trigger, w, cx);
        }
    }
}

fn entries(
    mods: &mods::Mods,
    anchor: Anchor,
    ctx: ContributionContext<'_>,
    document: bool,
    gallery: Option<&asakoview_plugin::GalleryIdentity>,
    lang: &str,
) -> Vec<Entry> {
    let mut out = vec![];
    let mut seen = HashSet::new();
    let catalog = &mods.catalog;
    let mut add = |i: usize, j: usize, view: bool, title: &str| {
        if !seen.insert((i, j, view)) {
            return;
        }
        let m = &catalog.installed[i].plugin.manifest;
        if !view && !document && !ctx.is_local && m.requires_document(&m.commands[j]) {
            return;
        }
        out.push(Entry {
            cmd: if view {
                Cmd::OpenView(i, j)
            } else {
                Cmd::Run(i, j)
            },
            title: title.into(),
            activation: mods.activations[&m.id],
        });
    };
    // 条件含 owns_gallery，绝不能仅凭文件类型或公开的 galleryId 判断归属。
    for (i, c) in catalog.contributions_for_gallery(anchor, &ctx, gallery) {
        let m = &catalog.installed[i].plugin.manifest;
        match &c.target {
            ContributionTarget::Command(id) => {
                if let Some(k) = m.commands.iter().position(|x| x.id == *id) {
                    add(i, k, false, c.title_for(lang));
                }
            }
            ContributionTarget::View(id) => {
                if let Some(k) = m.views.iter().position(|x| x.id == *id) {
                    if ctx.is_local && !document && m.views[k].location == Location::Sidebar {
                        continue;
                    }
                    add(i, k, true, c.title_for(lang));
                }
            }
        }
    }
    let place = match anchor {
        Anchor::SelectionContext => Placement::Selection,
        Anchor::ReaderToolbarMore => Placement::Toolbar,
        Anchor::Palette => Placement::Palette,
        _ => return out,
    };
    for (i, j, cmd) in catalog.commands(place) {
        add(i, j, false, &cmd.title);
    }
    out
}

impl WorkspaceWindow {
    /// 状态动作只占一个固定上限的尾槽。多个贡献折叠到一层菜单，窄窗让位于翻页和缩放。
    pub(crate) fn status_action(&self, id: TabId, cx: &Cx) -> Option<Div> {
        self.status_slot(id, 26., cx)
    }
    /// Markdown 的细栏直接传入净高，其他宿主继续使用原有 26px 按钮。
    pub(crate) fn status_slot(&self, id: TabId, height: f32, cx: &Cx) -> Option<Div> {
        if !app(cx).mods.anchors.contains_key(&Anchor::StatusTrailing)
            || self.nav.reading() != Some(id)
        {
            return None;
        }
        let target = Target::capture(Some(id), None, cx);
        let entries = target.entries(Anchor::StatusTrailing, cx);
        let first = entries.first()?;
        let label = if entries.len() > 1 {
            format!("{} ▾", tr("扩展操作"))
        } else {
            first.title.clone()
        };
        let t = theme(cx);
        Some(
            row().flex_none().child(
                row()
                    .id(("extension-status", id))
                    .cursor_pointer()
                    .h(px(height))
                    .max_w(px(92.))
                    .px_2()
                    .gap_1()
                    .rounded_md()
                    .bg(t.soft)
                    .text_color(t.accent)
                    .hover(move |r| r.bg(mix(t.soft, t.accent, 0.12)))
                    .active(move |r| r.bg(t.line))
                    .child(icon("puzzle", 13.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(ui_size(12.))
                            .child(label.clone()),
                    )
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(label.clone())).into())
                    .on_click(cx.listener(move |v, _, w, cx| {
                        if v.nav.reading() != Some(id) || !target.live(v, cx) {
                            return;
                        }
                        if entries.len() > 1 {
                            v.show_popup(
                                overlays::context::Source::Toolbar,
                                w.mouse_position(),
                                None,
                                None,
                                cx,
                            );
                            v.popup.status();
                        } else {
                            target.execute(&entries[0], v, w, cx);
                        }
                    })),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn five_slots_index_localize_merge_and_retire() -> anyhow::Result<()> {
        use std::fs;
        let dir = tempfile::tempdir()?;
        let p = dir.path().join("plugin");
        fs::create_dir(&p)?;
        fs::write(p.join("index.html"), "")?;
        fs::write(p.join("main.rhai"), "fn export(ctx){}")?;
        let mut manifest = String::from(
            r#"api=2
id="example"
name="Example"
version="1"
[[views]]
id="cad"
title="Drawing"
page="index.html"
extensions=["dxf"]
[[commands]]
id="export"
title="Export"
entry="export"
placement=["palette"]
"#,
        );
        let anchors = [
            ("reader.toolbar.more", Anchor::ReaderToolbarMore),
            ("selection.context", Anchor::SelectionContext),
            ("file.context", Anchor::FileContext),
            ("status.trailing", Anchor::StatusTrailing),
            ("palette", Anchor::Palette),
        ];
        for (name, _) in anchors {
            for order in [5, 0] {
                let target = if name == "palette" {
                    "command:export"
                } else {
                    "view:cad"
                };
                manifest.push_str(&format!(
                    r#"
[[contributions]]
anchor="{name}"
target="{target}"
extensions=["dxf"]
order={order}
title="Fallback"
title_i18n={{ja="図面{order}"}}
is_local=true
"#
                ));
            }
        }
        fs::write(p.join("plugin.toml"), manifest)?;
        let mut mods = mods::Mods::default();
        mods.catalog = asakoview_plugin::Catalog::discover(&[dir.path().into()], &[]);
        let item = &mut mods.catalog.installed[0];
        let original = bound_grant(&item.plugin);
        item.plugin.origin = Some("https://github.com/other/sample".into());
        assert_ne!(original, bound_grant(&item.plugin));
        item.plugin.enabled = true;
        mods.index();
        let first = mods.activations["example"];
        let ctx = ContributionContext {
            extension: Some("DXF"),
            is_local: true,
            has_selection: true,
            ..Default::default()
        };
        for (_, anchor) in anchors {
            let matched = entries(&mods, anchor, ctx, true, None, "ja");
            assert_eq!(matched.len(), 1);
            assert_eq!(matched[0].title, "図面0");
            if anchor != Anchor::Palette {
                assert!(entries(&mods, anchor, Default::default(), true, None, "ja").is_empty());
            }
        }
        assert!(!mods.catalog.installed[0].script().unwrap().activated());
        mods.catalog.installed[0].plugin.enabled = false;
        mods.index();
        assert!(mods.anchors.is_empty());
        assert!(entries(&mods, Anchor::Palette, ctx, true, None, "ja").is_empty());
        mods.catalog.installed[0].plugin.enabled = true;
        mods.index();
        assert_ne!(first, mods.activations["example"]);
        Ok(())
    }
}
