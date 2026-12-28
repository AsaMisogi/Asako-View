//! Per-user sparse packages for Windows 11. Explorer groups commands contributed by the
//! same package, so Edit and Batch each have one manifest, sharing a single COM server.
use ::windows::{
    ApplicationModel::Package,
    Foundation::Uri,
    Management::Deployment::{AddPackageOptions, PackageManager, RegisterPackageOptions},
    core::HSTRING,
};
use anyhow::{Result, ensure};
use std::{fs, io::Read, path::Path};

const COMMANDS: [&str; 2] = ["Edit", "Batch"];

fn uri(path: &Path) -> Result<Uri> {
    let url = url::Url::from_file_path(path)
        .map_err(|_| anyhow::anyhow!("Invalid Explorer package path"))?;
    Ok(Uri::CreateUri(&HSTRING::from(url.as_str()))?)
}

// 枚举和卸载都限定到当前用户、当前外部目录。卸载还要能清理此目录中旧版的包，
// 所以版本与发布者的校验只在判断两个动作是否就绪时进行。
fn same_location(dir: &Path, external: &Path) -> bool {
    external.as_os_str().eq_ignore_ascii_case(dir.as_os_str())
}

fn owned(manager: &PackageManager, dir: &Path) -> Result<Vec<Package>> {
    let dir = std::path::absolute(dir)?;
    let mut found = Vec::new();
    for package in manager.FindPackagesByUserSecurityId(&HSTRING::new())? {
        let Ok(id) = package.Id() else { continue };
        let name = id.Name()?.to_string_lossy();
        if name
            .strip_prefix("AsakoView.Explorer.")
            .is_some_and(|suffix| COMMANDS.contains(&suffix))
            && package
                .EffectiveExternalPath()
                .is_ok_and(|p| same_location(&dir, Path::new(&p.to_os_string())))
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

#[derive(Debug, PartialEq)]
struct Identity {
    name: String,
    version: String,
    publisher: String,
}

fn identity(xml: &str, action: &str) -> Result<Identity> {
    let doc = roxmltree::Document::parse(xml)?;
    let id = doc
        .root_element()
        .children()
        .find(|n| n.has_tag_name("Identity"))
        .ok_or_else(|| anyhow::anyhow!("Missing Explorer package identity"))?;
    let name = format!("AsakoView.Explorer.{action}");
    let version = id.attribute("Version").unwrap_or_default();
    let publisher = id.attribute("Publisher").unwrap_or_default();
    ensure!(
        id.attribute("Name") == Some(name.as_str())
            && !version.is_empty()
            && !publisher.trim().is_empty(),
        "Invalid Explorer identity: {action}"
    );
    Ok(Identity {
        name,
        version: version.into(),
        publisher: publisher.into(),
    })
}

// 以安装器随 DLL 写入的清单为准，而非可能已经在线升级的阅读器版本。
// 有 MSIX 时 install 实际注册的是归档内的清单；两者不一致不能算安装成功。
fn expected(dir: &Path, action: &str) -> Result<Identity> {
    let folder = dir.join("Explorer").join(action);
    let id = identity(
        &fs::read_to_string(folder.join("AppxManifest.xml"))?,
        action,
    )?;
    let msix = folder.join("AsakoView.msix");
    if msix.is_file() {
        let mut archive = zip::ZipArchive::new(fs::File::open(msix)?)?;
        let mut xml = String::new();
        archive
            .by_name("AppxManifest.xml")?
            .read_to_string(&mut xml)?;
        ensure!(identity(&xml, action)? == id, "Mismatched MSIX: {action}");
    }
    Ok(id)
}

fn complete(dir: &Path, packages: &[Identity]) -> bool {
    // 两个 Edit 不能代替 Batch；换发行身份后，旧包也不能挤掉已经匹配的新包。
    COMMANDS
        .iter()
        .all(|action| expected(dir, action).is_ok_and(|id| packages.contains(&id)))
}

pub(super) fn installed(dir: &Path) -> Result<bool> {
    if !available(dir) {
        return Ok(false);
    }
    let mut packages = Vec::new();
    for package in owned(&PackageManager::new()?, dir)? {
        let id = package.Id()?;
        let v = id.Version()?;
        packages.push(Identity {
            name: id.Name()?.to_string_lossy(),
            version: format!("{}.{}.{}.{}", v.Major, v.Minor, v.Build, v.Revision),
            publisher: id.Publisher()?.to_string_lossy(),
        });
    }
    Ok(complete(dir, &packages))
}

#[test]
fn both_actions_must_match_the_installed_package_identities() -> Result<()> {
    use std::io::Write;
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let manifest = |action: &str| {
        include_str!("../../../asakoview-shell/AppxManifest.xml.in")
            .replace("@ACTION@", action)
            .replace("@VERSION@", "1.4.2")
            .replace("@PUBLISHER@", "CN=Reader &amp; Co")
    };
    for action in COMMANDS {
        let folder = dir.join("Explorer").join(action);
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("AppxManifest.xml"), manifest(action))?;
    }
    assert!(same_location(Path::new(r"C:\Apps"), Path::new(r"c:\APPS")));
    assert!(!same_location(dir, &dir.join("old")));
    assert!(identity(&manifest("Edit"), "Batch").is_err());
    let edit = || expected(dir, "Edit").unwrap();
    let batch = || expected(dir, "Batch").unwrap();
    assert!(!complete(dir, &[edit(), edit()]));
    let mut stale = batch();
    stale.version = "1.4.2.1".into();
    assert!(!complete(dir, &[edit(), stale]));
    let mut other = edit();
    other.publisher = "CN=Other".into();
    assert!(!complete(dir, &[other, batch()]));
    let packages = [
        edit(),
        batch(),
        Identity {
            publisher: "CN=Old".into(),
            ..edit()
        },
    ];
    assert!(complete(dir, &packages));
    let archive = dir.join("Explorer/Batch/AsakoView.msix");
    for publisher in ["Reader", "Other"] {
        let mut zip = zip::ZipWriter::new(fs::File::create(&archive)?);
        zip.start_file("AppxManifest.xml", zip::write::SimpleFileOptions::default())?;
        zip.write_all(manifest("Batch").replace("Reader", publisher).as_bytes())?;
        zip.finish()?;
        assert_eq!(complete(dir, &packages), publisher == "Reader");
    }
    Ok(())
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
