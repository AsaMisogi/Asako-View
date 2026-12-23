//! 仅在发布工具及测试中编译。发行基线必须是验签通过的原始 ZIP，不能从旧源码重新构建。
#[cfg(feature = "publisher")]
pub use crate::transport::offline_patch;
use crate::{REPO, package::*};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::Write,
    path::Path,
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

fn archive(dir: &Path, name: &str, blob: &Blob) -> Result<()> {
    read_file(dir, name, blob)?;
    Ok(())
}

fn read(dir: &Path) -> Result<Manifest> {
    let key = option_env!("ASAKOVIEW_UPDATE_KEY").context("缺少正式发布公钥")?;
    let m = manifest(&fs::read(dir.join(MANIFEST))?, Some(key))?;
    archive(dir, &full_name(&m.version), &m.full)?;
    Ok(m)
}

/// 从已签名的上一个版本准备差分所需原始文件。不依赖上上个版本。
pub fn build(root: &Path, output: &Path, version: &str, previous: Option<&Path>) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut old = None;
    if let Some(dir) = previous {
        let m = read(dir)?;
        stage(&dir.join(full_name(&m.version)), &m, None, dir, temp.path())?;
        old = Some((m, temp.path()));
    }
    let manifest = pack(root, output, version, old)?;
    File::create_new(output.join("payload.json"))?.write_all(&serde_json::to_vec(&manifest)?)?;
    Ok(())
}

pub fn verify(dir: &Path) -> Result<()> {
    let m = read(dir)?;
    if let Some(d) = m.delta {
        archive(dir, &patch_name(&d.from, &m.version), &d.archive)?;
    }
    Ok(())
}

pub(crate) fn pack(
    root: &Path,
    output: &Path,
    v: &str,
    old: Option<(Manifest, &Path)>,
) -> Result<Manifest> {
    let target = version(v)?;
    let path = output.join(full_name(v));
    let mut archive = ZipWriter::new(File::create_new(&path)?);
    let mut files = Vec::new();
    for name in FILES {
        let data = fs::read(root.join(name))?;
        ensure!((1..=LIMIT as usize).contains(&data.len()), "无效的 {name}");
        archive.start_file(
            name,
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
        )?;
        archive.write_all(&data)?;
        files.push(Blob::read(&data));
    }
    // PDFium 声明供首次解压使用。更新器仍只按白名单提取两个可执行文件；
    // 不把归档中的任意路径变成更新时的写入目标。
    let notices = root.join("PDFium");
    if notices.is_dir() {
        let mut paths = vec![notices.join("LICENSE")];
        for entry in fs::read_dir(notices.join("licenses"))? {
            let path = entry?.path();
            ensure!(fs::symlink_metadata(&path)?.is_file(), "无效许可证文件");
            paths.push(path);
        }
        paths.sort();
        for path in paths {
            let name = path
                .strip_prefix(root)?
                .to_string_lossy()
                .replace('\\', "/");
            archive.start_file(
                name,
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
            )?;
            archive.write_all(&fs::read(path)?)?;
        }
    }
    archive.finish()?;
    let full = Blob::read(&fs::read(&path)?);
    let mut m = Manifest {
        repo: REPO.into(),
        version: v.into(),
        full,
        files: files.try_into().expect("固定两个文件"),
        delta: None,
    };
    // 发版前必须让同一套客户端代码把压缩包和差分各还原一次。
    stage(&path, &m, None, root, tempfile::tempdir()?.path())?;
    if let Some((older, source)) = old {
        ensure!(version(&older.version)? < target, "新版本号必须递增");
        let patch = output.join(patch_name(&older.version, v));
        let mut archive = ZipWriter::new(File::create_new(&patch)?);
        for (i, name) in FILES.iter().enumerate() {
            if m.files[i] == older.files[i] {
                continue;
            }
            let base = read_file(source, name, &older.files[i])?;
            let new = read_file(root, name, &m.files[i])?;
            // 二进制差分已有 bzip2 压缩。未变化的 DLL 不写入补丁。
            archive.start_file(
                format!("{name}.bsdiff"),
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )?;
            qbsdiff::Bsdiff::new(&base, &new).compare(&mut archive)?;
        }
        archive.finish()?;
        let size = Blob::read(&fs::read(&patch)?);
        if size.size < m.full.size {
            let d = Delta {
                from: older.version,
                base: older.files,
                archive: size,
            };
            stage(&patch, &m, Some(&d), source, tempfile::tempdir()?.path())?;
            m.delta = Some(d);
        } else {
            fs::remove_file(patch)?;
        }
    }
    Ok(m)
}
