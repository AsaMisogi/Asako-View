//! 一个安装批次只接受已验证清单定义的角色。新文件在同卷暂存，入口最后切换；
//! 失败逆序恢复，原本缺失的项只撤销本次新增，绝不整目录复制或删除用户内容。
use super::*;
use std::io::Read;

pub(super) struct Item {
    role: String,
    goal: Blob,
    source: Option<PathBuf>,
}
pub(super) struct Batch {
    pub version: String,
    files: Vec<Item>,
}

pub(super) fn staged_v2(stage: &Path) -> Result<ManifestV2> {
    let raw = read_manifest(&stage.join(MANIFEST_V2), MAX_MANIFEST)?;
    let m = ManifestV2::parse(&raw, option_env!("ASAKOVIEW_UPDATE_KEY"))?;
    ensure!(version(&m.version)? > version(VERSION)?, "目标版本过旧");
    Ok(m)
}
pub(super) fn read_manifest(path: &Path, limit: u64) -> Result<Vec<u8>> {
    ensure!(plain_file(path), "更新清单已移走");
    let mut raw = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut raw)?;
    ensure!(raw.len() as u64 <= limit, "更新清单异常");
    Ok(raw)
}

fn parents(root: &Path, role: &str, create: bool) -> Result<()> {
    // 清单只允许固定的二级子目录；逐级检查，拒绝沿中间 junction 写出安装根。
    let mut path = root.to_owned();
    for part in role.split('/').take(role.matches('/').count()) {
        path.push(part);
        if !path.try_exists()? {
            if !create {
                return Ok(());
            }
            fs::create_dir(&path)?;
        }
        ensure!(plain_dir(&path), "受管目录不是普通目录：{}", path.display());
    }
    Ok(())
}
impl Batch {
    pub fn legacy(m: Manifest, stage: &Path) -> Self {
        Self {
            version: m.version,
            files: FILES
                .into_iter()
                .zip(m.files)
                .map(|(role, goal)| Item {
                    role: role.into(),
                    goal,
                    source: Some(stage.join(NEW).join(role)),
                })
                .collect(),
        }
    }
    pub fn read(stage: &Path, v2: bool) -> Result<Self> {
        if !v2 {
            return Ok(Self::legacy(staged_manifest(stage)?, stage));
        }
        Self::from_v2(staged_v2(stage)?, stage)
    }
    pub fn from_v2(m: ManifestV2, stage: &Path) -> Result<Self> {
        let dir = stage.join(PAYLOAD);
        ensure!(plain_dir(&dir), "缺少重建结果");
        let mut files = Vec::new();
        for (i, t) in m.targets.into_iter().enumerate() {
            let path = dir.join(format!("{i}.bin"));
            files.push(Item {
                role: t.role,
                goal: t.blob,
                source: path.try_exists()?.then_some(path),
            });
        }
        Ok(Self {
            version: m.version,
            files,
        })
    }
    pub fn verify(&self, root: &Path) -> Result<()> {
        for item in &self.files {
            parents(root, &item.role, false)?;
            let path = root.join(&item.role);
            item.goal.check(item.source.as_ref().unwrap_or(&path))?;
        }
        Ok(())
    }
    /// 提权助手从同一个句柄读入和校验，落入自己刚创建的私有暂存，再进行授权回执。
    #[cfg(windows)]
    pub fn protect(&mut self, root: &Path, private: &Path) -> Result<()> {
        let dir = private.join(NEW);
        fs::create_dir(&dir)?;
        for item in &mut self.files {
            parents(root, &item.role, false)?;
            if let Some(path) = &mut item.source {
                parents(&dir, &item.role, true)?;
                let dest = dir.join(&item.role);
                rebuild(&dest, &item.goal, &mut || true, |w| {
                    io::copy(&mut fs::File::open(&*path)?, w)
                })?;
                *path = dest;
            } else {
                item.goal.check(&root.join(&item.role))?;
            }
        }
        Ok(())
    }
}

/// Windows 的单次 rename 是原子操作，多文件不是一个事务。所有备份齐全后才开始替换。
/// previous 和错误标记始终保留，恢复某项失败也要继续恢复其余项。
pub(super) fn replace(
    root: &Path,
    stage: &Path,
    batch: &Batch,
    launch: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let backup = stage.join(BACKUP);
    fs::create_dir(&backup)?;
    let mut changes = vec![];
    for item in &batch.files {
        parents(root, &item.role, true)?;
        let dest = root.join(&item.role);
        let old = match fs::symlink_metadata(&dest) {
            Ok(_) => {
                ensure!(plain_file(&dest), "拒绝替换非常规文件");
                Some(Blob::file(&dest)?)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        if old.as_ref() == Some(&item.goal) {
            continue;
        }
        let source = item
            .source
            .as_ref()
            .context("复用文件已变更，请重新检查更新")?;
        if let Some(blob) = &old {
            parents(&backup, &item.role, true)?;
            rebuild(&backup.join(&item.role), blob, &mut || true, |w| {
                io::copy(&mut fs::File::open(&dest)?, w)
            })?;
        }
        changes.push((item, source, dest, old));
    }
    changes.sort_by_key(|(it, ..)| it.role == EXE);
    let mut done = 0;
    let result = (|| {
        for (it, source, dest, _) in &changes {
            it.goal.check(source)?;
            rename_retry(source, dest)?;
            done += 1;
        }
        launch()
    })();
    if let Err(e) = result {
        let mut failures = vec![];
        for (it, _, dest, old) in changes[..done].iter().rev() {
            let restore = || -> Result<()> {
                if let Some(old) = old {
                    let recovery = stage.join("recover.bin");
                    rebuild(&recovery, old, &mut || true, |w| {
                        io::copy(&mut fs::File::open(backup.join(&it.role))?, w)
                    })?;
                    rename_retry(&recovery, dest)?;
                    old.check(dest)?;
                } else {
                    it.goal.check(dest)?;
                    fs::remove_file(dest)?;
                }
                Ok(())
            };
            if let Err(error) = restore() {
                failures.push(format!("{}: {error}", it.role));
                let _ = fs::remove_file(stage.join("recover.bin"));
            }
        }
        if !failures.is_empty() {
            let _ = fs::File::create_new(stage.join("restore-failed"));
            return Err(e.context(format!("请用 previous 恢复：{}", failures.join("；"))));
        }
        return Err(e);
    }
    Ok(())
}

pub(super) fn lock(dir: &Path) -> Result<fs::File> {
    let path = dir.join(".asakoview-install.lock");
    ensure!(!path.try_exists()? || plain_file(&path), "安装锁异常");
    let file = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    file.try_lock().context("其他更新正在进行")?;
    Ok(file)
}
