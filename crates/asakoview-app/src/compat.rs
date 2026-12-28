//! 陌生格式只是没有默认阅读器，并不等于禁止打开。此路径不更改系统关联、也不执行文件。
use super::*;
use std::io::Read;

/// 后台检查容器签名；图片后缀仅在首次打开时检查，文件夹内翻图仍走图片管线。
pub fn detect(path: &Path) -> Option<DocumentKind> {
    let declared = DocumentKind::from_path(path);
    let mut head = [0u8; 4096];
    if let Ok(mut file) = std::fs::File::open(path)
        && let Ok(n) = file.read(&mut head)
    {
        let head = &head[..n];
        if head.starts_with(b"%PDF-") && declared != Some(DocumentKind::Image) {
            return Some(DocumentKind::Pdf);
        }
        if (head.starts_with(b"PK\x03\x04") || head.starts_with(b"\xd0\xcf\x11\xe0"))
            && let Some(format) = asakoview_office::presentation::probe(path)
            && (format != asakoview_office::presentation::Format::Protected
                || !matches!(declared, Some(DocumentKind::Word | DocumentKind::Workbook)))
        {
            return Some(DocumentKind::Presentation);
        }
        if !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
            && asakoview_image::is_picture_header(head)
        {
            return Some(DocumentKind::Image);
        }
    }
    declared
}

/// 自动回退与手动试读分开记录。切语言只重绘提示；诊断保留完整原文（包括路径），
/// 不把容器损坏、PDFium 加载失败和文本解码警告混作同一个问题。
pub struct Fallback {
    kind: DocumentKind,
    error: anyhow::Error,
}

#[derive(Debug)]
pub struct PdfUnavailable;
impl std::fmt::Display for PdfUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PDFium")
    }
}

impl Fallback {
    pub fn new(kind: DocumentKind, error: anyhow::Error) -> Arc<Self> {
        Arc::new(Self { kind, error })
    }
    pub fn hint(&self) -> String {
        let reason = if self.error.is::<PdfUnavailable>() {
            tr("无法加载 PDFium，请检查阅读组件。")
        } else {
            match self.kind {
                DocumentKind::Pdf => tr("无法解析 PDF，请检查文件是否损坏或加密。"),
                DocumentKind::Word | DocumentKind::Workbook => {
                    tr("无法读取 Office 文档，请检查格式、签名或加密状态。")
                }
                _ => tr("原阅读器无法读取此文件。"),
            }
        };
        trf!("原格式打开失败，当前以试读模式显示。{reason}", [reason])
    }
}

/// 固定字节窗口让任意位置都可直接定位，不需要先逐行数完一个几 GB 的文件。
/// 原件始终按字节读取；展示层的替换字符、换行和十六进制不能回写。
const CHUNK: u64 = 64 << 10;
#[derive(Clone, Copy)]
pub struct Block {
    pub page: u64,
    pub count: u64,
    pub binary: bool,
    pub encoding: asakoview_text::TextEncoding,
}

/// 两边使用相同的切分规则，跨页的字符归前一页。只向后读至多一个 UTF-8
/// 字符或一个 UTF-16 低代理项，既不需要回扫全文，也不会把截断当成文件损坏。
fn continuation(bytes: &[u8], enc: asakoview_text::TextEncoding) -> usize {
    use asakoview_text::TextEncoding::*;
    match enc {
        Utf8 | Utf8Bom => bytes
            .iter()
            .take(3)
            .take_while(|b| **b & 0xc0 == 0x80)
            .count(),
        Utf16Le | Utf16Be if bytes.len() >= 2 => {
            let high = bytes[usize::from(enc == Utf16Le)];
            if high & 0xfc == 0xdc { 2 } else { 0 }
        }
        _ => 0,
    }
}

pub fn read_text(
    path: &Path,
    encoding: Option<asakoview_text::TextEncoding>,
    requested: Option<u64>,
) -> anyhow::Result<(asakoview_text::DecodedText, Option<Block>)> {
    read_mode(path, encoding, requested, None)
}
pub fn read_mode(
    path: &Path,
    encoding: Option<asakoview_text::TextEncoding>,
    requested: Option<u64>,
    mode: Option<Block>,
) -> anyhow::Result<(asakoview_text::DecodedText, Option<Block>)> {
    use asakoview_text::TextEncoding::*;
    use std::io::{Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    let count = size.div_ceil(CHUNK).max(1);
    let page = requested.unwrap_or_default().min(count - 1);
    // 先嗅探首段，未知二进制不要先分配整份字节、字符串、行索引再丢掉。
    let mut bytes = Vec::new();
    file.by_ref().take(CHUNK).read_to_end(&mut bytes)?;
    let utf16 = bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]);
    let utf16_be = bytes.starts_with(&[0xfe, 0xff]);
    let mut binary = mode.map_or_else(
        || !utf16 && encoding.is_none() && bytes.contains(&0),
        |m| m.binary,
    );
    // 只允许真正被窗口边界截断的尾序列；中间非法字节和文件末尾损坏仍按原规则处理。
    let mut enc = mode.map(|m| m.encoding).or(encoding).unwrap_or_else(|| {
        if utf16_be {
            Utf16Be
        } else if utf16 {
            Utf16Le
        } else if bytes.starts_with(b"\xef\xbb\xbf") {
            Utf8Bom
        } else if std::str::from_utf8(&bytes)
            .err()
            .is_none_or(|e| size > CHUNK && e.error_len().is_none())
        {
            Utf8
        } else {
            Gb18030
        }
    });
    if !binary && size <= 64 << 20 && requested.is_none() {
        file.by_ref()
            .take(size.saturating_sub(CHUNK))
            .read_to_end(&mut bytes)?;
        let decoded = if let Some(enc) = encoding {
            asakoview_text::decode_with(&bytes, enc)
        } else {
            asakoview_text::decode(&bytes)
        };
        // 压缩单行 JSON 经常在 256 KiB ~ 4 MiB 之间；放宽 JSON 的单行限制，以便正常进入美化阅览与编辑。
        let max_line = if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        {
            4 << 20
        } else {
            256 << 10
        };
        match decoded {
            Ok(doc)
                if !doc.text.split('\n').any(|s| s.len() > max_line)
                    && doc.text.lines().take(1_000_001).count() <= 1_000_000 =>
            {
                return Ok((doc, None));
            }
            Err(error) if encoding.is_some() => return Err(error),
            Err(_) => binary = true,
            Ok(doc) => enc = doc.format.encoding,
        }
    }
    let offset = page * CHUNK;
    if page != 0 {
        file.seek(SeekFrom::Start(offset))?;
        bytes.clear();
        file.by_ref().take(CHUNK).read_to_end(&mut bytes)?;
    }
    bytes.truncate(CHUNK as usize);
    let mut doc = if binary {
        use std::fmt::Write;
        let mut text = String::with_capacity(bytes.len() * 5);
        for (i, line) in bytes.chunks(16).enumerate() {
            let _ = write!(text, "{:08X}  ", offset + i as u64 * 16);
            for b in line {
                let _ = write!(text, "{b:02X} ");
            }
            for _ in line.len()..16 {
                text.push_str("   ");
            }
            text.push(' ');
            for &b in line {
                text.push(if (32..=126).contains(&b) {
                    b as char
                } else {
                    '.'
                });
            }
            text.push('\n');
        }
        asakoview_text::DecodedText {
            text,
            format: Default::default(),
        }
    } else {
        // 同一物理边界两面调用相同规则，CRLF、UTF-8 续字节和低代理项一并归前页。
        let mut boundary = |at: u64| -> anyhow::Result<usize> {
            if at == 0 || at >= size {
                return Ok(0);
            }
            let mut buf = [0u8; 6];
            file.seek(SeekFrom::Start(at - 2))?;
            let n = ((size - at).min(4) + 2) as usize;
            file.read_exact(&mut buf[..n])?;
            let tail = &buf[2..n];
            let extra = match enc {
                // UTF-16 必须按完整码元分派，绝不能落入下面的单字节 CRLF 分支。
                Utf16Le | Utf16Be => {
                    let pair = if enc == Utf16Le {
                        [13, 0, 10, 0]
                    } else {
                        [0, 13, 0, 10]
                    };
                    let high = buf[usize::from(enc == Utf16Le)];
                    if buf[..n].starts_with(&pair) {
                        2
                    } else if high & 0xfc == 0xd8 {
                        continuation(tail, enc)
                    } else {
                        0
                    }
                }
                _ if buf[1] == 13 && tail.first() == Some(&10) => 1,
                Big5 | ShiftJis | EucKr => {
                    // 合法双字节串中，最近一个「不能作首字节」的字节之后必为
                    // 字符边界。向前连续数首字节候选，奇数才需要借一个尾字节。
                    // Shift-JIS 半角片假名是单字节，不能按最高位判断。
                    let lead = |b: u8| match enc {
                        ShiftJis => matches!(b, 0x81..=0x9f | 0xe0..=0xfc),
                        _ => matches!(b, 0x81..=0xfe),
                    };
                    let valid_tail = match enc {
                        Big5 => matches!(tail[0], 0x40..=0x7e | 0xa1..=0xfe),
                        ShiftJis => matches!(tail[0], 0x40..=0x7e | 0x80..=0xfc),
                        _ => matches!(tail[0], 0x41..=0x5a | 0x61..=0x7a | 0x81..=0xfe),
                    };
                    if !valid_tail || !lead(buf[1]) {
                        return Ok(0);
                    }
                    let mut pos = at;
                    let mut block = [0u8; 4096];
                    while pos > 0 {
                        let len = pos.min(block.len() as u64) as usize;
                        pos -= len as u64;
                        file.seek(SeekFrom::Start(pos))?;
                        file.read_exact(&mut block[..len])?;
                        if let Some(j) = block[..len].iter().rposition(|&b| !lead(b)) {
                            pos += j as u64 + 1;
                            break;
                        }
                    }
                    ((at - pos) % 2) as usize
                }
                Gb18030 => {
                    // GB 的尾字节也可能是首字节，不能靠高位猜。在最近 ASCII
                    // 同步点后逐个跳过双/四字节字符；纯双字节连续区按奇偶定位。
                    // 只保存固定窗口，超长无换行的旧编码文本也不能在此分配整段前缀。
                    let mut pos = at;
                    let mut block = [0u8; 4096];
                    while pos > 0 {
                        let len = pos.min(block.len() as u64) as usize;
                        pos -= len as u64;
                        file.seek(SeekFrom::Start(pos))?;
                        file.read_exact(&mut block[..len])?;
                        if let Some(j) = block[..len]
                            .iter()
                            .rposition(|b| *b < 0x30 || (0x3a..0x40).contains(b))
                        {
                            pos += j as u64 + 1;
                            break;
                        }
                    }
                    let end = at as usize;
                    let mut i = pos as usize;
                    while i < end {
                        file.seek(SeekFrom::Start(i as u64))?;
                        let n = file.read(&mut block)?;
                        if n < 2 {
                            break;
                        }
                        let base = i;
                        while i < end && i - base + 1 < n {
                            let b = block[i - base];
                            i += if (0x81..=0xfe).contains(&b) {
                                if block[i - base + 1].is_ascii_digit() {
                                    4
                                } else {
                                    2
                                }
                            } else {
                                1
                            };
                        }
                    }
                    i.saturating_sub(end).min(tail.len())
                }
                _ => continuation(tail, enc),
            };
            Ok(extra)
        };
        let begin = boundary(offset)?.min(bytes.len());
        let extra = boundary(offset + CHUNK)?;
        if extra > 0 {
            file.seek(SeekFrom::Start(offset + CHUNK))?;
            file.by_ref().take(extra as u64).read_to_end(&mut bytes)?;
        }
        let bytes = &bytes[begin..];
        asakoview_text::decode_chunk_with(bytes, enc, offset == 0).unwrap_or_else(|_| {
            asakoview_text::DecodedText {
                text: String::from_utf8_lossy(bytes)
                    .replace('\0', "·")
                    .replace("\r\n", "\n")
                    .replace('\r', "\n"),
                format: Default::default(),
            }
        })
    };
    doc.format.lossy = true;
    Ok((
        doc,
        Some(Block {
            page,
            count,
            binary,
            encoding: enc,
        }),
    ))
}

impl WorkspaceWindow {
    fn open_block(&mut self, page: u64, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.nav.reading()
            && let Some(path) = tab(cx, id).path()
            && let Some(mode) = tab(cx, id).text().and_then(|s| s.file.borrow().block)
        {
            self.load_at(
                vec![path],
                None,
                tree::OpenAt::Block(id, Block { page, ..mode }),
                w,
                cx,
            );
        }
    }
    pub fn trial_label(&self, cx: &App) -> Option<&'static str> {
        let entry = tab(cx, self.nav.reading()?);
        if entry.picture().is_some_and(|p| p.editor.active()) {
            return None;
        }
        let path = entry.path()?;
        let declared = DocumentKind::from_path(&path);
        if let Some(text) = entry.text() {
            let file = text.file.borrow();
            if file.block.is_some() {
                return Some(tr("分段试读"));
            }
            if file.format.lossy {
                return Some(tr("有损试读"));
            }
            if file.fallback.is_none() && declared == Some(file.kind) {
                return None;
            }
        } else if let Some(p) = entry.picture() {
            if declared == Some(DocumentKind::Image) && !p.failed() {
                return None;
            }
        } else if declared == entry.pdf().map(|s| s.meta.kind) {
            return None;
        }
        Some(tr("兼容试读"))
    }
    pub fn trial_menu(&self, w: &Window, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let mut choices = row().gap_1();
        for (kind, label) in [
            (DocumentKind::PlainText, tr("纯文本")),
            (DocumentKind::Image, tr("图片")),
            (DocumentKind::Pdf, "PDF"),
        ] {
            choices = choices.child(
                row()
                    .id(label)
                    .flex_1()
                    .justify_center()
                    .rounded_md()
                    .p_2()
                    .bg(t.soft)
                    .text_color(t.accent)
                    .cursor_pointer()
                    .hover(move |s| s.bg(t.line))
                    .active(move |s| s.bg(t.accent).text_color(t.on_accent()))
                    .child(label)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.modal = Modal::None;
                        if let Some(id) = this.nav.reading()
                            && let Some(path) = tab(cx, id).path()
                        {
                            this.load_at(vec![path], None, tree::OpenAt::As(id, kind), w, cx);
                        }
                    })),
            );
        }
        let lossy = self
            .nav
            .reading()
            .and_then(|id| tab(cx, id).text())
            .is_some_and(|s| s.file.borrow().format.lossy);
        let fallback = self
            .nav
            .reading()
            .and_then(|id| tab(cx, id).text()?.file.borrow().fallback.clone());
        let generic = fallback.is_none();
        panel(t)
            .absolute()
            .right(px(14.))
            .top(px(39.))
            .w(px(316.).min(w.viewport_size().width - px(28.)))
            .occlude()
            .p_3()
            .gap_2()
            .text_size(ui_size(13.))
            .child(tr("尝试重新打开"))
            .when_some(fallback, |d, info| {
                d.child(div().text_color(t.accent).child(info.hint()))
                    .child(
                        row()
                            .id("copy-open-error")
                            .cursor_pointer()
                            .text_color(t.accent)
                            .hover(move |s| s.bg(t.soft))
                            .active(move |s| s.bg(t.line))
                            .child(tr("复制原始诊断"))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(format!(
                                    "{:#}",
                                    info.error
                                )))
                            }),
                    )
            })
            .when(lossy || generic, |d| {
                d.child(div().text_color(t.muted).child(if lossy {
                    tr("内容可能不完整或有乱码。只可另存副本，不能覆盖原件。")
                } else {
                    tr("格式未适配，显示可能不准确。可换一种方式读取。")
                }))
            })
            .when_some(
                self.nav
                    .reading()
                    .and_then(|id| tab(cx, id).text()?.file.borrow().block),
                |d, b| {
                    let mut controls = row().justify_between();
                    for (label, n) in [
                        ("|‹", 0),
                        ("‹", b.page.saturating_sub(1)),
                        ("›", (b.page + 1).min(b.count - 1)),
                        ("›|", b.count - 1),
                    ] {
                        controls = controls.child(
                            row()
                                .id(label)
                                .w(px(44.))
                                .h(px(26.))
                                .justify_center()
                                .rounded_md()
                                .cursor_pointer()
                                .bg(t.soft)
                                .hover(move |s| s.bg(t.line))
                                .active(move |s| s.bg(t.accent).text_color(t.on_accent()))
                                .child(label)
                                .on_click(
                                    cx.listener(move |this, _, w, cx| this.open_block(n, w, cx)),
                                ),
                        );
                    }
                    d.child(
                        row()
                            .justify_between()
                            .child(if b.binary {
                                tr("十六进制")
                            } else {
                                tr("分段文本")
                            })
                            .child(format!("{} / {}", b.page + 1, b.count)),
                    )
                    .when(b.count > 1, |d| {
                        d.child(controls).child(
                            div()
                                .id("chunk-bar")
                                .hover(move |s| s.bg(t.muted))
                                .active(move |s| s.bg(t.ink))
                                .h(px(12.))
                                .rounded_md()
                                .bg(t.line)
                                .cursor_pointer()
                                .child(
                                    div()
                                        .h_full()
                                        .rounded_md()
                                        .bg(t.accent)
                                        .w(gpui::relative((b.page + 1) as f32 / b.count as f32)),
                                )
                                .relative()
                                .child({
                                    let view = cx.weak_entity();
                                    gpui::canvas(
                                        |bounds, w, _| {
                                            w.insert_hitbox(bounds, gpui::HitboxBehavior::Normal)
                                        },
                                        move |bounds, hit, w, _| {
                                            let hit = hit.id;
                                            w.on_mouse_event(
                                                move |evt: &gpui::MouseDownEvent, phase, w, cx| {
                                                    if phase.capture()
                                                        && evt.button == MouseButton::Left
                                                        && hit.is_hovered(w)
                                                    {
                                                        let r = ((evt.position.x - bounds.left())
                                                            / bounds.size.width.max(px(1.)))
                                                        .clamp(0., 1.);
                                                        let _ = view.update(cx, |v, cx| {
                                                            v.open_block(
                                                                (r as f64 * (b.count - 1) as f64)
                                                                    .round()
                                                                    as u64,
                                                                w,
                                                                cx,
                                                            )
                                                        });
                                                        cx.stop_propagation();
                                                    }
                                                },
                                            );
                                        },
                                    )
                                    .absolute()
                                    .inset_0()
                                }),
                        )
                    })
                },
            )
            .child(choices)
    }
}

#[test]
fn signatures_beat_disguised_extensions() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    for (file, bytes, kind) in [
        (
            "photo.txt",
            b"\x89PNG\r\n\x1a\n".as_slice(),
            Some(DocumentKind::Image),
        ),
        ("image.data", b"GIF89a", Some(DocumentKind::Image)),
        ("book", b"%PDF-1.5", Some(DocumentKind::Pdf)),
        ("memo.unknown", b"hello", None),
        ("note.bin", b"BMI chart", None),
    ] {
        let path = temp.path().join(file);
        std::fs::write(&path, bytes)?;
        assert_eq!(detect(&path), kind);
    }
    Ok(())
}

#[test]
fn safe_trials_and_seekable_large_binary() -> anyhow::Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    let dir = tempfile::tempdir()?;
    let raw = dir.path().join("notes.mydata");
    let original = "fn main() { println!(\"中文\"); }\r\n";
    std::fs::write(&raw, original)?;
    let doc = TextFile::try_text(raw.clone(), None)?;
    assert_eq!(doc.lang, asakoview_text::SyntaxLang::Rust);
    assert!(!doc.format.lossy);
    assert_eq!(
        asakoview_text::encode(doc.buf.text(), &doc.format)?,
        original.as_bytes()
    );
    let mut file = std::fs::File::create(&raw)?;
    file.seek(SeekFrom::Start(1025 * CHUNK))?;
    file.write_all(b"END")?;
    drop(file);
    let doc = TextFile::try_text(raw, Some(1025))?;
    assert_eq!(doc.block.unwrap().count, 1026);
    assert!(doc.buf.text().contains("45 4E 44"));
    assert!(asakoview_text::encode(doc.buf.text(), &doc.format).is_err());
    Ok(())
}

#[test]
fn split_codepoints_are_shown_exactly_once() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let p = dir.path().join("long");
    for utf16 in [false, true] {
        let source = "a".repeat(if utf16 {
            CHUNK as usize / 2 - 2
        } else {
            CHUNK as usize - 1
        }) + "🌙汉字";
        if utf16 {
            let bytes: Vec<_> = std::iter::once(0xfeffu16)
                .chain(source.encode_utf16())
                .flat_map(u16::to_le_bytes)
                .collect();
            std::fs::write(&p, bytes)?;
        } else {
            std::fs::write(&p, &source)?;
        }
        let first = read_text(&p, None, Some(0))?.0.text;
        let last = read_text(&p, None, Some(1))?.0.text;
        assert_eq!(first + last.as_str(), source);
    }
    Ok(())
}

#[test]
fn single_line_utf8_across_64k_pages() -> anyhow::Result<()> {
    let d = tempfile::tempdir()?;
    let p = d.path().join("中文.txt");
    for lead in ["", "a", "ab"] {
        let source = format!("{lead}{}", "中".repeat(102_401));
        std::fs::write(&p, &source)?;
        let first = TextFile::try_text(p.clone(), None)?;
        let mode = first.block.unwrap();
        assert_eq!(mode.encoding, asakoview_text::TextEncoding::Utf8);
        let mut out = String::new();
        for page in (0..mode.count).rev() {
            let f = TextFile::open_block(p.clone(), Block { page, ..mode })?;
            assert!(f.format.lossy);
            out.insert_str(0, f.buf.text());
        }
        assert_eq!(out, source);
    }
    Ok(())
}

#[test]
fn inherited_gb18030_four_byte_and_crlf() -> anyhow::Result<()> {
    let d = tempfile::tempdir()?;
    let p = d.path().join("gb.txt");
    for end in ["🌙中", "中", "\r\n中"] {
        let source = format!("{}{end}", "a".repeat(CHUNK as usize - 1));
        let (data, _, errors) = encoding_rs::GB18030.encode(&source);
        assert!(!errors);
        std::fs::write(&p, data)?;
        let (first, mode) = read_text(&p, Some(asakoview_text::TextEncoding::Gb18030), Some(0))?;
        let next = TextFile::open_block(
            p.clone(),
            Block {
                page: 1,
                ..mode.unwrap()
            },
        )?;
        assert_eq!(first.text + next.buf.text(), source.replace("\r\n", "\n"));
    }
    Ok(())
}

#[test]
fn split_matches_whole_in_both_directions() -> anyhow::Result<()> {
    use asakoview_text::TextEncoding::*;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("boundary");
    let check = |enc, bytes: Vec<u8>| -> anyhow::Result<()> {
        let whole = asakoview_text::decode_with(&bytes, enc)?;
        std::fs::write(&path, &bytes)?;
        let mut out = String::new();
        for page in (0..bytes.len().div_ceil(CHUNK as usize)).rev() {
            let (part, _) = read_text(&path, Some(enc), Some(page as u64))?;
            assert!(part.format.lossy);
            out.insert_str(0, &part.text);
        }
        assert_eq!(whole.text, out, "{enc:?}");
        Ok(())
    };
    for enc in [Utf16Le, Utf16Be] {
        for end in ["അ上", "不ਕ", "\r\n", "🌙", "a\u{feff}"] {
            let text = format!("\u{feff}{}{end}x", "a".repeat(CHUNK as usize / 2 - 2));
            check(
                enc,
                text.encode_utf16()
                    .flat_map(|v| {
                        if enc == Utf16Le {
                            v.to_le_bytes()
                        } else {
                            v.to_be_bytes()
                        }
                    })
                    .collect(),
            )?;
        }
    }
    check(
        Utf8Bom,
        format!("\u{feff}{}\u{feff}x", "a".repeat(CHUNK as usize - 3)).into_bytes(),
    )?;
    for (enc, codec, ch) in [
        (Big5, encoding_rs::BIG5, "中"),
        (ShiftJis, encoding_rs::SHIFT_JIS, "あ"),
        (EucKr, encoding_rs::EUC_KR, "한"),
    ] {
        for prefix in ["", "a", if enc == ShiftJis { "ｶ" } else { "b" }] {
            let source = format!("{prefix}{}x", ch.repeat(CHUNK as usize + 1));
            let (bytes, _, errors) = codec.encode(&source);
            assert!(!errors);
            check(enc, bytes.into_owned())?;
        }
    }
    Ok(())
}
