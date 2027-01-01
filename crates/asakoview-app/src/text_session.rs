//! 标签是生命周期边界，文件才是撤销栈与存盘点的边界。拆窗只转移 owner，
//! 不重建输入位置、后台任务或 GPU 资源。Rc 只在 GPUI 主线程使用。
use super::*;
use asakoview_text::encoding::SourceStamp;
use asakoview_text::{
    FileFormat, HighlightState, MarkdownDoc, SyntaxLang, TextBuffer, TextOutlineItem,
};
use asakoview_text::{
    delimited::{Table, detect},
    tree_doc::{Problem, Projection, TreeDoc},
};
use std::{cell::RefCell, ops::Range, rc::Rc};
use text_editor::Flow;

/// 与持久化 DocumentKind、可手选的 SyntaxLang 解耦。后续 HTML/CSS/SVG
/// 只在此处精确匹配扩展名；试读策略先于任何富视图判断。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RichViewKind {
    Text,
    Trial,
    Markdown,
    Office,
    Delimited(u8),
    JsonTree,
    XmlTree,
    Svg,
    Html,
    Css,
}
impl RichViewKind {
    pub fn classify(path: &Path, kind: DocumentKind, trial: bool) -> Self {
        if trial {
            return Self::Trial;
        }
        match kind {
            DocumentKind::Markdown | DocumentKind::Epub => Self::Markdown,
            DocumentKind::Word | DocumentKind::Workbook => Self::Office,
            _ => match path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "csv" => Self::Delimited(b','),
                "tsv" => Self::Delimited(b'\t'),
                "json" => Self::JsonTree,
                "xml" => Self::XmlTree,
                "svg" => Self::Svg,
                "html" | "htm" | "xhtml" => Self::Html,
                "css" => Self::Css,
                _ => Self::Text,
            },
        }
    }
    /// 专用画布不接受普通文本的隐式行内编辑。
    pub fn visual(self) -> bool {
        matches!(self, Self::Svg | Self::Html | Self::Css)
    }
    pub fn structured(self) -> bool {
        matches!(self, Self::Delimited(_) | Self::JsonTree | Self::XmlTree)
    }
    pub fn labels(self, kind: DocumentKind) -> [&'static str; 2] {
        match self {
            Self::Delimited(_) => [tr("表格"), tr("源码")],
            Self::JsonTree | Self::XmlTree => [tr("树形"), tr("源码")],
            _ => mode_labels(kind),
        }
    }
}
/// 替换同一个 Rc 内的文件也会换代；相同路径、相同修订 0 不代表同一个实例。
fn next_generation() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ParseKey {
    pub(crate) generation: u64,
    pub rich: RichViewKind,
    pub lang: SyntaxLang,
    pub revision: u64,
    pub sep: Option<u8>,
}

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
            TabContent::Text(s) => {
                let f = s.file.borrow();
                return f.rich.labels(f.kind);
            }
            _ => DocumentKind::PlainText,
        })
    }

    pub fn mode_command(&self) -> String {
        let [reading, source] = self.mode_labels();
        trf!("切换{reading} / {source}", [reading, source])
    }

    pub fn transfer_to(&mut self, owner: gpui::EntityId, prefs: &WindowPrefs) {
        if let Some(s) = self.text_mut() {
            s.end_cell();
            s.page.detach();
            s.flow.brake();
            s.flow.marked = None;
            s.flow.geometry.borrow_mut().clear();
        }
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
            TabContent::Text(s) => s.file.borrow().is_dirty() || s.marks.dirty(),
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
    // 专用预览保留源码的 Flow 会话，但画面不是列表，不应给源码的轨道留空。
    pub(crate) fn visual_route(&self) -> Option<RichViewKind> {
        self.text()
            .filter(|s| s.mode == ViewMode::Reading)
            .map(|s| s.file.borrow().rich)
            .filter(|rich| rich.visual())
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
            TabContent::Text(s) => {
                let f = s.file.borrow();
                let mut caps = f.kind.capabilities();
                // 强制试读保持普通文本的阅览/源码契约，不能继承原扩展名的命令。
                if f.rich == RichViewKind::Trial {
                    caps = DocumentKind::PlainText.capabilities();
                }
                caps
            }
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
    pub book_pages: HashSet<usize>,
    pub book_index: Option<book_position::BookIndex>,
    pub flow_notes: Option<Box<flow_notes::Layer>>,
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
    pub rich: RichViewKind,
    pub forced_text: bool,
    generation: u64,
    /// 手工覆盖只属于当前文件，不修改扩展名、语法或写盘格式。
    pub separator: Option<u8>,
    pub last_typing: Option<(TabId, gpui::EntityId, Instant)>,
    pub saving: bool,
    pub queued: bool,
    /// 跟随共享文件而非窗口通知；导出副本不改变原文件保存结果。
    pub save_failure: Option<String>,
    pub parse: Option<gpui::Task<()>>,
    pub key: PathBuf,
}
pub struct Preview {
    /// 文件修订拥有不可变矢量树，窗口只持相机和显存纹理。
    pub svg: Option<Arc<picture::Vector>>,
    pub css: Option<Arc<asakoview_text::css_doc::CssDoc>>,

    pub revision: u64,
    pub md: Option<MarkdownDoc>,
    /// 与 md 同一版，在解析线程一次生成，搜索只克隆引用。
    pub block_starts: Arc<[usize]>,
    pub table: Option<Arc<Table>>,
    pub tree: Option<Arc<TreeDoc>>,
    pub problem: Option<Problem>,
    /// 每次重新加载都隔离本地资源，避免同一路径复用上一次打开的图片。
    pub media_epoch: markdown_media::MediaEpoch,
    pub outline: Vec<TextOutlineItem>,
    /// 目录按源码定位，微缩轨按渲染块定位；在解析线程完成两者的映射。
    pub heading_items: Vec<usize>,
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
        Self::build_as(
            text,
            lang,
            revision,
            if json {
                RichViewKind::JsonTree
            } else if lang == SyntaxLang::Markdown {
                RichViewKind::Markdown
            } else {
                RichViewKind::Text
            },
            None,
        )
    }
    /// 所有重建走同一路由。无需复制一份 pretty 缓冲，树和表都只引用源码。
    pub fn build_as(
        text: &str,
        lang: SyntaxLang,
        revision: u64,
        rich: RichViewKind,
        separator: Option<u8>,
    ) -> Self {
        Self::project(
            text,
            lang,
            revision,
            rich,
            separator,
            (rich == RichViewKind::Markdown).then(|| MarkdownDoc::for_editor(text)),
        )
    }
    fn project(
        text: &str,
        lang: SyntaxLang,
        revision: u64,
        rich: RichViewKind,
        separator: Option<u8>,
        mut md: Option<MarkdownDoc>,
    ) -> Self {
        let table = if let RichViewKind::Delimited(preferred) = rich {
            Some(Table::parse(
                text,
                separator.unwrap_or_else(|| detect(text, preferred)),
            ))
        } else {
            None
        };
        let result = match rich {
            RichViewKind::JsonTree => Some(TreeDoc::json(text)),
            RichViewKind::XmlTree => Some(TreeDoc::xml(text)),
            _ => None,
        };
        let (tree, mut problem) = match result {
            Some(Ok(d)) => (Some(Arc::new(d)), None),
            Some(Err(e)) => (None, Some(e)),
            None => (None, None),
        };
        let svg = if rich == RichViewKind::Svg {
            match picture::Vector::parse(text) {
                Ok(svg) => Some(Arc::new(svg)),
                Err(e) => {
                    problem = Some(e);
                    None
                }
            }
        } else {
            None
        };
        let outline = if let Some(m) = &mut md {
            std::mem::take(&mut m.outline)
        } else if table.is_some() || problem.is_some() {
            vec![]
        } else if let Some(doc) = &tree
            && !doc.is_xml()
        {
            // 顶层键已有范围；不为超长压缩 JSON 再生成整行词法 token。
            let (mut line, mut prev) = (0, 0);
            doc.children(0)
                .filter(|&id| !doc.nodes[id].name_span.is_empty())
                .map(|id| {
                    let byte_offset = doc.nodes[id].name_span.start;
                    line += text[prev..byte_offset].matches('\n').count();
                    prev = byte_offset;
                    TextOutlineItem {
                        title: doc.name(text, id).into_owned(),
                        level: 1,
                        line,
                        byte_offset,
                    }
                })
                .collect()
        } else {
            asakoview_text::extract_outline(text, lang)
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
        let mut state = HighlightState::default();
        let mut tones = vec![];
        let states = if lang == SyntaxLang::Plain {
            vec![]
        } else {
            text.split('\n')
                .map(|line| {
                    let before = state;
                    // 长行在源码画布也走统一色；JSON 字符串不能跨物理行。
                    if lang == SyntaxLang::Json && line.len() > 32768 {
                        tones.push(asakoview_text::TokenKind::Plain);
                        return before;
                    }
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
            svg,
            css: (rich == RichViewKind::Css)
                .then(|| Arc::new(asakoview_text::css_doc::CssDoc::parse(text))),
            block_starts: md.as_ref().map_or_else(Arc::default, |doc| {
                doc.blocks.iter().map(|b| b.source_range.start).collect()
            }),
            md,
            tree,
            table: table.map(Arc::new),
            problem,
            media_epoch: Default::default(),
            outline,
            heading_items,
            states,
            tones,
            stats: asakoview_text::statistics(text),
        }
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
    /// Markdown 布局只用于正常文档，不让手选词法、试读、电子书共用的预览树误入。
    pub fn writing_markdown(&self) -> bool {
        self.kind == DocumentKind::Markdown
            && self.rich == RichViewKind::Markdown
            && !self.native_ebook()
            && self.block.is_none()
            && !self.format.lossy
    }
    /// Text 会话里的 Epub 是只读投影，不冒充可改写的 .md；分页副本属于 Pdf 会话。
    pub fn native_ebook(&self) -> bool {
        self.book_media.is_some()
    }
    #[cfg(test)]
    pub fn book(path: PathBuf, cache: &Path) -> anyhow::Result<Self> {
        Self::book_at(path, cache, cache)
    }
    pub fn book_at(path: PathBuf, cache: &Path, root: &Path) -> anyhow::Result<Self> {
        let source = flow_notes::source(&path)?;
        let (text, media, pages, body_start) = ebook::native::read(&path, cache)?;
        // 阅读无需补齐可编辑空行或构建逐行语法状态，正文所有权直接交给缓冲区。
        let md = MarkdownDoc::parse(&text);
        let index = book_position::BookIndex::build(&text, &md, &pages, body_start);
        let preview = Preview::project(
            &text,
            SyntaxLang::Plain,
            0,
            RichViewKind::Markdown,
            None,
            Some(md),
        );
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
        file.book_pages = pages;
        file.book_index = Some(index);
        anyhow::ensure!(
            source == flow_notes::source(file.path.as_ref().unwrap())?,
            tr("排版期间原书已变更，请重新打开")
        );
        // 与正文在同一后台任务完成读取及校验，发布 SharedFile 之后才允许落笔。
        file.flow_notes = Some(flow_notes::Layer::load(root, &file, source));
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
    pub fn reload(
        path: PathBuf,
        encoding: asakoview_text::TextEncoding,
        trial: bool,
    ) -> anyhow::Result<Self> {
        Self::open(Some(path), Some(encoding), String::new(), trial, None)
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
        // 连试读和手选编码也不能把 gzip 当可保存文本。另存目标另由 write_text 的格式能力保护。
        anyhow::ensure!(
            !p.extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("svgz")),
            tr("SVGZ 只能作为压缩图片打开")
        );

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
        let rich =
            RichViewKind::classify(p, kind, trial || block.is_some() || decoded.format.lossy);
        let mut preview = Preview::build_as(&decoded.text, lang, 0, rich, None);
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
        file.forced_text = trial;
        file.rich = rich;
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
        (mut buf, format): (TextBuffer, FileFormat),
        preview: Preview,
    ) -> Self {
        buf.index_counts(kind == DocumentKind::Markdown);
        Self {
            office: None,
            book_media: None,
            book_pages: Default::default(),
            book_index: None,
            flow_notes: None,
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
            preview,
            rich: RichViewKind::classify(path.as_deref().unwrap_or(Path::new("")), kind, false),
            path,
            generation: next_generation(),
            forced_text: false,
            separator: None,
            last_typing: None,
            saving: false,
            queued: false,
            save_failure: None,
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
    pub fn parse_key(&self) -> ParseKey {
        ParseKey {
            generation: self.generation,
            revision: self.buf.revision(),
            lang: self.lang,
            rich: self.rich,
            sep: self.separator,
        }
    }
    /// 文件名变化后同步撤下旧投影，不能等防抖结束后才清空旧的字节范围。
    pub fn reclassify(&mut self, path: &Path) {
        self.kind = DocumentKind::from_path(path).unwrap_or(DocumentKind::PlainText);
        self.rich = RichViewKind::classify(
            path,
            self.kind,
            self.forced_text || self.block.is_some() || self.format.lossy,
        );
        self.buf.index_counts(self.kind == DocumentKind::Markdown);
        self.separator = None;
        self.invalidate();
    }
    pub fn invalidate(&mut self) {
        self.generation = next_generation();
        self.parse = None;
        self.preview.md = None;
        self.preview.block_starts = Arc::default();
        self.preview.svg = None;
        self.preview.css = None;
        self.preview.tree = None;
        self.preview.table = None;
        self.preview.problem = None;
        self.preview.outline.clear();
        self.preview.heading_items.clear();
        self.preview.revision = u64::MAX;
    }
    pub fn outline(&self, _: ViewMode) -> &[TextOutlineItem] {
        &self.preview.outline
    }
    pub fn block_range(&self, index: usize) -> Range<usize> {
        let Some(block) = self.preview.md.as_ref().and_then(|m| m.blocks.get(index)) else {
            return 0..self.buf.text().len();
        };
        block.source_range.clone()
    }
    /// 两种视图共用同一字节坐标，保存、搜索、撤销绝不读展示字符串。
    pub fn display(&self, _: ViewMode) -> &TextBuffer {
        &self.buf
    }
}
pub struct InlineEdit {
    pub index: usize,
    #[cfg(any(test, feature = "smoke"))]
    pub range: Range<usize>,
}
/// 展开和选中状态只属于标签；共享文件只保留解析索引。
#[derive(Default)]
pub struct StructuredState {
    pub projection: Projection,
    pub hits: Vec<usize>,
    pub cell: (usize, usize),
    // 默认高亮 A1 不表示用户已进入单元格；标签、侧栏和表格共享同一个 GPUI 焦点。
    pub cell_focus: bool,
    /// 矩形选区、滚动余量与显示偏好只属于本视图，绝不写入文件。
    pub grid: text_view::grid::State,
    pub header: bool,
    /// 过滤只投影原始逻辑行号，绝不构造一份过滤后的 CSV 正文。
    pub filtered: bool,
    pub matched_rows: Vec<usize>,
    pub exact: bool,
    pub draft: Option<text_view::grid::Draft>,
    pub arrow: Option<(asakoview_text::tree_doc::Row, Instant)>,
    /// XLSX 按需缓存访问过的宽行的列检查点；修订变化后整体失效。
    pub offsets: std::cell::RefCell<text_view::grid::Offsets>,
}
pub struct TextSession {
    pub(crate) zoom_state: zoom_policy::State,
    pub vector: Box<picture::VectorView>,
    pub page: Box<document_preview::Page>,
    pub css: Box<text_view::css_view::Browser>,
    pub jumps: jumps::Trail,
    /// 折叠意图只属于这个标签；编辑、撤销和模式切换都会清理 Reading 临时层。
    pub format_folded: bool,
    pub format_open: anim::Tween,
    pub reading: text_view::interaction::Reading,
    pub marks: flow_notes::View,
    pub find: Option<Box<find::Pane>>,
    /// 列窗口按视图独立保存；同一工作簿可在两个窗口同时查看不同列。
    pub first_col: usize,
    pub structured: StructuredState,
    pub file: SharedFile,
    pub mode: ViewMode,
    pub flow: Flow,
    pub inline: Option<InlineEdit>,
}
impl TextSession {
    /// 新签和首次另存为 Markdown 共用。先设置补间端点，不等下一帧纠正初始高度。
    pub(crate) fn init_format_bar(&mut self, c: &WindowPrefs) {
        self.format_folded = c.markdown_format_folded;
        self.format_open = anim::Tween::at(f32::from(!self.format_folded));
    }
    pub fn new(file: SharedFile, c: &AppConfig, restore: bool) -> Self {
        let mut s = Self {
            zoom_state: Default::default(),
            vector: Default::default(),
            page: Default::default(),
            css: Default::default(),
            jumps: Default::default(),
            format_folded: false,
            format_open: anim::Tween::at(1.),
            reading: Default::default(),
            marks: Default::default(),
            find: None,
            first_col: 0,
            structured: Default::default(),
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
        drop(f);
        s.sync_structure(true);
        let f = s.file.borrow();
        s.flow.reset(s.count(&f), s.item(&f, s.flow.head));
        if f.native_ebook() && s.flow.head > 0 {
            s.flow.book_seek = Some((s.flow.head, 0));
        }
        drop(f);
        s
    }
    pub fn structured(&self) -> bool {
        self.mode == ViewMode::Reading && self.file.borrow().rich.structured()
    }
    pub fn grid(&self) -> bool {
        let f = self.file.borrow();
        self.mode == ViewMode::Reading
            && (f.preview.table.is_some() || f.kind == DocumentKind::Workbook)
    }
    /// 双向定位永远以源码 head 为基准；投影索引不进入书签和历史。
    pub fn sync_structure(&mut self, rebuild: bool) {
        let f = self.file.borrow();
        if self.mode != ViewMode::Reading {
            return;
        }
        self.structured.grid.anchor = None;
        self.structured.grid.stats = None;
        if f.kind == DocumentKind::Workbook {
            self.structured.cell = text_view::office::position(&f.buf, self.flow.head);
            self.flow.reveal = true;
            return;
        }
        if !f.rich.structured() {
            return;
        }
        if let Some(table) = &f.preview.table {
            self.structured.cell = table.position(f.buf.text(), self.flow.head);
            self.flow.reveal = true;
        }
        if let Some(doc) = &f.preview.tree {
            let p = &mut self.structured.projection;
            if rebuild {
                p.refresh(doc);
            }
            p.reveal(doc, &[doc.at(self.flow.head)]);
        }
    }
    pub fn reset_route(&mut self) {
        self.zoom_state = Default::default();
        self.flow.brake();
        self.flow.clear_search();
        self.flow.rail = Default::default();
        self.reading = Default::default();
        self.flow.geometry.borrow_mut().clear();
        self.inline = None;
        self.structured = Default::default();
        self.page.detach();
        // 换代不能复用旧权限、页面回调或颜色字节范围。
        self.page = Default::default();
        self.css = Default::default();
        self.vector = Default::default();
        self.first_col = 0;
        self.flow.marked = None;
        self.flow.x = 0.;
        self.sync_structure(true);
        let f = self.file.borrow();
        self.flow
            .reset(self.count(&f), self.item(&f, self.flow.head));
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
        if self.mode == ViewMode::Reading {
            if f.rich.structured() && !f.fresh() {
                return 1;
            }
            if let Some(t) = &f.preview.table {
                return self.grid_count(t);
            }
            if f.preview.tree.is_some() {
                return self.structured.projection.rows.len().max(1);
            }
        }
        self.markdown(f).map_or_else(
            || f.display(self.mode).line_count(),
            |m| m.blocks.len().max(1),
        )
    }
    pub fn item(&self, f: &TextFile, byte: usize) -> usize {
        if self.mode == ViewMode::Reading {
            if f.rich.structured() && !f.fresh() {
                return 0;
            }
            if let Some(t) = &f.preview.table {
                return self.grid_index(t.position(f.buf.text(), byte).0);
            }
            if let Some(doc) = &f.preview.tree {
                return self.structured.projection.index(doc, doc.at(byte));
            }
        }
        if let Some(m) = self.markdown(f) {
            m.blocks
                .partition_point(|b| b.source_range.start <= byte)
                .saturating_sub(1)
        } else {
            f.display(self.mode).line_of(byte)
        }
    }
    /// 书签和缩略轨不能把逻辑行当物理行。宽表记录当前列，折叠组映射到组首。
    pub fn structure_byte(&self, f: &TextFile, row: usize) -> Option<usize> {
        if self.mode != ViewMode::Reading {
            return None;
        }
        if let Some(table) = &f.preview.table {
            let i = self.grid_row_number(row)?;
            let r = table.rows.get(i)?;
            return Some(
                table
                    .cell(f.buf.text(), i, self.first_col.min(r.columns - 1))
                    .start,
            );
        }
        if let Some(sheet) = f.office.as_ref().and_then(|book| book.sheet(row)) {
            return Some(
                text_view::grid::span(f, (row, self.first_col.min(sheet.cols.len() - 1))).start,
            );
        }
        let doc = f.preview.tree.as_ref()?;
        let i = self.structured.projection.node_at(doc, row)?;
        Some(doc.nodes.get(i)?.source_span.start)
    }
    pub fn top(&self, f: &TextFile) -> usize {
        let i = self.flow.list.logical_scroll_top().item_ix;
        if self.mode == ViewMode::Reading
            && (f.rich.structured() || f.kind == DocumentKind::Workbook)
        {
            // 用户只滚动、没有点击时，记住已滚到的屏，而不是永远回到初始 A1 或根节点。
            let selected = self.item(f, self.flow.head);
            let viewport = self.flow.list.viewport_bounds();
            let visible = self
                .flow
                .list
                .bounds_for_item(selected)
                .is_some_and(|b| b.bottom() > viewport.top() && b.top() < viewport.bottom());
            if (!visible || self.structured.cell.1 < self.first_col)
                && !self.flow.reveal
                && viewport.size.height > px(0.)
                && let Some(byte) = self.structure_byte(f, i)
            {
                return byte;
            }
            return self.flow.head;
        }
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
        let byte_offset = self.book_byte(&f);
        let ratio = f.book_index.as_ref().map_or_else(
            || byte_offset as f64 / f.display(self.mode).text().len().max(1) as f64,
            |index| self.book_ratio(&f, index, byte_offset),
        );
        let mark = TextBookmark {
            path,
            byte_offset,
            scroll_ratio: ratio,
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
        if self.mode == ViewMode::Reading {
            if self.grid() {
                if self.rectangle(&f).single() {
                    return text_view::grid::value(&f, self.structured.cell).into_owned();
                }
                return self.grid_text(&f).unwrap_or_default();
            }
            if let Some(doc) = &f.preview.tree {
                return doc.value(f.buf.text(), doc.at(self.flow.head)).into_owned();
            }
        }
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
        drop(f);
        self.sync_structure(false);
        let f = self.file.borrow();
        if self.flow.list.item_count() != self.count(&f) {
            self.flow.list.reset(self.count(&f));
        }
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
        if f.native_ebook()
            || f.kind == DocumentKind::Workbook
            || f.rich.visual()
            || f.rich.structured()
            || self.mode != ViewMode::Reading
        {
            return;
        }
        let p = self.flow.head;
        let index = self.item(f, p);
        #[cfg(any(test, feature = "smoke"))]
        let range = if self.markdown(f).is_some() {
            let mut r = f.block_range(index);
            // 末尾刚按过 Enter 时，解析器尚未产出空白段，也需要可落笔的一行。
            r.end = r.end.max(p.min(f.buf.text().len()));
            r.start = r.start.min(p);
            r
        } else {
            f.display(self.mode).line_range(index).unwrap_or_default()
        };
        self.inline = Some(InlineEdit {
            index,
            #[cfg(any(test, feature = "smoke"))]
            range,
        });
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
        s.init_format_bar(a.config.prefs(a.routing.scope(owner)));
        if draft {
            let file = s.file.clone();
            if file.borrow().office.is_some() {
                s.bind_inline(&file.borrow());
            } else if !s.grid() {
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
        // 此时图集的主路径、编辑专窗标记和 SVG 的文档类型均已确定。
        self.init_reader_fold(id, cx);
        state(cx).open_document_zoom(id, false);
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
        // 排版器在后台运行期间可能又落了一笔。替换前复核，失败则保留旧签。
        let pending =
            home.is_some_and(|old| tab(cx, old).flow_annotations()) && !self.flush_flow(cx);
        let keep = pending
            || home.is_some_and(|old| {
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
    fn json_uses_raw_offsets_and_diagnostics() {
        let raw = r#"{"文":[1,2],"标题":"草稿"}"#;
        let valid = Preview::build(raw, SyntaxLang::Json, true, 0);
        assert_eq!(valid.tree.unwrap().nodes.len(), 5);
        assert_eq!(valid.outline[1].line, 0);
        assert!(
            Preview::build(&raw[1..], SyntaxLang::Json, true, 0)
                .problem
                .is_some()
        );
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
    fn forced_read_and_reload_never_promote_to_tree() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("doc.json");
        std::fs::write(&path, r#"{"a":{"b":1}}"#)?;
        let trial = TextFile::try_text(path.clone(), None)?;
        let reloaded = TextFile::reload(
            path.clone(),
            asakoview_text::TextEncoding::Utf8,
            trial.forced_text,
        )?;
        for file in [trial, reloaded] {
            assert_eq!(file.rich, RichViewKind::Trial);
            assert!(file.preview.tree.is_none());
        }
        let normal = TextFile::load(Some(path.clone()))?;
        let other = TextFile::load(Some(path))?;
        assert!(normal.parse_key() != other.parse_key());
        let file = Rc::new(RefCell::new(normal));
        let mut config = AppConfig::default();
        let mut s = TextSession::new(file.clone(), &config, false);
        let at = file.borrow().buf.text().find("\"b\"").unwrap();
        s.locate(at);
        assert!(s.remember(&mut config));
        let restored = TextSession::new(file, &config, true);
        assert_eq!(restored.flow.head, at);
        assert_eq!(restored.mode, ViewMode::Reading);
        Ok(())
    }
    #[test]
    fn routing_is_not_highlighting() {
        for ext in ["jsonl", "ndjson", "jsonc", "svgz", "vue", "scss"] {
            assert_eq!(
                RichViewKind::classify(Path::new(&format!("a.{ext}")), DocumentKind::Code, false),
                RichViewKind::Text
            );
        }
        let mut f = TextFile::draft("x.txt".into()).unwrap();
        for (name, route) in [
            ("f.CSV", RichViewKind::Delimited(b',')),
            ("f.txt", RichViewKind::Text),
            ("a.json", RichViewKind::JsonTree),
            ("a.xml", RichViewKind::XmlTree),
            ("a.SVG", RichViewKind::Svg),
            ("a.Html", RichViewKind::Html),
            ("a.htm", RichViewKind::Html),
            ("a.XHTML", RichViewKind::Html),
            ("a.CSS", RichViewKind::Css),
        ] {
            let old = f.parse_key();
            f.reclassify(Path::new(name));
            assert!(old != f.parse_key());
            assert_eq!(f.rich, route);
            assert_eq!(
                RichViewKind::classify(Path::new(name), f.kind, true),
                RichViewKind::Trial
            );
        }
    }
}
