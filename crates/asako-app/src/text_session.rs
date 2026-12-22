//! 标签是生命周期边界，文件才是撤销栈与存盘点的边界。拆窗只转移 owner，
//! 不重建输入位置、后台任务或 GPU 资源。Rc 只在 GPUI 主线程使用。
use super::*;
use asako_text::{
    FileFormat, HighlightState, MarkdownDoc, SyntaxLang, TextBuffer, TextOutlineItem,
};
use std::{cell::RefCell, ops::Range, rc::Rc};
use text_editor::Flow;

pub struct TabEntry {
    pub owner: gpui::EntityId,
    pub content: TabContent,
}
// 会话在标签表中按值保存，只有新开/关闭才移动；PDF 的渲染回调直接借用会话。
#[allow(clippy::large_enum_variant)]
pub enum TabContent {
    Home,
    Pdf(DocumentSession),
    Text(TextSession),
}
pub fn tab(cx: &App, id: TabId) -> &TabEntry {
    &app(cx).sessions[&id]
}
pub fn tab_mut(cx: &mut App, id: TabId) -> &mut TabEntry {
    state(cx).sessions.get_mut(&id).expect("标签已关闭")
}

impl TabEntry {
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
    pub fn path(&self) -> Option<PathBuf> {
        match &self.content {
            TabContent::Text(s) => s.file.borrow().path.clone(),
            TabContent::Pdf(s) => Some(s.meta.path.clone()),
            _ => None,
        }
    }
    pub fn title(&self) -> String {
        match &self.content {
            TabContent::Text(s) => s.file.borrow().title(),
            TabContent::Pdf(s) => filename(&s.meta.path),
            _ => "主页".into(),
        }
    }
    pub fn capabilities(&self) -> DocumentCapabilities {
        match &self.content {
            TabContent::Text(s) => s.file.borrow().kind.capabilities(),
            TabContent::Pdf(s) if s.source.active => DocumentCapabilities {
                paginated: true,
                editable: false,
                save_back: false,
                ..DocumentKind::PlainText.capabilities()
            },
            TabContent::Pdf(s) => s.capabilities(),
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
    pub path: Option<PathBuf>,
    pub kind: DocumentKind,
    pub lang: SyntaxLang,
    pub format: FileFormat,
    pub buf: TextBuffer,
    pub preview: Arc<Preview>,
    pub saving: bool,
    pub queued: bool,
    pub parse: Option<gpui::Task<()>>,
    pub key: PathBuf,
}
pub struct Preview {
    pub revision: u64,
    pub md: Option<MarkdownDoc>,
    pub pretty: Option<TextBuffer>,
    pub invalid: Option<String>,
    pub outline: Vec<TextOutlineItem>,
    pub source_outline: Option<Vec<TextOutlineItem>>,
    pub stats: asako_text::TextStats,
    pub states: Vec<HighlightState>,
}
impl Preview {
    pub fn build(text: &str, lang: SyntaxLang, json: bool, revision: u64) -> Self {
        let mut md = (lang == SyntaxLang::Markdown).then(|| MarkdownDoc::parse(text));
        let mut invalid = None;
        let pretty = if json {
            match serde_json::from_str::<serde_json::Value>(text) {
                Ok(_) => Some(TextBuffer::new(&format_json(text))),
                Err(e) => {
                    invalid = Some(format!(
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
            asako_text::extract_outline(pretty.as_ref().map_or(text, TextBuffer::text), lang)
        };
        let source_outline = pretty
            .as_ref()
            .map(|_| asako_text::extract_outline(text, lang));
        let mut state = HighlightState::default();
        let states = if lang == SyntaxLang::Plain || lang == SyntaxLang::Json {
            vec![]
        } else {
            text.split('\n')
                .map(|line| {
                    let before = state;
                    state.line(lang, line);
                    before
                })
                .collect()
        };
        Self {
            revision,
            md,
            pretty,
            invalid,
            outline,
            source_outline,
            states,
            stats: asako_text::statistics(text),
        }
    }
}
// 格式化只更改字符串外部空白，避免 Value 重排键、合并重复键或舍入长数字。
fn format_json(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    let mut quoted = false;
    let mut escaped = false;
    let mut prev = ' ';
    for ch in s.chars() {
        if quoted {
            out.push(ch);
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
            out.push_str(&"  ".repeat(depth));
        }
        if ch == '"' {
            quoted = true;
        }
        if matches!(ch, '[' | '{') {
            depth += 1;
        }
        out.push(ch);
        if ch == ':' {
            out.push(' ');
        }
        prev = ch;
    }
    out
}
pub fn file_key(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.into());
    #[cfg(windows)]
    if let Some(s) = absolute.to_str() {
        return PathBuf::from(s.trim_start_matches(r"\\?\").to_lowercase());
    }
    absolute
}
impl TextFile {
    pub fn load(path: Option<PathBuf>) -> anyhow::Result<Self> {
        let p = path.as_deref().unwrap_or(Path::new("未命名.md"));
        let lang = SyntaxLang::from_path(p);
        let kind = DocumentKind::from_path(p).unwrap_or(DocumentKind::PlainText);
        let decoded = if path.is_some() {
            asako_text::load(p)?
        } else {
            asako_text::decode(b"")?
        };
        let json = p
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("json"));
        let preview = Arc::new(Preview::build(&decoded.text, lang, json, 0));
        Ok(Self {
            key: file_key(p),
            kind,
            lang,
            format: decoded.format,
            buf: TextBuffer::new(&decoded.text),
            path,
            preview,
            saving: false,
            queued: false,
            parse: None,
        })
    }
    pub fn title(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "未命名.md".into())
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
    pub fn display(&self, mode: ViewMode) -> &TextBuffer {
        if mode == ViewMode::Reading
            && self.fresh()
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
    // 编辑中冻结 Markdown 的块结构；后续块的旧锚点都要加上本块的 UTF-8 字节增量。
    pub delta: isize,
    pub range: Range<usize>,
    pub preview: Arc<Preview>,
}
pub struct TextSession {
    pub file: SharedFile,
    pub mode: ViewMode,
    pub flow: Flow,
    pub inline: Option<InlineEdit>,
}
impl TextSession {
    pub fn new(file: SharedFile, c: &AppConfig) -> Self {
        let mut s = Self {
            file,
            mode: ViewMode::Reading,
            flow: Flow::default(),
            inline: None,
        };
        let f = s.file.borrow();
        if c.restore_reading_position
            && let Some(mark) = c
                .text_bookmarks
                .iter()
                .find(|b| Some(&b.path) == f.path.as_ref())
        {
            s.mode = mark.view_mode;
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
        if let Some(i) = &self.inline {
            return i.preview.md.as_ref();
        }
        // 等解析线程交还新版期间仍用上一帧的块；不能把块号当成行号跳回书首。
        f.preview.md.as_ref()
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
        if let Some(edit) = &self.inline
            && (edit.range.start..=edit.range.end).contains(&byte)
        {
            return edit.index;
        }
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
            let delta = self
                .inline
                .as_ref()
                .filter(|e| e.index < i)
                .map_or(0, |e| e.delta);
            m.blocks
                .get(i)
                .map_or(0, |b| b.source_range.start.saturating_add_signed(delta))
        } else {
            f.display(self.mode).line_start(i).unwrap_or(0)
        }
    }
    pub fn remember(&self, c: &mut AppConfig) -> bool {
        let f = self.file.borrow();
        let Some(path) = f.path.clone() else {
            return false;
        };
        let byte_offset = self.top(&f);
        let mark = TextBookmark {
            path,
            byte_offset,
            scroll_ratio: byte_offset as f64 / f.display(self.mode).text().len().max(1) as f64,
            view_mode: self.mode,
        };
        if let Some(prev) = c.text_bookmarks.iter_mut().find(|b| b.path == mark.path) {
            if *prev == mark {
                return false;
            }
            *prev = mark;
        } else {
            c.text_bookmarks.push(mark);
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
    pub fn finish_inline(&mut self) {
        if self.inline.is_none() {
            return;
        }
        let f = self.file.borrow();
        let top = self.top(&f);
        let offset = self.flow.list.logical_scroll_top().offset_in_item;
        self.inline = None;
        self.flow.marked = None;
        self.flow.list.reset(self.count(&f));
        self.flow.list.scroll_to(gpui::ListOffset {
            item_ix: self.item(&f, top),
            offset_in_item: offset,
        });
    }
}
impl WorkspaceWindow {
    pub fn add_text(
        &mut self,
        file: SharedFile,
        activate: bool,
        recent: bool,
        home: Option<TabId>,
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
        let mut s = TextSession::new(file, &a.config);
        if draft {
            s.mode = ViewMode::Source;
        }
        a.sessions.insert(
            id,
            TabEntry {
                owner,
                content: TabContent::Text(s),
            },
        );
        self.attach(id, activate, home, w, cx);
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
        home: Option<TabId>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(home) = home
            && let Some(i) = self.nav.tabs.iter().position(|&t| t == home)
        {
            self.nav.tabs[i] = id;
            if self.nav.active == Some(home) {
                self.nav.active = None;
            }
            state(cx).sessions.remove(&home);
        } else {
            self.nav.tabs.push(id);
        }
        if activate {
            self.activate(id, w, cx);
        }
        self.hook(id, asako_plugin::Hook::OpenDocument, w, cx);
    }
}
impl AppState {
    pub fn recent(&mut self, path: PathBuf) {
        self.config.recent_files.retain(|p| p != &path);
        self.config.recent_files.insert(0, path);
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
    fn pretty_keeps_keys_numbers_and_escapes() {
        let s = r#"{"z":1.234567890123456789,"a":"\",:","z":[]}"#;
        assert_eq!(
            format_json(s),
            "{\n  \"z\": 1.234567890123456789,\n  \"a\": \"\\\",:\",\n  \"z\": []\n}"
        );
    }
}
