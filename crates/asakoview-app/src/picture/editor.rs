//! 图片编辑单独占用内容区。优先交接已有快览，不可复用时才重新解码；
//! 操作栈和导出任务归属标签而不是窗口，拆窗、切页都不会把结果投到另一张图。
use super::*;
use anyhow::{Context as _, Result, ensure};
use asakoview_image::edit::{self as engine, Dimensions, Encoding, Format, Op, Pos, SourceStamp};
use image::RgbaImage;
use std::sync::atomic::{AtomicU64, Ordering};

mod batch;
mod eraser;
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

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Tool {
    #[default]
    Crop,
    Pen,
    Eraser,
    Arrow,
    Line,
    Rectangle,
    Ellipse,
    Mosaic,
    Gaussian,
    Text,
}

impl Tool {
    fn hint(self) -> &'static str {
        match self {
            Self::Crop => tr("拖框裁剪 · 松开应用"),
            Self::Pen => tr("按住左键绘制"),
            Self::Eraser => tr("点击或划过笔迹 · 整笔擦除"),
            Self::Line | Self::Arrow => tr("拖动绘制 · Shift 锁定方向"),
            Self::Rectangle => tr("拖动画矩形 · Shift 画正方形"),
            Self::Ellipse => tr("拖动画椭圆 · Shift 画正圆"),
            Self::Mosaic => tr("拖框添加马赛克"),
            Self::Gaussian => tr("拖框添加高斯模糊"),
            Self::Text => tr("点击添加或编辑文字 · 拖动移位"),
        }
    }
}

/// 对照模式独占一张临时纹理；原图使用原尺寸，成片沿用编辑后尺寸。
struct Comparison {
    texture: Image,
    bytes: Option<u64>,
}

struct Preview {
    source: SourceStamp,
    original_size: Dimensions,
    rendered_output: bool,
    original: Arc<RgbaImage>,
    current: Arc<RgbaImage>,
    texture: Image,
}

/// 图集保留的是直通 BGRA，只转换受限快览，既不重采样也不改动原纹理。
fn reuse(source: SourceStamp, original_size: Dimensions, texture: Image) -> Option<Preview> {
    let size = texture.size(0);
    let mut bytes = texture.as_bytes(0)?.to_vec();
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let current = Arc::new(RgbaImage::from_raw(
        size.width.into(),
        size.height.into(),
        bytes,
    )?);
    Some(Preview {
        source,
        original_size,
        rendered_output: false,
        original: current.clone(),
        current,
        texture,
    })
}

fn preview(path: PathBuf) -> Result<Preview> {
    let source = SourceStamp::read(&path)?;
    let level =
        asakoview_image::load_preview_while(&path, || true)?.context(tr("没有可用的预览画面"))?;
    ensure!(
        SourceStamp::read(&path)? == source,
        tr("图片已被其他程序更改，请重新打开")
    );
    let texture = raster::texture_from_rgba(&level.pixels);
    let current = Arc::new(level.pixels);
    Ok(Preview {
        source,
        original_size: (level.width, level.height),
        rendered_output: false,
        original: current.clone(),
        texture,
        current,
    })
}

/// 冷启动只预取外部编辑命令的第一张图。与窗口创建、配置读取并行，仍使用
/// 看图器的解码配额；标签接手同一个任务，不再读第二遍。普通看图不走此入口。
struct FirstPreview(PathBuf, gpui::Task<Result<Preview>>);
impl gpui::Global for FirstPreview {}

pub(crate) fn prepare_edit(path: &Path, cx: &mut App) {
    let source = path.to_owned();
    let task = cx.background_spawn(async move {
        let _slot = raster::permit().await;
        preview(source)
    });
    cx.set_global(FirstPreview(path.to_owned(), task));
}

#[derive(Clone)]
enum Step {
    Append(Op),
    Replace(usize, Op),
    // 一次按下到抬起只入栈一次。索引按画面中从底到顶的顺序排列且不重复。
    Erase(Vec<usize>),
    Undo,
    Redo,
}

#[derive(Clone)]
enum Undo {
    RemoveLast,
    Replace(Box<(usize, Op)>),
    Restore(Vec<(usize, Op)>),
}

#[derive(Default, Clone)]
struct History {
    // ops 始终是可直接导出的配方。移动文字只替换原步骤，保留后续打码、裁切和绘制顺序。
    ops: Vec<Op>,
    // 只保留操作本身，不保存整张旧图。擦除后 ops 直接供批处理重放，不在每张图上重新命中。
    undo: Vec<Undo>,
    redo: Vec<Step>,
    saved: Option<usize>,
}

impl History {
    fn dirty(&self) -> bool {
        !self.ops.is_empty() && self.saved != Some(self.undo.len())
    }
    fn commit(&mut self, step: Step) {
        let step = if matches!(step, Step::Redo) {
            let Some(step) = self.redo.pop() else { return };
            step
        } else {
            if !matches!(step, Step::Undo) {
                // 相同操作数不代表同一保存点：改文字不增加配方长度，也可能发生分支。
                if self.saved.is_some_and(|n| n > self.undo.len()) {
                    self.saved = None;
                }
                self.redo.clear();
            }
            step
        };
        match step {
            Step::Append(op) => {
                self.ops.push(op);
                self.undo.push(Undo::RemoveLast);
            }
            Step::Replace(i, op) => {
                let previous = std::mem::replace(&mut self.ops[i], op);
                self.undo.push(Undo::Replace(Box::new((i, previous))));
            }
            Step::Erase(indices) => {
                // 从后往前取走，撤销时逆序插回，避免中间有文字或裁剪时索引发生偏移。
                let removed = indices
                    .into_iter()
                    .rev()
                    .map(|i| (i, self.ops.remove(i)))
                    .collect();
                self.undo.push(Undo::Restore(removed));
            }
            Step::Undo => {
                let Some(old) = self.undo.pop() else { return };
                self.redo.push(match old {
                    Undo::RemoveLast => Step::Append(self.ops.pop().expect("追加操作对应一条记录")),
                    Undo::Replace(old) => {
                        let (i, op) = *old;
                        Step::Replace(i, std::mem::replace(&mut self.ops[i], op))
                    }
                    Undo::Restore(removed) => {
                        let mut indices = Vec::with_capacity(removed.len());
                        for (i, op) in removed.into_iter().rev() {
                            self.ops.insert(i, op);
                            indices.push(i);
                        }
                        Step::Erase(indices)
                    }
                });
            }
            Step::Redo => unreachable!("重做栈仅包含实际修改"),
        }
    }

    /// 追加（含重做）只需在当前预览上重放一步；撤销、原位修改才从原预览重算。
    fn plan(&self, step: &Step, p: &Preview) -> Option<(Arc<RgbaImage>, Vec<Op>)> {
        let step = if matches!(step, Step::Redo) {
            self.redo.last()?
        } else {
            step
        };
        if let Step::Append(op) = step {
            return Some((p.current.clone(), vec![op.clone()]));
        }
        // 最常用的撤销追加不复制即将丢弃的笔迹；空历史直接返回，不触发渲染。
        if matches!(step, Step::Undo) && matches!(self.undo.last()?, Undo::RemoveLast) {
            return Some((p.original.clone(), self.ops[..self.ops.len() - 1].to_vec()));
        }
        let mut ops = self.ops.clone();
        match step {
            Step::Replace(i, op) => ops[*i] = op.clone(),
            Step::Erase(indices) => {
                for &i in indices.iter().rev() {
                    ops.remove(i);
                }
            }
            Step::Undo => match self.undo.last()? {
                Undo::RemoveLast => unreachable!(),
                Undo::Replace(old) => ops[old.0] = old.1.clone(),
                Undo::Restore(removed) => {
                    for (i, op) in removed.iter().rev() {
                        ops.insert(*i, op.clone());
                    }
                }
            },
            _ => return None,
        }
        Some((p.original.clone(), ops))
    }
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
    color_slot: usize,
    weight: usize,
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
    fn fresh() -> Self {
        Self {
            quality: 85,
            weight: 1,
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
    pub fn active(&self) -> bool {
        self.revision != 0
    }
    /// 隐藏窗口测试也等实际后台预览和文件规划完成，不能靠固定延时猜测。
    #[cfg(feature = "smoke")]
    pub(crate) fn smoke_batch(&self) -> Option<(usize, usize)> {
        let b = self.batch.as_ref()?;
        (!self.busy() && b.plan.is_none()).then_some((b.count, b.items.len()))
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub(crate) fn unfinished_batch(&self) -> bool {
        self.batch.as_ref().is_some_and(|b| b.incomplete)
    }
    pub fn dirty(&self) -> bool {
        self.unfinished_batch()
            || self.history.dirty()
            || self.text.as_ref().is_some_and(|d| d.changed(self))
    }
    fn finish_export(&mut self, current_saved: bool) {
        // 样板是否保存和整批是否完成是两件事；停止甚至可能发生在第一张之前。
        let complete = self.batch.as_mut().is_some_and(|b| {
            b.finished = true;
            b.incomplete = b.written < b.count;
            !b.incomplete
        });
        if current_saved || complete {
            self.history.saved = Some(self.history.undo.len());
        }
    }
    pub fn busy(&self) -> bool {
        self.progress.is_some() || self.rendering || self.confirming
    }
    pub fn release(&mut self, w: Option<&mut Window>, cx: &mut App) {
        if let Some(draft) = self.text.take() {
            draft.release(cx);
        }
        if let Some(b) = self.batch.as_mut() {
            b.dispose(cx);
        }
        if let Some(image) = self.comparison.take() {
            cx.drop_image(image.texture, None);
        }
        if let Some(preview) = self.preview.take() {
            cx.drop_image(preview.texture, w);
        }
        *self = Self::default();
    }
    fn size(&self) -> Option<Dimensions> {
        let size = self.preview.as_ref()?.original_size;
        if self.preview.as_ref()?.rendered_output {
            return Some(size);
        }
        Some(
            self.history
                .ops
                .iter()
                .fold(size, |s, op| op.output_size(s)),
        )
    }
    fn original(&self) -> bool {
        self.comparison.as_ref().is_some_and(|c| c.bytes.is_none())
    }
    fn locked(&self) -> bool {
        self.batch.as_ref().is_some_and(|b| b.locked())
    }
    fn width(&self) -> f32 {
        [0.003, 0.007, 0.015][self.weight]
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
        pic_mut(cx, id).editor = Editor::fresh();
        self.load_edit_preview(id, candidate, cx);
        w.set_window_title(&tab(cx, id).window_title());
    }

    /// 切换队列焦点只替换预览，在新图上按相同顺序重放操作。覆盖完成后读回的是
    /// 实际结果，不能再次裁剪。修订号让已经离开该标签的任务安全丢弃结果。
    fn load_edit_preview(
        &self,
        id: TabId,
        candidate: Option<(SourceStamp, Dimensions, Image)>,
        cx: &mut Context<Self>,
    ) {
        #[cfg(feature = "smoke")]
        let started = app(cx).isolated().then(Instant::now);
        #[cfg(feature = "smoke")]
        let transfer = candidate.is_some();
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
        let ops = if written {
            vec![]
        } else {
            e.history.ops.clone()
        };
        let revision = next_revision();
        e.revision = revision;
        e.rendering = !path.as_os_str().is_empty();
        e.stage.reset();
        let old = e.preview.take();
        let before = e.comparison.take();
        if let Some(old) = old {
            cx.drop_image(old.texture, None);
        }
        if let Some(image) = before {
            cx.drop_image(image.texture, None);
        }
        cx.notify();
        if path.as_os_str().is_empty() {
            return;
        }
        let first = cx
            .try_global::<FirstPreview>()
            .is_some_and(|p| p.0 == path)
            .then(|| cx.remove_global::<FirstPreview>().1);
        let work = cx.background_spawn(async move {
            if let Some(task) = first {
                return (task.await, None);
            }
            let mut stale = None;
            if let Some((stamp, size, image)) = candidate {
                if asakoview_image::unchanged_still(&path, stamp).unwrap_or(false)
                    && let Some(preview) = reuse(stamp, size, image.clone())
                {
                    return (Ok(preview), None);
                }
                stale = Some(image);
            }
            let _slot = raster::permit().await;
            let result = preview(path).and_then(|mut p| {
                p.rendered_output = written;
                if !ops.is_empty() {
                    let pixels = engine::render((*p.original).clone(), &ops)?;
                    p.texture = raster::texture(pixels.clone());
                    p.current = Arc::new(pixels);
                }
                Ok(p)
            });
            (result, stale)
        });
        cx.spawn(async move |_, cx| {
            let (result, stale) = work.await;
            cx.update(|cx| {
                #[cfg(feature = "smoke")]
                if let Some(started) = started
                    && result.is_ok()
                {
                    println!(
                        "进入图片编辑 · {} · {:.2} ms",
                        if transfer && stale.is_none() {
                            "复用快览纹理"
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
                    if let Ok(p) = result {
                        cx.drop_image(p.texture, None);
                    }
                    return;
                };
                e.rendering = false;
                match result {
                    Ok(preview) => {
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
                        e.preview = Some(preview);
                    }
                    Err(err) => {
                        let err = diagnostics::reason(&err);
                        e.notice = trf!("无法编辑：{err:#}", [err]);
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

    /// 新增/重做只对当前小图追加一步；撤销时从未修改的预览重算。
    /// 操作和纹理同时提交，失败时不污染历史，导出也不会比画面多出一步。
    fn preview_step(&mut self, id: TabId, step: Step, cx: &mut Context<Self>) {
        let e = &mut pic_mut(cx, id).editor;
        let Some(preview) = &e.preview else { return };
        if e.busy() || e.comparison.is_some() || e.locked() {
            return;
        }
        let Some((base, ops)) = e.history.plan(&step, preview) else {
            return;
        };
        e.rendering = true;
        e.notice.clear();
        let revision = e.revision;
        let work = cx.background_spawn(async move {
            let pixels = engine::render((*base).clone(), &ops)?;
            let image = raster::texture_from_rgba(&pixels);
            Ok::<_, anyhow::Error>((Arc::new(pixels), image))
        });
        cx.spawn(async move |_, cx| {
            let result = work.await;
            cx.update(|cx| {
                let Some(e) = pending(cx, id, revision) else {
                    return;
                };
                e.rendering = false;
                match result {
                    Ok((pixels, image)) => {
                        let p = e.preview.as_mut().expect("预览任务与编辑器同一修订");
                        if pixels.dimensions() != p.current.dimensions() {
                            e.stage.reset();
                        }
                        p.current = pixels;
                        e.history.commit(step);
                        e.revision = next_revision();
                        let old = std::mem::replace(&mut p.texture, image);
                        let refresh = e.batch.as_ref().is_some_and(|b| b.finished);
                        cx.drop_image(old, None);
                        if refresh {
                            batch::replan(id, cx);
                        }
                    }
                    Err(err) => {
                        let err = diagnostics::reason(&err);
                        e.notice = trf!("编辑失败：{err:#}", [err]);
                    }
                }
                cx.refresh_windows();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn picture_editor_key(
        &mut self,
        id: TabId,
        event: &gpui::KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = event.keystroke.key.as_str();
        let ctrl = event.keystroke.modifiers.control;
        let shift = event.keystroke.modifiers.shift;
        if let Modal::BatchName(field) = self.modal {
            if self.field.is_composing() {
                return false;
            }
            match key {
                "escape" => self.modal = Modal::None,
                "enter" => self.apply_name(id, field, cx),
                _ => return false,
            }
        } else if self.modal == Modal::PictureText {
            if self.field.is_composing() {
                return false;
            }
            match key {
                "escape" => self.cancel_text(id, cx),
                "enter" => self.apply_text(id, cx),
                "s" if ctrl => {
                    self.notify(tr("请先确认或取消文字编辑"), cx);
                }
                _ => return false,
            }
        } else {
            match (ctrl, key) {
                (false, "escape") => self.leave_editor(id, w, cx),
                (true, "z") if !shift => self.preview_step(id, Step::Undo, cx),
                (true, "y" | "z") => self.preview_step(id, Step::Redo, cx),
                (true, "s") => {
                    if !event.is_held {
                        self.choose_output(id, w, cx);
                    }
                }
                (true, "a") if pic(cx, id).editor.batch.is_some() => {
                    self.queue_action(id, queue::Command::Select(Some(true)), w, cx)
                }
                (false, "delete") if pic(cx, id).editor.batch.is_some() => {
                    if !event.is_held {
                        self.queue_action(id, queue::Command::Remove(None), w, cx);
                    }
                }
                (false, "space") if pic(cx, id).editor.batch.is_some() => {
                    if let Some(index) = pic(cx, id).editor.batch.as_ref().and_then(|b| b.focus)
                        && !event.is_held
                    {
                        self.queue_action(id, queue::Command::Check(index, shift), w, cx);
                    }
                }
                (false, "up" | "down") if pic(cx, id).editor.batch.is_some() => {
                    let b = pic(cx, id).editor.batch.as_ref().unwrap();
                    let next = b.focus.map_or(0, |i| {
                        if key == "up" {
                            i.saturating_sub(1)
                        } else {
                            (i + 1).min(b.items.len().saturating_sub(1))
                        }
                    });
                    self.focus_item(id, next, cx);
                }
                (true, "0") => pic_mut(cx, id).editor.stage.reset(),
                _ => return false,
            }
        }
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handoff_preserves_texture_size_and_straight_alpha() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("透明.png");
        let pixels = RgbaImage::from_fn(13, 7, |x, y| image::Rgba([x as u8, 31, 234, y as u8]));
        pixels.save(&path).unwrap();
        let image = raster::texture(pixels.clone());
        let preview = reuse(SourceStamp::read(&path).unwrap(), (25, 13), image.clone()).unwrap();
        assert!(Arc::ptr_eq(&image, &preview.texture));
        assert_eq!(preview.original_size, (25, 13));
        assert_eq!(preview.original.as_ref(), &pixels);
        assert!(Arc::ptr_eq(&preview.current, &preview.original));
    }
    #[test]
    fn saved_revision_not_confused_with_a_different_branch() {
        let mut h = History::default();
        h.commit(Step::Append(Op::Clockwise));
        h.saved = Some(1);
        h.commit(Step::Undo);
        assert!(!h.dirty());
        h.commit(Step::Redo);
        assert!(!h.dirty());
        h.commit(Step::Undo);
        h.commit(Step::Append(Op::FlipHorizontal));
        assert!(h.dirty() && h.redo.is_empty());
    }

    #[test]
    fn moving_text_preserves_order_saved_state_and_branch() {
        let text = |x| Op::Text((x, 0.), "ABC".into(), 0x123456, 0.065);
        let mut h = History::default();
        h.commit(Step::Append(text(0.)));
        h.commit(Step::Append(Op::FlipVertical));
        h.saved = Some(h.undo.len());
        h.commit(Step::Replace(0, text(0.5)));
        assert!(h.dirty());
        assert!(matches!(
            &h.ops[..],
            [Op::Text((0.5, _), ..), Op::FlipVertical]
        ));
        h.commit(Step::Undo);
        assert!(!h.dirty());
        h.commit(Step::Undo);
        assert!(matches!(&h.ops[..], [Op::Text((0., _), ..)]));
        h.commit(Step::Redo);
        h.commit(Step::Redo);
        assert!(matches!(
            &h.ops[..],
            [Op::Text((0.5, _), ..), Op::FlipVertical]
        ));
        h.saved = Some(h.undo.len());
        h.commit(Step::Undo);
        h.commit(Step::Replace(0, text(0.2)));
        assert!(h.dirty() && h.redo.is_empty());
    }

    #[test]
    fn partial_batch_stays_dirty_and_only_retries_unsaved_rows() {
        for overwrite in [false, true] {
            let mut e = Editor::fresh();
            e.history.commit(Step::Append(Op::Clockwise));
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
