//! 正文与查找框分别注册输入实体。编辑坐标是全文 UTF-8；只在系统边界转换
//! UTF-16。命中、上下移动、光标和候选窗都复用 paint 实际用过的 WrappedLine。
use super::*;
use asakoview_text::{TextBuffer, buffer::MatchIndex};
use gpui::{
    EntityInputHandler, FocusHandle, ListAlignment, ListOffset, ListState, UTF16Selection,
    WrappedLine,
};
use std::{cell::RefCell, ops::Range, rc::Rc};
use unicode_segmentation::UnicodeSegmentation;

pub struct Hit {
    /// 多列排版用整个格子命中，不能按文字末端猜测边界（特别是空格、空单元格）。
    pub cell: Option<Bounds<Pixels>>,
    pub origin: Point<Pixels>,
    pub height: Pixels,
    pub line: Rc<WrappedLine>,
    pub start: usize,
    // 富文本的显示字节与 Markdown 源字节并非一一对应。
    pub spans: Vec<(Range<usize>, Range<usize>, Option<String>)>,
}
impl Hit {
    pub fn source(&self, offset: usize) -> usize {
        for (a, b, _) in &self.spans {
            if offset <= a.end {
                return if offset == a.end {
                    b.end
                } else {
                    b.start + offset.saturating_sub(a.start).min(b.len())
                };
            }
        }
        self.start + offset
    }
    pub fn at(&self, p: Point<Pixels>) -> usize {
        let mut relative = p - self.origin;
        relative.y = relative.y.clamp(
            px(0.),
            self.height * (1 + self.line.wrap_boundaries.len()) as f32 - px(0.5),
        );
        self.line
            .closest_index_for_position(relative, self.height)
            .unwrap_or_else(|n| n)
            .min(self.line.len())
    }
    pub fn caret(&self, n: usize) -> Option<Bounds<Pixels>> {
        let offset = if self.spans.is_empty() {
            n.checked_sub(self.start)?
        } else {
            let (a, b, _) = self
                .spans
                .iter()
                .find(|(_, b, _)| b.start <= n && n <= b.end)?;
            a.start.checked_add(n.checked_sub(b.start)?.min(a.len()))?
        };
        if offset > self.line.len() || !self.line.text.is_char_boundary(offset) {
            return None;
        }
        let mut pos = self.line.position_for_index(offset, self.height)?;
        // 恰好在折行边界时，GPUI 默认给出上一视觉行的尾部；插入点应在下一行首。
        if let Some(i) = self.line.wrap_boundaries.iter().position(|b| {
            self.line.unwrapped_layout.runs[b.run_ix].glyphs[b.glyph_ix].index == offset
        }) {
            pos = point(px(0.), self.height * (i + 1) as f32);
        }
        Some(Bounds::new(self.origin + pos, size(px(1.5), self.height)))
    }
}
pub type Geometry = Rc<RefCell<Vec<Hit>>>;
pub struct Flow {
    pub list: ListState,
    pub motion: flow_scroll::Motion,
    pub fraction: Option<(usize, f32)>,
    pub hit_items: Vec<usize>,
    pub rail: RefCell<flow_rail::Ticks>,
    pub search_generation: u64,
    pub zoom: f64,
    pub zoom_mode: Option<config::PictureZoomMode>,
    pub x: f32,
    pub head: usize,
    pub anchor: usize,
    pub marked: Option<Range<usize>>,
    pub geometry: Geometry,
    pub(crate) accessible_lines: a11y::FlowCache,
    /// 目标是源字节，校正完成后保留首行实测落点，不保存失效的布局对象。
    pub book_seek: Option<(usize, u8)>,
    pub book_line: Option<(gpui::ListOffset, usize)>,
    pub query: String,
    pub hits: MatchIndex,
    pub cancel: Arc<std::sync::atomic::AtomicBool>,
    pub index: usize,
    pub pending: Option<gpui::Task<()>>,
    pub reveal: bool,
    pub reveal_retries: u8,
    /// 搜索首帧测量结束后才向上滚出上下文，不用负的列表锚点。
    pub reveal_context: bool,
    /// 闪烁只在当前窗口有插入点时唤醒；输入与移动都从亮相位重新开始。
    pub blink_start: Instant,
    pub blink_timer: Option<gpui::Task<()>>,
    pub metrics: (f32, f32, bool),
    /// 正文可绘制区域，相对于列表左边界；横移、光标跟随与排版共用。
    pub text_left: f32,
    pub text_width: f32,
    pub bare_zoom: Option<f64>,
    pub display_size: Option<anim::Tween>,
    pub jump: Option<(usize, anim::Tween)>,
}
impl Drop for Flow {
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}
impl Default for Flow {
    fn default() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, px(320.)),
            motion: Default::default(),
            fraction: None,
            hit_items: vec![],
            rail: Default::default(),
            search_generation: 0,
            zoom: 1.,
            zoom_mode: None,
            x: 0.,
            head: 0,
            anchor: 0,
            marked: None,
            geometry: Default::default(),
            accessible_lines: Default::default(),
            book_seek: None,
            book_line: None,
            query: String::new(),
            hits: Default::default(),
            cancel: Default::default(),
            index: 0,
            pending: None,
            reveal: false,
            reveal_retries: 0,
            reveal_context: false,
            blink_start: Instant::now(),
            blink_timer: None,
            metrics: Default::default(),
            text_left: 0.,
            text_width: 0.,
            bare_zoom: None,
            display_size: None,
            jump: None,
        }
    }
}
impl Flow {
    /// 远距离目录跳转先直接选中目标，再用很小的页内行程落位；不会为过渡
    /// 逐一测量经过的几千个块。手动滚动、选字和模式切换随时能接管。
    pub fn animate(&mut self, target: f32, frame: &mut anim::Frame) -> f32 {
        if let Some((index, offset)) = &mut self.jump {
            let y = offset.to(0., 140, frame);
            self.list.scroll_to(ListOffset {
                item_ix: *index,
                offset_in_item: px(y),
            });
            if !offset.running() {
                self.jump = None;
            }
        }
        self.display_size
            .get_or_insert_with(|| anim::Tween::at(target))
            .to(target, 105, frame)
    }
    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.head.max(self.anchor)
    }
    pub fn move_to(&mut self, p: usize, extend: bool) {
        self.brake();
        self.blink_start = Instant::now();
        self.blink_timer = None;
        self.head = p;
        if !extend {
            self.anchor = p;
        }
        self.marked = None;
    }
    pub fn scroll(&self, i: usize) {
        self.list.scroll_to(ListOffset {
            item_ix: i.min(self.list.item_count().saturating_sub(1)),
            offset_in_item: px(0.),
        });
    }
    pub fn reset(&self, n: usize, i: usize) {
        self.list.reset(n);
        self.scroll(i);
    }
    /// 关闭面板时同时释放缩略轨缓存和检索索引。
    pub fn close_search(&mut self) {
        self.clear_search();

        self.hit_items = Vec::new();
    }
    pub fn clear_search(&mut self) {
        self.search_generation = self.search_generation.wrapping_add(1);
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if self.reveal_context {
            self.reveal = false;
            self.reveal_context = false;
        }
        self.hits.clear();
        self.hit_items.clear();
        self.pending = None;
        self.query.clear();
        self.index = 0;
    }
    // 按实际视觉行而非固定行高跳转。跨段留白、标题和表格行高都不同；
    // 只比较目标方向的行，再在最近一行按横坐标命中，避免停在原行。
    fn adjacent(&self, up: bool) -> Option<usize> {
        let caret = self.caret(self.head)?;
        let g = self.geometry.borrow();
        let mut best = None;
        for h in g.iter() {
            let n = h.line.wrap_boundaries.len() + 1;
            let y = if up {
                let k = ((caret.top() - h.origin.y) / h.height)
                    .floor()
                    .min(n as f32);
                if k < 1. {
                    continue;
                }
                h.origin.y + h.height * (k - 0.5)
            } else {
                let k = ((caret.bottom() - h.origin.y) / h.height).ceil().max(0.);
                if k >= n as f32 {
                    continue;
                }
                h.origin.y + h.height * (k + 0.5)
            };
            let p = point(caret.left(), y);
            let dx = (h.origin.x - p.x)
                .max(p.x - h.origin.x - h.line.unwrapped_layout.width)
                .max(px(0.));
            let distance = f32::from((y - caret.center().y).abs()) * 10000. + f32::from(dx);
            if best.is_none_or(|(d, _)| distance < d) {
                best = Some((distance, h.source(h.at(p))));
            }
        }
        best.map(|(_, n)| n)
    }
    pub fn nearest(&self, p: Point<Pixels>) -> Option<(usize, Option<String>)> {
        let g = self.geometry.borrow();
        let h = g.iter().min_by_key(|h| {
            let inside = h.cell.is_some_and(|cell| cell.contains(&p));
            let d = p - h.origin;
            let dy = (-d.y)
                .max(d.y - h.height * (1 + h.line.wrap_boundaries.len()) as f32)
                .max(px(0.));
            let dx = (-d.x).max(d.x - h.line.unwrapped_layout.width).max(px(0.));
            (!inside, (f32::from(dy) * 10000. + f32::from(dx)) as usize)
        })?;
        let at = h.at(p);
        let relative = p - h.origin;
        // 仅真实字形下可点击，行尾右半个字形不能误算成下一段链接。
        let exact = h.line.index_for_position(relative, h.height).ok();
        let link = h
            .spans
            .iter()
            .find(|(r, _, _)| exact.is_some_and(|i| r.contains(&i)))
            .and_then(|s| s.2.clone());
        // 同一个显示位置可能是前一段末尾，也可能是 **粗体** 的首字。
        // 取实际按下的字形决定光标落在标记内侧还是外侧。
        let pos = exact
            .and_then(|i| {
                h.spans
                    .iter()
                    .find(|(a, _, _)| a.start == at && a.contains(&i))
            })
            .map_or_else(|| h.source(at), |(_, b, _)| b.start);
        Some((pos, link))
    }
    /// 只在当前物理行、当前单元格内跨过隐藏的语法；不能误跨表格分隔符。
    fn visible_row(&self, row: Range<usize>) -> Option<Range<usize>> {
        let geometry = self.geometry.borrow();
        let cell = geometry
            .iter()
            .find(|h| {
                h.spans
                    .iter()
                    .any(|(_, r, _)| r.start <= self.head && self.head <= r.end)
            })?
            .cell;
        let mut runs = geometry
            .iter()
            .filter(|h| h.cell == cell)
            .flat_map(|h| h.spans.iter().map(|(_, r, _)| r))
            .filter(|r| r.start >= row.start && r.end <= row.end);
        let mut visible = runs.next()?.clone();
        for r in runs {
            visible.start = visible.start.min(r.start);
            visible.end = visible.end.max(r.end);
        }
        Some(visible)
    }
    /// 两个相邻字形中间可能隔着 **、反引号或链接目标。
    /// 左右键直接跨过不可见区，不在其中停留多次。
    fn across_markup(&self, to: usize, row: Range<usize>) -> usize {
        let backward = to < self.head;
        let g = self.geometry.borrow();
        let runs = || g.iter().flat_map(|h| h.spans.iter().map(|(_, r, _)| r));
        if !runs().any(|r| {
            if backward {
                r.start == self.head
            } else {
                r.end == self.head
            }
        }) {
            return to;
        }
        let adjacent = runs()
            .filter(|r| row.start <= r.start && r.end <= row.end)
            .filter_map(|r| {
                if backward {
                    (r.end < self.head).then_some(r.end)
                } else {
                    (r.start > self.head).then_some(r.start)
                }
            })
            .min_by_key(|n| n.abs_diff(self.head));
        if runs().any(|r| r.start <= to && to <= r.end) {
            to
        } else {
            adjacent.unwrap_or(to)
        }
    }
    pub fn caret(&self, n: usize) -> Option<Bounds<Pixels>> {
        self.geometry.borrow().iter().find_map(|h| h.caret(n))
    }
}
/// 文件身份随拆窗保留；同窗多标签只通知一次，绝不按相似路径广播。
pub(crate) fn notify_file(file: &SharedFile, cx: &mut App) {
    let owners: HashSet<_> = app(cx)
        .sessions
        .values()
        .filter(|e| e.text().is_some_and(|s| Rc::ptr_eq(&s.file, file)))
        .map(|e| e.owner)
        .collect();
    for owner in owners {
        cx.notify(owner);
    }
}
pub fn rebuild(file: &SharedFile, cx: &mut App) {
    let weak = Rc::downgrade(file);
    let task = cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(105))
            .await;
        let Some(file) = weak.upgrade() else { return };
        let (text, key, separator) = {
            let f = file.borrow();
            let key = f.parse_key();
            // 编辑已识别的表时锁定方言，不能因某格恰好含分号而翻转整张表。
            (
                f.buf.text().to_owned(),
                key,
                f.separator
                    .or_else(|| f.preview.table.as_ref().map(|t| t.sep)),
            )
        };
        let preview = cx
            .background_spawn(async move {
                Preview::build_as(&text, key.lang, key.revision, key.rich, separator)
            })
            .await;
        cx.update(|cx| {
            if file.borrow().parse_key() != key
                || !app(cx)
                    .sessions
                    .values()
                    .any(|e| e.text().is_some_and(|s| Rc::ptr_eq(&s.file, &file)))
            {
                return;
            }
            let mut f = file.borrow_mut();
            let mut preview = preview;
            // 原文件未重新加载。保持媒体键和格式菜单目标有效，避免每次停笔都重载图片。
            preview.media_epoch = f.preview.media_epoch.clone();
            if let Some(o) = &f.office {
                preview.office_outline(o, &f.buf);
            }
            let anchors = app(cx)
                .sessions
                .iter()
                .filter_map(|(&id, e)| {
                    let s = e
                        .text()
                        .filter(|s| Rc::ptr_eq(&s.file, &file) && s.mode == ViewMode::Reading)?;
                    Some((
                        id,
                        s.top(&f),
                        s.flow.list.logical_scroll_top().offset_in_item,
                    ))
                })
                .collect::<Vec<_>>();
            // 不完整的 XML 在逐字输入时很常见。只继承同一代的画面，
            // 错误范围与源码统计仍来自本次修订，另存/重载不会借用旧图。
            if key.rich == RichViewKind::Svg && preview.problem.is_some() {
                preview.svg = f.preview.svg.take();
            }
            f.preview = preview;
            drop(f);
            for (id, byte, offset) in anchors {
                let s = tab_mut(cx, id).text_mut().unwrap();
                if s.structured() {
                    s.sync_structure(true);
                    s.flow.clear_search();
                    s.structured.hits.clear();
                    s.structured.filtered = false;
                    s.structured.matched_rows.clear();
                }
                let f = file.borrow();
                if s.inline.is_some() {
                    s.bind_inline(&f);
                }
                let count = s.count(&f);
                let item_ix = s.item(&f, byte);
                let list = &s.flow.list;
                if count != list.item_count() {
                    list.reset(count);
                    list.scroll_to(ListOffset {
                        item_ix,
                        offset_in_item: offset,
                    });
                } else if item_ix != list.logical_scroll_top().item_ix {
                    list.scroll_to(ListOffset {
                        item_ix,
                        offset_in_item: offset,
                    });
                }
            }
            notify_file(&file, cx);
        });
    });
    file.borrow_mut().parse = Some(task);
}
/// 同文件其他窗口的选区也要重定位；旧坐标即使没有越界，也可能指向半个汉字。
fn changed(
    editor: Option<TabId>,
    file: &SharedFile,
    range: Range<usize>,
    len: usize,
    grid: bool,
    cx: &mut App,
) {
    let blocks = {
        let f = &mut *file.borrow_mut();
        if !grid {
            // 任何源码修改都使旧只读索引失效，不能再用旧范围读取新的 UTF-8。
            if f.rich.structured() {
                f.preview.revision = u64::MAX;
            }
            f.preview.tree = None;
            f.preview.table = None;
            f.preview.problem = None;
        }
        f.preview
            .md
            .as_mut()
            .map(|md| md.edit_blocks(f.buf.text(), range.clone(), len))
    };
    let f = file.borrow();
    for (&other, e) in &mut state(cx).sessions {
        let Some(s) = e.text_mut().filter(|s| Rc::ptr_eq(&s.file, file)) else {
            continue;
        };
        let b = f.display(s.mode);
        let range = &range;
        s.structured.hits.clear();
        s.structured.grid.stats = None;
        // 退出筛选会重新显示隐藏记录，收起旧矩形以免下一次删除意外波及它们。
        if s.structured.filtered {
            s.structured.grid.anchor = None;
        }
        s.structured.filtered = false;
        s.structured.matched_rows.clear();
        if !grid || editor != Some(other) {
            s.structured.draft = None;
        }
        let map = |n: usize| {
            b.text().floor_char_boundary(if n <= range.start {
                n
            } else if n <= range.end {
                range.start + len
            } else {
                n - range.len() + len
            })
        };
        if blocks.is_some() {
            s.reading.changed(range.clone(), len);
        }
        s.flow.clear_search();
        if editor.is_none() {
            // 勾选是等长替换，所有视图都保留原光标、选区、输入焦点和滚动位置。
            debug_assert_eq!(range.len(), len);
        } else if editor != Some(other) {
            s.flow.move_to(map(s.flow.head), true);
            s.flow.anchor = map(s.flow.anchor);
            s.inline = None;
        } else {
            s.flow
                .move_to(b.text().floor_char_boundary(range.start + len), false);
            if s.inline.is_some() {
                s.bind_inline(&f);
            }
            s.flow.reveal = s.editable();
        }
        if s.mode == ViewMode::Reading && s.grid() {
            // 网格事务即使跨行也不能把活动格跳到末行。源码改写或其他分栏的
            // 修改可能使原选区失效，按新的正文坐标重新定位，不留越界的矩形。
            if grid && editor == Some(other) {
                let (i, j) = s.structured.cell;
                if let Some(t) = &f.preview.table {
                    s.structured.cell = (i.min(t.rows.len() - 1), j.min(t.columns - 1));
                }
                s.flow
                    .move_to(text_view::grid::span(&f, s.structured.cell).start, false);
                s.flow.reveal = true;
            } else {
                s.sync_structure(false);
            }
        }
        let list = &s.flow.list;
        let n = s.count(&f);
        if s.mode == ViewMode::Reading
            && let Some((old, count)) = &blocks
        {
            if n != list.item_count() {
                let top = list.logical_scroll_top();
                list.splice(old.clone(), *count);
                if old.contains(&top.item_ix) {
                    list.scroll_to(ListOffset {
                        item_ix: top.item_ix.min(old.start + count - 1),
                        ..top
                    });
                }
            }
        } else if n != list.item_count() {
            // 源码/纯文本只增删变动行，保留其余行的实测高度和首行的像素偏移。
            let old = list.item_count();
            let at = (b.line_of(range.start) + 1).min(old.min(n));
            list.splice(at..at + old.saturating_sub(n), n.saturating_sub(old));
        }
    }
    drop(f);
    if !grid {
        rebuild(file, cx);
    }
    notify_file(file, cx);
}
/// 直接使用解析器校验过的任务标记，不经普通输入的光标迁移路径。
pub fn toggle_task(id: TabId, task: &asakoview_text::markdown::TaskMarker, cx: &mut App) {
    if app(cx).blocked() {
        return;
    }
    let Some(s) = tab(cx, id).text() else { return };
    if s.mode != ViewMode::Reading || s.flow.marked.is_some() {
        return;
    }
    let file = s.file.clone();
    let mut f = file.borrow_mut();
    if f.native_ebook() || f.format.lossy || f.block.is_some() || !task.toggle(&mut f.buf) {
        return;
    }
    drop(f);
    let at = task.source_range.start + 1;
    changed(None, &file, at..at + 1, 1, false, cx);
}

pub fn replace(id: TabId, r: Range<usize>, text: &str, merge: bool, cx: &mut App) -> bool {
    if app(cx).blocked() {
        return false;
    }
    let Some(file) = tab(cx, id).text().map(|s| s.file.clone()) else {
        return false;
    };
    let mut f = file.borrow_mut();
    if f.native_ebook() {
        return false;
    }
    let grid;
    let mut caret = None;
    let (r, text) = if f.kind == DocumentKind::Workbook {
        let Some(change) =
            text_view::office::grid_change(f.office.as_ref().unwrap(), &f.buf, r, text)
        else {
            return false;
        };
        caret = Some(change.caret);
        grid = change.text;
        (change.range, grid.as_str())
    } else {
        (r, text)
    };
    // 结构视图只可通过字段事务或显式格式化落笔，禁止普通粘贴覆盖结构。
    if f.rich.structured() && tab(cx, id).mode() == ViewMode::Reading {
        return false;
    }
    let old = f.buf.text().len();
    // 共享文件的合并边界也必须共享。IME 组词由输入法自己结束，不按停顿拆字。
    let owner = tab(cx, id).owner;
    let composing = tab(cx, id).flow().is_some_and(|f| f.marked.is_some());
    let now = Instant::now();
    if merge
        && !composing
        && !matches!(f.last_typing,Some((i,o,at)) if (i,o)==(id,owner) && now.duration_since(at)<Duration::from_secs(1))
    {
        f.buf.end_edit_group();
    }
    f.last_typing = merge.then_some((id, owner, now));
    let applied = if merge {
        f.buf.replace_merged(r.clone(), text)
    } else {
        f.buf.replace(r.clone(), text)
    };
    if applied {
        let len = f.buf.text().len() - (old - r.len());
        drop(f);
        changed(Some(id), &file, r, len, false, cx);
    } else {
        // 即使粘贴的是相同内容，下面重新定位单元格也需要借用文件。
        drop(f);
    }
    if let Some(pos) = caret {
        let s = tab_mut(cx, id).text_mut().unwrap();
        s.flow.move_to(pos, false);
        s.flow.reveal = true;
        s.bind_inline(&file.borrow());
    }
    true
}
pub fn history(id: TabId, redo: bool, cx: &mut App) {
    if app(cx).blocked() {
        return;
    }
    let Some(file) = tab(cx, id).text().map(|s| s.file.clone()) else {
        return;
    };
    let mut f = file.borrow_mut();
    if f.native_ebook() {
        return;
    }
    let Some((start, removed, inserted)) = f.buf.history_change(redo) else {
        return;
    };
    let sep = f.preview.table.as_ref().map(|t| t.sep);
    if redo {
        f.buf.redo();
    } else {
        f.buf.undo();
    }
    if let Some(sep) = sep {
        f.preview.table = Some(Arc::new(asakoview_text::delimited::Table::parse(
            f.buf.text(),
            sep,
        )));
        f.preview.revision = f.buf.revision();
    }
    drop(f);
    tab_mut(cx, id).text_mut().unwrap().structured.draft = None;
    changed(
        Some(id),
        &file,
        start..start + removed,
        inserted,
        sep.is_some(),
        cx,
    );
}

/// 表格输入在每次 IME 更新时就同步写回字段；合成期间整格替换合并成一次撤销。
/// 结构操作走同一个广播路径，其他分栏即时获得新索引，不会读到悬空范围。
pub fn grid_edit(id: TabId, parts: asakoview_text::delimited::Parts, typing: bool, cx: &mut App) {
    if app(cx).blocked() || parts.is_empty() {
        return;
    }
    let s = tab(cx, id).text().unwrap();
    let row = s.structured.cell.0;
    let file = s.file.clone();
    let mut borrow = file.borrow_mut();
    let f = &mut *borrow;
    if f.kind == DocumentKind::Workbook {
        let Some(sheet) = f.office.as_ref().and_then(|b| b.sheet(row)) else {
            return;
        };
        // 每个片段只能替换本表、一行内的等列数内容，不能损坏后续行的结构。
        if sheet.protected()
            || parts.iter().any(|(range, value)| {
                let i = f.buf.line_of(range.start);
                i < sheet.start
                    || i >= sheet.start + sheet.rows.len()
                    || f.buf.line_of(range.end) != i
                    || value.contains(['\n', '\r'])
                    || f.buf.text()[range.clone()].matches('\t').count()
                        != value.matches('\t').count()
            })
        {
            return;
        }
    } else if f.preview.table.is_none() {
        return;
    }
    let range = parts[0].0.start..parts.last().unwrap().0.end;
    let before = f.buf.text().len();
    let ok = if typing {
        f.buf.replace_merged(range.clone(), &parts[0].1)
    } else {
        f.buf.replace_parts(&parts)
    };
    if !ok {
        return;
    }
    f.parse = None;
    f.last_typing = None;
    let added = f.buf.text().len() - (before - range.len());
    if let Some(table) = f.preview.table.as_mut() {
        let table = Arc::make_mut(table);
        if typing {
            table.edited(f.buf.text(), row, range.len(), added);
        } else {
            *table = asakoview_text::delimited::Table::parse(f.buf.text(), table.sep);
        }
    } else if let Some(book) = &f.office {
        // 工作表顺序和行数固定，无需在每个按键之后重新解析整本工作簿。
        f.preview.office_outline(book, &f.buf);
    }
    f.preview.revision = f.buf.revision();
    drop(borrow);
    changed(Some(id), &file, range, added, true, cx);
}

/// 排版在后台完成后再核验文件代次；正文变更或标签迁移时绝不覆盖新输入。
pub fn apply_format(id: TabId, text: &str, caret: usize, cx: &mut App) {
    let file = tab(cx, id).text().unwrap().file.clone();
    let mut f = file.borrow_mut();
    let range = 0..f.buf.text().len();
    if app(cx).blocked() || !f.buf.replace(range.clone(), text) {
        return;
    }
    let len = f.buf.text().len();
    drop(f);
    changed(Some(id), &file, range, len, false, cx);
    tab_mut(cx, id).flow_mut().unwrap().move_to(caret, false);
}
fn units(b: &TextBuffer, r: Range<usize>) -> Range<usize> {
    b.byte_to_utf16(r.start)..b.byte_to_utf16(r.end)
}
fn bytes(b: &TextBuffer, r: Range<usize>) -> Range<usize> {
    b.utf16_to_byte(r.start)..b.utf16_to_byte(r.end)
}
pub struct EditorInput {
    owner: gpui::WeakEntity<WorkspaceWindow>,
    focus: FocusHandle,
}
impl EditorInput {
    pub fn new(owner: gpui::WeakEntity<WorkspaceWindow>, focus: FocusHandle) -> Self {
        Self { owner, focus }
    }
    fn id(&self, cx: &App) -> Option<TabId> {
        let entity = self.owner.upgrade()?;
        let view = entity.read(cx);
        if app(cx).blocked() || view.modal != Modal::None || view.closing.is_some() {
            return None;
        }
        let id = view.nav.reading()?;
        tab(cx, id)
            .text()
            .filter(|s| (s.editable() || s.grid()) && !s.reading.viewing())
            .map(|_| id)
    }
    fn session<'a>(&self, cx: &'a App) -> Option<&'a TextSession> {
        tab(cx, self.id(cx)?).text()
    }
    fn insert(
        &self,
        r: Option<Range<usize>>,
        text: &str,
        mark: bool,
        selection: Option<Range<usize>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.id(cx) else { return };
        let s = tab(cx, id).text().unwrap();
        if s.grid() {
            text_view::grid::input(id, r, text, mark, selection, cx);
            w.notify_text_input_changed(&self.focus);
            return;
        }
        let file = s.file.clone();
        let mode = s.mode;
        if text == " "
            && !mark
            && s.flow.marked.is_none()
            && self.owner.upgrade().is_some_and(|v| v.read(cx).space)
        {
            // Windows 可能在 KeyDown 后另发 WM_CHAR；待松键时只提交一次。
            return;
        }
        let range = r
            .map(|r| bytes(file.borrow().display(mode), r))
            .or_else(|| s.flow.marked.clone())
            .unwrap_or_else(|| s.flow.range());
        let start = range.start;
        let composing = s.flow.marked.is_some();
        if mark && !composing {
            file.borrow_mut().buf.end_edit_group();
        }
        if !replace(id, range, text, true, cx) {
            return;
        }
        let mut file = file.borrow_mut();
        let f = file.display(mode);
        let flow = tab_mut(cx, id).flow_mut().unwrap();
        let base = f.byte_to_utf16(start);
        let end = f.utf16_to_byte(base + text.replace("\r\n", "\n").encode_utf16().count());
        flow.move_to(end, false);
        if mark && !text.is_empty() {
            flow.marked = Some(start..end);
            if let Some(sel) = selection {
                flow.anchor = f.utf16_to_byte(base + sel.start).min(end);
                flow.head = f.utf16_to_byte(base + sel.end).min(end);
            }
        } else if composing {
            file.buf.end_edit_group();
        }
        w.notify_text_input_changed(&self.focus);
        cx.notify();
    }
}
impl EntityInputHandler for EditorInput {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let s = self.session(cx)?;
        let file = s.file.borrow();
        let b = s.input_buffer(&file);
        let r = bytes(b, r);
        *actual = Some(units(b, r.clone()));
        b.text().get(r).map(str::to_owned)
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let s = self.session(cx)?;
        Some(UTF16Selection {
            range: units(s.input_buffer(&s.file.borrow()), s.input_flow().range()),
            reversed: s.input_flow().head < s.input_flow().anchor,
        })
    }
    fn set_selected_text_range(&mut self, r: Range<usize>, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.id(cx) {
            let s = tab_mut(cx, id).text_mut().unwrap();
            let r = bytes(s.input_buffer(&s.file.borrow()), r);
            s.input_flow_mut().anchor = r.start;
            s.input_flow_mut().head = r.end;
            w.notify_text_selection_changed(&self.focus);
            let owner = tab(cx, id).owner;
            App::notify(cx, owner);
        }
    }
    fn text_length_utf16(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<usize> {
        let s = self.session(cx)?;
        let file = s.file.borrow();
        let b = s.input_buffer(&file);
        Some(b.byte_to_utf16(b.text().len()))
    }
    fn marked_text_range(&self, _: &mut Window, cx: &mut Context<Self>) -> Option<Range<usize>> {
        let s = self.session(cx)?;
        Some(units(
            s.input_buffer(&s.file.borrow()),
            s.input_flow().marked.clone()?,
        ))
    }
    fn unmark_text(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.id(cx) {
            let s = tab_mut(cx, id).text_mut().unwrap();
            s.input_flow_mut().marked = None;
            // 多次中文选词仍是一次整格编辑；只有离开单元格才切分撤销。
            if !s.grid() {
                s.file.borrow_mut().buf.end_edit_group();
            }
            w.notify_text_input_changed(&self.focus);
            let owner = tab(cx, id).owner;
            App::notify(cx, owner);
        }
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert(r, text, false, None, w, cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert(r, text, true, selection, w, cx);
    }
    fn bounds_for_range(
        &mut self,
        r: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let s = self.session(cx)?;
        s.input_flow()
            .caret(s.input_buffer(&s.file.borrow()).utf16_to_byte(r.start))
            .or_else(|| s.input_flow().caret(s.input_flow().head))
    }
    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let s = self.session(cx)?;
        Some(
            s.input_buffer(&s.file.borrow())
                .byte_to_utf16(s.input_flow().nearest(p)?.0),
        )
    }
}
pub fn word(text: &str, byte: usize) -> Range<usize> {
    static SEGMENTER: std::sync::LazyLock<icu_segmenter::WordSegmenterBorrowed<'static>> =
        std::sync::LazyLock::new(|| {
            icu_segmenter::WordSegmenter::new_dictionary(Default::default())
        });
    let mut start = 0;
    for end in SEGMENTER.segment_str(text) {
        if end > byte {
            return start..end;
        }
        start = end;
    }
    start..start
}
pub(super) fn closes_inline(tail: &str) -> bool {
    let rest = tail.trim().trim_start_matches(['*', '_', '~', '=', '`']);
    !tail.is_empty() && (rest.is_empty() || rest.starts_with("](") && rest.ends_with(')'))
}
/// 回车以选区起点为基准。只在阅览模式续写列表，源码、代码围栏和 Shift+Enter
/// 保持普通换行；空列表项直接去掉前缀，不会无限生成空项目。
fn line_break(b: &TextBuffer, r: Range<usize>, list: bool) -> (Range<usize>, String) {
    let row = b.line_range(b.line_of(r.start)).unwrap();
    let before = &b.text()[row.start..r.start];
    let raw = before.trim_start_matches([' ', '\t']);
    let indent = &before[..before.len() - raw.len()];
    let plain = || (r.clone(), format!("\n{indent}"));
    if !list || !r.is_empty() {
        return plain();
    }
    let Some((prefix, rest)) = raw.split_once([' ', '\t']) else {
        return plain();
    };
    let marker = if matches!(prefix, "-" | "+" | "*") {
        prefix.to_owned()
    } else if let Some(num) = prefix.strip_suffix(['.', ')'])
        && num.len() <= 9
        && num.bytes().all(|v| v.is_ascii_digit())
        && let Ok(n) = num.parse::<u32>()
    {
        format!("{}{}", n + 1, &prefix[num.len()..])
    } else {
        return plain();
    };
    let rest = rest.trim_start();
    let task = rest.starts_with("[ ] ") || rest.starts_with("[x] ") || rest.starts_with("[X] ");
    let content = if task { &rest[4..] } else { rest };
    if content.trim().is_empty() && b.text()[r.end..row.end].trim().is_empty() {
        (row, indent.to_owned())
    } else {
        (
            r,
            format!("\n{indent}{marker} {}", if task { "[ ] " } else { "" }),
        )
    }
}

#[test]
fn list_breaks_continue_or_exit_without_trapping_the_caret() {
    for (line, list, expected) in [
        ("  - 项", true, "  - 项\n  - "),
        ("- [x] 已读", true, "- [x] 已读\n- [ ] "),
        ("3. 词条", true, "3. 词条\n4. "),
        ("- ", true, ""),
        ("- [ ] ", true, ""),
        ("- abc", false, "- abc\n"),
    ] {
        let mut b = TextBuffer::new(line);
        let n = line.len();
        let (range, insert) = line_break(&b, n..n, list);
        assert!(b.replace(range, &insert));
        assert_eq!(b.text(), expected);
    }
}

impl WorkspaceWindow {
    pub fn finish_block(&mut self, cx: &mut App) {
        if let Some(id) = self.nav.reading()
            && let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::text_mut)
        {
            s.finish_inline();
            s.end_cell();
        }
    }
    pub fn press_text(
        &mut self,
        id: TabId,
        e: &gpui::MouseDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 必须早于拖窗、focus、end_edit_group 和 move_to：轻点图面时原选区和 IME 均保持。
        if matches!(self.modal, Modal::None | Modal::Search)
            && !self.space
            && e.button == MouseButton::Left
            && let Some(s) = tab_mut(cx, id).text_mut()
            && s.capture_image(e.position, e.modifiers.control)
        {
            self.modal = Modal::None;
            self.drag_button = MouseButton::Left;
            self.drag = Some(Drag::Text(id, e.position, true));
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.drag_window(e, w) {
            return;
        }
        if self.modal == Modal::Search {
            // 交还输入焦点但保留搜索与结果；同一次单击仍可放置光标或选字。
            self.modal = Modal::None;
        } else if self.modal != Modal::None {
            self.act(Cmd::Cancel, w, cx);
            return;
        }
        if self.space || e.button == MouseButton::Middle {
            self.space_tap = None;
            self.drag_button = e.button;
            self.drag = Some(
                if let Some(s) = tab_mut(cx, id).text_mut()
                    && let Some(grab) = s.reading.grab(id, e.position)
                {
                    s.flow.brake();
                    Drag::MarkdownMedia(grab)
                } else {
                    Drag::FlowPan(id, e.position)
                },
            );
            cx.notify();
            return;
        }
        w.focus(&self.focus, cx);
        // 文末下方的整片空纸都代表“继续写”，不按横坐标跳回末行中间，
        // 也不能误点末行上的超链接。表格仍按单元格矩形命中。
        let entry = tab(cx, id);
        let end = entry.text().and_then(|s| {
            let f = s.file.borrow();
            let last = s.flow.list.bounds_for_item(s.count(&f) - 1)?;
            (f.kind != DocumentKind::Workbook && e.position.y >= last.bottom())
                .then(|| (f.display(s.mode).text().len(), None))
        });
        let media = entry.text().and_then(|s| s.media_at(e.position));
        let flow = entry.flow().unwrap();
        let hit = end
            .or_else(|| media.map(|p| (p, None)))
            .or_else(|| flow.nearest(e.position));
        // 源码与行内编辑的字形、末行下方的续写区都用于定位光标。只有排版外的空白可切栏。
        if self.app_fullscreen()
            && flow.range().is_empty()
            && flow.marked.is_none()
            && media.is_none()
            && entry
                .text()
                .is_none_or(|s| s.marks.at(e.position).is_empty())
            && hit.as_ref().is_none_or(|(_, link)| link.is_none())
            && entry.text().is_none_or(|s| !s.editable() || hit.is_none())
        {
            self.reading_press(id, e, cx);
        }
        let Some((mut pos, link)) = hit else {
            return;
        };
        let entry = tab_mut(cx, id);
        if let Some(s) = entry.text_mut()
            && let Some(n) = s.press_markdown(e, link)
        {
            pos = n;
        }
        let sel = if let Some(s) = entry.text() {
            let mut f = s.file.borrow_mut();
            f.buf.end_edit_group();
            let b = f.display(s.mode);
            pos = b.text().floor_char_boundary(pos);
            let r = b.line_range(b.line_of(pos)).unwrap();
            if e.click_count == 2 {
                let range = word(&b.text()[r.clone()], pos - r.start);
                r.start + range.start..r.start + range.end
            } else if e.click_count >= 3 {
                r
            } else {
                pos..pos
            }
        } else {
            entry.pdf().unwrap().source.click(pos, e.click_count)
        };
        let flow = entry.flow_mut().unwrap();
        if !e.modifiers.shift {
            flow.anchor = sel.start;
        }
        flow.move_to(sel.end, true);
        self.drag = Some(Drag::Text(
            id,
            e.position,
            e.click_count == 1 && !e.modifiers.shift,
        ));
        w.notify_text_selection_changed(&self.focus);
        cx.notify();
    }
    pub fn drag_text(
        &mut self,
        id: TabId,
        from: Point<Pixels>,
        p: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.nav.reading() != Some(id)
            || tab_mut(cx, id)
                .text_mut()
                .is_some_and(|s| s.drag_image(from, p))
            || !text_view::interaction::dragged(from, p)
        {
            return;
        }
        let e = tab_mut(cx, id);
        let Some((mut n, _)) = e
            .text()
            .and_then(|s| s.media_at(p))
            .map(|n| (n, None))
            .or_else(|| e.flow().and_then(|flow| flow.nearest(p)))
        else {
            return;
        };
        if let Some(s) = e.text() {
            n = s.media_at(p).unwrap_or(n);
            n = s
                .file
                .borrow()
                .display(s.mode)
                .text()
                .floor_char_boundary(n);
        }
        e.flow_mut().unwrap().move_to(n, true);
        self.drag = Some(Drag::Text(id, from, false));
    }
    pub fn end_text_drag(
        &mut self,
        id: TabId,
        from: Point<Pixels>,
        to: Point<Pixels>,
        single: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.nav.reading() != Some(id) {
            return;
        }
        if single && self.release_markdown(id, from, to, w, cx) {
            self.cancel_reading_click();
            return;
        }
        // 链接和脚注优先；只认本帧画过的矩形，不能用 nearest 把行尾空白吸到标注上。
        if single
            && !text_view::interaction::dragged(from, to)
            && let Some(s) = tab(cx, id).text()
            && s.flow.range().is_empty()
        {
            let choices = s.marks.at(from);
            if !choices.is_empty() {
                self.cancel_reading_click();
                self.open_flow_mark(id, choices, to, w, cx);
                return;
            }
        }
        if !single {
            // 松手不退出编辑。选区存在时保持原排版，真正替换后再展开新光标所在块。
            if let Some(s) = tab_mut(cx, id).text_mut() {
                let file = s.file.clone();
                s.bind_inline(&file.borrow());
                w.notify_text_selection_changed(&self.focus);
                cx.notify();
            }
            self.hook(id, asakoview_plugin::Hook::Selection, w, cx);
            return;
        }
        let Some(s) = tab_mut(cx, id).text_mut() else {
            return;
        };
        if s.mode == ViewMode::Source {
            return;
        }
        let file = s.file.clone();
        s.bind_inline(&file.borrow());
        w.notify_text_selection_changed(&self.focus);
        cx.notify();
    }
    pub fn text_key(
        &mut self,
        k: &gpui::Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(id) = self.nav.reading() else {
            return false;
        };
        let Some(flow) = tab(cx, id).flow() else {
            return false;
        };
        if tab(cx, id).text().is_some_and(TextSession::grid) {
            return self.grid_key(id, k, w, cx);
        }
        if flow.marked.is_some() && !(k.modifiers.control && k.key == "e") {
            return true;
        }
        let shift = k.modifiers.shift;
        let ctrl = k.modifiers.control;
        let key = k.key.as_str();
        if k.modifiers.alt || key == "escape" || key == "f10" || key == "f11" {
            return false;
        }
        if ctrl {
            if !shift
                && matches!(key, "b" | "i")
                && let Some(target) = text_view::formatting::Target::capture(id, cx)
            {
                use asakoview_text::format::Format;
                let op = if key == "b" {
                    Format::Bold
                } else {
                    Format::Italic
                };
                self.format_markdown(target, text_view::formatting::Choice::Apply(op), w, cx);
                return true;
            }
            let cmd = match key {
                "c" => Cmd::Copy,
                "a" => Cmd::All,
                "x" => Cmd::Cut,
                "v" => Cmd::Paste,
                "z" => Cmd::Undo(shift),
                "y" => Cmd::Undo(true),
                "home" | "end" => Cmd::Deselect,
                _ => return false,
            };
            if cmd != Cmd::Deselect {
                self.act(cmd, w, cx);
                return true;
            }
        }
        let Some(s) = tab(cx, id).text() else {
            return false;
        };
        if !s.editable() {
            let h = px(self.flow_height(id, w, cx));
            match key {
                "down" => flow.list.scroll_by(px(44.)),
                "up" => flow.list.scroll_by(px(-44.)),
                "pagedown" | "space" => flow.list.scroll_by(h * 0.85),
                "pageup" => flow.list.scroll_by(h * (-0.85)),
                "home" => flow.scroll(0),
                "end" => flow.list.scroll_to_end(),
                _ => return true,
            }
            cx.notify();
            return true;
        }
        let f = s.file.borrow();
        let b = f.display(s.mode);
        let r = flow.range();
        let head = flow.head;
        if f.kind == DocumentKind::Workbook && matches!(key, "enter" | "tab") {
            let target = text_view::office::advance(b, head, key, shift);
            drop(f);
            if let Some(r) = target {
                let s = tab_mut(cx, id).text_mut().unwrap();
                s.flow.move_to(r.end, false);
                s.flow.anchor = r.start;
                let file = s.file.clone();
                file.borrow_mut().buf.end_edit_group();
                s.bind_inline(&file.borrow());
                s.flow.reveal = true;
                w.notify_text_selection_changed(&self.focus);
                cx.notify();
            }
            return true;
        }
        let (row, col) = b.byte_to_line_col(head);
        let visual = !s.reading.show_syntax && s.markdown(&f).is_some();
        let bounds = || b.line_range(row).unwrap();
        let visible = || visual.then(|| flow.visible_row(bounds())).flatten();
        // 按用户看到的字符移动/删除：肤色修饰、组合重音、家庭表情都算一个字。
        let prev = |at: usize| {
            b.text()[..at]
                .grapheme_indices(true)
                .next_back()
                .map_or(0, |p| p.0)
        };
        let next = |at: usize| at + b.text()[at..].graphemes(true).next().map_or(0, str::len);
        let mut change = None;
        let to = match key {
            "backspace" | "delete" => {
                let r = if !r.is_empty() {
                    r
                } else if key == "delete" {
                    head..next(head)
                } else {
                    prev(head)..head
                };
                change = Some((r, String::new()));
                head
            }
            "enter" => {
                // 源码视图的 item 是物理行，不能当作 Markdown 块号。两种模式都
                // 按修订后的字节区间查询，缩进代码、嵌套围栏同样只插入换行。
                let list = !shift
                    && f.writing_markdown()
                    && f.preview.md.as_ref().is_some_and(|md| {
                        !asakoview_text::format::Active::at(md, r.start..r.start).code_block
                    });
                // 在加粗、行内码或链接尾部回车，要让收尾符留在上一行。
                let r = if r.is_empty()
                    && visible().is_some_and(|v| v.end == head)
                    && closes_inline(&b.text()[head..bounds().end])
                {
                    bounds().end..bounds().end
                } else {
                    r
                };
                change = Some(line_break(b, r, list));
                head
            }
            "tab" if !r.is_empty() || shift => {
                let first = b.line_of(r.start);
                let last = b.line_of(r.end.saturating_sub(usize::from(!r.is_empty())));
                let r = b.line_start(first).unwrap()..b.line_range(last).unwrap().end;
                let value = b.text()[r.clone()]
                    .split('\n')
                    .map(|l| {
                        if shift {
                            l.strip_prefix('\t')
                                .or_else(|| l.strip_prefix("    "))
                                .unwrap_or(l)
                                .to_owned()
                        } else {
                            format!("\t{l}")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                change = Some((r, value));
                head
            }
            "tab" => {
                change = Some((r, "\t".into()));
                head
            }
            "left" if !shift && !r.is_empty() => r.start,
            "right" if !shift && !r.is_empty() => r.end,
            "left" | "right" => {
                let dest = if key == "left" {
                    prev(head)
                } else {
                    next(head)
                };
                if visual {
                    flow.across_markup(dest, bounds())
                } else {
                    dest
                }
            }
            "home" => {
                if ctrl {
                    0
                } else {
                    visible().unwrap_or_else(bounds).start
                }
            }
            "end" => {
                if ctrl {
                    b.text().len()
                } else {
                    visible().unwrap_or_else(bounds).end
                }
            }
            "up" | "down" | "pageup" | "pagedown" => {
                let up = matches!(key, "up" | "pageup");
                let step = if key.starts_with("page") {
                    let em = prefs(cx).content_font_size * flow.zoom as f32;
                    let line = if f.writing_markdown() && s.mode == ViewMode::Source {
                        (em * text_view::MD_LEADING).ceil()
                    } else {
                        em * 1.7
                    };
                    (self.flow_height(id, w, cx) / line).max(1.) as usize
                } else {
                    1
                };
                let fallback = b.line_col_to_byte(
                    if up {
                        row.saturating_sub(step)
                    } else {
                        row + step
                    },
                    col,
                );
                if step == 1 {
                    flow.adjacent(up)
                        .unwrap_or_else(|| s.adjacent_block(&f, up, col).unwrap_or(fallback))
                } else {
                    flow.caret(head)
                        .and_then(|c| {
                            let p = c.origin
                                + point(
                                    px(0.),
                                    c.size.height
                                        * (if up {
                                            0.5 - step as f32
                                        } else {
                                            0.5 + step as f32
                                        }),
                                );
                            let bounds = flow.list.viewport_bounds();
                            if p.y < bounds.top() || p.y > bounds.bottom() {
                                return None;
                            }
                            flow.nearest(p).map(|p| p.0)
                        })
                        .unwrap_or(fallback)
                }
            }
            _ => return false,
        };
        let to = b.text().floor_char_boundary(to);
        drop(f);
        if let Some((range, value)) = change {
            if !replace(id, range, &value, false, cx) {
                self.notify(tr("请在同一张未保护的工作表内编辑"), cx);
            }
            w.notify_text_input_changed(&self.focus);
        } else {
            let s = tab_mut(cx, id).text_mut().unwrap();
            s.file.borrow_mut().buf.end_edit_group();
            s.flow.move_to(to, shift);
            let file = s.file.clone();
            s.bind_inline(&file.borrow());
            s.flow.reveal = s.editable();
            w.notify_text_selection_changed(&self.focus);
        }
        cx.notify();
        true
    }
}
