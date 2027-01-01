//! 划词、标注与撤销以文档为单位共享；会话只持有自己的选择区，拆窗时浮条跟着选区走。
//! 本地编辑与 PDF 写回分开：后者只有明确的保存命令才能触发，并交由 PDFium 工作线程执行。
use super::*;
use asakoview_core::annotation::{
    Annotation, Color, Edit, LocalMark, Mark, NativeLayer, Notebook, UndoRedoStack,
};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
};

/// Sidecar 单写者是整个应用共享的，按 UI 提交顺序重放增量。每次松笔只复制
/// 这一笔和页索引，不在主线程克隆整本书，更不把 PDF 原件路径交给写入函数。
struct Change {
    generation: u64,
    book: PathBuf,
    action: BookAction,
}
enum BookAction {
    // None 仅更新写回基线。复合操作整批入队，避免写者只落盘一半。
    Update(NativeLayer, Option<Edit<Vec<LocalMark>>>),
    Rename(PathBuf),
}
impl Change {
    fn apply(self, mirror: &mut Notebook) {
        match self.action {
            BookAction::Rename(to) => {
                // 同一队列按序重放，前台已对同一份键集合完成冲突检查。
                mirror
                    .move_book(&self.book, &to)
                    .expect("写者与前台标注键同步");
            }
            BookAction::Update(layer, edit) => {
                if let Some(edit) = edit {
                    edit.apply(mirror.books.entry(self.book.clone()).or_default());
                }
                mirror.layers.insert(self.book, layer);
            }
        }
    }
}
#[derive(Default)]
struct WriteStatus {
    error: Option<String>,
    waiter: Option<std::task::Waker>,
    closed: bool,
}
struct Sidecar {
    tx: Option<mpsc::Sender<Option<Change>>>,
    worker: Option<thread::JoinHandle<()>>,
    status: Arc<Mutex<WriteStatus>>,
}
impl Sidecar {
    fn start(
        path: PathBuf,
        initial: &Notebook,
        base: Arc<Mutex<Notebook>>,
        persisted: Arc<AtomicU64>,
        mut generation: u64,
    ) -> Self {
        let mut mirror = initial.clone();
        let (tx, rx) = mpsc::channel::<Option<Change>>();
        let status = Arc::new(Mutex::new(WriteStatus::default()));
        let signal = status.clone();
        let worker = thread::spawn(move || {
            while let Ok(first) = rx.recv() {
                if let Some(first) = first {
                    generation = first.generation;
                    first.apply(&mut mirror);
                }
                // 短突发合并；连续书写时也至多等 450ms。断开发送端会立即
                // 唤醒 recv_timeout，队列中最后一条仍然经过同一个原子替换。
                let deadline = Instant::now() + Duration::from_millis(450);
                while Instant::now() < deadline {
                    let wait = deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(120));
                    let Ok(change) = rx.recv_timeout(wait) else {
                        break;
                    };
                    if let Some(change) = change {
                        generation = change.generation;
                        change.apply(&mut mirror);
                    }
                }
                let mut before = base.lock().unwrap();
                let error = match mirror.merge_save(&before, &path) {
                    Ok(()) => {
                        before.clone_from(&mirror);
                        // 只有原子替换成功，才承认本批最后一笔已经安全落盘。
                        persisted.store(generation, Ordering::Release);
                        None
                    }
                    Err(e) if e.is::<asakoview_core::annotation::MergeConflict>() => {
                        Some(tr("另一副本改动了同一条标注，请导出保留当前版本").into())
                    }
                    Err(e) => Some(trf!("本地标注未保存，下次编辑时重试：{e:#}", [e])),
                };
                drop(before);
                let mut state = signal.lock().unwrap();
                if state.error != error {
                    if let Some(msg) = &error {
                        eprintln!("{msg}");
                    }
                    state.error = error;
                    if let Some(w) = state.waiter.take() {
                        w.wake();
                    }
                }
            }
            let mut state = signal.lock().unwrap();
            state.closed = true;
            if let Some(w) = state.waiter.take() {
                w.wake();
            }
        });
        Self {
            tx: Some(tx),
            worker: Some(worker),
            status,
        }
    }
}
impl Drop for Sidecar {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            eprintln!("标注写入线程异常退出");
        }
    }
}
/// 仅错误发生/解除时唤醒 GPUI。等待期间没有轮询、没有持锁 I/O，也不依赖发起编辑的窗口仍然存在。
pub fn observe_writes(cx: &mut App) {
    let Some(writer) = &app(cx).notes.writer else {
        return;
    };
    let status = writer.status.clone();
    cx.spawn(async move |cx| {
        let mut last = None;
        while let Some(error) = std::future::poll_fn(|ctx| {
            use std::task::Poll;
            let mut state = status.lock().unwrap();
            if state.closed {
                return Poll::Ready(None);
            }
            if state.error != last {
                return Poll::Ready(Some(state.error.clone()));
            }
            state.waiter = Some(ctx.waker().clone());
            Poll::Pending
        })
        .await
        {
            last = error.clone();
            cx.update(|cx| {
                state(cx).notes.write_error = error;
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Annotate {
    Highlight(Color),
    HighlightNote(Color),
    Underline,
    Strike,
    Note(Option<u64>),
    Save,
    Delete(u64),
    Undo,
    Redo,
    Locate(u64),
}
#[derive(Default)]
struct History {
    // 摘录和正文一起进栈；撤销后另起分支时，丢弃的重做记录不会留下孤立摘录。
    stack: UndoRedoStack<Vec<LocalMark>>,
    next: u64,
    baseline: Option<Vec<LocalMark>>,
}
#[derive(Default)]
pub struct Notes {
    // 生命周期同 PDF 句柄；投影与实际笔记分开，仅在原子提交成功后交换。
    pub edits: HashMap<DocumentId, pdf_edit::PdfEditSession>,
    // 原件已经替换、两次重开都未成功的旧句柄不可继续渲染或写回。
    pub reopen: HashSet<DocumentId>,
    // 同一页原位修改也要刷新进度轨，不能只比较标注总数。
    pub revision: u64,
    writer: Option<Sidecar>,
    pub queued: u64,
    persisted: Arc<AtomicU64>,
    // 暂停写者后仍需保存最后一次成功提交的基线；失败的批次要能整批重试。
    base: Arc<Mutex<Notebook>>,
    paused: bool,
    pub write_error: Option<String>,
    pub memory_warning: Option<&'static str>,
    notebook: Notebook,
    histories: HashMap<DocumentId, History>,
    pub(crate) error: Option<String>,
    pub(crate) saving: HashSet<PathBuf>,
}
pub const WRITING: &str = "正在将标注写入文档，请稍候…";

// 旧版的 max+1 在两个相同快照上一定撞号。保留单进程递增次序，
// 用微秒和进程号区分共享资料库的新笔画；极端同号由三方合并检测，不覆盖。
fn next_id(last: u64, items: &[LocalMark]) -> u64 {
    // 从 2020 年起算，留足 TOML 有符号整数的时间范围。
    let us = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH + Duration::from_secs(1_577_836_800))
        .unwrap_or_default()
        .as_micros() as u64;
    let mut id = ((us << 12) | u64::from(std::process::id() & 4095)).max(last + 1);
    while items.iter().any(|m| m.annotation.id == id) {
        id += 1;
    }
    id
}

impl Notes {
    pub fn load(path: PathBuf) -> Self {
        match Notebook::load(&path) {
            Ok(notebook) => {
                let mut notes = Self::restored(notebook);
                notes.resume(path);
                notes
            }
            Err(e) => Self {
                error: Some(trf!("本地标注读取失败，未覆盖原文件：{e}", [e])),
                ..Default::default()
            },
        }
    }
    pub fn unpersisted(&self) -> bool {
        self.queued != self.persisted.load(Ordering::Acquire)
    }
    pub fn export_snapshot(&self) -> Notebook {
        self.notebook.clone()
    }

    pub fn busy(&self) -> bool {
        !self.saving.is_empty()
    }
    /// 备份只暂停写者，不清空撤销栈；仅在导入成功时换掉整本笔记。
    pub fn pause(&mut self) -> impl FnOnce() -> anyhow::Result<()> + Send + use<> {
        self.paused = true;
        let writer = self.writer.take();
        let (queued, persisted) = (self.queued, self.persisted.clone());
        move || {
            let writer = writer.ok_or_else(|| anyhow::anyhow!(tr("本地标注不可写")))?;
            let status = writer.status.clone();
            // 强制提交镜像：即使上一次写入因磁盘已满失败、期间没有新笔画，也不能导出陈旧标注。
            if let Some(tx) = &writer.tx {
                tx.send(None)
                    .map_err(|_| anyhow::anyhow!(tr("标注写入线程已退出")))?;
            }
            drop(writer);
            let s = status.lock().unwrap();
            anyhow::ensure!(s.closed, tr("标注写入线程提前退出"));
            if let Some(e) = &s.error {
                anyhow::bail!("{e}");
            }
            anyhow::ensure!(
                persisted.load(Ordering::Acquire) == queued,
                tr("本地标注不可写")
            );
            Ok(())
        }
    }
    pub fn resume_memory(&mut self) {
        self.paused = false;
    }
    pub fn freeze(&mut self, value: bool) {
        self.paused = value;
    }
    pub fn resume(&mut self, path: PathBuf) {
        self.paused = false;
        if self.error.is_none() {
            let writer = Sidecar::start(
                path,
                &self.notebook,
                self.base.clone(),
                self.persisted.clone(),
                self.queued,
            );
            writer
                .status
                .lock()
                .unwrap()
                .error
                .clone_from(&self.write_error);
            self.writer = Some(writer);
        }
    }
    pub fn restored(notebook: Notebook) -> Self {
        Self {
            base: Arc::new(Mutex::new(notebook.clone())),
            notebook,
            ..Self::default()
        }
    }
    pub fn shutdown(&mut self) {
        if let Some(writer) = self.writer.take() {
            let status = writer.status.clone();
            drop(writer);
            self.write_error = status.lock().unwrap().error.clone();
        }
    }
    fn enqueue(&mut self, path: &Path, edit: Option<Edit<Vec<LocalMark>>>) -> anyhow::Result<()> {
        self.send_change(
            path.into(),
            BookAction::Update(self.notebook.layers[path].clone(), edit),
        )
    }
    fn send_change(&mut self, book: PathBuf, action: BookAction) -> anyhow::Result<()> {
        self.queued += 1;
        if let Some(tx) = self.writer.as_ref().and_then(|w| w.tx.as_ref()) {
            tx.send(Some(Change {
                generation: self.queued,
                book,
                action,
            }))
            .map_err(|_| anyhow::anyhow!(tr("本地标注写入线程已停止")))?;
        }
        Ok(())
    }
    pub(crate) fn book_key(&self, key: &Path) -> Option<PathBuf> {
        self.notebook
            .books
            .keys()
            .chain(self.notebook.layers.keys())
            .find(|p| file_key(p) == key)
            .cloned()
    }

    pub(crate) fn rename_book(&mut self, old: PathBuf, new: PathBuf) -> anyhow::Result<()> {
        self.notebook.move_book(&old, &new)?;
        self.send_change(old, BookAction::Rename(new))
    }
    pub fn close(&mut self, id: DocumentId) {
        self.edits.remove(&id);
        self.reopen.remove(&id);
        self.histories.remove(&id);
    }
    pub fn can_history(&self, id: DocumentId, redo: bool) -> bool {
        self.histories.get(&id).is_some_and(|h| {
            if redo {
                h.stack.can_redo()
            } else {
                h.stack.can_undo()
            }
        })
    }
    pub fn list(&self, meta: &DocumentMetadata) -> &[LocalMark] {
        if let Some(e) = self.edits.get(&meta.id) {
            return &e.snapshot.marks;
        }
        self.original(meta)
    }
    pub fn original(&self, meta: &DocumentMetadata) -> &[LocalMark] {
        if meta.kind == DocumentKind::Presentation {
            return &[];
        }
        self.notebook
            .books
            .get(&meta.path)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
    pub fn commit(
        &mut self,
        s: &DocumentSession,
        action: Annotate,
        note: Option<(Option<u64>, String)>,
        insert: Option<Annotation>,
    ) -> anyhow::Result<()> {
        self.apply_change(s, action, note, insert, None)
    }
    /// 一次擦除不按笔分别 Delete：一次拖动只占一个撤销点，侧写失败时也不会只删一半。
    pub fn erase_ink(&mut self, s: &DocumentSession, ids: &HashSet<u64>) -> anyhow::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        self.apply_change(s, Annotate::Save, None, None, Some(ids))
    }
    fn apply_change(
        &mut self,
        s: &DocumentSession,
        action: Annotate,
        note: Option<(Option<u64>, String)>,
        insert: Option<Annotation>,
        erase: Option<&HashSet<u64>>,
    ) -> anyhow::Result<()> {
        use Annotate::*;
        anyhow::ensure!(s.capabilities().canvas_annotations, tr("演示文稿为只读"));
        anyhow::ensure!(
            !self.edits.values().any(|e| e.original.path == s.meta.path),
            tr("请先完成 PDF 编辑")
        );
        if self.paused {
            anyhow::bail!(tr("备份期间暂停修改标注"));
        }
        if let Some(e) = &self.error {
            anyhow::bail!("{e}");
        }
        let items = self.notebook.books.entry(s.meta.path.clone()).or_default();
        let h = self.histories.entry(s.meta.id).or_default();
        let get = |id| {
            items
                .iter()
                .find(|m| m.annotation.id == id)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!(tr("标注已被删除")))
        };
        // 基线只在首次改动和成功写回时更新；撤销回原样时未写回圆点也会消失。
        let clean = self
            .notebook
            .layers
            .get(&s.meta.path)
            .map_or_else(|| items.is_empty(), |l| !l.dirty);
        if h.baseline.is_none() && clean {
            h.baseline = Some(items.clone());
        }
        let edit = if let Some(ids) = erase {
            // 以提交时仍存在的墨迹为准，不复活别的视图已删掉的笔画。
            let before: Vec<_> = items
                .iter()
                .filter(|m| {
                    matches!(m.annotation.mark, Mark::Ink { .. }) && ids.contains(&m.annotation.id)
                })
                .cloned()
                .collect();
            (!before.is_empty()).then_some(Edit {
                before,
                after: vec![],
            })
        } else if let Some(mut a) = insert {
            h.next = next_id(h.next, items);
            a.id = h.next;
            let excerpt = if let Mark::Ink { width, .. } = a.mark {
                trf!("手绘笔迹  ·  {width} pt", [width])
            } else {
                String::new()
            };
            Some(Edit {
                before: vec![],
                after: vec![LocalMark {
                    annotation: a,
                    excerpt,
                }],
            })
        } else {
            match action {
                Undo => h.stack.undo(),
                Redo => h.stack.redo(),
                Delete(id) => Some(Edit {
                    before: vec![get(id)?],
                    after: vec![],
                }),
                Save if matches!(note, Some((Some(_), _))) => {
                    let Some((Some(id), text)) = note else {
                        unreachable!()
                    };
                    let old = get(id)?;
                    let mut new = old.clone();
                    if let Mark::Note { text: body, .. } = &mut new.annotation.mark {
                        if *body == text {
                            return Ok(());
                        }
                        *body = text;
                    }
                    Some(Edit {
                        before: vec![old],
                        after: vec![new],
                    })
                }
                _ => {
                    let sel = &s.selection;
                    let (page, text) = sel
                        .text
                        .as_ref()
                        .ok_or_else(|| anyhow::anyhow!(tr("请先选中文字")))?;
                    let lines = &sel.lines;
                    let b = lines
                        .first()
                        .ok_or_else(|| anyhow::anyhow!(tr("请先选中文字")))?;
                    let mut note = note;
                    let mut body = || -> anyhow::Result<_> {
                        Ok(Mark::Note {
                            position: (b.x, b.y),
                            text: note
                                .take()
                                .ok_or_else(|| anyhow::anyhow!(tr("没有待保存的备注")))?
                                .1,
                        })
                    };
                    let (color, mark) = match action {
                        Highlight(c) | HighlightNote(c) => (c, Mark::Highlight(lines.clone())),
                        Underline => (Color::Sky, Mark::Underline(lines.clone())),
                        Strike => (Color::Rose, Mark::Strikeout(lines.clone())),
                        Save => (Color::Amber, body()?),
                        _ => return Ok(()),
                    };
                    h.next = next_id(h.next, items);
                    let excerpt = text
                        .chars
                        .get(sel.range.clone())
                        .ok_or_else(|| anyhow::anyhow!(tr("请先选中文字")))?
                        .iter()
                        .map(|c| c.ch)
                        .filter(|c| !c.is_control())
                        .take(100)
                        .collect();
                    let mut after = vec![LocalMark {
                        annotation: Annotation {
                            id: h.next,
                            page: *page,
                            color,
                            mark,
                        },
                        excerpt,
                    }];
                    if matches!(action, HighlightNote(_)) {
                        h.next = next_id(h.next, items);
                        after.push(LocalMark {
                            annotation: Annotation {
                                id: h.next,
                                page: *page,
                                color,
                                mark: body()?,
                            },
                            excerpt: String::new(),
                        });
                    }
                    Some(Edit {
                        before: vec![],
                        after,
                    })
                }
            }
        };
        let Some(edit) = edit else { return Ok(()) };
        self.revision = self.revision.wrapping_add(1);
        if !matches!(action, Undo | Redo) {
            h.stack.record(edit.clone());
        }
        edit.apply(items);
        // 没有数据目录时，首笔标注才提示一次。后续仍可编辑和显式写回。
        if self.writer.is_none() && self.notebook.layers.is_empty() {
            self.memory_warning = Some(tr(
                "数据目录不可用，标注仅保存在内存中，退出前请按 Ctrl+S 写入文档",
            ));
        }
        let layer = self.notebook.layers.entry(s.meta.path.clone()).or_default();
        layer.dirty = h.baseline.as_ref() != Some(items);
        // 已删除的页也要交给写回线程清理原生对象；直到保存成功才收缩页集。
        layer.pages.extend(
            edit.before
                .iter()
                .chain(&edit.after)
                .map(|m| m.annotation.page),
        );
        self.enqueue(&s.meta.path, Some(edit))
    }
}

/// 浮条、右键色样及键盘子菜单共享颜色次序和翻译。
pub(crate) fn color_name(i: usize, value: u32) -> String {
    match Color::PRESETS.get(i) {
        Some(color) if color.rgb() == value => {
            [tr("琥珀金"), tr("青苔绿"), tr("晴空蓝"), tr("珊瑚粉")][i].into()
        }
        Some(_) => format!("#{value:06X}"),
        None => format!("{} · #{value:06X}", tr("自定义色")),
    }
}

pub fn swatches(_view: &WorkspaceWindow, cx: &Context<WorkspaceWindow>) -> Div {
    let native = _view
        .nav
        .reading()
        .and_then(|id| flow_notes::Target::capture(id, cx));
    swatches_for(_view, native, cx)
}
pub fn swatches_for(
    _view: &WorkspaceWindow,
    native: Option<flow_notes::Target>,
    cx: &Context<WorkspaceWindow>,
) -> Div {
    let t = theme(cx);
    let mut tools = row().flex_none();
    let colors = app(cx).config.brushes.annotation_colors;
    for (i, color) in colors.into_iter().enumerate() {
        let custom = i + 1 == colors.len();
        tools = tools.child(
            row()
                .id(("swatch", i))
                .flex_none()
                .map(|button| {
                    #[cfg(all(test, windows))]
                    let button = flow_notes::probe(button, i);
                    button
                })
                .map(smoke_ui!(i == 1 && app(cx).isolated(), |r| {
                    r.relative().child(_view.probe_exact(smoke::MENU_SAGE))
                }))
                .justify_center()
                .size(px(23.))
                .rounded_full()
                .cursor_pointer()
                .hover(move |s| s.bg(t.canvas))
                .active(move |s| s.bg(t.line))
                .child(overlays::brush::dot(color, custom, 15., t))
                .tooltip(move |_, cx| {
                    let name = color_name(i, color);
                    cx.new(|_| Tip::text(trf!("高亮 · {name}", [name]))).into()
                })
                .on_click(cx.listener(move |this, _, w, cx| {
                    cx.stop_propagation();
                    if let Some(target) = native {
                        if matches!(this.modal, Modal::Bars(_)) {
                            this.close_popup(cx);
                        }
                        let action = if custom {
                            flow_notes::Action::Custom(target)
                        } else {
                            flow_notes::Action::Add(target, flow::Kind::Highlight, color)
                        };
                        this.act(Cmd::Flow(action), w, cx);
                    } else if custom {
                        if matches!(this.modal, Modal::Bars(_)) {
                            this.close_popup(cx);
                        }
                        this.open_brush(overlays::brush::Target::Highlight, w, cx);
                    } else {
                        this.act(
                            Cmd::Mark(Annotate::Highlight(Color::from_rgb(color))),
                            w,
                            cx,
                        );
                    }
                })),
        );
    }

    tools
}

pub fn tint(color: Color, alpha: u8) -> u32 {
    let ([r, g, b], _) = color.rgba();
    u32::from_be_bytes([r, g, b, alpha])
}
pub fn paint_marks(
    items: &[LocalMark],
    pages: std::ops::Range<usize>,
    z: f64,
    mut add: impl FnMut(usize, TextRect, u32),
) {
    let start = items.partition_point(|m| m.annotation.page < pages.start);
    for item in items[start..]
        .iter()
        .take_while(|m| m.annotation.page < pages.end)
    {
        let a = &item.annotation;
        match &a.mark {
            Mark::Highlight(lines) => {
                for &r in lines {
                    add(a.page, r, tint(a.color, (a.color.rgba().1 * 255.) as u8));
                }
            }
            Mark::Underline(lines) | Mark::Strikeout(lines) => {
                for &r in lines {
                    let y = r.y
                        + if matches!(a.mark, Mark::Underline(_)) {
                            r.height
                        } else {
                            r.height / 2.
                        };
                    add(
                        a.page,
                        TextRect {
                            y,
                            height: (1.7 / z).max(r.height * 0.04),
                            ..r
                        },
                        tint(a.color, 243),
                    );
                }
            }
            // 备注是可交互的页边图钉，在 note_pins 中用 GPUI 元素呈现。
            Mark::Note { .. } | Mark::Ink { .. } => {}
        }
    }
}

impl WorkspaceWindow {
    pub fn note_pins(
        &self,
        id: TabId,
        view: &ViewportState,
        cx: &Context<Self>,
    ) -> Vec<impl IntoElement + use<>> {
        let s = doc(cx, id);
        let z = view.zoom();
        let (width, height, _) = s.dimensions;
        if !s.capabilities().canvas_annotations {
            return vec![];
        }
        let pages = s.pages(view);
        let marks = app(cx).notes.list(&s.meta);
        let start = marks.partition_point(|m| m.annotation.page < pages.start);
        let mut pins = vec![];
        for m in marks[start..]
            .iter()
            .take_while(|m| m.annotation.page < pages.end)
        {
            let a = &m.annotation;
            let Mark::Note {
                position: (x, y),
                text,
            } = &a.mark
            else {
                continue;
            };
            let p = s.layout.page_rect(a.page, z);
            let b = s.layout.rotation(a.page).rect(
                TextRect {
                    x: *x,
                    y: *y,
                    width: 0.,
                    height: 0.,
                },
                s.meta.pages[a.page],
            );
            let x = p.x + b.x * z - view.scroll_x;
            let y = p.y + b.y * z - view.scroll_y;
            if x < 0. || x > width || y < 0. || y > height {
                continue;
            }
            let text = text.clone();
            let key = a.id;
            pins.push(
                row()
                    .id(("pin", key as usize))
                    .absolute()
                    .left(px((x - 25.).max(0.) as f32))
                    .top(px((y - 4.) as f32))
                    .justify_center()
                    .size(px(19.))
                    .rounded(px(6.))
                    .shadow_sm()
                    .bg(rgba(tint(a.color, 250)))
                    .cursor_pointer()
                    .hover(|r| r.bg(rgb(0xffdd7e)))
                    .active(|s| s.bg(rgb(0xf3bb53)))
                    .map(|r| self.icon_events(r, anim::IconId("pin", "note", key as usize), cx))
                    .child(self.glyph(
                        anim::IconId("pin", "note", key as usize),
                        14.,
                        false,
                        rgb(0x49331d),
                        cx,
                    ))
                    .tooltip(move |_, cx| cx.new(|_| Tip::text(text.clone())).into())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.act(Cmd::Mark(Annotate::Note(Some(key))), w, cx)
                    })),
            );
        }
        pins
    }
    // 输入即同步到所属标签，不能等清 Modal 才猜测刚才编辑的是哪一本。
    pub fn stage_note(&self, cx: &mut App) {
        let (Modal::Note(key), Some(id)) = (self.modal, self.nav.reading()) else {
            return;
        };
        let Some((tab, book)) = self.note_owner else {
            return;
        };
        if tab != id {
            return;
        }
        let a = state(cx);
        let Some(s) = a
            .sessions
            .get_mut(&id)
            .and_then(TabEntry::pdf_mut)
            .filter(|s| s.meta.id == book)
        else {
            return;
        };
        let body = self.field.value.clone();
        let existed = key.and_then(|k| a.notes.list(&s.meta).iter().find(|m| m.annotation.id == k));
        if body.is_empty() && key.is_none()
            || existed
                .is_some_and(|m| matches!(&m.annotation.mark,Mark::Note{text,..} if *text==body))
        {
            s.note_draft = None;
            return;
        }
        let mut insert = s.note_draft.as_ref().and_then(|d| d.insert.clone());
        if key.is_none()
            && insert.is_none()
            && let (Some((page, _)), Some(r)) = (&s.selection.text, s.selection.lines.first())
        {
            insert = Some(Annotation {
                id: 0,
                page: *page,
                color: Color::Amber,
                mark: Mark::Note {
                    position: (r.x, r.y),
                    text: String::new(),
                },
            });
        }
        if let Some(Annotation {
            mark: Mark::Note { text, .. },
            ..
        }) = &mut insert
        {
            *text = body.trim().into();
        }
        s.note_draft = Some(Box::new(Draft {
            key,
            book,
            body,
            insert,
            revision: pdf_edit::revision(),
            composing: self.field.is_composing(),
        }));
    }
    pub fn restore_note(&mut self, id: TabId, cx: &App) {
        if let Some(d) = tab(cx, id).pdf().and_then(|s| s.note_draft.as_ref()) {
            self.note_owner = Some((id, d.book));
            self.modal = Modal::Note(d.key);
            self.field = Default::default();
            self.field.set(&d.body);
        }
    }
    pub fn commit_note(&mut self, key: Option<u64>, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.nav.reading() else {
            return false;
        };
        let Some(s) = app(cx).sessions.get(&id).and_then(TabEntry::pdf) else {
            return false;
        };
        if self.note_owner != Some((id, s.meta.id)) || self.modal != Modal::Note(key) {
            return false;
        }
        if self.field.value.trim().is_empty() || self.field.is_composing() {
            self.notify(tr("请先完成备注输入"), cx);
            return false;
        }
        self.stage_note(cx);
        if let Err(e) = save_note(id, cx) {
            self.notify(trf!("标注未保存：{e:#}", [e]), cx);
            return false;
        }
        self.modal = Modal::None;
        edit(cx, id).selection.clear();
        cx.refresh_windows();
        true
    }
    pub fn annotate(&mut self, action: Annotate, w: &mut Window, cx: &mut Context<Self>) {
        use Annotate::*;
        let Some(id) = self.nav.reading() else { return };
        let s = doc(cx, id);
        let marks = app(cx).notes.list(&s.meta);
        match action {
            Note(existing) => {
                if s.note_draft.is_some() {
                    self.restore_note(id, cx);
                    return;
                }
                self.note_owner = Some((id, s.meta.id));
                self.field = Default::default();
                if let Some(key) = existing
                    && let Some(m) = marks.iter().find(|m| m.annotation.id == key)
                    && let Mark::Note { text, .. } = &m.annotation.mark
                {
                    self.field.set(text);
                }
                self.modal = Modal::Note(existing);
                w.focus(&self.focus, cx);
            }
            Locate(key) => {
                let Some(m) = marks.iter().find(|m| m.annotation.id == key) else {
                    return;
                };
                let page = m.annotation.page;
                if page >= s.meta.pages.len() {
                    return;
                }
                let anchor = match &m.annotation.mark {
                    Mark::Note {
                        position: (x, y), ..
                    } => Some(TextRect {
                        x: *x,
                        y: *y,
                        width: 0.,
                        height: 0.,
                    }),
                    Mark::Highlight(r) | Mark::Underline(r) | Mark::Strikeout(r) => {
                        r.first().copied()
                    }
                    Mark::Ink { strokes, .. } => {
                        strokes
                            .first()
                            .and_then(|v| v.first())
                            .map(|&(x, y)| TextRect {
                                x: x * s.meta.pages[page].width,
                                y: y * s.meta.pages[page].height,
                                width: 0.,
                                height: 0.,
                            })
                    }
                };
                let s = edit(cx, id);
                s.remember_jump();
                let start = s.displayed();
                s.jump(page);
                if let Some(r) = anchor {
                    let z = s.view.zoom();
                    let p = s.layout.page_rect(page, z);
                    let b = s.layout.rotation(page).rect(r, s.meta.pages[page]);
                    s.view.scroll_y = p.y + b.y * z - s.dimensions.1 * 0.3;
                    s.view.scroll_x = p.x + b.x * z - s.dimensions.0 * 0.2;
                    s.constrain();
                }
                s.animate_to(start);
                s.advance();
                s.selection.clear();
                state(cx).remember(id);
                // 页码变化交给显示帧统一决定是否唤醒底栏。
            }
            _ => {
                if matches!(action, Undo | Redo)
                    && !app(cx).notes.can_history(s.meta.id, action == Redo)
                {
                    return self.notify(
                        if action == Undo {
                            tr("本次打开后没有可撤销的标注")
                        } else {
                            tr("没有可重做的标注")
                        },
                        cx,
                    );
                }
                let a = state(cx);
                let s = a.sessions[&id].pdf().unwrap();
                let result = a.notes.commit(s, action, None, None);
                if let Err(e) = result {
                    self.message = Some(trf!("标注未保存：{e:#}", [e]));
                } else {
                    edit(cx, id).selection.clear();
                }
                cx.refresh_windows();
            }
        }
        cx.notify();
    }
    /// 选区跨多行时以最上方可见行定位，优先放在上方；贴近顶栏时让位到下方。
    pub fn selection_tools(
        &self,
        id: TabId,
        v: &ViewportState,
        w: &Window,
        cx: &Context<Self>,
    ) -> Option<Div> {
        use Annotate::*;
        let s = doc(cx, id);
        let t = theme(cx);
        let caps = s.capabilities();
        let note = matches!(self.modal, Modal::Note(_));
        if (!note && !caps.text_selection) || (note && !caps.canvas_annotations) {
            return None;
        }
        let editing = matches!(self.modal, Modal::Note(Some(_)));
        if (!note
            && (!prefs(cx).show_selection_bar
                || self.modal != Modal::None
                || s.selection.lines.is_empty()))
            || self.drag.is_some()
        {
            return None;
        }
        let left = self.active_left() + self.chrome.drawer_width() + 8.;
        let top = self.active_top(cx) + self.deck_top(id, cx) + 6.;
        let extensions: Vec<_> = app(cx)
            .mods
            .catalog
            .commands(asakoview_plugin::Placement::Selection)
            .collect();
        let extra = match extensions.len() {
            0 => 0.,
            1 | 2 => extensions.len() as f32 * 36. + 14.,
            _ => 46.,
        };
        let width = if note {
            336.
        } else if caps.canvas_annotations {
            307. + extra
        } else {
            84. + extra
        };
        let available = (self.content_width(id, w, cx) - 16.).max(1.);
        let width = f32::min(width, available);
        let bottom_limit =
            self.pane_top(id, cx) + self.pane_height(id, w, cx) - self.deck_bottom(id, cx);
        let (x, y) = if editing {
            (left + 8., top + 8.)
        } else if note && s.selection.text.is_none() {
            (left + 8., top + 8.)
        } else {
            let (page, _) = s.selection.text.as_ref()?;
            if !note && !s.pages(v).contains(page) {
                return None;
            }
            let z = v.zoom();
            let p = s.layout.page_rect(*page, z);
            let mut visible = s.selection.lines.iter().filter_map(|&r| {
                let b = s.layout.rotation(*page).rect(r, s.meta.pages[*page]);
                let x = p.x + b.x * z - v.scroll_x;
                let y = p.y + b.y * z - v.scroll_y;
                let (vw, vh, _) = s.dimensions;
                if x >= vw || x + b.width * z < 0. || y >= vh || y + b.height * z < 0. {
                    return None;
                }
                Some((
                    ((x.max(0.) + (x + b.width * z).min(vw)) / 2.) as f32
                        + self.active_left()
                        + self.chrome.drawer_width(),
                    y as f32 + self.active_top(cx),
                    (y + b.height * z) as f32 + self.active_top(cx),
                ))
            });
            // 右键可以从已滚出屏幕的选区写备注，编辑框仍须可见。
            let (x, y, bottom) = visible
                .next()
                .or_else(|| note.then_some((left + width / 2., top, top)))?;
            let end = visible.fold(bottom, |b, r| b.max(r.2));
            (
                x - width / 2.,
                if y - 54. >= top { y - 54. } else { end + 8. },
            )
        };
        let right =
            (self.active_left() + self.chrome.drawer_width() + self.content_width(id, w, cx)
                - width
                - 8.)
                .max(left);
        let shell = row()
            .absolute()
            .occlude()
            .left(px(x.clamp(left, right)))
            .top(px(y.clamp(top, (bottom_limit - 53.).max(top))))
            .h(px(43.))
            .w(px(width))
            .px(px(7.))
            .justify_center()
            .rounded(px(12.))
            .border_1()
            .border_color(t.line)
            .bg(t.elevated)
            .shadow_lg();
        // 窄栏的整排批注按钮可以横向滚动，不借用隔壁文档或轨道的点击区。
        let mut tools = row()
            .id(("selection-options", id))
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_x_scroll();
        if note {
            tools = tools
                .gap_2()
                .child(icon("note", 16.).text_color(t.accent))
                .child(self.editor(tr("添加本地备注…"), cx))
                .child(self.button_in(
                    anim::IconId("selection", "check", 0),
                    tr("保存备注|Enter"),
                    Cmd::Mark(Save),
                    true,
                    cx,
                ))
                .child(self.button_in(
                    anim::IconId("selection", "delete", 0),
                    tr("放弃备注草稿"),
                    Cmd::DiscardNote,
                    false,
                    cx,
                ));
        } else {
            tools = tools.child(self.button_in(
                anim::IconId("selection", "copy", 0),
                tr("复制|Ctrl+C"),
                Cmd::Copy,
                false,
                cx,
            ));
            tools = tools.child(self.button_in(
                anim::IconId("selection", "web", 0),
                tr("用 Bing 搜索所选文字 ↗"),
                Cmd::WebSearch,
                false,
                cx,
            ));
            if caps.canvas_annotations {
                tools = tools.child(line(t)).child(swatches(self, cx));
                tools = tools
                    .child(line(t))
                    .child(self.button_in(
                        anim::IconId("selection", "underline", 0),
                        tr("下划线"),
                        Cmd::Mark(Underline),
                        false,
                        cx,
                    ))
                    .child(self.button_in(
                        anim::IconId("selection", "strike", 0),
                        tr("删除线"),
                        Cmd::Mark(Strike),
                        false,
                        cx,
                    ))
                    .child(self.button_in(
                        anim::IconId("selection", "note", 0),
                        tr("添加备注"),
                        Cmd::Mark(Note(None)),
                        false,
                        cx,
                    ));
            }
            if !extensions.is_empty() {
                tools = tools.child(line(t));
                if extensions.len() > 2 {
                    tools = tools.child(self.button_in(
                        anim::IconId("selection", "puzzle", 0),
                        tr("划词 Mod"),
                        Cmd::Extensions(asakoview_plugin::Placement::Selection),
                        false,
                        cx,
                    ));
                } else {
                    for (i, j, c) in extensions {
                        let title = c.title.clone();
                        let label = match c.id.as_str() {
                            "quote" => "MD".into(),
                            "count" => tr("字数").into(),
                            _ => title.chars().take(2).collect::<String>(),
                        };
                        tools = tools.child(
                            row()
                                .id(gpui::SharedString::from(format!("ext-{i}-{j}")))
                                .w(px(35.))
                                .h(px(27.))
                                .justify_center()
                                .text_color(t.accent)
                                .text_size(ui_size(12.))
                                .rounded_md()
                                .hover(move |s| s.bg(t.soft))
                                .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                                .cursor_pointer()
                                .child(label)
                                .tooltip(move |_, cx| cx.new(|_| Tip::text(title.clone())).into())
                                .on_click(cx.listener(overlays::catalog_click(Cmd::Run(i, j), cx))),
                        );
                    }
                }
            }
        }
        Some(shell.child(tools))
    }

    pub fn marks_panel(&self, id: TabId, cx: &Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let mut list = col()
            .id("marks")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_2();
        for item in app(cx).notes.list(&doc(cx, id).meta) {
            let a = &item.annotation;
            let key = a.id;
            let (label, note) = match &a.mark {
                Mark::Highlight(_) => (tr("高亮"), None),
                Mark::Underline(_) => (tr("下划线"), None),
                Mark::Strikeout(_) => (tr("删除线"), None),
                Mark::Note { text, .. } => (tr("备注"), Some(text.clone())),
                Mark::Ink { .. } => (tr("墨迹"), None),
            };
            let tint = rgba(tint(a.color, 255));
            let actions = row()
                .opacity(0.)
                .group_hover("mark", |r| r.opacity(1.))
                .when(note.is_some(), |r| {
                    r.child(self.button_in(
                        anim::IconId("marks", "ink", key as usize),
                        tr("编辑备注"),
                        Cmd::Mark(Annotate::Note(Some(key))),
                        false,
                        cx,
                    ))
                })
                .child(self.button_in(
                    anim::IconId("marks", "delete", key as usize),
                    tr("删除标注"),
                    Cmd::Mark(Annotate::Delete(key)),
                    false,
                    cx,
                ));
            let head = row()
                .gap(px(8.))
                .text_color(t.muted)
                .text_size(ui_size(12.))
                .child(
                    div()
                        .bg(t.chrome)
                        .rounded_full()
                        .px(px(8.))
                        .py(px(2.))
                        .child(trf!("第 {} 页", a.page + 1)),
                )
                .child(label)
                .child(div().flex_1())
                .child(actions);
            // 备注正文和原文分别排版。点击摘录定位；编辑、删除在独立命中区，不会同时跳页。
            let text = item.excerpt.clone();
            let excerpt = col()
                .id(("excerpt", key as usize))
                .w_full()
                .gap(px(7.))
                .py(px(5.))
                .line_height(px(20.))
                .cursor_pointer()
                .when(!text.is_empty(), |r| {
                    r.child(
                        div()
                            .w_full()
                            .line_clamp(3)
                            .overflow_hidden()
                            .child(text.clone()),
                    )
                })
                .when_some(note, |r, n| {
                    r.child(
                        div()
                            .w_full()
                            .bg(t.chrome)
                            .rounded(px(7.))
                            .p(px(7.))
                            .child(n),
                    )
                })
                .tooltip(move |_, cx| cx.new(|_| Tip::text(text.clone())).into())
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.act(Cmd::Mark(Annotate::Locate(key)), w, cx)
                }));
            list = list.child(
                col()
                    .id(("mark", key as usize))
                    .group("mark")
                    .relative()
                    .flex_none()
                    .pl(px(14.))
                    .pr(px(8.))
                    .py(px(7.))
                    .mb(px(9.))
                    .border_1()
                    .border_color(t.line)
                    .rounded(px(12.))
                    .bg(t.elevated)
                    .hover(move |r| r.border_color(mix(t.line, tint, 0.65)).shadow_sm())
                    .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top(px(12.))
                            .bottom(px(12.))
                            .w(px(3.))
                            .bg(tint)
                            .rounded_full(),
                    )
                    .child(head)
                    .child(excerpt),
            );
        }
        self.side_list(
            id,
            list.track_scroll(&self.list.0.borrow().base_handle)
                .min_w_0()
                .h_full(),
            cx,
        )
    }
}

impl Notes {
    pub fn layer(&self, path: &Path) -> Option<NativeLayer> {
        self.notebook.layers.get(path).cloned()
    }
    pub fn dirty(&self, path: &Path) -> bool {
        self.notebook.layers.get(path).map_or_else(
            || self.notebook.books.get(path).is_some_and(|m| !m.is_empty()),
            |l| l.dirty,
        )
    }
    pub fn edited(
        &mut self,
        meta: &DocumentMetadata,
        snapshot: &asakoview_core::pdf_edit::EditSnapshot,
    ) -> anyhow::Result<()> {
        if snapshot.marks.is_empty()
            && !self.notebook.layers.contains_key(&meta.path)
            && self.original(meta).is_empty()
        {
            return Ok(());
        }
        let after = snapshot.marks.clone();
        let before = self
            .notebook
            .books
            .insert(meta.path.clone(), after.clone())
            .unwrap_or_default();
        self.histories.remove(&meta.id);
        self.revision += 1;
        self.notebook
            .layers
            .insert(meta.path.clone(), snapshot.committed_layer());
        self.enqueue(&meta.path, Some(Edit { before, after }))
    }
    fn saved(
        &mut self,
        meta: &DocumentMetadata,
        snapshot: Vec<LocalMark>,
        mut layer: NativeLayer,
    ) -> anyhow::Result<()> {
        let current = self.list(meta);
        layer.dirty = current != snapshot;
        // 成功写回磁盘后，收缩 layer.pages 为「本次实际写回的标注页 ∪ 写回期间新产生的标注页」，
        // 避免历史曾标注后删除的空页永久滞留，拖慢后续打开与写回校验。
        layer.pages = snapshot
            .iter()
            .chain(current.iter())
            .map(|m| m.annotation.page)
            .collect();
        self.notebook.layers.insert(meta.path.clone(), layer);
        if let Some(h) = self.histories.get_mut(&meta.id) {
            h.baseline = Some(snapshot);
        }
        self.enqueue(&meta.path, None)
    }
}
impl WorkspaceWindow {
    pub fn save_pdf(&mut self, copy: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else { return };
        if !copy {
            return self.write_pdf(id, None, w, cx);
        }
        let path = &doc(cx, id).meta.path;
        let picker = cx.prompt_for_new_path(
            path.parent().unwrap_or(Path::new(".")),
            Some(&if doc(cx, id).deck.is_some() {
                format!("{}.pdf", filename(path))
            } else {
                trf!("{} - 标注.pdf", filename(path))
            }),
        );
        cx.spawn_in(w, async move |this, cx| {
            let result = picker.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update_in(cx, |this, w, cx| match result {
                Ok(Some(mut path)) => {
                    let appended = path.extension().is_none();
                    if appended {
                        path.set_extension("pdf");
                        // 系统对话框仅确认了用户输入的名字，补扩展名后不能悄悄覆盖另一份文件。
                        if path.try_exists().unwrap_or(true) {
                            return this
                                .notify(tr("副本已存在，请在对话框中指定完整 PDF 文件名"), cx);
                        }
                    }
                    if !path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
                    {
                        return this.notify(tr("副本扩展名应为 .pdf"), cx);
                    }
                    match save::Destination::picked(path, appended) {
                        Ok(target) => this.write_pdf(id, Some(target), w, cx),
                        Err(e) => this.notify(save::failure(&e.into()), cx),
                    }
                }
                Ok(None) => {}
                Err(e) => this.notify(trf!("保存对话框：{e}", [e]), cx),
            });
        })
        .detach();
    }
    pub fn write_pdf(
        &mut self,
        id: TabId,
        copy: Option<save::Destination>,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let a = state(cx);
        if a.blocked() {
            return;
        }
        let Some(s) = a.sessions.get(&id).and_then(TabEntry::pdf) else {
            return;
        };
        let meta = s.meta.clone();
        if meta.kind == DocumentKind::Presentation {
            if let (Some(reader), Some(target)) = (&s.deck, copy) {
                let source = reader.copy.clone();
                return self.export_deck(source, target.path, cx);
            }
            return self.notify(tr("演示文稿为只读"), cx);
        }
        if a.notes.edits.values().any(|e| e.original.path == meta.path) {
            return self.notify(tr("请先完成 PDF 编辑"), cx);
        }
        if let Some(e) = a.notes.error.clone() {
            return self.notify(e, cx);
        }
        if copy
            .as_ref()
            .is_some_and(|t| save::same_original(&meta.path, &t.path))
        {
            return self.notify(tr("副本不能覆盖原文件，请选择其他路径"), cx);
        }
        let target = copy.as_ref().map(|t| file_key(&t.path));
        if let Some(key) = &target
            && (a.writing.contains(key)
                || a.sessions
                    .values()
                    .any(|e| e.path().is_some_and(|p| file_key(&p) == *key)))
        {
            return self.notify(tr("另一个文档正在使用这个路径"), cx);
        }
        if !a.notes.saving.insert(meta.path.clone()) {
            return self.notify(tr("正在保存这本书"), cx);
        }
        if let Some(key) = &target {
            a.writing.insert(key.clone());
        }
        let marks = a.notes.list(&meta).to_vec();
        let mut layer = a.notes.layer(&meta.path).unwrap_or_default();
        layer.pages.extend(marks.iter().map(|m| m.annotation.page));
        let export = copy.is_some();
        let rx = a.engine.as_ref().unwrap().save_annotations_with_target(
            meta.id,
            copy.map(|target| (target.path, target.baseline.into())),
            layer.clone(),
            marks.clone(),
        );
        self.notify(tr("正在写入并校验 PDF…"), cx);
        let window = w.window_handle().downcast::<WorkspaceWindow>();
        cx.spawn(async move |this, cx| {
            let result = rx.recv().await.map_err(anyhow::Error::from).and_then(|r| r);
            // 即使切换标签或关闭发起窗口，也只提交原文档的那份快照。
            let (msg, written) = cx.update(|cx| {
                let a = state(cx);
                a.notes.saving.remove(&meta.path);
                if let Some(key) = target {
                    a.writing.remove(&key);
                }
                let written = !export && result.is_ok();
                let msg = match result {
                    Err(e) => save::failure(&e),
                    Ok(()) if export => tr("已另存带标注副本 · 原书未改动").into(),
                    Ok(()) => match a.notes.saved(&meta, marks, layer) {
                        Ok(()) if meta.kind == DocumentKind::Epub => {
                            tr("标注已保存到阅读副本 · 原书未改动").into()
                        }
                        Ok(()) => tr("已保存到 PDF").into(),
                        Err(e) => trf!("PDF 已写入，本地状态保存失败：{e}", [e]),
                    },
                };
                // 本地矢量层负责实时显示标注，后端同步版本戳但沿用旧句柄的隐藏层；
                // 原地写回不改变纸面底图，无需全量驱逐该书 GPU 纹理引起整屏闪白重载。
                cx.refresh_windows();
                (msg, written)
            });
            let _ = this.update(cx, |this, cx| {
                if written && this.nav.reading() == Some(id) {
                    this.ui
                        .icons
                        .get_mut()
                        .kick(anim::IconId("toolbar", "save", 0));
                }
                this.notify(msg, cx)
            });
            if written && let Some(h) = window {
                let _ = h.update(cx, |this, w, cx| {
                    this.hook(id, asakoview_plugin::Hook::SaveDocument, w, cx)
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod persistence {
    use super::*;
    fn add(notes: &mut Notes, s: &DocumentSession) -> anyhow::Result<()> {
        notes.commit(
            s,
            Annotate::Save,
            None,
            Some(Annotation {
                id: 0,
                page: 1,
                color: Color::Rose,
                mark: Mark::Ink {
                    width: 2.,
                    strokes: vec![vec![(0., 0.), (0.5, 0.5)]],
                },
            }),
        )
    }

    #[test]
    fn rename_between_queued_edits_keeps_both_marks() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("annotations.toml");
        let mut notes = Notes::load(path.clone());
        let mut s = test_session();
        add(&mut notes, &s)?;
        let old = s.meta.path.clone();
        let new = PathBuf::from("改名.pdf");
        notes.rename_book(old.clone(), new.clone())?;
        Arc::make_mut(&mut s.meta).path = new.clone();
        add(&mut notes, &s)?;
        notes.shutdown();
        let disk = Notebook::load(&path)?;
        assert_eq!(disk.books[&new].len(), 2);
        assert!(!disk.books.contains_key(&old) && !disk.layers.contains_key(&old));
        assert_eq!(disk, notes.notebook);
        Ok(())
    }

    #[test]
    fn erase_only_ink_as_one_persisted_edit() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("annotations.toml");
        let mut notes = Notes::load(path.clone());
        let s = test_session();
        add(&mut notes, &s)?;
        notes.commit(
            &s,
            Annotate::Save,
            None,
            Some(Annotation {
                id: 0,
                page: 1,
                color: Color::Rose,
                mark: Mark::Note {
                    position: (42., 12.),
                    text: "不能擦掉".into(),
                },
            }),
        )?;
        add(&mut notes, &s)?;
        let original = notes.list(&s.meta).to_vec();
        let ids = original.iter().map(|m| m.annotation.id).collect();
        notes.erase_ink(&s, &ids)?;
        assert_eq!(notes.list(&s.meta), &original[1..2]);
        let revision = notes.revision;
        notes.erase_ink(&s, &ids)?;
        assert_eq!(notes.revision, revision);
        notes.commit(&s, Annotate::Undo, None, None)?;
        assert_eq!(notes.list(&s.meta), original);
        notes.commit(&s, Annotate::Redo, None, None)?;
        assert_eq!(notes.list(&s.meta), &original[1..2]);
        notes.shutdown();
        assert_eq!(Notebook::load(&path)?, notes.notebook);
        Ok(())
    }
    #[test]
    fn memory_only_edit_blocks_real_exit_not_ordinary_save() -> anyhow::Result<()> {
        let mut notes = Notes::default();
        let s = test_session();
        assert!(notes.memory_warning.is_none());
        add(&mut notes, &s)?;
        assert!(notes.memory_warning.take().unwrap().contains("内存"));
        add(&mut notes, &s)?;
        assert!(notes.memory_warning.is_none());
        assert!(notes.dirty(&s.meta.path) && !notes.busy());
        assert!(notes.unpersisted() && notes.pause()().is_err());
        notes.saving.insert(s.meta.path.clone());
        assert!(notes.busy());
        Ok(())
    }

    #[test]
    fn sidecar_drains_ordered_edits_and_baseline() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("annotations.toml");
        let mut notes = Notes::load(path.clone());
        let s = test_session();
        for _ in 0..8 {
            add(&mut notes, &s)?;
        }
        notes.commit(&s, Annotate::Undo, None, None)?;
        notes.commit(&s, Annotate::Redo, None, None)?;
        notes.commit(
            &s,
            Annotate::Delete(notes.list(&s.meta)[2].annotation.id),
            None,
            None,
        )?;
        notes.saved(
            &s.meta,
            notes.list(&s.meta).to_vec(),
            notes.layer(&s.meta.path).unwrap(),
        )?;
        notes.shutdown();
        assert!(!notes.unpersisted());
        assert_eq!(Notebook::load(&path)?, notes.notebook);
        assert!(!notes.dirty(&s.meta.path));
        assert_eq!(notes.list(&s.meta).len(), 7);
        Ok(())
    }

    #[test]
    fn save_while_editing_keeps_each_documents_undo_point() -> anyhow::Result<()> {
        let mut notes = Notes::default();
        let first = test_session();
        let mut second = test_session();
        let meta = Arc::make_mut(&mut second.meta);
        meta.id = DocumentId(2);
        meta.path = "second.pdf".into();
        add(&mut notes, &first)?;
        let snapshot = notes.list(&first.meta).to_vec();
        let layer = notes.layer(&first.meta.path).unwrap();
        add(&mut notes, &second)?;
        add(&mut notes, &first)?;
        // 写回期间新画的笔迹不在送给 PDFium 的快照里。收到完成通知后应仍可撤销。
        notes.saved(&first.meta, snapshot.clone(), layer)?;
        assert!(notes.dirty(&first.meta.path));
        notes.commit(&first, Annotate::Undo, None, None)?;
        assert!(!notes.dirty(&first.meta.path));
        assert_eq!(notes.list(&first.meta), snapshot);
        assert_eq!(notes.list(&second.meta).len(), 1);
        notes.commit(&second, Annotate::Undo, None, None)?;
        assert!(!notes.dirty(&second.meta.path));
        notes.commit(&first, Annotate::Undo, None, None)?;
        assert!(notes.dirty(&first.meta.path) && notes.list(&first.meta).is_empty());
        notes.commit(&first, Annotate::Redo, None, None)?;
        assert_eq!(notes.list(&first.meta), snapshot);
        assert!(!notes.dirty(&first.meta.path));
        Ok(())
    }

    #[test]
    fn highlight_and_note_undo_as_one_across_windows() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("annotations.toml");
        let mut notes = Notes::load(path.clone());
        let mut s = test_session();
        let line = TextRect {
            x: 5.,
            y: 10.,
            width: 12.,
            height: 12.,
        };
        s.selection.lines.push(line);
        s.selection.range = 0..1;
        s.selection.text = Some((
            2,
            PageText {
                chars: vec![CharBox {
                    ch: '月',
                    bounds: Some(line),
                }],
            }
            .into(),
        ));
        notes.commit(
            &s,
            Annotate::HighlightNote(Color::Sky),
            Some((None, "月色".into())),
            None,
        )?;
        let pair = notes.list(&s.meta).to_vec();
        assert_eq!(pair.len(), 2);
        assert_eq!(pair[0].excerpt, "月");
        let key = pair[1].annotation.id;
        let mut peer = test_session();
        peer.owner = 2u64.into();
        notes.commit(
            &peer,
            Annotate::Save,
            Some((Some(key), "新备注".into())),
            None,
        )?;
        notes.commit(&peer, Annotate::Delete(key), None, None)?;
        for _ in 0..2 {
            notes.commit(&s, Annotate::Undo, None, None)?;
        }
        assert_eq!(notes.list(&s.meta), pair);
        notes.commit(&peer, Annotate::Undo, None, None)?;
        assert!(notes.list(&s.meta).is_empty() && !notes.can_history(s.meta.id, false));
        notes.commit(&s, Annotate::Redo, None, None)?;
        assert_eq!(notes.list(&s.meta), pair);
        add(&mut notes, &peer)?;
        assert!(!notes.can_history(s.meta.id, true));
        notes.shutdown();
        assert_eq!(Notebook::load(&path)?, notes.notebook);
        Ok(())
    }

    #[test]
    fn failed_replace_reports_error_without_discarding_ink() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("annotations.toml");
        let mut notes = Notes::load(path.clone());
        std::fs::create_dir(&path)?;
        let s = test_session();
        add(&mut notes, &s)?;
        assert!(notes.pause()().is_err());
        assert!(notes.unpersisted());
        std::fs::remove_dir(&path)?;
        notes.resume(path.clone());
        notes.pause()()?;
        assert!(!notes.unpersisted());
        assert_eq!(Notebook::load(&path)?, notes.notebook);
        assert_eq!(notes.list(&s.meta).len(), 1);
        Ok(())
    }
}

/// 临时备注保存锚点而非整页 PageText；拆窗时随 TabEntry 移交。
pub struct Draft {
    pub book: DocumentId,
    pub key: Option<u64>,
    pub body: String,
    pub revision: u64,
    insert: Option<Annotation>,
    composing: bool,
}
pub fn save_note(id: TabId, cx: &mut App) -> anyhow::Result<()> {
    let a = state(cx);
    let s = a.sessions.get_mut(&id).and_then(TabEntry::pdf_mut).unwrap();
    let Some(d) = s.note_draft.as_ref() else {
        return Ok(());
    };
    anyhow::ensure!(
        d.book == s.meta.id
            && !d.composing
            && !d.body.trim().is_empty()
            && (d.key.is_some() || d.insert.is_some()),
        tr("请先完成备注输入")
    );
    a.notes.commit(
        s,
        Annotate::Save,
        Some((d.key, d.body.trim().into())),
        d.insert.clone(),
    )?;
    s.note_draft = None;
    Ok(())
}
