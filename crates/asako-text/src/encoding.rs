//! 解码只做一次；编辑期间只保留 UTF-8 和 LF。行尾换行就是正文最后的 '\n'，
//! 不在保存时 trim 或额外补行，这样用户删掉/添加末行也能精确写回。
use anyhow::{Result, ensure};
use encoding_rs::{GB18030, UTF_8, UTF_16BE, UTF_16LE};
use std::{fs, io::Write, path::Path};

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub enum TextEncoding {
    #[default]
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Gb18030,
}
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub enum LineEnding {
    #[default]
    Lf,
    CrLf,
    Cr,
}
impl LineEnding {
    fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
            Self::Cr => "\r",
        }
    }
}
#[derive(Debug, Default, Clone)]
pub struct FileFormat {
    pub encoding: TextEncoding,
    pub line_ending: LineEnding,
    /// 有损文档允许预览，但必须由用户显式选择新格式另存。
    pub lossy: bool,
    /// 只有混合换行文件需要存逐行映射，新增行沿用首行格式。
    pub mixed_endings: Vec<LineEnding>,
}
#[derive(Debug)]
pub struct DecodedText {
    pub text: String,
    pub format: FileFormat,
}

pub fn load(path: &Path) -> Result<DecodedText> {
    decode(&fs::read(path)?)
}

pub(crate) fn normalize(s: &str) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s.to_owned()
    }
}

pub fn decode(bytes: &[u8]) -> Result<DecodedText> {
    use TextEncoding::*;
    // 先处理 BOM 再查 NUL：UTF-16 的 ASCII 字符本身就含有大量零字节。
    let (encoding, codec, payload) = if let Some(body) = bytes.strip_prefix(b"\xef\xbb\xbf") {
        (Utf8Bom, UTF_8, body)
    } else if let Some(body) = bytes.strip_prefix(b"\xff\xfe") {
        (Utf16Le, UTF_16LE, body)
    } else if let Some(body) = bytes.strip_prefix(b"\xfe\xff") {
        (Utf16Be, UTF_16BE, body)
    } else if std::str::from_utf8(bytes).is_ok() {
        (Utf8, UTF_8, bytes)
    } else {
        (Gb18030, GB18030, bytes)
    };
    let (raw, lossy) = codec.decode_without_bom_handling(payload);
    let controls = raw
        .bytes()
        .filter(|b| matches!(b,0..=8 | 14..=31 | 127))
        .count();
    ensure!(
        !raw.contains('\0') && controls <= raw.len() / 20,
        "这似乎是二进制文件，无法作为文本读取"
    );
    let mut endings = vec![];
    let mut iter = raw.bytes().peekable();
    while let Some(b) = iter.next() {
        match b {
            b'\r' if iter.next_if_eq(&b'\n').is_some() => endings.push(LineEnding::CrLf),
            b'\r' => endings.push(LineEnding::Cr),
            b'\n' => endings.push(LineEnding::Lf),
            _ => {}
        }
    }
    let line_ending = endings.first().copied().unwrap_or_default();
    if endings.iter().all(|&e| e == line_ending) {
        endings = Vec::new();
    }
    let text = if raw.contains('\r') {
        normalize(&raw)
    } else {
        raw.into_owned()
    };
    Ok(DecodedText {
        text,
        format: FileFormat {
            encoding,
            line_ending,
            lossy,
            mixed_endings: endings,
        },
    })
}

pub fn encode(text: &str, format: &FileFormat) -> Result<Vec<u8>> {
    use TextEncoding::*;
    ensure!(
        !format.lossy,
        "解码时存在无效字符，请选用新编码另存，避免覆盖原文"
    );
    ensure!(!text.contains('\r'), "编辑缓冲应仅使用 LF 换行");
    let mut raw = String::with_capacity(text.len());
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            raw.push_str(
                format
                    .mixed_endings
                    .get(i - 1)
                    .unwrap_or(&format.line_ending)
                    .as_str(),
            );
        }
        raw.push_str(line);
    }
    Ok(match format.encoding {
        Utf8 => raw.into_bytes(),
        Utf8Bom => [b"\xef\xbb\xbf".as_slice(), raw.as_bytes()].concat(),
        Utf16Le | Utf16Be => {
            // encoding_rs 的 UTF-16 编码器实际输出 UTF-8。显式写 BOM 和代理对的两个码元。
            let little = format.encoding == Utf16Le;
            let mut out = Vec::with_capacity(2 + raw.len());
            for unit in std::iter::once(0xfeff).chain(raw.encode_utf16()) {
                out.extend(if little {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                });
            }
            out
        }
        Gb18030 => {
            let (encoded, _, errors) = GB18030.encode(&raw);
            ensure!(!errors, "存在无法编码为 GB18030 的字符，请另存为 UTF-8");
            encoded.into_owned()
        }
    })
}

/// 编码及刷盘成功后才替换目标。保存失败时调用方不要更新 saved_revision。
pub fn save_atomic(path: &Path, text: &str, format: &FileFormat) -> Result<()> {
    let bytes = encode(text, format)?;
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    f.write_all(&bytes)?;
    if let Ok(metadata) = fs::metadata(path) {
        ensure!(!metadata.permissions().readonly(), "文件为只读");
        f.as_file().set_permissions(metadata.permissions())?;
    }
    f.as_file().sync_all()?;
    f.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encodings_and_final_newline_roundtrip() -> Result<()> {
        use TextEncoding::*;
        for encoding in [Utf8, Utf8Bom, Utf16Le, Utf16Be, Gb18030] {
            for text in ["开头😀\n末尾", "开头😀\n末尾\n\n"] {
                let format = FileFormat {
                    encoding,
                    line_ending: LineEnding::CrLf,
                    ..Default::default()
                };
                let bytes = encode(text, &format)?;
                let doc = decode(&bytes)?;
                assert_eq!(doc.text, text);
                assert_eq!(doc.format.encoding, encoding);
                assert_eq!(doc.format.line_ending, LineEnding::CrLf);
                assert_eq!(encode(&doc.text, &doc.format)?, bytes);
            }
        }
        let bytes = b"a\r\nb\nc\rd";
        let doc = decode(bytes)?;
        assert_eq!(encode(&doc.text, &doc.format)?, bytes);
        assert_eq!(decode(b"\xfe\xff\x4e\x2d")?.text, "中");
        assert_eq!(decode(b"\xff\xfe\x2d\x4e")?.text, "中");
        assert_eq!(decode(b"\xd6\xd0\xce\xc4")?.text, "中文");
        Ok(())
    }
    #[test]
    fn no_silent_loss() -> Result<()> {
        assert!(decode(b"binary\x00").is_err());
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("test");
        fs::write(&file, b"\xef\xbb\xbf\xff")?;
        let doc = load(&file)?;
        assert!(doc.format.lossy);
        assert!(save_atomic(&file, &doc.text, &doc.format).is_err());
        assert_eq!(fs::read(&file)?, b"\xef\xbb\xbf\xff");
        save_atomic(&file, "新内容", &FileFormat::default())?;
        assert_eq!(fs::read_to_string(file)?, "新内容");
        Ok(())
    }
}
