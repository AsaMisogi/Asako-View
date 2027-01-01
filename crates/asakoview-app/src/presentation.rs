//! 阅读副本是缓存，不是第二份打开的文档。只有此模块持有 PDF 路径；对外始终使用源文件。
//! 打开和切换使用相同的校验路径，切换失败不会销毁仍可阅读的会话。
use super::*;
use anyhow::{Context as _, Result, bail, ensure};
use asakoview_office::presentation::{self as engine, DeckInfo, Issue, Warning};
use std::{
    fs,
    sync::{Mutex, Weak},
};
mod converter;
use converter::Mode;
mod panel;
#[cfg(test)]
mod tests;

pub struct CopyInfo {
    key: u64,
    mode: Mode,
    pub(crate) info: Arc<DeckInfo>,
    pdf: PathBuf,
    // 持久缓存不可写时将临时目录的寿命绑定到最后一个标签。
    _temp: Option<tempfile::TempDir>,
}
#[derive(Default)]
struct Selection {
    focused: bool,
    page: usize,
    anchor: usize,
    head: usize,
}
pub struct Reader {
    pub copy: Arc<CopyInfo>,
    open: bool,
    pub(crate) busy: bool,
    selection: Selection,
    ppt: bool,
    lo: bool,
}
impl Reader {
    pub fn new(copy: Arc<CopyInfo>, open: bool) -> Self {
        Self {
            copy,
            open,
            busy: false,
            selection: Default::default(),
            ppt: Mode::PowerPoint.available(),
            lo: Mode::LibreOffice.available(),
        }
    }
    #[cfg(feature = "smoke")]
    pub fn notes_page(&self) -> Option<usize> {
        self.copy
            .info
            .slides
            .iter()
            .position(|s| !s.notes.is_empty())
    }
    pub(crate) fn restore_notes(&mut self, open: bool) {
        self.open = open;
        self.clear_selection();
    }
    pub fn clear_selection(&mut self) {
        self.selection = Selection::default()
    }
    pub(crate) fn notes_focused(&self, page: usize) -> bool {
        self.open && self.selection.focused && self.selection.page == page
    }
    pub fn selected(&self, page: usize) -> Option<String> {
        let Selection {
            page: p,
            anchor: a,
            head: b,
            ..
        } = self.selection;
        if self.open && p == page && a != b {
            Some(
                self.copy
                    .info
                    .slides
                    .get(p)?
                    .notes
                    .get(a.min(b)..a.max(b))?
                    .into(),
            )
        } else {
            None
        }
    }
}
pub fn error(e: &anyhow::Error) -> &'static str {
    match e.downcast_ref::<Issue>() {
        Some(Issue::Empty) => tr("这份演示文稿没有幻灯片。"),
        Some(Issue::Protected) => tr("文件已加密或受保护。请在原应用中解锁并另存副本。"),
        Some(Issue::Limit) => tr("演示文稿超出安全读取上限，请拆分后打开。"),
        Some(Issue::Font) => tr("系统字体不可用，请检查 Windows 字体。"),
        _ => tr("无法读取演示文稿。请检查文件是否损坏，或用原应用另存为 PPTX。"),
    }
}
fn outline(deck: &DeckInfo) -> Vec<OutlineItem> {
    let mut items = Vec::new();
    let mut group = "";
    for (page, s) in deck.slides.iter().enumerate() {
        if group != s.section {
            group = &s.section;
            if !group.is_empty() {
                items.push(OutlineItem {
                    page: Some(page),
                    title: group.into(),
                    depth: 0,
                })
            }
        }
        let mut title = if s.title.is_empty() {
            format!("{} {}", tr("幻灯片"), page + 1)
        } else {
            s.title.clone()
        };
        if s.hidden {
            title = format!("{} · {title}", tr("隐藏页"))
        }
        items.push(OutlineItem {
            page: Some(page),
            title,
            depth: usize::from(!group.is_empty()),
        });
    }
    items
}
fn save_copy(pdf: &Path, target: &Path) -> Result<()> {
    ensure!(
        target
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf")),
        Issue::Invalid
    );
    let mut stage = tempfile::NamedTempFile::new_in(target.parent().context(Issue::Invalid)?)?;
    std::io::copy(&mut fs::File::open(pdf)?, stage.as_file_mut())?;
    stage.persist_noclobber(target)?;
    Ok(())
}

fn validate(engine: &PdfEngine, path: &Path, info: &DeckInfo) -> Result<DocumentMetadata> {
    let meta = engine.open(path.into()).recv_blocking()??;
    if meta.pages.is_empty()
        || meta.pages.len() != info.slides.len()
        || meta.pages.iter().any(|p| {
            ((p.width / p.height) / (info.width as f64 / info.height as f64) - 1.).abs() > 0.015
        })
    {
        drop(engine.close(meta.id));
        bail!(tr("导出页数或比例不符，已保留当前页面。"))
    }
    Ok(meta)
}
type Jobs = Vec<((u64, Mode), Weak<Mutex<()>>)>;
fn job(key: (u64, Mode)) -> Arc<Mutex<()>> {
    static JOBS: Mutex<Jobs> = Mutex::new(Vec::new());
    let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    jobs.retain(|(_, v)| v.strong_count() > 0);
    if let Some(lock) = jobs
        .iter()
        .find(|(k, _)| *k == key)
        .and_then(|(_, v)| v.upgrade())
    {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    jobs.push((key, Arc::downgrade(&lock)));
    lock
}
pub fn open(
    engine: &PdfEngine,
    path: &Path,
    cache: Option<&Path>,
) -> Result<(DocumentMetadata, Arc<CopyInfo>)> {
    prepare(engine, path, cache, Mode::Native, None)
}
fn prepare(
    engine: &PdfEngine,
    path: &Path,
    cache: Option<&Path>,
    mode: Mode,
    base: Option<&CopyInfo>,
) -> Result<(DocumentMetadata, Arc<CopyInfo>)> {
    let source = path.canonicalize()?;
    let key = ebook::stable_identity(&source)?;
    ensure!(
        base.is_none_or(|b| b.key == key),
        tr("原稿已变更，请重新打开。")
    );
    let lock = job((key, mode));
    let _hold = lock.lock().unwrap_or_else(|e| e.into_inner());
    ensure!(
        ebook::stable_identity(&source)? == key,
        tr("原稿已变更，请重新打开。")
    );
    let mut temp = None;
    let parent = match cache
        .map(|d| d.join("presentations"))
        .filter(|d| fs::create_dir_all(d).is_ok())
    {
        Some(dir) => dir,
        None => {
            temp = Some(tempfile::tempdir()?);
            temp.as_ref().unwrap().path().to_owned()
        }
    };
    let mut target = parent.join(format!("v1-{key:016x}-{mode:?}"));
    let load = |dir: &Path| -> Result<(DeckInfo, DocumentMetadata)> {
        let json = dir.join("deck.json");
        ensure!(json.metadata()?.len() <= 32 << 20, Issue::Limit);
        let info: DeckInfo = serde_json::from_reader(fs::File::open(json)?)?;
        ensure!(
            info.width > 0. && info.height > 0. && info.slides.len() <= 4096,
            Issue::Invalid
        );
        let meta = validate(engine, &dir.join("slides.pdf"), &info)?;
        Ok((info, meta))
    };
    let (info, mut meta) = if let Ok(hit) = load(&target) {
        hit
    } else {
        let stage = match tempfile::tempdir_in(&parent) {
            Ok(stage) => stage,
            Err(_) => tempfile::tempdir()?,
        };
        let output = stage.path().join("slides.pdf");
        let info = if mode == Mode::Native {
            let (info, bytes) = engine::paginate(&source)?;
            fs::write(&output, bytes)?;
            info
        } else {
            let mut info = (*base.context(Issue::Invalid)?.info).clone();
            let work = tempfile::tempdir_in(stage.path())?;
            converter::export(mode, &source, work.path(), info.legacy)?;
            fs::rename(work.path().join("slides.pdf"), &output)?;
            for slide in &mut info.slides {
                slide.warnings.clear()
            }
            info
        };
        ensure!(
            ebook::stable_identity(&source)? == key,
            tr("原稿已变更，请重新打开。")
        );
        serde_json::to_writer(fs::File::create(stage.path().join("deck.json"))?, &info)?;
        // Windows 上先关闭验证句柄，再原子发布整个目录。旧缓存若损坏或被占用，不覆盖它。
        let check = validate(engine, &output, &info)?;
        engine.close(check.id).recv_blocking()??;
        if fs::rename(stage.path(), &target).is_err() {
            target = stage.path().to_owned();
            temp = Some(stage);
        }
        load(&target)?
    };
    meta.kind = DocumentKind::Presentation;
    meta.path = path.into();
    meta.title = None;
    meta.author = None;
    meta.outline = outline(&info);
    Ok((
        meta,
        Arc::new(CopyInfo {
            key,
            mode,
            info: Arc::new(info),
            pdf: target.join("slides.pdf"),
            _temp: temp,
        }),
    ))
}
pub fn same(a: &Option<Arc<CopyInfo>>, s: &DocumentSession) -> bool {
    match (a, &s.deck) {
        (Some(a), Some(b)) => a.key == b.copy.key && a.mode == b.copy.mode,
        (None, None) => true,
        _ => false,
    }
}

pub fn components(cx: &Context<WorkspaceWindow>) -> Div {
    let t = theme(cx);
    let status = |m: Mode| {
        if m.available() {
            tr("已安装")
        } else {
            tr("未检测到")
        }
    };
    div()
        .flex()
        .flex_col()
        .flex_none()
        .p_4()
        .gap_2()
        .rounded_lg()
        .bg(t.surface)
        .border_1()
        .border_color(t.line)
        .child(
            row()
                .gap_2()
                .child(icon("presentation", 18.).text_color(t.accent))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tr("演示文稿")),
                )
                .child(div().flex_1())
                .child(div().text_color(t.accent).child(tr("内置离线版式"))),
        )
        .child(div().text_color(t.muted).child(tr(
            "PPTX 离线阅读，旧版 PPT 提供基础预览。仅在主动选择时调用本机转换器。",
        )))
        .child(
            row()
                .gap_4()
                .child(format!("PowerPoint · {}", status(Mode::PowerPoint)))
                .child(format!("LibreOffice · {}", status(Mode::LibreOffice))),
        )
}

impl WorkspaceWindow {
    fn enhance(&mut self, id: TabId, mode: Mode, w: &mut Window, cx: &mut Context<Self>) {
        let Some(reader) = edit(cx, id).deck.as_mut() else {
            return;
        };
        if reader.busy || reader.copy.mode == mode {
            return;
        }
        reader.busy = true;
        let base = reader.copy.clone();
        let engine = app(cx).engine.clone().unwrap();
        let dir = app(cx).data_dir.clone();
        let old = doc(cx, id).meta.clone();
        let path = old.path.clone();
        cx.spawn_in(w, async move |this, cx| {
            let backend = engine.clone();
            let result = cx
                .background_spawn(async move {
                    prepare(&backend, &path, dir.as_deref(), mode, Some(&base))
                })
                .await;
            let mut orphan = result.as_ref().ok().map(|(m, _)| m.id);
            let _ = this.update_in(cx, |this, w, cx| {
                let owner = cx.entity_id();
                let Some(s) = state(cx)
                    .sessions
                    .get_mut(&id)
                    .and_then(TabEntry::pdf_mut)
                    .filter(|s| s.meta.id == old.id)
                else {
                    return;
                };
                let reader = s.deck.as_mut().unwrap();
                reader.busy = false;
                let (meta, copy) = match result {
                    Ok(pair) => pair,
                    Err(e) => {
                        if this.nav.reading() == Some(id) {
                            // 只展示预先翻译的错误，不把私有缓存路径和 COM 错误透传到界面。
                            let msg = e
                                .downcast_ref::<&'static str>()
                                .copied()
                                .unwrap_or_else(|| tr("原版式转换失败，已保留当前页面。"));
                            this.notify(msg, cx)
                        }
                        cx.notify();
                        return;
                    }
                };
                // 只替换同一 owner 的原标签。关闭、拆窗或转入提取文字时，不把焦点抢回来。
                if s.owner != owner || s.source.active {
                    return;
                }
                let page = s.current();
                let zoom_state = std::mem::take(&mut s.zoom_state);
                let dims = s.dimensions;
                let visible = s.visible;
                let deck = Reader::new(copy, s.deck.as_ref().unwrap().open);
                let generation = s.search_generation.wrapping_add(1);
                s.invalidate_content();
                let mut new =
                    DocumentSession::new(Arc::new(meta), cx.entity_id(), window_prefs(w, cx));
                new.deck = Some(deck);
                new.search_generation = generation;
                new.dimensions = dims;
                new.visible = visible;
                restore_slide(&mut new, page, zoom_state);
                *edit(cx, id) = new;
                orphan = None;
                let a = state(cx);
                a.opens += 1;
                a.cache.dirty = true;
                if !a
                    .sessions
                    .values()
                    .filter_map(TabEntry::pdf)
                    .any(|s| s.meta.id == old.id)
                {
                    drop(engine.close(old.id));
                    let images = a.cache.lru.remove_where(|k| k.0.document == old.id);
                    release(images, Some(w), cx);
                }
                cx.notify();
            });
            if let Some(id) = orphan {
                drop(engine.close(id))
            }
        })
        .detach();
    }
    pub fn export_deck(&mut self, copy: Arc<CopyInfo>, target: PathBuf, cx: &mut Context<Self>) {
        let key = file_key(&target);
        if app(cx).blocked() || !state(cx).writing.insert(key.clone()) {
            return self.notify(tr("另一个文档正在使用这个路径"), cx);
        }
        // 新建而非覆盖：同时挡住错后缀、大小写别名、符号链接及指向原件的硬链接。
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { save_copy(&copy.pdf, &target) })
                .await;
            cx.update(|cx| state(cx).writing.remove(&key));
            let _ = this.update(cx, |this, cx| {
                this.notify(
                    if result.is_ok() {
                        tr("已另存为 PDF 副本")
                    } else {
                        tr("无法保存副本，请选择未使用的 PDF 文件名。")
                    },
                    cx,
                )
            });
        })
        .detach();
    }
}

/// 切换兼容/原版式可能更改幻灯片的长宽比；保留用户手动目标值，适配模式按新纸面重算。
pub(crate) fn restore_slide(s: &mut DocumentSession, page: usize, zoom: zoom_policy::State) {
    s.zoom_state = zoom;
    s.open_page(page, None);
}
