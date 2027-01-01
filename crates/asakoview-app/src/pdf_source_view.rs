//! PDF 仍然只有一个后端句柄。文字版按页虚拟化；占位页也有高度，
//! 首次测量不能因全是空 div 而意外遍历整本书。仅导出时顺序取全书。
use super::*;
use asakoview_text::PdfSourcePage;
use std::collections::BTreeMap;
use text_editor::Flow;
use text_view::Painter;

// 高位为页号、低位为该页 formatted_text 的字节；页眉、行号不是正文。
pub(crate) const PAGE: usize = 1 << 32;
#[derive(Default)]
pub struct PdfSource {
    pub active: bool,
    pub flow: Flow,
    pub pages: BTreeMap<usize, PdfSourcePage>,
    pending: HashMap<usize, u64>,
    errors: HashMap<usize, String>,
    wanted: std::ops::Range<usize>,
    pub target: Option<(usize, usize)>,
    // 搜索目标含页内命中序号，与手动翻到哪一页是两件事。这里仅记本次跳页意图。
    pub(crate) destination: Option<usize>,
    // 代次和查询对整个窗口一致，页内命中使用压缩索引，随页一起淘汰。
    revision: u64,
    indexed: BTreeMap<usize, asakoview_text::buffer::MatchIndex>,
}
#[test]
fn find_discard_source_index_and_stale_target() {
    let mut source = PdfSource::default();
    source.target = Some((usize::MAX, 2));
    source.indexed.insert(3, Default::default());
    source.flow.query = "正文".to_owned();
    source.flow.reveal = true;
    source.reset_search();
    assert!(source.target.is_none() && source.indexed.is_empty());
    assert!(source.flow.query.is_empty() && !source.flow.reveal);
}

impl PdfSource {
    pub(crate) fn reset_search(&mut self) {
        self.target = None;
        self.indexed.clear();
        self.flow.close_search();
        self.flow.reveal = false;
    }
    pub fn current(&self) -> usize {
        let top = self.visible_top();
        let list = &self.flow.list;
        let Some(page) = self
            .destination
            .filter(|&p| p > top && p < list.item_count())
        else {
            return top;
        };
        // 例如两页短幻灯片可在一屏内放下，GPUI 会向上补齐视口，使第二页永远
        // 无法置顶。只有列表确实触底且指定页可见时才保留该页，否则跟随真实滚动。
        let viewport = list.viewport_bounds();
        if list
            .bounds_for_item(list.item_count() - 1)
            .is_some_and(|b| b.bottom() <= viewport.bottom() + px(1.))
            && list
                .bounds_for_item(page)
                .is_some_and(|b| b.top() < viewport.bottom() && b.bottom() > viewport.top())
        {
            page
        } else {
            top
        }
    }
    fn visible_top(&self) -> usize {
        self.flow
            .list
            .logical_scroll_top()
            .item_ix
            .min(self.flow.list.item_count().saturating_sub(1))
    }
    pub fn selected(&self) -> String {
        // 同步调用者（查找、插件）不可把缓存中的残片当成完整选区。
        collect_selection(self.flow.range(), &self.cached(self.flow.range()), |_| {
            Err(())
        })
        .unwrap_or_default()
    }
    fn cached(&self, r: std::ops::Range<usize>) -> BTreeMap<usize, String> {
        self.pages
            .range(r.start / PAGE..=r.end.saturating_sub(1).max(r.start) / PAGE)
            .map(|(&p, t)| (p, t.formatted_text().to_owned()))
            .collect()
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
    let Some(engine) = app(cx).engine.clone() else {
        return;
    };
    let s = edit(cx, id);
    let book = s.meta.id;
    let generation = s.content_gen.current();
    let n = s.meta.pages.len();
    let source = &mut s.source;
    if !source.wanted.contains(&index)
        || index >= n
        || source.pending.len() >= 6
        || source.pages.contains_key(&index)
        || source.errors.contains_key(&index)
        || source.pending.contains_key(&index)
    {
        return;
    }
    source.pending.insert(index, generation.value);
    let rx = engine.page_text(book, index);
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
            // 同一个 DocumentId 原地保存后可以再次请求同页，旧响应不能摘掉新请求。
            if s.meta.id != book || source.pending.get(&index) != Some(&generation.value) {
                return;
            }
            source.pending.remove(&index);
            if !generation.is_current() || !source.active || !source.wanted.contains(&index) {
                // 过期任务只归还并发槽；不唤醒整窗。若仍欠可见页，接着补位。
                if source.active {
                    pump(id, cx)
                }
                return;
            }
            {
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
    let count = s.meta.pages.len().min(source.flow.list.item_count());
    if count == 0 {
        source.wanted = 0..0;
        source.reset_search();
        return;
    }
    // 可见页和缓存范围必须从真实首行计算，不能因跳到末页而淘汰同屏前几页。
    let top = source.visible_top().min(count - 1);
    let current = source.current().min(count - 1);
    if source.destination != Some(current) {
        source.destination = None;
    }
    if source.target.is_some_and(|(page, _)| page >= count) {
        source.target = None;
    }
    // 列表中连续空页也可能同时显示十余页。用真实排版下沿，而非固定页半径。
    let list = &source.flow.list;
    let mut end = top + 1;
    while end < count
        && list
            .bounds_for_item(end - 1)
            .is_some_and(|b| b.bottom() < list.viewport_bounds().bottom())
    {
        end += 1;
    }
    source.wanted = top.saturating_sub(2)..end.saturating_add(2).min(count);
    source.pages.retain(|i, _| source.wanted.contains(i));
    source.errors.retain(|i, _| source.wanted.contains(i));
    // 与 PDFium 全书命中列表按「页号 + 本页序号」对齐。本页换行可能与
    // PDFium 不同；找不到精确字节时仍停留在正确页，不把字框下标当成 UTF-8。
    let revision = s.content_gen.current().value;
    if source.revision != revision || source.flow.query != s.search.query {
        source.revision = revision;
        source.flow.query.clone_from(&s.search.query);
        source.flow.hits.clear();
        source.indexed.clear();
    }
    if !s.search.query.is_empty() {
        let old_len = source.indexed.len();
        source.indexed.retain(|p, _| source.pages.contains_key(p));
        if old_len != source.indexed.len() || source.indexed.len() != source.pages.len() {
            source.flow.hits.clear();
            for (&page, data) in &source.pages {
                let matches = source.indexed.entry(page).or_insert_with(|| {
                    let mut index = asakoview_text::buffer::MatchIndex::default();
                    for mut hit in asakoview_text::TextBuffer::search_text(
                        data.formatted_text(),
                        &s.search.query,
                    ) {
                        hit.range.start += page * PAGE;
                        hit.range.end += page * PAGE;
                        index.push(hit);
                    }
                    index
                });
                for hit in matches.iter() {
                    source.flow.hits.push(hit);
                }
            }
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
            let candidate = local.saturating_add(s.search.index.saturating_sub(before));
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
            && source.indexed.contains_key(&page)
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
    if s.current() != current {
        s.jump(current);
        AppState::remember_soon(id, cx);
    }
    pump(id, cx);
}
fn pump(id: TabId, cx: &mut App) {
    let source = &doc(cx, id).source;
    let range = source.wanted.clone();
    let top = source
        .current()
        .clamp(range.start, range.end.max(range.start));
    for i in (top..range.end).chain((range.start..top).rev()) {
        if doc(cx, id).source.pending.len() >= 6 {
            break;
        }
        fetch(id, i, cx);
    }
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
                    .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                    .child(icon(if copy { "copy" } else { "book" }, 14.))
                    .child(label)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, w, cx| {
                        let _ = view.update(cx, |v, cx| {
                            if copy {
                                if let Some(data) = doc(cx, id).source.pages.get(&i) {
                                    let text = data.formatted_text().to_owned();
                                    state(cx).next_copy();
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                                    v.notify(tr("已复制本页正文"), cx);
                                }
                            } else {
                                edit(cx, id).source.destination = Some(i);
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
                            .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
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
fn collect_selection(
    r: std::ops::Range<usize>,
    pages: &BTreeMap<usize, String>,
    mut load: impl FnMut(usize) -> Result<String, ()>,
) -> Result<String, usize> {
    let mut out = String::new();
    if r.is_empty() {
        return Ok(out);
    }
    for page in r.start / PAGE..=(r.end - 1) / PAGE {
        let loaded;
        let text = if let Some(s) = pages.get(&page) {
            s
        } else {
            loaded = load(page).map_err(|_| page + 1)?;
            &loaded
        };
        let base = page * PAGE;
        let from = text.floor_char_boundary(r.start.saturating_sub(base).min(text.len()));
        let to = text.ceil_char_boundary((r.end - base).min(text.len()));
        if from < to {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(&text[from..to]);
        }
    }
    Ok(out)
}
/// 独立暂存，任一页提取/写入失败只销毁临时文件。分隔符与原来的
/// UTF-8 无 BOM、LF 输出一致，空白页也占一个页间位置。
struct TextExport(tempfile::NamedTempFile);
impl TextExport {
    fn new(path: &Path) -> anyhow::Result<Self> {
        Ok(Self(tempfile::NamedTempFile::new_in(
            path.parent().unwrap_or(Path::new(".")),
        )?))
    }
    fn page(&mut self, i: usize, body: &str) -> anyhow::Result<()> {
        use std::io::Write;
        if i > 0 {
            self.0.write_all(b"\n\n")?;
        }
        self.0.write_all(body.as_bytes())?;
        Ok(())
    }
    fn commit(self, path: &Path, baseline: Option<storage::Version>) -> anyhow::Result<()> {
        self.0.as_file().sync_all()?;
        storage::commit_checked(self.0.into_temp_path(), path, baseline, || true)?;
        Ok(())
    }
}
impl WorkspaceWindow {
    pub fn copy_source(&mut self, id: TabId, cx: &mut Context<Self>) {
        let s = doc(cx, id);
        let range = s.source.flow.range();
        if range.is_empty() {
            return;
        }
        let pages = s.source.cached(range.clone());
        let book = s.meta.id;
        let Some(engine) = app(cx).engine.clone() else {
            return;
        };
        let serial = state(cx).next_copy();
        self.notify(tr("正在复制跨页文字…"), cx);
        let work = cx.background_spawn(async move {
            collect_selection(range, &pages, |page| {
                let text = engine
                    .page_text_low(book, page)
                    .recv_blocking()
                    .map_err(|_| ())?
                    .map_err(|_| ())?;
                Ok(PdfSourcePage::new(page, &text).formatted_text().to_owned())
            })
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if app(cx).copy_serial != serial
                    || !app(cx)
                        .sessions
                        .get(&id)
                        .and_then(TabEntry::pdf)
                        .is_some_and(|s| s.meta.id == book)
                {
                    return;
                }
                match result {
                    Ok(text) if !text.is_empty() => {
                        state(cx).next_copy();
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                        this.notify(tr("已复制选中文字"), cx);
                    }
                    Err(page) => {
                        this.notify(trf!("第 {page} 页提取失败，剪贴板未更改", [page]), cx)
                    }
                    _ => {}
                }
            });
        })
        .detach();
    }
    pub fn export_pdf_text(&mut self, id: TabId, _w: &mut Window, cx: &mut Context<Self>) {
        let meta = doc(cx, id).meta.clone();
        let Some(engine) = app(cx).engine.clone() else {
            return;
        };
        let picker = cx.prompt_for_new_path(
            meta.path.parent().unwrap_or(Path::new(".")),
            Some(&format!("{}.txt", filename(&meta.path))),
        );
        // 全局任务负责释放路径，发起窗口中途关闭也不能遗留占用。
        cx.spawn(async move |this, cx| {
            let result = async {
                let Some(path) = picker.await?? else {
                    return Ok::<_, anyhow::Error>(false);
                };
                anyhow::ensure!(
                    path.extension()
                        .is_some_and(|s| s.eq_ignore_ascii_case("txt")),
                    tr("请指定 .txt 文件，不能覆盖 PDF")
                );
                let key = file_key(&path);
                let baseline = storage::version(&path)?;
                anyhow::ensure!(
                    cx.update(|cx| {
                        let a = state(cx);
                        !a.blocked() && a.shared(&key).is_none() && a.writing.insert(key.clone())
                    }),
                    tr("目标文件已在编辑器打开")
                );
                let _ = this.update(cx, |this, cx| this.notify(tr("正在后台导出全文…"), cx));
                let written = cx
                    .background_spawn(async move {
                        let mut stage = TextExport::new(&path)?;
                        for i in 0..meta.pages.len() {
                            let text = engine.page_text_low(meta.id, i).recv().await??;
                            stage.page(i, PdfSourcePage::new(i, &text).formatted_text())?;
                        }
                        // 演示文稿沿用原先仅新建、不覆盖的约定。
                        let expected = if meta.kind == DocumentKind::Presentation {
                            None
                        } else {
                            baseline
                        };
                        stage.commit(&path, expected)
                    })
                    .await;
                cx.update(|cx| state(cx).writing.remove(&key));
                written?;
                Ok(true)
            }
            .await;
            let _ = this.update(cx, |v, cx| match result {
                Ok(true) => v.notify(tr("已导出全文"), cx),
                Err(e) => v.notify(save::failure(&e), cx),
                _ => {}
            });
        })
        .detach();
    }
}

#[test]
fn long_selection_loads_every_missing_page_or_fails() {
    let cache = BTreeMap::from([(12, "12".to_owned()), (20, "20".to_owned())]);
    let range = 1..PAGE * 20 + 1;
    let actual = collect_selection(range.clone(), &cache, |i| {
        Ok(if i == 3 {
            String::new()
        } else {
            format!("{i:02}")
        })
    })
    .unwrap();
    assert_eq!(
        actual,
        "0\n\n01\n\n02\n\n04\n\n05\n\n06\n\n07\n\n08\n\n09\n\n10\n\n11\n\n12\n\n13\n\n14\n\n15\n\n16\n\n17\n\n18\n\n19\n\n2"
    );
    assert_eq!(
        collect_selection(range, &cache, |i| if i == 8 {
            Err(())
        } else {
            Ok(i.to_string())
        }),
        Err(9)
    );
}

#[test]
fn stream_export_is_atomic_and_protects_new_target() -> anyhow::Result<()> {
    let d = tempfile::tempdir()?;
    let path = d.path().join("export.txt");
    let mut aborted = TextExport::new(&path)?;
    aborted.page(0, "only first")?;
    drop(aborted);
    assert_eq!(d.path().read_dir()?.count(), 0);
    let mut out = TextExport::new(&path)?;
    for (i, text) in ["甲", "", "乙"].into_iter().enumerate() {
        out.page(i, text)?;
    }
    std::fs::write(&path, "external")?;
    let error = out.commit(&path, None).unwrap_err();
    assert_eq!(std::fs::read_to_string(&path)?, "external");
    assert_eq!(
        std::fs::read_to_string(&error.downcast_ref::<storage::Changed>().unwrap().0)?,
        "甲\n\n\n\n乙"
    );
    Ok(())
}
