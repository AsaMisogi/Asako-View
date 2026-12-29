//! 本地导入和市场下载共用安装事务。搜索词只在本地过滤；清单不是信任凭据，
//! 安装时重新核对实际内容，禁用标识随目录一起发布，绝不运行安装脚本。
mod catalog;
mod discovery;
pub(crate) mod net;
mod package;
mod proxy;
mod upgrade;
use super::*;
use anyhow::{Context as _, Result, ensure};
use asakoview_plugin::manifest::Manifest;
pub use catalog::{SkipReason, SkippedRepo, SortBy, SortOrder, sort_items};
use discovery::{Discovery, Scope, discover, metadata};
use net::{Client, client};
use package::{Removal, Source};
pub use upgrade::{UpdateStatus, Upgrade, newer};
const TOPIC: &str = "https://github.com/topics/asakoview-plugin";
const MAX: u64 = 16 << 20;
const OFFICIAL: &str = "AsaMisogi/Asako-View";
const SAMPLE_IDS: [&str; 5] = [
    "draft",
    "orbit",
    "pulse",
    "matcha-paper-theme",
    "markdown-quote",
];

/// 来源由安装时记录的地址决定，不能仅凭同名 ID 给本地包贴上内置标记。
pub fn source_label(index: usize, cx: &App) -> &'static str {
    let p = &app(cx).mods.catalog.installed[index].plugin;
    if !removable(index, cx) {
        return tr("外部目录");
    }
    let id = p.manifest.id.as_str();
    match &p.origin {
        Some(url)
            if SAMPLE_IDS.contains(&id)
                && url.eq_ignore_ascii_case(&format!(
                    "https://github.com/{OFFICIAL}/tree/main/plugins/{id}"
                )) =>
        {
            tr("内置示例")
        }
        Some(_) => tr("社区插件"),
        None => tr("本地导入"),
    }
}

/// 兼容清单作者写入的 v1.2、V1.2；按钮和译文自带 v 前缀，非数字版本名保留原文。
pub fn version_text(raw: &str) -> &str {
    let raw = raw.trim();
    raw.strip_prefix(['v', 'V'])
        .filter(|tail| tail.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or(raw)
}

#[derive(Clone)]
pub struct Item {
    pub repo: String,
    pub id: String,
    pub name: String,
    pub description: String,
    pub author: String,
    pub version: String,
    pub script: bool,
    pub views: bool,
    pub theme: bool,
    pub icon: Option<String>,
    sample: bool,
    pub created_at: Option<String>,
    pub created_ts: Option<i64>,
    pub updated_at: Option<String>,
    pub updated_ts: Option<i64>,
    pub stars: Option<u64>,
    pub archived: bool,
    pub default_branch: Option<String>,
}

impl Item {
    pub fn is_sample(&self) -> bool {
        self.sample
    }

    pub fn matches(&self, term: &str) -> bool {
        // 列表动效会连续重绘；没有关键词时无需为每个仓库拼接并转换整段简介。
        if term.trim().is_empty() {
            return true;
        }
        let text = [
            &self.name,
            &self.description,
            &self.repo,
            &self.author,
            &self.id,
        ]
        .map(String::as_str)
        .join(" ")
        .to_lowercase();
        term.to_lowercase()
            .split_whitespace()
            .all(|q| text.contains(q))
    }
    pub fn url(&self) -> String {
        if self.sample {
            format!(
                "https://github.com/{}/tree/main/plugins/{}",
                self.repo, self.id
            )
        } else {
            format!("https://github.com/{}", self.repo)
        }
    }
}

type SampleFiles = &'static [(&'static str, &'static str)];
fn sample(id: &str) -> (&'static str, SampleFiles) {
    // 内置示例与开发目录直接共用源码。安装多文件示例时也要把页面依赖一起交给暂存区。
    macro_rules! bundle {
        ($id:literal, $($file:literal),+) => {
            (
                include_str!(concat!("../../../plugins/", $id, "/plugin.toml")),
                &[$(($file, include_str!(concat!("../../../plugins/", $id, "/", $file)))),+],
            )
        }
    }
    match id {
        "draft" => bundle!("draft", "index.html"),
        "orbit" => bundle!("orbit", "index.html"),
        "pulse" => bundle!("pulse", "index.html", "main.rhai", "pulse.js", "README.md"),
        "markdown-quote" => bundle!("markdown-quote", "main.rhai"),
        "matcha-paper-theme" => bundle!("matcha-paper-theme", "theme.toml"),
        _ => unreachable!(),
    }
}

#[derive(Default)]
pub struct Panel {
    pub ui: crate::overlays::market_page::PanelUi,
    pub open: bool,
    /// 汇总状态沿用旧的变更操作互斥语义；只读入口分别用 can_explore / can_check。
    pub busy: bool,
    pub discovering: bool,
    explore_client: Option<Arc<Client>>,
    pub explore_note: String,
    pub check_note: String,
    explore_failed: bool,
    // 仅让报错取代当次搜索的空态，输入新关键词后仍可清空筛选或识别新地址。
    explore_query: String,
    check_failed: bool,
    pub skipped: Vec<SkippedRepo>,
    retry_info: HashMap<String, discovery::Repo>,
    pub rate_limited: bool,
    pub sort_by: SortBy,
    pub sort_order: SortOrder,
    pub failed: bool,
    pub note: String,
    pub items: Vec<Item>,
    pub confirm: Option<usize>,
    pub guide: bool,
    pub import_open: bool,
    selection: Option<Removal>,
    pub upgrade: Option<Upgrade>,
    checks: upgrade::Checks,
    pub installing: Option<usize>,
    pub completed: Option<String>,
    pub removing: Option<String>,
    pub clearing: Option<usize>,
    pub uninstalling: bool,
    removal: Option<Removal>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        // 关闭整个窗口时终止后台枚举；仅切回本地页不取消。
        if let Some(agent) = &self.explore_client {
            agent.cancel();
        }
        self.checks.cancel();
    }
}

impl Panel {
    pub fn discovery_error(&self, query: &str) -> Option<&str> {
        (self.explore_failed && self.explore_query == query.trim()).then_some(&self.explore_note)
    }

    pub fn available(&self, index: usize, cx: &App) -> Option<&str> {
        match self.update_status(index, cx) {
            UpdateStatus::Available(version) => Some(version),
            _ => None,
        }
    }

    pub fn update_count(&self, cx: &App) -> usize {
        (0..app(cx).mods.catalog.installed.len())
            .filter(|&i| self.available(i, cx).is_some())
            .count()
    }

    pub fn import_target(&self) -> Option<usize> {
        self.selection.as_ref().map(|target| target.index)
    }

    pub(crate) fn awaiting_confirmation(&self) -> bool {
        self.confirm.is_some()
            || self.clearing.is_some()
            || self.removing.is_some()
            || self.upgrade.is_some()
    }

    pub(crate) fn dismiss_choices(&mut self) -> bool {
        let visible = self.import_open || self.awaiting_confirmation();
        self.import_open = false;
        self.selection = None;
        self.removal = None;
        self.confirm = None;
        self.removing = None;
        self.clearing = None;
        self.upgrade = None;
        visible
    }

    pub fn can_explore(&self) -> bool {
        !self.discovering && (!self.busy || self.checking())
    }

    pub fn can_check(&self) -> bool {
        !self.checking() && (!self.busy || self.discovering)
    }

    fn retryable_repos(&self) -> Vec<discovery::Repo> {
        self.skipped
            .iter()
            .filter(|s| s.retryable)
            .map(|s| {
                self.retry_info
                    .get(&s.repo.to_ascii_lowercase())
                    .cloned()
                    .unwrap_or_else(|| discovery::Repo::bare(s.repo.clone()))
            })
            .collect()
    }

    /// 新一批任务不沿用上一次的成功标记或危险操作确认。
    fn begin(&mut self, note: &str) {
        self.busy = true;
        self.failed = false;
        self.explore_note.clear();
        self.check_note.clear();
        self.explore_failed = false;
        self.check_failed = false;
        self.dismiss_choices();
        self.completed = None;
        self.note = note.into();
    }

    fn finish(&mut self, note: String, failed: bool) {
        self.busy = false;
        self.uninstalling = false;
        self.installing = None;
        self.failed = failed;
        self.note = note;
    }

    /// 并行任务只写自己的进度。旧底栏仍读 note；后结束的一方不会抹掉前一方。
    fn read_status(&mut self) {
        self.busy = self.discovering || self.checking();
        self.failed = self.explore_failed || self.check_failed;
        self.note = [self.explore_note.as_str(), self.check_note.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
    }

    fn start_explore(&mut self) -> Arc<Client> {
        if !self.busy {
            self.begin("");
        }
        let agent = Arc::new(client(30));
        self.explore_client = Some(agent.clone());
        self.discovering = true;
        self.explore_failed = false;
        self.explore_note = tr("正在检查 GitHub 仓库…").into();
        self.read_status();
        agent
    }

    fn finish_explore(&mut self, message: String, failed: bool) {
        self.explore_client = None;
        self.discovering = false;
        self.explore_failed = failed;
        self.explore_note = message;
        self.read_status();
    }

    fn apply_discovery(&mut self, scope: &Scope, result: Discovery) {
        let Discovery {
            items,
            skipped,
            rate_limited,
            retry_info,
        } = result;
        let count = items.len();
        let skipped_count = skipped.len();
        let direct_error = matches!(scope, Scope::Direct(_))
            .then(|| skipped.first())
            .flatten();
        let failed = direct_error.is_some();
        let note = direct_error.map_or_else(
            || trf!("找到 {} 个社区插件 · 跳过 {} 个仓库", count, skipped_count),
            ToString::to_string,
        );
        if matches!(scope, Scope::Catalog) {
            self.items = examples();
            self.skipped.clear();
            self.retry_info.clear();
            self.rate_limited = rate_limited;
        } else {
            // 单查/重试仅更新目标仓库。相同 ID 的其它来源及不参与重试的记录保持原样。
            let mut visited: HashSet<_> =
                items.iter().map(|i| i.repo.to_ascii_lowercase()).collect();
            self.items
                .retain(|i| i.sample || !visited.contains(&i.repo.to_ascii_lowercase()));
            visited.extend(skipped.iter().map(|s| s.repo.to_ascii_lowercase()));
            self.skipped
                .retain(|s| !visited.contains(&s.repo.to_ascii_lowercase()));
            self.retry_info.retain(|key, _| !visited.contains(key));
            self.rate_limited |= rate_limited;
        }
        self.skipped.extend(skipped);
        self.retry_info.extend(retry_info);
        self.items.extend(items);
        sort_items(&mut self.items, self.sort_by, self.sort_order);
        self.finish_explore(note, failed);
    }
}

/// 渲染时仅比较路径，不做磁盘 I/O。真正移动目录前再核验目录、链接和清单。
pub fn removable(index: usize, cx: &App) -> bool {
    let a = app(cx);
    a.data_dir.as_deref().is_some_and(|user| {
        a.mods
            .catalog
            .installed
            .get(index)
            .is_some_and(|p| p.plugin.directory.parent() == Some(&user.join("plugins")))
    })
}

pub fn repository(input: &str) -> Option<String> {
    let s = input.trim().trim_end_matches('/');
    let s = s.strip_prefix("https://github.com/").unwrap_or(s);
    let s = s.strip_suffix(".git").unwrap_or(s);
    let (owner, repo) = s.split_once('/')?;
    if owner.len() > 39
        || repo.len() > 100
        || owner.starts_with('-')
        || !owner
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        || !repo
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        || owner.is_empty()
        || matches!(repo, "" | "." | "..")
        || owner == "topics"
    {
        return None;
    }
    Some(s.to_owned())
}

fn candidates(html: &str) -> Vec<String> {
    let mut repos = Vec::new();
    let mut seen = HashSet::new();
    // GitHub 先后使用 hovercard 及仓库标题卡片。只提取 owner/repo，绝不跟随页面给出的任意 URL。
    for tag in html
        .split('<')
        .filter_map(|s| s.split_once('>').map(|(tag, _)| tag))
    {
        let attr = |key: &str| {
            let rest = tag.split_once(key)?.1;
            let quote = rest.chars().next()?;
            matches!(quote, '"' | '\'').then_some(())?;
            rest[1..].split_once(quote).map(|p| p.0)
        };
        let path = if attr("data-hovercard-type=") == Some("repository") {
            attr("data-hovercard-url=").and_then(|s| s.strip_suffix("/hovercard"))
        } else if tag.contains("REPOSITORY_CARD")
            || tag.contains("REPOSITORY_NAME_HEADING")
            || tag.contains("text-bold wb-break-word")
        {
            attr("href=")
        } else {
            None
        };
        if let Some(repo) = path.and_then(|p| p.strip_prefix('/')).and_then(repository)
            && seen.insert(repo.to_ascii_lowercase())
        {
            repos.push(repo);
        }
    }
    repos
}

fn valid_path(path: &str) -> bool {
    path.len() <= 220 && path.split('/').all(storage::valid_component)
}

fn parse(repo: &str, data: &[u8], sample: bool) -> Result<(Item, Vec<String>)> {
    let m: Manifest = toml::from_str(std::str::from_utf8(data)?)
        .map_err(|e| anyhow::anyhow!("{}", e.message()))?;
    asakoview_plugin::validate(&m)?;
    let invalid = tr("字段无效或过长");
    ensure!(
        storage::valid_component(&m.id) && !m.id.contains('/'),
        "id · {invalid}"
    );
    for (field, value, max) in [
        ("id", &m.id, 96),
        ("version", &m.version, 240),
        ("name", &m.name, 240),
        ("author", &m.author, 240),
    ] {
        ensure!(
            (field == "author" || !value.trim().is_empty())
                && value.len() <= max
                && !value.chars().any(char::is_control),
            "{field} · {invalid}"
        );
    }
    ensure!(m.description.len() <= 4096, "description · {invalid}");
    let script = m.scripted();
    let views = !m.views.is_empty();
    let theme = m.theme.is_some();
    let mut files: Vec<PathBuf> = m.views.iter().map(|v| v.page.clone()).collect();
    if let Some(p) = m.theme {
        files.push(p);
    }
    if script {
        files.push(m.entry.unwrap_or_else(|| "main.rhai".into()));
    }
    let files = files
        .into_iter()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .collect::<Vec<_>>();
    ensure!(!files.is_empty(), tr("未找到插件入口"));
    for file in &files {
        ensure!(valid_path(file), "{} · {file}", tr("插件路径无效或重复"));
    }
    Ok((
        Item {
            repo: repo.into(),
            id: m.id,
            name: m.name,
            version: m.version,
            description: m.description,
            author: m.author,
            icon: m.icon,
            script,
            views,
            theme,
            sample,
            created_at: None,
            created_ts: None,
            updated_at: None,
            updated_ts: None,
            stars: None,
            archived: false,
            default_branch: None,
        },
        files,
    ))
}

pub fn examples() -> Vec<Item> {
    SAMPLE_IDS
        .into_iter()
        .map(|id| {
            parse(OFFICIAL, sample(id).0.as_bytes(), true)
                .expect("内置示例清单")
                .0
        })
        .collect()
}

/// 除隔离的扩展测试外，测试路径不允许触碰真实插件。恢复备份和重扫期间
/// 也不能发布目录，否则后台加载的旧快照会覆盖刚才的更改。
fn plugin_root(a: &AppState) -> Result<&Path> {
    ensure!(
        !a.safe_mode
            && !a.blocked()
            && !a.mods.loading
            && a.mods.cleaning.is_empty()
            && (!a.isolated() || a.testing_extensions()),
        tr("插件列表已改变，请重试")
    );
    a.data_dir
        .as_deref()
        .context(tr("数据目录不可写或正在备份，请检查后重试"))
}

impl WorkspaceWindow {
    pub fn market_visible(&self) -> bool {
        self.market.open
            && self.modal == Modal::Settings
            && self.settings_page == SettingsPage::Mods
    }
    /// 由真实的进页动作调用一次，不在 render 中触发。恢复的搜索词只用来过滤，
    /// 即便上次粘贴的是仓库地址，自动刷新也不把它当作用户新提交的请求。
    pub fn auto_refresh_market(&mut self, cx: &mut Context<Self>) {
        let a = app(cx);
        if a.isolated() || !a.config.market_auto_refresh || self.market.discovering {
            return;
        }
        let installed = !a.mods.catalog.installed.is_empty();
        self.start_discovery(Scope::Catalog, cx);
        if installed {
            self.check_plugins(None, cx);
        }
    }

    pub fn explore(&mut self, cx: &mut Context<Self>) {
        if !self.market.can_explore() || app(cx).isolated() {
            return;
        }
        let query = self.field.value.trim();
        let scope = if let Some(repo) = repository(query) {
            Scope::Direct(repo)
        } else if query.contains('/') {
            if !self.market.busy {
                self.market.begin("");
            }
            self.market.explore_query = query.to_owned();
            self.market
                .finish_explore(tr("请输入公开的 GitHub 仓库地址").into(), true);
            cx.notify();
            return;
        } else {
            Scope::Catalog
        };
        self.start_discovery(scope, cx);
    }

    pub fn retry_skipped(&mut self, cx: &mut Context<Self>) {
        let repos = self.market.retryable_repos();
        if !repos.is_empty() {
            self.start_discovery(Scope::Retry(repos), cx);
        }
    }

    pub fn cancel_explore(&mut self, cx: &mut Context<Self>) {
        if let Some(agent) = self.market.explore_client.take() {
            agent.cancel();
            self.market.finish_explore(tr("已取消探索").into(), false);
            cx.notify();
        }
    }

    fn start_discovery(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if !self.market.can_explore() || app(cx).isolated() {
            return;
        }
        let query = self.field.value.trim().to_owned();
        let agent = self.market.start_explore();
        self.market.explore_query.clone_from(&query);
        let job = cx.background_spawn(async move {
            let result = discover(&agent, &scope);
            (agent, scope, result)
        });
        cx.spawn(async move |this, cx| {
            let (agent, scope, result) = job.await;
            let _ = this.update(cx, |v, cx| {
                // 取消后允许立即重启，不等旧 socket 超时，也不接收上一轮的迟到回调。
                if !v
                    .market
                    .explore_client
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, &agent))
                {
                    return;
                }
                match result {
                    Ok(result) => {
                        if matches!(scope, Scope::Direct(_)) && !result.items.is_empty() {
                            if v.market_visible()
                                && !v.field.is_composing()
                                && v.field.value.trim() == query
                            {
                                v.field = Default::default();
                            } else if !v.market_visible() && v.market.ui.query.trim() == query {
                                v.market.ui.query.clear();
                            }
                        }
                        v.market.apply_discovery(&scope, result);
                    }
                    Err(e) => v.market.finish_explore(
                        format!("{} · {e}", tr("无法读取目录或插件，请检查网络和仓库格式")),
                        true,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub fn install_item(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.market.busy {
            return;
        }
        let Some(item) = self.market.items.get(i) else {
            return;
        };
        if let Some(index) = app(cx)
            .mods
            .catalog
            .installed
            .iter()
            .position(|p| p.plugin.manifest.id == item.id)
        {
            self.offer_market(index, item.clone(), cx);
            return;
        }
        if self.market.confirm != Some(i) {
            self.market.upgrade = None;
            self.market.confirm = Some(i);
            self.market.completed = None;
            self.market.removing = None;
            self.market.note.clear();
            self.market.failed = false;
            cx.notify();
            return;
        }
        let item = item.clone();
        self.market.begin(if item.sample {
            tr("正在检查插件…")
        } else {
            tr("正在下载并检查插件…")
        });
        self.market.installing = Some(i);
        self.install(Source::Market(item), upgrade::Intent::New, cx);
    }

    pub fn import_plugin(&mut self, folder: bool, cx: &mut Context<Self>) {
        if self.market.busy || app(cx).isolated() {
            return;
        }
        let prompt = if folder {
            tr("选择插件文件夹")
        } else {
            tr("选择插件 ZIP")
        };
        let selection = self.market.selection.take();
        self.market.begin("");
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picker.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update(cx, |v, cx| {
                match result {
                    Ok(Some(mut files)) if !files.is_empty() => {
                        let path = files.pop().unwrap();
                        v.market.selection = selection;
                        v.import_path(path, folder, cx);
                    }
                    Ok(_) => v.market.finish(String::new(), false),
                    Err(e) => v.market.finish(e.to_string(), true),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn clear_plugin_data(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.market.busy {
            return;
        }
        let Ok(root) = plugin_root(app(cx)).map(Path::to_owned) else {
            return;
        };
        let Some(target) = Removal::capture(index, app(cx)) else {
            return;
        };
        if self.market.clearing != Some(index) {
            self.market.dismiss_choices();
            self.market.dismiss_result();
            self.market.clearing = Some(index);
            self.market.removal = Some(target);
            cx.notify();
            return;
        }
        if self.market.removal.as_ref() != Some(&target) {
            self.market.dismiss_choices();
            self.market
                .finish(tr("插件列表已改变，请重试").into(), true);
            cx.notify();
            return;
        }
        self.market.begin(tr("正在清理插件数据…"));
        if app(cx).mods.catalog.installed[index].plugin.enabled {
            mods::toggle(index, cx);
        }
        let id = target.id;
        state(cx).mods.cleaning.insert(id.clone());
        // toggle 会在本帧结束时撤销所有窗口的挂载；等待后台任务退场、浏览器
        // 释放文件句柄。清理期间全局禁止重新启用此包，关掉设置页也要解除占位。
        cx.spawn(async move |this, cx| {
            let until = Instant::now() + Duration::from_secs(10);
            let success = loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                if Instant::now() >= until {
                    break false;
                }
                if cx.update(|cx| app(cx).mods.running.values().any(|r| r.plugin == id)) {
                    continue;
                }
                let base = root.clone();
                let key = extensions::data_key(&id);
                let result = cx
                    .background_spawn(async move { package::clear_data(&base, &key) })
                    .await;
                match result {
                    Ok(()) => break true,
                    Err(e)
                        if e.downcast_ref::<std::io::Error>()
                            .is_some_and(|e| matches!(e.raw_os_error(), Some(5 | 32 | 33))) =>
                    {
                        continue;
                    }
                    Err(_) => break false,
                }
            };
            cx.update(|cx| {
                state(cx).mods.cleaning.remove(&id);
                cx.refresh_windows();
            });
            let _ = this.update(cx, |v, cx| {
                let msg = if success {
                    tr("已清理插件数据，插件保持停用。")
                } else {
                    tr("清理未完成，请关闭占用文件的程序后重试。")
                };
                v.market.finish(msg.into(), !success);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub fn uninstall_plugin(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.market.busy || !removable(index, cx) {
            return;
        }
        let Some(snapshot) = Removal::capture(index, app(cx)) else {
            return;
        };
        if self.market.removing.as_ref() != Some(&snapshot.id) {
            self.market.removing = Some(snapshot.id.clone());
            self.market.removal = Some(snapshot);
            self.market.confirm = None;
            self.market.completed = None;
            self.market.failed = false;
            self.market.note.clear();
            cx.notify();
            return;
        }
        let confirmed = self.market.removal.take();
        self.market.begin(tr("正在卸载插件…"));
        self.market.uninstalling = true;
        // 在同一个 UI 回调内完成确认核对、同卷改名和停用。目录不是由字符串拼接猜出，
        // 旧索引即使恰好指向同名插件，只要代次或路径不同也会拒绝。
        let result = plugin_root(app(cx)).and_then(|user| {
            ensure!(
                confirmed.as_ref() == Some(&snapshot),
                tr("插件列表已改变，请重试")
            );
            snapshot.detach(user)
        });
        match result {
            Err(e) => self
                .market
                .finish(format!("{} · {e}", tr("插件卸载失败")), true),
            Ok(trash) => {
                self.market.checks.forget(&snapshot.id);
                mods::forget(index, cx);
                let task = cx.background_spawn(async move {
                    let path = trash.path().to_owned();
                    trash.close().map_err(|e| {
                        format!(
                            "{} · {} · {e}",
                            tr("插件已移除，部分文件仍被占用"),
                            path.display()
                        )
                    })
                });
                cx.spawn(async move |this, cx| {
                    let cleanup = task.await;
                    let _ = this.update(cx, |v, cx| {
                        match cleanup {
                            Ok(()) => v.market.finish(tr("已卸载").into(), false),
                            Err(message) => v.market.finish(message, true),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_state_only_reports_failure_for_the_submitted_query() {
        let mut panel = Panel::default();
        panel.explore_query = "owner/plugin".to_owned();
        panel.finish_explore("HTTP 503".into(), true);
        assert_eq!(panel.discovery_error("owner/plugin "), Some("HTTP 503"));
        assert_eq!(panel.discovery_error("owner/other"), None);
        panel.finish_explore("ok".into(), false);
        assert_eq!(panel.discovery_error("owner/plugin"), None);
    }

    #[test]
    fn targeted_retry_keeps_permanent_skips_and_other_sources() {
        let mut panel = Panel::default();
        let mut original = examples().remove(0);
        original.sample = false;
        original.repo = "u/ok".into();
        let mut retry = original.clone();
        retry.repo = "u/retry".into();
        panel.apply_discovery(
            &Scope::Catalog,
            Discovery {
                items: vec![original],
                skipped: vec![
                    SkippedRepo::new("u/bad", SkipReason::InvalidManifest, "version"),
                    SkippedRepo::new("u/retry", SkipReason::Network, "timeout"),
                ],
                rate_limited: true,
                ..Default::default()
            },
        );
        let pending = panel.retryable_repos();
        assert_eq!(pending.len(), 1);
        panel.apply_discovery(
            &Scope::Retry(pending),
            Discovery {
                items: vec![retry],
                ..Default::default()
            },
        );
        assert_eq!(panel.items.iter().filter(|i| !i.is_sample()).count(), 2);
        assert_eq!(panel.skipped.len(), 1);
        assert_eq!(panel.skipped[0].repo, "u/bad");
        assert!(panel.rate_limited && !panel.skipped[0].retryable);
        assert!(panel.retryable_repos().is_empty());
        panel.apply_discovery(&Scope::Catalog, Discovery::default());
        assert!(panel.skipped.is_empty() && !panel.rate_limited);
        assert!(panel.items.iter().all(Item::is_sample));
    }

    #[test]
    fn topic_and_untrusted_paths() {
        let cards = r#"<a data-hovercard-type='repository' data-hovercard-url='/user/one/hovercard'>
            <a class="text-bold wb-break-word" href="/user/TWO"><a data-hydro-click="REPOSITORY_CARD" href="/user/two">
            <a data-hydro-click="REPOSITORY_CARD" href="/topics/asakoview-plugin">"#;
        assert_eq!(candidates(cards), ["user/one", "user/TWO"]);
        for bad in [
            "https://example.com/x/y",
            "../foo",
            "user/..",
            "user/name?ref=x",
            "a/b/c",
        ] {
            assert!(repository(bad).is_none());
        }
        for bad in [
            "../file",
            "c:/foo",
            "a/b:exe",
            "a\\b",
            "a/con.txt",
            "/abs",
            "NUL",
        ] {
            assert!(!valid_path(bad));
        }
    }
}
