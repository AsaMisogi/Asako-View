//! 图片会话只持有一份只读源。历史保存图层文档，指针手势/文字使用临时文档，
//! 视口瓦片独立调度；切标签、拆窗后回调仍按 TabId 与票据找到原先的工作区。
use super::*;
use anyhow::{Context as _, Result, ensure};
use asakoview_image::edit::{self as engine, Dimensions, Encoding, Format, SourceStamp};
use image::RgbaImage;
use std::sync::atomic::{AtomicU64, Ordering};

mod batch;
mod gestures;
mod ink;
mod input_frame;
mod marquee;
mod picker;
mod text_frame;
mod transform;
use engine::{MaskOp, PixelSelection};
use marquee::Marquee;
use transform::TransformPreview;
mod inspector;
mod objects;
mod panels;
mod params;
mod tiles;
use engine::{
    EraseTarget, LiveEffectStroke, LiveErase, compose,
    doc::{
        Adjustment, EditDocument, EditHistory, EditSource, Effect, EffectMask, Filter, Layer,
        LayerId, LayerKind, Shape, ShapeKind,
    },
    geometry::{self, CanvasFill, Composition, CropAspect, Point as XY, Rect as Area},
    selection::{FloatingSelection, Sample, Selection},
    typography::{Alignment, TextObject},
};
use gestures::Gesture;
use params::{FieldKind, Options, Param};
use ui::{Action, Panel};
mod output;
mod queue;
mod queue_ui;
use batch::Batch;
pub(crate) use batch::NameField;
#[cfg(all(test, windows))]
mod native_tests;
mod stage;
mod text;
mod ui;
pub(crate) use output::EditRequest;
use output::Progress;
use stage::Stage;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum Tool {
    #[default]
    Move,
    Marquee,
    Crop,
    Pen,
    Eraser,
    Shape,
    Text,
    Effect,
    Picker,
    Adjust,
}

/// 对照也通过同一个相机、同一个分块渲染器，成片不做第二次缩小。
struct Comparison {
    source: EditSource,
    bytes: Option<u64>,
}

struct Preview {
    source: SourceStamp,
    path: PathBuf,
    full: EditSource,
    texture: Option<Image>,
}

fn rgba_from_texture(image: &Image) -> Option<RgbaImage> {
    let size = image.size(0);
    let mut bytes = image.as_bytes(0)?.to_vec();
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    RgbaImage::from_raw(size.width.into(), size.height.into(), bytes)
}

/// 一次读取同时取得首屏纹理和无损底图。普通图仅保留最小层与 scale=1，
/// 分块源拿到概览后立即停下，不把 overview_scale 错当作原像素。
fn decode_preview(path: PathBuf, mut publish: impl FnMut(Overview)) -> Result<Preview> {
    let source = SourceStamp::read(&path)?;
    let mut texture = None;
    let full = read_source(&path, source, |level| {
        let image = raster::texture_from_rgba(&level.pixels);
        publish(((level.width, level.height), image.clone()));
        texture = Some(image);
    })?;
    Ok(Preview {
        source,
        path,
        full,
        texture,
    })
}

/// 编辑首屏与未曾打开的批量输出行都允许金字塔原件；导出行不为概览分配 GPU 纹理。
fn read_source(
    path: &Path,
    source: SourceStamp,
    first: impl FnOnce(&asakoview_image::Level),
) -> Result<EditSource> {
    let mut first = Some(first);
    let mut full = None;
    asakoview_image::load_for_display(
        path,
        || true,
        false,
        |_, _| Ok(()),
        |level, _| {
            if let Some(publish) = first.take() {
                publish(&level);
            }
            if let Some(p) = level.pyramid {
                full = Some(p.into());
            } else if level.scale == 1 {
                full = Some(level.pixels.into());
            }
            full.is_none()
        },
    )?;
    ensure!(
        SourceStamp::read(&path)? == source,
        tr("图片已被其他程序更改，请重新打开")
    );
    full.context(tr("没有可用的预览画面"))
}

/// 冷启动只预取外部编辑命令的第一张图。与窗口创建、配置读取并行，仍使用
/// 看图器的解码配额；标签接手同一个任务，不再读第二遍。普通看图不走此入口。
// 只允许投递首张纹理，既不积压中间 mip，也绝不把概览拿去编辑或输出。
type Overview = (Dimensions, Image);
struct FirstPreview(
    PathBuf,
    gpui::Task<Result<Preview>>,
    async_channel::Receiver<Overview>,
);
impl gpui::Global for FirstPreview {}

pub(crate) fn prepare_edit(path: &Path, cx: &mut App) {
    let source = path.to_owned();
    let (tx, rx) = async_channel::bounded(1);
    let task = cx.background_spawn(async move {
        let _slot = raster::permit().await;
        decode_preview(source, |o| {
            let _ = tx.try_send(o);
        })
    });
    cx.set_global(FirstPreview(path.to_owned(), task, rx));
}

/// 编辑历史跨焦点保持不变。每个事务记录其坐标基准和来源，只有同一文件可以
/// 使用本地贴图。查看其它行不回写样板，否则反复切图会积累取整误差。
#[derive(Clone, Default)]
struct History {
    stack: Option<EditHistory>,
    origins: HashMap<u64, Origin>,
}
#[derive(Clone)]
struct Origin {
    path: PathBuf,
    stamp: SourceStamp,
    // 只有切换了编辑基准且旧样板确有本地内容时才保存一次 Arc 快照。
    local: Arc<HashMap<PathBuf, (SourceStamp, EditDocument, usize)>>,
    count: usize,
    // 只有移动选区产生前后范围快照；跨图撤销不能把另一个来源的蒙版带回来。
    moved: Option<(PixelSelection, PixelSelection)>,
}
impl Origin {
    fn new(p: &Preview) -> Self {
        Self {
            path: file_key(&p.path),
            stamp: p.source,
            local: Arc::default(),
            count: 0,
            moved: None,
        }
    }
    fn count(&self) -> usize {
        self.count + self.local.values().map(|(_, _, n)| *n).sum::<usize>()
    }
}
impl History {
    fn depth(&self) -> usize {
        self.stack.as_ref().map_or(0, EditHistory::depth)
    }
    fn dirty(&self) -> bool {
        self.stack.as_ref().is_some_and(EditHistory::is_dirty)
    }
    fn snapshot(&self) -> Option<(EditDocument, Origin)> {
        let h = self.stack.as_ref()?;
        Some((
            h.document().clone(),
            self.origins.get(&h.revision())?.clone(),
        ))
    }
}
fn initial(source: &EditSource) -> EditDocument {
    EditDocument::from_layers(source, [Layer::new(tr("背景"), LayerKind::Background)])
}
fn project_sample(
    sample: Option<&(EditDocument, Origin)>,
    path: &Path,
    stamp: SourceStamp,
    source: &EditSource,
) -> Result<(EditDocument, usize)> {
    let Some((doc, origin)) = sample else {
        return Ok((initial(source), 0));
    };
    let key = file_key(path);
    if origin.path == key && origin.stamp == stamp && doc.dimensions() == source.dimensions() {
        // 单张模式的快照不为每笔扫描配方。转入批量后，首次显示样板也要提示本地内容。
        return Ok((
            doc.clone(),
            origin.count().max(doc.to_batch_recipe().skipped.len()),
        ));
    }
    let mut result = doc
        .to_batch_recipe()
        .apply_to_target(source, source.dimensions())?;
    if let Some((old, local, _)) = origin.local.get(&key)
        && *old == stamp
    {
        result.document.restore_local_edits(local)?;
    }
    Ok((result.document, origin.count().max(result.skipped.len())))
}
#[derive(Default)]
pub struct Editor {
    // 独立编辑的原图不属于阅读会话，退出时不要用它替换上次正在阅读的文档。
    pub(crate) detached: bool,
    // SVG 文本转入编辑器时只给独立快照；快照随编辑窗口销毁，源路径从不进入写盘计划。
    snapshot: Option<(tempfile::TempDir, PathBuf)>,
    // 0 表示浏览中；后台任务通过唯一修订号识别已关闭、取消或重新进入的会话。
    revision: u64,
    preview: Option<Preview>,
    overview: Option<Overview>,
    history: History,
    rendering: bool,
    progress: Option<Progress>,
    confirming: bool,
    batch: Option<Box<Batch>>,
    // 对比只切换画布，不改变历史或实际输出。
    comparison: Option<Comparison>,
    notice: String,
    stage: Stage,
    tool: Tool,
    base: Option<EditDocument>,
    draft: Option<EditDocument>,
    tiles: tiles::Cache,
    skipped: usize,
    gesture: Option<Gesture>,
    selection: Option<PixelSelection>,
    polygon: marquee::Polygon,
    mask_view: marquee::MaskView,
    selection_epoch: u64,
    unlock_move: bool,
    input_frame: input_frame::InputFrame,
    motion: Option<TransformPreview>,
    picker: Option<picker::Session>,
    sampled: Option<[u8; 4]>,
    render_info: objects::RenderInfo,
    floating: Option<FloatingSelection>,
    crop: Option<Composition>,
    effect: Option<Selection>,
    panel: Panel,
    collapsed: bool,
    dial_open: bool,
    dial: std::rc::Rc<rotate_dial::FloatingDial>,
    options: Options,
    field_kind: Option<FieldKind>,
    slider: Option<Param>,
    nearest: bool,
    // 空格按住用于平移；批量列表仍保留轻按空格切换勾选。
    batch_space: Option<(usize, bool)>,
    trim_preference: Option<bool>,
    inspector_scroll: gpui::ScrollHandle,
    format: Format,
    quality: u8,
    lossless: bool,
    text: Option<Box<text::Draft>>,
}

fn next_revision() -> u64 {
    static REVISION: AtomicU64 = AtomicU64::new(1);
    REVISION.fetch_add(1, Ordering::Relaxed)
}

impl Editor {
    /// 单图和批处理各有初值。新队列复制样板编辑内容，但不复制单图侧栏状态。
    pub(super) fn init_sidebar(&mut self, c: &PicturePrefs) {
        self.collapsed = if self.is_batch() {
            c.batch_sidebar_folded
        } else {
            c.editor_sidebar_folded
        };
    }
    fn fresh() -> Self {
        Self {
            quality: 85,
            nearest: true,
            ..Default::default()
        }
    }

    pub(crate) fn mode_label(&self) -> Option<&'static str> {
        self.active().then(|| {
            if self.batch.is_some() {
                tr("批量编辑")
            } else {
                tr("图片编辑")
            }
        })
    }

    /// 进行中/已完成的队列保留原专用停止或重试按钮，不再给出第二个“开始导出”。
    pub(crate) fn batch_export_label(&self) -> Option<&'static str> {
        let b = self.batch.as_ref()?;
        (!b.finished && b.plan.is_none() && b.ready > 0).then(|| {
            if b.options.overwrite {
                tr("覆盖原图…")
            } else {
                tr("开始批量导出")
            }
        })
    }
    pub(crate) fn is_batch(&self) -> bool {
        self.batch.is_some()
    }
    /// 队列里非焦点行也可能正等待覆盖原图；其它窗口不能在这时回收它。
    pub(super) fn uses_batch_path(&self, key: &Path) -> bool {
        self.batch
            .as_ref()
            .is_some_and(|b| b.items.iter().any(|i| file_key(&i.path) == key))
    }
    /// 独立 SVG 快照不是用户文件。批处理允许改当前行，但不能在导出、
    /// 预览替换或覆盖已部分提交时让旧计划与新路径交错。
    pub(crate) fn rename_path(&self, fallback: &Path) -> Option<PathBuf> {
        if self.snapshot.is_some() {
            return None;
        }
        Some(
            self.batch
                .as_ref()
                .and_then(|b| b.current())
                .map_or(fallback, |i| &i.path)
                .into(),
        )
    }
    pub(super) fn rename_locked(&self) -> bool {
        self.busy()
            || self.snapshot.is_some()
            || self.comparison.is_some()
            || self.locked()
            || self.text.is_some()
    }
    pub fn active(&self) -> bool {
        self.revision != 0
    }
    /// 隐藏窗口测试也等实际后台预览和文件规划完成，不能靠固定延时猜测。
    #[cfg(feature = "smoke")]
    pub(crate) fn smoke_batch(&self) -> Option<(usize, usize)> {
        let b = self.batch.as_ref()?;
        (!self.busy() && b.plan.is_none()).then_some((b.count, b.items.len()))
    }
    #[cfg(feature = "smoke")]
    pub(crate) fn smoke_shares_source(&self, viewer: &Picture) -> Option<bool> {
        let original = raster::share_preview(viewer, &viewer.path)?.original?;
        Some(match (original, &self.preview.as_ref()?.full) {
            (EditSource::Pixels(a), EditSource::Pixels(b)) => Arc::ptr_eq(&a, b),
            (EditSource::Pyramid(a), EditSource::Pyramid(b)) => Arc::ptr_eq(&a, b),
            _ => false,
        })
    }
    #[cfg(feature = "smoke")]
    pub(crate) fn smoke_center(&self) -> Point<Pixels> {
        self.stage.frame.center()
    }
    #[cfg(feature = "smoke")]
    pub(crate) fn smoke_crop_draft(&self) -> bool {
        self.crop.is_some_and(|c| c.crop.is_some()) && self.history.depth() == 0
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub(crate) fn unfinished_batch(&self) -> bool {
        self.batch.as_ref().is_some_and(|b| b.incomplete)
    }
    pub fn dirty(&self) -> bool {
        self.unfinished_batch() || self.history.dirty() || self.has_changes()
    }
    fn finish_export(&mut self, current_saved: bool) {
        // 样板是否保存和整批是否完成是两件事；停止甚至可能发生在第一张之前。
        let complete = self.batch.as_mut().is_some_and(|b| {
            b.finished = true;
            b.incomplete = b.written < b.count;
            !b.incomplete
        });
        if current_saved || complete {
            if let Some(h) = &mut self.history.stack {
                h.mark_saved();
            }
        }
    }
    pub fn busy(&self) -> bool {
        self.progress.is_some()
            || self.rendering
            || self.confirming
            || self.motion.as_ref().is_some_and(|m| m.released)
            || matches!(&self.gesture,Some(Gesture::QueuedInk(q)) if q.up)
    }
    pub fn release(&mut self, w: Option<&mut Window>, cx: &mut App) {
        if let Some(b) = self.batch.as_mut() {
            b.dispose(cx);
        }
        std::mem::take(&mut self.tiles).release(cx);
        self.mask_view.release(cx);
        if let Some(image) = self
            .preview
            .take()
            .and_then(|p| p.texture)
            .or_else(|| self.overview.take().map(|o| o.1))
        {
            cx.drop_image(image, w);
        }
        *self = Self::default();
    }
    pub(crate) fn typing(&self) -> bool {
        self.text.is_some()
    }
    fn doc(&self) -> Option<&EditDocument> {
        self.draft.as_ref().or(self.base.as_ref())
    }
    fn size(&self) -> Option<Dimensions> {
        if let Some(c) = &self.comparison {
            return Some(c.source.dimensions());
        }
        let d = self.doc()?;
        Some(
            self.crop
                .unwrap_or(d.composition)
                .transform(d.dimensions())
                .ok()?
                .output_size,
        )
    }
    /// 导出只读历史快照。绝不调用 finish_export，也不让未应用的浮层悄悄消失。
    pub(crate) fn export_snapshot(&self) -> Result<(PathBuf, EditDocument, EditSource)> {
        ensure!(
            !self.busy() && !self.pending_edit() && !self.original(),
            tr("请先应用当前编辑并等待预览完成")
        );
        let p = self
            .preview
            .as_ref()
            .context(tr("请先应用当前编辑并等待预览完成"))?;
        let (doc, _) =
            project_sample(self.history.snapshot().as_ref(), &p.path, p.source, &p.full)?;
        Ok((p.path.clone(), doc, p.full.clone()))
    }
    fn pending_edit(&self) -> bool {
        self.crop.is_some()
            || !self.polygon.points.is_empty()
            || self.motion.is_some()
            || self.text.is_some()
            || self.effect.is_some()
            || self.floating.is_some()
            || self.gesture.is_some()
            || self.slider.is_some()
    }
    fn has_changes(&self) -> bool {
        self.motion.is_some()
            || matches!(self.gesture, Some(Gesture::QueuedInk(_)))
            || self.text.as_ref().is_some_and(|d| d.changed())
            || self.effect.is_some()
            || self.floating.as_ref().is_some_and(|f| f.delta != (0, 0))
            || self
                .crop
                .is_some_and(|c| self.base.as_ref().is_some_and(|b| b.composition != c))
            || (self.gesture.is_some() || self.slider.is_some()) && self.draft.is_some()
    }
    fn editable(&self) -> bool {
        !self.busy() && !self.locked() && self.comparison.is_none() && self.base.is_some()
    }
    fn commit(&mut self, doc: EditDocument) -> Result<()> {
        ensure!(self.editable(), tr("请先完成当前操作"));
        doc.composition.transform(doc.dimensions())?;
        let preview = self.preview.as_ref().unwrap();
        let mut origin = Origin::new(preview);
        if self.is_batch() {
            if let Some((old, previous)) = self.history.snapshot() {
                origin.local = previous.local;
                if origin.path != previous.path {
                    // 单张转入的历史尚未统计过本地标记；即使先切另一张再动笔也不能丢失它们。
                    let count = previous.count.max(old.to_batch_recipe().skipped.len());
                    if count != 0 {
                        Arc::make_mut(&mut origin.local)
                            .insert(previous.path, (previous.stamp, old, count));
                    }
                    if origin.local.contains_key(&origin.path) {
                        Arc::make_mut(&mut origin.local).remove(&origin.path);
                    }
                }
            }
            origin.count = doc.to_batch_recipe().skipped.len();
            self.skipped = origin.count();
        }
        let h = self.history.stack.as_mut().unwrap();
        if h.can_redo() {
            // 撤销后分叉，旧分支不再拥有局部贴图。
            self.history.origins.retain(|&r, _| r <= h.revision());
        }
        h.transaction(|d| {
            *d = doc.clone();
            Ok(())
        })?;
        self.history.origins.insert(h.revision(), origin);
        self.base = Some(doc);
        self.unlock_move = false;
        self.revision = next_revision();
        self.notice.clear();
        self.draft = None;
        Ok(())
    }
    fn commit_pixels(&mut self, d: EditDocument, after: PixelSelection) -> Result<()> {
        let before = self.selection.clone().context(tr("请先框选"))?;
        self.commit(d)?;
        let rev = self.history.stack.as_ref().unwrap().revision();
        self.history.origins.get_mut(&rev).unwrap().moved = Some((before, after.clone()));
        self.set_selection(Some(after));
        Ok(())
    }
    fn change(&mut self, f: impl FnOnce(&mut EditDocument) -> Result<()>) -> Result<()> {
        let mut d = self.base.clone().context(tr("正在准备预览…"))?;
        f(&mut d)?;
        self.tiles.changed(self.base.as_ref(), &d);
        self.commit(d)
    }
    fn undo(&mut self, redo: bool) -> Result<()> {
        if !self.editable() {
            return Ok(());
        }
        let h = self.history.stack.as_mut().unwrap();
        let from = h.revision();
        if !(if redo { h.redo() } else { h.undo() }) {
            return Ok(());
        }
        let p = self.preview.as_ref().unwrap();
        let (doc, n) = if self.is_batch() {
            match project_sample(self.history.snapshot().as_ref(), &p.path, p.source, &p.full) {
                Ok(result) => result,
                Err(err) => {
                    // 配方投影失败则恢复游标，让保存检查、画面与下次撤销仍指向同一版本。
                    let h = self.history.stack.as_mut().unwrap();
                    if redo {
                        h.undo();
                    } else {
                        h.redo();
                    }
                    return Err(err);
                }
            }
        } else {
            (self.history.stack.as_ref().unwrap().document().clone(), 0)
        };
        let step = if redo {
            self.history.stack.as_ref().unwrap().revision()
        } else {
            from
        };
        if let Some(origin) = self.history.origins.get(&step)
            && let Some((before, after)) = &origin.moved
            && origin.stamp == p.source
            && origin.path == file_key(&p.path)
        {
            self.set_selection(Some(if redo { after } else { before }.clone()));
        }
        self.tiles.changed(self.base.as_ref(), &doc);
        self.base = Some(doc);
        self.unlock_move = false;
        self.sync_object();
        self.skipped = n;
        self.revision = next_revision();
        self.notice.clear();
        Ok(())
    }
    fn original(&self) -> bool {
        self.comparison.as_ref().is_some_and(|c| c.bytes.is_none())
    }
    fn locked(&self) -> bool {
        self.batch.as_ref().is_some_and(|b| b.locked())
    }
}

fn encoding(format: Format, quality: u8, lossless: bool) -> Encoding {
    let lossy = format == Format::Jpeg || (format == Format::WebP && !lossless);
    Encoding {
        format,
        quality: lossy.then_some(quality),
    }
}

fn pending(cx: &mut App, id: TabId, revision: u64) -> Option<&mut Editor> {
    let editor = &mut state(cx).sessions.get_mut(&id)?.picture_mut()?.editor;
    (editor.revision == revision).then_some(editor)
}

impl WorkspaceWindow {
    pub(crate) fn start_picture_edit(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        if pic(cx, id).editor.active() {
            return;
        }
        self.modal = Modal::None;
        self.drag = None;
        pic_mut(cx, id).slides.stop();
        let candidate = raster::take_preview(pic_mut(cx, id));
        // 纹理已交接，让浏览原图和瓦片先释放，再在后台核对原件。
        raster::clear(id, cx);
        let mut editor = Editor::fresh();
        editor.init_sidebar(&prefs(cx).pictures);
        pic_mut(cx, id).editor = editor;
        self.load_edit_preview(id, candidate, cx);
        w.set_window_title(&tab(cx, id).window_title());
    }

    /// 切换队列焦点只替换预览，在新图上按相同顺序重放操作。覆盖完成后读回的是
    /// 实际结果，不能再次裁剪。修订号让已经离开该标签的任务安全丢弃结果。
    fn load_edit_preview(
        &self,
        id: TabId,
        candidate: Option<raster::EditHandoff>,
        cx: &mut Context<Self>,
    ) {
        #[cfg(feature = "smoke")]
        let started = app(cx).isolated().then(Instant::now);

        let p = pic_mut(cx, id);
        let e = &mut p.editor;
        let focused = e.batch.as_ref().and_then(|b| b.current());
        let path = focused.map_or(&p.path, |i| &i.path).clone();
        // 仅托盘空队列没有样板。加入第一张后它成为「返回看图」的目标。
        if p.path.as_os_str().is_empty() && !path.as_os_str().is_empty() {
            p.path = path.clone();
            p.files = Arc::new(vec![path.clone()]);
        }
        let written = e.locked() && focused.is_some_and(|i| i.saved());
        let sample = (!written).then(|| e.history.snapshot()).flatten();
        let revision = next_revision();
        e.revision = revision;
        e.rendering = !path.as_os_str().is_empty();
        e.stage = Stage::default();
        e.base = None;
        e.abort();
        e.set_selection(None);
        let mut mask = std::mem::take(&mut e.mask_view);
        e.comparison = None;
        let old = e
            .preview
            .take()
            .and_then(|p| p.texture)
            .or_else(|| e.overview.take().map(|o| o.1));
        let tiles = std::mem::take(&mut e.tiles);
        tiles.release(cx);
        mask.release(cx);
        if let Some(old) = old {
            cx.drop_image(old, None);
        }
        cx.notify();
        if path.as_os_str().is_empty() {
            return;
        }
        let (tx, rx) = async_channel::bounded(1);
        let (first, rx) = if candidate.is_none()
            && cx.try_global::<FirstPreview>().is_some_and(|p| p.0 == path)
        {
            let FirstPreview(_, task, early) = cx.remove_global::<FirstPreview>();
            (Some(task), early)
        } else {
            (None, rx)
        };
        let work = cx.background_spawn(async move {
            let mut stale = None;
            let mut loaded = None;
            if let Some(c) = candidate {
                if asakoview_image::unchanged_still(&path, c.stamp).unwrap_or(false)
                    && let Some(full) = c
                        .original
                        .or_else(|| rgba_from_texture(c.texture.as_ref()?).map(Into::into))
                {
                    loaded = Some(Preview {
                        path: path.clone(),
                        source: c.stamp,
                        full,
                        texture: if c.borrowed {
                            // 两个窗口的图集释放互不干扰；只复制小概览的 BGRA，不复制原始 Arc。
                            c.texture.and_then(|image| {
                                let size = image.size(0);
                                RgbaImage::from_raw(
                                    size.width.into(),
                                    size.height.into(),
                                    image.as_bytes(0)?.to_vec(),
                                )
                                .map(raster::bgra_texture)
                            })
                        } else {
                            c.texture
                        },
                    });
                } else if !c.borrowed {
                    stale = c.texture;
                }
            }
            #[cfg(feature = "smoke")]
            let transfer = loaded.is_some();
            let result = if let Some(p) = loaded {
                Ok(p)
            } else if let Some(task) = first {
                task.await
            } else {
                let _slot = raster::permit().await;
                decode_preview(path, |o| {
                    let _ = tx.try_send(o);
                })
            };
            drop(tx);
            let result = result.and_then(|p| {
                let (doc, n) = project_sample(sample.as_ref(), &p.path, p.source, &p.full)?;
                Ok((p, doc, n))
            });
            (
                result,
                stale,
                #[cfg(feature = "smoke")]
                transfer,
            )
        });
        cx.spawn(async move |_, cx| {
            // 先展示原片首屏；版本戳、全分辨率源和配方投影都就绪后才交给编辑工具。
            // 已交接的看图源没有中间级，工作结束即释放发送端。
            if let Ok(overview) = rx.recv().await {
                cx.update(|cx| {
                    if let Some(e) = pending(cx, id, revision) {
                        e.overview = Some(overview);
                        cx.refresh_windows();
                    }
                });
            }
            let completed = work.await;
            #[cfg(feature = "smoke")]
            let transfer = completed.2;
            let (result, stale) = (completed.0, completed.1);
            cx.update(|cx| {
                #[cfg(feature = "smoke")]
                if let Some(started) = started
                    && result.is_ok()
                {
                    println!(
                        "进入图片编辑 · {} · {:.2} ms",
                        if transfer {
                            "复用已解码原图"
                        } else {
                            "原件解码"
                        },
                        started.elapsed().as_secs_f64() * 1000.
                    );
                }
                if let Some(image) = stale {
                    cx.drop_image(image, None);
                }
                let Some(e) = pending(cx, id, revision) else {
                    if let Ok((p, _, _)) = result
                        && let Some(tex) = p.texture
                    {
                        cx.drop_image(tex, None);
                    }
                    return;
                };
                e.rendering = false;
                let early = e.overview.take();
                match result {
                    Ok((preview, doc, n)) => {
                        if let Some(b) = e.batch.as_mut()
                            && let Some(index) = b.focus
                        {
                            let item = &mut b.items[index];
                            if !written
                                && item.checked
                                && *item.stamp.get_or_insert(preview.source) != preview.source
                            {
                                if item.target.is_ok() {
                                    b.ready = b.ready.saturating_sub(1);
                                }
                                item.target = Err(tr("图片已被其他程序更改，请重新打开").into());
                            }
                        }
                        if e.history.stack.is_none() {
                            e.history.origins.insert(0, Origin::new(&preview));
                            e.history.stack = Some(EditHistory::new(doc.clone()));
                        }
                        e.skipped = n;
                        e.base = Some(doc);
                        e.sync_object();
                        e.preview = Some(preview);
                    }
                    Err(err) => {
                        let err = diagnostics::reason(&err);
                        e.notice = trf!("无法编辑：{err:#}", [err]);
                        if let Some((_, image)) = early {
                            cx.drop_image(image, None);
                        }
                    }
                }
                cx.refresh_windows();
            });
        })
        .detach();
    }

    fn finish_editor(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        if pic(cx, id).path.as_os_str().is_empty() {
            self.close_plan(save::Target::Tabs(vec![id]), w, cx);
            return;
        }
        std::mem::take(&mut pic_mut(cx, id).editor).release(Some(w), cx);
        if self.nav.reading() == Some(id) {
            w.set_window_title(&tab(cx, id).window_title());
        }
        self.refresh_folder(id, w, cx);
        cx.notify();
    }

    fn leave_editor(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        let e = &pic(cx, id).editor;
        if e.busy() {
            return;
        }
        self.modal = Modal::None;
        if !e.dirty() {
            self.finish_editor(id, w, cx);
            return;
        }
        let revision = e.revision;
        let answer = w.prompt(
            gpui::PromptLevel::Warning,
            tr("丢弃尚未导出的图片编辑？"),
            Some(if e.unfinished_batch() {
                tr("批量导出尚未完成。已成功的文件会保留，可返回重试未完成项。")
            } else if e.locked() {
                tr("已覆盖的原图不会还原。")
            } else {
                tr("原图不会改变。要保留修改，请先导出副本。")
            }),
            &[tr("继续编辑"), tr("丢弃编辑")],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            if answer.await == Ok(1) {
                let _ = this.update_in(cx, |this, w, cx| {
                    if pending(cx, id, revision).is_some_and(|e| !e.busy()) {
                        this.finish_editor(id, w, cx);
                    }
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handoff_preserves_texture_size_and_straight_alpha() {
        let pixels = RgbaImage::from_fn(13, 7, |x, y| image::Rgba([x as u8, 31, 234, y as u8]));
        assert_eq!(
            rgba_from_texture(&raster::texture(pixels.clone())).unwrap(),
            pixels
        );
    }
    #[test]
    fn partial_batch_stays_dirty_and_only_retries_unsaved_rows() {
        for overwrite in [false, true] {
            let mut e = Editor::fresh();
            let mut h = EditHistory::new(initial(&RgbaImage::new(4, 3).into()));
            h.transaction(|d| {
                d.composition.rotation_deg = 90.;
                Ok(())
            })
            .unwrap();
            e.history.stack = Some(h);
            let mut b = Batch::new(
                (0..4).map(|i| format!("{i}.png").into()).collect(),
                Path::new("0.png"),
            );
            b.options.overwrite = overwrite;
            b.items[1].checked = false;
            b.count = 3;
            b.record(0, Ok(()));
            b.record(2, Err("占用".into()));
            // 第四行尚未开始就停止。第一行即当前图，已写出不代表整批完成。
            e.batch = Some(b);
            e.finish_export(true);
            assert!(!e.history.dirty() && e.dirty());
            assert_eq!(e.locked(), overwrite);
            assert!(queue::Command::Retry.enabled(&e, false));
            assert_eq!(queue::Command::Refresh.enabled(&e, false), !overwrite);
            let b = e.batch.as_mut().unwrap();
            assert_eq!(b.pending_rows().map(|(i, _)| i).collect::<Vec<_>>(), [2, 3]);
            b.record(2, Err("仍占用".into()));
            b.record(3, Ok(()));
            e.finish_export(false);
            assert!(e.dirty());
            assert_eq!(e.locked(), overwrite);
            let b = e.batch.as_mut().unwrap();
            assert_eq!(b.pending_rows().map(|(i, _)| i).collect::<Vec<_>>(), [2]);
            b.record(2, Ok(()));
            e.finish_export(false);
            assert!(!e.dirty() && !queue::Command::Retry.enabled(&e, false));
            assert_eq!(e.locked(), overwrite);
            assert_eq!(e.batch.unwrap().written, 3);
        }
    }

    #[test]
    fn stop_before_first_export_still_prompts_without_edits() {
        let mut e = Editor::fresh();
        e.batch = Some(Batch::new(vec!["1.png".into()], Path::new("1.png")));
        e.finish_export(false);
        assert!(e.dirty() && e.unfinished_batch());
        assert!(queue::Command::Retry.enabled(&e, false));
    }
}

/// 不重新进入编辑器，保留撤销、预览与勾选状态。旧文件名的缩略图任务与输出计划一起失效。
pub(super) fn rename_queue(id: TabId, key: &Path, new: &Path, cx: &mut App) {
    let e = &mut pic_mut(cx, id).editor;
    for origin in e.history.origins.values_mut() {
        if origin.path == key {
            origin.path = file_key(new);
        }
        if origin.local.contains_key(key) {
            let map = Arc::make_mut(&mut origin.local);
            if let Some(local) = map.remove(key) {
                map.insert(file_key(new), local);
            }
        }
    }
    if let Some(p) = &mut e.preview
        && file_key(&p.path) == key
    {
        p.path = new.into();
    }
    if !e.uses_batch_path(key) {
        return;
    }
    let b = e.batch.as_mut().unwrap();
    b.loading = None;
    for item in &mut b.items {
        if file_key(&item.path) == key {
            if let Some(image) = b.thumbs.remove(&item.path) {
                b.thumbs.insert(new.to_owned(), image);
            }
            item.path = new.to_owned();
        }
    }
    batch::replan(id, cx);
}

/// 历史发生变化才撤销旧的“已完成”计划；移动指针、瓦片交付都不能重置重试清单。
fn finish(id: TabId, rev: u64, result: Result<()>, cx: &mut App) {
    let e = &mut pic_mut(cx, id).editor;
    if let Err(err) = result {
        e.notice = diagnostics::reason(&err);
    }
    if e.revision != rev && e.batch.as_ref().is_some_and(|b| b.finished) {
        batch::replan(id, cx);
    }
    cx.notify(tab(cx, id).owner);
}

#[cfg(test)]
mod document_tests {
    use super::*;
    fn preview(path: PathBuf) -> Result<Preview> {
        let mut first = None;
        let p = decode_preview(path, |(dims, _)| {
            assert!(first.replace(dims).is_none());
        })?;
        assert_eq!(first, Some(p.full.dimensions()));
        Ok(p)
    }
    fn editor(p: Preview) -> Editor {
        let mut e = Editor::fresh();
        let d = initial(&p.full);
        e.history.origins.insert(0, Origin::new(&p));
        e.history.stack = Some(EditHistory::new(d.clone()));
        e.base = Some(d);
        e.preview = Some(p);
        e.revision = next_revision();
        e
    }
    #[test]
    fn hue_shape_and_picker_are_independent_transactions() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("hue.png");
        RgbaImage::from_pixel(300, 210, image::Rgba([220, 30, 50, 255])).save(&path)?;
        let mut e = editor(preview(path)?);
        e.switch(Tool::Adjust)?;
        e.set_param(Param::Hue, -90., false)?;
        e.set_param(Param::Hue, 0., true)?;
        assert_eq!(e.history.depth(), 0);
        e.set_param(Param::Hue, 80., false)?;
        e.set_param(Param::Hue, 120., true)?;
        assert_eq!(e.history.depth(), 1);
        assert_eq!(Param::Hue.value(&e), 120.);
        e.set_param(Param::Hue, 0., true)?;
        assert_eq!(Param::Hue.value(&e), 0.);
        e.switch(Tool::Shape)?;
        let shape = e.shape((18., 25.), (110., 90.));
        e.change(|d| {
            d.insert(shape);
            Ok(())
        })?;
        assert!(e.object_rect().is_some());
        e.options.show_shape_controls = false;
        assert!(e.object_rect().is_none());
        let depth = e.history.depth();
        e.switch(Tool::Picker)?;
        let picked = [110, 155, 210, 255];
        e.set_color(picked);
        e.switch(Tool::Move)?;
        assert!(e.object_rect().is_some());
        e.switch(Tool::Shape)?;
        assert_eq!(e.options.color, picked);
        e.stage.place(
            Bounds::new(point(px(0.), px(0.)), size(px(342.), px(252.))),
            1.,
            Composition::default().transform((300, 210))?,
        );
        e.gesture = Some(Gesture::Shape((30., 50.)));
        e.drag(e.stage.project((45., 70.)), false)?;
        assert!(e.draft.is_some());
        e.drag(e.stage.project((30., 50.)), false)?;
        e.release_drag()?;
        assert!(e.draft.is_none());
        assert_eq!(e.history.depth(), depth);
        Ok(())
    }
    #[test]
    fn erase_target_and_escape_keep_the_background_safe() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("base.png");
        let color = [56, 80, 142, 255];
        RgbaImage::from_pixel(80, 64, image::Rgba(color)).save(&path)?;
        let mut e = editor(preview(path)?);
        e.change(|d| d.set_locked(d.current()?.id(), false))?;
        e.switch(Tool::Eraser)?;
        e.stage.place(
            Bounds::new(point(px(0.), px(0.)), size(px(300.), px(240.))),
            1.,
            Composition::default().transform((80, 64))?,
        );
        e.tiles.scale = 1.;
        let press = |e: &mut Editor| -> Result<()> {
            let live = LiveErase::new(
                e.base.as_ref().unwrap(),
                e.brush(),
                e.options.erase.unwrap(),
            )?;
            e.gesture = Some(Gesture::Erase(live, None));
            e.drag(e.stage.project((40., 32.)), false)
        };
        let pixel = |e: &Editor| {
            engine::sample_pixel(
                e.doc().unwrap(),
                &e.preview.as_ref().unwrap().full,
                40,
                32,
                true,
            )
            .unwrap()
        };
        let before = e.history.depth();
        press(&mut e)?;
        e.release_drag()?;
        assert_eq!(pixel(&e), color);
        assert_eq!(e.history.depth(), before);
        e.options.erase = Some(EraseTarget::CurrentLayer);
        press(&mut e)?;
        assert_eq!(pixel(&e)[3], 0);
        e.abort();
        assert_eq!(pixel(&e), color);
        assert_eq!(e.history.depth(), before);
        press(&mut e)?;
        e.release_drag()?;
        assert_eq!(pixel(&e)[3], 0);
        e.undo(false)?;
        assert_eq!(pixel(&e), color);
        Ok(())
    }

    #[test]
    fn changing_selected_text_style_does_not_replace_the_content_or_anchor() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("type.png");
        RgbaImage::new(512, 384).save(&path)?;
        let mut e = editor(preview(path)?);
        e.change(|d| {
            d.add(
                "字",
                LayerKind::Text(TextObject {
                    text: "测试\nAsako".into(),
                    position: (64., 80.),
                    size_px: 32.,
                    ..Default::default()
                }),
            );
            Ok(())
        })?;
        e.switch(Tool::Move)?;
        let before = e.history.depth();
        e.set_param(Param::Size, 40., false)?;
        e.set_param(Param::Size, 48., true)?;
        assert_eq!(e.history.depth(), before + 1);
        e.set_color([18, 47, 92, 255]);
        let LayerKind::Text(t) = e.doc().unwrap().current()?.kind() else {
            unreachable!()
        };
        assert_eq!(t.position, (64., 80.));
        assert_eq!(t.text, "测试\nAsako");
        assert_eq!((t.size_px, t.color), (48., [18, 47, 92, 255]));
        e.undo(false)?;
        e.undo(false)?;
        assert_eq!(Param::Size.value(&e), 32.);
        Ok(())
    }

    #[test]
    fn local_pixels_survive_switch_edit_return_and_branch() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let x = tmp.path().join("x.png");
        let y = tmp.path().join("y.png");
        RgbaImage::from_pixel(48, 32, image::Rgba([192, 0, 0, 255])).save(&x)?;
        RgbaImage::from_pixel(32, 24, image::Rgba([0, 128, 0, 255])).save(&y)?;
        let mut e = editor(preview(x.clone())?);
        let src = e.preview.as_ref().unwrap().full.clone();
        let sel = Selection::rectangle(Area::new(0., 0., 10., 12.));
        e.change(|d| {
            let id = d.current()?.id();
            d.set_locked(id, false)?;
            let mut moved = sel.float(d, &src)?;
            moved.delta = (15, 8);
            moved.commit(d)?;
            sel.translated(15., 8.)
                .copy_to_layer(d, &src, Sample::Merged, "区域")?;
            Ok(())
        })?;
        // 先以单张身份创建局部内容，再以独立历史进入批量，第一笔落在另一张上。
        e.batch = Some(Batch::new(vec![x.clone(), y.clone()], &x));
        let p = preview(y.clone())?;
        let (d, n) = project_sample(e.history.snapshot().as_ref(), &y, p.source, &p.full)?;
        assert_eq!(n, 2);
        assert_eq!(d.layers().len(), 1);
        assert_eq!(d.current()?.raster().tile_count(), 0);
        e.preview = Some(p);
        e.base = Some(d);
        e.change(|d| {
            d.add("线", LayerKind::Paint);
            Ok(())
        })?;
        let p = preview(x.clone())?;
        let (d, n) = project_sample(e.history.snapshot().as_ref(), &x, p.source, &p.full)?;
        assert_eq!(n, 2);
        assert_eq!(d.layers().len(), 3);
        assert_eq!(engine::sample_pixel(&d, &p.full, 3, 3, true).unwrap()[3], 0);
        assert_eq!(
            engine::sample_pixel(&d, &p.full, 17, 9, true),
            Some([192, 0, 0, 255])
        );
        e.preview = Some(p);
        e.base = Some(d);
        e.undo(false)?;
        assert_eq!(e.doc().unwrap().layers().len(), 2);
        e.change(|d| d.rename(d.current()?.id(), "分支"))?;
        assert!(!e.history.stack.as_ref().unwrap().can_redo());
        Ok(())
    }
    #[test]
    fn export_never_clobbers_and_overwrite_checks_version() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("photo.png");
        RgbaImage::new(96, 48).save(&file)?;
        let p = preview(file.clone())?;
        let mut doc = initial(&p.full);
        doc.composition.rotation_deg = 90.;
        let enc = encoding(Format::Png, 90, false);
        assert!(engine::export_document(&doc, &p.full, &file, enc).is_err());
        assert_eq!(asakoview_image::decode(&file)?.dimensions(), (96, 48));
        compose::overwrite_document(&file, p.source, &doc, &p.full, enc)?;
        assert_eq!(asakoview_image::decode(&file)?.dimensions(), (48, 96));
        RgbaImage::new(99, 77).save(&file)?;
        assert!(compose::overwrite_document(&file, p.source, &doc, &p.full, enc).is_err());
        assert_eq!(asakoview_image::decode(&file)?.dimensions(), (99, 77));
        Ok(())
    }
}
