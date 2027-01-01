//! 物理页与流式内容坐标共用读数和编辑器，但不共用文档能力或跳转命令。
use super::*;
use asakoview_text::markdown::{Block, BlockKind, Inline, MarkdownDoc};
const PAGE: usize = 600;
const STEP: usize = 192;

// 每段只存前缀和源字节范围，长段每 192 字加一个点。图片是不可再分的 600 字单元。
struct Sample {
    start: usize,
    end: usize,
    prefix: usize,
    image: bool,
}
#[derive(Default)]
pub(crate) struct BookIndex {
    samples: Vec<Sample>,
    total: usize,
}
impl BookIndex {
    pub fn build(src: &str, md: &MarkdownDoc, pages: &HashSet<usize>, body_start: usize) -> Self {
        let mut index = Self::default();
        let mut images = vec![];
        // 标题页与自动生成的章节名不能给纯扫描本凭空增加一页。
        let mut image_only = true;
        for b in &md.blocks {
            if b.source_range.start < body_start {
                if matches!(b.kind, BlockKind::Image { .. }) {
                    images.push(b.source_range.start);
                }
                continue;
            }
            let before = index.total;
            index.blocks(src, std::slice::from_ref(b), pages, &mut images);
            if index.total > before
                && !matches!(b.kind, BlockKind::Heading { .. } | BlockKind::Image { .. })
            {
                image_only = false;
            }
        }
        if image_only && !images.is_empty() {
            index = Self::default();
            for at in images {
                index.image(at);
            }
        }
        index
    }
    fn image(&mut self, at: usize) {
        self.samples.push(Sample {
            start: at,
            end: at,
            prefix: self.total,
            image: true,
        });
        self.total += PAGE;
    }
    fn blocks(
        &mut self,
        src: &str,
        blocks: &[Block],
        pages: &HashSet<usize>,
        images: &mut Vec<usize>,
    ) {
        use BlockKind::*;
        for b in blocks {
            match &b.kind {
                Heading { content, .. } | Paragraph(content) => self.spans(src, content, images),
                Details {
                    summary, blocks, ..
                } => {
                    self.spans(src, summary, images);
                    self.blocks(src, blocks, pages, images);
                }
                HtmlGroup { blocks } | BlockQuote { blocks, .. } | Footnote { blocks, .. } => {
                    self.blocks(src, blocks, pages, images)
                }
                List { items, .. } => {
                    for item in items {
                        self.blocks(src, &item.blocks, pages, images)
                    }
                }
                Table { rows, .. } => {
                    for cell in rows.iter().flatten() {
                        self.spans(src, &cell.content, images)
                    }
                }
                CodeBlock { code, .. } => {
                    if let Some(i) = src[b.source_range.clone()].find(code) {
                        self.run(code, b.source_range.start + i, b.source_range.end);
                    }
                }
                Image { .. } => {
                    let at = b.source_range.start;
                    images.push(at);
                    if pages.contains(&at) {
                        self.image(at);
                    }
                }
                _ => {}
            }
        }
    }
    fn spans(&mut self, src: &str, spans: &[Inline], images: &mut Vec<usize>) {
        for span in spans {
            let r = span.source_range.clone();
            if span.style.image.is_some() {
                images.push(r.start);
                continue;
            }
            if span.style.marker || span.style.hidden {
                continue;
            }
            let offset = src
                .get(r.clone())
                .and_then(|s| s.find(&span.text))
                .unwrap_or(0);
            self.run(&span.text, r.start + offset, r.end);
        }
    }
    fn run(&mut self, text: &str, start: usize, end: usize) {
        let base = self.total;
        let mut last = 0;
        for (i, c) in text.char_indices().filter(|(_, c)| !c.is_whitespace()) {
            let at = (start + i).min(end);
            if (self.total - base) % STEP == 0 || at > last + 1024 {
                self.samples.push(Sample {
                    start: at,
                    end: at,
                    prefix: self.total,
                    image: false,
                });
            }
            last = at;
            self.samples.last_mut().unwrap().end = (at + c.len_utf8()).min(end);
            self.total += 1;
        }
    }
    pub fn pages(&self) -> usize {
        self.total.div_ceil(PAGE).max(1)
    }
    fn byte(&self, src: &str, n: usize) -> usize {
        let i = self.samples.partition_point(|s| s.prefix <= n);
        let Some(s) = i.checked_sub(1).map(|i| &self.samples[i]) else {
            return 0;
        };
        if s.image {
            return s.start;
        }
        let a = src.floor_char_boundary(s.start);
        src[a..src.floor_char_boundary(s.end)]
            .char_indices()
            .filter(|(_, c)| !c.is_whitespace())
            .nth(n - s.prefix)
            .map_or(a, |(i, _)| a + i)
    }
    fn count(&self, src: &str, byte: usize) -> usize {
        let i = self.samples.partition_point(|s| s.start <= byte);
        let Some(s) = i.checked_sub(1).map(|i| &self.samples[i]) else {
            return 0;
        };
        if s.image {
            return s.prefix;
        }
        s.prefix
            + src[src.floor_char_boundary(s.start)..src.floor_char_boundary(byte.min(s.end))]
                .chars()
                .filter(|c| !c.is_whitespace())
                .count()
    }
}

impl TextSession {
    pub(crate) fn book_byte(&self, f: &TextFile) -> usize {
        if f.native_ebook() {
            if let Some((byte, _)) = self.flow.book_seek {
                return byte.min(f.buf.text().len());
            }
            if let Some((anchor, byte)) = self.flow.book_line
                && anchor.item_ix == self.flow.list.logical_scroll_top().item_ix
            {
                return byte;
            }
        }
        self.top(f)
    }
    fn book_end(&self) -> bool {
        let list = &self.flow.list;
        let top = list.logical_scroll_top();
        (top.item_ix > 0 || top.offset_in_item > px(0.))
            && list
                .bounds_for_item(list.item_count().saturating_sub(1))
                .is_some_and(|b| b.bottom() <= list.viewport_bounds().bottom() + px(1.))
    }
    pub(crate) fn book_ratio(&self, f: &TextFile, index: &BookIndex, byte: usize) -> f64 {
        if self.book_end() && self.flow.book_seek.is_none() {
            1.
        } else {
            index.count(f.buf.text(), byte) as f64 / index.total.max(1) as f64
        }
    }
    fn seek_book(&mut self, target: Destination) {
        self.remember_jump();
        let f = self.file.borrow();
        let Some(index) = f.book_index.as_ref() else {
            return;
        };
        let n = match target {
            Destination::Page(p) => (p - 1) * PAGE,
            Destination::Percent(p) => (p / 100. * index.total as f64).floor() as usize,
        };
        let end = target == Destination::Percent(100.);
        let byte = if end {
            f.buf.text().len()
        } else if n == 0 {
            0
        } else {
            index.byte(f.buf.text(), n)
        };
        self.flow.move_to(byte, false);
        self.flow.reveal = false;
        self.flow.book_line = None;
        if end {
            self.flow.list.scroll_to_end();
        } else {
            self.flow.scroll(self.item(&f, byte));
            if byte > 0 {
                self.flow.book_seek = Some((byte, 0));
            }
        }
    }
    /// 虚拟列表先按块定位，等本帧字形可用后再把目标视觉行贴到视口上沿。
    /// 不依赖段落高度比例；滚轮、拖轨和其它导航统一撤销 book_seek。
    pub fn measure_book(&mut self, b: Bounds<Pixels>, w: &mut Window) {
        let f = self.file.borrow();
        let top = self.flow.list.logical_scroll_top();
        // 连续滚动同一长段时，绘制前沿用上一帧行号，不让页码在每个包到达时闪回段首。
        let old = self.book_byte(&f);
        let (line, _) = self.visible_source_byte(&f);
        let mut byte = line;
        if let Some((target, retries)) = self.flow.book_seek.take() {
            if let Some(rect) = self.flow.caret(target) {
                let dy = rect.top() - b.top();
                if dy.abs() > px(0.5) && retries < 3 {
                    self.flow.list.scroll_by(dy);
                    self.flow.book_seek = Some((target, retries + 1));
                    w.refresh();
                }
                byte = target;
            } else if retries < 2 && self.item(&f, target) == top.item_ix {
                self.flow.book_seek = Some((target, retries + 1));
                w.refresh();
            }
        } else if let Some((offset, anchor)) = self.flow.book_line
            && offset == top
            && anchor >= line
            && self.flow.head == anchor
        {
            byte = anchor;
        }
        self.flow.book_line = Some((top, byte));
        if old != byte {
            w.refresh();
        }
    }
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum Destination {
    Page(usize),
    Percent(f64),
}
fn parse(value: &str, total: usize, native: bool) -> Option<Destination> {
    let normalized: String = value
        .trim()
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from(b'0' + (c as u32 - '０' as u32) as u8),
            '％' => '%',
            '．' => '.',
            _ => c,
        })
        .collect();
    if let Some(s) = normalized.strip_suffix('%') {
        let s = s.trim_end();
        if !native || !s.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            return None;
        }
        let p = s.parse::<f64>().ok()?;
        return (p.is_finite() && (0.0..=100.).contains(&p)).then_some(Destination::Percent(p));
    }
    if !normalized.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = normalized.parse::<usize>().ok()?;
    (1..=total).contains(&n).then_some(Destination::Page(n))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Host {
    Bar,
    Toolbar,
    Float,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Book,
    Paper,
    Extract,
    Pictures,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Editor {
    id: TabId,
    route: Route,
    host: Host,
}

#[derive(Clone, Copy)]
pub(crate) struct Position {
    pub current: usize,
    pub total: usize,
    pub percent: usize,
}
impl TabEntry {
    pub(crate) fn book_position(&self) -> Option<Position> {
        let s = self.text()?;
        let f = s.file.borrow();
        let index = f.book_index.as_ref()?;
        let byte = s.book_byte(&f);
        let ratio = s.book_ratio(&f, index, byte);
        let total = index.pages();
        let current = if ratio >= 1. {
            total
        } else {
            (index.count(f.buf.text(), byte) / PAGE + 1).min(total)
        };
        Some(Position {
            current,
            total,
            percent: (ratio * 100.).round() as usize,
        })
    }
    fn jump_position(&self) -> Option<(Route, usize, usize)> {
        if let Some(pos) = self.book_position() {
            return Some((Route::Book, pos.current, pos.total));
        }
        let total = self.page_count();
        if total == 0 {
            return None;
        }
        if let Some(s) = self.pdf() {
            return Some(if s.source.active {
                (Route::Extract, s.source.current() + 1, total)
            } else {
                (Route::Paper, s.current_at(&s.displayed()) + 1, total)
            });
        }
        Some((Route::Pictures, self.picture()?.index + 1, total))
    }
}

/// 可点击性取决于下一次命令的目标，而不是动画中途的可见页。
/// 数组按逻辑顺序存储（上一组、下一组），仅在绘制左右按钮时映射 RTL。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Turns {
    pub rtl: bool,
    pub enabled: [bool; 2],
}
impl Turns {
    fn single(current: usize, total: usize) -> Self {
        Self {
            rtl: false,
            enabled: [current > 1, current < total],
        }
    }
}
impl DocumentSession {
    /// 纸面和画布边缘共用跨页判界；提取文字无论背后如何排版都只走一个源页。
    pub(crate) fn page_turns(&self) -> Turns {
        if self.source.active {
            return Turns::single(self.source.current() + 1, self.meta.pages.len());
        }
        Turns {
            rtl: self.spread.mode == PageLayoutMode::Double
                && self.spread.order == SpreadOrder::RightToLeft,
            enabled: [-1, 1].map(|step| self.layout.offset_spread(self.current(), step).is_some()),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ToolbarPage {
    pub id: TabId,
    pub first: usize,
    last: usize,
    total: usize,
    route: Route,
    turns: Turns,
    pub width: f32,
    pub compact: bool,
    pub arrows: bool,
    inline: bool,
}
impl ToolbarPage {
    fn layout(
        id: TabId,
        pages: (usize, usize),
        total: usize,
        route: Route,
        turns: Turns,
        available: f32,
        scale: f32,
    ) -> Self {
        let (first, last) = pages;
        let digits = total.max(1).ilog10() as f32 + 1.;
        // 按总数位数而非当前读数装箱。可能双页的文档始终留出最宽跨页，
        // 封面、末页和 9→10 的变化不应把后面的命令挤进或挤出「更多」。
        let extra = match route {
            Route::Paper | Route::Pictures if total > 1 => digits + 1.,
            Route::Book => 3.,
            _ => 0.,
        };
        let full = (16. + 8.5 * (3. + 2. * digits + extra)).max(76.);
        let small = (16. + 8.5 * digits).max(44.);
        // 16 为工具栏内边距，6 为左组与读数间距。先缩为起页，最后才撤掉两侧箭头。
        let room = (available - 16. - 6.) / scale;
        let compact = room < full + 52. + 192.;
        let arrows = room >= small + 52. + 148.;
        let slot = if compact { small } else { full } + if arrows { 52. } else { 0. };
        let slot = slot.min((room - 40.).max(30.));
        Self {
            id,
            first,
            last,
            total,
            route,
            turns,
            width: (slot * scale).ceil(),
            compact,
            arrows,
            inline: slot >= 60. && arrows,
        }
    }
    pub fn pictures(self) -> bool {
        self.route == Route::Pictures
    }
    pub fn step(self, left: bool) -> (Cmd, &'static str, bool) {
        let forward = left == self.turns.rtl;
        let cmd = if self.route == Route::Book {
            Cmd::BookStep(if forward { 1 } else { -1 })
        } else if forward {
            Cmd::Next
        } else {
            Cmd::Prev
        };
        let hint = match (self.pictures(), forward) {
            (true, true) => tr("下一张"),
            (true, false) => tr("上一张"),
            (false, true) => tr("下一页"),
            (false, false) => tr("上一页"),
        };
        (cmd, hint, self.turns.enabled[usize::from(forward)])
    }
    pub fn current(self) -> String {
        if self.last > self.first {
            format!("{}–{}", self.first, self.last)
        } else {
            self.first.to_string()
        }
    }
    pub fn total(self) -> String {
        if self.route == Route::Book {
            trf!("约 {}", self.total)
        } else {
            self.total.to_string()
        }
    }
    pub fn label(self) -> String {
        format!("{} / {}", self.current(), self.total())
    }
}
impl WorkspaceWindow {
    /// 装箱和跳页宿主校验必须扣掉同一个尾键预算。全屏退出和格式恢复不是收起键。
    pub(crate) fn toolbar_tail_width(&self, cx: &App) -> f32 {
        let c = self.preferences(cx);
        let end = if self.app_fullscreen() || c.show_toolbar_collapse_button {
            30. + 6.
        } else {
            0.
        };
        let format = self
            .nav
            .reading()
            .is_some_and(|id| self.format_reopen(id, cx));
        end + if format {
            84. * c.ui_font_scale + 6.
        } else {
            0.
        }
    }
    /// 只给真实的页序提供跳转。PPT 和图片能翻页，但没有 PDF 的底栏锁。
    pub(crate) fn toolbar_page(&self, width: f32, cx: &App) -> Option<ToolbarPage> {
        let c = self.preferences(cx);
        let id = self.nav.reading()?;
        let e = app(cx).sessions.get(&id)?;
        if !c.show_toolbar_page_counter
            || self.opening.visible()
            || self.editing_pdf(cx).is_some()
            || e.text().is_some_and(|s| s.reading.viewing())
        {
            return None;
        }
        let sampled = self.sampled_page(id);
        let (pages, total, route, turns) = if let Some(s) = e.pdf() {
            let total = s.meta.pages.len();
            if total == 0
                || !matches!(
                    s.meta.kind,
                    DocumentKind::Pdf | DocumentKind::Epub | DocumentKind::Presentation
                )
            {
                return None;
            }
            if s.source.active {
                let n = s.source.current() + 1;
                ((n, n), total, Route::Extract, s.page_turns())
            } else {
                let p = sampled
                    .unwrap_or_else(|| s.current_at(&s.displayed()))
                    .min(total - 1);
                let pages = s.layout.spread_range(p);
                (
                    (pages.start + 1, pages.end),
                    total,
                    Route::Paper,
                    s.page_turns(),
                )
            }
        } else if let Some(pic) = e.picture() {
            let (pages, total, turns) = pic.toolbar_pages()?;
            (pages, total, Route::Pictures, turns)
        } else {
            let pos = e.book_position()?;
            let n = sampled.map_or(pos.current, |p| (p + 1).min(pos.total));
            (
                (n, n),
                pos.total,
                Route::Book,
                Turns::single(pos.current, pos.total),
            )
        };
        Some(ToolbarPage::layout(
            id,
            pages,
            total,
            route,
            turns,
            width - self.toolbar_tail_width(cx),
            c.ui_font_scale.max(1.),
        ))
    }
    pub(crate) fn toolbar_page_live(&self, cx: &App) -> bool {
        if self.app_fullscreen() {
            self.tools_visible() && self.active_tools(cx)
        } else {
            self.bars_live(cx)
                && self.toolbar_allowed(cx)
                && !self.document_toolbar_folded(cx)
                && self.chrome.toolbar.is_some()
                && !self.frame.tiny
        }
    }
    pub(crate) fn start_page(&mut self, toolbar: bool, w: &Window, cx: &App) {
        let Some(id) = self.nav.reading() else { return };
        let Some((route, page, _)) = tab(cx, id).jump_position() else {
            return;
        };
        // 宿主只在这里决定。底栏不可用或手动折叠时由浮框接管，不能再渲染一个活的底栏输入框。
        let (host, page) = if toolbar {
            // 宽度和起填页共用一次快照，包括 PPT 的插值帧与图集拖动预览。
            let Some(slot) = self.toolbar_page(w.viewport_size().width.into(), cx) else {
                return;
            };
            let host = if slot.inline && self.toolbar_page_live(cx) {
                Host::Toolbar
            } else {
                Host::Float
            };
            (host, slot.first)
        } else {
            let host = if matches!(route, Route::Paper | Route::Book) && self.can_host_page(id, cx)
            {
                Host::Bar
            } else {
                Host::Float
            };
            let page = if route == Route::Paper {
                self.sampled_page(id).map_or(page, |p| p + 1)
            } else {
                page
            };
            (host, page)
        };
        self.page_editor = Some(Editor { id, route, host });
        self.modal = Modal::Page;
        self.field = Default::default();
        self.field.set(&page.to_string());
    }
    pub(crate) fn editing_page(&self, id: TabId, host: Host) -> bool {
        self.modal == Modal::Page
            && self.nav.reading() == Some(id)
            && self
                .page_editor
                .is_some_and(|e| e.id == id && e.host == host)
    }
    pub(crate) fn validate_page(&mut self, w: &Window, cx: &App) {
        if self.modal != Modal::Page {
            self.page_editor = None;
            return;
        }
        let valid = self.page_editor.is_some_and(|e| {
            self.nav.reading() == Some(e.id)
                && !self.opening.visible()
                && (e.host != Host::Bar || self.can_host_page(e.id, cx))
                && app(cx)
                    .sessions
                    .get(&e.id)
                    .and_then(TabEntry::jump_position)
                    .is_some_and(|p| p.0 == e.route)
        });
        if valid
            && self.page_editor.is_some_and(|e| e.host == Host::Toolbar)
            && (!self.toolbar_page_live(cx)
                || !self
                    .toolbar_page(w.viewport_size().width.into(), cx)
                    .is_some_and(|p| p.inline))
        {
            // 改设置、收起或缩窗都可能移除槽位。只迁移宿主，保留光标、组词和校验消息。
            self.page_editor.as_mut().unwrap().host = Host::Float;
        }
        if !valid {
            self.modal = Modal::None;
            self.page_editor = None;
            self.message = None;
        }
    }
    pub(crate) fn page_total(&self, cx: &App) -> String {
        let Some(id) = self.nav.reading() else {
            return String::new();
        };
        let e = tab(cx, id);
        if let Some(pos) = e.book_position() {
            trf!("约 {}", pos.total)
        } else {
            e.page_count().to_string()
        }
    }
    pub(crate) fn submit_page(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.validate_page(w, cx);
        let Some(e) = self.page_editor else { return };
        let (_, _, total) = tab(cx, e.id).jump_position().unwrap();
        let native = e.route == Route::Book;
        let Some(target) = parse(&self.field.value, total, native) else {
            self.message = Some(if native {
                trf!("请输入 1–{} 的页码或 0%–100% 的进度", total)
            } else {
                trf!("请输入 1–{} 的页码", total)
            });
            cx.notify();
            return;
        };
        if native {
            self.modal = Modal::None;
            self.page_editor = None;
            self.message = None;
            tab_mut(cx, e.id).text_mut().unwrap().seek_book(target);
            state(cx).remember(e.id);
            w.focus(&self.focus, cx);
            cx.notify();
        } else if let Destination::Page(page) = target {
            self.act(Cmd::Jump(page - 1), w, cx);
        }
    }
    pub(crate) fn step_book(&self, id: TabId, steps: isize, cx: &mut Context<Self>) {
        if let Some(pos) = tab(cx, id).book_position() {
            let page = pos.current.saturating_add_signed(steps).clamp(1, pos.total);
            if page != pos.current {
                tab_mut(cx, id)
                    .text_mut()
                    .unwrap()
                    .seek_book(Destination::Page(page));
                state(cx).remember(id);
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sparse_unicode_book_coordinates() {
        let src = format!(
            "# 标 题\n\n[正文](https://example.org/long-url) **甲乙**\n\n{}",
            "中 🐳é　".repeat(20000)
        );
        let md = MarkdownDoc::parse(&src);
        let index = BookIndex::build(&src, &md, &HashSet::new(), 0);
        assert_eq!(index.total, 60006);
        assert_eq!(index.pages(), 101);
        assert!(index.samples.len() < 330);
        for n in [0, 1, 2, 4, 6, 191, 192, 600, 1200, 29400, 60005] {
            let byte = index.byte(&src, n);
            assert_eq!(index.count(&src, byte), n);
            assert!(src.is_char_boundary(byte));
        }
    }
    #[test]
    fn pure_images_and_scans() {
        let src = "![封面](a.png)\n\n![](b.png)\n\n![](c.png)";
        let md = MarkdownDoc::parse(src);
        let index = BookIndex::build(src, &md, &HashSet::new(), 0);
        assert_eq!(index.pages(), 3);
        assert_eq!(index.byte(src, PAGE), src.find("![](b").unwrap());
        let src = format!("{src}\n\n一段文字");
        let md = MarkdownDoc::parse(&src);
        let index = BookIndex::build(&src, &md, &HashSet::from([0]), 0);
        assert_eq!(index.total, 604);
        assert_eq!(index.pages(), 2);
    }
    #[test]
    fn counter_budget_does_not_depend_on_current_digits() {
        let page = |first, last, width, scale| {
            ToolbarPage::layout(
                5,
                (first, last),
                178,
                Route::Paper,
                Turns::single(first, 178),
                width,
                scale,
            )
        };
        let cover = page(1, 1, 1000., 1.);
        let spread = page(12, 13, 1000., 1.);
        assert_eq!(spread.label(), "12–13 / 178");
        assert_eq!(cover.label(), "1 / 178");
        assert_eq!(cover.width, spread.width);
        assert!(spread.inline && !spread.compact);
        let tiny = page(99, 100, 300., 1.5);
        assert!(tiny.compact && !tiny.arrows && !tiny.inline && tiny.width >= 44.);
        let middle = page(9, 10, 340., 1.);
        assert!(middle.compact && middle.arrows && middle.inline);
        assert_eq!(middle.width, page(10, 10, 340., 1.).width);
        assert_eq!(cover.step(true), (Cmd::Prev, tr("上一页"), false));
        assert_eq!(cover.step(false), (Cmd::Next, tr("下一页"), true));
        assert!(page(1, 1, 1000., 1.5).width > cover.width);
    }

    #[test]
    fn jump_input_is_strict() {
        use Destination::*;
        for (s, d) in [
            ("１２ ", Page(12)),
            (" ０％ ", Percent(0.)),
            ("35.25%", Percent(35.25)),
            ("１００．０％", Percent(100.)),
        ] {
            assert_eq!(parse(s, 12, true), Some(d));
        }
        for s in [
            "",
            "-1",
            "-0%",
            "NaN%",
            "inf%",
            "1e1%",
            "+5",
            "13",
            "0",
            "100.1%",
            "3.5",
            "1%%",
            "18446744073709551617",
        ] {
            assert_eq!(parse(s, 12, true), None, "{s}");
        }
        assert_eq!(parse("35%", 100, false), None);
    }
}

// 记录真实 paint 矩形而非固定像素偏移。清空后重绘还能断言被隐藏的按钮确实没有占位。
#[cfg(all(test, windows))]
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Probe {
    Counter,
    Zoom,
    ZoomChoice,
    Jump,
    Lock,
    Left,
    Right,
    Fold,
    FormatFold,
    FormatOpen,
    Rail,
    More,
    Search,
    Side,
    PictureFold,
    ReaderFold,
    LayersClose,
    Speaker,
}
#[cfg(all(test, windows))]
thread_local! {
    static PROBES:std::cell::RefCell<HashMap<Probe, gpui::Bounds<Pixels>>> = Default::default();
}
#[cfg(all(test, windows))]
pub(crate) fn clear_probes() {
    PROBES.with_borrow_mut(HashMap::clear);
}
#[cfg(all(test, windows))]
pub(crate) fn test_bounds(key: Probe) -> anyhow::Result<gpui::Bounds<Pixels>> {
    PROBES
        .with_borrow(|b| b.get(&key).copied())
        .ok_or_else(|| anyhow::anyhow!("未绘制按钮 {key:?}"))
}
#[cfg(all(test, windows))]
pub(crate) fn test_button(key: Probe) -> anyhow::Result<Point<Pixels>> {
    Ok(test_bounds(key)?.center())
}
#[cfg(all(test, windows))]
pub(crate) fn probe(button: gpui::Stateful<Div>, key: Probe) -> gpui::Stateful<Div> {
    button.relative().child(
        gpui::canvas(
            |_, _, _| (),
            move |b, _, _, _| {
                PROBES.with_borrow_mut(|buttons| buttons.insert(key, b));
            },
        )
        .absolute()
        .inset_0(),
    )
}

#[cfg(windows)]
#[test]
#[ignore = "独立 Windows 真窗：无目录长段落、跳页宿主、历史与缩放记忆"]
fn book_jump_and_zoom_roundtrip() -> anyhow::Result<()> {
    use crate::test_input::{click, draw, hover, shortcut};
    use anyhow::{Context as _, ensure};
    use gpui::{PlatformInput, ScrollDelta, ScrollEvent};
    use std::{cell::RefCell, rc::Rc};
    crate::window::native_tests::run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("无目录长篇.fb2");
        std::fs::write(
            &path,
            format!(
                "<FictionBook><body><section><p>{}</p></section></body></FictionBook>",
                "秋天的风吹过长满青草的山岗。".repeat(3200)
            ),
        )?;
        let file = Rc::new(RefCell::new(TextFile::book(path.clone(), tmp.path())?));
        ensure!(file.borrow().preview.outline.is_empty());
        let (id, handle, hwnd) = reader.update(cx, |v, w, cx| {
            w.resize(size(px(1000.), px(720.)));
            v.side = false;
            v.add_text(file.clone(), true, false, None, w, cx);
            (
                v.nav.reading().unwrap(),
                w.window_handle(),
                frame::hwnd(w).unwrap(),
            )
        })?;
        tray::present(hwnd, true);
        let key = |cx: &mut gpui::AsyncApp, k: Option<&'static str>| {
            handle.update(cx, |_, w, cx| {
                if let Some(k) = k {
                    shortcut(w, cx, k);
                }
                for _ in 0..4 {
                    draw(w, cx);
                }
            })
        };
        let tap = |cx: &mut gpui::AsyncApp, i: Probe| -> anyhow::Result<()> {
            let p = test_button(i)?;
            handle.update(cx, |_, w, cx| {
                click(w, cx, p);
                draw(w, cx);
                draw(w, cx);
            })?;
            Ok(())
        };
        key(cx, None)?;
        let total = cx.update(|cx| tab(cx, id).book_position().unwrap().total);
        ensure!(total > 50);
        ensure!(
            reader.update(cx, |v, _, cx| v.commands(cx).iter().any(|a| a.0 == Cmd::Go))?,
            "命令面板缺少跳页"
        );
        // 左边界禁用不冒泡，中间区域独占跳页。右键必须按原生书估算页前进。
        for (arrow, expected) in [(Probe::Left, 1), (Probe::Right, 2), (Probe::Left, 1)] {
            tap(cx, arrow)?;
            ensure!(
                reader.update(cx, |v, _, cx| v.modal == Modal::None
                    && tab(cx, id).book_position().unwrap().current == expected)?,
                "原生书箭头 {arrow:?}"
            );
        }
        // 真实命中顶栏，默认翻页不唤醒底栏，打开偏好后下一次翻页才短显。
        for (show, target) in [(false, 2), (true, 3)] {
            let position = test_button(Probe::Jump)?;
            handle.update(cx, |_, w, cx| {
                state(cx).config.show_hud_on_page_change = show;
                hover(w, cx, position);
                w.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position,
                        delta: ScrollDelta::Pixels(point(px(0.), px(-96.))),
                        ..Default::default()
                    }),
                    cx,
                );
            })?;
            key(cx, None)?;
            ensure!(
                reader.update(cx, |v, w, cx| v
                    .toolbar_page(w.viewport_size().width.into(), cx)
                    .unwrap()
                    .first
                    == target
                    && v.hud_interactive(id, cx) == show)?,
                "原生书滚轮目标 {target}，翻页短显 {show}"
            );
        }
        reader.update(cx, |v, _, cx| {
            state(cx).config.show_hud_on_page_change = false;
            v.zoom_feedback(id, cx);
        })?;
        let move_to = |cx: &mut gpui::AsyncApp, edge: bool| {
            handle.update(cx, |_, w, cx| {
                let y = if edge {
                    w.viewport_size().height - px(2.)
                } else {
                    px(300.)
                };
                hover(w, cx, point(px(500.), y));
                draw(w, cx);
            })
        };
        move_to(cx, true)?;
        move_to(cx, false)?;
        // 测试窗关闭了动效，退出热区的第一帧就应清掉整栏短显，不能连带撤销倍率徽章。
        ensure!(
            reader.update(cx, |v, _, _| v.hud_for(id).opacity() == 0.
                && v.hud_for(id).zooming(id))?,
            "离区未立即隐藏或误清倍率计时"
        );
        // 离区仍可编辑；Esc 关闭时按当前指针重判，不等下一个 MouseMove。
        for (button, modal) in [(Probe::Counter, Modal::Page), (Probe::Zoom, Modal::Presets)] {
            move_to(cx, true)?;
            tap(cx, button)?;
            move_to(cx, false)?;
            ensure!(
                reader.update(cx, |v, _, cx| v.modal == modal && v.hud_interactive(id, cx))?,
                "{modal:?} 打开时底栏提前消失"
            );
            key(cx, Some("escape"))?;
            ensure!(
                reader.update(cx, |v, _, _| v.modal == Modal::None
                    && v.hud_for(id).opacity() == 0.)?,
                "{modal:?} 结束后底栏仍然保活"
            );
        }
        // 在顶栏输入百分比不会同时激活底栏，锁定后再操作底栏。
        tap(cx, Probe::Jump)?;
        ensure!(
            reader.update(cx, |v, _, _| v.editing_page(id, Host::Toolbar)
                && v.chrome.reader.bottom == 0.
                && v.hud_for(id).opacity() == 0.)?
        );
        reader.update(cx, |v, _, _| v.field.set("０％"))?;
        key(cx, Some("enter"))?;
        move_to(cx, true)?;
        tap(cx, Probe::Lock)?;
        ensure!(reader.update(cx, |v, _, cx| v.modal == Modal::None
            && v.preferences(cx).ebook_hud_pinned
            && !v.preferences(cx).pdf_hud_pinned
            && v.chrome.reader.bottom == 0.)?);
        tap(cx, Probe::Counter)?;
        reader.update(cx, |v, _, _| -> anyhow::Result<()> {
            ensure!(
                v.editing_page(id, Host::Bar)
                    && !v.editing_page(id, Host::Float)
                    && v.field.selected == (0..1),
                "点击底栏后 {:?} {:?} {:?} {:?}",
                v.modal,
                v.page_editor,
                v.field.value,
                v.field.selected
            );
            Ok(())
        })??;
        let submit = |cx: &mut gpui::AsyncApp, value: &str| -> anyhow::Result<()> {
            reader.update(cx, |v, _, _| v.field.set(value))?;
            key(cx, Some("enter"))?;
            Ok(())
        };
        submit(cx, "-1")?;
        ensure!(reader.update(cx, |v, _, _| v.modal == Modal::Page
            && v.message.is_some()
            && v.field.value == "-1")?);
        let mut last = px(0.);
        for (i, num) in [(2, "２"), (3, "3"), (50, "50")] {
            if i != 2 {
                key(cx, Some("ctrl-g"))?;
            }
            submit(cx, num)?;
            last = reader.update(cx, |v, _, cx| -> anyhow::Result<_> {
                let e = tab(cx, id);
                let s = e.text().unwrap();
                let top = s.flow.list.logical_scroll_top();
                let line = s
                    .flow
                    .caret(s.flow.head)
                    .context("跳转目标没有落到真实视觉行")?;
                let y = line.top() - s.flow.list.viewport_bounds().top();
                let page = e.book_position().unwrap().current;
                ensure!(
                    v.modal == Modal::None
                        && page == i
                        && top.offset_in_item > last
                        && y.abs() < px(1.),
                    "第 {i} 页实际 {page}，偏移 {top:?}，目标距顶 {y:?}，上一落点 {last:?}"
                );
                Ok(top.offset_in_item)
            })??;
        }
        for (k, p) in [("alt-left", 3), ("alt-right", 50)] {
            key(cx, Some(k))?;
            ensure!(
                cx.update(|cx| tab(cx, id).book_position().unwrap().current == p),
                "跳转历史 {k}"
            );
        }
        for (val, p) in [("０％", 0), ("100%", 100), ("３５％", 35)] {
            key(cx, Some("ctrl-g"))?;
            submit(cx, val)?;
            let pos = cx.update(|cx| tab(cx, id).book_position().unwrap());
            ensure!(pos.percent == p, "输入 {val}，实测 {}%", pos.percent);
        }
        let before = cx.update(|cx| tab(cx, id).book_position().unwrap().current);
        handle.update(cx, |_, w, cx| {
            w.dispatch_event(
                gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                    position: test_button(Probe::Counter).unwrap(),
                    delta: gpui::ScrollDelta::Lines(point(
                        0.,
                        -1. / motion::notches(1., false) as f32,
                    )),
                    ..Default::default()
                }),
                cx,
            );
        })?;
        key(cx, None)?;
        ensure!(
            cx.update(|cx| tab(cx, id).book_position().unwrap().current == before + 1),
            "底栏滚轮"
        );
        tap(cx, Probe::Zoom)?;
        ensure!(reader.update(cx, |v, _, _| v.modal == Modal::Presets)?);
        tap(cx, Probe::ZoomChoice)?;
        ensure!(cx.update(|cx| tab(cx, id).zoom_factor() == 1.25
            && tab(cx, id).book_position().unwrap().total == total));
        let key_path = file_key(&path);
        ensure!(cx.update(|cx| {
            app(cx)
                .config
                .file_zoom(&key_path, config::ZoomSlot::Reading)
                == Some(1.25)
        }));
        let mark = reader.update(cx, |v, w, cx| {
            state(cx).remember(id);
            let mark = tab(cx, id).text().unwrap().book_byte(&file.borrow());
            v.add_text(file.clone(), true, false, None, w, cx);
            mark
        })?;
        key(cx, None)?;
        ensure!(
            reader.update(cx, |v, _, cx| {
                let s = tab(cx, v.nav.reading().unwrap()).text().unwrap();
                s.flow.zoom == 1.25
                    && mark > 0
                    && s.flow.caret(mark).is_some_and(|r| {
                        (r.top() - s.flow.list.viewport_bounds().top()).abs() < px(1.)
                    })
            })?,
            "手动倍率下段内续读"
        );
        reader.update(cx, |v, w, cx| {
            state(cx).config.restore_reading_position = false;
            v.add_text(file.clone(), true, false, None, w, cx);
        })?;
        key(cx, None)?;
        let reopened = reader.update(cx, |v, _, _| v.nav.reading().unwrap())?;
        ensure!(cx.update(|cx| tab(cx, reopened).zoom_factor() == 1.25
            && tab(cx, reopened).book_position().unwrap().current == 1));
        key(cx, Some("ctrl-2"))?;
        ensure!(cx.update(|cx| {
            tab(cx, reopened).zoom_active(Cmd::Fit(false))
                && app(cx)
                    .config
                    .file_zoom(&key_path, config::ZoomSlot::Reading)
                    .is_none()
        }));
        key(cx, Some("ctrl-="))?;
        reader.update(cx, |v, w, cx| {
            state(cx).config.pictures.remember_file_zoom = false;
            v.add_text(file.clone(), true, false, None, w, cx);
        })?;
        key(cx, None)?;
        ensure!(reader.update(
            cx,
            |v, _, cx| tab(cx, v.nav.reading().unwrap()).zoom_factor() == 1.
        )?);
        key(cx, Some("f11"))?;
        key(cx, Some("ctrl-g"))?;
        ensure!(
            reader.update(cx, |v, _, _| v
                .editing_page(v.nav.reading().unwrap(), Host::Float))?,
            "隐藏底栏时未使用浮框"
        );
        key(cx, Some("escape"))?;
        key(cx, Some("f11"))?;
        key(cx, Some("ctrl-shift-f11"))?;
        let deadline = Instant::now() + Duration::from_secs(6);
        while !reader.update(cx, |v, w, _| v.app_fullscreen() && w.is_fullscreen())? {
            ensure!(Instant::now() < deadline, "进入沉浸全屏超时");
            cx.background_executor()
                .timer(Duration::from_millis(30))
                .await;
        }
        key(cx, Some("ctrl-g"))?;
        ensure!(reader.update(cx, |v, _, _| v.app_fullscreen()
            && v.editing_page(v.nav.reading().unwrap(), Host::Float))?);
        key(cx, Some("escape"))?;
        ensure!(reader.update(cx, |v, _, _| v.app_fullscreen() && v.modal == Modal::None)?);
        key(cx, Some("escape"))?;
        Ok(())
    })
}
