//! 文档索引唯一持有的是坐标，不复制段落或脚注正文。嵌套块也指向所属虚拟行。
use super::*;
use unicase::UniCase;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockTarget {
    pub top: usize,
    pub raw: Range<usize>,
}

#[derive(Debug)]
pub struct Note {
    pub label: String,
    /// 孤立定义没有编号，重复定义不覆盖首次声明。
    pub number: Option<usize>,
    pub definition: BlockTarget,
    pub duplicates: Vec<BlockTarget>,
    pub references: Vec<BlockTarget>,
}

#[derive(Debug, Default)]
pub struct NoteIndex {
    pub entries: Vec<Note>,
    /// 按正文第一次引用排序的 entries 下标，孤立定义不进文末列表。
    pub order: Vec<usize>,
    labels: HashMap<UniCase<String>, usize>,
}
impl NoteIndex {
    pub fn get(&self, label: &str) -> Option<&Note> {
        self.labels
            .get(&UniCase::new(label.to_owned()))
            .map(|&i| &self.entries[i])
    }
    fn define(&mut self, label: &str, definition: BlockTarget) {
        let id = *self
            .labels
            .entry(UniCase::new(label.to_owned()))
            .or_insert(self.entries.len());
        if let Some(note) = self.entries.get_mut(id) {
            note.duplicates.push(definition);
        } else {
            self.entries.push(Note {
                label: label.to_owned(),
                number: None,
                definition,
                duplicates: vec![],
                references: vec![],
            });
        }
    }
}

/// 与 GitHub 相同，保留字母、数字、组合音标、连接符和 ASCII 连字符；每个空格变一横。
pub fn github_slug(title: &str) -> String {
    title
        .to_lowercase()
        .chars()
        .filter_map(|c| {
            if c == ' ' {
                return Some('-');
            }
            let cat = unicode_general_category::get_general_category(c).abbreviation();
            (c == '-' || cat == "Pc" || cat.starts_with(['L', 'N', 'M'])).then_some(c)
        })
        .collect()
}

#[derive(Default)]
struct Index {
    notes: NoteIndex,
    outline: Vec<TextOutlineItem>,
    anchors: HashMap<String, BlockTarget>,
    suffix: HashMap<String, usize>,
    refs: Vec<(String, BlockTarget)>,
}
impl Index {
    fn spans(&mut self, spans: &[Inline], top: usize) {
        for span in spans {
            if let Some(label) = &span.style.footnote {
                self.refs.push((
                    label.clone(),
                    BlockTarget {
                        top,
                        raw: span.source_range.clone(),
                    },
                ));
            }
        }
    }
    fn visit(&mut self, block: &Block, top: usize, lines: &[usize]) {
        let target = BlockTarget {
            top,
            raw: block.source_range.clone(),
        };
        match &block.kind {
            BlockKind::Heading { level, content } => {
                self.spans(content, top);
                let title = plain_text(content);
                let byte_offset = target.raw.start;
                let root = github_slug(&title);
                let mut slug = root.clone();
                // 同时避开天然带 -1 的标题，连续重复标题只作线性次探测。
                while self.anchors.contains_key(&slug) {
                    let n = self.suffix.entry(root.clone()).or_default();
                    *n += 1;
                    slug = format!("{root}-{n}");
                }
                self.anchors.insert(slug, target);
                self.outline.push(TextOutlineItem {
                    title,
                    level: *level,
                    byte_offset,
                    line: lines
                        .partition_point(|&n| n <= byte_offset)
                        .saturating_sub(1),
                });
            }
            BlockKind::Paragraph(spans) => self.spans(spans, top),
            BlockKind::List { items, .. } => {
                for child in items.iter().flat_map(|i| &i.blocks) {
                    self.visit(child, top, lines);
                }
            }
            BlockKind::Table { rows, .. } => {
                for cell in rows.iter().flatten() {
                    self.spans(cell, top);
                }
            }
            BlockKind::Footnote { blocks, .. }
            | BlockKind::BlockQuote { blocks, .. }
            | BlockKind::Details { blocks, .. }
            | BlockKind::HtmlGroup { blocks } => {
                if let BlockKind::Footnote { label, .. } = &block.kind {
                    self.notes.define(label, target);
                }
                if let BlockKind::Details { summary, .. } = &block.kind {
                    self.spans(summary, top);
                }
                for child in blocks {
                    self.visit(child, top, lines);
                }
            }
            _ => {}
        }
    }
}

impl MarkdownDoc {
    pub(super) fn index(&mut self, source: &str) {
        let lines: Vec<_> = std::iter::once(0)
            .chain(source.match_indices('\n').map(|(at, _)| at + 1))
            .collect();
        let mut index = Index::default();
        for (top, block) in self.blocks.iter().enumerate() {
            index.visit(block, top, &lines);
        }
        let mut notes = index.notes;
        for (label, target) in index.refs {
            if let Some(&id) = notes.labels.get(&UniCase::new(label)) {
                let note = &mut notes.entries[id];
                if note.number.is_none() {
                    notes.order.push(id);
                    note.number = Some(notes.order.len());
                }
                note.references.push(target);
            }
        }
        self.notes = notes;
        self.anchors = index.anchors;
        self.outline = index.outline;
    }
}
