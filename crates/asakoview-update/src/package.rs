//! 发行清单描述最终文件，而不是让 ZIP 决定能覆盖什么。
//! 无论整包还是补丁，只允许写入同一对固定文件，结果按同一份清单校验。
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
    io::{Read, Write},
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

pub fn manifest(data: &[u8], key: Option<&str>) -> Result<Manifest> {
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
    let m: Manifest = serde_json::from_str(&signed.payload).context("无法读取版本信息")?;
    ensure!(m.repo == REPO, "更新清单与当前发行仓不匹配");
    let target = version(&m.version)?;
    let valid = |b: &Blob| (1..=LIMIT).contains(&b.size) && b.sha256.len() == 64;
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

pub fn read_file(root: &Path, name: &str, expected: &Blob) -> Result<Vec<u8>> {
    let path = root.join(name);
    let info = fs::symlink_metadata(&path)?;
    ensure!(
        info.is_file() && info.len() == expected.size,
        "{name} 已变更"
    );
    // 安装助手会从普通用户目录读取文件。限制同一文件句柄的实际读取量，
    // 只交付验证过的内存内容，不能验完再按原路径重新复制。
    let mut data = Vec::with_capacity(expected.size as usize);
    File::open(path)?
        .take(expected.size + 1)
        .read_to_end(&mut data)?;
    expected
        .verify(&data)
        .with_context(|| format!("{name} 校验失败"))?;
    Ok(data)
}

fn entry(archive: &mut ZipArchive<File>, name: &str, limit: u64) -> Result<Vec<u8>> {
    let file = archive.by_name(name)?;
    ensure!(file.size() <= limit, "压缩条目过大");
    let mut data = Vec::with_capacity(file.size() as usize);
    file.take(limit + 1).read_to_end(&mut data)?;
    ensure!(data.len() <= limit as usize, "解压超出上限");
    Ok(data)
}

/// 先在同一分区独立目录重建并核对。迭代目标名而不是遍历压缩包路径，
/// 因而不会把任何插件、配置、相对路径或符号链接解压进用户目录。
pub fn stage(
    archive: &Path,
    m: &Manifest,
    delta: Option<&Delta>,
    root: &Path,
    output: &Path,
) -> Result<()> {
    let mut archive = ZipArchive::new(File::open(archive)?)?;
    for (i, name) in FILES.iter().enumerate() {
        let goal = &m.files[i];
        let bytes = if let Some(delta) = delta {
            let old =
                read_file(root, name, &delta.base[i]).context("本地文件已变更，请改选完整包")?;
            if delta.base[i] == *goal {
                old
            } else {
                let patch = entry(&mut archive, &format!("{name}.bsdiff"), LIMIT)?;
                let reader = qbsdiff::Bspatch::new(&patch)?;
                ensure!(reader.hint_target_size() == goal.size, "差分输出尺寸错误");
                let mut new = vec![0; goal.size as usize];
                reader.apply(&old, &mut new[..])?;
                new
            }
        } else {
            entry(&mut archive, name, goal.size)?
        };
        goal.verify(&bytes)?;
        let mut file = File::create_new(output.join(name))?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    Ok(())
}
