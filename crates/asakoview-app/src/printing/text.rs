//! 文本直接在打印 DC 上测量和绘制，不截取窗口里的虚拟列表。
//! 打印用固定的纸面字号，忽略深色模式、横向滚动、折叠和屏幕缩放。
use super::native::{Paper, check};
use crate::tr;
use anyhow::{Result, ensure};
use asakoview_text::{Block, BlockKind, MarkdownDoc, markdown::Inline};
use std::fmt::Write;
use windows_sys::Win32::{Foundation::SIZE, Graphics::Gdi::*};

/// 阅读态投影 Markdown 正文，源码态则直接打印编辑缓冲区。保留编号、代码、
/// 表格数据和图片替代文字，不在打印过程中加载外链或执行 HTML。
pub(super) fn markdown(source: &str) -> Result<String> {
    fn inlines(out: &mut String, spans: &[Inline]) {
        for s in spans {
            if !s.style.hidden && !s.style.marker {
                out.push_str(&s.text);
            }
        }
    }
    fn blocks(out: &mut String, list: &[Block], source: &str) {
        use BlockKind::*;
        for b in list {
            match &b.kind {
                HiddenDefinition | HiddenComment | Frontmatter { .. } => continue,
                Heading { content, .. } | Paragraph(content) => inlines(out, content),
                LiteralLine => out.push_str(&source[b.source_range.clone()]),
                CodeBlock { code, .. } | HtmlBlock(code) => out.push_str(code),
                DisplayMath(math) => out.push_str(&math.body),
                Rule => out.push_str("──────────"),
                Image { alt, .. } => out.push_str(alt),
                Details {
                    summary,
                    blocks: nested,
                    ..
                } => {
                    inlines(out, summary);
                    out.push('\n');
                    blocks(out, nested, source);
                }
                Footnote {
                    label,
                    blocks: nested,
                } => {
                    let _ = write!(out, "[{label}] ");
                    blocks(out, nested, source);
                }
                HtmlGroup { blocks: nested } | BlockQuote { blocks: nested, .. } => {
                    blocks(out, nested, source);
                }
                List { start, items } => {
                    for (n, item) in items.iter().enumerate() {
                        if let Some(first) = start {
                            let _ = write!(out, "{}. ", first.saturating_add(n as u64));
                        } else if let Some(task) = &item.task {
                            out.push_str(if task.checked { "[x] " } else { "[ ] " });
                        } else {
                            out.push_str("• ");
                        }
                        blocks(out, &item.blocks, source);
                    }
                }
                Table { rows, .. } => {
                    for row in rows {
                        for (i, cell) in row.iter().enumerate() {
                            if i > 0 {
                                out.push_str("  |  ");
                            }
                            inlines(out, cell);
                        }
                        out.push('\n');
                    }
                }
            }
            if !out.ends_with('\n') {
                out.push('\n');
            }
        }
    }
    let mut out = String::new();
    blocks(&mut out, &MarkdownDoc::parse(source).blocks, source);
    ensure!(!out.trim().is_empty(), tr("没有可打印的文字。"));
    Ok(out)
}

struct Font {
    dc: HDC,
    font: HFONT,
    old: HGDIOBJ,
}
impl Drop for Font {
    fn drop(&mut self) {
        // GDI 仍选用对象时 DeleteObject 会失败，必须先恢复原字体。
        unsafe {
            if !self.old.is_null() {
                SelectObject(self.dc, self.old);
            }
            DeleteObject(self.font);
        }
    }
}

/// nFit 是 UTF-16 码元数。避免在代理项中间断行；英文优先退回最近的词界，
/// 无空格的中日韩与长 URL 仍能自动折行。窄纸至少消费一个完整字符。
fn wrap(line: &[u16], fit: usize) -> usize {
    if fit >= line.len() {
        return line.len();
    }
    let mut n = fit;
    if (0xdc00..=0xdfff).contains(&line[n]) {
        n = n.saturating_sub(1);
    }
    if n == 0 {
        return if (0xd800..=0xdbff).contains(&line[0]) {
            2
        } else {
            1
        };
    }
    if line[n] < 128
        && line[n - 1] < 128
        && let Some(space) = line[..n].iter().rposition(|c| *c == 32)
        && space >= n / 2
    {
        return space + 1;
    }
    n
}

pub(super) fn draw(paper: &Paper, body: &str) -> Result<()> {
    let dc = paper.dc;
    let (x, y) = (paper.dpi_x / 2, paper.dpi_y / 2);
    let width = paper.width - 2 * x;
    let invalid = tr("无法获取打印机或纸张尺寸，请检查打印机设置。");
    // 11 磅，负高度指定字符主体而不是包含内空的行框。整份作业只创建一次字体。
    let face = windows_sys::w!("Microsoft YaHei UI");
    let handle = unsafe {
        CreateFontW(
            -(paper.dpi_y * 11 / 72),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.into(),
            0,
            0,
            0,
            0,
            face,
        )
    };
    ensure!(!handle.is_null(), std::io::Error::last_os_error());
    let font = Font {
        dc,
        font: handle,
        old: unsafe { SelectObject(dc, handle) },
    };
    ensure!(!font.old.is_null(), std::io::Error::last_os_error());
    let mut metrics = TEXTMETRICW::default();
    check(unsafe { GetTextMetricsW(dc, &mut metrics) })?;
    let step = metrics.tmHeight + paper.dpi_y / 24;
    ensure!(
        step > 0 && width > 0 && paper.height - 2 * y >= step,
        invalid
    );

    // 只转码当前逻辑行，不为整本电子书额外复制一份 UTF-16。超长行的单次
    // 度量也有上限，避免每次换行都重复测量余下的全部字符。
    let mut row = Vec::new();
    let mut top = y;
    paper.begin()?;
    for line in body.lines() {
        row.clear();
        for segment in line.split_inclusive('\t') {
            row.extend(segment.trim_end_matches('\t').encode_utf16());
            if segment.ends_with('\t') {
                row.resize(row.len() + 4 - row.len() % 4, 32);
            }
        }
        let mut rest = row.as_slice();
        loop {
            if top + step > paper.height - y {
                paper.end()?;
                paper.begin()?;
                top = y;
            }
            if !rest.is_empty() {
                let mut fit = 0;
                let mut size = SIZE::default();
                unsafe {
                    check(GetTextExtentExPointW(
                        dc,
                        rest.as_ptr(),
                        rest.len().min(4096) as i32,
                        width,
                        &mut fit,
                        std::ptr::null_mut(),
                        &mut size,
                    ))?;
                    let n = wrap(rest, fit as usize);
                    check(TextOutW(dc, x, top, rest.as_ptr(), n as i32))?;
                    rest = &rest[n..];
                }
            }
            top += step;
            if rest.is_empty() {
                break;
            }
        }
    }
    paper.end()
}

#[test]
fn text_projection_and_utf16_boundaries() {
    let body = markdown("# 标题\n\n* **One**\n* [x] [Two](https://example.org)\n\n```\n1 < 2\n```")
        .unwrap();
    assert!(body.contains("标题\n• One\n[x] Two\n") && body.contains("1 < 2"));
    assert!(!body.contains("example.org"));
    let line: Vec<u16> = "甲📚乙".encode_utf16().collect();
    assert_eq!(wrap(&line, 2), 1);
    assert_eq!(wrap(&line[1..], 1), 2);
    assert_eq!(wrap(&line, 0), 1);
}
