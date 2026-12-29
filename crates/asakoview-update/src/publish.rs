//! 只在发布与隔离测试中编译。先冻结附件，再编译安装器，最后依次签 v1 原件和引用它的 v2。
//! 制包和终检都走客户端的还原器，不用重编的历史源码冒充已发布字节。
#[cfg(feature = "publisher")]
pub use crate::transport::{offline, offline_offer, offline_patch};
use crate::{REPO, package::*, v2::*};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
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
        // 便携包保留标准 Deflate，发布时多做匹配，不引入新解码器或改变旧版更新协议。
        SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(9)),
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
    for role in roles {
        let path = root.join(role);
        let blob = Blob::file(&path)?;
        ensure!(blob.valid(), "无效的 {role}");
        entry(&mut zip, role, &path)?;
        targets.push(Target {
            role: role.clone(),
            blob,
            archive: None,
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

/// 旧 v2 不能让两个角色共用一个附件。v1 只列出双核心，声明要从已认证的便携包比对。
fn changed_role(
    m: &Manifest,
    v2: &ManifestV2,
    old: &Manifest,
    dir: &Path,
) -> Result<Option<usize>> {
    let index = match (old.files[0] != m.files[0], old.files[1] != m.files[1]) {
        (true, false) => 0,
        (false, true) => 1,
        _ => return Ok(None),
    };
    let mut zip = ZipArchive::new(File::open(dir.join(full_name(&old.version)))?)?;
    if zip.len() != v2.targets.len() {
        return Ok(None);
    }
    for t in &v2.targets {
        if FILES.contains(&t.role.as_str()) {
            continue;
        }
        let Some(i) = zip.index_for_name(&t.role) else {
            return Ok(None);
        };
        let entry = zip.by_index(i)?;
        if entry.size() != t.blob.size || Blob::stream(entry)? != t.blob {
            return Ok(None);
        }
    }
    Ok(Some(index))
}

fn write_patch(file: &mut File, role: &str, base: &[u8], new: &[u8]) -> Result<()> {
    let mut zip = ZipWriter::new(file);
    zip.start_file(
        format!("{role}.bsdiff"),
        SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
    )?;
    qbsdiff::Bsdiff::new(base, new).compare(&mut zip)?;
    zip.finish()?;
    Ok(())
}

fn make_patch(
    file: &mut File,
    i: usize,
    old: &Manifest,
    source: &Path,
    m: &Manifest,
    root: &Path,
) -> Result<u64> {
    let role = FILES[i];
    write_patch(
        file,
        role,
        &baseline(&source.join(role), &old.files[i], &mut || true)?,
        &baseline(&root.join(role), &m.files[i], &mut || true)?,
    )?;
    Ok(file.metadata()?.len())
}

fn add_base(
    out: &Path,
    root: &Path,
    m: &mut Manifest,
    v2: &mut ManifestV2,
    old: &Manifest,
    dir: &Path,
) -> Result<()> {
    let Some(i) = changed_role(m, v2, old, dir)? else {
        println!("没有单一核心变更或许可文件有变化，仅发布完整包");
        return Ok(());
    };
    let source = original(old, dir)?;
    let role = FILES[i];
    let mut candidate = tempfile::NamedTempFile::new_in(out)?;
    if make_patch(candidate.as_file_mut(), i, old, source.path(), m, root)? >= m.full.size {
        println!("差分不小于便携包，仅发布完整包");
        return Ok(());
    }
    let name = patch_name(&old.version, &m.version);
    let delta = Delta {
        from: old.version.clone(),
        base: old.files.clone(),
        archive: Blob::file(candidate.path())?,
    };
    // v1 还原器会重建被打补丁的一项，同时复验复用的另一项。
    stage(
        candidate.path(),
        m,
        Some(&delta),
        source.path(),
        tempfile::tempdir()?.path(),
        &mut || true,
    )?;
    candidate.persist_noclobber(out.join(&name))?;
    println!(
        "v{} → v{} {role}：{} B，已还原",
        old.version, m.version, delta.archive.size
    );
    v2.deltas.push(DeltaV2 {
        role: role.into(),
        from_version: old.version.clone(),
        source_size: old.files[i].size,
        source_sha256: old.files[i].sha256.clone(),
        target_sha256: m.files[i].sha256.clone(),
        archive: Asset {
            filename: name,
            blob: delta.archive.clone(),
        },
    });
    m.delta = Some(delta);
    Ok(())
}

type Bases = BTreeMap<semver::Version, (Manifest, PathBuf)>;

/// 点名的目录逐一认证；历史终检扫描时只需要清单引用的原始 ZIP。
fn bases(
    v: &str,
    preferred: Option<&Path>,
    extra: &[PathBuf],
    scan: Option<&Path>,
    needed: impl Fn(&str) -> bool,
) -> Result<Bases> {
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
        if !explicit && (old >= target || !needed(&m.version)) {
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
        // 同一版可能在显式目录和扫描目录同时出现，保留最先点名的原件。
        bases.entry(old).or_insert_with(|| (m, dir.to_path_buf()));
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

fn selected<'a>(bases: &'a Bases, dir: &Path) -> Result<&'a (Manifest, PathBuf)> {
    bases
        .values()
        .find(|(_, path)| path == dir)
        .context("缺少指定基线")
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
    let bases = bases(v, preferred, extra, scan, |_| true)?;
    // 只有显式使用旧 CLI 的 --base / --scan 才从候选中挑最高版，绝不批量制包。
    let primary = match preferred {
        Some(path) => Some(selected(&bases, path)?),
        None => bases.last_key_value().map(|(_, base)| base),
    };
    let (mut m, mut v2) = complete(root, out, v, &files(root)?)?;
    if let Some((old, dir)) = primary {
        add_base(out, root, &mut m, &mut v2, old, dir)?;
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

/// 两个签名协议引用同一份 ZIP 时只算一个附件。目录内也不能残留草稿、旧补丁或单件。
fn check_names(out: &Path, m: &Manifest, v2: &ManifestV2) -> Result<()> {
    let mut expected = BTreeSet::from([
        MANIFEST.to_owned(),
        MANIFEST_V2.to_owned(),
        v2.full.portable.filename.clone(),
    ]);
    for a in v2
        .full
        .setup
        .iter()
        .chain(v2.targets.iter().filter_map(|t| t.archive.as_ref()))
        .chain(v2.deltas.iter().map(|d| &d.archive))
    {
        expected.insert(a.filename.clone());
    }
    if let Some(d) = &m.delta {
        expected.insert(patch_name(&d.from, &m.version));
    }
    for item in fs::read_dir(out)? {
        let item = item?;
        let name = item.file_name();
        ensure!(
            item.file_type()?.is_file() && expected.remove(name.to_str().context("附件名无效")?),
            "多余或非法的发行附件：{}",
            name.to_string_lossy()
        );
    }
    ensure!(expected.is_empty(), "缺少发行附件：{expected:?}");
    Ok(())
}

fn check_targets(out: &Path, v2: &ManifestV2) -> Result<()> {
    v2.legacy_manifest
        .as_ref()
        .context("缺少旧协议入口")?
        .blob
        .check(&out.join(MANIFEST))?;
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
        if let Some(a) = &t.archive {
            a.blob.check(&out.join(&a.filename))?;
            let mut single = ZipArchive::new(File::open(out.join(&a.filename))?)?;
            ensure!(single.len() == 1, "单件内容不匹配");
            extract(
                &mut single,
                &t.role,
                &temp.path().join("single"),
                &t.blob,
                &mut || true,
            )?;
        }
    }
    Ok(())
}

fn check_compact(m: &Manifest, v2: &ManifestV2, old: &Manifest, dir: &Path) -> Result<()> {
    let delta = m.delta.as_ref().context("v1 缺少共用补丁")?;
    let [d] = v2.deltas.as_slice() else {
        anyhow::bail!("v2 必须恰有一个共用补丁");
    };
    let i = changed_role(m, v2, old, dir)?.context("多文件变化或没有变化，不应发布增量")?;
    ensure!(
        delta.from == old.version
            && delta.base == old.files
            && delta.archive.size < m.full.size
            && d.from_version == old.version
            && d.role == FILES[i]
            && d.source() == old.files[i]
            && d.archive.filename == patch_name(&old.version, &m.version)
            && d.archive.blob == delta.archive,
        "双清单未共用指定基线的有效补丁"
    );
    Ok(())
}

/// 仅还原清单声明的路线。历史发布可能有多条 v2 补丁，以及一个单独的 v1 双条目包。
fn check_deltas(out: &Path, m: &Manifest, v2: &ManifestV2, bases: &Bases) -> Result<()> {
    let compact = v2.targets.iter().all(|t| t.archive.is_none());
    let versions = v2
        .deltas
        .iter()
        .map(|d| &d.from_version)
        .chain(m.delta.iter().map(|d| &d.from))
        .collect::<BTreeSet<_>>();
    for from in versions {
        let (old, dir) = bases
            .get(&version(from)?)
            .with_context(|| format!("终检缺少原始基线：v{from}"))?;
        if compact {
            check_compact(m, v2, old, dir)?;
        }
        let source = original(old, dir)?;
        if let Some(d) = &m.delta
            && &d.from == from
        {
            ensure!(d.base == old.files, "v1 补丁基线不匹配");
            let path = out.join(patch_name(from, &m.version));
            d.archive.check(&path)?;
            stage(
                &path,
                m,
                Some(d),
                source.path(),
                tempfile::tempdir()?.path(),
                &mut || true,
            )?;
            if compact {
                // 已核对两份清单同源、同目标、同归档，stage 已调用同一个客户端 patch。
                ensure!(
                    ZipArchive::new(File::open(path)?)?.len() == 1,
                    "共用补丁含多余条目"
                );
                continue;
            }
        }
        for d in v2.deltas.iter().filter(|d| &d.from_version == from) {
            let i = FILES
                .iter()
                .position(|&r| r == d.role)
                .context("未知补丁角色")?;
            ensure!(d.source() == old.files[i], "v2 补丁基线不匹配");
            let path = out.join(&d.archive.filename);
            d.archive.blob.check(&path)?;
            let base = baseline(&source.path().join(&d.role), &old.files[i], &mut || true)?;
            patch(
                &mut ZipArchive::new(File::open(path)?)?,
                &d.role,
                &base,
                &tempfile::tempdir()?.path().join(&d.role),
                &m.files[i],
                &mut || true,
            )?;
        }
    }
    Ok(())
}

/// 对照发布者点名的上一版，防止签名和附件一起遗漏了本该提供的补丁。
fn check_release(
    out: &Path,
    m: &Manifest,
    v2: &ManifestV2,
    previous: Option<&(Manifest, PathBuf)>,
) -> Result<()> {
    ensure!(
        v2.targets.iter().all(|t| t.archive.is_none()),
        "常规发布禁止单件附件"
    );
    let Some((old, dir)) = previous else {
        ensure!(
            m.delta.is_none() && v2.deltas.is_empty(),
            "未指定上一版，不能发布增量"
        );
        return Ok(());
    };
    if let Some(d) = &m.delta {
        ensure!(d.from == old.version, "增量补丁不属于指定的上一版");
    } else if let Some(i) = changed_role(m, v2, old, dir)? {
        // 只有“可做单项差分却选择全量”的特例需要重新测量，普通发布不重复计算。
        let source = original(old, dir)?;
        let target = original(m, out)?;
        let size = make_patch(
            &mut tempfile::tempfile()?,
            i,
            old,
            source.path(),
            m,
            target.path(),
        )?;
        ensure!(size >= m.full.size, "遗漏了有收益的上一版补丁");
    }
    Ok(())
}

fn verify_inner(
    out: &Path,
    preferred: Option<&Path>,
    extra: &[PathBuf],
    scan: Option<&Path>,
    production: bool,
) -> Result<()> {
    let m = read(out)?;
    let v2 = ManifestV2::verify(&fs::read(out.join(MANIFEST_V2))?, key()?)?;
    ensure!(v2.compatible(&m), "两份清单目标不一致");
    check_names(out, &m, &v2)?;
    check_targets(out, &v2)?;
    let scan = scan.filter(|_| m.delta.is_some() || !v2.deltas.is_empty());
    let bases = bases(&m.version, preferred, extra, scan, |v| {
        m.delta.as_ref().is_some_and(|d| d.from == v)
            || v2.deltas.iter().any(|d| d.from_version == v)
    })?;
    let singles = v2.targets.iter().filter(|t| t.archive.is_some()).count();
    if production {
        let previous = preferred.map(|dir| selected(&bases, dir)).transpose()?;
        check_release(out, &m, &v2, previous)?;
    }
    check_deltas(out, &m, &v2, &bases)?;
    println!(
        "已验签并复核 {} 个受管文件、{} 个 v2 补丁和 {singles} 份单件",
        v2.targets.len(),
        v2.deltas.len()
    );
    Ok(())
}

/// 发布通道即使不指定基线也要求双清单，不自动搜索目录或退到 v1 单清单验收。
pub fn verify_release(out: &Path, previous: Option<&Path>, history: &[PathBuf]) -> Result<()> {
    verify_inner(out, previous, history, None, true)
}

pub fn verify_many(
    out: &Path,
    preferred: Option<&Path>,
    extra: &[PathBuf],
    scan: Option<&Path>,
) -> Result<()> {
    verify_inner(out, preferred, extra, scan, false)
}

pub fn verify(dir: &Path) -> Result<()> {
    if dir.join(MANIFEST_V2).is_file() {
        return verify_many(dir, None, &[], dir.parent());
    }
    let m = read(dir)?;
    // 仅 v2 发布之前的历史原件允许单清单，避免把漏传 v2 的新版当成旧包放行。
    ensure!(
        version(&m.version)? < semver::Version::new(1, 4, 0),
        "缺少 update-v2.json"
    );
    if let Some(d) = m.delta {
        d.archive
            .check(&dir.join(patch_name(&d.from, &m.version)))?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn pack(root: &Path, out: &Path, v: &str, old: Option<Manifest>) -> Result<Manifest> {
    let (mut m, mut v2) = complete(root, out, v, &FILES.map(String::from))?;
    if let Some(older) = old {
        add_base(out, root, &mut m, &mut v2, &older, out)?;
    }
    Ok(m)
}

#[cfg(test)]
mod tests;
