//! 发现只读 GitHub Topic 与 Raw 文件，搜索词永远在本地过滤。清单不是信任凭据：
//! 安装时重新核对归档内的清单、入口和路径，禁用标识随目录一起发布，绝不运行安装脚本。
use super::*;
use anyhow::{Context as _, Result, ensure};
use asakoview_plugin::{
    Catalog,
    manifest::{Manifest, PENDING},
};
use std::{
    fs,
    io::{Cursor, Read, Write},
};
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
    sample: bool,
}

impl Item {
    pub fn matches(&self, term: &str) -> bool {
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
    pub open: bool,
    pub busy: bool,
    pub note: String,
    pub items: Vec<Item>,
    pub confirm: Option<usize>,
    pub guide: bool,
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
            script,
            views,
            sample,
        },
        files,
    ))
}

pub fn examples() -> Vec<Item> {
    ["matcha-paper-theme", "markdown-quote", "orbit"]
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

fn extract(bytes: Vec<u8>, dest: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    ensure!(archive.len() <= 512, "ZIP");
    let mut root = None;
    let mut left = MAX;
    for i in 0..archive.len() {
        let file = archive.by_index(i)?;
        let name = file.name()?;
        let (prefix, path) = name.split_once('/').context("ZIP")?;
        ensure!(
            storage::valid_component(prefix)
                && root.get_or_insert_with(|| prefix.to_string()) == prefix,
            "ZIP"
        );
        if file.is_dir() {
            continue;
        }
        ensure!(
            valid_path(path)
                && !file.is_symlink()
                && file.size() <= left
                && !path.eq_ignore_ascii_case(PENDING),
            "ZIP"
        );
        let target = dest.join(path);
        fs::create_dir_all(target.parent().unwrap())?;
        let mut out = fs::File::create_new(target)?;
        let written = std::io::copy(&mut file.take(left + 1), &mut out)?;
        left = left.checked_sub(written).context("ZIP")?;
    }
    Ok(())
}

fn prepare(item: &Item, user: &Path) -> Result<tempfile::TempDir> {
    // 暂存放在 plugins 之外，扫描、备份和启动均不会碰到半个插件。
    fs::create_dir_all(user)?;
    let stage = tempfile::tempdir_in(user)?;
    let dir = stage.path().join("package");
    fs::create_dir(&dir)?;
    if item.sample {
        let (manifest, file, content) = sample(&item.id);
        fs::write(dir.join("plugin.toml"), manifest)?;
        fs::write(dir.join(file), content)?;
    } else {
        let url = format!("https://codeload.github.com/{}/zip/HEAD", item.repo);
        extract(fetch(&client(), &url, MAX)?, &dir)?;
    }
    let (actual, files) = parse(&item.repo, &fs::read(dir.join("plugin.toml"))?, item.sample)?;
    // 发现和下载可能跨越一次推送。以真正落盘的入口为准，不把缺文件的包交给用户。
    ensure!(files.iter().all(|p| dir.join(p).is_file()), "plugin.toml");
    ensure!(
        actual.id == item.id
            && actual.version == item.version
            && actual.script == item.script
            && actual.views == item.views
            && actual.name == item.name
            && actual.author == item.author,
        "plugin.toml"
    );
    fs::File::create_new(dir.join(PENDING))?.write_all(item.url().as_bytes())?;
    let catalog = Catalog::discover(&[stage.path().to_owned()], &[]);
    ensure!(
        catalog.errors.is_empty()
            && catalog.installed.len() == 1
            && catalog.installed[0].plugin.pending,
        "plugin.toml"
    );
    Ok(stage)
}

fn publish(stage: tempfile::TempDir, user: &Path, item: &Item) -> Result<()> {
    let plugins = user.join("plugins");
    fs::create_dir_all(&plugins)?;
    let dest = plugins.join(&item.id);
    ensure!(!dest.try_exists()?, "{}", tr("同名插件已存在"));
    fs::rename(stage.path().join("package"), dest)?;
    Ok(())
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
        let query = self.field.value.trim();
        let direct = repository(query);
        if direct.is_none() && query.contains('/') {
            self.market.note = tr("请输入公开的 GitHub 仓库地址").into();
            cx.notify();
            return;
        }
        self.market.busy = true;
        self.market.confirm = None;
        self.market.note = tr("正在检查 GitHub 仓库…").into();
        let specific = direct.is_some();
        let job = cx.background_spawn(async move { discover(direct) });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |v, cx| {
                v.market.busy = false;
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
                        if specific {
                            v.field = Default::default();
                        }
                        v.market.note = trf!("找到 {} 个社区插件 · 跳过 {} 个仓库", n, skipped);
                    }
                    Err(e) => {
                        v.market.note =
                            format!("{} · {e}", tr("无法读取目录或插件，请检查网络和仓库格式"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub fn install_item(&mut self, i: usize, cx: &mut Context<Self>) {
        let a = app(cx);
        if self.market.busy || a.test || a.safe_mode || a.blocked() || a.mods.loading {
            return;
        }
        let Some(item) = self.market.items.get(i).cloned() else {
            return;
        };
        let Some(user) = a.data_dir.clone() else {
            return;
        };
        if self.market.confirm != Some(i) {
            self.market.confirm = Some(i);
            cx.notify();
            return;
        }
        self.market.confirm = None;
        self.market.busy = true;
        self.market.note = tr("正在下载并检查插件…").into();
        let root = user.clone();
        let selected = item.clone();
        let task = cx.background_spawn(async move { prepare(&selected, &root) });
        cx.spawn(async move |this, cx| {
            let stage = task.await;
            let _ = this.update(cx, |v, cx| {
                v.market.busy = false;
                let a = app(cx);
                if a.blocked()
                    || a.mods.loading
                    || a.mods
                        .catalog
                        .installed
                        .iter()
                        .any(|p| p.plugin.manifest.id == item.id)
                {
                    v.market.note = tr("插件列表已改变，请重试").into();
                } else {
                    // 下载完成后重新检查占用状态；本地提交仅为同卷目录改名，不经过删除或覆盖。
                    match stage.and_then(|s| publish(s, &user, &item)) {
                        Ok(()) => {
                            v.market.note = tr("已安装并停用，请在本地插件中手动启用").into();
                            mods::reload(cx);
                        }
                        Err(e) => v.market.note = format!("{} · {e}", tr("插件安装失败")),
                    }
                }
                cx.notify();
            });
        })
        .detach();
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
    #[test]
    fn github_archive_is_confined_to_one_plugin() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let archive = |names: &[&str]| -> Result<_> {
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            for name in names {
                zip.start_file(*name, zip::write::SimpleFileOptions::default())?;
                zip.write_all(b"theme")?;
            }
            Ok(zip.finish()?.into_inner())
        };
        let dest = dir.path().join("package");
        fs::create_dir(&dest)?;
        for path in [
            "root/../outside",
            "root/.asakoview-pending",
            "root/a:NUL",
            "root/CON",
        ] {
            assert!(extract(archive(&[path])?, &dest).is_err());
        }
        assert!(!dir.path().join("outside").exists());
        assert!(extract(archive(&["one/a", "two/b"])?, &dest).is_err());
        extract(archive(&["root/theme/theme.toml"])?, &dest)?;
        assert_eq!(fs::read(dest.join("theme/theme.toml"))?, b"theme");
        Ok(())
    }

    #[test]
    fn installed_samples_survive_reload_disabled_and_cannot_overwrite() -> Result<()> {
        let root = tempfile::tempdir()?;
        for item in examples() {
            publish(prepare(&item, root.path())?, root.path(), &item)?;
            assert!(publish(prepare(&item, root.path())?, root.path(), &item).is_err());
        }
        let c = Catalog::discover(&[root.path().join("plugins")], &[]);
        assert_eq!(c.installed.len(), examples().len());
        assert!(
            c.installed
                .iter()
                .all(|p| !p.plugin.enabled && p.plugin.pending)
        );
        Ok(())
    }
}
