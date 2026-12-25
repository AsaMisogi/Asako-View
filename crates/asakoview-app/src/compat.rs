//! 陌生格式只是没有默认阅读器，并不等于禁止打开。此路径不更改系统关联、也不执行文件。
use super::*;
use std::io::Read;

/// 只在后台嗅探一小段文件头；原生图片已由解码器识别，不给每次翻图增加一次打开。
pub fn detect(path: &Path) -> Option<DocumentKind> {
    let declared = DocumentKind::from_path(path);
    if declared == Some(DocumentKind::Image)
        || path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
    {
        return declared;
    }
    let mut head = [0u8; 4096];
    if let Ok(mut file) = std::fs::File::open(path)
        && let Ok(n) = file.read(&mut head)
    {
        let head = &head[..n];
        if head.starts_with(b"%PDF-") {
            return Some(DocumentKind::Pdf);
        }
        if asakoview_image::is_picture_header(head) {
            return Some(DocumentKind::Image);
        }
    }
    declared
}

/// 固定字节窗口让任意位置都可直接定位，不需要先逐行数完一个几 GB 的文件。
/// 原件始终按字节读取；展示层的替换字符、换行和十六进制不能回写。
const CHUNK: u64 = 64 << 10;
#[derive(Clone, Copy)]
pub struct Block {
    pub page: u64,
    pub count: u64,
    pub binary: bool,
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
    let mut binary = !utf16 && encoding.is_none() && bytes.contains(&0);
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
            _ => {}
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
        let enc = encoding.unwrap_or_else(|| {
            if utf16_be {
                asakoview_text::TextEncoding::Utf16Be
            } else if utf16 {
                asakoview_text::TextEncoding::Utf16Le
            } else {
                // 跳过段首跨界续字节与段尾至多 3 字节未闭合序列来判断是否为合法 UTF-8，
                // 若非 UTF-8 则自动改用 GB18030，避免超大中文文本乱码。
                let start = if offset == 0 {
                    0
                } else {
                    continuation(&bytes, asakoview_text::TextEncoding::Utf8)
                };
                let end = bytes.len().saturating_sub(3).max(start);
                if std::str::from_utf8(&bytes[start..end]).is_ok() {
                    asakoview_text::TextEncoding::Utf8
                } else {
                    asakoview_text::TextEncoding::Gb18030
                }
            }
        });
        let begin = if offset == 0 {
            0
        } else {
            continuation(&bytes, enc)
        };
        if page + 1 < count {
            let mut tail = [0; 3];
            file.seek(SeekFrom::Start(offset + CHUNK))?;
            let n = file.read(&mut tail)?;
            bytes.extend_from_slice(&tail[..continuation(&tail[..n], enc)]);
        }
        let bytes = &bytes[begin..];
        asakoview_text::decode_with(bytes, enc).unwrap_or_else(|_| asakoview_text::DecodedText {
            text: String::from_utf8_lossy(bytes)
                .replace('\0', "·")
                .replace("\r\n", "\n")
                .replace('\r', "\n"),
            format: Default::default(),
        })
    };
    doc.format.lossy = true;
    Ok((
        doc,
        Some(Block {
            page,
            count,
            binary,
        }),
    ))
}

impl WorkspaceWindow {
    fn open_block(&mut self, page: u64, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.nav.reading()
            && let Some(path) = tab(cx, id).path()
        {
            self.load_at(vec![path], None, tree::OpenAt::Block(id, page), w, cx);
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
            if declared == Some(file.kind) {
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
            .child(div().text_color(t.muted).child(if lossy {
                tr("内容可能不完整或有乱码。只可另存副本，不能覆盖原件。")
            } else {
                tr("格式未适配，显示可能不准确。可换一种方式读取。")
            }))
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
