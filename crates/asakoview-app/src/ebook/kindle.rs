//! 试读与全本共享记录解码器，只有试读有预算。图片通过记录表按需寻址。
use crate::tr;
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
};

fn short(bytes: &[u8], at: usize) -> usize {
    u16::from_be_bytes([bytes[at], bytes[at + 1]]).into()
}
fn long(bytes: &[u8], at: usize) -> usize {
    u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}

/// 记录末尾的索引条目用从右向左的变长整数标记长度；最末另有 UTF-8 跨记录
/// 的重复字节。先去掉它们，再解 PalmDOC，不能直接连接每条记录的全部内容。
fn body(mut data: &[u8], flags: usize) -> Option<&[u8]> {
    for _ in 0..(flags >> 1).count_ones() {
        let mut len = 0;
        for (n, &b) in data.iter().rev().take(4).enumerate() {
            len |= usize::from(b & 127) << (n * 7);
            if b >= 128 {
                break;
            }
        }
        data = data.get(..data.len().checked_sub(len)?)?;
    }
    if flags & 1 != 0 {
        let len = 1 + usize::from(data.last()? & 3);
        data = data.get(..data.len().checked_sub(len)?)?;
    }
    Some(data)
}

fn unpack(mut data: &[u8], out: &mut Vec<u8>) -> Option<()> {
    let start = out.len();
    while let Some((&n, rest)) = data.split_first() {
        data = rest;
        match n {
            0 | 9..=127 => out.push(n),
            1..=8 => {
                let (bytes, rest) = data.split_at_checked(n.into())?;
                out.extend_from_slice(bytes);
                data = rest;
            }
            128..=191 => {
                let (&lo, rest) = data.split_first()?;
                data = rest;
                let pair = usize::from(u16::from_be_bytes([n & 63, lo]));
                let back = pair >> 3;
                if back == 0 || back > out.len() - start {
                    return None;
                }
                // 允许重叠：常用一个字节反复引用来表示长串空格。
                for _ in 0..3 + (pair & 7) {
                    out.push(out[out.len() - back]);
                }
            }
            _ => out.extend_from_slice(&[b' ', n ^ 128]),
        }
    }
    Some(())
}

pub(super) struct Images {
    file: File,
    offsets: Vec<usize>,
    first: usize,
}

impl Images {
    pub fn get(&mut self, recindex: usize) -> Option<impl Read + '_> {
        let index = self.first.checked_add(recindex.checked_sub(1)?)?;
        let &start = self.offsets.get(index)?;
        let len = self.offsets.get(index + 1)?.checked_sub(start)?;
        self.file.seek(SeekFrom::Start(start as u64)).ok()?;
        Some((&mut self.file).take(len as u64))
    }
}

pub(super) fn read(file: File) -> Result<String> {
    decode(file, true).map(|(text, _)| text)
}

pub(super) fn full(file: File) -> Result<(String, Images)> {
    decode(file, false)
}

fn decode(mut file: File, preview: bool) -> Result<(String, Images)> {
    let mut head = [0; 78];
    file.read_exact(&mut head)?;
    let records = short(&head, 76);
    let palm = &head[60..68] == b"TEXtREAd";
    ensure!(
        (palm || &head[60..68] == b"BOOKMOBI") && records > 1,
        tr("电子书记录损坏")
    );
    let mut table = vec![0; records * 8];
    file.read_exact(&mut table)?;
    let mut offsets: Vec<_> = (0..table.len())
        .step_by(8)
        .map(|n| long(&table, n))
        .collect();
    offsets.push(file.metadata()?.len() as usize);
    ensure!(
        offsets.is_sorted() && offsets[1] - offsets[0] >= if palm { 16 } else { 40 },
        tr("电子书记录损坏")
    );
    file.seek(SeekFrom::Start(offsets[0] as u64))?;
    let mut header = [0; 244];
    let size = header.len().min(offsets[1] - offsets[0]);
    file.read_exact(&mut header[..size])?;
    ensure!(palm || &header[16..20] == b"MOBI", tr("电子书记录损坏"));
    ensure!(
        short(&header, 12) == 0,
        tr("正文受 DRM 保护，请用授权阅读器打开。")
    );
    let compression = short(&header, 0);
    ensure!(
        matches!(compression, 1 | 2),
        tr("原生引擎不支持此压缩方式（如 HUFF/CDIC），请改用 Calibre 排版。")
    );
    let flags = if !palm && long(&header, 20) >= 228 {
        short(&header, 242)
    } else {
        0
    };
    let count = short(&header, 8);
    ensure!(count > 0 && count < records, tr("电子书记录损坏"));
    let mut text = Vec::new();
    let mut record = Vec::new();
    file.seek(SeekFrom::Start(offsets[1] as u64))?;
    for (i, pair) in offsets[1..=count + 1].windows(2).enumerate() {
        let len = pair[1] - pair[0];
        if preview && (i == 16 || text.len() >= 64 << 10 || len > 65536) {
            break;
        }
        record.resize(len, 0);
        file.read_exact(&mut record)?;
        let bytes = body(&record, flags).context(tr("电子书记录损坏"))?;
        if compression == 1 {
            text.extend_from_slice(bytes);
        } else {
            unpack(bytes, &mut text).context(tr("电子书记录损坏"))?;
        }
    }
    // PalmDOC 的最后一条记录可能有对齐填充，声明长度以字节计，先拼接再转码。
    let size = long(&header, 4);
    if size != 0 {
        ensure!(preview || text.len() >= size, tr("电子书记录损坏"));
        text.truncate(size);
    }
    // KF8 先存完整 HTML 流（包含 body 骨架后的碎片），接着存独立 CSS / SVG 流。
    // 只用 FDST 给出的真实边界分离资源，不能靠猜最后一个 </body> 的位置剪正文。
    let fdst = long(&header, 192);
    let flows = long(&header, 196);
    if !palm
        && long(&header, 36) == 8
        && flows > 1
        && fdst > count
        && fdst < records
        && offsets[fdst + 1] - offsets[fdst] >= 12 + 8 * flows
    {
        let mut directory = [0; 24];
        file.seek(SeekFrom::Start(offsets[fdst] as u64))?;
        file.read_exact(&mut directory)?;
        let end = long(&directory, 16);
        if &directory[..4] == b"FDST"
            && long(&directory, 4) == 12
            && long(&directory, 8) == flows
            && long(&directory, 12) == 0
            && end > 0
            && end == long(&directory, 20)
        {
            text.truncate(end);
        }
    }
    let encoding = match if palm { 0 } else { long(&header, 28) } {
        1252 => encoding_rs::WINDOWS_1252,
        936 | 54936 => encoding_rs::GB18030,
        950 => encoding_rs::BIG5,
        932 => encoding_rs::SHIFT_JIS,
        1251 => encoding_rs::WINDOWS_1251,
        65001 => encoding_rs::UTF_8,
        0 if std::str::from_utf8(&text).is_ok() => encoding_rs::UTF_8,
        0 => encoding_rs::WINDOWS_1252,
        _ => anyhow::bail!(tr("无法识别电子书编码，请改用 Calibre 排版。")),
    };
    let text = if encoding == encoding_rs::UTF_8 {
        String::from_utf8(text)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    } else {
        encoding.decode(&text).0.into_owned()
    };
    let first = long(&header, 108);
    let first = if !palm && first > count && first < records {
        first
    } else {
        count + 1
    };
    Ok((
        text,
        Images {
            file,
            offsets,
            first,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    fn book(
        path: &Path,
        compression: u16,
        codepage: u32,
        records: &[Vec<u8>],
        size: usize,
        drm: bool,
    ) -> Result<()> {
        let mut palm = vec![0; 78 + 8 * (records.len() + 2)];
        palm[60..68].copy_from_slice(b"BOOKMOBI");
        palm[76..78].copy_from_slice(&((records.len() + 2) as u16).to_be_bytes());
        let mut header = vec![0; 244];
        header[..2].copy_from_slice(&compression.to_be_bytes());
        header[4..8].copy_from_slice(&(size as u32).to_be_bytes());
        header[8..10].copy_from_slice(&(records.len() as u16).to_be_bytes());
        header[10..12].copy_from_slice(&4096u16.to_be_bytes());
        header[13] = u8::from(drm);
        header[16..20].copy_from_slice(b"MOBI");
        header[20..24].copy_from_slice(&228u32.to_be_bytes());
        header[28..32].copy_from_slice(&codepage.to_be_bytes());
        header[108..112].copy_from_slice(&((records.len() + 1) as u32).to_be_bytes());
        let png = b"\x89PNG\r\n\x1a\nrecord";
        for (i, r) in std::iter::once(header.as_slice())
            .chain(records.iter().map(Vec::as_slice))
            .chain(std::iter::once(png.as_slice()))
            .enumerate()
        {
            let start = palm.len() as u32;
            palm[78 + 8 * i..82 + 8 * i].copy_from_slice(&start.to_be_bytes());
            palm.extend_from_slice(r);
        }
        fs::write(path, palm)?;
        Ok(())
    }

    #[test]
    fn full_palmdoc_lz77_past_record_16_and_64k_with_image() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("long.mobi");
        let first = b"<h1>Book</h1><p>".to_vec();
        let mut blocks = vec![first.clone()];
        // 每条独立记录用向后 1 字节、长度 10 的重叠引用还原 4001 字节。
        let mut block = vec![b'a'];
        block.extend([0x80, 15].repeat(400));
        blocks.extend(vec![block; 20]);
        let last = b"</p><p>FINISH</p><img recindex=00001>".to_vec();
        blocks.push(last.clone());
        let len = first.len() + 4001 * 20 + last.len();
        book(&path, 2, 65001, &blocks, len, false)?;
        let (html, mut images) = full(File::open(&path)?)?;
        assert_eq!(html.len(), len);
        assert!(html.ends_with(std::str::from_utf8(&last)?));
        assert!(!read(File::open(&path)?)?.contains("FINISH"));
        let mut png = vec![];
        images.get(1).unwrap().read_to_end(&mut png)?;
        assert_eq!(png, b"\x89PNG\r\n\x1a\nrecord");
        let (md, media, _, _) = super::super::native::read(&path, dir.path())?;
        assert!(md.contains("# Book") && md.contains("FINISH") && md.contains("![]("));
        assert_eq!(fs::read(fs::read_dir(media)?.next().unwrap()?.path())?, png);
        Ok(())
    }

    #[test]
    fn split_characters_and_unsupported_kindle_records() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("novel.azw3");
        for (codepage, data, expected) in [
            (936, vec![0xd6, 0xd0], "中"),
            (54936, vec![0xd6, 0xd0], "中"),
            (1252, vec![0x93, 0x94], "“”"),
            (65001, "花".as_bytes().to_vec(), "花"),
        ] {
            let records = [data[..1].to_vec(), data[1..].to_vec()];
            book(&path, 1, codepage, &records, data.len(), false)?;
            assert_eq!(full(File::open(&path)?)?.0, expected);
        }
        for (compression, drm, why) in [(1, true, "DRM"), (17480, false, "HUFF/CDIC")] {
            book(&path, compression, 65001, &[vec![65]], 1, drm)?;
            assert!(
                full(File::open(&path)?)
                    .err()
                    .unwrap()
                    .to_string()
                    .contains(why)
            );
        }
        Ok(())
    }

    #[test]
    fn records_are_independent_and_have_bounded_trailers() {
        let mut out = vec![];
        unpack(&[b'a', 0x80, 8, 0xc1, 2, 0, 1], &mut out).unwrap();
        assert_eq!(out, b"aaaa A\0\x01");
        assert!(unpack(&[0x80, 8], &mut out).is_none());
        assert!(unpack(&[8, 10], &mut out).is_none());
        assert_eq!(body(b"abc\0x\x82", 3), Some(b"abc".as_slice()));
        assert_eq!(body(b"\xff", 2), None);
        assert_eq!(body(b"\x03", 1), None);
    }
}
