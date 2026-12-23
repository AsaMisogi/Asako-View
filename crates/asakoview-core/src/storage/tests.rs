use super::*;

#[test]
fn backup_roundtrip_and_automatic_snapshot() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let archive = root.join("书房.asakoviewbak");
    let mut settings = AppConfig {
        ordinary: crate::config::WindowPrefs {
            bars_collapsed: true,
            ..Default::default()
        },
        ..Default::default()
    };
    settings.fonts.ui_font = "黑体".into();
    settings.save(&root.join(SETTINGS))?;
    let mut notes = Notebook::default();
    notes.books.insert("中文.pdf".into(), vec![]);
    notes.save(&root.join(NOTES))?;
    let plugin = root.join("plugins/示例");
    fs::create_dir_all(plugin.join("empty"))?;
    fs::write(plugin.join("asset.bin"), [0, 255])?;
    let manifest = export_from(root, &archive, false)?;
    assert_eq!(inspect_backup(&archive)?, manifest);
    assert_eq!((manifest.annotation_books, manifest.plugin_files), (1, 1));
    AppConfig::default().save(&root.join(SETTINGS))?;
    Notebook::default().save(&root.join(NOTES))?;
    fs::write(plugin.join("extra"), "旧版")?;
    fs::write(plugin.join("asset.bin"), [3])?;
    let result = import_into(root, &archive)?;
    assert_eq!(result.config, settings);
    assert_eq!(AppConfig::load(&root.join(SETTINGS))?, settings);
    assert_eq!(result.notebook, notes);
    assert_eq!(Notebook::load(&root.join(NOTES))?, notes);
    assert_eq!(fs::read(plugin.join("asset.bin"))?, [0, 255]);
    assert!(plugin.join("empty").is_dir() && !plugin.join("extra").exists());
    assert!(result.rollback_path.starts_with(root.join("backups")));
    assert_eq!(inspect_backup(&result.rollback_path)?.plugin_files, 2);
    import_into(root, &result.rollback_path)?;
    assert_eq!(fs::read_to_string(plugin.join("extra"))?, "旧版");
    assert_eq!(AppConfig::load(&root.join(SETTINGS))?, AppConfig::default());
    Ok(())
}

fn fixture(path: &Path, version: u32, settings: &str, notes: &str, extra: &[&str]) -> Result<()> {
    let mut zip = ZipWriter::new(File::create(path)?);
    let m = BackupManifest {
        format_version: version,
        app_version: "0.5.0".into(),
        exported_at_unix: 1,
        annotation_books: 0,
        plugin_files: extra.len(),
    };
    for (name, s) in [
        (MANIFEST, serde_json::to_string(&m)?.as_str()),
        (SETTINGS, settings),
        (NOTES, notes),
    ] {
        zip.start_file(name, options())?;
        zip.write_all(s.as_bytes())?;
    }
    for name in extra {
        zip.start_file(name, options())?;
        zip.write_all(b"test")?;
    }
    zip.finish()?;
    Ok(())
}

#[test]
fn reject_invalid_before_snapshot() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let archive = root.join("bad.asakoviewbak");
    fs::write(&archive, "bad")?;
    fs::write(root.join(SETTINGS), "theme_id='paper'")?;
    assert!(import_into(root, &archive).is_err());
    let notes = "[books]\n";
    for (version, settings, n) in [
        (2, "", notes),
        (1, "theme_id=???", notes),
        (1, "", "books=?"),
    ] {
        fixture(&archive, version, settings, n, &[])?;
        assert!(import_into(root, &archive).is_err());
    }
    for paths in [
        vec!["plugins/../escape"],
        vec!["plugins/..\\escape"],
        vec!["plugins/C:/abc"],
        vec!["/plugins/abc"],
        vec!["plugins/abc:ads"],
        vec!["plugins/NUL.txt"],
        vec!["plugins/a", "plugins/A"],
        vec!["plugins/a", "plugins/a/b"],
        vec!["plugins/a/b", "plugins/a"],
    ] {
        fixture(&archive, 1, "", notes, &paths)?;
        assert!(inspect_backup(&archive).is_err(), "{paths:?}");
    }
    assert_eq!(fs::read_to_string(root.join(SETTINGS))?, "theme_id='paper'");
    assert!(!root.join("backups").exists());
    Ok(())
}

#[test]
fn duplicate_zip_headers_and_oversized_entry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let archive = dir.path().join("invalid.asakoviewbak");
    fixture(&archive, 1, "", "[books]\n", &["plugins/a", "plugins/b"])?;
    // 正常的 ZipWriter 不允许精确重复。等长替换本地头和中央目录中的第二个名字。
    let mut bytes = fs::read(&archive)?;
    let name = b"plugins/b";
    let locations = bytes
        .windows(name.len())
        .enumerate()
        .filter_map(|(i, w)| (w == name).then_some(i))
        .collect::<Vec<_>>();
    assert_eq!(locations.len(), 2);
    for &i in &locations {
        bytes[i + name.len() - 1] = b'a';
    }
    fs::write(&archive, &bytes)?;
    assert!(inspect_backup(&archive).is_err());
    // 伪造 ZIP32 的解压大小，无须真的分配 512 MiB。
    for (&i, delta) in locations.iter().zip([8, 22]) {
        bytes[i + name.len() - 1] = b'b';
        bytes[i - delta..i - delta + 4].copy_from_slice(&(MAX_BYTES as u32 + 1).to_le_bytes());
    }
    fs::write(&archive, &bytes)?;
    let error = inspect_backup(&archive).unwrap_err().to_string();
    assert!(error.contains("512 MiB"), "{error}");
    Ok(())
}

#[test]
fn restore_previous_files_if_directory_commit_fails() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let stage = tempfile::tempdir_in(dir.path())?;
    for name in [SETTINGS, NOTES] {
        fs::write(dir.path().join(name), "old")?;
        fs::write(stage.path().join(name), "new")?;
    }
    fs::create_dir(dir.path().join(PLUGINS))?;
    assert!(install(dir.path(), stage.path()).is_err());
    assert!(dir.path().join(PLUGINS).is_dir());
    for name in [SETTINGS, NOTES] {
        assert_eq!(fs::read_to_string(dir.path().join(name))?, "old");
    }
    Ok(())
}
