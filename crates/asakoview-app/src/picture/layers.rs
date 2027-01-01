//! PSD/PSB 图层是独立的查看状态，不覆盖兼容合成，也不参与编辑或导出。
//! 每页的探测和合成都持有自己的弱票据。切图、恢复原件或连续点眼睛时，
//! 丢弃强票据就能中断旧任务；即使同名同尺寸，旧结果也不能写入新页。
use super::*;
use asakoview_image::{
    DetectedFormat, PsdBlendMode, PsdLayerKind as Kind, PsdLayerTree, edit::SourceStamp,
};

#[derive(Default)]
pub(super) struct Panel {
    pub open: bool,
    pub reveal: anim::Tween,
    page: usize,
}
#[derive(Default)]
struct Visibility {
    changed: HashMap<u32, bool>,
    collapsed: HashSet<u32>,
    ticket: Option<Arc<()>>,
    approximate: bool,
    failed: bool,
}
impl Visibility {
    fn shown(&self, id: u32, original: bool) -> bool {
        self.changed.get(&id).copied().unwrap_or(original)
    }
    fn toggle(&mut self, id: u32, original: bool) {
        if self.changed.remove(&id).is_none() {
            self.changed.insert(id, !original);
        }
    }
    fn begin(&mut self) -> std::sync::Weak<()> {
        self.failed = false;
        let ticket = Arc::new(());
        let weak = Arc::downgrade(&ticket);
        self.ticket = Some(ticket);
        weak
    }
    fn restore(&mut self) {
        self.changed.clear();
        self.ticket = None;
        self.approximate = false;
        self.failed = false;
    }
}
#[derive(Default)]
pub(super) struct Document {
    tree: Option<PsdLayerTree>,
    stamp: Option<SourceStamp>,
    rows: Vec<usize>,
    visibility: Visibility,
    pub preview: Option<raster::Asset>,
    rebuild: bool,
}
impl Document {
    /// 暂停标签或切换离散方向时只留元数据；切断旧方向的任务和整图像素。
    pub(super) fn suspend(&mut self) -> Option<raster::Asset> {
        if self.tree.is_some() {
            self.visibility.ticket = None;
            self.rebuild = !self.visibility.changed.is_empty();
        }
        self.preview.take()
    }
    pub(super) fn renamed(&mut self) -> bool {
        // 解析尚未完成时由新路径重新探测；合成正在进行时重发，保留已选显隐。
        if self.visibility.ticket.take().is_some() {
            self.rebuild = true;
        }
        self.tree.is_some()
    }
    fn refresh_rows(&mut self) {
        let Some(tree) = &self.tree else { return };
        self.rows.clear();
        // 源树已按从上至下的深度优先顺序排列。折叠不修改后代的眼睛状态。
        let mut skip = None;
        for (i, l) in tree.layers.iter().enumerate() {
            if skip.is_some_and(|depth| l.depth > depth) {
                continue;
            }
            skip = None;
            if l.kind == Kind::GroupEnd {
                continue;
            }
            self.rows.push(i);
            if l.kind == Kind::GroupStart && self.visibility.collapsed.contains(&l.id) {
                skip = Some(l.depth);
            }
        }
    }
}
impl Picture {
    fn layered(&self) -> impl Iterator<Item = (usize, &PathBuf, &Document)> {
        self.visible()
            .iter()
            .enumerate()
            .filter_map(|(slot, path)| {
                let doc = self.assets.get(path)?.psd.as_deref()?;
                doc.tree.as_ref()?;
                Some((slot, path, doc))
            })
    }
    pub(crate) fn has_layers(&self) -> bool {
        self.layered().next().is_some()
    }
    pub(crate) fn layers_open(&self) -> bool {
        self.layers.open && self.has_layers()
    }
    pub(crate) fn layer_width(&self, available: f32, target: bool) -> f32 {
        let alpha = if target {
            f32::from(self.layers_open() && !self.editor.active())
        } else {
            self.layers.reveal.value()
        };
        252f32.min((available - 96.).max(0.)) * alpha
    }
}
/// 离散方向会让普通图像缓存失效。把图层选择随页移交给新资产，避免小图复位、
/// 大图却继续贴着旧方向。新预览到达后才可用它的色彩管线重新合成。
pub(super) fn reorient(id: TabId, delta: Orientation, cx: &mut App) {
    let mut documents = Vec::new();
    if pic(cx, id).has_layers() {
        let keys = pic(cx, id)
            .layered()
            .map(|(_, path, _)| path.clone())
            .collect::<Vec<_>>();
        for path in keys {
            let mut doc = pic_mut(cx, id)
                .assets
                .get_mut(&path)
                .unwrap()
                .psd
                .take()
                .unwrap();
            if let Some(mut old) = doc.suspend() {
                old.discard(cx, true);
            }
            documents.push((path, doc));
        }
    }
    raster::reorient(id, delta, cx);
    for (path, doc) in documents {
        pic_mut(cx, id).assets.entry(path).or_default().psd = Some(doc);
    }
}
pub(super) fn sync(id: TabId, cx: &mut Cx) {
    let p = pic(cx, id);
    if p.window_hidden {
        return;
    }
    let mut paths = Vec::new();
    let mut rebuild = Vec::new();
    for file in p.visible() {
        let Some(a) = p.assets.get(file) else {
            continue;
        };
        if let Some(doc) = a.psd.as_ref() {
            if doc.rebuild && (a.preview.is_some() || a.error.is_some()) {
                rebuild.push(file.clone());
            }
            continue;
        }
        if a.probe
            .as_ref()
            .is_some_and(|q| matches!(q.format, DetectedFormat::Psd | DetectedFormat::Psb))
        {
            paths.push(file.clone());
        }
    }
    for file in rebuild {
        change(id, &file, Action::Refresh, cx);
    }
    for file in paths {
        let p = pic_mut(cx, id);
        let remote = p.is_remote(&file);
        // 在线图集的 page-N.avpage 是内存键，绝不能当成本地相对路径打开。
        // 只在后台工作期间借用已授权字节；不把临时文件或 URL 放进图层缓存。
        let encoded = remote.then(|| p.network.as_mut()?.cached(&file)).flatten();
        let a = p.assets.get_mut(&file).unwrap();
        if a.psd.is_some() {
            continue;
        }
        let mut doc = Box::<Document>::default();
        let token = doc.visibility.begin();
        a.psd = Some(doc);
        let path = file.clone();
        let job = cx.background_spawn(async move {
            let staged = if remote {
                Some(gallery::Request::stage(&encoded?).ok()?)
            } else {
                None
            };
            let input = staged.as_ref().map_or(path.as_path(), |page| &*page.file);
            let stamp = SourceStamp::read(input).ok()?;
            let tree = asakoview_image::probe_psd_layers(input).ok()??;
            (tree.has_multiple_layers() && SourceStamp::read(input).ok() == Some(stamp))
                .then_some((stamp, tree))
        });
        cx.spawn(async move |_, cx| {
            let result = job.await;
            cx.update(|cx| {
                if token.strong_count() == 0 {
                    return;
                }
                let Some(e) = state(cx).sessions.get_mut(&id) else {
                    return;
                };
                let owner = e.owner;
                let Some(a) = e.picture_mut().and_then(|p| p.assets.get_mut(&file)) else {
                    return;
                };
                let Some(doc) = a.psd.as_mut() else { return };
                doc.visibility.ticket = None;
                if let Some((stamp, tree)) = result
                    && (remote || a.file_stamp.is_none_or(|s| s == stamp))
                {
                    doc.stamp = (!remote).then_some(stamp);
                    doc.tree = Some(tree);
                    doc.refresh_rows();
                    cx.notify(owner);
                }
            });
        })
        .detach();
    }
}
#[derive(Clone, Copy)]
enum Action {
    Toggle(usize),
    Fold(u32),
    ShowAll,
    Original,
    Refresh,
}
fn change(id: TabId, path: &Path, action: Action, cx: &mut Cx) {
    let p = pic_mut(cx, id);
    let orientation = p.orientation;
    let Some(a) = p.assets.get_mut(path) else {
        return;
    };
    let Some(doc) = a.psd.as_mut() else { return };
    let Some(tree) = doc.tree.as_ref() else {
        return;
    };
    doc.rebuild = false;
    let s = &mut doc.visibility;
    match action {
        Action::Fold(group) => {
            if !s.collapsed.remove(&group) {
                s.collapsed.insert(group);
            }
            doc.refresh_rows();
            cx.notify();
            return;
        }
        Action::Toggle(i) => {
            let Some(l) = tree.layers.get(i) else { return };
            s.toggle(l.id, l.visible);
        }
        Action::ShowAll => {
            s.changed = tree
                .layers
                .iter()
                .filter(|l| l.kind != Kind::GroupEnd && !l.visible)
                .map(|l| (l.id, true))
                .collect();
        }
        Action::Original => s.restore(),
        Action::Refresh => {}
    }
    if s.changed.is_empty() && a.preview.is_some() || matches!(action, Action::Original) {
        s.restore();
        if let Some(mut old) = doc.preview.take() {
            old.discard(cx, true);
        }
        cx.notify();
        return;
    }
    let changes = s.changed.clone();
    let token = s.begin();
    let work = token.clone();
    let stamp = doc.stamp;
    let color = a.color.clone();
    let path = path.to_owned();
    let file = path.clone();
    // 本地按戳复核；在线页仅借用原会话缓存，失效时保持上一画面。
    let encoded = if stamp.is_none() {
        p.network.as_mut().and_then(|n| n.cached(&path))
    } else {
        None
    };
    // 稍作合并，避免快速扫过一组眼睛时同时分配多张全尺寸合成图。
    cx.spawn(async move |_, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(32))
            .await;
        if token.strong_count() == 0 {
            return;
        }
        let result = cx
            .background_spawn(async move {
                let active = || work.strong_count() > 0;
                let staged = if stamp.is_none() {
                    Some(gallery::Request::stage(&encoded?).ok()?)
                } else {
                    None
                };
                let input = staged.as_ref().map_or(file.as_path(), |page| &*page.file);
                let valid =
                    || active() && (staged.is_some() || SourceStamp::read(input).ok() == stamp);
                if !valid() {
                    return None;
                }
                let mut result =
                    asakoview_image::render_psd_layers(input, &changes, &active).ok()?;
                if !valid() {
                    return None;
                }
                color.convert(&mut result.image, &active).ok()?;
                let pixels = orientation.apply(result.image);
                Some((
                    raster::Composite::build(pixels, active)?,
                    result.approximate,
                ))
            })
            .await;
        cx.update(|cx| {
            if token.strong_count() == 0 {
                return;
            }
            let Some(e) = state(cx).sessions.get_mut(&id) else {
                return;
            };
            let owner = e.owner;
            let Some(p) = e.picture_mut() else { return };
            let Some(doc) = p.assets.get_mut(&path).and_then(|a| a.psd.as_mut()) else {
                return;
            };
            doc.visibility.ticket = None;
            if let Some((next, approximate)) = result {
                doc.visibility.approximate = approximate;
                if let Some(mut old) = doc.preview.replace(next.into_asset()) {
                    old.discard(cx, true);
                }
            } else {
                doc.visibility.failed = true;
            }
            cx.notify(owner);
        });
    })
    .detach();
    cx.notify();
}
fn blend(mode: PsdBlendMode) -> &'static str {
    use PsdBlendMode::*;
    match mode {
        Normal => tr("正常"),
        PassThrough => tr("穿透"),
        Multiply => tr("正片叠底"),
        Screen => tr("滤色"),
        Overlay => tr("叠加"),
        Darken => tr("变暗"),
        Lighten => tr("变亮"),
        ColorDodge => tr("颜色减淡"),
        ColorBurn => tr("颜色加深"),
        SoftLight => tr("柔光"),
        HardLight => tr("强光"),
        Difference => tr("差值"),
        Exclusion => tr("排除"),
        Other(_) => tr("其他混合模式"),
    }
}
fn layer_row(id: TabId, path: &Path, doc: &Document, index: usize, cx: &Cx) -> Div {
    let t = theme(cx);
    let i = doc.rows[index];
    let l = &doc.tree.as_ref().unwrap().layers[i];
    let visible = doc.visibility.shown(l.id, l.visible);
    let group = l.kind == Kind::GroupStart;
    let glyph = if visible { "eye" } else { "eye-off" };
    let target = path.to_owned();
    let name = if l.name.is_empty() {
        format!("#{}", l.id)
    } else {
        l.name.clone()
    };
    let mut line = row()
        .h(px(50.))
        .w_full()
        .pl(px(5.))
        .pr_2()
        .gap_1()
        .child(
            row()
                .id(("eye", i))
                .size(px(28.))
                .flex_none()
                .justify_center()
                .cursor_pointer()
                .text_color(if visible { t.accent } else { t.muted })
                .rounded_md()
                .hover(move |s| s.bg(t.soft))
                .child(icon(glyph, 18.))
                .on_click(
                    cx.listener(move |_, _, _, cx| change(id, &target, Action::Toggle(i), cx)),
                ),
        )
        .child(div().w(px(l.depth.min(7) as f32 * 11.)).flex_none());
    if group {
        let key = l.id;
        let path = path.to_owned();
        line = line.child(
            row()
                .id(("fold", i))
                .size(px(21.))
                .cursor_pointer()
                .justify_center()
                .child(icon(
                    if doc.visibility.collapsed.contains(&key) {
                        "next"
                    } else {
                        "down"
                    },
                    13.,
                ))
                .on_click(cx.listener(move |_, _, _, cx| change(id, &path, Action::Fold(key), cx))),
        );
    }
    line.child(
        col()
            .flex_1()
            .min_w_0()
            .gap(px(1.))
            .text_color(if visible { t.ink } else { t.muted })
            .child(
                div()
                    .id(("layer-name", i))
                    .truncate()
                    .when(group, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(name.clone())
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(name.clone())).into()),
            )
            .child(
                div()
                    .truncate()
                    .text_size(ui_size(11.))
                    .text_color(t.muted)
                    .child(format!(
                        "{} · {}%",
                        blend(l.blend_mode),
                        (u32::from(l.opacity) * 100 + 127) / 255
                    )),
            ),
    )
}
impl WorkspaceWindow {
    pub(super) fn layer_panel(&self, id: TabId, width: f32, cx: &Cx) -> Option<Div> {
        if width <= 0. {
            return None;
        }
        let p = pic(cx, id);
        let t = theme(cx);
        let mut panel = col()
            .w(px(width))
            .h_full()
            .flex_none()
            .overflow_hidden()
            .bg(t.elevated)
            .border_l_1()
            .border_color(t.line)
            .opacity(p.layers.reveal.value());
        let Some((slot, path, doc)) = p
            .layered()
            .find(|(i, _, _)| *i == p.layers.page)
            .or_else(|| p.layered().next())
        else {
            return Some(panel);
        };
        // 合成中只改变标题文字，不挤动列表；连续点眼睛时行位置始终不变。
        let working = doc.visibility.ticket.is_some();
        let mut header = col().gap_1().px_2().py_2().flex_none().child(
            row()
                .justify_between()
                .child(row().gap_2().child(icon("layers", 17.)).child(if working {
                    tr("正在合成图层…")
                } else {
                    tr("图层")
                }))
                .child(
                    row()
                        .id(("close-layer", id))
                        .map(|b| {
                            #[cfg(all(test, windows))]
                            let b = book_position::probe(b, book_position::Probe::LayersClose);
                            b
                        })
                        .size(px(25.))
                        .justify_center()
                        .cursor_pointer()
                        .rounded_md()
                        .hover(move |s| s.bg(t.soft))
                        .child(icon("close", 14.))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            // 面板内的关闭与工具栏同属手动选择；无图层时的自动隐藏不经过这里。
                            pic_mut(cx, id).layers.open = false;
                            v.remember_panel("pictures.layers_open", false, cx);
                            cx.notify();
                        })),
                ),
        );
        if p.layered().count() > 1 {
            let mut pages = row().gap_1();
            for (i, _, _) in p.layered() {
                pages = pages.child(
                    controls::chip(
                        format!("layer-page-{i}"),
                        trf!("第 {} 页", p.index + i + 1),
                        slot == i,
                        t,
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        pic_mut(cx, id).layers.page = i;
                        cx.notify();
                    })),
                );
            }
            header = header.child(pages);
        }
        let mut actions = row().flex_wrap().gap_1();
        for (key, label, action) in [
            ("all", tr("全部显示"), Action::ShowAll),
            ("original", tr("恢复原合成图"), Action::Original),
        ] {
            let target = path.clone();
            actions = actions.child(
                controls::chip(
                    key,
                    label,
                    matches!(action, Action::Original) && doc.preview.is_some(),
                    t,
                )
                .on_click(cx.listener(move |_, _, _, cx| change(id, &target, action, cx))),
            );
        }
        header = header.child(actions);
        let state = &doc.visibility;
        let hint = if state.failed {
            Some(tr("无法合成这些图层，已保留上一画面"))
        } else if state.approximate {
            Some(tr("当前为动态合成预览，部分高级特效可切回原合成图"))
        } else {
            None
        };
        if let Some(text) = hint {
            header = header.child(
                div()
                    .rounded_md()
                    .bg(t.soft)
                    .p_2()
                    .text_color(t.muted)
                    .text_size(ui_size(12.))
                    .child(text),
            );
        }
        let target = path.clone();
        let list = gpui::uniform_list(
            ("psd-rows", id),
            doc.rows.len(),
            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                let Some(doc) = pic(cx, id)
                    .assets
                    .get(&target)
                    .and_then(|a| a.psd.as_deref())
                else {
                    return Vec::new();
                };
                range
                    .filter(|i| *i < doc.rows.len())
                    .map(|i| layer_row(id, &target, doc, i, cx))
                    .collect()
            }),
        )
        .flex_1()
        .min_h_0();
        panel = panel.child(
            col()
                .w(px(width.max(186.)))
                .h_full()
                .child(header)
                .child(div().h(px(1.)).bg(t.line))
                .child(list),
        );
        Some(panel)
    }
}

#[test]
fn visibility_restores_original_and_cancels_stale_jobs() {
    let mut s = Visibility::default();
    s.toggle(4, false);
    s.toggle(5, true);
    assert!(s.shown(4, false) && !s.shown(5, true));
    let first = s.begin();
    s.toggle(4, false);
    assert!(!s.shown(4, false));
    let next = s.begin();
    assert!(first.upgrade().is_none() && next.upgrade().is_some());
    s.approximate = true;
    s.restore();
    assert!(s.shown(5, true) && !s.approximate && next.upgrade().is_none());
}
