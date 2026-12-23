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

pub(super) fn installed(dir: &Path) -> Result<bool> {
    if !dir.join("asakoview_shell.dll").is_file() {
        return Ok(false);
    }
    Ok(owned(&PackageManager::new()?, dir)?.len() == COMMANDS.len())
}

pub(super) fn remove(dir: &Path) -> Result<()> {
    if !dir.join("asakoview_shell.dll").is_file() {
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
