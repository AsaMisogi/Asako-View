//! CSV 与工作簿共用列窗口和纵向虚拟列表。单元格编辑器只持有当前格的
//! 去引号文本，所有输入立即编码回 SharedFile；关闭、拆窗和保存不需要第二条写盘路径。
use super::*;
use asakoview_office::column;
use asakoview_text::{
    TextBuffer,
    delimited::{Issue, SEPARATORS, Table},
};
use unicode_segmentation::UnicodeSegmentation;
pub(super) const GUTTER: f32 = 58.;
pub(super) fn visible(width: f32, em: f32) -> usize {
    ((width - GUTTER) / (em * 8.).max(110.)).floor().max(1.) as usize
}
pub(super) struct Columns {
    pub first: usize,
    pub count: usize,
    pub width: f32,
}
impl Columns {
    pub fn new(w: f32, em: f32, start: usize, total: usize) -> Self {
        let count = visible(w, em).min(total).max(1);
        Self {
            first: start.min(total.saturating_sub(count)),
            count,
            width: ((w - GUTTER) / count as f32).max(12.),
        }
    }
}
/// XLSX 内部使用不带转义的制表符。只为实际访问的宽行建立相对检查点。
#[derive(Default)]
pub struct Offsets {
    revision: u64,
    lines: std::collections::HashMap<usize, Vec<usize>>,
}
impl Offsets {
    pub fn at(&mut self, revision: u64, i: usize, line: &str, first: usize) -> usize {
        if first == 0 {
            return 0;
        }
        if revision != self.revision {
            self.lines.clear();
            self.revision = revision;
        }
        let (mut at, n) = if first < 32 {
            (0, first)
        } else {
            let offsets = self.lines.entry(i).or_insert_with(|| {
                line.match_indices('\t')
                    .skip(31)
                    .step_by(32)
                    .map(|(j, _)| j + 1)
                    .collect()
            });
            (
                offsets.get(first / 32 - 1).copied().unwrap_or(line.len()),
                first % 32,
            )
        };
        if n > 0 {
            at += line[at..]
                .match_indices('\t')
                .nth(n - 1)
                .map_or(line.len() - at, |(j, _)| j + 1);
        }
        at
    }
}
pub fn address((i, j): (usize, usize)) -> String {
    format!("{}{}", column(j + 1), i + 1)
}
pub struct Draft {
    buf: TextBuffer,
    flow: Flow,
}
impl TextSession {
    /// 冻结首行不计入垂直列表。过滤表保留真实行号，数据行和命中行可以双向二分定位。
    fn matching_body(&self) -> &[usize] {
        let rows = &self.structured.matched_rows;
        if self.structured.header && rows.first() == Some(&0) {
            &rows[1..]
        } else {
            rows
        }
    }
    pub fn grid_row_number(&self, index: usize) -> Option<usize> {
        if self.structured.filtered {
            self.matching_body().get(index).copied()
        } else {
            Some(index + usize::from(self.structured.header))
        }
    }
    pub fn grid_index(&self, row: usize) -> usize {
        if self.structured.filtered {
            self.matching_body()
                .partition_point(|&r| r < row)
                .min(self.matching_body().len().saturating_sub(1))
        } else {
            row.saturating_sub(usize::from(self.structured.header))
        }
    }
    pub fn grid_count(&self, t: &Table) -> usize {
        if self.structured.filtered {
            self.matching_body().len().max(1)
        } else {
            (t.rows.len() - usize::from(self.structured.header)).max(1)
        }
    }
    pub fn refresh_grid(&mut self) {
        let f = self.file.borrow();
        if self.mode != ViewMode::Reading || f.preview.table.is_none() {
            return;
        }
        self.flow.hit_items = if self.structured.filtered {
            (0..self.matching_body().len()).collect()
        } else {
            self.matching_body()
                .iter()
                .map(|&i| self.grid_index(i))
                .collect()
        };
        self.flow
            .reset(self.count(&f), self.grid_index(self.structured.cell.0));
    }
    /// IME 使用格内 UTF-16 坐标，绝不把转义双引号或行分隔符交给输入法。
    pub fn input_buffer<'a>(&'a self, file: &'a TextFile) -> &'a TextBuffer {
        self.structured.draft.as_ref().map_or(&file.buf, |d| &d.buf)
    }
    pub fn input_flow(&self) -> &Flow {
        self.structured
            .draft
            .as_ref()
            .map_or(&self.flow, |d| &d.flow)
    }
    pub fn input_flow_mut(&mut self) -> &mut Flow {
        self.structured
            .draft
            .as_mut()
            .map_or(&mut self.flow, |d| &mut d.flow)
    }
    pub fn end_cell(&mut self) {
        if self.structured.draft.take().is_some() {
            self.file.borrow_mut().buf.end_edit_group();
        }
    }
    fn start_cell(&mut self, select: bool) {
        if self.structured.draft.is_some() {
            return;
        }
        let value = self.selected();
        self.file.borrow_mut().buf.end_edit_group();
        let mut flow = Flow::default();
        flow.move_to(value.len(), false);
        if select {
            flow.anchor = 0;
        }
        self.structured.draft = Some(Draft {
            buf: TextBuffer::new(&value),
            flow,
        });
    }
    fn select_cell(&mut self, i: usize, j: usize) {
        self.end_cell();
        let f = self.file.borrow();
        let Some(t) = &f.preview.table else { return };
        let (i, j) = (i.min(t.rows.len() - 1), j.min(t.columns - 1));
        let at = t.cell(f.buf.text(), i, j).start;
        self.structured.cell = (i, j);
        self.flow.move_to(at, false);
        self.flow.reveal = true;
    }
}
/// 直接键入覆盖选中的格，回车/双击则保留格值并把插入点放在末尾。
pub fn input(
    id: TabId,
    r: Option<Range<usize>>,
    text: &str,
    mark: bool,
    selection: Option<Range<usize>>,
    cx: &mut App,
) {
    let s = tab_mut(cx, id).text_mut().unwrap();
    let fresh = s.structured.draft.is_none();
    s.start_cell(true);
    let d = s.structured.draft.as_mut().unwrap();
    let r = r
        .filter(|_| !fresh)
        .map(|r| d.buf.utf16_to_byte(r.start)..d.buf.utf16_to_byte(r.end))
        .or_else(|| d.flow.marked.clone())
        .unwrap_or_else(|| d.flow.range());
    let base = d.buf.byte_to_utf16(r.start);
    d.buf.replace_merged(r.clone(), text);
    let end = d
        .buf
        .utf16_to_byte(base + text.replace("\r\n", "\n").encode_utf16().count());
    d.flow.move_to(end, false);
    if mark && !text.is_empty() {
        d.flow.marked = Some(r.start..end);
        if let Some(sel) = selection {
            d.flow.anchor = d.buf.utf16_to_byte(base + sel.start).min(end);
            d.flow.head = d.buf.utf16_to_byte(base + sel.end).min(end);
        }
    }
    let f = s.file.borrow();
    let (i, j) = s.structured.cell;
    let part = f
        .preview
        .table
        .as_ref()
        .unwrap()
        .edit(f.buf.text(), i, j, d.buf.text());
    drop(f);
    text_editor::grid_edit(id, vec![part], true, cx);
    App::notify(cx, tab(cx, id).owner);
}

/// Ctrl+V 在光标态作为格内文本，在选格态按矩形解析；两种行为都只生成一条撤销。
impl WorkspaceWindow {
    pub(super) fn grid_command(
        &mut self,
        id: TabId,
        cmd: Cmd,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use Cmd::*;
        let s = tab_mut(cx, id).text_mut().unwrap();
        match cmd {
            All => {
                s.start_cell(true);
                let d = s.structured.draft.as_mut().unwrap();
                d.flow.anchor = 0;
                d.flow.head = d.buf.text().len();
            }
            Copy | Cut => {
                let value = if let Some(d) = &s.structured.draft {
                    d.buf.text()[d.flow.range()].to_string()
                } else {
                    s.selected()
                };
                if !value.is_empty() {
                    state(cx).next_copy();
                    cx.write_to_clipboard(ClipboardItem::new_string(value));
                    if cmd == Cut {
                        input(id, None, "", false, None, cx);
                        tab_mut(cx, id).text_mut().unwrap().end_cell();
                    }
                }
            }
            Paste => {
                let Some(value) = cx.read_from_clipboard().and_then(|v| v.text()) else {
                    return true;
                };
                let s = tab(cx, id).text().unwrap();
                if s.structured.draft.is_some() {
                    input(id, None, &value, false, None, cx);
                } else {
                    let (i, j) = s.structured.cell;
                    let f = s.file.borrow();
                    let parts = f.preview.table.as_ref().unwrap().paste_visible(
                        f.buf.text(),
                        i,
                        j,
                        &value,
                        s.structured.filtered.then_some(&s.structured.matched_rows),
                    );
                    drop(f);
                    text_editor::grid_edit(id, parts, false, cx);
                }
            }
            Cancel if s.structured.draft.is_some() => s.end_cell(),
            _ => return false,
        }
        w.notify_text_input_changed(&self.focus);
        cx.notify();
        true
    }
    pub fn grid_key(
        &mut self,
        id: TabId,
        k: &gpui::Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = k.key.as_str();
        let (ctrl, shift) = (k.modifiers.control, k.modifiers.shift);
        let s = tab_mut(cx, id).text_mut().unwrap();
        if s.input_flow().marked.is_some() && !(ctrl && key == "e") {
            return false;
        }
        if ctrl {
            let cmd = match key {
                "c" => Cmd::Copy,
                "x" => Cmd::Cut,
                "a" => Cmd::All,
                "v" => Cmd::Paste,
                "z" => Cmd::Undo(shift),
                "y" => Cmd::Undo(true),
                _ => return false,
            };
            self.act(cmd, w, cx);
            return true;
        }
        if key == "escape" && s.structured.draft.is_some() {
            s.end_cell();
        } else if key == "enter" && (shift || k.modifiers.alt) {
            s.start_cell(false);
            input(id, None, "\n", false, None, cx);
        } else if (key == "enter" || key == "f2") && s.structured.draft.is_none() {
            s.start_cell(false);
        } else if matches!(key, "tab" | "enter" | "up" | "down")
            || s.structured.draft.is_none()
                && matches!(
                    key,
                    "left" | "right" | "home" | "end" | "pageup" | "pagedown"
                )
        {
            let (mut i, mut j) = s.structured.cell;
            let n = s.file.borrow().preview.table.as_ref().unwrap().columns;
            let page =
                (f32::from(s.flow.list.viewport_bounds().size.height) / 36.).max(1.) as usize;
            match key {
                "tab" if shift && j == 0 && i > 0 => {
                    j = n - 1;
                    i -= 1
                }
                "tab" if shift => j = j.saturating_sub(1),
                "tab" if j + 1 == n => {
                    j = 0;
                    i += 1
                }
                "right" | "tab" => j += 1,
                "left" => j = j.saturating_sub(1),
                "enter" | "down" => i += 1,
                "up" => i = i.saturating_sub(1),
                "home" => j = 0,
                "end" => j = n - 1,
                "pageup" => i = i.saturating_sub(page),
                "pagedown" => i += page,
                _ => {}
            }
            if s.structured.filtered && i != s.structured.cell.0 {
                let row = s.structured.cell.0;
                let from = s.grid_index(row);
                let to = if i > row {
                    from + (i - row)
                } else {
                    from.saturating_sub(row - i)
                };
                i = s.grid_row_number(to).unwrap_or(row);
            }
            s.select_cell(i, j);
        } else if matches!(
            key,
            "backspace" | "delete" | "left" | "right" | "home" | "end"
        ) {
            s.start_cell(true);
            let d = s.structured.draft.as_mut().unwrap();
            let v = d.buf.text();
            let at = d.flow.head;
            let to = match key {
                "home" => 0,
                "end" => v.len(),
                "left" | "backspace" => v[..at]
                    .grapheme_indices(true)
                    .next_back()
                    .map_or(0, |(i, _)| i),
                _ => v[at..].graphemes(true).next().map_or(at, |g| at + g.len()),
            };
            if matches!(key, "delete" | "backspace") {
                if d.flow.range().is_empty() {
                    d.flow.anchor = to;
                }
                input(id, None, "", false, None, cx);
            } else {
                d.flow.move_to(to, shift);
            }
        } else {
            return false;
        }
        w.notify_text_input_changed(&self.focus);
        cx.notify();
        true
    }
}

pub(super) fn follow(s: &mut TextSession, width: f32, em: f32) {
    let f = s.file.borrow();
    let Some(table) = &f.preview.table else {
        return;
    };
    let n = visible(width, em);
    if s.flow.reveal {
        let (_, j) = s.structured.cell;
        s.first_col = s.first_col.min(j).max((j + 1).saturating_sub(n));
    }
    s.first_col = s.first_col.min(table.columns.saturating_sub(n));
    if let Some(d) = &s.structured.draft {
        d.flow.geometry.borrow_mut().clear();
    }
}

pub(super) fn controls(
    id: TabId,
    s: &TextSession,
    table: &Table,
    width: f32,
    em: f32,
    cx: &Context<WorkspaceWindow>,
) -> Div {
    let t = theme(cx);
    let n = visible(width, em);
    let mut bar = strip("grid-actions", t)
        .child(
            div()
                .px_2()
                .min_w(px(52.))
                .text_color(t.accent)
                .font_weight(FontWeight::SEMIBOLD)
                .child(address(s.structured.cell)),
        )
        .child(trf!("{} 行 · {} 列", table.rows.len(), table.columns))
        .child(line(t));
    if !s.flow.query.is_empty() && (!s.flow.hits.is_empty() || s.structured.filtered) {
        bar = bar
            .child(tool(
                tr("只看命中行"),
                s.structured.filtered,
                cx,
                move |_, _, cx| {
                    let s = tab_mut(cx, id).text_mut().unwrap();
                    s.end_cell();
                    s.structured.filtered = !s.structured.filtered;
                    if s.structured.filtered
                        && let Some(hit) = s.flow.hits.get(s.flow.index)
                    {
                        s.flow.move_to(hit.range.start, false);
                        s.sync_structure(false);
                    }
                    s.refresh_grid();
                },
            ))
            .child(line(t));
    }
    if n < table.columns {
        for (back, label) in [(true, tr("前几列")), (false, tr("后几列"))] {
            bar = bar.child(tool(label, false, cx, move |_, _, cx| {
                let s = tab_mut(cx, id).text_mut().unwrap();
                s.end_cell();
                s.first_col = if back {
                    s.first_col.saturating_sub(n)
                } else {
                    s.first_col + n
                };
                s.flow.reveal = false;
            }));
        }
        bar = bar.child(line(t));
    }
    bar = bar.child(tr("分隔符"));
    for (sep, label) in SEPARATORS.into_iter().zip([",", "Tab", ";", "|"]) {
        bar = bar.child(tool(label, sep == table.sep, cx, move |_, _, cx| {
            let s = tab_mut(cx, id).text_mut().unwrap();
            s.end_cell();
            let file = s.file.clone();
            let mut f = file.borrow_mut();
            f.separator = Some(sep);
            f.invalidate();
            drop(f);
            for e in state(cx).sessions.values_mut() {
                if let Some(s) = e.text_mut().filter(|s| Rc::ptr_eq(&s.file, &file)) {
                    let header = s.structured.header;
                    s.reset_route();
                    s.structured.header = header;
                }
            }
            text_editor::rebuild(&file, cx);
            text_editor::notify_file(&file, cx);
        }));
    }
    bar = bar
        .child(line(t))
        .child(tool(
            tr("首行表头"),
            s.structured.header,
            cx,
            move |_, _, cx| {
                let s = tab_mut(cx, id).text_mut().unwrap();
                let top = s
                    .grid_row_number(s.flow.list.logical_scroll_top().item_ix)
                    .unwrap_or(0);
                s.structured.header = !s.structured.header;
                s.refresh_grid();
                s.flow.scroll(s.grid_index(top));
            },
        ))
        .child(line(t));
    for (rows, after, delete, label) in [
        (true, false, false, tr("上插行")),
        (true, true, false, tr("下插行")),
        (true, false, true, tr("删行")),
        (false, false, false, tr("左插列")),
        (false, true, false, tr("右插列")),
        (false, false, true, tr("删列")),
    ] {
        bar = bar.child(tool(label, false, cx, move |_, _, cx| {
            let s = tab_mut(cx, id).text_mut().unwrap();
            s.end_cell();
            let f = s.file.borrow();
            let Some(t) = &f.preview.table else { return };
            let (i, j) = s.structured.cell;
            let pos = if rows { i } else { j } + usize::from(after);
            let parts = if rows {
                t.row_change(f.buf.text(), pos, delete)
            } else {
                t.col_change(f.buf.text(), pos, delete)
            };
            drop(f);
            if rows {
                s.structured.cell.0 = pos
            } else {
                s.structured.cell.1 = pos
            }
            text_editor::grid_edit(id, parts, false, cx);
        }));
    }
    let mut controls = col().w_full().flex_none().child(bar);
    if s.structured.filtered && s.flow.hits.is_empty() && s.flow.pending.is_none() {
        controls = controls.child(
            row()
                .h(px(34.))
                .px_3()
                .text_color(t.muted)
                .child(tr("没有匹配项")),
        );
    }
    if let Some((line, issue)) = table.warning {
        let msg = match issue {
            Issue::Quote => tr("引号异常"),
            Issue::Width => tr("列数不一致"),
        };
        controls = controls.child(
            row()
                .id("grid-diagnostic")
                .px_3()
                .h(px(27.))
                .bg(t.soft)
                .text_size(ui_size(12.))
                .text_color(t.accent)
                .cursor_pointer()
                .child(trf!("第 {} 行 · {}　定位源码", line, msg))
                .on_click(cx.listener(move |this, _, w, cx| {
                    let s = tab_mut(cx, id).text_mut().unwrap();
                    let pos = s.file.borrow().buf.line_start(line - 1).unwrap_or(0);
                    s.flow.move_to(pos, false);
                    s.flow.reveal = true;
                    this.toggle_mode(w, cx);
                })),
        );
    }
    controls
}
impl Painter<'_> {
    /// 固定表头与正文使用完全相同的列窗口。只为可见列解转义，离屏格不做文字布局。
    pub(super) fn delimited_row(
        &mut self,
        s: &TextSession,
        file: &TextFile,
        table: &Table,
        i: usize,
        header: bool,
    ) -> Div {
        if i >= table.rows.len() {
            return div();
        }
        let t = self.fmt.t;
        let em = self.fmt.size;
        let Columns {
            first,
            count,
            width,
        } = Columns::new(self.fmt.width, em, s.first_col, table.columns);
        let labels = header && !s.structured.header;
        let text = file.buf.text();
        let mut fields = table.fields(text, i, first);
        let current = i == s.structured.cell.0 && !labels;
        let mut body = row()
            .w_full()
            .flex_none()
            .items_stretch()
            .border_b_1()
            .border_color(t.line)
            .bg(if header {
                mix(t.chrome, t.accent, 0.045)
            } else if i % 2 == 1 {
                mix(t.surface, t.muted, 0.042)
            } else {
                t.surface
            })
            .child(
                row()
                    .flex_none()
                    .w(px(GUTTER))
                    .justify_center()
                    .bg(if current { t.soft } else { t.chrome })
                    .text_size(ui_size(12.))
                    .text_color(if current { t.accent } else { t.muted })
                    .child(if labels {
                        "#".into()
                    } else {
                        (i + 1).to_string()
                    }),
            );
        for j in first..first + count {
            let span = fields.next();
            let active = current && s.structured.cell.1 == j;
            let hit = !labels
                && span.as_ref().is_some_and(|r| {
                    let k = s.structured.hits.partition_point(|&item| item < r.start);
                    s.structured.hits.get(k).is_some_and(|&at| at < r.end)
                });
            let id = self.fmt.id;
            let view = self.fmt.view.clone();
            let mut cell = col()
                .id(("csv-cell", j))
                .w(px(width))
                .flex_none()
                .min_h(px((em * 1.65 + 10.).max(33.)))
                .justify_center()
                .px(px(9.))
                .py(px(5.))
                .overflow_hidden()
                .border_l_1()
                .border_color(t.line)
                .text_size(px(em))
                .text_color(t.ink)
                .cursor_pointer()
                .when(header, |d| {
                    d.font_weight(FontWeight::SEMIBOLD).text_color(t.accent)
                })
                .when(hit, |d| d.bg(mix(t.surface, rgb(0xf2ac34), 0.30)))
                .when(active, |d| {
                    d.border_2()
                        .border_color(t.accent)
                        .bg(mix(t.surface, t.accent, 0.10))
                        .px(px(7.))
                        .py(px(3.))
                })
                .when(!active, |d| {
                    d.hover(move |d| d.bg(mix(t.surface, t.accent, 0.065)))
                })
                .on_mouse_down(MouseButton::Left, move |e, w, cx| {
                    let _ = view.update(cx, |this, cx| {
                        if !matches!(this.modal, Modal::None | Modal::Search) {
                            return;
                        }
                        this.modal = Modal::None;
                        w.focus(&this.focus, cx);
                        let s = tab_mut(cx, id).text_mut().unwrap();
                        if active && let Some(d) = &mut s.structured.draft {
                            if let Some((at, _)) = d.flow.nearest(e.position) {
                                d.flow.move_to(at, e.modifiers.shift);
                            }
                        } else {
                            s.select_cell(i, j);
                            if e.click_count >= 2 {
                                s.start_cell(false);
                            }
                        }
                        w.notify_text_selection_changed(&this.focus);
                        cx.notify();
                    });
                    cx.stop_propagation();
                });
            if active && let Some(d) = &s.structured.draft {
                let painter = Painter {
                    fmt: self.fmt,
                    flow: &d.flow,
                    requests: Default::default(),
                    session: self.session,
                    cx: self.cx,
                    w: self.w,
                    editing: true,
                    show_caret: true,
                    live: false,
                };
                for k in 0..d.buf.line_count() {
                    let text = d.buf.line(k).unwrap();
                    cell = cell.child(painter.line(
                        text,
                        d.buf.line_start(k).unwrap(),
                        vec![run(&self.fmt.reading, text.len(), t.ink)],
                        vec![],
                        LineStyle {
                            width: width - 19.,
                            em,
                            leading: 1.55,
                            wrap: true,
                            align: TextAlign::Left,
                        },
                    ));
                }
            } else {
                let value = if labels {
                    column(j + 1)
                } else {
                    span.map_or_else(String::new, |r| Table::value(&text[r]).into_owned())
                };
                cell = cell.child(div().truncate().child(value.replace('\n', " ↵ ")));
            }
            body = body.child(cell)
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wide_sheet_offsets_track_revision_and_sparse_values() {
        let mut offsets = Offsets::default();
        let line = "文\t\t".repeat(2048);
        for first in [0, 1, 31, 32, 64, 4095] {
            assert_eq!(
                offsets.at(0, 1, &line, first),
                line.split('\t')
                    .take(first)
                    .map(|v| v.len() + 1)
                    .sum::<usize>()
            );
        }
        assert_eq!(offsets.at(1, 1, &format!("长{line}"), 64), 163);
    }
}
