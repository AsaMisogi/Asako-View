//! 用 pulldown-cmark 的 offset 事件流一次构建可按块渲染的模型。
//! 顶层块是虚拟列表单元；列表项与引用保留嵌套子块，表格按行存储。
//! source_range 始终指向原始 Markdown，而非去掉标记、合并实体后的显示文字。
use crate::{TextBuffer, TextOutlineItem};
pub use pulldown_cmark::{Alignment, BlockQuoteKind as CalloutKind};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::{mem, ops::Range};

#[derive(Debug, Default)]
pub struct MarkdownDoc {
    pub blocks: Vec<Block>,
    pub outline: Vec<TextOutlineItem>,
}
#[derive(Debug)]
pub struct Block {
    pub source_range: Range<usize>,
    pub kind: BlockKind,
}
#[derive(Debug)]
pub enum BlockKind {
    Heading {
        level: u8,
        content: Inlines,
    },
    Paragraph(Inlines),
    CodeBlock {
        language: String,
        code: String,
    },
    BlockQuote {
        callout: Option<Callout>,
        blocks: Vec<Block>,
    },
    List {
        start: Option<u64>,
        items: Vec<ListItem>,
    },
    /// 第一行是表头。
    Table {
        alignments: Vec<Alignment>,
        rows: Vec<Vec<Inlines>>,
    },
    Rule,
    Image {
        url: String,
        alt: String,
        title: String,
    },
    HtmlBlock(String),
    Footnote {
        label: String,
        blocks: Vec<Block>,
    },
}
#[derive(Debug)]
pub struct Callout {
    pub kind: CalloutKind,
    pub title: String,
}
#[derive(Debug)]
pub struct ListItem {
    pub source_range: Range<usize>,
    pub task: Option<TaskMarker>,
    pub blocks: Vec<Block>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskMarker {
    pub checked: bool,
    /// 包含方括号的三字节区间。
    pub source_range: Range<usize>,
}
impl TaskMarker {
    /// 只替换中间一个字节，保留缩进、项目编号与行尾空白；过期的勾选状态不能覆盖新编辑。
    pub fn toggle(&self, buf: &mut TextBuffer) -> bool {
        let ok = match buf.text().get(self.source_range.clone()) {
            Some("[ ]") => !self.checked,
            Some("[x]" | "[X]") => self.checked,
            _ => false,
        };
        let i = self.source_range.start;
        ok && buf.replace(i + 1..i + 2, if self.checked { " " } else { "x" })
    }
}
pub type Inlines = Vec<Inline>;
#[derive(Debug, Clone)]
pub struct Inline {
    pub text: String,
    pub style: InlineStyle,
    pub source_range: Range<usize>,
}
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct InlineStyle {
    /// 实时阅览补回的源语法，使用同一排版，仅降低颜色对比度。
    pub marker: bool,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub highlight: bool,
    pub link: Option<String>,
    /// 段落中的图片保留在原位置，不打断前后文字。
    pub image: Option<(String, String)>,
    pub footnote: Option<String>,
}
pub fn plain_text(spans: &[Inline]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

// 仅在一个行内上下文中配对 ==。代码、转义符与 HTML 实体不能引入标记。
// 把标记本身分成独立段，才能支持 ==外层 **粗体**==，也能保留孤立的 ==。
fn highlights(input: Inlines, source: &str) -> Inlines {
    if !input.iter().any(|s| s.text.contains("==")) {
        return input;
    }
    let mut result = vec![];
    let mut open: Option<usize> = None;
    for span in input {
        let r = span.source_range.clone();
        if span.style.code || !span.text.contains("==") || source.get(r.clone()) != Some(&span.text)
        {
            result.push(span);
            continue;
        }
        let slice = |start, end| Inline {
            text: span.text[start..end].into(),
            style: span.style.clone(),
            source_range: r.start + start..r.start + end,
        };
        let mut from = 0;
        for (i, _) in span.text.match_indices("==") {
            if i > from {
                result.push(slice(from, i));
            }
            if let Some(index) = open.take() {
                if index + 1 == result.len() {
                    result.push(slice(i, i + 2));
                } else {
                    result.remove(index);
                    for part in &mut result[index..] {
                        part.style.highlight = true;
                    }
                }
            } else {
                open = Some(result.len());
                result.push(slice(i, i + 2));
            }
            from = i + 2;
        }
        if from < span.text.len() {
            result.push(slice(from, span.text.len()));
        }
    }
    result
}

/// 基于解析器给出的 UTF-8 区间补齐行内语法；不再用正则猜测嵌套的强调、链接或高亮。
/// 行首的块级标记由视图悬挂在左侧；这里仅负责一条物理行。
pub fn reveal_line(source: &str, range: Range<usize>, spans: &[Inline]) -> Inlines {
    let mut out = Vec::new();
    let mut cursor = range.start;
    let mut append = |r: Range<usize>, style: InlineStyle| {
        if let Some(text) = source.get(r.clone()) {
            out.push(Inline {
                text: text.into(),
                source_range: r,
                style,
            });
        }
    };
    let marker = || InlineStyle {
        marker: true,
        ..Default::default()
    };
    for span in spans {
        let mut r = span.source_range.clone();
        r.start = r.start.max(cursor);
        r.end = r.end.min(range.end);
        if r.start >= r.end {
            continue;
        }
        if span.style.code
            && let Some(raw) = source.get(r.clone())
        {
            r.start += raw.len() - raw.trim_start_matches('\u{60}').len();
            r.end -= raw.len() - raw.trim_end_matches('\u{60}').len();
        }
        if r.start > cursor {
            append(cursor..r.start, marker());
        }
        cursor = r.end;
        let mut style = span.style.clone();
        if style.image.take().is_some() {
            style.marker = true;
        }
        append(r, style);
    }
    if cursor < range.end || range.is_empty() {
        append(cursor..range.end, marker());
    }
    out
}

fn paragraph(content: Inlines) -> BlockKind {
    if let [span] = content.as_slice()
        && let Some((url, title)) = &span.style.image
        && span.style.link.is_none()
    {
        return BlockKind::Image {
            url: url.clone(),
            alt: span.text.clone(),
            title: title.clone(),
        };
    }
    BlockKind::Paragraph(content)
}

/// 解析器的 GFM 模式只覆盖独占一行的标记。直接读引用首行来兼容
/// Obsidian 的同行标题，并记录正文起点以免把标题再次渲染到正文中。
fn callout(source: &str, range: &Range<usize>) -> Option<(Callout, usize)> {
    let raw = &source[range.clone()];
    let first = raw.split_inclusive('\n').next()?;
    let marker = first
        .trim_start()
        .strip_prefix('>')?
        .trim_start()
        .strip_prefix("[!")?;
    let (name, title) = marker.split_once(']')?;
    let kind = match name.to_ascii_uppercase().as_str() {
        "NOTE" => CalloutKind::Note,
        "TIP" => CalloutKind::Tip,
        "IMPORTANT" => CalloutKind::Important,
        "WARNING" => CalloutKind::Warning,
        "CAUTION" => CalloutKind::Caution,
        _ => return None,
    };
    Some((
        Callout {
            kind,
            title: title.trim_start_matches(['+', '-']).trim().into(),
        },
        range.start + first.len(),
    ))
}

/// 使用显式栈，解析嵌套引用与列表时不递归扫描 Markdown 子串。
#[derive(Default)]
struct Frame<'a> {
    tag: Option<Tag<'a>>,
    range: Range<usize>,
    content: Inlines,
    blocks: Vec<Block>,
    callout: Option<Callout>,
    items: Vec<ListItem>,
    task: Option<TaskMarker>,
    rows: Vec<Vec<Inlines>>,
    cells: Vec<Inlines>,
}
impl Frame<'_> {
    /// 紧凑列表的子文本没有 Paragraph 事件；遇到嵌套块前需先结算它。
    fn flush(&mut self, source: &str) {
        if let (Some(a), Some(b)) = (self.content.first(), self.content.last()) {
            let source_range = a.source_range.start..b.source_range.end;
            let kind = paragraph(highlights(mem::take(&mut self.content), source));
            self.blocks.push(Block { source_range, kind });
        }
    }

    fn finish(mut self, parent: &mut Self, source: &str, doc: &mut MarkdownDoc, lines: &[usize]) {
        let range = self.range.clone();
        if matches!(
            self.tag,
            Some(Tag::Item | Tag::BlockQuote(_) | Tag::FootnoteDefinition(_))
        ) {
            self.flush(source);
        }
        let kind = match self.tag.unwrap() {
            Tag::Paragraph => {
                if self.content.is_empty() {
                    return;
                }
                paragraph(highlights(self.content, source))
            }
            Tag::Heading { level, .. } => {
                let content = highlights(self.content, source);
                let level = level as u8;
                doc.outline.push(TextOutlineItem {
                    title: plain_text(&content),
                    level,
                    byte_offset: range.start,
                    line: lines.partition_point(|&start| start <= range.start) - 1,
                });
                BlockKind::Heading { level, content }
            }
            Tag::CodeBlock(info) => {
                let language = match info {
                    CodeBlockKind::Indented => String::new(),
                    CodeBlockKind::Fenced(label) => {
                        label.split_whitespace().next().unwrap_or_default().into()
                    }
                };
                BlockKind::CodeBlock {
                    language,
                    code: plain_text(&self.content),
                }
            }
            Tag::HtmlBlock => BlockKind::HtmlBlock(plain_text(&self.content)),
            Tag::BlockQuote(_) => BlockKind::BlockQuote {
                callout: self.callout,
                blocks: self.blocks,
            },
            Tag::FootnoteDefinition(label) => BlockKind::Footnote {
                label: label.into_string(),
                blocks: self.blocks,
            },
            Tag::List(start) => BlockKind::List {
                start,
                items: self.items,
            },
            Tag::Item => {
                parent.items.push(ListItem {
                    source_range: range,
                    task: self.task,
                    blocks: self.blocks,
                });
                return;
            }
            Tag::Table(alignments) => BlockKind::Table {
                alignments,
                rows: self.rows,
            },
            Tag::TableHead | Tag::TableRow => {
                parent.rows.push(self.cells);
                return;
            }
            Tag::TableCell => {
                // 空单元格也要保留可点击的源位置，不能把输入送到文档开头。
                if self.content.is_empty() {
                    self.content.push(Inline {
                        text: String::new(),
                        style: Default::default(),
                        source_range: range.start..range.start,
                    });
                }
                parent.cells.push(highlights(self.content, source));
                return;
            }
            _ => return,
        };
        parent.blocks.push(Block {
            kind,
            source_range: range,
        });
    }
}

impl MarkdownDoc {
    pub fn parse(source: &str) -> Self {
        let opts = Options::ENABLE_TABLES
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_GFM;
        let lines: Vec<_> = std::iter::once(0)
            .chain(source.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        let mut doc = Self::default();
        let mut stack = vec![Frame::default()];
        let mut styles = vec![InlineStyle::default()];
        let mut skip_to = 0;
        let mut image = None;
        for (event, range) in Parser::new_ext(source, opts).into_offset_iter() {
            let current = stack.last_mut().unwrap();
            match event {
                Event::Start(
                    tag @ (Tag::Strong
                    | Tag::Emphasis
                    | Tag::Strikethrough
                    | Tag::Link { .. }
                    | Tag::Image { .. }),
                ) => {
                    let mut style = styles.last().unwrap().clone();
                    match tag {
                        Tag::Strong => style.bold = true,
                        Tag::Emphasis => style.italic = true,
                        Tag::Strikethrough => style.strike = true,
                        Tag::Link { dest_url, .. } => style.link = Some(dest_url.into_string()),
                        Tag::Image {
                            dest_url, title, ..
                        } => {
                            style.image = Some((dest_url.into_string(), title.into_string()));
                            image = Some((current.content.len(), range));
                        }
                        _ => unreachable!(),
                    }
                    styles.push(style);
                }
                Event::End(
                    end @ (TagEnd::Strong
                    | TagEnd::Emphasis
                    | TagEnd::Strikethrough
                    | TagEnd::Link
                    | TagEnd::Image),
                ) => {
                    let style = styles.pop().unwrap();
                    if end == TagEnd::Image
                        && let Some((from, r)) = image.take()
                        && r.start >= skip_to
                    {
                        let text = plain_text(&current.content[from..]);
                        current.content.truncate(from);
                        current.content.push(Inline {
                            text,
                            style,
                            source_range: r,
                        });
                    }
                }
                Event::Start(tag) => {
                    current.flush(source);
                    let mut frame = Frame::default();
                    if let Tag::BlockQuote(kind) = tag {
                        if let Some((note, end)) = callout(source, &range) {
                            frame.callout = Some(note);
                            skip_to = end;
                        } else {
                            frame.callout = kind.map(|kind| Callout {
                                kind,
                                title: String::new(),
                            });
                        }
                    }
                    frame.range = range;
                    frame.tag = Some(tag);
                    stack.push(frame);
                }
                Event::End(_) => {
                    let frame = stack.pop().unwrap();
                    frame.finish(stack.last_mut().unwrap(), source, &mut doc, &lines);
                }
                Event::Rule => {
                    current.flush(source);
                    current.blocks.push(Block {
                        kind: BlockKind::Rule,
                        source_range: range,
                    });
                }
                Event::TaskListMarker(checked) => {
                    if let Some(item) = stack
                        .iter_mut()
                        .rev()
                        .find(|f| matches!(f.tag, Some(Tag::Item)))
                    {
                        item.task = Some(TaskMarker {
                            checked,
                            source_range: range,
                        });
                    }
                }
                _ if range.start < skip_to => {}
                leaf => {
                    let mut style = styles.last().unwrap().clone();
                    let text = match leaf {
                        Event::Text(s) | Event::Html(s) | Event::InlineHtml(s) => s.into_string(),
                        Event::Code(s) => {
                            style.code = true;
                            s.into_string()
                        }
                        Event::SoftBreak | Event::HardBreak => "\n".into(),
                        Event::FootnoteReference(label) => {
                            style.footnote = Some(label.to_string());
                            format!("[{label}]")
                        }
                        _ => continue,
                    };
                    current.content.push(Inline {
                        text,
                        style,
                        source_range: range,
                    });
                }
            }
        }
        doc.blocks = stack.pop().unwrap().blocks;
        doc
    }
}
#[cfg(test)]
mod tests;
