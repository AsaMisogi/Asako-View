//! GitHub 的目录只提供候选及排序信息，清单和入口始终从固定域名重新核验。
use super::*;
use serde::Deserialize;

pub(super) enum Scope {
    Catalog,
    Direct(String),
    Retry(Vec<Repo>),
}

#[derive(Default)]
pub(super) struct Discovery {
    pub items: Vec<Item>,
    pub skipped: Vec<SkippedRepo>,
    pub rate_limited: bool,
    /// 复用搜索结果的默认分支和时间，不为一次重试额外消耗 API 配额。
    pub retry_info: HashMap<String, Repo>,
}

#[derive(Deserialize)]
struct Page {
    items: Vec<Repo>,
    total_count: usize,
}

#[derive(Clone, Default, Deserialize)]
pub(super) struct Repo {
    full_name: String,
    created_at: Option<String>,
    pushed_at: Option<String>,
    updated_at: Option<String>,
    stargazers_count: Option<u64>,
    #[serde(default)]
    archived: bool,
    default_branch: Option<String>,
}

impl Repo {
    pub(super) fn bare(full_name: String) -> Self {
        Self {
            full_name,
            ..Default::default()
        }
    }

    fn apply(&self, item: &mut Item) {
        item.created_at.clone_from(&self.created_at);
        item.created_ts = catalog::timestamp(item.created_at.as_deref());
        let updated = self
            .pushed_at
            .as_ref()
            .filter(|s| !s.is_empty())
            .or(self.updated_at.as_ref());
        item.updated_at = updated.cloned();
        item.updated_ts = catalog::timestamp(item.updated_at.as_deref());
        item.stars = self.stargazers_count;
        item.archived = self.archived;
    }
}

// 路径逐段编码，保留 feature/foo 这类分支名的斜杠，不允许空段或相对路径。
fn path(value: &str) -> String {
    const SEGMENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'.')
        .remove(b'-')
        .remove(b'_');
    value
        .split('/')
        .map(|s| percent_encoding::utf8_percent_encode(s, SEGMENT).to_string())
        .collect::<Vec<_>>()
        .join("/")
}

impl Item {
    pub(super) fn branch(&self) -> String {
        self.default_branch
            .as_deref()
            .map(path)
            .unwrap_or_else(|| "HEAD".into())
    }
}

pub(super) fn metadata(
    agent: &Client,
    repo: &str,
    branch: Option<&str>,
) -> Result<(Item, Vec<String>), SkippedRepo> {
    let branch = branch.filter(|s| s.split('/').all(|p| !matches!(p, "" | "." | "..")));
    let reference = branch.map(path).unwrap_or_else(|| "HEAD".into());
    let url = format!("https://raw.githubusercontent.com/{repo}/{reference}/plugin.toml");
    let data = agent
        .get(&url, 65536)
        .map_err(|e| SkippedRepo::request(repo, None, e))?;
    let (mut item, mut files) = parse(repo, &data, false)
        .map_err(|e| SkippedRepo::new(repo, SkipReason::InvalidManifest, &e.to_string()))?;
    item.default_branch = branch.map(String::from);
    // 同一 HTML 可同时作为侧栏和标签页，入口只校验一次。
    files.sort_unstable();
    files.dedup();
    Ok((item, files))
}

fn inspect(agent: &Client, info: &Repo) -> Result<Item, SkippedRepo> {
    let repo = &info.full_name;
    let (mut item, files) = metadata(agent, repo, info.default_branch.as_deref())?;
    info.apply(&mut item);
    let base = format!("https://raw.githubusercontent.com/{repo}/{}", item.branch());
    for file in files {
        agent
            .head(&format!("{base}/{}", path(&file)))
            .map_err(|e| SkippedRepo::request(repo, Some(&file), e))?;
    }
    Ok(item)
}

fn catalog(
    mut get: impl FnMut(&str) -> Result<Vec<u8>, net::Failure>,
) -> Result<(Vec<Repo>, bool)> {
    let mut repos = Vec::new();
    let mut seen = HashSet::new();
    // GitHub Search 最多开放前 1000 条；不足一页或已达 total_count 时不多耗请求配额。
    for number in 1..=10 {
        let url = format!(
            "https://api.github.com/search/repositories?q=topic:asakoview-plugin&sort=updated&order=desc&per_page=100&page={number}"
        );
        let page: Page = match get(&url) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.limited() => {
                // 搜索配额和网页独立。保留前几页已取得的元数据，不为 HTML 条目再逐一请求 API。
                for page in 1..=20 {
                    let html = String::from_utf8(get(&format!("{TOPIC}?page={page}"))?)?;
                    let names = candidates(&html);
                    ensure!(
                        !names.is_empty() || !html.contains("<article"),
                        "GitHub Topic"
                    );
                    let more = names.len() >= 20 || html.contains("Load more");
                    for name in names {
                        if seen.insert(name.to_ascii_lowercase()) {
                            repos.push(Repo::bare(name));
                        }
                    }
                    if !more {
                        break;
                    }
                }
                return Ok((repos, true));
            }
            Err(e) => return Err(e.into()),
        };
        let last = page.items.len() < 100 || number * 100 >= page.total_count;
        for repo in page.items {
            if repository(&repo.full_name).as_ref() == Some(&repo.full_name)
                && seen.insert(repo.full_name.to_ascii_lowercase())
            {
                repos.push(repo);
            }
        }
        if last {
            break;
        }
    }
    Ok((repos, false))
}

pub(super) fn discover(agent: &Client, scope: &Scope) -> Result<Discovery> {
    let mut result = Discovery::default();
    let repos = match scope {
        Scope::Catalog => {
            let (repos, limited) = catalog(|url| agent.get(url, 5 << 20))?;
            result.rate_limited = limited;
            repos
        }
        Scope::Direct(repo) => {
            // 元数据是锦上添花。私有网络屏蔽 api.github.com 时仍按 HEAD 识别。
            let url = format!("https://api.github.com/repos/{repo}");
            let info = match agent.get(&url, 1 << 20) {
                Ok(bytes) => serde_json::from_slice::<Repo>(&bytes)
                    .ok()
                    .filter(|r| r.full_name.eq_ignore_ascii_case(repo)),
                Err(e) => {
                    result.rate_limited = e.limited();
                    None
                }
            };
            vec![info.unwrap_or_else(|| Repo::bare(repo.clone()))]
        }
        Scope::Retry(repos) => repos.clone(),
    };
    // 限制并发，取消后不分配下一批；各仓库独立回报，单个清单损坏不影响其他结果。
    for chunk in repos.chunks(4) {
        agent.check()?;
        std::thread::scope(|scope| {
            let jobs: Vec<_> = chunk
                .iter()
                .map(|repo| scope.spawn(|| inspect(agent, repo)))
                .collect();
            for (repo, job) in chunk.iter().zip(jobs) {
                match job.join() {
                    Ok(Ok(item)) => result.items.push(item),
                    Ok(Err(skip)) => {
                        result.rate_limited |= skip.reason == SkipReason::RateLimited;
                        if skip.retryable {
                            result
                                .retry_info
                                .insert(repo.full_name.to_ascii_lowercase(), repo.clone());
                        }
                        result.skipped.push(skip);
                    }
                    Err(_) => result.skipped.push(SkippedRepo::new(
                        &repo.full_name,
                        SkipReason::Other,
                        "",
                    )),
                }
            }
        });
    }
    agent.check()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_fields_and_pagination() -> Result<()> {
        let (repos, limited) = catalog(|url| {
            assert!(url.ends_with("sort=updated&order=desc&per_page=100&page=1"));
            Ok(br#"{"total_count":2,"items":[
                {"full_name":"u/r","pushed_at":"2025-03-04T12:00:00Z","updated_at":"2026-01-02T00:00:00Z",
                 "created_at":"1970-01-01T08:00:01+08:00","stargazers_count":12,"archived":true,"default_branch":"feat/a#1"},
                {"full_name":"u/r2","pushed_at":null,"updated_at":"1970-01-01T00:00:02Z"}]}"#.to_vec())
        })?;
        assert!(!limited);
        let mut item = examples().remove(0);
        repos[0].apply(&mut item);
        item.default_branch.clone_from(&repos[0].default_branch);
        assert_eq!(item.branch(), "feat/a%231");
        assert_eq!(item.created_ts, Some(1));
        assert_eq!(item.updated_at.as_deref(), Some("2025-03-04T12:00:00Z"));
        assert_eq!(item.stars, Some(12));
        assert!(item.archived);
        repos[1].apply(&mut item);
        assert_eq!(item.updated_ts, Some(2));
        assert_eq!(item.stars, None);
        Ok(())
    }

    #[test]
    fn topic_fallback_only_on_rate_limits() -> Result<()> {
        for code in [403, 429] {
            let (repos, limited) = catalog(|url| {
                if url.starts_with(TOPIC) {
                    Ok(br#"<a class="text-bold wb-break-word" href="/u/r">"#.to_vec())
                } else {
                    Err(net::Failure::Status(code, None))
                }
            })?;
            assert!(limited);
            assert_eq!(repos[0].full_name, "u/r");
        }
        assert!(catalog(|_| Err(net::Failure::Status(404, None))).is_err());
        Ok(())
    }

    #[test]
    fn reasons_distinguish_missing_manifest_and_entry_from_network() {
        for (status, entry, reason, retry) in [
            (404, None, SkipReason::MissingManifest, false),
            (404, Some("index.html"), SkipReason::MissingEntry, false),
            (503, None, SkipReason::Network, true),
            (429, None, SkipReason::RateLimited, true),
        ] {
            let skip = SkippedRepo::request("u/r", entry, net::Failure::Status(status, None));
            assert_eq!((skip.reason, skip.retryable), (reason, retry));
            if let Some(file) = entry {
                assert_eq!(skip.detail, file);
            }
        }
    }
}
