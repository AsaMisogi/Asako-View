//! 检查不遍历 Topic，也不向第三方发送本地插件清单。
//! 内置示例以随应用交付的离线包为准；社区插件只询问安装时记录的 GitHub 仓库。
use super::*;
use async_channel::Receiver;

type Reply = (usize, Result<Item, String>);

#[derive(Default)]
pub(in crate::market) struct Checks {
    active: Option<Receiver<Reply>>,
    pending: HashSet<usize>,
    errors: HashMap<String, (String, String)>,
}

impl Checks {
    pub(in crate::market) fn forget(&mut self, id: &str) {
        self.errors.remove(id);
    }
}

fn matches(plugin: &Plugin, item: &Item) -> bool {
    plugin.manifest.id == item.id
        && plugin
            .origin
            .as_ref()
            .is_some_and(|s| s.eq_ignore_ascii_case(&item.url()))
}

fn status<'a>(current: &str, candidate: &'a str) -> UpdateStatus<'a> {
    match compare(current, candidate) {
        Some(Ordering::Greater) => UpdateStatus::Available(candidate),
        Some(Ordering::Equal) => UpdateStatus::Current,
        Some(Ordering::Less) => UpdateStatus::Ahead,
        None => UpdateStatus::Failed(tr("无法比较版本，请检查 plugin.toml 中的版本号")),
    }
}

impl Panel {
    pub fn checking(&self) -> bool {
        self.checks.active.is_some()
    }

    pub fn matches_source(&self, index: usize, item: &Item, cx: &App) -> bool {
        app(cx)
            .mods
            .catalog
            .installed
            .get(index)
            .is_some_and(|p| matches(&p.plugin, item))
    }

    pub(super) fn latest(&self, plugin: &Plugin) -> Option<&Item> {
        self.items.iter().find(|item| matches(plugin, item))
    }

    pub fn update_status(&self, index: usize, cx: &App) -> UpdateStatus<'_> {
        if !removable(index, cx) {
            return UpdateStatus::External;
        }
        let plugin = &app(cx).mods.catalog.installed[index].plugin;
        let Some(url) = &plugin.origin else {
            return UpdateStatus::Local;
        };
        if self.checks.pending.contains(&index) {
            return UpdateStatus::Checking;
        }
        if let Some((origin, error)) = self.checks.errors.get(&plugin.manifest.id)
            && url == origin
        {
            return UpdateStatus::Failed(error);
        }
        self.latest(plugin).map_or(UpdateStatus::Unknown, |item| {
            status(&plugin.manifest.version, &item.version)
        })
    }

    /// 两个页面复用同一份最新清单。检查单个仓库不清空已有搜索结果，
    /// 也不因其恰好声明了相同 ID 就覆盖另一个仓库的记录。
    pub(in crate::market) fn record(&mut self, item: Item) {
        if self.items.is_empty() {
            self.items = examples();
        }
        if self
            .checks
            .errors
            .get(&item.id)
            .is_some_and(|(url, _)| url.eq_ignore_ascii_case(&item.url()))
        {
            self.checks.forget(&item.id);
        }
        if let Some(slot) = self.items.iter_mut().find(|old| {
            old.sample == item.sample
                && old.repo.eq_ignore_ascii_case(&item.repo)
                && (!item.sample || old.id == item.id)
        }) {
            *slot = item;
        } else {
            self.items.push(item);
        }
    }
}

struct Request {
    index: usize,
    id: String,
    origin: String,
}

impl Request {
    fn inspect(&self, agent: &ureq::Agent, bundled: &[Item], offline: bool) -> Result<Item> {
        if let Some(sample) = bundled
            .iter()
            .find(|item| item.id == self.id && self.origin == item.url())
        {
            return Ok(sample.clone());
        }
        // 来源文件也可能由用户从备份恢复。它只允许指向合法 owner/repo，
        // 不能作为请求地址直接 GET；仓库更名或 ID 改变时也不能串包。
        let repo = repository(&self.origin).context(tr("请输入公开的 GitHub 仓库地址"))?;
        ensure!(!offline, "offline");
        let (item, _) = metadata(agent, &repo)?;
        ensure!(item.id == self.id, tr("插件 ID 不符，请选择此插件的新版包"));
        Ok(item)
    }
}

/// 固定上限的短任务，复用连接并逐个回报。取消后不再分配下一项，
// 旧请求即使稍后返回也不能覆盖下一轮结果。
fn check_batch(jobs: Vec<Request>, offline: bool, cx: &App) -> Receiver<Reply> {
    let count = jobs.len();
    let (tx, rx) = async_channel::bounded(count);
    let (send, queue) = async_channel::bounded(count);
    for job in jobs {
        send.try_send(job).expect("队列按任务数分配");
    }
    drop(send);
    let bundled = Arc::new(examples());
    let agent = client(12);
    for _ in 0..count.min(4) {
        let (tx, queue, bundled, agent) =
            (tx.clone(), queue.clone(), bundled.clone(), agent.clone());
        cx.background_spawn(async move {
            while !tx.is_closed()
                && let Ok(job) = queue.try_recv()
            {
                let result = job
                    .inspect(&agent, &bundled, offline)
                    .map_err(|e| e.to_string());
                if tx.try_send((job.index, result)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }
    rx
}

impl WorkspaceWindow {
    pub fn check_plugins(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        self.start_check(index, false, cx);
    }

    pub fn cancel_plugin_check(&mut self, cx: &mut Context<Self>) {
        if let Some(rx) = self.market.checks.active.take() {
            rx.close();
            self.market.checks.pending.clear();
            self.market.finish(tr("已取消检查").into(), false);
            cx.notify();
        }
    }

    pub(super) fn start_check(
        &mut self,
        index: Option<usize>,
        offer: bool,
        cx: &mut Context<Self>,
    ) {
        let a = app(cx);
        if self.market.busy || plugin_root(a).is_err() {
            return;
        }
        let generation = a.mods.generation;
        let mut jobs = vec![];
        let mut local = 0;
        let mut external = 0;
        for (i, p) in a.mods.catalog.installed.iter().enumerate() {
            if index.is_some_and(|n| n != i) {
                continue;
            }
            if !removable(i, cx) {
                external += 1;
                continue;
            }
            if let Some(origin) = &p.plugin.origin {
                jobs.push(Request {
                    index: i,
                    id: p.plugin.manifest.id.clone(),
                    origin: origin.clone(),
                });
            } else if index.is_some() {
                self.select_package(i, cx);
                return;
            } else {
                local += 1;
            }
        }
        let total = jobs.len();
        self.market.begin(tr("正在检查…"));
        if total == 0 {
            self.market.finish(summary(0, 0, local, external, 0), false);
            cx.notify();
            return;
        }
        self.market.checks.pending = jobs.iter().map(|job| job.index).collect();
        let rx = check_batch(jobs, a.test, cx);
        self.market.checks.active = Some(rx.clone());
        let mut updates = 0;
        let mut errors = 0;
        let mut first_update: Option<usize> = None;
        cx.spawn(async move |this, cx| {
            while let Ok((i, result)) = rx.recv().await {
                let more = this.update(cx, |v, cx| {
                    let m = &mut v.market;
                    if !m
                        .checks
                        .active
                        .as_ref()
                        .is_some_and(|r| r.same_channel(&rx))
                    {
                        return false;
                    }
                    let a = app(cx);
                    if a.mods.generation != generation || plugin_root(a).is_err() {
                        v.cancel_plugin_check(cx);
                        v.market.finish(tr("插件列表已改变，请重试").into(), true);
                        return false;
                    }
                    let plugin = &a.mods.catalog.installed[i].plugin;
                    m.checks.pending.remove(&i);
                    let id = &plugin.manifest.id;
                    match result {
                        Ok(item) if matches(plugin, &item) => m.record(item),
                        other => {
                            let err = other
                                .err()
                                .unwrap_or_else(|| tr("插件列表已改变，请重试").into());
                            m.checks.errors.insert(
                                id.clone(),
                                (plugin.origin.clone().unwrap_or_default(), err),
                            );
                        }
                    }
                    let status = m.update_status(i, cx);
                    let available = matches!(status, UpdateStatus::Available(_));
                    if available && first_update.is_none_or(|first| i < first) {
                        first_update = Some(i);
                    }
                    updates += usize::from(available);
                    errors += usize::from(matches!(status, UpdateStatus::Failed(_)));
                    let left = m.checks.pending.len();
                    if left > 0 {
                        m.note = format!("{}   {} / {total}", tr("正在检查…"), total - left);
                    } else {
                        let message = if index.is_some() {
                            let label = match status {
                                UpdateStatus::Available(version) => {
                                    trf!("可更新至 v{}", version_text(version))
                                }
                                UpdateStatus::Current => tr("已是最新版本").into(),
                                UpdateStatus::Ahead => tr("本地版本较新").into(),
                                UpdateStatus::Failed(e) => format!("{} · {e}", tr("检查失败")),
                                _ => tr("插件列表已改变，请重试").into(),
                            };
                            format!("{} · {label}", plugin.manifest.name)
                        } else {
                            summary(total, updates, local, external, errors)
                        };
                        m.checks.active = None;
                        m.finish(message, errors > 0);
                        // 即便搜索词隐藏了这张卡，也能从底栏跳到本地列表中的第一处更新。
                        if index.is_none()
                            && let Some(first) = first_update
                        {
                            m.completed =
                                Some(a.mods.catalog.installed[first].plugin.manifest.id.clone());
                        }
                        if offer && available {
                            v.update_plugin(i, cx);
                        }
                    }
                    cx.notify();
                    left > 0
                });
                if !matches!(more, Ok(true)) {
                    break;
                }
            }
            rx.close();
        })
        .detach();
        cx.notify();
    }
}

fn summary(total: usize, updates: usize, local: usize, external: usize, errors: usize) -> String {
    let mut parts = vec![];
    if total > 0 {
        parts.push(trf!("已检查 {} 个 · {} 个可更新", total, updates));
    }
    if errors > 0 {
        parts.push(trf!("{} 个检查失败", errors));
    }
    if local > 0 {
        parts.push(trf!("{} 个需导入新版包", local));
    }
    if external > 0 {
        parts.push(trf!("{} 个外部目录", external));
    }
    if parts.is_empty() {
        return tr("尚未安装插件").into();
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn origin_and_id_both_must_match() -> Result<()> {
        let user = tempfile::tempdir()?;
        let samples = examples();
        let sample = samples[0].clone();
        let (_stage, mut p) = package::prepare(Source::Market(sample.clone()), user.path())?;
        assert!(matches(&p.plugin, &sample));
        let mut other = sample.clone();
        other.repo = "someone/other".into();
        other.sample = false;
        assert!(!matches(&p.plugin, &other));
        p.plugin.origin = None;
        assert!(!matches(&p.plugin, &sample));
        let mut job = Request {
            index: 0,
            id: sample.id.clone(),
            origin: sample.url(),
        };
        let agent = client(1);
        assert_eq!(job.inspect(&agent, &samples, true)?.version, sample.version);
        for bad in [
            "https://example.org/user/repo",
            "https://github.com/u/../r",
            "https://github.com/owner/project?other",
        ] {
            job.origin = bad.to_owned();
            assert!(job.inspect(&agent, &samples, false).is_err());
        }
        Ok(())
    }
}
