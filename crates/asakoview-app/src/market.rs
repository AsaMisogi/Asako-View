//! 本地导入和市场下载共用安装事务。搜索词只在本地过滤；清单不是信任凭据，
//! 安装时重新核对实际内容，禁用标识随目录一起发布，绝不运行安装脚本。
mod package;
use super::*;
use anyhow::{Context as _, Result, ensure};
use asakoview_plugin::manifest::Manifest;
use package::{Removal, Source};
const TOPIC: &str = "https://github.com/topics/asakoview-plugin";
const MAX: u64 = 16 << 20;
const OFFICIAL: &str = "AsaMisogi/Asako-View";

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

fn sample(id: &str) -> (&'static str, &'static str, &'static str) {
    match id {
        "draft" => (
            include_str!("../../../plugins/draft/plugin.toml"),
            "index.html",
            include_str!("../../../plugins/draft/index.html"),
        ),
        "orbit" => (
            include_str!("../../../plugins/orbit/plugin.toml"),
            "index.html",
            include_str!("../../../plugins/orbit/index.html"),
        ),
        "markdown-quote" => (
            include_str!("../../../plugins/markdown-quote/plugin.toml"),
            "main.rhai",
            include_str!("../../../plugins/markdown-quote/main.rhai"),
        ),
        "matcha-paper-theme" => (
            include_str!("../../../plugins/matcha-paper-theme/plugin.toml"),
            "theme.toml",
            include_str!("../../../plugins/matcha-paper-theme/theme.toml"),
        ),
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
    pub installing: Option<usize>,
    pub completed: Option<String>,
    pub removing: Option<String>,
    pub uninstalling: bool,
    removal: Option<Removal>,
}

impl Panel {
    /// 底栏同一时刻只显示一个操作。新任务不沿用上一次的成功标记或危险操作确认。
    fn begin(&mut self, note: &str) {
        self.busy = true;
        self.failed = false;
        self.confirm = None;
        self.removing = None;
        self.removal = None;
        self.completed = None;
        self.import_open = false;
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

fn client() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(concat!("AsakoView/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .max_redirects(3)
        .timeout_global(Some(Duration::from_secs(30)))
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
    ["draft", "orbit", "matcha-paper-theme", "markdown-quote"]
        .into_iter()
        .map(|id| {
            parse(OFFICIAL, sample(id).0.as_bytes(), true)
                .expect("内置示例清单")
                .0
        })
        .collect()
}

fn inspect(agent: &ureq::Agent, repo: &str) -> Result<Item> {
    let url = format!("https://raw.githubusercontent.com/{repo}/HEAD");
    let (item, files) = parse(
        repo,
        &fetch(agent, &format!("{url}/plugin.toml"), 65536)?,
        false,
    )?;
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
    let agent = client();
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
        !a.safe_mode && !a.blocked() && !a.mods.loading && (!a.test || a.extensions_test),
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
                            v.market.items.retain(|x| x.sample || x.repo != item.repo);
                            v.market.items.push(item);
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
        if self.market.confirm != Some(i) {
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
        self.install(Source::Market(item), cx);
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
                        v.market.note = tr("正在检查本地插件…").into();
                        v.install(
                            if folder {
                                Source::Folder(path)
                            } else {
                                Source::Zip(path)
                            },
                            cx,
                        );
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

    fn install(&mut self, source: Source, cx: &mut Context<Self>) {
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
        cx.spawn(async move |this, cx| {
            // 同名冲突、窗口已关闭等情况也在后台清理暂存树，不让大量小文件阻塞绘制。
            let mut stage = None;
            let ready = task.await.map(|(guard, item)| {
                stage = Some(guard);
                item
            });
            let _ = this.update(cx, |v, cx| {
                let result = ready.and_then(|item| {
                    ensure!(plugin_root(app(cx))? == user, tr("插件列表已改变，请重试"));
                    package::publish(item, &user, &mut state(cx).mods.catalog)
                });
                match result {
                    Ok(id) => {
                        v.market.completed = Some(id);
                        v.market
                            .finish(tr("已安装并停用，请在本地插件中手动启用").into(), false);
                        cx.refresh_windows();
                    }
                    Err(e) => v
                        .market
                        .finish(format!("{} · {e}", tr("插件安装失败")), true),
                }
                cx.notify();
            });
            cx.background_spawn(async move { drop(stage) }).await;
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
