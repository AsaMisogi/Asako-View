//! 标签是生命周期边界，文件才是撤销栈与存盘点的边界。拆窗只转移 owner，
//! 不重建输入位置、后台任务或 GPU 资源。Rc 只在 GPUI 主线程使用。
use super::*;
use asakoview_text::encoding::SourceStamp;
use asakoview_text::{
    FileFormat, HighlightState, MarkdownDoc, SyntaxLang, TextBuffer, TextOutlineItem,
};
use std::{cell::RefCell, ops::Range, rc::Rc};
use text_editor::Flow;

pub struct TabEntry {
    pub owner: gpui::EntityId,
    pub tree: Option<Box<tree::Tree>>,
    pub content: TabContent,
}
// 会话在标签表中按值保存，只有新开/关闭才移动；PDF 的渲染回调直接借用会话。
#[allow(clippy::large_enum_variant)]
pub enum TabContent {
    Home,
    /// 视图与原生标签共用激活、拖动和关闭逻辑，但绝不能进入 PDF/文本命令通道。
    Extension(extensions::Page),
    Picture(picture::Picture),
    Pdf(DocumentSession),
    Text(TextSession),
}
pub fn tab(cx: &App, id: TabId) -> &TabEntry {
    &app(cx).sessions[&id]
}
pub fn tab_mut(cx: &mut App, id: TabId) -> &mut TabEntry {
    state(cx).sessions.get_mut(&id).expect("标签已关闭")
}

/// 界面文案按内容区分，书签和插件仍使用原有的 Reading / Source。
pub fn mode_labels(kind: DocumentKind) -> [&'static str; 2] {
    match kind {
        DocumentKind::Pdf => [tr("页面"), tr("提取文字")],
        DocumentKind::Epub => [tr("阅览"), tr("提取文字")],
        DocumentKind::Presentation => [tr("幻灯片"), tr("提取文字")],
        DocumentKind::Word => [tr("阅览"), tr("正文")],
        DocumentKind::Workbook => [tr("表格"), tr("数据")],
        _ => [tr("阅览"), tr("源码")],
    }
}

impl TabEntry {
    pub fn is_surface(&self) -> bool {
        matches!(self.content, TabContent::Home | TabContent::Extension(_))
    }
    pub fn mode_labels(&self) -> [&'static str; 2] {
        mode_labels(match &self.content {
            TabContent::Pdf(s) => s.meta.kind,
            TabContent::Text(s) => s.file.borrow().kind,
            _ => DocumentKind::PlainText,
        })
    }

    pub fn mode_command(&self) -> String {
        let [reading, source] = self.mode_labels();
        trf!("切换{reading} / {source}", [reading, source])
    }

    pub fn transfer_to(&mut self, owner: gpui::EntityId, prefs: &WindowPrefs) {
        self.owner = owner;
        if let Some(s) = self.pdf_mut() {
            s.owner = owner;
            s.visible = true;
            s.free_anchor = prefs.free_zoom_anchor;
            if s.capabilities().paginated {
                s.arrange(prefs);
                s.gap(prefs.page_gap);
            }
        }
    }
    pub fn dirty(&self, notes: &annotations::Notes) -> bool {
        match &self.content {
            TabContent::Text(s) => s.file.borrow().is_dirty(),
            TabContent::Pdf(s) => {
                s.note_draft.is_some()
                    || notes.edits.get(&s.meta.id).is_some_and(|e| e.dirty())
                    || s.capabilities().save_back && notes.dirty(&s.meta.path)
            }
            TabContent::Picture(s) => s.editor.dirty(),
            TabContent::Home | TabContent::Extension(_) => false,
        }
    }
    pub fn picture(&self) -> Option<&picture::Picture> {
        if let TabContent::Picture(s) = &self.content {
            Some(s)
        } else {
            None
        }
    }
    pub fn picture_mut(&mut self) -> Option<&mut picture::Picture> {
        if let TabContent::Picture(s) = &mut self.content {
            Some(s)
        } else {
            None
        }
    }
    pub fn page_count(&self) -> usize {
        self.picture().map_or_else(
            || self.pdf().map_or(0, |s| s.meta.pages.len()),
            |s| s.files.len(),
        )
    }
    pub fn pdf(&self) -> Option<&DocumentSession> {
        if let TabContent::Pdf(s) = &self.content {
            Some(s)
        } else {
            None
        }
    }
    pub fn pdf_mut(&mut self) -> Option<&mut DocumentSession> {
        if let TabContent::Pdf(s) = &mut self.content {
            Some(s)
        } else {
            None
        }
    }
    pub fn text(&self) -> Option<&TextSession> {
        if let TabContent::Text(s) = &self.content {
            Some(s)
        } else {
            None
        }
    }
    pub fn text_mut(&mut self) -> Option<&mut TextSession> {
        if let TabContent::Text(s) = &mut self.content {
            Some(s)
        } else {
            None
        }
    }
    pub fn mode(&self) -> ViewMode {
        match &self.content {
            TabContent::Text(s) => s.mode,
            TabContent::Pdf(s) if s.source.active => ViewMode::Source,
            _ => ViewMode::Reading,
        }
    }
    pub fn flow(&self) -> Option<&Flow> {
        match &self.content {
            TabContent::Text(s) => Some(&s.flow),
            TabContent::Pdf(s) if s.source.active => Some(&s.source.flow),
            _ => None,
        }
    }
    pub fn flow_mut(&mut self) -> Option<&mut Flow> {
        match &mut self.content {
            TabContent::Text(s) => Some(&mut s.flow),
            TabContent::Pdf(s) if s.source.active => Some(&mut s.source.flow),
            _ => None,
        }
    }
    pub fn session_path(&self) -> Option<PathBuf> {
        // 混排图集即使当前在本地页也不能被恢复成单张照片或意外还原浏览器的工作目录。
        if self.picture().is_some_and(|p| p.online()) {
            return None;
        }
        self.path()
            .or_else(|| self.tree.as_ref().map(|tree| tree.root.clone()))
    }
    pub fn path(&self) -> Option<PathBuf> {
        match &self.content {
            TabContent::Extension(page) => page.path.clone(),
            TabContent::Text(s) => s.file.borrow().path.clone(),
            TabContent::Pdf(s) => Some(s.meta.path.clone()),
            TabContent::Picture(s) => {
                (!s.online() && !s.path.as_os_str().is_empty()).then(|| s.path.clone())
            }
            _ => None,
        }
    }
    pub fn title(&self) -> String {
        match &self.content {
            TabContent::Extension(page) => page.title.clone(),
            TabContent::Text(s) => s.file.borrow().title(),
            TabContent::Pdf(s) => filename(&s.meta.path),
            TabContent::Picture(s) if s.online() => {
                s.gallery_title().unwrap_or_default().to_owned()
            }
            TabContent::Picture(s) if s.path.as_os_str().is_empty() => tr("批量编辑").into(),
            TabContent::Picture(s) => s
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            _ => self
                .tree
                .as_ref()
                .map_or_else(|| tr("主页").into(), |t| t.title()),
        }
    }
    pub fn capabilities(&self) -> DocumentCapabilities {
        match &self.content {
            TabContent::Text(s) if s.file.borrow().native_ebook() => DocumentCapabilities {
                dual_mode: false,
                editable: false,
                save_back: false,
                text_encoding: false,
                ..DocumentKind::Markdown.capabilities()
            },
            TabContent::Text(s) => s.file.borrow().kind.capabilities(),
            TabContent::Pdf(s) if s.source.active => DocumentCapabilities {
                paginated: true,
                editable: false,
                save_back: false,
                ..DocumentKind::PlainText.capabilities()
            },
            TabContent::Pdf(s) => s.capabilities(),
            TabContent::Picture(_) => DocumentKind::Image.capabilities(),
            _ => Default::default(),
        }
    }
    pub fn query(&self) -> &str {
        if let Some(s) = self.pdf() {
            &s.search.query
        } else {
            &self.text().unwrap().flow.query
        }
    }
    pub fn selection(&self) -> String {
        match &self.content {
            TabContent::Text(s) => s.selected(),
            TabContent::Pdf(s) if s.source.active => s.source.selected(),
            TabContent::Pdf(s) => s
                .selection
                .text
                .as_ref()
                .and_then(|(_, t)| t.selection(s.selection.range.clone()))
                .unwrap_or_default(),
            _ => String::new(),
        }
    }
}
pub type SharedFile = Rc<RefCell<TextFile>>;
pub struct TextFile {
    draft_name: String,
    /// 只有原生电子书才有隔离的媒体根目录。正文只引用缓存中的扁平文件名。
    pub book_media: Option<PathBuf>,
    /// 与正文共享保存点；二进制容器永远不经过编码/换行转换。
    pub office: Option<Arc<asakoview_office::OfficeFile>>,
    pub stamp: Option<SourceStamp>,
    pub path: Option<PathBuf>,
    pub kind: DocumentKind,
    pub block: Option<compat::Block>,
    pub fallback: Option<Arc<compat::Fallback>>,
    pub manual_lang: Option<SyntaxLang>,
    pub lang: SyntaxLang,
    pub format: FileFormat,
    /// 保存点同时包含内容修订和写盘格式；仅转换编码也必须参与关闭保护。
    pub saved_format: FileFormat,
    pub buf: TextBuffer,
    pub preview: Preview,
    pub projecting: bool,
    pub last_typing: Option<(TabId, gpui::EntityId, Instant)>,
    pub saving: bool,
    pub queued: bool,
    pub parse: Option<gpui::Task<()>>,
    pub key: PathBuf,
}
pub struct Preview {
    pub revision: u64,
    pub md: Option<MarkdownDoc>,
    pub pretty: Option<TextBuffer>,
    pub json: JsonMap,
    /// 每次重新加载都隔离本地资源，避免同一路径复用上一次打开的图片。
    pub media_epoch: u64,
    pub invalid: Option<String>,
    pub outline: Vec<TextOutlineItem>,
    /// 目录按源码定位，微缩轨按渲染块定位；在解析线程完成两者的映射。
    pub heading_items: Vec<usize>,
    pub source_outline: Option<Vec<TextOutlineItem>>,
    pub stats: asakoview_text::TextStats,
    pub states: Vec<HighlightState>,
    // 微缩条使用后台解析阶段提取的主色，不在滚轮帧中重跑词法器。
    pub tones: Vec<asakoview_text::TokenKind>,
}
impl Preview {
    pub fn office_outline(&mut self, office: &asakoview_office::OfficeFile, b: &TextBuffer) {
        use asakoview_office::Layout;
        let mut entries = vec![];
        let mut add = |line, level, title| {
            if let Some(byte_offset) = b.line_start(line) {
                entries.push(TextOutlineItem {
                    title,
                    level,
                    line,
                    byte_offset,
                });
            }
        };
        match &office.layout {
            Layout::Workbook(sheets) => {
                for sheet in sheets {
                    add(sheet.start, 1, sheet.name.clone());
                }
            }
            Layout::Word(paragraphs) => {
                for (i, p) in paragraphs.iter().enumerate() {
                    if p.level > 0
                        && let Some(title) = b.line(i)
                    {
                        add(i, p.level, title.to_string());
                    }
                }
            }
        }
        self.outline = entries;
    }
    #[cfg(test)]
    pub fn build(text: &str, lang: SyntaxLang, json: bool, revision: u64) -> Self {
        Self::build_as(text, lang, json, revision, lang == SyntaxLang::Markdown)
    }
    /// 语言选择只影响词法分析，不能把纯文本的阅读视图切换成另一种文档结构。
    pub fn build_as(
        text: &str,
        lang: SyntaxLang,
        json: bool,
        revision: u64,
        markdown: bool,
    ) -> Self {
        Self::project(
            text,
            lang,
            json,
            revision,
            markdown.then(|| MarkdownDoc::for_editor(text)),
        )
    }
    fn project(
        text: &str,
        lang: SyntaxLang,
        json: bool,
        revision: u64,
        mut md: Option<MarkdownDoc>,
    ) -> Self {
        let mut invalid = None;
        let mut map = JsonMap::default();
        let pretty = if json {
            // 使用零分配的 IgnoredAny 校验 JSON 语法，避免大 JSON 额外构建完整 Value DOM 树。
            match serde_json::from_str::<serde::de::IgnoredAny>(text) {
                Ok(_) => Some(TextBuffer::new(&format_json(text, &mut map))),
                Err(e) => {
                    invalid = Some(trf!(
                        "JSON 未完成 · 第 {} 行，第 {} 列　正在显示原文",
                        e.line(),
                        e.column()
                    ));
                    None
                }
            }
        } else {
            None
        };
        let outline = if let Some(m) = &mut md {
            std::mem::take(&mut m.outline)
        } else {
            asakoview_text::extract_outline(pretty.as_ref().map_or(text, TextBuffer::text), lang)
        };
        let heading_items = md.as_ref().map_or_else(Vec::new, |doc| {
            outline
                .iter()
                .map(|mark| {
                    doc.blocks
                        .partition_point(|b| b.source_range.start <= mark.byte_offset)
                        .saturating_sub(1)
                })
                .collect()
        });
        let source_outline = pretty
            .as_ref()
            .map(|_| asakoview_text::extract_outline(text, lang));
        let mut state = HighlightState::default();
        let mut tones = vec![];
        let states = if lang == SyntaxLang::Plain {
            vec![]
        } else {
            pretty
                .as_ref()
                .map_or(text, TextBuffer::text)
                .split('\n')
                .map(|line| {
                    let before = state;
                    let tokens = state.line(lang, line);
                    tones.push(
                        tokens
                            .iter()
                            .find(|t| {
                                !matches!(
                                    t.kind,
                                    asakoview_text::TokenKind::Plain
                                        | asakoview_text::TokenKind::Punctuation
                                )
                            })
                            .map_or(asakoview_text::TokenKind::Plain, |t| t.kind),
                    );
                    before
                })
                .collect()
        };
        Self {
            revision,
            md,
            pretty,
            json: map,
            media_epoch: {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
            invalid,
            outline,
            heading_items,
            source_outline,
            states,
            tones,
            stats: asakoview_text::statistics(text),
        }
    }
}
// 格式化只更改字符串外部空白，避免 Value 重排键、合并重复键或舍入长数字。
fn format_json(s: &str, map: &mut JsonMap) -> String {
    let mut out = String::with_capacity(s.len() + s.len() / 4);
    let mut depth = 0usize;
    let mut quoted = false;
    let mut escaped = false;
    let mut prev = ' ';
    let mut last = (0, 0);
    for (at, ch) in s.char_indices() {
        if quoted {
            out.push(ch);
            last = (at + ch.len_utf8(), out.len());
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = false;
            }
            continue;
        }
        if ch.is_whitespace() {
            continue;
        }
        let closing = matches!(ch, ']' | '}');
        let opening = matches!(prev, '[' | '{');
        if closing {
            depth = depth.saturating_sub(1);
        }
        if (opening != closing) || prev == ',' {
            out.push('\n');
            for _ in 0..depth {
                out.push_str("  ");
            }
        }
        if ch == '"' {
            quoted = true;
        }
        if matches!(ch, '[' | '{') {
            depth += 1;
        }
        map.gap(last, (at, out.len()));
        out.push(ch);
        last = (at + ch.len_utf8(), out.len());
        if ch == ':' {
            out.push(' ');
        }
        prev = ch;
    }
    map.gap(last, (s.len(), out.len()));
    out
}
/// 只为长度变化的空白段记录前后坐标。两个方向都单调，二分找到左断点，
/// 段内等距前进且不越过右断点。字符串内的空格、转义和多字节字符原样映射。
#[derive(Default)]
pub struct JsonMap(Vec<(usize, usize)>);
impl JsonMap {
    fn gap(&mut self, start: (usize, usize), end: (usize, usize)) {
        if end.0 - start.0 != end.1 - start.1 {
            self.0.extend([start, end]);
        }
    }
    pub fn map(&self, at: usize, pretty: bool) -> usize {
        let pair = |(raw, view)| if pretty { (view, raw) } else { (raw, view) };
        let n = self.0.partition_point(|&p| pair(p).0 <= at);
        let (x, y) = if n == 0 { (0, 0) } else { pair(self.0[n - 1]) };
        let pos = y + (at - x);
        self.0.get(n).map_or(pos, |&p| pos.min(pair(p).1))
    }
    // 即时投影和源码应用相同输入。只裁掉被替换段覆盖的断点，后段整体平移；
    // 后台重新排版前连续输入、撤销仍可沿用同一映射。
    pub fn edit(&mut self, raw: Range<usize>, view: Range<usize>, inserted: usize) {
        let left = self
            .0
            .partition_point(|&(x, y)| x < raw.start || y < view.start);
        let right = self
            .0
            .partition_point(|&(x, y)| x <= raw.end && y <= view.end);
        for (x, y) in &mut self.0[right..] {
            *x = x.saturating_sub(raw.len()) + inserted;
            *y = y.saturating_sub(view.len()) + inserted;
        }
        self.0.splice(
            left..right,
            [
                (raw.start, view.start),
                (raw.start + inserted, view.start + inserted),
            ],
        );
    }
}
pub fn file_key(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.into());
    #[cfg(windows)]
    if let Some(s) = absolute.to_str() {
        // 只规范比较键，不改传给系统的文件名。扩展 UNC 去掉前缀后仍应是共享路径，
        // 而不是相对于当前工作目录的 “UNC\server\share”。
        let key = s.to_lowercase();
        if let Some(share) = key.strip_prefix(r"\\?\unc\") {
            return PathBuf::from(format!(r"\\{share}"));
        }
        return PathBuf::from(key.strip_prefix(r"\\?\").unwrap_or(&key));
    }
    absolute
}
impl TextFile {
    /// Text 会话里的 Epub 是只读投影，不冒充可改写的 .md；分页副本属于 Pdf 会话。
    pub fn native_ebook(&self) -> bool {
        self.book_media.is_some()
    }
    pub fn book(path: PathBuf, cache: &Path) -> anyhow::Result<Self> {
        let (text, media) = ebook::native::read(&path, cache)?;
        // 阅读无需补齐可编辑空行或构建逐行语法状态，正文所有权直接交给缓冲区。
        let md = MarkdownDoc::parse(&text);
        let preview = Preview::project(&text, SyntaxLang::Plain, false, 0, Some(md));
        let decoded = asakoview_text::DecodedText {
            text,
            format: FileFormat::default(),
        };
        let mut file = Self::ready(
            Some(path),
            String::new(),
            DocumentKind::Epub,
            SyntaxLang::Plain,
            decoded.into_buffer(),
            preview,
        );
        file.book_media = Some(media);
        Ok(file)
    }
    pub fn load(path: Option<PathBuf>) -> anyhow::Result<Self> {
        Self::load_with(path, None)
    }
    pub fn load_with(
        path: Option<PathBuf>,
        encoding: Option<asakoview_text::TextEncoding>,
    ) -> anyhow::Result<Self> {
        Self::open(path, encoding, tr("未命名.md").into(), false, None)
    }
    /// 草稿名仅用于识别语法、标签和另存为的建议名，不是磁盘路径。
    pub fn draft_name(ext: &str, number: usize) -> String {
        if number == 1 {
            trf!("未命名.{ext}", [ext])
        } else {
            trf!("未命名 {number}.{ext}", [number, ext])
        }
    }
    pub fn draft(name: String) -> anyhow::Result<Self> {
        Self::open(None, None, name, false, None)
    }
    pub fn try_text(path: PathBuf, page: Option<u64>) -> anyhow::Result<Self> {
        Self::open(
            Some(path),
            None,
            String::new(),
            true,
            page.map(|p| (p, None)),
        )
    }
    pub fn open_block(path: PathBuf, mode: compat::Block) -> anyhow::Result<Self> {
        Self::open(
            Some(path),
            Some(mode.encoding),
            String::new(),
            true,
            Some((mode.page, Some(mode))),
        )
    }
    fn open(
        path: Option<PathBuf>,
        encoding: Option<asakoview_text::TextEncoding>,
        draft_name: String,
        trial: bool,
        page: Option<(u64, Option<compat::Block>)>,
    ) -> anyhow::Result<Self> {
        let p = path.as_deref().unwrap_or(Path::new(&draft_name));

        let mut block = None;
        let mut kind = if trial {
            DocumentKind::PlainText
        } else {
            DocumentKind::from_path(p).unwrap_or(DocumentKind::PlainText)
        };
        let mut office = None;
        let mut stamp = None;
        let decoded = if matches!(kind, DocumentKind::Word | DocumentKind::Workbook) {
            let (layout, text) = if path.is_none() {
                asakoview_office::OfficeFile::blank_named(
                    kind == DocumentKind::Workbook,
                    tr("工作表1"),
                )?
            } else {
                asakoview_office::OfficeFile::load(p)?
            };
            office = Some(Arc::new(layout));
            asakoview_text::DecodedText {
                text,
                format: FileFormat::default(),
            }
        } else if path.is_some() {
            let before = SourceStamp::read(p)?;
            let (decoded, chunk) = if let Some((page, Some(mode))) = page {
                compat::read_mode(p, encoding, Some(page), Some(mode))?
            } else {
                compat::read_text(p, encoding, page.map(|x| x.0))?
            };
            anyhow::ensure!(
                SourceStamp::read(p)? == before,
                tr("读取时文件发生变化，请重新打开")
            );
            stamp = Some(before);
            block = chunk;
            if block.is_some() {
                kind = DocumentKind::PlainText;
            }
            decoded
        } else {
            asakoview_text::decode(b"")?
        };
        let lang = if office.is_some() || block.is_some_and(|b| b.binary) {
            SyntaxLang::Plain
        } else {
            SyntaxLang::detect(p, &decoded.text)
        };
        let json = !trial
            && block.is_none()
            && p.extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("json"));
        let mut preview =
            Preview::build_as(&decoded.text, lang, json, 0, kind == DocumentKind::Markdown);
        // Office 的提取结果仍需规范化；纯文本解码器已经处理过换行。
        let (buf, format) = if office.is_some() {
            (TextBuffer::new(&decoded.text), decoded.format)
        } else {
            decoded.into_buffer()
        };
        if let Some(o) = &office {
            preview.office_outline(o, &buf);
        }
        let mut file = Self::ready(path, draft_name, kind, lang, (buf, format), preview);
        file.office = office;
        file.stamp = stamp;
        file.block = block;
        Ok(file)
    }
    fn ready(
        path: Option<PathBuf>,
        draft_name: String,
        kind: DocumentKind,
        lang: SyntaxLang,
        (buf, format): (TextBuffer, FileFormat),
        preview: Preview,
    ) -> Self {
        Self {
            office: None,
            book_media: None,
            stamp: None,
            key: file_key(path.as_deref().unwrap_or(Path::new(&draft_name))),
            draft_name,
            kind,
            lang,
            block: None,
            fallback: None,
            manual_lang: None,
            saved_format: format.clone(),
            format,
            buf,
            path,
            preview,
            projecting: false,
            last_typing: None,
            saving: false,
            queued: false,
            parse: None,
        }
    }
    pub fn title(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.draft_name.clone())
    }
    pub fn is_dirty(&self) -> bool {
        self.buf.is_dirty() || self.format != self.saved_format
    }
    pub fn fresh(&self) -> bool {
        self.buf.revision() == self.preview.revision
    }
    pub fn outline(&self, mode: ViewMode) -> &[TextOutlineItem] {
        if mode == ViewMode::Source
            && let Some(entries) = &self.preview.source_outline
        {
            entries
        } else {
            &self.preview.outline
        }
    }
    pub fn block_range(&self, index: usize) -> Range<usize> {
        let Some(block) = self.preview.md.as_ref().and_then(|m| m.blocks.get(index)) else {
            return 0..self.buf.text().len();
        };
        block.source_range.clone()
    }
    pub fn display(&self, mode: ViewMode) -> &TextBuffer {
        if mode == ViewMode::Reading
            && (self.fresh() || self.projecting)
            && let Some(b) = &self.preview.pretty
        {
            b
        } else {
            &self.buf
        }
    }
}
pub struct InlineEdit {
    pub index: usize,
    pub range: Range<usize>,
}
pub struct TextSession {
    pub jumps: jumps::Trail,
    pub reading: text_view::interaction::Reading,
    pub find: Option<Box<find::Pane>>,
    /// 列窗口按视图独立保存；同一工作簿可在两个窗口同时查看不同列。
    pub first_col: usize,
    pub file: SharedFile,
    pub mode: ViewMode,
    pub flow: Flow,
    pub inline: Option<InlineEdit>,
}
impl TextSession {
    pub fn new(file: SharedFile, c: &AppConfig, restore: bool) -> Self {
        let mut s = Self {
            jumps: Default::default(),
            reading: Default::default(),
            find: None,
            first_col: 0,
            file,
            mode: ViewMode::Reading,
            flow: Flow::default(),
            inline: None,
        };
        let f = s.file.borrow();
        if restore
            && f.block.is_none()
            && let Some(mark) = c
                .text_bookmarks
                .iter()
                .find(|b| f.path.is_some() && file_key(&b.path) == f.key)
        {
            if !f.native_ebook() {
                s.mode = mark.view_mode;
            }
            let buf = f.display(s.mode);
            let offset = if mark.byte_offset <= buf.text().len() {
                mark.byte_offset
            } else {
                (mark.scroll_ratio * buf.text().len() as f64) as usize
            };
            s.flow
                .move_to(buf.text().floor_char_boundary(offset), false);
        }
        s.flow.reset(s.count(&f), s.item(&f, s.flow.head));
        drop(f);
        s
    }
    pub fn markdown<'a>(&'a self, f: &'a TextFile) -> Option<&'a MarkdownDoc> {
        if self.mode != ViewMode::Reading {
            return None;
        }
        // 等解析线程交还新版期间仍用上一帧的块；不能把块号当成行号跳回书首。
        f.preview.md.as_ref()
    }
    /// 输入焦点与语法透视是两件事。划词时也不改变当前布局。
    pub fn syntax_at(&self, index: usize) -> bool {
        self.mode == ViewMode::Reading
            && self.reading.show_syntax
            && self.inline.as_ref().is_some_and(|edit| edit.index == index)
            && self.flow.range().is_empty()
    }
    pub fn editable(&self) -> bool {
        self.mode == ViewMode::Source || self.inline.is_some()
    }
    pub fn count(&self, f: &TextFile) -> usize {
        self.markdown(f).map_or_else(
            || f.display(self.mode).line_count(),
            |m| m.blocks.len().max(1),
        )
    }
    pub fn item(&self, f: &TextFile, byte: usize) -> usize {
        if let Some(m) = self.markdown(f) {
            m.blocks
                .partition_point(|b| b.source_range.start <= byte)
                .saturating_sub(1)
        } else {
            f.display(self.mode).line_of(byte)
        }
    }
    pub fn top(&self, f: &TextFile) -> usize {
        let i = self.flow.list.logical_scroll_top().item_ix;
        if let Some(m) = self.markdown(f) {
            m.blocks.get(i).map_or(0, |b| b.source_range.start)
        } else {
            f.display(self.mode).line_start(i).unwrap_or(0)
        }
    }
    pub fn remember(&self, c: &mut AppConfig) -> bool {
        let f = self.file.borrow();
        let Some(path) = f.path.clone() else {
            return false;
        };
        if f.block.is_some() {
            return false;
        }
        let byte_offset = self.top(&f);
        let mark = TextBookmark {
            path,
            byte_offset,
            scroll_ratio: byte_offset as f64 / f.display(self.mode).text().len().max(1) as f64,
            view_mode: self.mode,
        };
        let key = file_key(&mark.path);
        if let Some(pos) = c
            .text_bookmarks
            .iter()
            .position(|b| file_key(&b.path) == key)
        {
            if c.text_bookmarks[pos] == mark {
                return false;
            }
            c.text_bookmarks.remove(pos);
        }
        c.text_bookmarks.push(mark);
        const MAX_TEXT_BOOKMARKS: usize = 1000;
        if c.text_bookmarks.len() > MAX_TEXT_BOOKMARKS {
            let excess = c.text_bookmarks.len() - MAX_TEXT_BOOKMARKS;
            c.text_bookmarks.drain(..excess);
        }
        true
    }
    pub fn selected(&self) -> String {
        let f = self.file.borrow();
        let range = self.flow.range();
        f.display(self.mode)
            .text()
            .get(range)
            .unwrap_or_default()
            .to_owned()
    }
    pub fn locate(&mut self, byte: usize) {
        let f = self.file.borrow();
        let p = f.display(self.mode).text().floor_char_boundary(byte);
        self.flow.move_to(p, false);
        self.flow.scroll(self.item(&f, p));
    }
    /// 相邻项未进入绘制区时直接查块表，空白行也有独立的源码坐标。
    pub fn adjacent_block(&self, f: &TextFile, up: bool, col: usize) -> Option<usize> {
        let edit = self.inline.as_ref()?;
        let md = self.markdown(f)?;
        let index = if up {
            edit.index.checked_sub(1)?
        } else {
            edit.index + 1
        };
        md.blocks.get(index)?;
        let r = f.block_range(index);
        let row = f.buf.line_of(if up { r.end } else { r.start });
        Some(f.buf.line_col_to_byte(row, col).clamp(r.start, r.end))
    }
    pub fn bind_inline(&mut self, f: &TextFile) {
        if f.native_ebook() || self.mode != ViewMode::Reading {
            return;
        }
        let p = self.flow.head;
        let index = self.item(f, p);
        let range = if self.markdown(f).is_some() {
            let mut r = f.block_range(index);
            // 末尾刚按过 Enter 时，解析器尚未产出空白段，也需要可落笔的一行。
            r.end = r.end.max(p.min(f.buf.text().len()));
            r.start = r.start.min(p);
            r
        } else {
            f.display(self.mode).line_range(index).unwrap_or_default()
        };
        self.inline = Some(InlineEdit { index, range });
    }
    pub fn finish_inline(&mut self) {
        if let Some(edit) = self.inline.take() {
            self.flow.marked = None;
            if edit.index < self.flow.list.item_count() {
                self.flow.list.remeasure_items(edit.index..edit.index + 1);
            }
        }
    }
}
impl WorkspaceWindow {
    pub fn add_text(
        &mut self,
        file: SharedFile,
        activate: bool,
        recent: bool,
        destination: Option<tree::Destination>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = cx.entity_id();
        let a = state(cx);
        a.next_id += 1;
        let id = a.next_id;
        let draft = file.borrow().path.is_none();
        if recent && let Some(path) = file.borrow().path.clone() {
            a.recent(path);
        }
        let mut s = TextSession::new(
            file,
            &a.config,
            a.config
                .prefs(a.routing.scope(owner))
                .restore_reading_position,
        );
        if draft {
            let file = s.file.clone();
            if file.borrow().office.is_some() {
                s.bind_inline(&file.borrow());
            } else {
                s.mode = ViewMode::Source;
            }
        }
        a.sessions.insert(
            id,
            TabEntry {
                owner,
                tree: None,
                content: TabContent::Text(s),
            },
        );
        if draft {
            w.focus(&self.focus, cx);
        }
        self.attach(id, activate, destination, w, cx);
    }
    pub fn current_home(&self, cx: &App) -> Option<TabId> {
        self.nav
            .active
            .filter(|&id| matches!(tab(cx, id).content, TabContent::Home))
    }
    pub fn attach(
        &mut self,
        id: TabId,
        activate: bool,
        destination: Option<tree::Destination>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 树内换文件先读成功，再替换标签。读盘间隙也可能产生新修改，必须在这里复查。
        // 有未存工作时自动保留原标签，无需关闭或丢弃来继续浏览。
        let tree::Destination {
            slot,
            tree: inherited,
            switch_book,
        } = destination.unwrap_or_default();
        let home = slot.filter(|old| {
            self.nav.tabs.contains(old)
                && (activate
                    || switch_book
                    || (self.nav.active != Some(*old)
                        && !self
                            .split
                            .as_ref()
                            .is_some_and(|s| s.visible_ids().any(|t| t == *old))))
        });
        let keep = home.is_some_and(|old| {
            let entry = tab(cx, old);
            entry.dirty(&app(cx).notes)
                || entry.text().is_some_and(|s| s.file.borrow().saving)
                || entry.picture().is_some_and(|p| p.editor.active())
        });
        if let Some(home) = home.filter(|_| !keep)
            && let Some(i) = self.nav.tabs.iter().position(|&t| t == home)
        {
            // 原位成功就移动活树，保留等待期间的新展开和滚动。用户已切签时，
            // 只提交到原槽，不结束另一份正文的编辑，也不退出它所在的分栏。
            if self.nav.active == Some(home) {
                self.finish_block(cx);
            }
            let tree = tab_mut(cx, home).tree.take();
            tab_mut(cx, id).tree = tree.or(inherited);
            self.nav.replace_tab(i, id);
            if let Some(s) = &mut self.split {
                s.attach(id, Some(home));
            }
            if self.nav.active == Some(home) {
                self.nav.active = (!activate && switch_book).then_some(id);
            }
            AppState::retire(home, true, Some(w), cx);
        } else {
            // Ctrl/＋、未保存保护、转后台的书籍，均从点击瞬间的独立快照起步。
            tab_mut(cx, id).tree = inherited;
            self.nav.append_tab(id);
            if let Some(s) = &mut self.split {
                s.attach(id, None);
            }
            if keep {
                self.notify(tr("已保留原标签的编辑，新文件在另一标签打开"), cx);
            }
        }
        if activate {
            self.activate(id, w, cx);
        } else if switch_book
            && self
                .split
                .as_ref()
                .is_some_and(|s| s.visible_ids().any(|t| t == id))
        {
            self.prepare_visible(id, w, cx);
        }
        if !tab(cx, id).is_surface() {
            self.hook(id, asakoview_plugin::Hook::OpenDocument, w, cx);
        }
    }
}
impl AppState {
    pub fn recent(&mut self, path: PathBuf) {
        let key = file_key(&path);
        self.config.recent_files.retain(|p| file_key(p) != key);
        self.config.recent_files.insert(0, path);
        const MAX_RECENT: usize = 100;
        if self.config.recent_files.len() > MAX_RECENT {
            self.config.recent_files.truncate(MAX_RECENT);
        }
        self.save();
    }
    pub fn shared(&self, key: &Path) -> Option<SharedFile> {
        self.sessions
            .values()
            .filter_map(TabEntry::text)
            .find(|s| {
                let f = s.file.borrow();
                f.path.is_some() && f.key == key
            })
            .map(|s| s.file.clone())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn view_labels_match_the_document() {
        use DocumentKind::*;
        assert_eq!(mode_labels(Pdf), ["页面", "提取文字"]);
        assert_eq!(mode_labels(Epub), ["阅览", "提取文字"]);
        assert_eq!(mode_labels(Word), ["阅览", "正文"]);
        assert_eq!(mode_labels(Workbook), ["表格", "数据"]);
        for kind in [Code, PlainText, Markdown] {
            assert_eq!(mode_labels(kind), ["阅览", "源码"]);
        }
    }
    #[test]
    fn json_projection_has_independent_anchors_and_invalid_fallback() {
        let source = r#"{"文":[1,2],"标题":"草稿"}"#;
        let valid = Preview::build(source, SyntaxLang::Json, true, 0);
        assert_eq!(valid.outline.len(), 2);
        assert!(valid.outline[1].line > 0);
        assert_eq!(valid.source_outline.unwrap()[1].line, 0);
        let invalid = Preview::build(&source[1..], SyntaxLang::Json, true, 1);
        assert!(invalid.pretty.is_none() && invalid.invalid.is_some());
    }
    #[test]
    fn roam_during_reparse_keeps_utf8_and_blank_lines() {
        let mut f = TextFile::load(None).unwrap();
        let raw = "# 标题\n\n甲乙\n\n> 引文\n";
        f.buf = TextBuffer::new(raw);
        f.preview = Preview::build(raw, SyntaxLang::Markdown, false, 0);
        let file = Rc::new(RefCell::new(f));
        let mut s = TextSession::new(file.clone(), &AppConfig::default(), true);
        s.flow.move_to(2, false);
        s.bind_inline(&file.borrow());
        let mut f = file.borrow_mut();
        f.buf.replace(2..2, "中");
        let file_ref = &mut *f;
        file_ref
            .preview
            .md
            .as_mut()
            .unwrap()
            .edit_blocks(file_ref.buf.text(), 2..2, 3);
        let second = f.buf.text().find("甲乙").unwrap();
        assert_eq!(s.adjacent_block(&f, false, 0), Some(second - 1));
        s.flow.move_to(second, false);
        s.bind_inline(&f);
        assert_eq!(s.inline.as_ref().unwrap().range, second..second + 6);
        assert_eq!(s.adjacent_block(&f, true, 2), Some(second - 1));
        assert_eq!(s.mode, ViewMode::Reading);
    }
    #[test]
    fn pretty_edits_project_quoted_spaces_and_utf8() {
        let raw = r#"{"标题":"中 文","n":2}"#;
        let mut map = JsonMap::default();
        let view = format_json(raw, &mut map);
        for ch in ["文", "中", "2", " 文"] {
            let a = view.find(ch).unwrap();
            let b = raw.find(ch).unwrap();
            assert_eq!(map.map(a, true), b);
            assert_eq!(map.map(b, false), a);
        }
    }
    #[test]
    fn pretty_keeps_keys_numbers_and_escapes() {
        let s = r#"{"z":1.234567890123456789,"a":"\",:","z":[]}"#;
        assert_eq!(
            format_json(s, &mut JsonMap::default()),
            "{\n  \"z\": 1.234567890123456789,\n  \"a\": \"\\\",:\",\n  \"z\": []\n}"
        );
    }
}

#[test]
fn json_breakpoints_survive_inline_insert_and_undo() {
    let raw = r#"{"标题":"中 文","n":2}"#;
    let mut map = JsonMap::default();
    let view = format_json(raw, &mut map);
    let a = raw.find('中').unwrap();
    let b = view.find('中').unwrap();
    let n = raw.find('2').unwrap();
    let m = view.find('2').unwrap();
    map.edit(a..a, b..b, 3);
    assert_eq!(map.map(m + 3, true), n + 3);
    assert_eq!(map.map(n + 3, false), m + 3);
    map.edit(a..a + 3, b..b + 3, 0);
    assert_eq!(map.map(m, true), n);
    assert_eq!(map.map(n, false), m);
}
