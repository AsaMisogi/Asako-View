//! 用页面正文中位字号和行距重排。只把至少两行列位置吻合的片段当表格。
use super::*;

pub(super) enum Block {
    Paragraph(String),
    Heading(usize, String),
    Table(Vec<Vec<String>>),
    Image(TextRect),
}
fn join(a: &mut String, b: &str) {
    if a.ends_with('-') && b.starts_with(|c: char| c.is_ascii_lowercase()) {
        a.pop();
    } else if a.ends_with(|c: char| c.is_ascii_graphic())
        && b.starts_with(|c: char| c.is_ascii_alphanumeric())
    {
        a.push(' ');
    }
    a.push_str(b);
}

pub(super) fn reflow(page: &PdfPage<'_>, id: PageId, images: bool) -> Result<Vec<Block>> {
    let probe = probe::scan(page, id)?;
    let mut lines: Vec<_> = probe
        .lines
        .into_iter()
        .map(|l| l.anchor)
        .filter(|a| !a.original.trim().is_empty())
        .collect();
    let mut sizes: Vec<_> = lines
        .iter()
        .map(|a| a.style.size_pt)
        .filter(|v| *v > 0.)
        .collect();
    sizes.sort_by(f32::total_cmp);
    let em = sizes
        .get(sizes.len().saturating_sub(1) / 2)
        .copied()
        .unwrap_or(12.) as f64;
    lines.sort_by(|a, b| a.rect.y.total_cmp(&b.rect.y));
    let mut rows: Vec<Vec<ObjectAnchor>> = vec![];
    for line in lines {
        if let Some(row) = rows.last_mut()
            && (line.rect.y - row[0].rect.y).abs() < 0.35 * em
        {
            row.push(line);
        } else {
            rows.push(vec![line]);
        }
    }
    for row in &mut rows {
        row.sort_by(|a, b| a.rect.x.total_cmp(&b.rect.x));
    }
    let mut blocks = vec![];
    let mut last: Option<TextRect> = None;
    let mut i = 0;
    while i < rows.len() {
        let row = &rows[i];
        let mut end = i + 1;
        while row.len() > 1
            && end < rows.len()
            && rows[end].len() == row.len()
            && rows[end][0].rect.y - rows[end - 1][0].rect.y < em * 3.
            && row
                .iter()
                .zip(&rows[end])
                .all(|(a, b)| (a.rect.x - b.rect.x).abs() < em)
        {
            end += 1;
        }
        if end > i + 1 {
            let table = rows[i..end]
                .iter()
                .map(|r| r.iter().map(|a| a.original.trim().to_owned()).collect())
                .collect();
            blocks.push(Block::Table(table));
            last = None;
        } else {
            for a in row {
                let t = a.original.trim();
                let r = a.rect;
                let ratio = f64::from(a.style.size_pt) / em;
                let heading = if ratio >= 1.75 {
                    1
                } else if ratio >= 1.4 {
                    2
                } else if ratio >= 1.18 || (a.style.bold && ratio > 1.05) {
                    3
                } else {
                    0
                };
                if heading > 0 && t.chars().count() <= 100 {
                    blocks.push(Block::Heading(heading, t.to_owned()));
                } else if let Some(prev) = last
                    && r.y > prev.y
                    && r.y - prev.y - prev.height < em * 0.85
                    && (r.x - prev.x).abs() < em * 1.5
                    && let Some(Block::Paragraph(text)) = blocks.last_mut()
                {
                    join(text, t);
                } else {
                    blocks.push(Block::Paragraph(t.to_owned()));
                }
                last = Some(r);
            }
        }
        i = end;
    }
    if images {
        let (w, h) = (page.width().value as f64, page.height().value as f64);
        if blocks.is_empty() {
            // 扫描页、矢量图和拼接图按最终可见结果输出，不虚构 OCR 文本。
            blocks.push(Block::Image(TextRect {
                x: 0.,
                y: 0.,
                width: w,
                height: h,
            }));
        } else {
            for r in probe.images {
                let x = r.x.max(0.);
                let y = r.y.max(0.);
                let width = (r.x + r.width).min(w) - x;
                let height = (r.y + r.height).min(h) - y;
                if width >= 4. && height >= 4. {
                    blocks.push(Block::Image(TextRect {
                        x,
                        y,
                        width,
                        height,
                    }));
                }
            }
        }
    }
    Ok(blocks)
}

fn escape(t: &str) -> String {
    let mut s = String::new();
    for c in t.chars() {
        match c {
            '<' => s.push_str("&lt;"),
            '>' => s.push_str("&gt;"),
            '&' => s.push_str("&amp;"),
            '\\' | '[' | ']' | '*' | '_' | '#' | '~' | '|' | '\x60' | '!' => {
                s.push('\\');
                s.push(c)
            }
            _ => s.push(c),
        }
    }
    s
}
pub(super) fn markdown(out: &mut File, block: &Block) -> Result<()> {
    match block {
        Block::Heading(n, s) => writeln!(out, "{} {}\n", "#".repeat(*n), escape(s))?,
        Block::Paragraph(s) => writeln!(out, "{}\n", escape(s))?,
        Block::Table(rows) => {
            for (i, row) in rows.iter().enumerate() {
                writeln!(
                    out,
                    "| {} |",
                    row.iter()
                        .map(|v| escape(v))
                        .collect::<Vec<_>>()
                        .join(" | ")
                )?;
                if i == 0 {
                    writeln!(out, "|{}", " --- |".repeat(row.len()))?
                }
            }
            writeln!(out)?;
        }
        Block::Image(_) => unreachable!(),
    }
    Ok(())
}
