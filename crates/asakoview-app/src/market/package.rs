//! 安装分为后台“暂存并验证”和主线程“核对当前目录并改名”两步。
//! 仅在确认更新后才整包替换旧目录；手动选择的文件夹、ZIP、程序旁的插件和
//! 单独的页面/脚本数据都不是删除目标。
use super::*;
use asakoview_plugin::{
    Catalog, Installed,
    manifest::{PENDING, SOURCE, installation_origin},
};
use std::{
    fs,
    io::{Cursor, Read, Seek, Write},
};
use tempfile::TempDir;

const MANIFEST: &str = "plugin.toml";
const MANIFEST_LIMIT: usize = 64 << 10;

/// 公开市场维持原有下载上限。本地包可能自带 WASM、模型和离线字库，走流式拷贝，
/// 给它更大的额度；文件夹、ZIP 的实际写入字节都要计数，不能只信 ZIP 目录声明。
#[derive(Clone, Copy)]
struct Limits {
    bytes: u64,
    entries: usize,
    message: &'static str,
}
const ONLINE: Limits = Limits {
    bytes: MAX,
    entries: 512,
    message: "插件包超过 16 MiB 或 512 项",
};
const LOCAL: Limits = Limits {
    bytes: 256 << 20,
    entries: 16_384,
    message: "本地插件超过 256 MiB 或 16384 项",
};

pub(super) enum Source {
    Market(Item),
    Folder(PathBuf),
    Zip(PathBuf),
}

/// Windows 的目录联接不一定被 is_symlink 识别。与备份规则一致，安装和卸载
/// 均不沿重解析点进入其他目录，也不复制命名管道、设备等特殊文件。
fn plain(path: &Path) -> Result<fs::Metadata> {
    let info = path.symlink_metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            info.file_attributes() & 0x400 == 0,
            tr("不支持链接或特殊文件")
        );
    }
    ensure!(info.is_dir() || info.is_file(), tr("不支持链接或特殊文件"));
    Ok(info)
}

fn check_path(name: &str) -> Result<()> {
    ensure!(
        valid_path(name)
            && !name
                .split('/')
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case(PENDING) || s.eq_ignore_ascii_case(SOURCE)),
        tr("插件路径无效或重复")
    );
    Ok(())
}

/// 每个文件只能在新暂存树内首次创建，大小再与实际读取结果比对。
fn copy(source: impl Read, size: u64, target: &Path, limits: &mut Limits) -> Result<()> {
    ensure!(size <= limits.bytes, tr(limits.message));
    let mut out = fs::File::create_new(target)?;
    let written = std::io::copy(&mut source.take(size + 1), &mut out)?;
    ensure!(written == size, tr("插件列表已改变，请重试"));
    limits.bytes -= written;
    Ok(())
}

fn copy_folder(src: &Path, dest: &Path) -> Result<()> {
    ensure!(
        plain(src)?.is_dir()
            && src.join(MANIFEST).is_file()
            && !dest.canonicalize()?.starts_with(src.canonicalize()?),
        tr("请选择含 plugin.toml 的文件夹或 ZIP")
    );
    let mut limits = LOCAL;
    let mut dirs = vec![PathBuf::new()];
    while let Some(relative) = dirs.pop() {
        for entry in fs::read_dir(src.join(&relative))? {
            let entry = entry?;
            // 开发者通常选择仓库根目录。版本历史可能庞大且含私人信息，不作为插件资源发布。
            if entry.file_name().eq_ignore_ascii_case(".git") {
                continue;
            }
            limits.entries = limits.entries.checked_sub(1).context(tr(limits.message))?;
            let path = relative.join(entry.file_name());
            let name = path.to_str().context(tr("插件路径无效或重复"))?;
            #[cfg(windows)]
            let name = &name.replace('\\', "/");
            check_path(name)?;
            let info = plain(&entry.path())?;
            let target = dest.join(&path);
            if info.is_dir() {
                fs::create_dir(&target)?;
                dirs.push(path);
            } else {
                copy(
                    fs::File::open(entry.path())?,
                    info.len(),
                    &target,
                    &mut limits,
                )?;
            }
        }
    }
    Ok(())
}

/// 本地允许直接压缩插件内容或压缩整个文件夹。只按根清单定位，不能随便
/// 丢掉每个文件的第一段路径，否则两个不同目录会被拼成一个不可信的包。
fn extract(reader: impl Read + Seek, dest: &Path, local: bool) -> Result<()> {
    let mut limits = if local { LOCAL } else { ONLINE };
    let mut archive = zip::ZipArchive::new(reader)?;
    ensure!(archive.len() <= limits.entries, tr(limits.message));
    archive.validate_header_consistency()?;
    let layout = tr("请将一个插件放在 ZIP 根目录或单个文件夹中");
    let mut root = None;
    for name in archive.file_names() {
        let name = name?;
        let prefix = if local && name == MANIFEST {
            ""
        } else if let Some((folder, MANIFEST)) = name.split_once('/') {
            ensure!(storage::valid_component(folder), tr("插件路径无效或重复"));
            &name[..folder.len() + 1]
        } else {
            continue;
        };
        ensure!(root.replace(prefix.to_owned()).is_none(), layout);
    }
    let root = root.context(layout)?;
    let mut seen = HashSet::new();
    for i in 0..archive.len() {
        let file = archive.by_index(i)?;
        ensure!(!file.is_symlink(), tr("不支持链接或特殊文件"));
        let name = file.name()?;
        let relative = name.strip_prefix(&root).context(layout)?;
        if relative.is_empty() && file.is_dir() && !root.is_empty() {
            continue;
        }
        let path = relative.strip_suffix('/').unwrap_or(relative);
        check_path(path)?;
        ensure!(seen.insert(path.to_lowercase()), tr("插件路径无效或重复"));
        let target = dest.join(path);
        if file.is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            fs::create_dir_all(target.parent().unwrap())?;
            let size = file.size();
            copy(file, size, &target, &mut limits)?;
        }
    }
    Ok(())
}

fn manifest_bytes(dir: &Path) -> Result<Vec<u8>> {
    // 手动放入的目录沿用发现阶段的上限（1 MiB），不能因为安装器的 64 KiB
    // 限制导致旧包无法卸载。新包在下方 prepare 额外检查。
    const MAX_METADATA: usize = 1 << 20;
    let path = dir.join(MANIFEST);
    ensure!(plain(&path)?.is_file(), MANIFEST);
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_METADATA as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_METADATA, "plugin.toml > 1 MiB");
    Ok(bytes)
}

fn read_manifest(dir: &Path) -> Result<Manifest> {
    Ok(toml::from_str(std::str::from_utf8(&manifest_bytes(dir)?)?)?)
}

/// 有人会把下载的新版 ZIP 放进旧插件目录。如果直接替换该目录，清理旧版时
/// 也会删除用户选择的原件。用真实路径判断归属，放在其它包内或 plugins 根下的 ZIP 不受影响。
fn check_source(path: &Path, user: &Path, id: &str) -> Result<()> {
    let plugins = user.join("plugins");
    if !plugins.try_exists()? {
        return Ok(());
    }
    let root = plugins.canonicalize()?;
    let source = path.canonicalize()?;
    if let Ok(relative) = source.strip_prefix(&root)
        && let Some(first) = relative.iter().next()
    {
        let package = root.join(first);
        if package.is_dir() && package.join(MANIFEST).try_exists()? {
            ensure!(
                read_manifest(&package)?.id != id,
                tr("请将更新包移到已安装的插件目录外")
            );
        }
    }
    Ok(())
}

pub(super) fn prepare(source: Source, user: &Path) -> Result<(TempDir, Installed)> {
    fs::create_dir_all(user)?;
    plain(user)?;
    // 与最终目录同卷、但在 plugins 外；扫描、备份和启动均看不到半个插件。
    let stage = tempfile::tempdir_in(user)?;
    let dir = stage.path().join("package");
    fs::create_dir(&dir)?;
    match &source {
        Source::Folder(src) => copy_folder(src, &dir)?,
        Source::Zip(path) => {
            ensure!(
                path.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
                    && plain(path)?.is_file(),
                tr("请选择含 plugin.toml 的文件夹或 ZIP")
            );
            let file = fs::File::open(path)?;
            ensure!(file.metadata()?.len() <= LOCAL.bytes, tr(LOCAL.message));
            extract(file, &dir, true)?;
        }
        Source::Market(item) if item.sample => {
            let (manifest, files) = sample(&item.id);
            fs::write(dir.join(MANIFEST), manifest)?;
            for (file, content) in files {
                fs::write(dir.join(file), content)?;
            }
        }
        Source::Market(item) => {
            let url = format!(
                "https://codeload.github.com/{}/zip/{}",
                item.repo,
                item.branch()
            );
            extract(Cursor::new(client(30).get(&url, MAX)?), &dir, false)?;
        }
    }
    let bytes = manifest_bytes(&dir)?;
    ensure!(bytes.len() <= MANIFEST_LIMIT, "plugin.toml > 64 KiB");
    let (actual, files) = parse("", &bytes, false)?;
    ensure!(
        files.iter().all(|p| dir.join(p).is_file()),
        tr("未找到插件入口")
    );
    match &source {
        Source::Market(item) => {
            // 展示和下载可能跨越一次推送。此时不能用旧的确认信息安装已改变的插件。
            ensure!(
                actual.id == item.id
                    && actual.version == item.version
                    && actual.script == item.script
                    && actual.views == item.views
                    && actual.name == item.name
                    && actual.author == item.author
                    && actual.description == item.description,
                tr("插件列表已改变，请重试")
            );
            // 地址和授权分别持久化；启用只移除 PENDING，不丢失来源。
            fs::File::create_new(dir.join(SOURCE))?.write_all(item.url().as_bytes())?;
        }
        Source::Folder(path) | Source::Zip(path) => {
            check_source(path, user, &actual.id)?;
            // 本地分支既不继承旧来源，也不接受包内伪造的来源。按实际文件系统
            // 再核对一次，覆盖 Windows 把不同 Unicode 拼写当作同一路径的情况。
            ensure!(!dir.join(SOURCE).try_exists()?, tr("插件路径无效或重复"));
        }
    }
    fs::File::create_new(dir.join(PENDING))?;
    let mut catalog = Catalog::discover(&[stage.path().to_owned()], &[]);
    if let Some(error) = catalog.errors.first() {
        anyhow::bail!("{}", error.message);
    }
    let item = catalog.installed.pop().context(MANIFEST)?;
    ensure!(
        catalog.installed.is_empty() && item.plugin.pending && !item.plugin.enabled,
        MANIFEST
    );
    Ok((stage, item))
}

/// 插件目录在 Windows 下不区分大小写。新装和升级都不能抢占其它包的 ID 或主题。
fn check_conflicts(item: &Installed, catalog: &Catalog, replacing: Option<usize>) -> Result<()> {
    ensure!(
        !catalog
            .installed
            .iter()
            .enumerate()
            .any(|(i, p)| Some(i) != replacing
                && p.plugin
                    .manifest
                    .id
                    .eq_ignore_ascii_case(&item.plugin.manifest.id)),
        tr("同名插件已存在")
    );
    catalog
        .check_conflict_except(item, replacing)
        .context(tr("同名主题已存在"))
}

/// 目录可能在下载期间被其他窗口更新。最终发布以前同时核对插件和主题 ID，
/// 避免“安装成功，重扫却因重名而消失”。待启用包只需追加，不重载其它插件。
pub(super) fn publish(mut item: Installed, user: &Path, catalog: &mut Catalog) -> Result<String> {
    let id = item.plugin.manifest.id.clone();
    check_conflicts(&item, catalog, None)?;
    let plugins = user.join("plugins");
    plain(user)?;
    fs::create_dir_all(&plugins)?;
    plain(&plugins)?;
    let dest = plugins.join(&id);
    ensure!(!dest.try_exists()?, tr("同名插件已存在"));
    fs::rename(&item.plugin.directory, &dest)?;
    item.relocate_pending(dest);
    catalog.installed.push(item);
    Ok(id)
}

/// 只允许动用户插件根目录的直接子目录。使用扫描出的实际目录，而不是按 ID 猜路径。
fn installed_manifest(user: &Path, dir: &Path) -> Result<Manifest> {
    let plugins = user.join("plugins");
    ensure!(
        dir.parent() == Some(&plugins) && dir.file_name().is_some(),
        tr("插件列表已改变，请重试")
    );
    plain(user)?;
    plain(&plugins)?;
    plain(dir)?;
    read_manifest(dir)
}

/// 旧版先同卷改名到扫描树外，保留原目录名，方便异常退出后恢复。两个改名之间
/// 不复制文件、不运行插件。切换失败先回滚；若回滚也失败，绝不能在析构时删除原件。
fn swap_folder(
    user: &Path,
    dest: &Path,
    promote: impl FnOnce() -> std::io::Result<()>,
) -> Result<TempDir> {
    let mut backup = tempfile::Builder::new()
        .prefix("asakoview-plugin-backup-")
        .tempdir_in(user)?;
    let previous = backup.path().join(dest.file_name().context(MANIFEST)?);
    fs::rename(dest, &previous)?;
    backup.disable_cleanup(true);
    if let Err(error) = promote() {
        if let Err(restore) = fs::rename(&previous, dest) {
            anyhow::bail!(
                "{} {} · {error} · {restore}",
                tr("无法恢复旧版，原件保留在"),
                previous.display()
            );
        }
        backup.disable_cleanup(false);
        return Err(error.into());
    }
    Ok(backup)
}

/// 用户确认之后、在主线程同一回调内完成最终核对及发布。只有目标条目被替换，
/// 不重新扫描、不合并新旧文件。返回旧条目供宿主撤销授权，备份目录在后台清理。
pub(super) fn replace(
    mut item: Installed,
    user: &Path,
    catalog: &mut Catalog,
    index: usize,
) -> Result<(Installed, TempDir)> {
    let changed = tr("插件列表已改变，请重试");
    let old = &catalog.installed.get(index).context(changed)?.plugin;
    let new = &item.plugin;
    ensure!(
        old.manifest.id == new.manifest.id
            && newer(&old.manifest.version, &new.manifest.version)
            && new.pending
            && !new.enabled,
        changed
    );
    check_conflicts(&item, catalog, Some(index))?;
    let dest = old.directory.clone();
    ensure!(
        installed_manifest(user, &dest)? == old.manifest
            && dest.join(PENDING).try_exists()? == old.pending
            && installation_origin(&dest, old.pending) == old.origin,
        changed
    );
    // 暂存可能跨过一次确认对话，重查边界和停用标记。即使 API 1 也不能在下一次
    // 启动时绕过用户授权。这里只读取两份小清单，不在 UI 线程重新解压、复制整个包。
    let stage = new.directory.parent().context(changed)?;
    ensure!(
        stage.parent() == Some(user) && stage != user.join("plugins"),
        changed
    );
    plain(stage)?;
    plain(&new.directory)?;
    ensure!(
        read_manifest(&new.directory)? == new.manifest
            && plain(&new.directory.join(PENDING))?.is_file()
            && installation_origin(&new.directory, true) == new.origin,
        changed
    );
    let mut backup = swap_folder(user, &dest, || fs::rename(&new.directory, &dest))?;
    item.relocate_pending(dest);
    let previous = std::mem::replace(&mut catalog.installed[index], item);
    backup.disable_cleanup(false);
    Ok((previous, backup))
}

/// 记录用户第一次点击的实际目录。不是根据 ID 猜目录名：手工放入的目录常带版本后缀。
#[derive(PartialEq)]
pub(super) struct Removal {
    pub(super) index: usize,
    pub(super) id: String,
    generation: usize,
    version: String,
    directory: PathBuf,
}

impl Removal {
    pub(super) fn capture(index: usize, a: &AppState) -> Option<Self> {
        let plugin = &a.mods.catalog.installed.get(index)?.plugin;
        Some(Self {
            index,
            id: plugin.manifest.id.clone(),
            version: plugin.manifest.version.clone(),
            generation: a.mods.generation,
            directory: plugin.directory.clone(),
        })
    }

    /// 最终删除只针对移入随机临时目录的那一份。改名失败则插件仍原样保留；
    /// 改名后同名重装也不会被尚未完成的清理任务误删。
    pub(super) fn detach(&self, user: &Path) -> Result<TempDir> {
        let changed = tr("插件列表已改变，请重试");
        let manifest = installed_manifest(user, &self.directory)?;
        ensure!(
            manifest.id == self.id && manifest.version == self.version,
            changed
        );
        let trash = tempfile::tempdir_in(user)?;
        fs::rename(&self.directory, trash.path().join("package"))?;
        Ok(trash)
    }
}

/// 只接收由宿主按 UTF-8 十六进制编码的精确插件键，不跟随父目录联接。
/// 对同卷随机隔离目录做递归删除，避免晚到的后台任务碰到同名重建的包。
pub(super) fn clear_data(user: &Path, key: &str) -> Result<()> {
    ensure!(
        !key.is_empty()
            && key.len().is_multiple_of(2)
            && key.bytes().all(|b| b.is_ascii_hexdigit())
    );
    let mut dirs = vec![];
    for name in ["plugin-data", "view-data"] {
        let root = user.join(name);
        if !root.try_exists()? {
            continue;
        }
        ensure!(plain(&root)?.is_dir());
        let target = root.join(key);
        if !target.try_exists()? {
            continue;
        }
        ensure!(plain(&target)?.is_dir());
        dirs.push((name, target));
    }
    for (name, path) in dirs {
        let trash = tempfile::tempdir_in(user)?;
        let retired = trash.path().join(name);
        fs::rename(&path, &retired)?;
        // WebView2 可能仍在退出。遇到占用，尽量把剩余数据移回原位供下次重试；
        // 不能只凭原路径已空就误报清理成功，更不能把别的错误当作可重试的占用。
        if let Err(error) = fs::remove_dir_all(&retired) {
            if fs::rename(&retired, &path).is_err() {
                anyhow::bail!("cleanup_incomplete");
            }
            return Err(error.into());
        }
        trash.close()?;
    }
    Ok(())
}

#[test]
fn private_cleanup_is_scoped_to_exact_key() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    for base in ["plugin-data", "view-data", "plugins"] {
        for id in ["ab", "abcd", "ac"] {
            let dir = root.join(base).join(id);
            fs::create_dir_all(&dir)?;
            fs::write(dir.join("notes"), "test")?;
        }
    }
    assert!(clear_data(root, "../ab").is_err());
    clear_data(root, "ab")?;
    for base in ["plugin-data", "view-data"] {
        assert!(!root.join(base).join("ab").exists());
        assert!(
            root.join(base).join("abcd/notes").exists()
                && root.join(base).join("ac/notes").exists()
        );
    }
    assert!(root.join("plugins/ab/notes").exists());
    Ok(())
}

#[cfg(test)]
mod tests;
