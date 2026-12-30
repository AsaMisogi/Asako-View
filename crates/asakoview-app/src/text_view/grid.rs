//! CSV 与工作簿共用列窗口和纵向虚拟列表。单元格编辑器只持有当前格的
//! 去引号文本，所有输入立即编码回 SharedFile；关闭、拆窗和保存不需要第二条写盘路径。
use super::*;
use asakoview_office::column;
use asakoview_text::{
    TextBuffer,
    delimited::{Issue, SEPARATORS, Table},
};
use unicode_segmentation::UnicodeSegmentation;
mod selection;
mod viewport;
pub use selection::State;
use selection::*;
pub(crate) use selection::{span, value};
pub use viewport::Grab;
pub(super) use viewport::{controls, follow, footer, grid_scale};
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
            t.rows
                .len()
                .saturating_sub(usize::from(self.structured.header))
                .max(1)
        }
    }
    pub fn refresh_grid(&mut self) {
        self.structured.grid.anchor = None;
        self.structured.grid.stats = None;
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
        self.structured.grid.anchor = None;
        self.structured.grid.stats = None;
        let value = value(&self.file.borrow(), self.structured.cell).into_owned();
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
    if s.protected() {
        return;
    }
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
    let part = if let Some(t) = &f.preview.table {
        t.edit(f.buf.text(), i, j, d.buf.text())
    } else {
        (span(&f, (i, j)), sheet_value(d.buf.text()))
    };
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
            All if s.structured.draft.is_none() => s.choose(s.structured.cell, Kind::All, false),
            All => {
                let d = s.structured.draft.as_mut().unwrap();
                d.flow.anchor = 0;
                d.flow.head = d.buf.text().len();
            }
            Copy | Cut => {
                let draft = s.structured.draft.is_some();
                let value = if let Some(d) = &s.structured.draft {
                    d.buf.text()[d.flow.range()].to_string()
                } else {
                    let text = s.grid_text(&s.file.borrow());
                    let Some(text) = text else {
                        self.notify(tr("选区过大，请分批复制"), cx);
                        return true;
                    };
                    text
                };
                if !value.is_empty() {
                    state(cx).next_copy();
                    cx.write_to_clipboard(ClipboardItem::new_string(value));
                    if cmd == Cut {
                        if draft {
                            input(id, None, "", false, None, cx);
                        } else {
                            self.clear_grid(id, cx);
                        }
                    }
                }
            }
            Paste if s.protected() => self.notify(tr("请在同一张未保护的工作表内编辑"), cx),
            Paste => {
                let Some(value) = cx.read_from_clipboard().and_then(|v| v.text()) else {
                    return true;
                };
                let s = tab(cx, id).text().unwrap();
                if s.structured.draft.is_some() {
                    input(id, None, &value, false, None, cx);
                } else {
                    let parts = s.paste_parts(&s.file.borrow(), &value);
                    if let Some(parts) = parts {
                        text_editor::grid_edit(id, parts, false, cx);
                    } else {
                        self.notify(
                            tr("无法编辑：请检查工作表保护和粘贴范围，不能跨表或超出当前行列"),
                            cx,
                        );
                    }
                }
            }
            Cancel if s.structured.draft.is_some() => s.end_cell(),
            Cancel | Deselect if s.structured.grid.anchor.is_some() => {
                s.structured.grid.anchor = None;
                s.structured.grid.stats = None;
            }
            _ => return false,
        }
        w.notify_text_input_changed(&self.focus);
        cx.notify();
        true
    }
    fn clear_grid(&mut self, id: TabId, cx: &mut Context<Self>) {
        let s = tab_mut(cx, id).text_mut().unwrap();
        if s.protected() {
            self.notify(tr("请在同一张未保护的工作表内编辑"), cx);
            return;
        }
        s.end_cell();
        let parts = s.clear_parts(&s.file.borrow());
        text_editor::grid_edit(id, parts, false, cx);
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
        if key == "space" && (ctrl || shift) && s.structured.draft.is_none() {
            s.choose(
                s.structured.cell,
                if ctrl { Kind::Cols } else { Kind::Rows },
                false,
            );
            cx.notify();
            return true;
        }
        if ctrl && !matches!(key, "home" | "end" | "left" | "right" | "up" | "down") {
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
        } else if matches!(key, "delete" | "backspace") && s.structured.draft.is_none() {
            self.clear_grid(id, cx);
        } else if key == "f2" && s.protected() {
            self.notify(tr("请在同一张未保护的工作表内编辑"), cx);
        } else if key == "enter"
            && (k.modifiers.alt || shift && s.file.borrow().preview.table.is_some())
            && !s.protected()
        {
            s.start_cell(false);
            input(id, None, "\n", false, None, cx);
        } else if (key == "f2" || key == "enter" && s.file.borrow().preview.table.is_some())
            && s.structured.draft.is_none()
            && !s.protected()
        {
            s.start_cell(false);
        } else if matches!(key, "tab" | "enter" | "up" | "down")
            || s.structured.draft.is_none()
                && matches!(
                    key,
                    "left" | "right" | "home" | "end" | "pageup" | "pagedown"
                )
        {
            let (mut i, mut j) = s.structured.cell;
            let sheet = bounds(&s.file.borrow(), i);
            let n = sheet.right + 1;
            let page =
                (f32::from(s.flow.list.viewport_bounds().size.height) / 36.).max(1.) as usize;
            match key {
                "home" if ctrl => {
                    i = sheet.top;
                    j = 0;
                }
                "end" if ctrl => {
                    i = sheet.bottom;
                    j = n - 1;
                }
                "up" if ctrl => i = sheet.top,
                "down" if ctrl => i = sheet.bottom,
                "left" if ctrl => j = 0,
                "right" if ctrl => j = n - 1,
                "enter" if shift => i = i.saturating_sub(1),
                "tab" if shift && j == 0 && i > sheet.top => {
                    j = n - 1;
                    i -= 1
                }
                "tab" if shift => j = j.saturating_sub(1),
                "tab" if j + 1 == n && i < sheet.bottom => {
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
                i = s
                    .grid_row_number(to.min(s.matching_body().len().saturating_sub(1)))
                    .unwrap_or(row);
            }
            s.choose(
                sheet.clamp((i, j)),
                Kind::Cells,
                shift && !matches!(key, "enter" | "tab"),
            );
            s.flow.reveal = true;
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

fn csv_options(id: TabId, s: &TextSession, table: &Table, cx: &Context<WorkspaceWindow>) -> Div {
    let t = theme(cx);
    let open = s.structured.grid.options || !s.flow.query.is_empty();
    if !open && table.warning.is_none() {
        return div();
    }
    let mut bar = strip("grid-options", t);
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
            // 筛选没有可见记录时，不能删除上一次选中的隐藏行。
            if s.protected() {
                return;
            }
            let pos = if rows { i } else { j } + usize::from(after);
            let parts = if rows {
                t.row_change(f.buf.text(), pos, delete)
            } else {
                t.col_change(f.buf.text(), pos, delete)
            };
            drop(f);
            s.structured.grid.anchor = None;
            if rows {
                s.structured.cell.0 = pos
            } else {
                s.structured.cell.1 = pos
            }
            text_editor::grid_edit(id, parts, false, cx);
        }));
    }
    let mut controls = col()
        .w_full()
        .flex_none()
        .when(s.structured.grid.options || !s.flow.query.is_empty(), |d| {
            d.child(bar)
        });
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

#[cfg(all(test, windows))]
mod native;
