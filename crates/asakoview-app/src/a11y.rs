//! Windows TextPattern 的阅读片段。只向 GPUI 的树追加叶子，由其处理 COM、
//! 屏幕原点、事件和 HWND 生命周期。所有可变状态限本窗 UI 线程、当前帧。
//!
//! 坐标约定：Flow 是 UTF-8 字节；提取版沿用高 32 位页号；纸面也用高位页号，
//! 低位却是 PageText 字符序号。只有提交树时才转换成 run 内的可选单位下标。
use super::*;
use gpui::accesskit::{
    Action, ActionData, Node, NodeId, Rect, Role, ScrollHint, TextDirection, TextPosition,
    TextSelection,
};
use pdf_source_view::PAGE;
use std::{cell::RefCell, collections::BTreeMap, ops::Range, rc::Rc};
use unicode_segmentation::UnicodeSegmentation;

mod actions;
use actions::selection;
mod flow;
mod paper;
#[cfg(test)]
mod tests;
pub(crate) use flow::FlowCache;
pub(crate) use paper::PageLines;

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Text(ParseKey, ViewMode, Option<usize>, bool),
    Extracted(DocumentId, u64),
    Paper(DocumentId, u64),
}
impl View {
    fn of(e: &TabEntry) -> Option<Self> {
        if let Some(s) = e.text() {
            let f = s.file.borrow();
            if e.visual_route().is_some()
                || s.structured()
                || s.reading.viewing()
                || s.mode == ViewMode::Reading
                    && (f.kind == DocumentKind::Workbook || f.preview.md.is_some() && !f.fresh())
            {
                return None;
            }
            return Some(Self::Text(
                f.parse_key(),
                s.mode,
                s.inline.as_ref().map(|x| x.index),
                s.reading.show_syntax,
            ));
        }
        let s = e.pdf()?;
        let generation = s.content_gen.current().value;
        if s.source.active {
            Some(Self::Extracted(s.meta.id, generation))
        } else {
            s.capabilities()
                .text_selection
                .then_some(Self::Paper(s.meta.id, generation))
        }
    }

    fn name(e: &TabEntry) -> &'static str {
        match (e.pdf().is_some(), e.mode()) {
            (false, ViewMode::Reading) => "reading",
            (false, ViewMode::Source) => "source",
            (true, ViewMode::Source) => "extracted",
            (true, ViewMode::Reading) => "paper",
        }
    }

    fn generation(self) -> (u64, u64) {
        match self {
            Self::Text(key, ..) => (key.generation, key.revision),
            Self::Extracted(id, n) | Self::Paper(id, n) => (id.0, n),
        }
    }
}

fn owns_focus(v: &WorkspaceWindow, id: TabId, cx: &App) -> bool {
    v.nav.reading() == Some(id)
        && v.modal == Modal::None
        && v.closing.is_none()
        && v.searches.active.is_none()
        && v.page_editor.is_none()
        && v.brush.is_none()
        && !app(cx).blocked()
        && !v.pdf_input_active(cx)
        && !tab(cx, id).pdf().is_some_and(|s| {
            !s.source.active
                && !v.app_fullscreen()
                && s.deck
                    .as_ref()
                    .is_some_and(|d| d.notes_focused(s.current()))
        })
}

#[derive(Clone)]
pub(crate) struct Frame {
    id: TabId,
    view: View,
    window: gpui::WindowId,
    editable: bool,
    focused: bool,
    selection: Option<(usize, usize)>,
    state: Rc<RefCell<State>>,
}

#[derive(Default)]
struct State {
    // list 可能撤销一次预排再排，逻辑行 + 折行起点相同时只保留最后一次。
    rows: BTreeMap<(usize, usize), Vec<Fragment>>,
    // 只登记 push_child 成功的节点。动作与本帧选区使用同一张反查表。
    committed: Vec<(NodeId, Mapping)>,
    previous: flow::Cache,
    viewport: Option<Rect>,
}

// 这里必须惰性调用：连上一帧缓存和 PDF 页需求也不在关门时访问。
fn activated<T>(active: bool, build: impl FnOnce() -> Option<T>) -> Option<T> {
    if active { build() } else { None }
}

impl Frame {
    pub(crate) fn new(v: &WorkspaceWindow, id: TabId, w: &Window, cx: &App) -> Option<Self> {
        activated(w.is_a11y_active(), || {
            let e = tab(cx, id);
            let view = View::of(e)?;
            let editable = e.text().is_some_and(TextSession::editable) && e.capabilities().editable;
            let focused = owns_focus(v, id, cx) && v.focus.is_focused(w);
            let mut state = State::default();
            let selection = if let Some(f) = e.flow() {
                state.previous = f.accessible_lines.take();
                (f.anchor != f.head || editable && focused).then_some((f.anchor, f.head))
            } else {
                let s = &e.pdf()?.selection;
                s.text
                    .as_ref()
                    .filter(|_| !s.range.is_empty())
                    .map(|(page, _)| {
                        let a = page * PAGE + s.range.start;
                        let b = page * PAGE + s.range.end;
                        if s.reversed { (b, a) } else { (a, b) }
                    })
            };
            Some(Self {
                id,
                view,
                window: w.window_handle().window_id(),
                editable,
                focused,
                selection,
                state: Rc::new(RefCell::new(state)),
            })
        })
    }

    fn commit(&self, tree: &mut gpui::A11ySubtreeBuilder) {
        let mut state = self.state.borrow_mut();
        state.previous.clear();
        state.viewport = tree.parent_node().bounds();
        let mut complete = true;
        for (key, mut parts) in std::mem::take(&mut state.rows) {
            let ids: Vec<_> = parts
                .iter()
                .map(|part| {
                    tree.synthetic_node_id((
                        self.view.generation(),
                        key,
                        part.mapping.start,
                        part.offset,
                    ))
                })
                .collect();
            for (i, mut part) in parts.drain(..).enumerate() {
                if i > 0 {
                    part.node.set_previous_on_line(ids[i - 1]);
                }
                if let Some(next) = ids.get(i + 1) {
                    part.node.set_next_on_line(*next);
                }
                if tree.push_child(ids[i], part.node) {
                    state.committed.push((ids[i], part.mapping));
                } else {
                    complete = false;
                }
            }
        }
        if !self.editable {
            tree.parent_node().set_read_only();
        }
        if complete
            && let Some((a, b)) = self.selection
            && let Some(selection) = selection(&state.committed, a, b, self.view)
        {
            tree.parent_node().set_text_selection(selection);
        }
    }
}

/// 不加透明命中层。只在已激活的窗注册父节点和本帧实际存在的叶子的动作。
pub(crate) fn container(
    body: Div,
    id: TabId,
    frame: Option<Frame>,
    cx: &Context<WorkspaceWindow>,
) -> gpui::Stateful<Div> {
    // AccessKit 首次激活时不可连带重置子控件已有的 GPUI ElementId。
    let name = View::name(tab(cx, id));
    let body = body.id((name, id));
    let Some(frame) = frame else { return body };
    let owner = cx.weak_entity();
    let paint_owner = owner.clone();
    let commit = frame.clone();
    let scroll = frame.clone();
    body.accessibility_id(format!("asako-{name}-{id}"))
        .role(if frame.editable {
            Role::MultilineTextInput
        } else {
            Role::Document
        })
        .aria_label(tab(cx, id).title())
        .when(frame.focused, |d| d.aria_active_descendant())
        .a11y_synthetic_children(move |tree| commit.commit(tree))
        .on_a11y_action(Action::SetTextSelection, move |data, w, cx| {
            if let Some(ActionData::SetTextSelection(request)) = data {
                let _ = owner.update(cx, |v, cx| frame.select(*request, v, w, cx));
            }
        })
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |_, _, w, _| {
                    for (node, _) in &scroll.state.borrow().committed {
                        let owner = paint_owner.clone();
                        let frame = scroll.clone();
                        let node = *node;
                        w.on_a11y_action(node, Action::ScrollIntoView, move |data, w, cx| {
                            let _ = owner.update(cx, |v, cx| frame.scroll(node, data, v, w, cx));
                        });
                    }
                },
            )
            .absolute()
            .size(px(0.)),
        )
}

fn physical(b: Bounds<Pixels>, scale: f32) -> Rect {
    let p = |n: Pixels| (f32::from(n) * scale) as f64;
    Rect::new(p(b.left()), p(b.top()), p(b.right()), p(b.bottom()))
}

#[derive(Debug)]
struct Unit {
    bytes: Range<usize>,
    source: Range<usize>,
    word: bool,
    // Flow 为相对行首的逻辑像素；纸面为旋转前的页点。绝不缓存客户区坐标。
    rect: Rect,
}

#[derive(Debug)]
struct Line {
    value: String,
    units: Vec<Unit>,
}

impl Line {
    fn new(value: String, mut map: impl FnMut(Range<usize>) -> (Range<usize>, Rect)) -> Self {
        static WORDS: std::sync::LazyLock<icu_segmenter::WordSegmenterBorrowed<'static>> =
            std::sync::LazyLock::new(|| {
                icu_segmenter::WordSegmenter::new_dictionary(Default::default())
            });
        let mut units = Vec::new();
        let mut starts = WORDS.segment_str(&value).peekable();
        for (i, cluster) in value.grapheme_indices(true) {
            let mut start = i;
            let end = i + cluster.len();
            // 通常一个扩展字素就是一个单位（含 CRLF、ZWJ 和组合附标）。
            // 单个恶意超长字素没有 u8 编码，才退到 UTF-8 标量边界，绝不截字节。
            while start < end {
                let stop = value.floor_char_boundary(end.min(start + u8::MAX as usize));
                while starts.peek().is_some_and(|&n| n < start) {
                    starts.next();
                }
                let word = starts.peek() == Some(&start);
                let bytes = start..stop;
                let (source, rect) = map(bytes.clone());
                units.push(Unit {
                    bytes,
                    source,
                    word,
                    rect,
                });
                start = stop;
            }
        }
        Self { value, units }
    }
}

struct Fragment {
    offset: usize,
    node: Node,
    mapping: Mapping,
}

struct Mapping {
    // 富文本两段间可能隔着 **、](url) 等隐藏标记。不能用单一公共边界：
    // 左端取后一字开头，右端取前一字结尾，才不会把链接地址选入正文。
    source: Vec<Range<usize>>,
    start: usize,
    bounds: Rect,
    clip: Rect,
}
impl Mapping {
    fn end(&self) -> usize {
        self.source.last().map_or(self.start, |s| s.end)
    }
    fn at(&self, i: usize, right: bool) -> Option<usize> {
        if i > self.source.len() {
            return None;
        }
        if right && i > 0 {
            Some(self.source[i - 1].end)
        } else {
            Some(self.source.get(i).map_or_else(|| self.end(), |s| s.start))
        }
    }
}

/// 按实际文字方向把物理字框变成相对 run 起边的位置。先裁剪再算相对值，
/// 否则横向滚过半个字时 RangeFromPoint 会错一列。
fn axis(r: Rect, d: TextDirection) -> (f64, f64) {
    match d {
        TextDirection::LeftToRight => (r.x0, r.x1),
        TextDirection::RightToLeft => (-r.x1, -r.x0),
        TextDirection::TopToBottom => (r.y0, r.y1),
        TextDirection::BottomToTop => (-r.y1, -r.y0),
    }
}

fn fragments(
    line: &Line,
    direction: TextDirection,
    clip: Rect,
    project: impl Fn(Rect) -> Rect,
    selected: Option<(usize, usize)>,
) -> Vec<Fragment> {
    let mut result = vec![];
    let mut i = 0;
    while i < line.units.len() {
        let first = &line.units[i];
        let visible =
            |r: Rect| r.x1 >= clip.x0 && r.x0 < clip.x1 && r.y1 >= clip.y0 && r.y0 < clip.y1;
        let wanted = |u: &Unit| {
            selected.is_some_and(|(a, b)| u.source.end > a.min(b) && u.source.start < a.max(b))
        };
        let on_screen = visible(project(first.rect));
        if !on_screen && !wanted(first) {
            i += 1;
            continue;
        }
        let offset = i;
        let mut boxes = vec![];
        let mut bounds = project(first.rect);
        // 每行内按逻辑下标切块，最大下标和尾插入点都可用 u8 表示。
        let limit = ((offset / 255 + 1) * 255).min(line.units.len());
        while i < limit {
            let u = &line.units[i];
            let r = project(u.rect);
            if visible(r) != on_screen || !on_screen && !wanted(u) {
                break;
            }
            bounds = bounds.union(r);
            boxes.push(r);
            i += 1;
        }
        let units = &line.units[offset..i];
        let mut node = Node::new(Role::TextRun);
        node.set_value(&line.value[first.bytes.start..units.last().unwrap().bytes.end]);
        node.set_character_lengths(
            units
                .iter()
                .map(|u| u.bytes.len() as u8)
                .collect::<Vec<_>>(),
        );
        node.set_word_starts(
            units
                .iter()
                .enumerate()
                .filter_map(|(j, u)| u.word.then_some(j as u8))
                .collect::<Vec<_>>(),
        );
        node.set_text_direction(direction);
        node.add_action(Action::ScrollIntoView);
        // 脱屏的已选文字保留值和滚动目标，不向客户端冒充屏幕上的一条细线。
        let origin = if on_screen {
            bounds.intersect(clip)
        } else {
            bounds
        };
        if on_screen {
            node.set_bounds(origin);
        }
        let base = axis(origin, direction).0;
        let mut positions = Vec::with_capacity(units.len());
        let mut widths = Vec::with_capacity(units.len());
        for b in boxes {
            let (lo, hi) = axis(if on_screen { b.intersect(clip) } else { b }, direction);
            positions.push((lo - base) as f32);
            widths.push((hi - lo) as f32);
        }
        node.set_character_positions(positions);
        node.set_character_widths(widths);
        result.push(Fragment {
            offset,
            node,
            mapping: Mapping {
                source: units.iter().map(|u| u.source.clone()).collect(),
                start: first.source.start,
                bounds,
                clip,
            },
        });
    }
    result
}
