//! 图片编辑单独占用内容区。浏览状态只带一个空 Editor，进入时才解码受限预览；
//! 操作栈和导出任务归属标签而不是窗口，拆窗、切页都不会把结果投到另一张图。
use super::*;
use anyhow::{Context as _, Result, ensure};
use asakoview_image::edit::{self as engine, Dimensions, Encoding, Format, Op, Pos, SourceStamp};
use image::RgbaImage;
use std::sync::atomic::{AtomicU64, Ordering};

mod output;
mod stage;
mod ui;
use output::Progress;
use stage::Stage;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Tool {
    #[default]
    Crop,
    Pen,
    Arrow,
    Mosaic,
    Gaussian,
    Text,
}

impl Tool {
    fn hint(self) -> &'static str {
        match self {
            Self::Crop => "拖框裁剪 · 松开应用",
            Self::Pen => "按住左键绘制",
            Self::Arrow => "拖向箭头指示的位置",
            Self::Mosaic => "拖框添加马赛克",
            Self::Gaussian => "拖框添加高斯模糊",
            Self::Text => "点击图片确定文字左上角",
        }
    }
}

struct Preview {
    source: SourceStamp,
    original_size: Dimensions,
    original: Arc<RgbaImage>,
    current: Arc<RgbaImage>,
    texture: Image,
}

fn preview(path: PathBuf) -> Result<Preview> {
    let source = SourceStamp::read(&path)?;
    let mut first = None;
    asakoview_image::load(&path, |layer| {
        first = Some(layer);
        false
    })?;
    ensure!(
        SourceStamp::read(&path)? == source,
        "图片已被其他程序更改，请重新打开"
    );
    let level = first.context("没有可用的预览画面")?;
    let current = Arc::new(level.pixels);
    Ok(Preview {
        source,
        original_size: (level.width, level.height),
        original: current.clone(),
        texture: raster::texture((*current).clone()),
        current,
    })
}

enum Step {
    Append(Op),
    Undo,
    Redo,
}

#[derive(Default)]
struct History {
    ops: Vec<Op>,
    redo: Vec<Op>,
    saved: Option<usize>,
}

impl History {
    fn dirty(&self) -> bool {
        !self.ops.is_empty() && self.saved != Some(self.ops.len())
    }
    fn commit(&mut self, step: Step) {
        match step {
            Step::Append(op) => {
                // 撤销后改走另一条支线，长度相同也不是先前已经导出的版本。
                if self.saved.is_some_and(|n| n > self.ops.len()) {
                    self.saved = None;
                }
                self.redo.clear();
                self.ops.push(op);
            }
            Step::Undo => {
                if let Some(op) = self.ops.pop() {
                    self.redo.push(op);
                }
            }
            Step::Redo => {
                if let Some(op) = self.redo.pop() {
                    self.ops.push(op);
                }
            }
        }
    }
}

#[derive(Default)]
pub struct Editor {
    // 0 表示浏览中；后台任务通过唯一修订号识别已关闭、取消或重新进入的会话。
    revision: u64,
    preview: Option<Preview>,
    history: History,
    rendering: bool,
    progress: Option<Progress>,
    // 从右键「批量处理」进入时先选输入；仅在本次编辑会话保留。
    batch: Vec<PathBuf>,
    notice: String,
    stage: Stage,
    tool: Tool,
    color: u32,
    weight: usize,
    format: Format,
    quality: u8,
    lossless: bool,
    text_at: Option<Pos>,
}

fn next_revision() -> u64 {
    static REVISION: AtomicU64 = AtomicU64::new(1);
    REVISION.fetch_add(1, Ordering::Relaxed)
}

impl Editor {
    pub fn active(&self) -> bool {
        self.revision != 0
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn dirty(&self) -> bool {
        self.history.dirty()
    }
    pub fn busy(&self) -> bool {
        self.progress.is_some() || self.rendering
    }
    pub fn release(&mut self, w: Option<&mut Window>, cx: &mut App) {
        if let Some(preview) = self.preview.take() {
            cx.drop_image(preview.texture, w);
        }
        *self = Self::default();
    }
    fn size(&self) -> Option<Dimensions> {
        let size = self.preview.as_ref()?.original_size;
        Some(
            self.history
                .ops
                .iter()
                .fold(size, |s, op| op.output_size(s)),
        )
    }
    fn width(&self) -> f32 {
        [0.003, 0.007, 0.015][self.weight]
    }
    fn encoding(&self) -> Encoding {
        let lossy = self.format == Format::Jpeg || (self.format == Format::WebP && !self.lossless);
        Encoding {
            format: self.format,
            quality: lossy.then_some(self.quality),
        }
    }
}

fn pending(cx: &mut App, id: TabId, revision: u64) -> Option<&mut Editor> {
    let editor = &mut state(cx).sessions.get_mut(&id)?.picture_mut()?.editor;
    (editor.revision == revision).then_some(editor)
}

impl WorkspaceWindow {
    pub(crate) fn start_picture_edit(&mut self, id: TabId, _: &mut Window, cx: &mut Context<Self>) {
        if pic(cx, id).editor.active() {
            return;
        }
        self.modal = Modal::None;
        self.drag = None;
        // 不同时持有浏览用全尺寸原图和编辑时的解码副本。
        raster::clear(id, cx);
        let p = pic_mut(cx, id);
        let path = p.path.clone();
        let revision = next_revision();
        p.editor = Editor {
            revision,
            rendering: true,
            quality: 85,
            weight: 1,
            color: ui::COLORS[0],
            ..Default::default()
        };
        cx.notify();
        let work = cx.background_spawn(async move {
            let _slot = raster::permit().await;
            preview(path)
        });
        cx.spawn(async move |_, cx| {
            let result = work.await;
            cx.update(|cx| {
                let Some(e) = pending(cx, id, revision) else {
                    return;
                };
                e.rendering = false;
                match result {
                    Ok(preview) => e.preview = Some(preview),
                    Err(err) => e.notice = format!("无法编辑：{err:#}"),
                }
                cx.refresh_windows();
            });
        })
        .detach();
    }

    fn leave_editor(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        let e = &pic(cx, id).editor;
        if e.busy() {
            return;
        }
        self.modal = Modal::None;
        if !e.dirty() {
            std::mem::take(&mut pic_mut(cx, id).editor).release(Some(w), cx);
            cx.notify();
            return;
        }
        let revision = e.revision;
        let answer = w.prompt(
            gpui::PromptLevel::Warning,
            "丢弃尚未导出的图片编辑？",
            Some("原图不会改变。要保留修改，请先导出副本。"),
            &["继续编辑", "丢弃编辑"],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            if answer.await == Ok(1) {
                let _ = this.update_in(cx, |_, w, cx| {
                    if let Some(e) = pending(cx, id, revision)
                        && !e.busy()
                    {
                        std::mem::take(e).release(Some(w), cx);
                        cx.refresh_windows();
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
        if e.busy() {
            return;
        }
        let (base, ops) = match &step {
            Step::Append(op) => (preview.current.clone(), vec![op.clone()]),
            Step::Undo => {
                if e.history.ops.is_empty() {
                    return;
                }
                (
                    preview.original.clone(),
                    e.history.ops[..e.history.ops.len() - 1].to_vec(),
                )
            }
            Step::Redo => {
                let Some(op) = e.history.redo.last() else {
                    return;
                };
                (preview.current.clone(), vec![op.clone()])
            }
        };
        e.rendering = true;
        e.notice.clear();
        let revision = e.revision;
        let work = cx.background_spawn(async move {
            let pixels = engine::render((*base).clone(), &ops)?;
            let image = raster::texture(pixels.clone());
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
                        cx.drop_image(old, None);
                    }
                    Err(err) => e.notice = format!("编辑失败：{err:#}"),
                }
                cx.refresh_windows();
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_text(&mut self, id: TabId, cx: &mut Context<Self>) {
        if self.field.is_composing() || self.field.value.trim().is_empty() {
            return;
        }
        let e = &mut pic_mut(cx, id).editor;
        let Some(at) = e.text_at.take() else { return };
        let op = Op::Text(
            at,
            self.field.value.clone(),
            e.color,
            [0.035, 0.065, 0.11][e.weight],
        );
        self.modal = Modal::None;
        self.preview_step(id, Step::Append(op), cx);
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
        if self.modal == Modal::PictureText {
            if self.field.is_composing() {
                return false;
            }
            match key {
                "escape" => {
                    self.modal = Modal::None;
                    pic_mut(cx, id).editor.text_at = None;
                }
                "enter" => self.apply_text(id, cx),
                _ => return false,
            }
        } else {
            match (ctrl, key) {
                (false, "escape") => self.leave_editor(id, w, cx),
                (true, "z") if !shift => self.preview_step(id, Step::Undo, cx),
                (true, "y" | "z") => self.preview_step(id, Step::Redo, cx),
                (true, "s") => {
                    if !event.is_held {
                        self.choose_output(id, false, w, cx);
                    }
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
}
