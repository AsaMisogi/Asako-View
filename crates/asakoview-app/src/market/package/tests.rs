//! 只操作测试临时目录，不扫描用户插件、不访问 GitHub。
use super::*;
use zip::{ZipWriter, write::SimpleFileOptions};

const SCRIPT: &str = "id='example'\nname='示例'\nversion='1'\nentry='main.rhai'";

fn archive(files: &[(&str, &str)]) -> Result<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, contents) in files {
        if name.ends_with('/') {
            zip.add_directory(*name, SimpleFileOptions::default())?;
        } else {
            zip.start_file(*name, SimpleFileOptions::default())?;
            zip.write_all(contents.as_bytes())?;
        }
    }
    Ok(zip.finish()?.into_inner())
}

#[test]
fn github_archive_is_confined_to_one_plugin() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for path in [
        "root/../outside",
        "root/.asakoview-pending",
        "root/.AsakoView-SOURCE",
        "root/.asakoview-source/file",
        "root/a:NUL",
        "root/CON",
        "root/../../",
        "root/sub\\file",
        "root/theme.TOML",
        "other/a",
        "other/plugin.toml",
    ] {
        let dest = tempfile::tempdir_in(dir.path())?;
        let data = archive(&[
            ("root/plugin.toml", SCRIPT),
            ("root/theme.toml", "theme"),
            (path, ""),
        ])?;
        assert!(
            extract(Cursor::new(data), dest.path(), false).is_err(),
            "{path}"
        );
    }
    assert!(!dir.path().join("outside").exists());
    let data = archive(&[
        ("root/plugin.toml", SCRIPT),
        ("root/theme/theme.toml", "theme"),
    ])?;
    extract(Cursor::new(data), dir.path(), false)?;
    assert_eq!(fs::read(dir.path().join("theme/theme.toml"))?, b"theme");
    Ok(())
}

#[test]
fn reject_links_missing_assets_and_oversized_input() -> Result<()> {
    let user = tempfile::tempdir()?;
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(MANIFEST, SimpleFileOptions::default())?;
    zip.write_all(SCRIPT.as_bytes())?;
    zip.add_symlink("main.rhai", "../main.rhai", SimpleFileOptions::default())?;
    assert!(extract(zip.finish()?, user.path(), true).is_err());
    let src = tempfile::tempdir()?;
    fs::write(src.path().join(MANIFEST), SCRIPT)?;
    let folder = || Source::Folder(src.path().into());
    assert!(prepare(folder(), user.path()).is_err());
    let script = src.path().join("main.rhai");
    fs::File::create_new(&script)?.set_len(LOCAL.bytes + 1)?;
    assert!(prepare(folder(), user.path()).is_err());
    fs::write(&script, "")?;
    fs::write(src.path().join(PENDING), "reserved")?;
    assert!(prepare(folder(), user.path()).is_err());
    fs::remove_file(src.path().join(PENDING))?;
    fs::write(src.path().join(SOURCE), "https://github.com/example/repo")?;
    assert!(prepare(folder(), user.path()).is_err());
    assert!(!user.path().join("plugins").exists());
    Ok(())
}

#[test]
fn local_zip_accepts_flat_or_wrapped_and_requires_activation_even_for_api_one() -> Result<()> {
    for root in ["", "插件-main/"] {
        let user = tempfile::tempdir()?;
        let source = user.path().join("演示.ZIP");
        let data = archive(&[
            (&format!("{root}plugin.toml"), SCRIPT),
            (&format!("{root}main.rhai"), "fn empty(ctx) {{}}"),
            (&format!("{root}资源/"), ""),
            (&format!("{root}资源/文字.txt"), "中文"),
        ])?;
        fs::write(&source, data)?;
        let (guard, item) = prepare(Source::Zip(source.clone()), user.path())?;
        let mut catalog = Catalog::default();
        publish(item, user.path(), &mut catalog)?;
        drop(guard);
        let item = &catalog.installed[0];
        assert!(!item.plugin.enabled && item.plugin.pending && !item.script().unwrap().activated());
        assert!(source.exists());
        assert_eq!(
            fs::read_to_string(item.plugin.directory.join("资源/文字.txt"))?,
            "中文"
        );
        let reloaded = Catalog::discover(&[user.path().join("plugins")], &[]);
        assert!(!reloaded.installed[0].plugin.enabled);
    }
    Ok(())
}

#[test]
fn installed_samples_survive_reload_disabled_and_cannot_overwrite() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut catalog = Catalog::default();
    for item in examples() {
        let (_guard, checked) = prepare(Source::Market(item.clone()), root.path())?;
        assert_eq!(checked.plugin.origin.as_ref(), Some(&item.url()));
        publish(checked, root.path(), &mut catalog)?;
        let (_guard, checked) = prepare(Source::Market(item), root.path())?;
        assert!(publish(checked, root.path(), &mut catalog).is_err());
    }
    let c = Catalog::discover(&[root.path().join("plugins")], &[]);
    assert_eq!(c.installed.len(), examples().len());
    assert!(root.path().join("plugins/pulse/pulse.js").is_file());
    assert!(
        c.installed
            .iter()
            .all(|p| !p.plugin.enabled && p.plugin.pending)
    );
    Ok(())
}

#[test]
fn local_zip_replaces_one_theme_in_place_without_inheriting_origin_or_grants() -> Result<()> {
    let root = tempfile::tempdir()?;
    let user = root.path();
    let plugins = user.join("plugins");
    let id = "matcha-paper-theme";
    let sample_item = examples().into_iter().find(|p| p.id == id).unwrap();
    let (_guard, item) = prepare(Source::Market(sample_item), user)?;
    let mut catalog = Catalog::default();
    publish(item, user, &mut catalog)?;
    catalog.installed[0].plugin.clear_pending()?;
    // 老版本目录名可能与 ID 不同。新包要沿用该路径，不能偷偷创建第二个目录。
    let dir = plugins.join("theme-legacy");
    fs::rename(plugins.join(id), &dir)?;
    fs::write(dir.join("obsolete"), "旧版文件")?;
    let data = user.join("plugin-data/notes");
    fs::create_dir_all(data.parent().unwrap())?;
    fs::write(&data, "保留")?;
    let mut catalog = Catalog::discover(std::slice::from_ref(&plugins), &[]);
    let (manifest, files) = sample(id);
    let updated = manifest.replace("1.0.0", "2.0.0");
    let zip = archive(&[(MANIFEST, &updated), files[0]])?;
    let nested = dir.join("update.zip");
    fs::write(&nested, &zip)?;
    assert!(prepare(Source::Zip(nested.clone()), user).is_err());
    let source = plugins.join("update.zip");
    fs::rename(nested, &source)?;
    let (_guard, item) = prepare(Source::Zip(source.clone()), user)?;
    let (old, backup) = replace(item, user, &mut catalog, 0)?;
    assert!(old.plugin.enabled && old.plugin.origin.is_some());
    assert_eq!(catalog.installed.len(), 1);
    assert_eq!(catalog.installed[0].plugin.directory, dir);
    assert!(!dir.join("obsolete").exists());
    assert!(backup.path().join("theme-legacy/obsolete").is_file());
    backup.close()?;
    assert_eq!(fs::read(&source)?, zip);
    assert_eq!(fs::read_to_string(data)?, "保留");
    let reloaded = Catalog::discover(&[plugins], &[]);
    assert!(reloaded.errors.is_empty());
    assert_eq!(reloaded.installed.len(), 1);
    let plugin = &reloaded.installed[0].plugin;
    assert!(plugin.pending && !plugin.enabled && plugin.origin.is_none());
    assert_eq!(plugin.manifest.version, "2.0.0");
    Ok(())
}

#[test]
fn update_rejects_wrong_target_downgrade_conflict_and_stale_manifests() -> Result<()> {
    let root = tempfile::tempdir()?;
    let user = root.path();
    let source = user.join("source");
    fs::create_dir(&source)?;
    fs::write(source.join("main.rhai"), "")?;
    let old = SCRIPT.replace("version='1'", "version='1.0.0'");
    let candidate = old.replace("1.0.0", "2.0.0");
    let stage = |text: &str| {
        fs::write(source.join(MANIFEST), text)?;
        prepare(Source::Folder(source.clone()), user)
    };
    let mut catalog = Catalog::default();
    let (_guard, item) = stage(&old)?;
    publish(item, user, &mut catalog)?;
    let dir = catalog.installed[0].plugin.directory.clone();
    let (theme, files) = sample("matcha-paper-theme");
    fs::write(source.join(files[0].0), files[0].1)?;
    let (_guard, item) = stage(theme)?;
    publish(item, user, &mut catalog)?;
    for invalid in [
        old.clone(),
        old.replace("1.0.0", "0.9.9"),
        candidate.replace("example", "Example"),
        candidate.replace("example", "other"),
        theme
            .replace("matcha-paper-theme", "example")
            .replace("1.0.0", "2.0.0"),
    ] {
        let (_guard, item) = stage(&invalid)?;
        assert!(replace(item, user, &mut catalog, 0).is_err());
    }
    let (_guard, item) = stage(&candidate)?;
    fs::remove_file(item.plugin.directory.join(PENDING))?;
    assert!(replace(item, user, &mut catalog, 0).is_err());
    let (_guard, item) = stage(&candidate)?;
    let edited = old.replace("示例", "外部编辑");
    fs::write(dir.join(MANIFEST), &edited)?;
    assert!(replace(item, user, &mut catalog, 0).is_err());
    assert_eq!(fs::read_to_string(dir.join(MANIFEST))?, edited);
    assert_eq!(catalog.installed[0].plugin.manifest.version, "1.0.0");
    let (_guard, item) = stage(&candidate)?;
    fs::write(source.join(MANIFEST), &old)?;
    catalog.installed[0].plugin.directory = source.clone();
    assert!(replace(item, user, &mut catalog, 0).is_err());
    assert_eq!(fs::read_to_string(source.join(MANIFEST))?, old);
    Ok(())
}

#[test]
fn failed_promotion_restores_old_directory_or_retains_backup_if_blocked() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("plugins/my-plugin");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join(MANIFEST), SCRIPT)?;
    let blocked = || std::io::Error::other("模拟发布时文件被占用");
    assert!(swap_folder(root.path(), &dir, || Err(blocked())).is_err());
    assert_eq!(fs::read_to_string(dir.join(MANIFEST))?, SCRIPT);
    let failure = swap_folder(root.path(), &dir, || {
        fs::create_dir(&dir)?;
        fs::write(dir.join("other"), "其他进程写入")?;
        Err(blocked())
    })
    .unwrap_err();
    let backup = fs::read_dir(root.path())?
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("my-plugin"))
        .find(|path| path.join(MANIFEST).exists())
        .unwrap();
    assert!(failure.to_string().contains(&backup.display().to_string()));
    assert_eq!(fs::read_to_string(backup.join(MANIFEST))?, SCRIPT);
    assert_eq!(fs::read_to_string(dir.join("other"))?, "其他进程写入");
    Ok(())
}

#[test]
fn publishing_keeps_live_scripts_and_rejects_theme_conflicts_before_commit() -> Result<()> {
    let root = tempfile::tempdir()?;
    let source = root.path().join("source");
    fs::create_dir(&source)?;
    fs::write(source.join(MANIFEST), SCRIPT)?;
    fs::write(
        source.join("main.rhai"),
        "fn probe(ctx) { print(ctx.plugin_dir); }",
    )?;
    let (guard, item) = prepare(Source::Folder(source.clone()), root.path())?;
    let mut catalog = Catalog::default();
    publish(item, root.path(), &mut catalog)?;
    drop(guard);

    // 模拟用户明确启用。首次编译必须从发布位置读取，后续安装不能清掉 AST 和控制台。
    let item = &mut catalog.installed[0];
    fs::remove_file(item.plugin.directory.join(PENDING))?;
    item.plugin.pending = false;
    item.plugin.enabled = true;
    let expected = item.plugin.directory.display().to_string();
    item.script().unwrap().run("probe", Default::default())?;
    let (manifest, files) = sample("matcha-paper-theme");
    let (file, theme) = files[0];
    fs::write(source.join(file), theme)?;
    for id in ["first", "conflict"] {
        fs::write(
            source.join(MANIFEST),
            manifest.replace("matcha-paper-theme", id),
        )?;
        let (_guard, item) = prepare(Source::Folder(source.clone()), root.path())?;
        assert_eq!(
            publish(item, root.path(), &mut catalog).is_ok(),
            id == "first"
        );
    }
    assert!(root.path().join("plugins/first").is_dir());
    assert!(!root.path().join("plugins/conflict").exists());
    let script = catalog.installed[0].script().unwrap();
    assert!(script.activated());
    assert_eq!(script.logs()[0].message, expected);
    Ok(())
}

#[test]
fn uninstall_checks_identity_and_preserves_source_data_and_reinstallation() -> Result<()> {
    let root = tempfile::tempdir()?;
    let source = root.path().join("my-worktree");
    fs::create_dir_all(source.join(".git"))?;
    fs::write(source.join(MANIFEST), SCRIPT)?;
    fs::write(source.join("main.rhai"), "")?;
    let data = root.path().join("view-data/example");
    fs::create_dir_all(&data)?;
    fs::write(data.join("notes"), "保留")?;
    let mut a = AppState::new(true);
    let install = |catalog: &mut Catalog| -> Result<String> {
        let (_guard, item) = prepare(Source::Folder(source.clone()), root.path())?;
        publish(item, root.path(), catalog)
    };
    install(&mut a.mods.catalog)?;
    let old = Removal::capture(0, &a).unwrap();
    assert!(!old.directory.join(".git").exists());
    a.mods.generation += 1;
    assert!(Removal::capture(0, &a).unwrap() != old);
    let mut target = Removal::capture(0, &a).unwrap();
    target.directory = source.clone();
    assert!(target.detach(root.path()).is_err());
    let target = Removal::capture(0, &a).unwrap();
    fs::write(
        target.directory.join(MANIFEST),
        SCRIPT.replace("example", "different"),
    )?;
    assert!(target.detach(root.path()).is_err());
    fs::write(target.directory.join(MANIFEST), SCRIPT)?;
    let trash = target.detach(root.path())?;
    assert!(!target.directory.exists());
    a.mods.catalog.installed.clear();
    install(&mut a.mods.catalog)?;
    trash.close()?;
    assert!(target.directory.join(MANIFEST).exists());
    assert_eq!(fs::read_to_string(source.join(MANIFEST))?, SCRIPT);
    assert_eq!(fs::read_to_string(data.join("notes"))?, "保留");
    Ok(())
}
