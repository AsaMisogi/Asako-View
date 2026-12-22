//! 只读取无加密的 PalmDOC 前几个文本记录。图片、目录索引、字体都留在文件里。
//! HUFF/CDIC、需要还原复杂排版的 KF8 等仍由正式排版器处理，不影响副本内容。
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
        if out.len() - start > 65536 {
            return None;
        }
    }
    Some(())
}

pub(super) fn read(mut file: File) -> Result<String> {
    let mut head = [0; 78];
    file.read_exact(&mut head)?;
    let records = short(&head, 76);
    ensure!(&head[60..68] == b"BOOKMOBI" && records > 1);
    // 只读目录开头，不为整本书所有记录分配内存。最后一个边界来自下一条记录
    // 或文件长度，因此即使首章超大，预览的磁盘读取量也与总书长无关。
    let mut table = vec![0; records.min(18) * 8];
    file.read_exact(&mut table)?;
    let mut offsets: Vec<_> = (0..table.len())
        .step_by(8)
        .map(|n| long(&table, n))
        .collect();
    offsets.push(file.metadata()?.len() as usize);
    ensure!(offsets[1].saturating_sub(offsets[0]) >= 40);
    file.seek(SeekFrom::Start(offsets[0] as u64))?;
    let mut header = [0; 244];
    let size = header.len().min(offsets[1] - offsets[0]);
    file.read_exact(&mut header[..size])?;
    ensure!(&header[16..20] == b"MOBI" && short(&header, 12) == 0);
    let compression = short(&header, 0);
    ensure!(matches!(compression, 1 | 2));
    let flags = if long(&header, 20) >= 228 {
        short(&header, 242)
    } else {
        0
    };
    let mut text = Vec::new();
    for pair in offsets[1..].windows(2).take(short(&header, 8).min(16)) {
        let count = pair[1].saturating_sub(pair[0]);
        ensure!((1..=65536).contains(&count));
        let mut record = vec![0; count];
        file.seek(SeekFrom::Start(pair[0] as u64))?;
        file.read_exact(&mut record)?;
        let bytes = body(&record, flags).context("无效的文本尾注")?;
        if compression == 1 {
            text.extend_from_slice(bytes);
        } else {
            unpack(bytes, &mut text).context("无效的 PalmDOC 记录")?;
        }
        if text.len() >= 64 << 10 {
            break;
        }
    }
    text.truncate(long(&header, 4));
    Ok(match long(&header, 28) {
        1252 => encoding_rs::WINDOWS_1252.decode(&text).0.into_owned(),
        65001 => String::from_utf8_lossy(&text).into_owned(),
        _ => anyhow::bail!("其他 Kindle 编码交给排版器"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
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
