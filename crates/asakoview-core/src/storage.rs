//! 用户数据和 v1 备份。调用方应先刷完后台写队列，并在恢复期间暂停写入。
//! ZIP 只描述本机设置、笔记与用户插件，不递归收录书籍、内置插件或备份历史。
use crate::{annotation::Notebook, config::AppConfig};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

const SETTINGS: &str = "settings.toml";
const NOTES: &str = "annotations.toml";
const PLUGINS: &str = "plugins";
const MANIFEST: &str = "manifest.json";
const MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ENTRIES: usize = 32768;

pub fn data_dir() -> Result<PathBuf> {
    let absolute = |key| {
        std::env::var_os(key)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    #[cfg(windows)]
    let base =
        absolute("APPDATA").or_else(|| absolute("USERPROFILE").map(|p| p.join("AppData/Roaming")));
    #[cfg(not(windows))]
    let base =
        absolute("XDG_DATA_HOME").or_else(|| absolute("HOME").map(|p| p.join(".local/share")));
    Ok(base
        .context("系统用户数据目录不可用，已暂停写入")?
        .join("AsakoView"))
}
pub fn settings_path() -> Result<PathBuf> {
    Ok(data_dir()?.join(SETTINGS))
}
pub fn annotations_path() -> Result<PathBuf> {
    Ok(data_dir()?.join(NOTES))
}
pub fn plugins_dir() -> Result<PathBuf> {
    Ok(data_dir()?.join(PLUGINS))
}
pub fn backups_dir() -> Result<PathBuf> {
    Ok(data_dir()?.join("backups"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupManifest {
    pub format_version: u32,
    pub app_version: String,
    pub exported_at_unix: u64,
    pub annotation_books: usize,
    pub plugin_files: usize,
}

#[derive(Debug)]
pub struct ImportResult {
    pub config: AppConfig,
    pub notebook: Notebook,
    pub manifest: BackupManifest,
    pub rollback_path: PathBuf,
}

pub fn export_backup(destination: &Path) -> Result<BackupManifest> {
    export_from(&data_dir()?, destination, false)
}

pub fn inspect_backup(source: &Path) -> Result<BackupManifest> {
    Ok(unpack(source, None)?.0)
}

pub fn import_backup(source: &Path) -> Result<ImportResult> {
    import_into(&data_dir()?, source)
}

// Windows 下联接点不一定是 symlink。整棵用户插件树都不能跟随重解析点，
// 否则导出可能把其他目录打包，恢复时也可能把数据交给旧插件留下的链接。
fn metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    let m = match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            m.file_attributes() & 0x400 == 0,
            "拒绝重解析点：{}",
            path.display()
        );
    }
    ensure!(
        m.is_file() || m.is_dir(),
        "不支持链接或特殊文件：{}",
        path.display()
    );
    Ok(Some(m))
}

// 在非 Windows 上导出的文件同样应可在 Windows 安全恢复。禁止盘符、ADS、
// 设备名、尾随空格及点等 Windows 会重新解释的名字，且不接受混用路径分隔符。
pub fn valid_component(s: &str) -> bool {
    if s.is_empty()
        || s.ends_with(['.', ' '])
        || s.contains(['/', '\\', ':', '?', '*', '<', '>', '|', '"'])
        || s.chars().any(char::is_control)
    {
        return false;
    }
    let base = s.split('.').next().unwrap().trim_end().to_ascii_uppercase();
    !matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        base.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

fn options() -> SimpleFileOptions {
    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)
}

fn export_from(root: &Path, destination: &Path, snapshot: bool) -> Result<BackupManifest> {
    let dir = destination
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    // 首次启动时这两个文件可能尚不存在，不能仅靠 canonicalize 目标文件来判断。
    if root.try_exists()? && dir.canonicalize()? == root.canonicalize()? {
        let leaf = destination
            .file_name()
            .context("请选择备份文件名")?
            .to_string_lossy()
            .to_ascii_lowercase();
        ensure!(
            !matches!(
                leaf.trim_end_matches(['.', ' ']),
                SETTINGS | NOTES | PLUGINS | "backups"
            ),
            "不能覆盖用户数据文件"
        );
    }
    let plugins = root.join(PLUGINS);
    let has_plugins = metadata(&plugins)?.is_some();
    if has_plugins {
        ensure!(
            !dir.canonicalize()?.starts_with(plugins.canonicalize()?),
            "不能在插件目录内保存备份"
        );
    }
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    let mut zip = ZipWriter::new(&mut temp);
    let mut remaining = MAX_BYTES;
    let mut manifest = BackupManifest {
        format_version: 1,
        app_version: env!("CARGO_PKG_VERSION").into(),
        exported_at_unix: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        annotation_books: 0,
        plugin_files: 0,
    };
    for name in [SETTINGS, NOTES] {
        let path = root.join(name);
        // 原样保留旧版配置的注释、顺序与额外字段。首次启动还没有文件时才合成默认值。
        let source = if let Some(m) = metadata(&path)? {
            ensure!(m.len() <= remaining, "用户数据超过备份上限");
            fs::read_to_string(path)?
        } else if name == SETTINGS {
            toml::to_string_pretty(&AppConfig::default())?
        } else {
            toml::to_string_pretty(&Notebook::default())?
        };
        if name == NOTES {
            manifest.annotation_books = toml::from_str::<Notebook>(&source)?.books.len();
        } else {
            toml::from_str::<AppConfig>(&source)?;
        }
        remaining = remaining
            .checked_sub(source.len() as u64)
            .context("用户数据超过备份上限")?;
        zip.start_file(name, options())?;
        zip.write_all(source.as_bytes())?;
    }
    let mut dirs = Vec::new();
    if has_plugins {
        dirs.push((plugins, PLUGINS.to_owned()));
    }
    let mut entries = 3;
    while let Some((dir, prefix)) = dirs.pop() {
        for item in fs::read_dir(dir)? {
            entries += 1;
            ensure!(entries <= MAX_ENTRIES, "备份条目过多");
            let item = item?;
            let path = item.path();
            let leaf = item
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("插件文件名不是 UTF-8"))?;
            ensure!(valid_component(&leaf), "无效插件文件名：{leaf}");
            let name = format!("{prefix}/{leaf}");
            let m = metadata(&path)?.context("插件在备份过程中被移除")?;
            if m.is_dir() {
                zip.add_directory(format!("{name}/"), options())?;
                dirs.push((path, name));
            } else {
                ensure!(m.len() <= remaining, "插件数据超过备份上限");
                zip.start_file(name, options())?;
                let size = io::copy(&mut File::open(path)?.take(remaining + 1), &mut zip)?;
                ensure!(size == m.len(), "备份过程中插件文件发生变化");
                remaining -= size;
                manifest.plugin_files += 1;
            }
        }
    }
    zip.start_file(MANIFEST, options())?;
    zip.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
    zip.finish()?.as_file().sync_all()?;
    // 包括回滚快照在内，只发布可通过同一套导入校验的备份。
    inspect_backup(temp.path())?;
    if snapshot {
        temp.persist_noclobber(destination)?;
    } else {
        temp.persist(destination)?;
    }
    Ok(manifest)
}

/// 检查和恢复走完全相同的读取路径。检查也读完整个压缩流以验证 CRC，
/// 不信任目录声明的大小；恢复只向全新临时目录写，绝不直接 extract 到用户目录。
fn unpack(path: &Path, stage: Option<&Path>) -> Result<(BackupManifest, AppConfig, Notebook)> {
    let mut zip = ZipArchive::new(File::open(path)?)?;
    ensure!(zip.len() <= MAX_ENTRIES, "备份条目过多");
    zip.validate_header_consistency()?;
    let mut files = Vec::new();
    let mut explicit = BTreeSet::new();
    let mut remaining = MAX_BYTES;
    let (mut manifest, mut config, mut notebook) = (None, None, None);
    let mut count = 0;
    if let Some(root) = stage {
        fs::create_dir(root.join(PLUGINS))?;
    }
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let name = entry.name()?.into_owned();
        let dir = entry.is_dir();
        let clean = name.strip_suffix('/').unwrap_or(&name);
        ensure!(
            !entry.is_symlink() && clean.split('/').all(valid_component),
            "非法备份路径：{name}"
        );
        let key = clean.to_lowercase();
        ensure!(explicit.insert(key.clone()), "重复备份条目：{name}");
        let size = entry.size();
        ensure!(size <= remaining, "解压数据超过 512 MiB");
        remaining -= size;
        if dir {
            ensure!(
                size == 0 && (clean == PLUGINS || clean.starts_with("plugins/")),
                "非法目录：{name}"
            );
            ensure!(entry.take(1).read(&mut [0])? == 0, "目录不能携带数据");
            if let Some(root) = stage {
                fs::create_dir_all(root.join(clean))?;
            }
            continue;
        }
        files.push(key);
        let mut reader = (&mut entry).take(size + 1);
        if name.starts_with("plugins/") {
            count += 1;
            let copied = if let Some(root) = stage {
                let out = root.join(&name);
                fs::create_dir_all(out.parent().unwrap())?;
                let mut f = File::create_new(out)?;
                let n = io::copy(&mut reader, &mut f)?;
                f.sync_all()?;
                n
            } else {
                io::copy(&mut reader, &mut io::sink())?
            };
            ensure!(copied == size, "插件文件长度不符：{name}");
            continue;
        }
        ensure!(
            matches!(name.as_str(), MANIFEST | SETTINGS | NOTES),
            "未知备份文件：{name}"
        );
        let mut s = String::new();
        ensure!(
            reader.read_to_string(&mut s)? as u64 == size,
            "备份条目长度不符：{name}"
        );
        match name.as_str() {
            MANIFEST => {
                let m: BackupManifest = serde_json::from_str(&s)?;
                ensure!(
                    m.format_version == 1,
                    "不支持的备份版本 {}",
                    m.format_version
                );
                manifest = Some(m);
                continue;
            }
            SETTINGS => config = Some(toml::from_str::<AppConfig>(&s).context(SETTINGS)?),
            _ => notebook = Some(toml::from_str::<Notebook>(&s).context(NOTES)?),
        }
        if let Some(root) = stage {
            let mut f = File::create_new(root.join(name))?;
            f.write_all(s.as_bytes())?;
            f.sync_all()?;
        }
    }
    // 只保存完整路径，在有序表中查找以“文件名/”开头的条目；
    // 先出现子文件、后出现同名父文件的压缩包也必须拒绝。
    for name in files {
        let prefix = format!("{name}/");
        ensure!(
            !explicit
                .range(prefix.clone()..)
                .next()
                .is_some_and(|key| key.starts_with(&prefix)),
            "文件与目录冲突：{name}"
        );
    }
    let m = manifest.context("缺少 manifest.json")?;
    let notes = notebook.context("缺少 annotations.toml")?;
    ensure!(
        m.plugin_files == count && m.annotation_books == notes.books.len(),
        "备份清单与实际内容不符"
    );
    Ok((m, config.context("缺少 settings.toml")?, notes))
}

fn import_into(root: &Path, source: &Path) -> Result<ImportResult> {
    fs::create_dir_all(root)?;
    let stage = tempfile::tempdir_in(root)?;
    let (manifest, config, notebook) = unpack(source, Some(stage.path()))?;
    let backups = root.join("backups");
    metadata(&backups)?;
    let ts = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let rollback_path = backups.join(format!("pre-import-{ts}.asakoviewbak"));
    export_from(root, &rollback_path, true).context("无法保存回滚快照，未执行导入")?;
    install(root, stage.path())
        .with_context(|| format!("导入失败，可从 {} 恢复", rollback_path.display()))?;
    Ok(ImportResult {
        manifest,
        config,
        notebook,
        rollback_path,
    })
}

// 文件用同卷 rename 原子替换；Windows 不能覆盖非空目录，因此最后切换插件树。
// 任一操作失败即逆序复原，绝不把旧插件中已删除的脚本混入新版本。
fn install(root: &Path, stage: &Path) -> Result<()> {
    let old = stage.join("old");
    fs::create_dir(&old)?;
    let mut changed = vec![];
    let result = (|| -> Result<()> {
        for name in [SETTINGS, NOTES, PLUGINS] {
            let dest = root.join(name);
            let existed = metadata(&dest)?.is_some();
            if existed {
                if name == PLUGINS {
                    fs::rename(&dest, old.join(name))?;
                } else {
                    fs::copy(&dest, old.join(name))?;
                }
            }
            changed.push((name, existed));
            fs::rename(stage.join(name), dest)?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        let mut failures = vec![];
        for (name, existed) in changed.into_iter().rev() {
            let dest = root.join(name);
            let restore = if existed {
                fs::rename(old.join(name), dest)
            } else if dest.is_dir() {
                fs::remove_dir_all(dest)
            } else if dest.exists() {
                fs::remove_file(dest)
            } else {
                Ok(())
            };
            if let Err(e) = restore {
                failures.push(format!("{name}: {e}"));
            }
        }
        ensure!(
            failures.is_empty(),
            "{error}；部分文件回滚失败：{failures:?}"
        );
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
