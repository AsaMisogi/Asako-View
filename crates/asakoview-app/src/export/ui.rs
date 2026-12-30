use super::*;
use crate::{
    Modal, TabContent, WorkspaceWindow, app, file_key, pdf_edit, save, state, tab, theme::*,
};
use gpui::{App, Context, Div, Window, div, prelude::*, px};
mod panel;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum SaveRoute {
    Rebind,
    Copy,
    Annotated,
    Draft,
    Edition,
    Compose,
    Fragment,
}
#[derive(Clone, Copy, Default)]
pub(super) struct Source {
    pub kind: Option<DocumentKind>,
    pub rich: Option<RichViewKind>,
    pub fragment: bool,
    pub edit: bool,
    pub dirty: bool,
    pub marked: bool,
    pub count: usize,
    pub remote: bool,
}
impl Source {
    pub fn route(self) -> SaveRoute {
        use DocumentKind::*;
        match self.kind {
            _ if self.fragment => SaveRoute::Fragment,
            Some(Image) if self.edit => SaveRoute::Compose,
            Some(Image) => SaveRoute::Copy,
            Some(Epub) if self.rich.is_some() => SaveRoute::Copy,
            Some(Epub | Comic | Presentation) => SaveRoute::Edition,
            Some(Pdf) if self.edit => SaveRoute::Draft,
            Some(Pdf) if self.dirty => SaveRoute::Annotated,
            Some(Pdf) => SaveRoute::Copy,
            _ => SaveRoute::Rebind,
        }
    }
    pub(super) fn read(id: TabId, cx: &App) -> Self {
        let e = tab(cx, id);
        let notes = &app(cx).notes;
        match &e.content {
            TabContent::Text(s) => {
                let f = s.file.borrow();
                Self {
                    kind: Some(f.kind),
                    rich: Some(f.rich),
                    fragment: f.block.is_some() || f.forced_text,
                    ..Default::default()
                }
            }
            TabContent::Pdf(s) => Self {
                kind: Some(s.meta.kind),
                edit: notes.edits.contains_key(&s.meta.id),
                dirty: e.dirty(notes) || notes.dirty(&s.meta.path),
                marked: !notes.list(&s.meta).is_empty(),
                count: notes
                    .edits
                    .get(&s.meta.id)
                    .map_or(s.meta.pages.len(), |d| d.snapshot.pages.len()),
                ..Default::default()
            },
            TabContent::Picture(p) => Self {
                kind: Some(DocumentKind::Image),
                edit: p.editor.active(),
                remote: p.online(),
                ..Default::default()
            },
            _ => Self::default(),
        }
    }
    fn photo(self) -> bool {
        self.kind == Some(DocumentKind::Image)
    }
    fn book(self) -> bool {
        self.kind == Some(DocumentKind::Workbook)
    }
    fn md(self) -> bool {
        self.rich == Some(RichViewKind::Markdown)
    }
    fn native(self) -> bool {
        matches!(
            self.rich,
            Some(RichViewKind::XmlTree | RichViewKind::JsonTree)
        )
    }
    fn issue(self, t: Target) -> Option<&'static str> {
        if self.remote {
            return Some(tr("网络图集没有本地原件，请先打开本地文件"));
        }
        if self.photo() && matches!(t, Pdf | Txt | Excel | Csv) {
            return Some(tr("图片没有可提取的文字，可导出纯图片 PDF、图片或图像清单"));
        }
        None
    }
    pub(super) fn capture(
        self,
        id: TabId,
        target: Target,
        cx: &App,
    ) -> Result<(Document, PathBuf)> {
        let e = tab(cx, id);
        let mut path = e.path().unwrap_or_else(|| PathBuf::from(e.title()));
        let original = target == Original;
        let document = match &e.content {
            TabContent::Picture(p) if self.edit => {
                let (src, doc, full) = p.editor.export_snapshot()?;
                path = src;
                Document::Photo(Photo::Edited(Box::new((doc, full))))
            }
            TabContent::Picture(p) => {
                let (src, stamp) = p.print_source().context(tr("请等待原图加载完成"))?;
                path = src;
                let stamp = stamp.map(|s| s.version());
                if original {
                    Document::Original(path.clone(), stamp)
                } else {
                    Document::Photo(Photo::File(path.clone(), stamp))
                }
            }
            TabContent::Pdf(s) => {
                let a = app(cx);
                ensure!(!a.notes.reopen.contains(&s.meta.id), tr("请先完成当前操作"));
                let engine = a.engine.clone().context(tr("请先完成当前操作"))?;
                if original && self.kind == Some(DocumentKind::Pdf) {
                    Document::PdfBytes(engine, s.meta.id, path.clone())
                } else if original {
                    Document::Original(path.clone(), None)
                } else {
                    Document::Fixed(Pinned {
                        engine,
                        id: s.meta.id,
                        draft: a.notes.edits.get(&s.meta.id).map(|e| e.snapshot.clone()),
                        layer: a.notes.layer(&s.meta.path),
                        marks: a.notes.list(&s.meta).to_vec(),
                        deck: s.deck.as_ref().map(|r| r.copy.clone()),
                    })
                }
            }
            TabContent::Text(s) => {
                let f = s.file.borrow();
                if original {
                    Document::Original(path.clone(), f.stamp.map(|s| s.version()))
                } else {
                    let root = f
                        .book_media
                        .clone()
                        .unwrap_or_else(|| path.parent().unwrap_or(Path::new(".")).to_path_buf());
                    Document::Flow(Flow {
                        text: f.buf.text().to_owned(),
                        rich: f.rich,
                        code: f.kind == DocumentKind::Code
                            || matches!(
                                f.rich,
                                RichViewKind::Html
                                    | RichViewKind::Css
                                    | RichViewKind::Svg
                                    | RichViewKind::JsonTree
                                    | RichViewKind::XmlTree
                            ),
                        sep: f.separator,
                        root,
                        office: f.office.clone(),
                        row: f.buf.line_of(s.flow.head),
                    })
                }
            }
            _ => bail!(tr("没有可导出的内容")),
        };
        Ok((document, path))
    }
}

fn export_reason(e: &anyhow::Error) -> String {
    use asakoview_office::presentation::{Issue, PaperError};
    if let Some(err) = e.downcast_ref::<PaperError>() {
        return match err {
            PaperError::Margins => tr("纸张边距或字号无效").into(),
            PaperError::Empty => tr("没有可导出的内容").into(),
            PaperError::LineTooLong => tr("单行过长，请开启代码折行").into(),
            PaperError::MissingGlyph(ch) => trf!(
                "缺少可嵌入的字形：{}",
                format!("U+{:04X} ({ch})", *ch as u32)
            ),
        };
    }
    if let Some(issue) = e.downcast_ref::<Issue>() {
        match issue {
            Issue::Font => return tr("系统字体不可用，请检查 Windows 字体。").into(),
            Issue::Limit => return tr("输出文件过大，请分段导出").into(),
            _ => {}
        }
    }
    // 旧 PDF 后端的权限消息属于独立的共享保存通道。
    match e.to_string().as_str() {
        "此 PDF 不允许提取" | "源页禁止提取" => tr("此 PDF 不允许提取").into(),
        "导出页码越界" => tr("页码超出范围").into(),
        "文档已关闭" => tr("文档已关闭").into(),
        _ => crate::diagnostics::reason(e),
    }
}
#[derive(Default)]
enum Status {
    #[default]
    Idle,
    Picking,
    Running(Arc<AtomicBool>, usize, usize),
    Failed(String),
    Done(PathBuf),
}
#[derive(Default)]
pub(crate) struct State {
    source: Source,
    id: TabId,
    save: bool,
    o: Options,
    more: bool,
    chapter: bool,
    collapsed: bool,
    status: Status,
}
impl Drop for State {
    fn drop(&mut self) {
        if let Status::Running(stop, ..) = &self.status {
            stop.store(true, Ordering::Release)
        }
    }
}
impl State {
    #[cfg(windows)]
    pub fn bar_visible(&self) -> bool {
        matches!(
            self.status,
            Status::Running(..) | Status::Failed(_) | Status::Done(_)
        )
    }
    pub fn has_range(&self) -> bool {
        !self.save
            && (self.source.count > 0
                || self.source.photo() && !self.source.edit
                || !self.source.photo()
                    && (self.source.md() && !self.o.source
                        || self.o.pixels()
                        || self.o.target == Pdf))
    }
    fn switch(&mut self, t: Target) {
        let s = self.source;
        let mut o = Options {
            target: t,
            ..Default::default()
        };
        if s.fragment && t == Txt {
            o.source = true;
        }
        o.fixed = (s.photo() || s.count > 0) && matches!(t, Word | Slides);
        o.paper = usize::from(!(t == Scan && (s.photo() || s.count > 0)));
        if t == Csv {
            o.crlf = true;
            o.encoding = TextEncoding::Utf8Bom;
        }
        if t == Json {
            o.shape = if s.native() {
                Shape::Native
            } else if s.book() || matches!(s.rich, Some(RichViewKind::Delimited(_))) {
                Shape::Records
            } else {
                Shape::Document
            };
        }
        self.o = o;
        self.chapter = s.md() && !matches!(t, Pdf | Scan | Image);
        self.more = false;
    }
    #[cfg(test)]
    pub(super) fn completed(&self) -> Result<bool> {
        match &self.status {
            Status::Failed(e) => bail!("{e}"),
            Status::Done(_) => Ok(true),
            _ => Ok(false),
        }
    }
    fn busy(&self) -> bool {
        matches!(self.status, Status::Picking | Status::Running(..))
    }
}
impl WorkspaceWindow {
    pub(crate) fn begin_output(&mut self, save: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else { return };
        let source = Source::read(id, cx);
        if source.remote {
            return self.notify(tr("网络图集没有本地原件，请先打开本地文件"), cx);
        }
        if tab(cx, id).flow().is_some_and(|f| f.marked.is_some()) {
            return self.notify(tr("请先确认输入法候选词"), cx);
        }
        if let Some(book) = self.editing_pdf(cx)
            && !pdf_edit::prepare_output(book, cx)
        {
            return self.notify(tr("请先确认输入法候选词"), cx);
        }
        self.finish_block(cx);
        if save {
            match source.route() {
                SaveRoute::Rebind => return self.save_text(id, true, w, cx),
                SaveRoute::Compose => return self.save_picture_copy(id, w, cx),
                SaveRoute::Annotated => return self.save_pdf(true, w, cx),
                _ => {}
            }
        }
        if self.output.busy() {
            return self.notify(tr("已有导出任务，请先等待或取消"), cx);
        }
        self.output = State::default();
        self.output.source = source;
        self.output.id = id;
        self.output.save = save;
        let target = if save {
            match source.route() {
                SaveRoute::Draft => Pdf,
                SaveRoute::Edition if source.marked || source.dirty => Pdf,
                _ => Original,
            }
        } else if source.photo() {
            Image
        } else if source.book() {
            Excel
        } else {
            Pdf
        };
        self.output.switch(target);
        self.field = Default::default();
        self.modal = Modal::Export;
        w.focus(&self.focus, cx);
        if save && matches!(source.route(), SaveRoute::Copy | SaveRoute::Draft) {
            self.submit_output(w, cx);
        }
        cx.notify();
    }
    pub(crate) fn close_export(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.modal = Modal::None;
        self.field = Default::default();
        w.focus(&self.focus, cx);
        cx.notify();
    }
    pub(crate) fn submit_output(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.output.busy() || self.field.is_composing() {
            return;
        }
        let s = &mut self.output;
        let id = s.id;
        if self.nav.reading() != Some(id) {
            return self.close_export(w, cx);
        }
        if let Some(reason) = s.source.issue(s.o.target) {
            return self.notify(reason, cx);
        }
        if s.has_range() {
            if s.chapter || s.source.md() && !s.o.pixels() && s.o.target != Pdf {
                s.o.chapters = self.field.value.trim().into();
                s.o.range.clear();
            } else {
                s.o.range = self.field.value.trim().into();
                s.o.chapters.clear();
            }
        }
        let mut opts = s.o.clone();
        if !s.has_range() {
            opts.chapters.clear();
            opts.range.clear();
        }
        if !opts.chapters.is_empty() && !s.source.md() {
            opts.chapters.clear();
        }
        let (doc, path) = match s.source.capture(id, opts.target, cx) {
            Ok(pair) => pair,
            Err(e) => return self.notify(e.to_string(), cx),
        };
        let ext = if opts.target == Original {
            path.extension().and_then(|s| s.to_str()).unwrap_or("")
        } else {
            opts.ext()
        }
        .to_owned();
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let mut name = format!("{stem}{}", tr("-副本"));
        if !ext.is_empty() {
            name.push('.');
            name.push_str(&ext);
        }
        let picker = cx.prompt_for_new_path(
            path.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
            Some(&name),
        );
        s.status = Status::Picking;
        self.close_export(w, cx);
        cx.spawn(async move |this, cx| {
            let result = picker.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                this.output.status = Status::Idle;
                let mut path = match result {
                    Ok(Some(p)) => p,
                    Ok(None) => return,
                    Err(e) => return this.notify(save::failure(&e), cx),
                };
                if path.extension().is_none() && !ext.is_empty() {
                    path.set_extension(&ext);
                }
                let actual = path.extension().and_then(|s| s.to_str()).unwrap_or("");
                if !actual.eq_ignore_ascii_case(&ext)
                    && !(opts.target == Image
                        && matches!(
                            (opts.codec, actual.to_ascii_lowercase().as_str()),
                            (Codec::Jpeg, "jpeg") | (Codec::Tiff, "tif")
                        ))
                {
                    return this.output_failure(tr("扩展名与输出格式不符，请重新选择"), cx);
                }
                this.start_output(doc, opts, path, cx)
            });
        })
        .detach();
    }
    fn output_failure(&mut self, msg: &str, cx: &mut Context<Self>) {
        self.output.status = Status::Failed(msg.to_owned());
        cx.notify();
    }
    pub(super) fn start_output(
        &mut self,
        doc: Document,
        opts: Options,
        dest: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let key = file_key(&dest);
        if app(cx)
            .sessions
            .values()
            .any(|s| s.path().is_some_and(|p| file_key(&p) == key))
            || !state(cx).writing.insert(key.clone())
        {
            return self.output_failure(tr("另一个文档正在使用这个路径"), cx);
        }
        let (tx, rx) = async_channel::bounded(1);
        let stop = Arc::new(AtomicBool::new(false));
        self.output.status = Status::Running(stop.clone(), 0, 0);
        cx.notify();
        let progress = Progress {
            tx: Some(tx),
            stop: stop.clone(),
        };
        let task = cx.background_spawn(async move { run(doc, &opts, &dest, &progress) });
        cx.spawn(async move |this, cx| {
            while let Ok((i, n)) = rx.recv().await {
                let _ = this.update(cx, |v, cx| {
                    v.output.status = Status::Running(stop.clone(), i, n);
                    cx.notify();
                });
            }
            let result = task.await;
            cx.update(|cx| {
                state(cx).writing.remove(&key);
            });
            let _ = this.update(cx, |v, cx| {
                v.output.collapsed = false;
                match result {
                    Ok(path) => {
                        v.output.status = Status::Done(path);
                        v.notify(
                            if v.output.save {
                                tr("已另存副本")
                            } else {
                                tr("导出完成")
                            },
                            cx,
                        );
                    }
                    Err(_) if stop.load(Ordering::Acquire) => {
                        v.output.status = Status::Idle;
                        v.notify(tr("已取消"), cx);
                    }
                    Err(e) => {
                        let reason = export_reason(&e);
                        let msg = if v.output.save {
                            save::failure(&e)
                        } else {
                            trf!("导出失败：{}", reason)
                        };
                        v.output_failure(&msg, cx)
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
