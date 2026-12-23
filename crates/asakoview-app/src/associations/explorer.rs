//! Per-user sparse packages for Windows 11. Explorer groups commands contributed by the
//! same package, so Edit and Batch each have one manifest, sharing a single COM server.
use ::windows::{
    ApplicationModel::Package,
    Foundation::Uri,
    Management::Deployment::{AddPackageOptions, PackageManager, RegisterPackageOptions},
    core::HSTRING,
};
use anyhow::{Result, ensure};
use std::path::Path;

const COMMANDS: [&str; 2] = ["Edit", "Batch"];

fn uri(path: &Path) -> Result<Uri> {
    let url = url::Url::from_file_path(path)
        .map_err(|_| anyhow::anyhow!("Invalid Explorer package path"))?;
    Ok(Uri::CreateUri(&HSTRING::from(url.as_str()))?)
}

// Only consider the calling user's packages that point to this installation.
fn owned(manager: &PackageManager, dir: &Path) -> Result<Vec<Package>> {
    let dir = std::path::absolute(dir)?;
    let mut found = Vec::new();
    for package in manager.FindPackagesByUserSecurityId(&HSTRING::new())? {
        let Ok(id) = package.Id() else { continue };
        let name = id.Name()?.to_string_lossy();
        if name
            .strip_prefix("AsakoView.Explorer.")
            .is_some_and(|suffix| COMMANDS.contains(&suffix))
            && package.EffectiveExternalPath().is_ok_and(|p| {
                Path::new(&p.to_os_string())
                    .as_os_str()
                    .eq_ignore_ascii_case(dir.as_os_str())
            })
        {
            found.push(package);
        }
    }
    Ok(found)
}

/// 内置更新只换阅读器和 PDFium，不能以当前 EXE 的版本推算安装包里的 DLL 名。
/// 以安装清单为准，同时兼容早期未加版本号的右键组件。
pub(super) fn available(dir: &Path) -> bool {
    let Ok(xml) = std::fs::read_to_string(dir.join("Explorer/Edit/AppxManifest.xml")) else {
        return false;
    };
    let Ok(doc) = roxmltree::Document::parse(&xml) else {
        return false;
    };
    doc.descendants()
        .find(|n| n.has_tag_name("Class"))
        .and_then(|n| n.attribute("Path"))
        .is_some_and(|name| {
            name.starts_with("asakoview_shell")
                && name.ends_with(".dll")
                && !name.contains(['/', '\\'])
                && dir.join(name).is_file()
        })
}

#[test]
fn shell_follows_the_installed_manifest_not_the_reader_version() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    std::fs::create_dir_all(dir.join("Explorer/Edit"))?;
    let xml = include_str!("../../../asakoview-shell/AppxManifest.xml.in");
    for suffix in ["", "-0.18.1"] {
        let manifest = xml.replace("-@VERSION@", suffix);
        std::fs::write(dir.join("Explorer/Edit/AppxManifest.xml"), manifest)?;
        assert!(!available(dir));
        std::fs::write(dir.join(format!("asakoview_shell{suffix}.dll")), [])?;
        assert!(available(dir));
    }
    Ok(())
}

pub(super) fn installed(dir: &Path) -> Result<bool> {
    if !available(dir) {
        return Ok(false);
    }
    Ok(owned(&PackageManager::new()?, dir)?.len() == COMMANDS.len())
}

pub(super) fn remove(dir: &Path) -> Result<()> {
    if !dir.join("Explorer").is_dir() {
        return Ok(());
    }
    let manager = PackageManager::new()?;
    for p in owned(&manager, dir)? {
        manager
            .RemovePackageAsync(&p.Id()?.FullName()?)?
            .join()?
            .ExtendedErrorCode()?
            .ok()?;
    }
    Ok(())
}

pub(super) fn install(dir: &Path) -> Result<()> {
    let manager = PackageManager::new()?;
    let external = uri(dir)?;
    for name in COMMANDS {
        let folder = dir.join("Explorer").join(name);
        let msix = folder.join("AsakoView.msix");
        let result = if msix.is_file() {
            let options = AddPackageOptions::new()?;
            options.SetExternalLocationUri(&external)?;
            manager
                .AddPackageByUriAsync(&uri(&msix)?, &options)?
                .join()?
        } else {
            // Loose manifests work only on development machines. This flag requests
            // development registration; it never changes the system's developer policy.
            let options = RegisterPackageOptions::new()?;
            options.SetExternalLocationUri(&external)?;
            options.SetDeveloperMode(true)?;
            manager
                .RegisterPackageByUriAsync(&uri(&folder.join("AppxManifest.xml"))?, &options)?
                .join()?
        };
        result.ExtendedErrorCode()?.ok()?;
    }
    ensure!(installed(dir)?, "Explorer package registration incomplete");
    Ok(())
}
