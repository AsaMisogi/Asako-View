//! 发行清单描述最终文件，而不是让 ZIP 决定能覆盖什么。
//! v1 固定双文件；v2 使用独立的角色表。两者共用原文验签和有上限的流式重建。
use crate::REPO;
use anyhow::{Context, Result, ensure};
use ring::{
    digest::{self, SHA256},
    signature::{RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey},
};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, BufWriter, Read, Write},
    path::Path,
};
use zip::ZipArchive;

pub const EXE: &str = "asako-view.exe";
pub const FILES: [&str; 2] = [EXE, "pdfium.dll"];
pub const MANIFEST: &str = "update.json";
pub const LIMIT: u64 = 128 * 1024 * 1024;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Blob {
    pub size: u64,
    pub sha256: String,
}

impl Blob {
    pub fn read(data: &[u8]) -> Self {
        Self {
            size: data.len() as u64,
            sha256: hex::encode(digest::digest(&SHA256, data)),
        }
    }

    pub fn verify(&self, data: &[u8]) -> Result<()> {
        ensure!(Self::read(data) == *self, "文件与发布清单不一致");
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Delta {
    pub from: String,
    pub base: [Blob; 2],
    pub archive: Blob,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Manifest {
    pub repo: String,
    pub version: String,
    pub files: [Blob; 2],
    pub full: Blob,
    pub delta: Option<Delta>,
}

#[derive(Deserialize)]
struct Signed {
    payload: String,
    signature: String,
}

/// 只接受无前缀的三段数字。版本会被拼入固定下载地址和文件名。
pub fn version(s: &str) -> Result<Version> {
    let version = Version::parse(s)?;
    ensure!(
        version.pre.is_empty() && version.build.is_empty(),
        "不是正式版本"
    );
    Ok(version)
}

pub fn full_name(v: &str) -> String {
    format!("AsakoView-v{v}-win64.zip")
}
pub fn patch_name(from: &str, to: &str) -> String {
    format!("AsakoView-v{from}-to-v{to}-win64.zip")
}

pub(crate) fn payload(data: &[u8], key: Option<&str>) -> Result<String> {
    let signed: Signed = serde_json::from_slice(data).context("没有有效的更新清单")?;
    // 开发构建没有公钥，仅接受官方 HTTPS API 给出摘要并逐字节核对过的清单；
    // 正式构建内置 RSA 公钥，绝不因镜像错误而跳过签名。
    if let Some(key) = key {
        let key = hex::decode(key).context("内置发布公钥格式不正确")?;
        let sig = hex::decode(signed.signature).context("清单签名格式不正确")?;
        UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, key)
            .verify(signed.payload.as_bytes(), &sig)
            .map_err(|_| anyhow::anyhow!("更新清单签名无效"))?;
    }
    Ok(signed.payload)
}

pub fn manifest(data: &[u8], key: Option<&str>) -> Result<Manifest> {
    let m: Manifest = serde_json::from_str(&payload(data, key)?).context("无法读取版本信息")?;
    ensure!(m.repo == REPO, "更新清单与当前发行仓不匹配");
    let target = version(&m.version)?;
    let valid = |b: &Blob| b.valid();
    ensure!(
        m.files.iter().all(valid) && valid(&m.full),
        "发行文件规格错误"
    );
    if let Some(d) = &m.delta {
        ensure!(
            version(&d.from)? < target && d.base.iter().all(valid) && valid(&d.archive),
            "增量清单错误"
        );
    }
    Ok(m)
}

impl Blob {
    pub(crate) fn valid(&self) -> bool {
        (1..=LIMIT).contains(&self.size)
            && self.sha256.len() == 64
            && self
                .sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    }
    pub(crate) fn file(path: &Path) -> Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        ensure!(
            meta.is_file() && meta.len() <= LIMIT,
            "不是常规发行文件：{}",
            path.display()
        );
        Self::stream(File::open(path)?)
    }
    pub(crate) fn stream(input: impl Read) -> Result<Self> {
        Self::hash_stream(input, &mut || true)
    }
    pub(crate) fn hash_stream(input: impl Read, active: &mut Poll<'_>) -> Result<Self> {
        let mut hash = digest::Context::new(&SHA256);
        let mut size = 0;
        chunks(input, LIMIT, active, |buf| {
            hash.update(buf);
            size += buf.len() as u64;
            Ok(())
        })?;
        Ok(Self {
            size,
            sha256: hex::encode(hash.finish()),
        })
    }
    pub(crate) fn check(&self, path: &Path) -> Result<()> {
        ensure!(
            Self::file(path)? == *self,
            "文件与发布清单不符：{}",
            path.display()
        );
        Ok(())
    }
}

pub(crate) type Poll<'a> = dyn FnMut() -> bool + 'a;

pub(crate) fn poll(active: &mut Poll<'_>) -> Result<()> {
    ensure!(active(), crate::transport::Cancelled);
    Ok(())
}

/// 每次最多读取 64 KiB；对声明长度和实际解压长度分别设限。不能只信 ZIP 目录。
fn chunks(
    input: impl Read,
    limit: u64,
    active: &mut Poll<'_>,
    mut accept: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let mut input = input.take(limit + 1);
    let mut buf = [0; 65536];
    let mut size = 0;
    loop {
        poll(active)?;
        let n = input.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        size += n as u64;
        ensure!(size <= limit, "读取超出清单上限");
        accept(&buf[..n])?;
    }
}

fn buffer(input: impl Read, size: u64, active: &mut Poll<'_>) -> Result<Vec<u8>> {
    ensure!(size <= LIMIT, "文件过大");
    let mut data = Vec::with_capacity(size as usize);
    chunks(input, size, active, |b| {
        data.extend_from_slice(b);
        Ok(())
    })?;
    ensure!(data.len() as u64 == size, "文件长度错误");
    Ok(data)
}

/// qbsdiff 需要随机访问基线，只有旧文件和压缩差分保留在内存里。
pub(crate) fn baseline(path: &Path, expected: &Blob, active: &mut Poll<'_>) -> Result<Vec<u8>> {
    let mut data = Vec::with_capacity(expected.size as usize);
    let mut hash = digest::Context::new(&SHA256);
    chunks(File::open(path)?, expected.size, active, |b| {
        data.extend_from_slice(b);
        hash.update(b);
        Ok(())
    })?;
    ensure!(
        data.len() as u64 == expected.size && hex::encode(hash.finish()) == expected.sha256,
        "本地文件已变更，请重新检查更新"
    );
    Ok(data)
}

/// 在同卷匿名临时文件上边写边算摘要。即使写入器提前中止，目标路径也不会出现半成品。
struct CheckedWriter<'a, 'b> {
    out: BufWriter<&'a mut File>,
    remaining: u64,
    hash: digest::Context,
    active: &'a mut Poll<'b>,
    cancelled: bool,
}
impl Write for CheckedWriter<'_, '_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if !(self.active)() {
            self.cancelled = true;
            return Err(io::Error::other(crate::transport::Cancelled));
        }
        if buf.len() as u64 > self.remaining {
            return Err(io::Error::other("重建超出目标长度"));
        }
        let n = self.out.write(buf)?;
        self.remaining -= n as u64;
        self.hash.update(&buf[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

pub(crate) fn rebuild(
    path: &Path,
    goal: &Blob,
    active: &mut Poll<'_>,
    write: impl FnOnce(&mut dyn Write) -> io::Result<u64>,
) -> Result<()> {
    poll(active)?;
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("缺少暂存目录")?)?;
    {
        let mut sink = CheckedWriter {
            out: BufWriter::with_capacity(65536, file.as_file_mut()),
            remaining: goal.size,
            hash: digest::Context::new(&SHA256),
            active,
            cancelled: false,
        };
        let n = write(&mut sink);
        ensure!(!sink.cancelled, crate::transport::Cancelled);
        ensure!(n? == goal.size && sink.remaining == 0, "重建长度错误");
        sink.flush()?;
        ensure!(
            hex::encode(sink.hash.finish()) == goal.sha256,
            "重建结果与清单不符"
        );
    }
    file.as_file().sync_all()?;
    poll(active)?;
    file.persist_noclobber(path)?;
    Ok(())
}

pub(crate) fn extract(
    zip: &mut ZipArchive<File>,
    name: &str,
    path: &Path,
    goal: &Blob,
    active: &mut Poll<'_>,
) -> Result<()> {
    let mut entry = zip.by_name(name)?;
    ensure!(entry.size() == goal.size, "压缩条目长度错误");
    rebuild(path, goal, active, |w| io::copy(&mut entry, w))
}

pub(crate) fn patch(
    zip: &mut ZipArchive<File>,
    name: &str,
    base: &[u8],
    path: &Path,
    goal: &Blob,
    active: &mut Poll<'_>,
) -> Result<()> {
    let entry = zip.by_name(&format!("{name}.bsdiff"))?;
    let size = entry.size();
    let patch = buffer(entry, size, active)?;
    // BSDIFF40 的段长是带符号量。先做有界加法，再交给 qbsdiff 解析切片。
    ensure!(
        patch.len() >= 32 && &patch[..8] == b"BSDIFF40",
        "补丁格式错误"
    );
    let len = |i| u64::from_le_bytes(patch[i..i + 8].try_into().unwrap());
    ensure!(
        len(8).checked_add(len(16)).is_some_and(|n| n <= size - 32),
        "补丁分段长度错误"
    );
    let reader = qbsdiff::Bspatch::new(&patch)?;
    ensure!(reader.hint_target_size() == goal.size, "差分输出尺寸错误");
    rebuild(path, goal, active, |w| reader.apply(base, w))
}

/// v1 的 ZIP 仍按原来的两个名字解包，客户端与发布工具共用同一还原路径。
pub(crate) fn stage(
    archive: &Path,
    m: &Manifest,
    delta: Option<&Delta>,
    root: &Path,
    output: &Path,
    active: &mut Poll<'_>,
) -> Result<()> {
    let mut zip = ZipArchive::new(File::open(archive)?)?;
    for (i, name) in FILES.iter().enumerate() {
        let goal = &m.files[i];
        let path = output.join(name);
        match delta {
            Some(d) if &d.base[i] != goal => {
                let old = baseline(&root.join(name), &d.base[i], active)?;
                patch(&mut zip, name, &old, &path, goal, active)?;
            }
            Some(_) => rebuild(&path, goal, active, |w| {
                io::copy(&mut File::open(root.join(name))?, w)
            })?,
            None => extract(&mut zip, name, &path, goal, active)?,
        }
    }
    poll(active)
}
