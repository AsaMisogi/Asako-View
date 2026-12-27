//! 只在发布与隔离测试中编译。先冻结附件，再编译安装器，最后依次签 v1 原件和引用它的 v2。
//! 制包和终检都走客户端的还原器，不用重编的历史源码冒充已发布字节。
#[cfg(feature = "publisher")]
pub use crate::transport::{offline, offline_patch};
use crate::{REPO, package::*, v2::*};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

fn key() -> Result<&'static str> {
    option_env!("ASAKOVIEW_UPDATE_KEY").context("缺少正式发布公钥")
}
fn read(dir: &Path) -> Result<Manifest> {
    let m = manifest(&fs::read(dir.join(MANIFEST))?, Some(key()?))?;
    m.full.check(&dir.join(full_name(&m.version)))?;
    Ok(m)
}
fn asset(dir: &Path, filename: String) -> Result<Asset> {
    Ok(Asset {
        blob: Blob::file(&dir.join(&filename))?,
        filename,
    })
}
fn entry(zip: &mut ZipWriter<File>, name: &str, source: &Path) -> Result<()> {
    zip.start_file(
        name,
        SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
    )?;
    io::copy(&mut File::open(source)?, zip)?;
    Ok(())
}
fn files(root: &Path) -> Result<Vec<String>> {
    let mut roles = FILES.map(String::from).to_vec();
    roles.push("PDFium/LICENSE".into());
    for item in fs::read_dir(root.join("PDFium/licenses"))? {
        let item = item?;
        let name = format!(
            "PDFium/licenses/{}",
            item.file_name().to_str().context("许可证名称无效")?
        );
        ensure!(
            valid_role(&name) && item.file_type()?.is_file(),
            "非法许可证文件：{name}"
        );
        roles.push(name);
    }
    roles[3..].sort();
    Ok(roles)
}

fn complete(root: &Path, out: &Path, v: &str, roles: &[String]) -> Result<(Manifest, ManifestV2)> {
    version(v)?;
    let mut zip = ZipWriter::new(File::create_new(out.join(full_name(v)))?);
    let mut targets = vec![];
    for (i, role) in roles.iter().enumerate() {
        let path = root.join(role);
        let blob = Blob::file(&path)?;
        ensure!(blob.valid(), "无效的 {role}");
        entry(&mut zip, role, &path)?;
        let name = format!("AsakoView-v{v}-file-{i}.zip");
        let mut single = ZipWriter::new(File::create_new(out.join(&name))?);
        entry(&mut single, role, &path)?;
        single.finish()?;
        targets.push(Target {
            role: role.clone(),
            blob,
            archive: Some(asset(out, name)?),
        });
    }
    zip.finish()?;
    let portable = asset(out, full_name(v))?;
    let m = Manifest {
        repo: REPO.into(),
        version: v.into(),
        files: [targets[0].blob.clone(), targets[1].blob.clone()],
        full: portable.blob.clone(),
        delta: None,
    };
    let v2 = ManifestV2 {
        schema: 2,
        purpose: PURPOSE.into(),
        repo: REPO.into(),
        version: v.into(),
        full: Full {
            portable,
            setup: None,
        },
        targets,
        deltas: vec![],
        legacy_manifest: None,
    };
    Ok((m, v2))
}

fn add_base(
    out: &Path,
    root: &Path,
    m: &mut Manifest,
    v2: &mut ManifestV2,
    older: &Manifest,
    source: &Path,
    legacy: bool,
) -> Result<()> {
    ensure!(
        version(&older.version)? < version(&m.version)?,
        "基线必须是更早的版本"
    );
    let verify = tempfile::tempdir()?;
    let mut patches = vec![];
    for (i, role) in FILES.iter().enumerate() {
        let goal = &m.files[i];
        let old = &older.files[i];
        if old == goal {
            continue;
        }
        let base = baseline(&source.join(role), old, &mut || true)?;
        let new = baseline(&root.join(role), goal, &mut || true)?;
        let name = format!("AsakoView-v{}-to-v{}-{i}.zip", older.version, m.version);
        let mut zip = ZipWriter::new(File::create_new(out.join(&name))?);
        let member = format!("{role}.bsdiff");
        zip.start_file(
            &member,
            SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
        )?;
        qbsdiff::Bsdiff::new(&base, &new).compare(&mut zip)?;
        zip.finish()?;
        let mut zip = ZipArchive::new(File::open(out.join(&name))?)?;
        patch(
            &mut zip,
            role,
            &base,
            &verify.path().join(role),
            goal,
            &mut || true,
        )?;
        patches.push((name.clone(), member));
        let archive = asset(out, name)?;
        println!(
            "v{} → v{} {role}：{} B，已还原",
            older.version, m.version, archive.blob.size
        );
        v2.deltas.push(DeltaV2 {
            role: role.to_string(),
            from_version: older.version.clone(),
            source_size: old.size,
            source_sha256: old.sha256.clone(),
            target_sha256: goal.sha256.clone(),
            archive,
        });
    }
    if legacy && !patches.is_empty() {
        // 仅一个文件变化时复用同一份附件；两文件均变时按旧协议合成双条目 ZIP。
        let name = patch_name(&older.version, &m.version);
        let path = out.join(&name);
        if patches.len() == 1 {
            fs::rename(out.join(&patches[0].0), &path)?;
            v2.deltas.last_mut().unwrap().archive.filename = name;
        } else {
            let mut zip = ZipWriter::new(File::create_new(&path)?);
            for (file, member) in patches {
                let mut src = ZipArchive::new(File::open(out.join(file))?)?;
                zip.raw_copy_file(src.by_name(&member)?)?;
            }
            zip.finish()?;
        }
        let archive = Blob::file(&path)?;
        if archive.size < m.full.size {
            let delta = Delta {
                from: older.version.clone(),
                base: older.files.clone(),
                archive,
            };
            stage(
                &path,
                m,
                Some(&delta),
                source,
                tempfile::tempdir()?.path(),
                &mut || true,
            )?;
            m.delta = Some(delta);
        } else if !v2
            .deltas
            .iter()
            .any(|d| out.join(&d.archive.filename) == path)
        {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// 明确点名的目录出错必须失败；扫描时跳过其他仓库/密钥，已认证基线的 ZIP 损坏则停止。
fn bases(
    v: &str,
    preferred: Option<&Path>,
    extra: &[PathBuf],
    scan: Option<&Path>,
) -> Result<BTreeMap<semver::Version, (Manifest, PathBuf)>> {
    let mut bases = BTreeMap::new();
    let target = version(v)?;
    let mut insert = |dir: &Path, explicit: bool| -> Result<()> {
        let raw = fs::read(dir.join(MANIFEST))?;
        let m = match manifest(&raw, Some(key()?)) {
            Ok(m) => m,
            Err(e) if !explicit => {
                eprintln!("跳过未认证目录 {}：{e}", dir.display());
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let old = version(&m.version)?;
        if !explicit && old >= target {
            return Ok(());
        }
        ensure!(old < target, "基线 {} 不早于目标", m.version);
        if let Some((other, prior)) = bases.get(&old) {
            let other: &Manifest = other;
            ensure!(
                other.full == m.full && other.files == m.files,
                "同一版本存在不同发行字节：{old}"
            );
            if dir == prior {
                return Ok(());
            }
        }
        m.full.check(&dir.join(full_name(&m.version)))?;
        bases.insert(old, (m, dir.to_path_buf()));
        Ok(())
    };
    for dir in preferred
        .into_iter()
        .chain(extra.iter().map(PathBuf::as_path))
    {
        insert(dir, true)?;
    }
    if let Some(scan) = scan
        && scan.is_dir()
    {
        for d in fs::read_dir(scan)? {
            let p = d?.path();
            if p.join(MANIFEST).is_file() {
                insert(&p, false)?;
            }
        }
    }
    Ok(bases)
}
fn original(m: &Manifest, dir: &Path) -> Result<tempfile::TempDir> {
    let temp = tempfile::tempdir()?;
    stage(
        &dir.join(full_name(&m.version)),
        m,
        None,
        dir,
        temp.path(),
        &mut || true,
    )?;
    Ok(temp)
}
fn json(path: &Path, data: &impl serde::Serialize) -> Result<()> {
    File::create_new(path)?.write_all(&serde_json::to_vec(data)?)?;
    Ok(())
}

const DRAFT: &str = "draft-v2.json";
pub fn build_many(
    root: &Path,
    out: &Path,
    v: &str,
    preferred: Option<&Path>,
    extra: &[PathBuf],
    scan: Option<&Path>,
) -> Result<()> {
    let bases = bases(v, preferred, extra, scan)?;
    let primary = match preferred {
        Some(d) => Some(read(d)?.version),
        None => bases.last_key_value().map(|(k, _)| k.to_string()),
    };
    let (mut m, mut v2) = complete(root, out, v, &files(root)?)?;
    for (old, dir) in bases.values() {
        let temp = original(old, dir)?;
        add_base(
            out,
            root,
            &mut m,
            &mut v2,
            old,
            temp.path(),
            Some(&old.version) == primary.as_ref(),
        )?;
    }
    v2.validate()?;
    json(&out.join("payload.json"), &m)?;
    json(&out.join(DRAFT), &v2)
}

pub fn build(root: &Path, out: &Path, v: &str, previous: Option<&Path>) -> Result<()> {
    build_many(root, out, v, previous, &[], None)
}

/// 调用方先用既有签名函数封装 v1，再在独立工作目录签 v2，避免覆盖已签原件。
pub fn finalize(out: &Path, signing: &Path) -> Result<()> {
    let m = read(out)?;
    let mut v2: ManifestV2 = serde_json::from_slice(&fs::read(out.join(DRAFT))?)?;
    ensure!(v2.compatible(&m), "两份清单不属于同一构建");
    let setup = setup_name(&m.version);
    if out.join(&setup).try_exists()? {
        v2.full.setup = Some(asset(out, setup)?);
    }
    v2.legacy_manifest = Some(asset(out, MANIFEST.into())?);
    v2.validate()?;
    json(&signing.join("payload.json"), &v2)?;
    fs::remove_file(out.join(DRAFT))?;
    Ok(())
}

pub fn verify_many(
    out: &Path,
    preferred: Option<&Path>,
    extra: &[PathBuf],
    scan: Option<&Path>,
) -> Result<()> {
    let m = read(out)?;
    let v2 = ManifestV2::verify(&fs::read(out.join(MANIFEST_V2))?, key()?)?;
    ensure!(v2.compatible(&m), "两份清单目标不一致");
    v2.legacy_manifest
        .as_ref()
        .context("缺少旧协议入口")?
        .blob
        .check(&out.join(MANIFEST))?;
    ensure!(
        out.join(setup_name(&m.version)).try_exists()? == v2.full.setup.is_some(),
        "安装包未纳入签名"
    );
    if let Some(setup) = &v2.full.setup {
        setup.blob.check(&out.join(&setup.filename))?;
    }
    let mut full = ZipArchive::new(File::open(out.join(&v2.full.portable.filename))?)?;
    ensure!(full.len() == v2.targets.len(), "便携文件表不匹配");
    for t in &v2.targets {
        let temp = tempfile::tempdir()?;
        extract(
            &mut full,
            &t.role,
            &temp.path().join("full"),
            &t.blob,
            &mut || true,
        )?;
        let a = t.archive.as_ref().context("缺少单件")?;
        a.blob.check(&out.join(&a.filename))?;
        let mut single = ZipArchive::new(File::open(out.join(&a.filename))?)?;
        extract(
            &mut single,
            &t.role,
            &temp.path().join("single"),
            &t.blob,
            &mut || true,
        )?;
    }
    let bases = bases(&m.version, preferred, extra, scan)?;
    let mut verified = 0;
    for (old, dir) in bases.values() {
        let source = original(old, dir)?;
        let check = tempfile::tempdir()?;
        for (i, role) in FILES.iter().enumerate() {
            if m.files[i] == old.files[i] {
                continue;
            }
            let d = v2
                .deltas
                .iter()
                .find(|d| {
                    d.role == *role && d.from_version == old.version && d.source() == old.files[i]
                })
                .context("历史版本缺少直达补丁")?;
            let path = out.join(&d.archive.filename);
            d.archive.blob.check(&path)?;
            let base = baseline(&source.path().join(role), &old.files[i], &mut || true)?;
            patch(
                &mut ZipArchive::new(File::open(path)?)?,
                role,
                &base,
                &check.path().join(role),
                &m.files[i],
                &mut || true,
            )?;
            verified += 1;
        }
        if let Some(d) = &m.delta
            && d.from == old.version
        {
            let path = out.join(patch_name(&d.from, &m.version));
            d.archive.check(&path)?;
            stage(
                &path,
                &m,
                Some(d),
                source.path(),
                tempfile::tempdir()?.path(),
                &mut || true,
            )?;
        }
    }
    ensure!(
        verified == v2.deltas.len()
            && m.delta
                .as_ref()
                .is_none_or(|d| bases.values().any(|(o, _)| o.version == d.from)),
        "终检缺少原始基线"
    );
    println!(
        "已验签并复核 {} 个历史版本、{verified} 个直达补丁和 {} 份单件",
        bases.len(),
        v2.targets.len()
    );
    Ok(())
}

pub fn verify(dir: &Path) -> Result<()> {
    if dir.join(MANIFEST_V2).is_file() {
        return verify_many(dir, None, &[], dir.parent());
    }
    let m = read(dir)?;
    if let Some(d) = m.delta {
        d.archive
            .check(&dir.join(patch_name(&d.from, &m.version)))?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn pack(
    root: &Path,
    out: &Path,
    v: &str,
    old: Option<(Manifest, &Path)>,
) -> Result<Manifest> {
    let (mut m, mut v2) = complete(root, out, v, &FILES.map(String::from))?;
    if let Some((older, path)) = old {
        add_base(out, root, &mut m, &mut v2, &older, path, true)?;
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multiple_historical_archives_are_reconstructed_directly() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let out = temp.path();
        let root = out.join("new");
        fs::create_dir_all(root.join("PDFium/licenses"))?;
        fs::write(root.join("PDFium/LICENSE"), "license")?;
        fs::write(root.join(FILES[1]), "stable")?;
        let new = (0..8192u64)
            .flat_map(|i| i.wrapping_mul(0x9e3779b97f4a7c15).to_le_bytes())
            .collect::<Vec<_>>();
        fs::write(root.join(EXE), &new)?;
        let (mut current, mut m) = complete(&root, out, "3.0.0", &files(&root)?)?;
        for (i, v) in ["1.0.0", "1.2.0", "2.4.0"].iter().enumerate() {
            let source = out.join(v);
            fs::create_dir(&source)?;
            let mut data = new.clone();
            data.splice(i..i + 5, v.bytes());
            fs::write(source.join(EXE), &data)?;
            fs::write(source.join(FILES[1]), "stable")?;
            let old = pack(&source, out, v, None)?;
            let original = original(&old, out)?;
            add_base(
                out,
                &root,
                &mut current,
                &mut m,
                &old,
                original.path(),
                i == 2,
            )?;
            let d = m.deltas.last().unwrap();
            let mut zip = ZipArchive::new(File::open(out.join(&d.archive.filename))?)?;
            let path = out.join(format!("{i}.bin"));
            patch(&mut zip, EXE, &data, &path, &m.targets[0].blob, &mut || {
                true
            })?;
            assert_eq!(fs::read(path)?, new);
        }
        m.validate()?;
        assert_eq!(m.deltas.len(), 3);
        assert_eq!(current.delta.unwrap().from, "2.4.0");
        Ok(())
    }

    #[test]
    fn streaming_patch_cancel_and_bad_digest_do_not_leave_partial_exe() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let base = vec![1; 512 * 1024];
        let target = vec![2; 512 * 1024];
        let mut archive = ZipWriter::new(File::create_new(dir.join("patch.zip"))?);
        archive.start_file(format!("{EXE}.bsdiff"), SimpleFileOptions::default())?;
        qbsdiff::Bsdiff::new(&base, &target).compare(&mut archive)?;
        archive.finish()?;
        let mut zip = ZipArchive::new(File::open(dir.join("patch.zip"))?)?;
        let path = dir.join("result.bin");
        let mut count = 0;
        let error = patch(
            &mut zip,
            EXE,
            &base,
            &path,
            &Blob::read(&target),
            &mut || {
                count += 1;
                count < 5
            },
        )
        .unwrap_err();
        assert!(error.is::<crate::Cancelled>() && !path.exists());
        assert!(
            patch(&mut zip, EXE, &base, &path, &Blob::read(&base), &mut || {
                true
            })
            .is_err()
        );
        assert_eq!(fs::read_dir(dir)?.count(), 1);
        Ok(())
    }
}
