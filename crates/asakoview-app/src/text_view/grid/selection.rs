//! 选区永远是两个逻辑坐标，不是两段源码之间的连续字符串。
//! 工作簿用全局行号定位，列号是当前 Sheet.cols 下标；CSV 的行号指逻辑记录。
use super::*;
use asakoview_text::delimited::Parts;
use std::borrow::Cow;

pub(super) type Cell = (usize, usize);
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Cells,
    Rows,
    Cols,
    All,
}

#[derive(Default)]
pub struct State {
    pub anchor: Option<Cell>,
    pub(super) kind: Kind,
    pub(super) fraction: f32,
    pub(super) options: bool,
    /// 仅按需计算，绝不在拖动、平移、重绘时重复扫描选区。
    pub stats: Option<String>,
    pub(super) wrap: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rect {
    pub top: usize,
    pub left: usize,
    pub bottom: usize,
    pub right: usize,
}
impl Rect {
    pub fn contains(self, (i, j): Cell) -> bool {
        (self.top..=self.bottom).contains(&i) && (self.left..=self.right).contains(&j)
    }
    pub fn single(self) -> bool {
        self.top == self.bottom && self.left == self.right
    }
    pub fn clamp(self, (i, j): Cell) -> Cell {
        (
            i.clamp(self.top, self.bottom),
            j.clamp(self.left, self.right),
        )
    }
}

/// 对 CSV 复用已有稀疏索引，对 XLSX 复用工作簿的定长行列映射。
pub(super) fn bounds(f: &TextFile, row: usize) -> Rect {
    if let Some(t) = &f.preview.table {
        Rect {
            top: 0,
            left: 0,
            bottom: t.rows.len().saturating_sub(1),
            right: t.columns.saturating_sub(1),
        }
    } else {
        let Some(sheet) = f.office.as_ref().and_then(|book| book.sheet(row)) else {
            return Rect {
                top: 0,
                left: 0,
                bottom: 0,
                right: 0,
            };
        };
        Rect {
            top: sheet.start,
            left: 0,
            bottom: sheet.start + sheet.rows.len().saturating_sub(1),
            right: sheet.cols.len().saturating_sub(1),
        }
    }
}

pub(crate) fn span(f: &TextFile, (i, j): Cell) -> Range<usize> {
    if let Some(t) = &f.preview.table {
        if i >= t.rows.len() {
            return 0..0;
        }
        t.cell(f.buf.text(), i, j)
    } else {
        office::cell(&f.buf, i, j).unwrap_or_default()
    }
}

pub(crate) fn value(f: &TextFile, at: Cell) -> Cow<'_, str> {
    let v = &f.buf.text()[span(f, at)];
    if f.preview.table.is_some() {
        Table::value(v)
    } else {
        Cow::Borrowed(v)
    }
}

pub(super) fn label(f: &TextFile, (i, j): Cell) -> String {
    if let Some(sheet) = f.office.as_ref().and_then(|book| book.sheet(i)) {
        match (
            sheet.cols.get(j),
            sheet.rows.get(i.saturating_sub(sheet.start)),
        ) {
            (Some(&col), Some(row)) => format!("{}{}", column(col), row),
            _ => address((i, j)),
        }
    } else {
        address((i, j))
    }
}

impl TextSession {
    pub(crate) fn rectangle(&self, f: &TextFile) -> Rect {
        let head = self.structured.cell;
        let sheet = bounds(f, head.0);
        let g = &self.structured.grid;
        let (a, b) = sheet.clamp(g.anchor.unwrap_or(head));
        let mut r = Rect {
            top: a.min(head.0),
            bottom: a.max(head.0),
            left: b.min(head.1),
            right: b.max(head.1),
        };
        if g.anchor.is_some() {
            if matches!(g.kind, Kind::Rows | Kind::All) {
                r.left = 0;
                r.right = sheet.right;
            }
            if matches!(g.kind, Kind::Cols | Kind::All) {
                r.top = sheet.top;
                r.bottom = sheet.bottom;
            }
        }
        r
    }
    pub(super) fn choose(&mut self, at: Cell, kind: Kind, extend: bool) {
        self.end_cell();
        let f = self.file.borrow();
        let sheet = bounds(&f, at.0);
        let mut at = sheet.clamp(at);
        // 列头不是第 1 条记录；筛选时必须把焦点放在可见行，不能写进隐藏记录。
        if self.structured.filtered
            && (!self.structured.header || at.0 != 0 || kind == Kind::Cols || kind == Kind::All)
            && self.structured.matched_rows.binary_search(&at.0).is_err()
        {
            let Some(row) = self.grid_row_number(0) else {
                return;
            };
            at.0 = row;
        }
        let old = self.structured.cell;
        let g = &mut self.structured.grid;
        g.anchor = if extend && sheet.contains(old) {
            Some(g.anchor.unwrap_or(old))
        } else if kind != Kind::Cells {
            Some(at)
        } else {
            None
        };
        g.kind = kind;
        g.stats = None;
        self.structured.cell_focus = kind == Kind::Cells;
        self.structured.cell = at;
        self.flow.move_to(span(&f, at).start, false);
        self.flow.reveal = false;
    }
    pub(super) fn protected(&self) -> bool {
        if self.structured.filtered
            && !(self.structured.header && self.structured.cell.0 == 0)
            && self
                .structured
                .matched_rows
                .binary_search(&self.structured.cell.0)
                .is_err()
        {
            return true;
        }
        self.file
            .borrow()
            .office
            .as_ref()
            .and_then(|book| book.sheet(self.structured.cell.0))
            .is_some_and(|s| s.protected())
    }
    /// 冻结首行不是过滤数据的一部分；只有明确选到它时才包含它。
    fn selected_rows(&self, r: Rect) -> impl Iterator<Item = usize> + '_ {
        (r.top..=r.bottom).filter(|&i| {
            !self.structured.filtered
                || (self.structured.header && i == 0 && self.structured.cell.0 == 0)
                || self.structured.matched_rows.binary_search(&i).is_ok()
        })
    }

    /// 使用可被 Excel 识别的 TSV，格内换行、引号和 Tab 不得变成新行或新列。
    /// 按行扫描一次，不能对整行的每一格都从 A 列开始查找。
    pub fn grid_text(&self, f: &TextFile) -> Option<String> {
        let r = self.rectangle(f);
        // 不规则 CSV 可能只有一条超宽记录。不能把几 KB 的源数据膨胀成数 GB 剪贴板。
        if (r.right - r.left + 1).saturating_mul(r.bottom - r.top + 1) > 16_000_000
            && (r.right - r.left + 1).saturating_mul(self.selected_rows(r).count()) > 16_000_000
        {
            return None;
        }
        let text = f.buf.text();
        let mut out = String::new();
        for (k, i) in self.selected_rows(r).enumerate() {
            if k > 0 {
                out.push('\n');
            }
            let mut append = |j: usize, v: &str| {
                if j > 0 {
                    out.push('\t');
                }
                // 单列最后一个空值必须显式编码，否则会被当成行终止符吞掉。
                if (v.is_empty() && r.left == r.right)
                    || v.contains(['\t', '\n', '\r', '"', ',', ';', '|'])
                {
                    out.push('"');
                    out.push_str(&v.replace('"', "\"\""));
                    out.push('"');
                } else {
                    out.push_str(v);
                }
            };
            if let Some(t) = &f.preview.table {
                let mut fields = t.fields(text, i, r.left);
                for j in 0..=r.right - r.left {
                    let v = fields
                        .next()
                        .map_or(Cow::Borrowed(""), |s| Table::value(&text[s]));
                    append(j, &v);
                }
            } else {
                let line = f.buf.line(i).unwrap();
                for (j, v) in line
                    .split('\t')
                    .skip(r.left)
                    .take(r.right - r.left + 1)
                    .enumerate()
                {
                    if v.contains(['⏎', '⇥']) {
                        append(j, &v.replace('⏎', "\n").replace('⇥', "\t"));
                    } else {
                        append(j, v);
                    }
                }
            }
        }
        Some(out)
    }

    /// 统计直接读取原值：公式、空白和文字不当作零，不修改工作表或尝试重算公式。
    pub(super) fn statistics(&self, f: &TextFile) -> String {
        let r = self.rectangle(f);
        let mut count = 0;
        let mut sum = 0.0_f64;
        let mut add = |v: &str| {
            if let Ok(n) = v.trim().parse::<f64>()
                && n.is_finite()
            {
                count += 1;
                sum += n;
            }
        };
        for i in self.selected_rows(r) {
            let width = r.right - r.left + 1;
            if let Some(t) = &f.preview.table {
                let text = f.buf.text();
                for field in t.fields(text, i, r.left).take(width) {
                    add(&Table::value(&text[field]));
                }
            } else {
                let line = f.buf.line(i).unwrap();
                for v in line.split('\t').skip(r.left).take(width) {
                    add(v);
                }
            }
        }
        if count == 0 {
            return tr("选区中没有数值").into();
        }
        let number = |v: f64| {
            if v.abs() >= 1e12 || v != 0. && v.abs() < 1e-6 {
                format!("{v:.6e}")
            } else {
                format!("{v:.8}")
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_owned()
            }
        };
        trf!(
            "数值 {}　求和 {}　平均 {}",
            count,
            number(sum),
            number(sum / f64::from(count))
        )
    }
    /// 每个实际变化的行只生成一个替换片段；空白、过滤掉的记录不扩列、不改引号。
    pub(super) fn clear_parts(&self, f: &TextFile) -> Parts {
        let r = self.rectangle(f);
        let text = f.buf.text();
        let mut parts = vec![];
        for i in self.selected_rows(r) {
            let (range, empty) = if let Some(t) = &f.preview.table {
                let n = t.rows[i].columns.min(r.right + 1).saturating_sub(r.left);
                if n == 0 {
                    continue;
                }
                let mut fields = t.fields(text, i, r.left).take(n);
                let first = fields.next().unwrap();
                let mut range = first.clone();
                let mut empty = t.edit(text, i, r.left, "").1;
                for field in fields {
                    empty.push(t.sep as char);
                    if text[field.clone()].starts_with('"') {
                        empty.push_str("\"\"");
                    }
                    range.end = field.end;
                }
                (range, empty)
            } else {
                let start = span(f, (i, r.left)).start;
                let end = span(f, (i, r.right)).end;
                if end - start == r.right - r.left {
                    continue;
                }
                (start..end, "\t".repeat(r.right - r.left))
            };
            if text[range.clone()] != empty {
                parts.push((range, empty));
            }
        }
        parts
    }
    /// 粘贴自选区左上角开始。工作簿没有行列扩展语义，先检查整块再写，
    /// 禁止数组后半截溢出到下一张工作表。CSV 仍允许增加记录和列。
    pub(super) fn paste_parts(&self, f: &TextFile, clip: &str) -> Option<Parts> {
        let r = self.rectangle(f);
        let i = self.selected_rows(r).next()?;
        let j = r.left;
        if let Some(t) = &f.preview.table {
            let parts = t.paste_visible(
                f.buf.text(),
                i,
                j,
                clip,
                self.structured
                    .filtered
                    .then_some(&self.structured.matched_rows),
            );
            return (!parts.is_empty()).then_some(parts);
        }
        let sheet = bounds(f, i);
        let table = Table::parse(clip, b'\t');
        if i + table.rows.len() > sheet.bottom + 1 || j + table.columns > sheet.right + 1 {
            return None;
        }
        // 孤立的 XFD/末行会在屏幕上紧接普通区域，却不是真的相邻。
        // 不允许矩形粘贴无声地跨越被压缩的大段空白。
        let sh = f.office.as_ref()?.sheet(i)?;
        let row = i - sh.start;
        if sh.rows[row + table.rows.len() - 1] - sh.rows[row] + 1 != table.rows.len()
            || sh.cols[j + table.columns - 1] - sh.cols[j] + 1 != table.columns
        {
            return None;
        }
        let mut out = Vec::with_capacity(table.rows.len());
        for (k, row) in table.rows.iter().enumerate() {
            let start = span(f, (i + k, j)).start;
            let end = span(f, (i + k, j + row.columns - 1)).end;
            let mut s = String::new();
            for (n, field) in table.fields(clip, k, 0).enumerate() {
                if n > 0 {
                    s.push('\t');
                }
                let v = Table::value(&clip[field]);
                if v.contains(['\r', '\n', '\t']) {
                    s.push_str(&sheet_value(&v));
                } else {
                    s.push_str(&v);
                }
            }
            out.push((start..end, s));
        }
        Some(out)
    }
}

pub(super) fn sheet_value(v: &str) -> String {
    v.replace("\r\n", "\n")
        .replace(['\r', '\n'], "⏎")
        .replace('\t', "⇥")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    fn csv(data: &str) -> TextSession {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("表.csv");
        std::fs::write(&file, data).unwrap();
        let f = TextFile::load(Some(file)).unwrap();
        TextSession::new(Rc::new(RefCell::new(f)), &AppConfig::default(), false)
    }
    #[test]
    fn find_empty_grid_bounds_and_missing_sheet() {
        let s = csv("");
        let mut f = s.file.borrow_mut();
        assert_eq!(bounds(&f, 0).clamp((99, 99)), (0, 0));
        f.preview.table = None;
        assert_eq!(bounds(&f, usize::MAX).clamp((99, 99)), (0, 0));
        assert_eq!(span(&f, (0, 0)), 0..0);
    }
    #[test]
    fn filtered_selection_never_writes_hidden_records() {
        let input = "id,名称,余量\n1,\"青,瓷\",4\n2,空白,123\n3,\"新\n品\",8\n4,保留,0";
        let mut s = csv(input);
        s.structured.matched_rows = vec![1, 3];
        s.structured.filtered = true;
        s.choose((0, 1), Kind::Cols, false);
        assert_eq!(s.structured.cell, (1, 1));
        assert_eq!(s.selected(), "\"青,瓷\"\n\"新\n品\"");
        s.choose((3, 2), Kind::Cells, true);
        let f = s.file.borrow();
        let mut b = TextBuffer::new(input);
        assert!(b.replace_parts(&s.clear_parts(&f)));
        assert_eq!(
            b.text(),
            "id,名称,余量\n1,\"\",\n2,空白,123\n3,\"\",\n4,保留,0"
        );
        assert!(b.undo());
        assert!(b.replace_parts(&s.paste_parts(&f, "a\t2\t3\nb\t8\t9").unwrap()));
        assert_eq!(
            b.text(),
            "id,名称,余量\n1,\"a\",2,3\n2,空白,123\n3,\"b\",8,9\n4,保留,0"
        );
        assert_eq!(
            s.statistics(&f),
            trf!("数值 {}　求和 {}　平均 {}", 2, 12, 6)
        );
    }

    #[test]
    fn blank_last_cell_survives_copy_and_sparse_clip_is_bounded() {
        let mut s = csv("x,a\n,b");
        s.choose((0, 0), Kind::Cols, false);
        let clip = s.selected();
        assert_eq!(clip, "x\n\"\"");
        s.choose((0, 1), Kind::Cells, false);
        let mut b = TextBuffer::new("x,a\n,b");
        assert!(b.replace_parts(&s.paste_parts(&s.file.borrow(), &clip).unwrap()));
        assert_eq!(b.text(), "x,x\n,");
        let mut s = csv(&["a,b\n".repeat(5000), "c,".repeat(5000)].concat());
        s.choose((0, 0), Kind::All, false);
        assert!(s.grid_text(&s.file.borrow()).is_none());
    }

    #[test]
    fn paste_quoted_excel_fields_without_changing_workbook_shape() {
        let file = TextFile::draft("新建.xlsx".into()).unwrap();
        let mut s = TextSession::new(Rc::new(RefCell::new(file)), &AppConfig::default(), false);
        s.choose((1, 1), Kind::Cells, false);
        let f = s.file.borrow();
        let parts = s
            .paste_parts(&f, "\"甲\r\n乙\"\t=SUM(A1:A3)\r\n\"a\tb\"\t42\r\n")
            .unwrap();
        let mut b = TextBuffer::new(f.buf.text());
        assert!(b.replace_parts(&parts));
        assert!(b.line(1).unwrap().starts_with("\t甲⏎乙\t=SUM(A1:A3)\t"));
        assert!(b.line(2).unwrap().starts_with("\ta⇥b\t42\t"));
        assert_eq!(b.line_count(), f.buf.line_count());
        assert!(b.undo());
        assert_eq!(b.text(), f.buf.text());
        drop(f);
        s.choose((255, 25), Kind::Cells, false);
        assert!(s.paste_parts(&s.file.borrow(), "1\t2").is_none());
        assert!(s.paste_parts(&s.file.borrow(), "1\n2").is_none());
    }
}
