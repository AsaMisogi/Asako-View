//! 表格与 Word 共用编辑器的 Hit、IME 和撤销，不另做一套隐藏输入框。
//! 工作表只布局可见行和当前一屏列，稀疏表的标题显示真实列号。
use super::*;
use asakoview_office::{OfficeFile, Paragraph, column};
use asakoview_text::TextBuffer;

pub(crate) fn position(b: &TextBuffer, n: usize) -> (usize, usize) {
    let text = b.text();
    let end = text.floor_char_boundary(n.min(text.len()));
    let i = b.line_of(end);
    let start = b.line_start(i).unwrap_or(0).min(end);
    let j = text[start..end].matches('\t').count();
    (i, j)
}
pub(super) fn cell(b: &TextBuffer, i: usize, col: usize) -> Option<Range<usize>> {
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

pub fn status(book: &OfficeFile, b: &TextBuffer, head: usize) -> Option<String> {
    let (i, j) = position(b, head);
    let s = book.sheet(i)?;
    Some(format!(
        "{} · {}{}",
        s.name,
        column(*s.cols.get(j)?),
        s.rows.get(i.checked_sub(s.start)?)?
    ))
}

impl Painter<'_> {
    pub(super) fn word(&self, para: Option<&Paragraph>, text: &str, start: usize) -> Div {
        let t = self.fmt.t;
        let level = para.map_or(0, |p| p.level);
        let em = self.fmt.size * HEADING_SCALE[level.min(6) as usize];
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
}
