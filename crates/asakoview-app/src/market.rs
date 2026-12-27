//! 本地导入和市场下载共用安装事务。搜索词只在本地过滤；清单不是信任凭据，
//! 安装时重新核对实际内容，禁用标识随目录一起发布，绝不运行安装脚本。
mod package;
mod upgrade;
use super::*;
use anyhow::{Context as _, Result, ensure};
use asakoview_plugin::manifest::Manifest;
use package::{Removal, Source};
pub use upgrade::{UpdateStatus, Upgrade, newer};
const TOPIC: &str = "https://github.com/topics/asakoview-plugin";
const MAX: u64 = 16 << 20;
const OFFICIAL: &str = "AsaMisogi/Asako-View";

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
    pub icon: Option<String>,
    sample: bool,
}

impl Item {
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
    pub busy: bool,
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

impl Panel {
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

    /// 底栏同一时刻只显示一个操作。新任务不沿用上一次的成功标记或危险操作确认。
    fn begin(&mut self, note: &str) {
        self.busy = true;
        self.failed = false;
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

fn client(timeout: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(concat!("AsakoView/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .max_redirects(3)
        .timeout_global(Some(Duration::from_secs(timeout)))
        .timeout_connect(Some(Duration::from_secs(6)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .new_agent()
}

fn fetch(agent: &ureq::Agent, url: &str, limit: u64) -> Result<Vec<u8>> {
    let res = agent.get(url).call()?;
    ensure!(res.status().as_u16() == 200, "HTTP {}", res.status());
    Ok(res.into_body().with_config().limit(limit).read_to_vec()?)
}

fn valid_path(path: &str) -> bool {
    path.len() <= 220 && path.split('/').all(storage::valid_component)
}

fn parse(repo: &str, data: &[u8], sample: bool) -> Result<(Item, Vec<String>)> {
    let m: Manifest = toml::from_str(std::str::from_utf8(data)?)?;
    asakoview_plugin::validate(&m)?;
    ensure!(
        storage::valid_component(&m.id)
            && !m.id.contains('/')
            && !m.id.trim().is_empty()
            && m.id.len() <= 96
            && !m.version.trim().is_empty()
            && !m.name.trim().is_empty()
            && [&m.id, &m.version, &m.name, &m.author]
                .iter()
                .all(|s| s.len() <= 240 && !s.chars().any(char::is_control))
            && m.description.len() <= 4096,
        "plugin.toml"
    );
    let script = m.scripted();
    let views = !m.views.is_empty();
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
    ensure!(
        !files.is_empty() && files.iter().all(|p| valid_path(p)),
        "plugin.toml"
    );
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
            sample,
        },
        files,
    ))
}

pub fn examples() -> Vec<Item> {
    [
        "draft",
        "orbit",
        "pulse",
        "matcha-paper-theme",
        "markdown-quote",
    ]
    .into_iter()
    .map(|id| {
        parse(OFFICIAL, sample(id).0.as_bytes(), true)
            .expect("内置示例清单")
            .0
    })
    .collect()
}

fn metadata(agent: &ureq::Agent, repo: &str) -> Result<(Item, Vec<String>)> {
    let url = format!("https://raw.githubusercontent.com/{repo}/HEAD");
    parse(
        repo,
        &fetch(agent, &format!("{url}/plugin.toml"), 65536)?,
        false,
    )
}

fn inspect(agent: &ureq::Agent, repo: &str) -> Result<Item> {
    let url = format!("https://raw.githubusercontent.com/{repo}/HEAD");
    let (item, files) = metadata(agent, repo)?;
    for file in files {
        let path = file
            .split('/')
            .map(|s| {
                const SEGMENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
                    .remove(b'.')
                    .remove(b'-')
                    .remove(b'_');
                percent_encoding::utf8_percent_encode(s, SEGMENT).to_string()
            })
            .collect::<Vec<_>>()
            .join("/");
        let r = agent.head(format!("{url}/{path}")).call()?;
        ensure!(r.status().is_success(), "HTTP {}", r.status());
    }
    Ok(item)
}

fn discover(direct: Option<String>) -> Result<(Vec<Item>, usize)> {
    let agent = client(30);
    if let Some(repo) = direct {
        return Ok((vec![inspect(&agent, &repo)?], 0));
    }
    let mut entries = Vec::new();
    let mut skipped = 0;
    let mut seen = HashSet::new();
    for page in 1..=20 {
        let html = String::from_utf8(fetch(&agent, &format!("{TOPIC}?page={page}"), 5 << 20)?)?;
        let mut repos = candidates(&html);
        ensure!(
            !repos.is_empty() || !html.contains("<article"),
            "GitHub Topic"
        );
        let more = repos.len() >= 20 || html.contains("Load more");
        repos.retain(|s| seen.insert(s.to_ascii_lowercase()));
        if repos.is_empty() {
            break;
        }
        // 限制并发，不为每个候选启动常驻任务；单个坏仓库不遮住其它结果。
        for chunk in repos.chunks(4) {
            std::thread::scope(|scope| {
                let jobs: Vec<_> = chunk
                    .iter()
                    .map(|repo| scope.spawn(|| inspect(&agent, repo)))
                    .collect();
                for job in jobs {
                    match job.join() {
                        Ok(Ok(item)) => entries.push(item),
                        _ => skipped += 1,
                    }
                }
            });
        }
        if !more {
            break;
        }
    }
    Ok((entries, skipped))
}

/// 除隔离的扩展测试外，测试路径不允许触碰真实插件。恢复备份和重扫期间
/// 也不能发布目录，否则后台加载的旧快照会覆盖刚才的更改。
fn plugin_root(a: &AppState) -> Result<&Path> {
    ensure!(
        !a.safe_mode
            && !a.blocked()
            && !a.mods.loading
            && a.mods.cleaning.is_empty()
            && (!a.test || a.extensions_test),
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
    pub fn explore(&mut self, cx: &mut Context<Self>) {
        if self.market.busy || app(cx).test {
            return;
        }
        self.market.begin(tr("正在检查 GitHub 仓库…"));
        let query = self.field.value.trim().to_string();
        let direct = repository(&query);
        if direct.is_none() && query.contains('/') {
            self.market
                .finish(tr("请输入公开的 GitHub 仓库地址").into(), true);
            cx.notify();
            return;
        }
        let specific = direct.is_some();
        let job = cx.background_spawn(async move { discover(direct) });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |v, cx| {
                match result {
                    Ok((items, skipped)) => {
                        if !specific {
                            v.market.items = examples();
                        }
                        let n = items.len();
                        for item in items {
                            v.market.record(item);
                        }
                        // 请求在途时用户可能已经切到别的输入框，不能清空新的文字。
                        if specific {
                            if v.market_visible() && v.field.value.trim() == query {
                                v.field = Default::default();
                            } else if !v.market.open && v.market.ui.query.trim() == query {
                                // 切回本地时会暂存搜索文字。下次进入不能让旧 URL 过滤掉新结果。
                                v.market.ui.query.clear();
                            }
                        }
                        v.market.finish(
                            trf!("找到 {} 个社区插件 · 跳过 {} 个仓库", n, skipped),
                            false,
                        );
                    }
                    Err(e) => v.market.finish(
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
        if self.market.busy || app(cx).test {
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
