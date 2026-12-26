//! 插件的“查版本”和“换目录”分开：一次检查只取已安装来源的清单。
//! 本地导入则先在后台暂存验证；确认的是这份实际内容，而不是稍后再读一次的 ZIP。
use super::*;
use asakoview_plugin::{Installed, manifest::Plugin};
use std::cmp::Ordering;
use tempfile::TempDir;

mod check;
pub(super) use check::Checks;

/// 旧清单允许 1、1.2 和 v1.2；补齐缺位后按 SemVer 比较，包括预发布标识，忽略构建号。
/// 任意文本仍允许首次安装，但不能用字典序猜出“新版”而覆盖用户的安装。
fn version(input: &str) -> Option<semver::Version> {
    let input = input.trim();
    let input = input.strip_prefix(['v', 'V']).unwrap_or(input);
    let end = input.find(['-', '+']).unwrap_or(input.len());
    let (base, suffix) = input.split_at(end);
    match base.matches('.').count() {
        0 => format!("{base}.0.0{suffix}").parse().ok(),
        1 => format!("{base}.0{suffix}").parse().ok(),
        _ => input.parse().ok(),
    }
}

fn compare(current: &str, candidate: &str) -> Option<Ordering> {
    if current == candidate {
        return Some(Ordering::Equal);
    }
    Some(version(candidate)?.cmp_precedence(&version(current)?))
}

pub fn newer(current: &str, candidate: &str) -> bool {
    compare(current, candidate) == Some(Ordering::Greater)
}

#[derive(Debug)]
pub enum UpdateStatus<'a> {
    Unknown,
    Checking,
    Current,
    Available(&'a str),
    Local,
    External,
    Failed(&'a str),
    Ahead,
}

// UI 关闭或切换标签页也会放弃确认。最多一份暂存包随确认栏存活，
// 目录清理交还后台，避免在点击取消时同步删除成千上万个小文件。
struct Stage(Option<TempDir>, gpui::BackgroundExecutor);

impl Drop for Stage {
    fn drop(&mut self) {
        let temp = self.0.take();
        self.1.spawn(async move { drop(temp) }).detach();
    }
}

enum Candidate {
    Local(Box<Installed>, Stage),
    Market(Item),
}

pub struct Upgrade {
    pub title: String,
    pub hint: &'static str,
    target: Removal,
    candidate: Candidate,
}

/// 新装不能借由下载期间发生的同 ID 安装变成更新；定向导入也绝不能变成新装。
pub(super) enum Intent {
    New,
    Import(Option<Removal>),
    Confirmed(Removal),
}

fn validate_target(target: &Removal, a: &AppState) -> Result<()> {
    ensure!(
        Removal::capture(target.index, a).as_ref() == Some(target),
        tr("插件列表已改变，请重试")
    );
    Ok(())
}

fn target_index(target: Option<&Removal>, id: &str, a: &AppState) -> Result<Option<usize>> {
    if let Some(target) = target {
        validate_target(target, a)?;
        ensure!(target.id == id, tr("插件 ID 不符，请选择此插件的新版包"));
        return Ok(Some(target.index));
    }
    Ok(a.mods
        .catalog
        .installed
        .iter()
        .position(|p| p.plugin.manifest.id == id))
}

impl WorkspaceWindow {
    /// “更新”按钮与普通导入共用选择器，前者锁定用户看到的目录、版本和代次。
    pub fn import_path(&mut self, path: PathBuf, folder: bool, cx: &mut Context<Self>) {
        let selection = self.market.selection.take();
        self.market.begin(tr("正在检查本地插件…"));
        self.install(
            if folder {
                Source::Folder(path)
            } else {
                Source::Zip(path)
            },
            Intent::Import(selection),
            cx,
        );
    }

    fn select_package(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(snapshot) = Removal::capture(index, app(cx)) else {
            return;
        };
        self.market.begin("");
        self.market.finish(String::new(), false);
        self.market.selection = Some(snapshot);
        self.market.import_open = true;
        cx.notify();
    }

    pub fn update_plugin(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.market.busy || !removable(index, cx) {
            return;
        }
        match self.market.update_status(index, cx) {
            UpdateStatus::Local => self.select_package(index, cx),
            UpdateStatus::Available(_) => {
                if let Some(item) = self
                    .market
                    .latest(&app(cx).mods.catalog.installed[index].plugin)
                {
                    self.offer_market(index, item.clone(), cx);
                }
            }
            _ => self.start_check(Some(index), true, cx),
        }
    }

    pub(super) fn offer_market(&mut self, index: usize, item: Item, cx: &mut Context<Self>) {
        self.market.begin("");
        if let Err(e) = self.offer(index, Candidate::Market(item), cx) {
            self.market.finish(e.to_string(), true);
        }
        cx.notify();
    }

    fn offer(&mut self, index: usize, candidate: Candidate, cx: &App) -> Result<()> {
        let a = app(cx);
        plugin_root(a)?;
        ensure!(removable(index, cx), tr("外部目录"));
        let target = Removal::capture(index, a).context(tr("插件列表已改变，请重试"))?;
        let old = &a.mods.catalog.installed[index].plugin;
        let (id, name, ver, source, switched) = match &candidate {
            Candidate::Market(item) => (
                &item.id,
                &item.name,
                &item.version,
                item.repo.clone(),
                !self.market.matches_source(index, item, cx),
            ),
            Candidate::Local(item, _) => {
                let m = &item.plugin.manifest;
                (
                    &m.id,
                    &m.name,
                    &m.version,
                    tr("本地插件").to_owned(),
                    old.origin.is_some(),
                )
            }
        };
        ensure!(id == &target.id, tr("插件 ID 不符，请选择此插件的新版包"));
        let order = compare(&old.manifest.version, ver);
        let current = version_text(&old.manifest.version);
        let ver = version_text(ver);
        match order {
            Some(Ordering::Equal) => {
                self.market.completed = Some(id.clone());
                self.market.finish(
                    format!("{} · {} · v{}", name, tr("已是最新版本"), current),
                    false,
                );
                return Ok(());
            }
            Some(Ordering::Less) => {
                anyhow::bail!("{} · v{} < v{}", tr("本地版本较新"), ver, current)
            }
            None => anyhow::bail!("{}", tr("无法比较版本，请检查 plugin.toml 中的版本号")),
            Some(Ordering::Greater) => {}
        }
        self.market.finish(String::new(), false);
        self.market.upgrade = Some(Upgrade {
            title: format!("{source}   ·   v{current} → v{ver}   ·   {name} ({id})"),
            hint: if switched {
                tr("将更换来源并替换整个插件目录。新版可访问原插件数据，请核对来源后重新启用。")
            } else {
                tr("将替换整个插件目录，保留独立数据。请先保存工作，更新后需重新启用。")
            },
            target,
            candidate,
        });
        Ok(())
    }

    pub fn confirm_upgrade(&mut self, cx: &mut Context<Self>) {
        if self.market.busy {
            return;
        }
        let Some(Upgrade {
            target, candidate, ..
        }) = self.market.upgrade.take()
        else {
            return;
        };
        self.market.begin(tr("正在更新插件…"));
        if let Err(e) = validate_target(&target, app(cx)) {
            self.market.finish(e.to_string(), true);
        } else {
            match candidate {
                Candidate::Local(item, _stage) => {
                    if let Err(e) = self.replace(*item, target, cx) {
                        self.market
                            .finish(format!("{} · {e}", tr("插件更新失败")), true);
                    }
                }
                Candidate::Market(item) => {
                    self.install(Source::Market(item), Intent::Confirmed(target), cx)
                }
            }
        }
        cx.notify();
    }

    pub(super) fn install(&mut self, source: Source, intent: Intent, cx: &mut Context<Self>) {
        let user = match plugin_root(app(cx)) {
            Ok(path) => path.to_owned(),
            Err(e) => {
                self.market.finish(e.to_string(), true);
                cx.notify();
                return;
            }
        };
        let root = user.clone();
        let task = cx.background_spawn(async move { package::prepare(source, &root) });
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let ready = task
                .await
                .map(|(temp, item)| (Stage(Some(temp), executor), item));
            let _ = this.update(cx, |v, cx| {
                let updating = matches!(intent, Intent::Confirmed(_) | Intent::Import(Some(_)));
                let result = ready.and_then(|(stage, item)| {
                    ensure!(plugin_root(app(cx))? == user, tr("插件列表已改变，请重试"));
                    match intent {
                        Intent::Confirmed(target) => return v.replace(item, target, cx),
                        Intent::Import(target) => {
                            if let Some(i) =
                                target_index(target.as_ref(), &item.plugin.manifest.id, app(cx))?
                            {
                                return v.offer(i, Candidate::Local(Box::new(item), stage), cx);
                            }
                        }
                        Intent::New => {}
                    }
                    let id = package::publish(item, &user, &mut state(cx).mods.catalog)?;
                    v.market.completed = Some(id);
                    v.market
                        .finish(tr("已安装并停用，请在本地插件中手动启用").into(), false);
                    cx.refresh_windows();
                    Ok(())
                });
                if let Err(e) = result {
                    let action = if updating {
                        tr("插件更新失败")
                    } else {
                        tr("插件安装失败")
                    };
                    v.market.finish(format!("{action} · {e}"), true);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn replace(&mut self, item: Installed, target: Removal, cx: &mut Context<Self>) -> Result<()> {
        let user = plugin_root(app(cx))?.to_owned();
        validate_target(&target, app(cx))?;
        let version = version_text(&item.plugin.manifest.version).to_owned();
        let (old, backup) =
            package::replace(item, &user, &mut state(cx).mods.catalog, target.index)?;
        mods::retire(old, cx);
        self.market.checks.forget(&target.id);
        self.market.completed = Some(target.id);
        self.market
            .finish(trf!("已更新至 v{}，请重新启用", version), false);
        cx.background_spawn(async move { drop(backup) }).detach();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compare_versions() {
        for (old, new) in [
            ("1.9", "v1.10.0"),
            ("1", "1.0.1"),
            ("1.0.1-rc.9", "1.0.1-rc.10"),
            ("V1.0-rc.1", "1.0.0"),
        ] {
            assert!(newer(old, new));
            assert!(!newer(new, old));
        }
        for (a, b) in [
            ("1.2", "1.2.0+repack"),
            ("1.0+2", "1.0+9"),
            ("alpha", "alpha"),
        ] {
            assert_eq!(compare(a, b), Some(Ordering::Equal));
        }
        assert_eq!(compare("stable", "latest"), None);
    }

    #[test]
    fn targeted_import_refuses_changed_or_wrong_package() -> Result<()> {
        let user = tempfile::tempdir()?;
        let mut a = AppState::new(true);
        let (_guard, item) = package::prepare(Source::Market(examples().remove(0)), user.path())?;
        let id = package::publish(item, user.path(), &mut a.mods.catalog)?;
        let target = Removal::capture(0, &a).unwrap();
        assert_eq!(target_index(Some(&target), &id, &a)?, Some(0));
        assert!(target_index(Some(&target), "different", &a).is_err());
        assert_eq!(target_index(None, &id, &a)?, Some(0));
        assert_eq!(target_index(None, "different", &a)?, None);
        a.mods.generation += 1;
        assert!(target_index(Some(&target), &id, &a).is_err());
        Ok(())
    }
}
