//! 表格与 Word 共用编辑器的 Hit、IME 和撤销，不另做一套隐藏输入框。
//! 工作表只布局可见行和当前一屏列，稀疏表的标题显示真实列号。
use super::*;
use asakoview_office::{OfficeFile, Paragraph, Sheet, column};
use asakoview_text::TextBuffer;

fn position(b: &TextBuffer, n: usize) -> (usize, usize) {
    let text = b.text();
    let end = text.floor_char_boundary(n.min(text.len()));
    let i = b.line_of(end);
    let start = b.line_start(i).unwrap_or(0).min(end);
    let j = text[start..end].matches('\t').count();
    (i, j)
}
fn cell(b: &TextBuffer, i: usize, col: usize) -> Option<Range<usize>> {
    let line = b.line(i)?;
    let mut start = b.line_start(i)?;
    for (j, value) in line.split('\t').enumerate() {
        if col == j {
            return Some(start..start + value.len());
        }
        start += value.len() + 1;
    }
    None
}

/// Tab 横移、Enter 纵移，Shift 反向。跳到目标格时全选内容，方便连续录入。
pub fn advance(b: &TextBuffer, head: usize, key: &str, back: bool) -> Option<Range<usize>> {
    let (i, j) = position(b, head);
    let d = if back { -1 } else { 1 };
    if key == "enter" {
        cell(b, i.checked_add_signed(d)?, j)
    } else if let Some(j) = j.checked_add_signed(d)
        && let Some(r) = cell(b, i, j)
    {
        Some(r)
    } else {
        let i = i.checked_add_signed(d)?;
        cell(
            b,
            i,
            if back {
                b.line(i)?.matches('\t').count()
            } else {
                0
            },
        )
    }
}

/// 结构分隔符不属于单元格正文。删除跨格选区时保留分隔符；粘贴矩形数据时
/// 一次替换受影响的行，保留矩形两侧的内容，整个操作可以一次撤销。
pub struct GridChange {
    pub range: Range<usize>,
    pub text: String,
    pub caret: usize,
}
pub fn grid_change(
    book: &OfficeFile,
    b: &TextBuffer,
    r: Range<usize>,
    text: &str,
) -> Option<GridChange> {
    let (i, j) = position(b, r.start);
    let sheet = book.sheet(i)?;
    if sheet.protected() {
        return None;
    }
    let old = b.text().get(r.clone())?;
    if text.contains(['\n', '\r', '\t']) {
        let paste = text.replace("\r\n", "\n").replace('\r', "\n");
        let data = paste.strip_suffix('\n').unwrap_or(&paste);
        let start = b.line_start(i)?;
        let mut result = String::new();
        let mut caret = start;
        let mut last = i;
        for (k, line) in data.split('\n').enumerate() {
            last = i + k;
            if last >= sheet.start + sheet.rows.len() {
                return None;
            }
            // 只拼接未触及的左右两段；不为每个格子分配字符串，也不重扫前面的行。
            let from = cell(b, last, j)?.start;
            let to = cell(b, last, j + line.matches('\t').count())?.end;
            let row = b.line_range(last)?;
            if k != 0 {
                result.push('\n');
            }
            result.push_str(&b.text()[row.start..from]);
            result.push_str(line);
            // 整行是撤销的单位，但插入点应落在矩形右下角，而非最后一列。
            caret = start + result.len();
            result.push_str(&b.text()[to..row.end]);
        }
        return Some(GridChange {
            range: start..b.line_range(last)?.end,
            text: result,
            caret,
        });
    }
    if old.contains(['\n', '\t']) {
        if b.line_of(r.end) >= sheet.start + sheet.rows.len() {
            return None;
        }
        let mut value = text.to_owned();
        value.extend(old.chars().filter(|c| matches!(c, '\n' | '\t')));
        return Some(GridChange {
            caret: r.start + text.len(),
            range: r,
            text: value,
        });
    }
    Some(GridChange {
        caret: r.start + text.len(),
        range: r,
        text: text.to_owned(),
    })
}

const GUTTER: f32 = 54.;

#[test]
fn paste_grid_preserves_neighbors() {
    let (book, empty) = OfficeFile::blank(true).unwrap();
    let mut b = TextBuffer::new(&empty);
    assert!(b.replace(0..0, "日期"));
    let next = advance(&b, 0, "tab", false).unwrap();
    let paste = grid_change(&book, &b, next, "数量\t合计\r\n3\t=B2*4\r\n").unwrap();
    assert!(b.replace(paste.range, &paste.text));
    assert!(b.line(0).unwrap().starts_with("日期\t数量\t合计\t"));
    let c2 = cell(&b, 1, 2).unwrap();
    assert_eq!(paste.caret, c2.end);
    assert_eq!(&b.text()[c2.clone()], "=B2*4");
    assert_eq!(advance(&b, c2.start, "enter", true), cell(&b, 0, 2));
    assert!(grid_change(&book, &b, b.text().len()..b.text().len(), "1\t2").is_none());
    assert!(b.undo());
    assert_eq!(b.text(), format!("日期{empty}"));
}

fn visible(width: f32, em: f32) -> usize {
    ((width - GUTTER) / (em * 8.).max(110.)).floor().max(1.) as usize
}
pub fn follow(s: &mut TextSession, width: f32, em: f32) {
    let file = s.file.borrow();
    let (i, j) = position(&file.buf, s.flow.head);
    if let Some(sheet) = file.office.as_ref().and_then(|b| b.sheet(i)) {
        let n = visible(width, em);
        s.first_col = s.first_col.min(sheet.cols.len().saturating_sub(n));
        if s.flow.reveal {
            s.first_col = s.first_col.min(j).max((j + 1).saturating_sub(n));
        }
    }
}
pub fn status(book: &OfficeFile, b: &TextBuffer, head: usize) -> Option<String> {
    let (i, j) = position(b, head);
    let s = book.sheet(i)?;
    Some(format!(
        "{} · {}{}",
        s.name,
        column(*s.cols.get(j)?),
        s.rows[i - s.start]
    ))
}

impl Painter<'_> {
    pub(super) fn word(&self, para: Option<&Paragraph>, text: &str, start: usize) -> Div {
        let t = self.fmt.t;
        let level = para.map_or(0, |p| p.level);
        let em = self.fmt.size * HEADING_SCALE[level as usize];
        let mut runs = vec![];
        let mut end = 0;
        let mut append = |len, bold, italic| {
            let family = if level > 0 {
                &self.fmt.heading
            } else {
                &self.fmt.reading
            };
            let mut r = run(family, len, t.ink);
            if bold || level > 0 {
                r.font.weight = FontWeight::BOLD;
            }
            if italic {
                r.font.style = gpui::FontStyle::Italic;
            }
            runs.push(r);
        };
        if let Some(p) = para {
            for (range, bold, italic) in &p.runs {
                if range.start >= end && text.get(range.clone()).is_some() {
                    append(range.start - end, false, false);
                    append(range.len(), *bold, *italic);
                    end = range.end;
                }
            }
        }
        append(text.len() - end, false, false);
        col()
            .w_full()
            .pb(px(em * 0.46))
            .when(level > 0, |d| d.pt(px(em * 0.5)))
            .child(self.line(
                text,
                start,
                runs,
                vec![],
                LineStyle {
                    width: self.fmt.width,
                    em,
                    leading: 1.8,
                    wrap: true,
                    align: TextAlign::Left,
                },
            ))
    }

    pub(super) fn grid_row(
        &self,
        s: &TextSession,
        sheet: &Sheet,
        i: usize,
        line: &str,
        start: usize,
    ) -> Div {
        let t = self.fmt.t;
        let em = self.fmt.size;
        let count = visible(self.fmt.width, em).min(sheet.cols.len());
        let first = s.first_col.min(sheet.cols.len() - count);
        let width = ((self.fmt.width - GUTTER) / count as f32).max(12.);
        let row_number = sheet.rows[i - sheet.start];
        let current = (start..=start + line.len()).contains(&self.flow.head);
        let label = |value: String, w: f32| {
            row()
                .flex_none()
                .justify_center()
                .w(px(w))
                .h(px(28.))
                .bg(t.chrome)
                .text_size(ui_size(12.))
                .text_color(t.muted)
                .border_r_1()
                .border_color(t.line)
                .child(value)
        };
        let mut body = col().w_full().flex_none();
        if i == sheet.start {
            body = body
                .when(i != 0, |d| {
                    d.child(
                        row()
                            .h(px(32.))
                            .px_3()
                            .text_size(ui_size(13.))
                            .text_color(t.accent)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(sheet.name.clone())
                            .when(sheet.protected(), |d| d.child(tr(" · 已保护"))),
                    )
                })
                .child(
                    row()
                        .border_b_1()
                        .border_color(t.line)
                        .child(label("".into(), GUTTER))
                        .children(
                            sheet.cols[first..first + count]
                                .iter()
                                .map(|&c| label(column(c), width)),
                        ),
                );
        }
        let mut cells = row()
            .w_full()
            .items_stretch()
            .border_b_1()
            .border_color(t.line)
            .child(
                row()
                    .w(px(GUTTER))
                    .justify_center()
                    .bg(if current { t.soft } else { t.chrome })
                    .text_size(ui_size(12.))
                    .text_color(if current { t.accent } else { t.muted })
                    .child(row_number.to_string()),
            );
        let mut at = start;
        for (j, value) in line.split('\t').enumerate().take(first + count) {
            let from = at;
            at += value.len() + 1;
            if j < first {
                continue;
            }
            let active = (from..at).contains(&self.flow.head);
            let color = if value.starts_with('=') {
                t.accent
            } else {
                t.ink
            };
            let style = LineStyle {
                width: width - 19.,
                em,
                leading: 1.6,
                wrap: true,
                align: TextAlign::Left,
            };
            let geometry = self.flow.geometry.clone();
            cells = cells.child(
                div()
                    .relative()
                    .w(px(width))
                    .flex_none()
                    .overflow_hidden()
                    .px(px(8.))
                    .py(px(5.))
                    .border_l_1()
                    .border_color(t.line)
                    .when(active, |d| {
                        d.bg(mix(t.surface, t.accent, 0.08)).border_color(t.accent)
                    })
                    .child(self.line(
                        value,
                        from,
                        vec![run(&self.fmt.reading, value.len(), color)],
                        vec![],
                        style,
                    ))
                    .child(
                        gpui::canvas(
                            |_, _, _| (),
                            move |b, _, _, _| {
                                // 同一行高度由最高的格子决定，使用布局后的完整矩形。
                                if let Some(hit) =
                                    geometry.borrow_mut().last_mut().filter(|h| h.start == from)
                                {
                                    hit.cell = Some(b);
                                }
                            },
                        )
                        .absolute()
                        .inset_0(),
                    ),
            );
        }
        body.child(cells)
    }
}

/// 固定工具条让滚动数千行后仍能换表、换列。工作表过多时侧栏目录同时提供完整列表。
pub(super) fn controls(
    id: TabId,
    s: &TextSession,
    book: &OfficeFile,
    width: f32,
    em: f32,
    cx: &Context<WorkspaceWindow>,
) -> Div {
    let t = theme(cx);
    let n = visible(width, em);
    let top = s.flow.list.logical_scroll_top().item_ix;
    let active = book.sheet(top).unwrap_or(&book.sheets()[0]);
    let start = s.first_col.min(active.cols.len().saturating_sub(n));
    let last = (start + n).min(active.cols.len());
    let mut bar = row()
        .h(px(36.))
        .w_full()
        .flex_none()
        .gap_1()
        .px_2()
        .border_b_1()
        .border_color(t.line)
        .text_size(ui_size(12.))
        .text_color(t.muted);
    for (back, label) in [(true, tr("前几列")), (false, tr("后几列"))] {
        if n >= active.cols.len() {
            break;
        }
        let can = if back {
            start > 0
        } else {
            last < active.cols.len()
        };
        bar = bar.child(
            row()
                .id(label)
                .child(label)
                .flex_none()
                .px_2()
                .h(px(24.))
                .rounded_md()
                .justify_center()
                .text_size(ui_size(12.))
                .when(!can, |d| d.opacity(0.35))
                .when(can, |d| {
                    d.cursor_pointer()
                        .hover(move |d| d.bg(t.soft))
                        .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            let s = tab_mut(cx, id).text_mut().unwrap();
                            s.first_col = if back { start.saturating_sub(n) } else { last };
                            s.flow.reveal = false;
                            cx.notify();
                        }))
                }),
        );
    }
    bar.child(format!(
        "{} – {}",
        column(active.cols[start]),
        column(active.cols[last - 1])
    ))
    .child(line(t))
    .child(
        row()
            .id("sheets")
            .flex_1()
            .min_w_0()
            .overflow_x_scroll()
            .gap_1()
            .children(book.sheets().iter().map(|sheet| {
                let start = sheet.start;
                row()
                    .id(("sheet", start))
                    .flex_none()
                    .px_3()
                    .h(px(25.))
                    .rounded_md()
                    .cursor_pointer()
                    .when(start == active.start, |d| {
                        d.bg(t.soft)
                            .text_color(t.accent)
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .hover(move |d| d.bg(t.soft))
                    .active(move |s| s.bg(mix(t.line, t.accent, 0.16)))
                    .child(sheet.name.clone())
                    .when(sheet.protected(), |d| d.child(tr(" · 已保护")))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let s = tab_mut(cx, id).text_mut().unwrap();
                        let pos = s.file.borrow().buf.line_start(start).unwrap();
                        s.first_col = 0;
                        s.locate(pos);
                        let file = s.file.clone();
                        s.bind_inline(&file.borrow());
                        cx.notify();
                    }))
            })),
    )
}
