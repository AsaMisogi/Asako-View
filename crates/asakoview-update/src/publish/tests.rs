use super::*;

const NOTICE: &str = "PDFium/licenses/0.txt";

fn fixture(root: &Path, v: &str) -> Result<()> {
    fs::create_dir_all(root.join("PDFium/licenses"))?;
    fs::write(root.join("PDFium/LICENSE"), "license")?;
    for i in 0..20 {
        fs::write(root.join(format!("PDFium/licenses/{i}.txt")), "notice")?;
    }
    fs::write(root.join(FILES[1]), "stable")?;
    let mut data = (0..4096u64)
        .flat_map(|i| i.wrapping_mul(0x9e3779b97f4a7c15).to_le_bytes())
        .collect::<Vec<_>>();
    data[..v.len()].copy_from_slice(v.as_bytes());
    fs::write(root.join(EXE), data)?;
    Ok(())
}

// 单测从验签后的清单开始；临时密钥双签和完整命令行由 test-update.ps1 运行。
fn finish(out: &Path, m: &Manifest, v2: &mut ManifestV2) -> Result<()> {
    let setup = setup_name(&m.version);
    fs::write(out.join(&setup), vec![42; 16384])?;
    v2.full.setup = Some(asset(out, setup)?);
    json(&out.join(MANIFEST), m)?;
    v2.legacy_manifest = Some(asset(out, MANIFEST.into())?);
    v2.validate()?;
    assert!(v2.compatible(m));
    json(&out.join(MANIFEST_V2), v2)?;
    check_names(out, m, v2)?;
    check_targets(out, v2)
}

#[test]
fn compact_five_share_one_patch_and_fall_back_before_download() -> Result<()> {
    let root = tempfile::tempdir()?;
    let prev = tempfile::tempdir()?;
    let out = tempfile::tempdir()?;
    let (root, prev, out) = (root.path(), prev.path(), out.path());
    fixture(root, "1.6.0")?;
    let (old, _) = complete(root, prev, "1.6.0", &files(root)?)?;
    fixture(root, "1.7.0")?;
    let (mut m, mut v2) = complete(root, out, "1.7.0", &files(root)?)?;
    add_base(out, root, &mut m, &mut v2, &old, prev)?;
    finish(out, &m, &mut v2)?;
    let bases = Bases::from([(version(&old.version)?, (old.clone(), prev.to_owned()))]);
    check_deltas(out, &m, &v2, &bases)?;
    let patch = "AsakoView-v1.6.0-to-v1.7.0-win64.zip";
    assert_eq!(fs::read_dir(out)?.count(), 5);
    for name in [
        "AsakoView-v1.7.0-Setup-x64.exe",
        "AsakoView-v1.7.0-win64.zip",
        patch,
        MANIFEST,
        MANIFEST_V2,
    ] {
        assert!(out.join(name).is_file());
    }
    let payload = serde_json::to_value(&v2)?;
    let targets = payload["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 23);
    assert!(
        targets
            .iter()
            .all(|t| t.get("archive") == Some(&serde_json::Value::Null))
    );
    assert!(!payload.to_string().contains("-file-"));
    let [d] = v2.deltas.as_slice() else {
        panic!("应只有一个补丁")
    };
    assert_eq!(d.archive.filename, patch);
    assert_eq!(d.archive.blob, m.delta.as_ref().unwrap().archive);

    let mut local = inventory(root, &v2);
    local.insert(EXE.into(), old.files[0].clone());
    for (kind, helper) in [
        (InstallKind::Installed, HelperKind::V2),
        (InstallKind::Installed, HelperKind::Legacy),
        (InstallKind::PortableWritable, HelperKind::Unavailable),
    ] {
        let UpdatePlan::Incremental {
            files,
            legacy_manifest,
        } = plan(&v2, kind, helper, &local)
        else {
            panic!("干净的上一版应选增量");
        };
        assert_eq!(legacy_manifest.is_some(), helper == HelperKind::Legacy);
        assert_eq!(files[0].action, FileAction::Patch(d.clone()));
        assert!(files[1..].iter().all(|f| f.action == FileAction::Keep));
        let full = full_plan(&v2, kind);
        for role in [FILES[1], "PDFium/LICENSE", NOTICE] {
            let mut missing = local.clone();
            missing.remove(role);
            assert_eq!(plan(&v2, kind, helper, &missing), full);
        }
        for v in ["1.4.0", "1.5.0", "1.5.1", "1.5.2", "same-version-rebuild"] {
            let mut other = local.clone();
            other.insert(EXE.into(), Blob::read(v.as_bytes()));
            assert_eq!(plan(&v2, kind, helper, &other), full);
        }
    }
    assert!(matches!(
        plan(&v2, InstallKind::Installed, HelperKind::Unavailable, &local),
        UpdatePlan::FullSetup(_)
    ));
    assert!(matches!(
        plan(
            &v2,
            InstallKind::ManualOnly,
            HelperKind::Unavailable,
            &local
        ),
        UpdatePlan::ManualDownload(_)
    ));

    let mut smaller_setup = v2.clone();
    smaller_setup.full.setup.as_mut().unwrap().blob.size = d.archive.blob.size;
    assert!(matches!(
        plan(
            &smaller_setup,
            InstallKind::Installed,
            HelperKind::V2,
            &local
        ),
        UpdatePlan::FullSetup(_)
    ));

    // 目录多件、等量错件、缺件及清单悬空都必须被拒绝。
    assert!(check_deltas(out, &m, &v2, &Bases::new()).is_err());
    let mut wrong = v2.clone();
    wrong.deltas[0].archive.filename = "AsakoView-v1.6.0-to-v1.7.0-0.zip".into();
    assert!(check_deltas(out, &m, &wrong, &bases).is_err());
    wrong.deltas.clear();
    assert!(check_deltas(out, &m, &wrong, &bases).is_err());
    let mut omitted = m.clone();
    omitted.delta = None;
    let previous = bases.values().next();
    assert!(check_release(out, &omitted, &wrong, previous).is_err());
    assert!(check_release(out, &m, &v2, None).is_err());
    check_release(out, &m, &v2, previous)?;
    let extra = out.join("AsakoView-v1.7.0-file-0.zip");
    fs::write(&extra, "stray")?;
    assert!(check_names(out, &m, &v2).is_err());
    fs::remove_file(out.join(patch))?;
    assert!(check_names(out, &m, &v2).is_err());
    fs::remove_file(extra)?;
    assert!(check_names(out, &m, &v2).is_err());
    Ok(())
}

#[test]
fn full_only_for_no_base_no_change_multiple_changes_or_different_notices() -> Result<()> {
    let root = tempfile::tempdir()?;
    let prev = tempfile::tempdir()?;
    let (root, prev) = (root.path(), prev.path());
    fixture(root, "1.6.0")?;
    let (old, _) = complete(root, prev, "1.6.0", &files(root)?)?;
    for case in [
        "no base",
        "unchanged",
        "two cores",
        "no savings",
        "notice",
        "renamed",
        "added",
        "removed",
    ] {
        let out = tempfile::tempdir()?;
        let out = out.path();
        fixture(
            root,
            if case == "unchanged" {
                "1.6.0"
            } else {
                "1.7.0"
            },
        )?;
        let extra = root.join("PDFium/licenses/new.txt");
        match case {
            "two cores" => fs::write(root.join(FILES[1]), "updated")?,
            "no savings" => {
                // 相邻短块成对出现，便携包的 DEFLATE 比整段换新的 BSDIFF40 更小。
                let data = (0..8192u64)
                    .flat_map(|i| {
                        let block = i.wrapping_mul(0x7ac24b0394d49bc5).to_le_bytes();
                        block.into_iter().chain(block)
                    })
                    .collect::<Vec<_>>();
                fs::write(root.join(EXE), data)?;
            }
            "notice" => fs::write(root.join(NOTICE), "edited")?,
            "renamed" => fs::rename(root.join(NOTICE), &extra)?,
            "added" => fs::write(&extra, "new")?,
            "removed" => fs::remove_file(root.join(NOTICE))?,
            _ => {}
        }
        let (mut m, mut v2) = complete(root, out, "1.7.0", &files(root)?)?;
        if case != "no base" {
            add_base(out, root, &mut m, &mut v2, &old, prev)?;
        }
        finish(out, &m, &mut v2)?;
        assert!(m.delta.is_none() && v2.deltas.is_empty(), "{case}");
        assert_eq!(fs::read_dir(out)?.count(), 4, "{case}");
        let base = (case != "no base").then(|| (old.clone(), prev.to_owned()));
        check_release(out, &m, &v2, base.as_ref())?;
        if extra.exists() {
            fs::remove_file(extra)?;
        }
    }
    Ok(())
}

#[test]
fn multiple_historical_archives_are_reconstructed_directly() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("source");
    let out = temp.path().join("release");
    fs::create_dir(&out)?;
    fixture(&root, "1.6.0")?;
    let (mut m, mut v2) = complete(&root, &out, "1.6.0", &files(&root)?)?;
    let new = fs::read(root.join(EXE))?;
    // 旧版 23 个单件、8 份历史差分和 1 份 v1/v2 共用差分，仅测试样本生成这种布局。
    for (i, t) in v2.targets.iter_mut().enumerate() {
        let name = format!("AsakoView-v1.6.0-file-{i}.zip");
        let mut zip = ZipWriter::new(File::create_new(out.join(&name))?);
        entry(&mut zip, &t.role, &root.join(&t.role))?;
        zip.finish()?;
        t.archive = Some(asset(&out, name)?);
    }
    let mut bases = Bases::new();
    for v in [
        "1.0.0", "1.1.0", "1.3.1", "1.3.2", "1.3.3", "1.4.0", "1.5.0", "1.5.1", "1.5.2",
    ] {
        let dir = temp.path().join(v);
        fs::create_dir(&dir)?;
        fixture(&root, v)?;
        let (old, _) = complete(&root, &dir, v, &files(&root)?)?;
        let shared = v == "1.5.2";
        let name = if shared {
            patch_name(v, &m.version)
        } else {
            format!("AsakoView-v{v}-to-v1.6.0-0.zip")
        };
        write_patch(
            &mut File::create_new(out.join(&name))?,
            EXE,
            &fs::read(root.join(EXE))?,
            &new,
        )?;
        let archive = asset(&out, name)?;
        if shared {
            m.delta = Some(Delta {
                from: v.into(),
                base: old.files.clone(),
                archive: archive.blob.clone(),
            });
        }
        v2.deltas.push(DeltaV2 {
            role: EXE.into(),
            from_version: v.into(),
            source_size: old.files[0].size,
            source_sha256: old.files[0].sha256.clone(),
            target_sha256: m.files[0].sha256.clone(),
            archive,
        });
        bases.insert(version(v)?, (old, dir));
    }
    finish(&out, &m, &mut v2)?;
    assert_eq!(fs::read_dir(&out)?.count(), 36);
    check_deltas(&out, &m, &v2, &bases)?;
    bases.remove(&version("1.0.0")?);
    assert!(check_deltas(&out, &m, &v2, &bases).is_err());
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
