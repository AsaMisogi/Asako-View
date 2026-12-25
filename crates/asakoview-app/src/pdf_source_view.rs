//! PDF 仍然只有一个后端句柄。文字版按页虚拟化；占位页也有高度，
//! 首次测量不能因全是空 div 而意外遍历整本书。仅导出时顺序取全书。
use super::*;
use asakoview_text::PdfSourcePage;
use std::collections::BTreeMap;
use text_editor::Flow;
use text_view::Painter;

// 高位为页号、低位为该页 formatted_text 的字节；页眉、行号不是正文。
const PAGE: usize = 1 << 32;
#[derive(Default)]
pub struct PdfSource {
    pub active: bool,
    pub flow: Flow,
    pub pages: BTreeMap<usize, PdfSourcePage>,
    pending: HashSet<usize>,
    errors: HashMap<usize, String>,
    last: usize,
    pub target: Option<(usize, usize)>,
    indexed: HashSet<usize>,
}
impl PdfSource {
    pub fn current(&self) -> usize {
        self.flow
            .list
            .logical_scroll_top()
            .item_ix
            .min(self.flow.list.item_count().saturating_sub(1))
    }
    pub fn selected(&self) -> String {
        let r = self.flow.range();
        if r.is_empty() {
            return String::new();
        }
        self.pages
            .range(r.start / PAGE..=r.end / PAGE)
            .filter_map(|(&page, data)| {
                let text = data.formatted_text();
                let base = page * PAGE;
                let from = text.floor_char_boundary(r.start.saturating_sub(base).min(text.len()));
                let to = text.ceil_char_boundary(r.end.saturating_sub(base).min(text.len()));
                (from < to)
                    .then(|| text.get(from..to))
                    .flatten()
                    .map(str::to_string)
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }
    pub fn click(&self, pos: usize, count: usize) -> std::ops::Range<usize> {
        let page = pos / PAGE;
        if count < 2 {
            return pos..pos;
        }
        let Some(data) = self.pages.get(&page) else {
            return pos..pos;
        };
        let s = data.formatted_text();
        let at = s.floor_char_boundary(pos % PAGE);
        let range = if count == 2 {
            text_editor::word(s, at)
        } else {
            s[..at].rfind('\n').map_or(0, |i| i + 1)..s[at..].find('\n').map_or(s.len(), |i| i + at)
        };
        page * PAGE + range.start..page * PAGE + range.end
    }
    pub fn select_page(&mut self) {
        let i = self.current();
        self.flow.anchor = i * PAGE;
        self.flow.head = i * PAGE + self.pages.get(&i).map_or(0, |p| p.formatted_text().len());
    }
}
pub fn fetch(id: TabId, index: usize, cx: &mut App) {
    let s = edit(cx, id);
    let book = s.meta.id;
    let n = s.meta.pages.len();
    let source = &mut s.source;
    if index >= n
        || source.pending.len() >= 6
        || source.pages.contains_key(&index)
        || source.errors.contains_key(&index)
        || !source.pending.insert(index)
    {
        return;
    }
    let rx = app(cx).engine.as_ref().unwrap().page_text(book, index);
    cx.spawn(async move |cx| {
        let result = rx
            .recv()
            .await
            .map_err(anyhow::Error::from)
            .and_then(|r| r)
            .map(|text| PdfSourcePage::new(index, &text));
        cx.update(|cx| {
            let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::pdf_mut) else {
                return;
            };
            let source = &mut s.source;
            source.pending.remove(&index);
            let top = source.current();
            if top.abs_diff(index) <= 6 {
                match result {
                    Ok(page) => {
                        source.pages.insert(index, page);
                    }
                    Err(e) => {
                        source.errors.insert(index, e.to_string());
                    }
                }
                source.flow.list.remeasure_items(index..index + 1);
            }
            let owner = s.owner;
            cx.notify(owner);
        });
    })
    .detach();
}
pub fn prepare(id: TabId, cx: &mut App) {
    let s = edit(cx, id);
    let source = &mut s.source;
    let top = source.current();
    let backwards = top < source.last;
    source.last = top;
    source.pages.retain(|&i, _| top.abs_diff(i) <= 6);
    source.errors.retain(|&i, _| top.abs_diff(i) <= 6);
    // 与 PDFium 全书命中列表按「页号 + 本页序号」对齐。本页换行可能与
    // PDFium 不同；找不到精确字节时仍停留在正确页，不把字框下标当成 UTF-8。
    if source.flow.query != s.search.query {
        source.flow.query.clone_from(&s.search.query);
        source.flow.hits.clear();
        source.indexed.clear();
    }
    if !s.search.query.is_empty() {
        source.indexed.retain(|p| source.pages.contains_key(p));
        source
            .flow
            .hits
            .retain(|h| source.pages.contains_key(&(h.range.start / PAGE)));
        for (&page, data) in &source.pages {
            if !source.indexed.insert(page) {
                continue;
            }
            for mut hit in
                asakoview_text::TextBuffer::search_text(data.formatted_text(), &s.search.query)
            {
                hit.range.start += page * PAGE;
                hit.range.end += page * PAGE;
                source.flow.hits.push(hit);
            }
            source.flow.hits.sort_by_key(|h| h.range.start);
        }
        // PDF 文字版只保留视口邻页，当前命中的本地下标会随页面淘汰而变化。
        // 按页和本页内序号重算，避免用户点正文后强调色跑到缓存第一处。
        source.flow.index = usize::MAX;
        if let Some(active) = s.search.hits.get(s.search.index) {
            let before = s.search.hits.partition_point(|h| h.page < active.page);
            let local = source
                .flow
                .hits
                .partition_point(|h| h.range.start / PAGE < active.page);
            let candidate = local + s.search.index - before;
            if source
                .flow
                .hits
                .get(candidate)
                .is_some_and(|h| h.range.start / PAGE == active.page)
            {
                source.flow.index = candidate;
            }
        }
        if let Some((page, n)) = source.target
            && source.indexed.contains(&page)
        {
            source.target = None;
            if let Some(m) = source
                .flow
                .hits
                .iter()
                .filter(|m| m.range.start / PAGE == page)
                .nth(n)
            {
                source.flow.anchor = m.range.start;
                source.flow.head = m.range.end;
                source.flow.reveal = true;
            }
        }
    } else {
        source.target = None;
    }
    if s.current() != top {
        s.jump(top);
        AppState::remember_soon(id, cx);
    }
    fetch(id, top, cx);
    fetch(id, top + 1, cx);
    fetch(id, top + 2, cx);
    fetch(id, top + 3, cx);
    fetch(
        id,
        if backwards {
            top.saturating_sub(1)
        } else {
            top + 4
        },
        cx,
    );
}
impl Painter<'_> {
    pub fn pdf_item(&self, s: &DocumentSession, i: usize) -> Div {
        let fmt = self.fmt;
        let t = fmt.t;
        let id = fmt.id;
        let width = fmt.width;
        let mut body = col().w(px(width)).pt_5().pb_4().gap_2();
        let mut header = row()
            .h(px(43.))
            .rounded(px(10.))
            .px_4()
            .gap_3()
            .bg(t.chrome)
            .text_color(t.muted)
            .child(
                div()
                    .text_color(t.accent)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(trf!("── 第 {} 页 / 共 {} 页 ──", i + 1, s.meta.pages.len())),
            )
            .child(div().flex_1());
        for (label, copy) in [(tr("跳回原页"), false), (tr("复制本页"), true)] {
            let view = fmt.view.clone();
            header = header.child(
                row()
                    .id((label, i))
                    .px_2()
                    .py_1()
                    .gap_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(move |d| d.text_color(t.accent).bg(t.soft))
                    .child(icon(if copy { "copy" } else { "book" }, 14.))
                    .child(label)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, w, cx| {
                        let _ = view.update(cx, |v, cx| {
                            if copy {
                                if let Some(data) = doc(cx, id).source.pages.get(&i) {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        data.formatted_text().to_owned(),
                                    ));
                                    v.notify(tr("已复制本页正文"), cx);
                                }
                            } else {
                                doc(cx, id).source.flow.scroll(i);
                                v.toggle_mode(w, cx);
                            }
                        });
                    }),
            );
        }
        body = body.child(header);
        let source = &s.source;
        let data = source.pages.get(&i);
        let empty = data.and_then(|p| p.empty_hint).is_some();
        let error = source.errors.get(&i).map(String::as_str);
        if let Some(page) = data.filter(|_| !empty && error.is_none()) {
            let mut at = i * PAGE;
            body = body.child(col().children(page.lines.iter().map(|l| {
                if l.number > 1 {
                    at += if l.paragraph_start { 2 } else { 1 };
                }
                let start = at;
                at += l.text.len();
                div()
                    .when(l.paragraph_start, |d| d.mt_2())
                    .child(self.numbered(&l.text, start, l.number, None, width))
            })));
        } else if let Some(err_msg) = error {
            let view = fmt.view.clone();
            body = body.child(
                col()
                    .h(px(186.))
                    .justify_center()
                    .items_center()
                    .gap_2()
                    .text_color(t.muted)
                    .child(err_msg.to_owned())
                    .child(
                        row()
                            .id(("pdf-src-retry", i))
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(t.chrome)
                            .text_color(t.accent)
                            .cursor_pointer()
                            .hover(move |d| d.bg(t.soft))
                            .child(tr("点击重试"))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |_, cx| {
                                    if let Some(s) =
                                        state(cx).sessions.get_mut(&id).and_then(TabEntry::pdf_mut)
                                    {
                                        s.source.errors.remove(&i);
                                    }
                                    fetch(id, i, cx);
                                    cx.notify();
                                });
                            }),
                    ),
            );
        } else {
            body = body.child(
                row()
                    .h(px(if empty { 186. } else { 470. }))
                    .justify_center()
                    .text_color(t.muted)
                    .child(
                        if empty {
                            tr("本页没有可提取的文字，可切换到阅览模式查看原页。")
                        } else {
                            tr("正在提取本页文字…")
                        }
                        .to_owned(),
                    ),
            );
        }
        row().w_full().justify_center().child(body)
    }
}
impl WorkspaceWindow {
    pub fn export_pdf_text(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        let s = doc(cx, id);
        let meta = s.meta.clone();
        let engine = app(cx).engine.clone().unwrap();
        let picker = cx.prompt_for_new_path(
            meta.path.parent().unwrap_or(Path::new(".")),
            Some(&format!("{}.txt", filename(&meta.path))),
        );
        cx.spawn_in(w, async move |this, cx| {
            let result = async {
                let Some(path) = picker.await?? else {
                    return Ok::<_, anyhow::Error>(false);
                };
                anyhow::ensure!(
                    path.extension()
                        .is_some_and(|s| s.eq_ignore_ascii_case("txt")),
                    tr("请指定 .txt 文件，不能覆盖 PDF")
                );
                anyhow::ensure!(
                    cx.update(|_, cx| app(cx).shared(&file_key(&path)).is_none())?,
                    tr("目标文件已在编辑器打开")
                );
                let _ = this.update(cx, |this, cx| this.notify(tr("正在后台导出全文…"), cx));
                cx.background_spawn(async move {
                    let mut out = String::new();
                    for i in 0..meta.pages.len() {
                        let text = engine.page_text_low(meta.id, i).recv().await??;
                        if i > 0 {
                            out.push_str("\n\n");
                        }
                        out.push_str(PdfSourcePage::new(i, &text).formatted_text());
                    }
                    asakoview_text::save_atomic(&path, &out, &Default::default())
                })
                .await?;
                Ok(true)
            }
            .await;
            let _ = this.update(cx, |v, cx| match result {
                Ok(true) => v.notify(tr("已导出全文"), cx),
                Err(e) => v.notify(trf!("导出失败：{e}", [e]), cx),
                _ => {}
            });
        })
        .detach();
    }
}
