//! 只为显式选择会话的可信 Rhai 请求管理 Cookie。一个插件激活实例拥有一组会话；
//! 同一会话再按 HTTPS 源（含端口）分桶，服务端的 Domain 不能扩展到其它站点。
use anyhow::{Context as _, Result, ensure};
use cookie_store::CookieStore;
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use ureq::http::{HeaderMap, HeaderValue, header};
use url::Url;

const LIMIT: u64 = 1 << 20;
const RECOVER: &str = "会话无法解密或数据损坏，请用 https_session_clear 清除后重新登录";
type Stores = BTreeMap<String, CookieStore>;

#[path = "session/login.rs"]
mod login;
use login::LoginGate;
pub use login::{LoginCommitOutcome, LoginCookie, LoginLease, LoginSameSite, LoginWake};

#[derive(Default, Clone)]
pub(crate) struct Sessions(Arc<Bank>);

#[derive(Default)]
struct Bank {
    // 接到请求时只读这个计数，不能让 UI 等待另一个网络响应加密落盘。
    clock: AtomicU64,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    retired: bool,
    entries: BTreeMap<PathBuf, Entry>,
    // handler 返回时才知道会话名。已清除的名字也要留下变更记录，防止旧请求复活。
    // 最多保留一轮会话容量；跨越更久清理历史的请求无法证明仍有效，要求重新发起。
    clears: VecDeque<(PathBuf, u64)>,
    floor: u64,
}

/// 请求入队时捕捉，包含脚本执行和弹窗预约之间的空档；不能跨激活实例借用。
pub struct SessionCheckpoint {
    bank: Weak<Bank>,
    at: u64,
}

/// 不可复用的会话身份。图集可在下载、解码和发布前无锁检查是否已退出、换号或停用。
#[derive(Clone, Default)]
pub struct SessionEpoch(Arc<AtomicBool>);

impl SessionEpoch {
    pub fn is_current(&self) -> bool {
        !self.0.load(Ordering::Acquire)
    }
    pub(crate) fn revoke(&self) {
        self.0.store(true, Ordering::Release);
    }
}

impl PartialEq for SessionEpoch {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for SessionEpoch {}

impl std::hash::Hash for SessionEpoch {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

struct Entry {
    // 以对象身份而非会话名判断请求是否仍有效。清除再登录也不会复用旧身份。
    generation: SessionEpoch,
    generation_since: u64,
    revision: u64,
    login: Weak<LoginGate>,
    // 最近一次网页登录声明的凭据名称。只在本次激活内跟踪，不额外保存地址或秘密。
    account: Option<(String, Vec<String>)>,
    stores: Stores,
}

impl Entry {
    fn renew(&mut self, at: u64) {
        self.generation.revoke();
        self.generation = SessionEpoch::default();
        self.generation_since = at;
    }

    /// 普通响应更新无关字段时继续合并，不因刷新偏好而撤销整本书。
    /// 若服务端改写或删除了已知登录凭据，则旧请求和动态图片不能沿用旧账号快照。
    fn replaced_account(&self, updated: &Stores) -> bool {
        let Some((origin, names)) = &self.account else {
            return false;
        };
        fn values<'a>(
            stores: &'a Stores,
            origin: &str,
            names: &[String],
        ) -> Vec<(&'a str, &'a cookie_store::CookiePath, &'a str)> {
            let mut fields: Vec<_> = stores
                .get(origin)
                .into_iter()
                .flat_map(|jar| jar.iter_unexpired())
                .filter(|c| names.iter().any(|name| name == c.name()))
                .map(|c| (c.name(), &c.path, c.value()))
                .collect();
            fields.sort_unstable();
            fields
        }
        values(&self.stores, origin, names) != values(updated, origin, names)
    }
}

impl State {
    /// 章节打开和登录都在脚本返回时才知道所需的账户。不能把旧章节绑定到中途登录的新账号。
    fn checked_entry(
        &mut self,
        bank: &Sessions,
        path: &Path,
        checkpoint: &SessionCheckpoint,
    ) -> Result<&mut Entry> {
        ensure!(
            Weak::ptr_eq(&checkpoint.bank, &Arc::downgrade(&bank.0))
                && checkpoint.at >= self.floor
                && !self
                    .clears
                    .iter()
                    .any(|(p, at)| p == path && *at > checkpoint.at),
            "stale_session"
        );
        let entry = self.entry(path)?;
        ensure!(entry.generation_since <= checkpoint.at, "stale_session");
        Ok(entry)
    }

    fn entry(&mut self, path: &Path) -> Result<&mut Entry> {
        ensure!(!self.retired, "插件已停用");
        if !self.entries.contains_key(path) {
            ensure!(self.entries.len() < 32, "每个插件最多使用 32 个会话");
            self.entries.insert(
                path.to_owned(),
                Entry {
                    generation: SessionEpoch::default(),
                    generation_since: 0,
                    revision: 0,
                    login: Weak::new(),
                    account: None,
                    stores: load(path)?,
                },
            );
        }
        Ok(self.entries.get_mut(path).unwrap())
    }
}

pub(crate) struct Ticket {
    sessions: Sessions,
    path: PathBuf,
    generation: SessionEpoch,
    url: Url,
}

/// 动态图片只携带初始 URL 已匹配的 Cookie；每次重定向还要再次收窄路径和有效期。
/// 不保留整个账户或 CookieStore，防止单张图片拉长其他站点凭据的生命周期。
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct ImageCookie {
    path: cookie_store::CookiePath,
    expires_at: Option<time::OffsetDateTime>,
    pair: String,
}
impl ImageCookie {
    pub(crate) fn at(&self, url: &Url) -> Option<&str> {
        (self.path.matches(url)
            && self
                .expires_at
                .is_none_or(|t| t > time::OffsetDateTime::now_utc()))
        .then_some(self.pair.as_str())
    }
}

impl Sessions {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn tick(&self) -> u64 {
        self.0.clock.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub(crate) fn checkpoint(&self) -> SessionCheckpoint {
        SessionCheckpoint {
            bank: Arc::downgrade(&self.0),
            at: self.0.clock.load(Ordering::Acquire),
        }
    }

    pub(crate) fn epoch(&self, name: &str, root: &str) -> Result<SessionEpoch> {
        Ok(self
            .state()
            .entry(&session_path(name, root)?)?
            .generation
            .clone())
    }

    pub(crate) fn gallery_epoch(
        &self,
        name: &str,
        root: &str,
        checkpoint: &SessionCheckpoint,
    ) -> Result<SessionEpoch> {
        Ok(self
            .state()
            .checked_entry(self, &session_path(name, root)?, checkpoint)?
            .generation
            .clone())
    }

    /// 先在同一把锁下撤销所有旧请求，再在锁外通知 UI；回调可以安全重入宿主。
    pub(crate) fn retire(&self) {
        let mut state = self.state();
        state.retired = true;
        let entries = std::mem::take(&mut state.entries);
        let wakes: Vec<_> = entries
            .into_values()
            .filter_map(|entry| {
                let wake = LoginGate::revoke(entry.login);
                entry.generation.revoke();
                wake
            })
            .collect();
        drop(state);
        for wake in wakes {
            wake();
        }
    }

    pub(crate) fn begin(
        &self,
        name: &str,
        root: &str,
        url: &Url,
        headers: &mut HeaderMap,
    ) -> Result<Ticket> {
        ensure!(
            !headers.contains_key(header::COOKIE),
            "session 不可与 Cookie 请求头同时使用"
        );
        let (ticket, cookie) = self.start(name, root, url, true)?;
        if !cookie.is_empty() {
            let mut value = HeaderValue::from_str(&cookie)
                .ok()
                .context("会话 Cookie 格式无效")?;
            value.set_sensitive(true);
            headers.insert(header::COOKIE, value);
        }
        Ok(ticket)
    }

    /// 只收响应也要在联网前加载会话、记住当前代次，防止退出后迟到的响应恢复旧账号。
    pub(crate) fn capture(&self, name: &str, root: &str, url: &Url) -> Result<Ticket> {
        Ok(self.start(name, root, url, false)?.0)
    }

    pub(crate) fn cookie(&self, name: &str, root: &str, url: &Url) -> Result<String> {
        Ok(self.start(name, root, url, true)?.1)
    }

    pub(crate) fn image_cookies(
        &self,
        name: &str,
        root: &str,
        url: &Url,
        epoch: &SessionEpoch,
    ) -> Result<Vec<ImageCookie>> {
        let mut state = self.state();
        let entry = state.entry(&session_path(name, root)?)?;
        ensure!(&entry.generation == epoch, "stale_session");
        let Some(store) = entry.stores.get(&url.origin().ascii_serialization()) else {
            return Ok(Vec::new());
        };
        let mut bytes = 0;
        let mut items = Vec::new();
        for c in store.matches(url) {
            let pair = format!("{}={}", c.name(), c.value());
            bytes += pair.len() + if items.is_empty() { 0 } else { 2 };
            ensure!(bytes <= 16 << 10, "会话 Cookie 超过 16 KiB");
            items.push(ImageCookie {
                path: c.path.clone(),
                expires_at: match c.expires {
                    cookie_store::CookieExpiration::AtUtc(t) => Some(t),
                    cookie_store::CookieExpiration::SessionEnd => None,
                },
                pair,
            });
        }
        Ok(items)
    }

    fn start(
        &self,
        name: &str,
        root: &str,
        url: &Url,
        collect_cookie: bool,
    ) -> Result<(Ticket, String)> {
        ensure!(
            url.scheme() == "https"
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none(),
            "会话需要无账号的 HTTPS 地址"
        );
        let path = session_path(name, root)?;
        let mut state = self.state();
        let entry = state.entry(&path)?;
        // 只收时不要拼出旧 Cookie：即使旧值合计超过 16 KiB，也要允许站点刷新或删除它们。
        let cookie = if collect_cookie {
            cookie_header(&entry.stores, url)?
        } else {
            String::new()
        };
        Ok((
            Ticket {
                sessions: self.clone(),
                path,
                generation: entry.generation.clone(),
                url: url.clone(),
            },
            cookie,
        ))
    }

    pub(crate) fn clear(&self, name: &str, root: &str) -> Result<()> {
        let path = session_path(name, root)?;
        let mut state = self.state();
        ensure!(!state.retired, "插件已停用");
        let at = self.tick();
        if state.clears.len() == 32 {
            state.floor = state.clears.pop_front().unwrap().1;
        }
        state.clears.push_back((path.clone(), at));
        let wake = state.entries.get_mut(&path).and_then(|entry| {
            let wake = LoginGate::revoke(std::mem::take(&mut entry.login));
            entry.renew(at);
            entry.revision = at;
            wake
        });
        // 删除失败也要撤销旧票据和登录窗，但保留与磁盘一致的旧数据并报告失败。
        let result = remove(&path);
        if result.is_ok() {
            state.entries.remove(&path);
        }
        drop(state);
        if let Some(wake) = wake {
            wake();
        }
        result
    }
}

impl Ticket {
    /// 网络阶段不持锁。只在提交响应时合并到最新状态，避免并发请求互相覆盖。
    pub(crate) fn finish(self, headers: &HeaderMap) -> Result<()> {
        if !headers.contains_key(header::SET_COOKIE) {
            return Ok(());
        }
        let mut state = self.sessions.state();
        let Some(entry) = state.entries.get_mut(&self.path) else {
            return Ok(());
        };
        if entry.generation != self.generation {
            return Ok(());
        }
        let mut updated = entry.stores.clone();
        let origin = self.url.origin().ascii_serialization();
        let jar = updated.entry(origin).or_default();
        let mut changed = false;
        for value in headers.get_all(header::SET_COOKIE) {
            if let Ok(text) = value.to_str()
                && text.len() <= 4096
            {
                // 与浏览器一样忽略格式错误、无效域或已经过期的单个 Cookie。
                changed |= jar.parse(text, &self.url).is_ok();
            }
        }
        if !changed {
            return Ok(());
        }
        compact(&mut updated)?;
        // 普通 HTTP 响应仍可并发合并，只有已知的账号凭据被替换时才撤销其它普通请求。
        let bytes = persistent(&updated)?;
        if bytes != persistent(&entry.stores)? {
            save(&self.path, &bytes)?;
        }
        let wake = LoginGate::revoke(std::mem::take(&mut entry.login));
        entry.revision = self.sessions.tick();
        if entry.replaced_account(&updated) {
            entry.renew(entry.revision);
        }
        entry.stores = updated;
        drop(state);
        if let Some(wake) = wake {
            wake();
        }
        Ok(())
    }
}

fn cookie_header(stores: &Stores, url: &Url) -> Result<String> {
    let mut cookie = String::new();
    if let Some(store) = stores.get(&url.origin().ascii_serialization()) {
        for (key, value) in store.get_request_values(url) {
            if !cookie.is_empty() {
                cookie.push_str("; ");
            }
            cookie.push_str(key);
            cookie.push('=');
            cookie.push_str(value);
        }
    }
    ensure!(cookie.len() <= 16 << 10, "会话 Cookie 超过 16 KiB");
    Ok(cookie)
}

fn compact(updated: &mut Stores) -> Result<()> {
    // 清除过期记录，尤其是服务器反复设置、删除不同名称时留下的过期项。
    for store in updated.values_mut() {
        if store.iter_any().any(|c| c.is_expired()) {
            *store = CookieStore::from_cookies(
                store
                    .iter_unexpired()
                    .cloned()
                    .map(Ok::<_, std::convert::Infallible>),
                false,
            )?;
        }
    }
    updated.retain(|_, store| store.iter_unexpired().next().is_some());
    ensure!(
        updated.len() <= 32
            && updated
                .values()
                .map(|s| s.iter_unexpired().count())
                .sum::<usize>()
                <= 128,
        "每个会话最多保存 32 个来源和 128 个 Cookie"
    );
    Ok(())
}

/// CookieStore 的 serde 实现只序列化未过期的持久项，不保存登录窗口期内的临时 Cookie。
fn persistent(stores: &Stores) -> Result<Vec<u8>> {
    let data: BTreeMap<_, _> = stores
        .iter()
        .filter(|(_, store)| store.iter_unexpired().any(|c| c.is_persistent()))
        .collect();
    if data.is_empty() {
        return Ok(Vec::new());
    }
    serde_json::to_vec(&data).ok().context("无法保存会话")
}

pub(crate) fn validate_name(name: &str) -> Result<()> {
    ensure!(
        (1..=32).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        "session 需为 1–32 个英文字母、数字、下划线或连字符"
    );
    Ok(())
}

pub(crate) fn session_path(name: &str, root: &str) -> Result<PathBuf> {
    validate_name(name)?;
    let dir = Path::new(root);
    ensure!(
        dir.is_absolute()
            && dir.file_name().is_some()
            && !dir.components().any(|c| c == Component::ParentDir),
        "会话需要 API 2 插件数据目录"
    );
    // 编码后不受 Windows 文件名大小写折叠和保留设备名影响。
    let key: String = name.bytes().map(|c| format!("{c:02x}")).collect();
    Ok(dir.join(format!(".asako-session-{key}.dpapi")))
}

/// root 来自宿主而不是脚本参数。读、替换和删除前都重新拒绝软链接和 Windows 联接点。
fn check_path(path: &Path) -> Result<bool> {
    let mut exists = false;
    for p in path.ancestors() {
        let meta = match fs::symlink_metadata(p) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(
                meta.file_attributes() & 0x400 == 0,
                "会话路径不可经过重解析点"
            );
        }
        if p == path {
            ensure!(meta.is_file(), "会话文件类型无效");
            exists = true;
        } else {
            ensure!(meta.is_dir(), "会话目录无效");
        }
    }
    Ok(exists)
}

fn remove(path: &Path) -> Result<()> {
    if check_path(path)? {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn load(path: &Path) -> Result<Stores> {
    if !check_path(path)? {
        return Ok(Stores::new());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(!bytes.is_empty() && bytes.len() as u64 <= LIMIT, RECOVER);
    let clear = protect(path, &bytes, false)?;
    serde_json::from_slice(&clear).ok().context(RECOVER)
}

fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    publish(path, stage(path, bytes)?)
}

/// 登录在会话锁外完成加密、写临时文件和刷盘；只有 publish 需要与退出互斥。
fn stage(path: &Path, bytes: &[u8]) -> Result<Option<tempfile::NamedTempFile>> {
    if bytes.is_empty() {
        return Ok(None);
    }
    check_path(path)?;
    let dir = path.parent().context("会话目录无效")?;
    fs::create_dir_all(dir)?;
    check_path(path)?;
    let sealed = protect(path, bytes, true)?;
    ensure!(sealed.len() as u64 <= LIMIT, "会话存储超过 1 MiB");
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&sealed)?;
    tmp.as_file().sync_all()?;
    Ok(Some(tmp))
}

fn publish(path: &Path, tmp: Option<tempfile::NamedTempFile>) -> Result<()> {
    let Some(tmp) = tmp else {
        return remove(path);
    };
    check_path(path)?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(windows)]
fn protect(path: &Path, data: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };
    let blob = |v: &[u8]| CRYPT_INTEGER_BLOB {
        cbData: v.len() as u32,
        pbData: v.as_ptr().cast_mut(),
    };
    let input = blob(data);
    // 绑定当前 Windows 用户和完整会话路径，复制密文到另一插件或账号不能复用。
    let key = path.to_string_lossy();
    let entropy = blob(key.as_bytes());
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: 输入和附加熵在同步系统调用期间始终有效，系统只读；成功时返回的缓冲区
    // 由 LocalAlloc 分配，复制后用配对的 LocalFree 释放，不把系统指针带出本函数。
    unsafe {
        let ok = if encrypt {
            CryptProtectData(
                &input,
                null(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        ensure!(
            ok != 0 && !output.pbData.is_null(),
            if encrypt {
                "Windows 无法加密会话"
            } else {
                RECOVER
            }
        );
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(bytes)
    }
}

#[cfg(not(windows))]
fn protect(_: &Path, _: &[u8], _: bool) -> Result<Vec<u8>> {
    anyhow::bail!("持久会话仅支持 Windows")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn received(values: &[&str]) -> HeaderMap {
        let mut result = HeaderMap::new();
        for value in values {
            result.append(header::SET_COOKIE, HeaderValue::from_str(value).unwrap());
        }
        result
    }

    #[test]
    fn guide_examples_and_session_commands_run_without_external_network() -> Result<()> {
        use ureq::{
            Agent, Body, SendBody,
            http::{Request, Response},
            middleware::MiddlewareNext,
        };
        // 在真正发出请求前模拟站点。直接运行指南中的函数，防止文档和注册签名脱节。
        fn mock(_: Request<SendBody>, _: MiddlewareNext) -> Result<Response<Body>, ureq::Error> {
            Ok(Response::builder()
                .header(header::SET_COOKIE, "sid=demo; Path=/")
                .body(Body::builder().data(r#"{"images":["https://cdn.books.example/71.jpg"]}"#))?)
        }
        let temp = tempfile::tempdir()?;
        let mut engine = rhai::Engine::new();
        let agent = Agent::config_builder().middleware(mock).build().new_agent();
        super::super::register(
            &mut engine,
            Arc::default(),
            Arc::new(std::sync::OnceLock::from(agent)),
            super::super::Network {
                root: temp.path().display().to_string(),
                ..Default::default()
            },
        );
        let mut script = String::new();
        for snippet in include_str!("../../../docs/PLUGINS.md")
            .replace("\r\n", "\n")
            .split("```rust\n")
            .skip(1)
        {
            if [
                "fn read_chapter(",
                "fn fetch_chapter(",
                "fn private_page(",
                "fn request_site(",
            ]
            .iter()
            .any(|s| snippet.starts_with(s))
            {
                script.push_str(snippet.split_once("```").unwrap().0);
            }
        }
        script.push_str(
            r#"
            let url = "https://books.example/api/chapter";
            let local = read_chapter(#{plugin_dir: "example"});
            let online = fetch_chapter(#{});
            let before = private_page(url);
            https_request(#{url: url, session: "account"});
            let page = private_page(url);
            https_session_clear("account");
            let site = "https://books.example/list";
            request_site(#{message: #{canCapture: false}}, "forum=test");
            let legacy = https_session_cookie("site_1", site);
            let reply = request_site(#{message: #{canCapture: true}}, "forum=test");
            local.paths.len() == 3 && online.paths.len() == 1 &&
                legacy == "" && reply.data.status == 200 && https_session_cookie("site_1", site) == "sid=demo" &&
                before == url && page.headers.Cookie == "sid=demo" && private_page(url) == url
        "#,
        );
        assert!(
            engine
                .eval::<bool>(&script)
                .map_err(|err| anyhow::anyhow!("{err}"))?
        );
        Ok(())
    }

    #[test]
    fn session_is_scoped_to_plugin_origin_path_and_account() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("data").display().to_string();
        let bank = Sessions::default();
        let url = Url::parse("https://api.example.org/books/1")?;
        let ticket = bank.begin("main", &root, &url, &mut HeaderMap::new())?;
        ticket.finish(&received(&[
            "sid=secret; Domain=example.org; Secure; Path=/books; HttpOnly",
        ]))?;
        let mut request = HeaderMap::new();
        bank.begin("main", &root, &url, &mut request)?;
        assert_eq!(request[header::COOKIE], "sid=secret");
        assert!(request[header::COOKIE].is_sensitive());
        assert!(bank.begin("main", &root, &url, &mut request).is_err());
        for other in [
            "https://api.example.org/bookstore",
            "https://api.example.org:444/books",
            "https://cdn.example.org/books",
        ] {
            assert_eq!(bank.cookie("main", &root, &Url::parse(other)?)?, "");
        }
        assert_eq!(bank.cookie("MAIN", &root, &url)?, "");
        assert_eq!(Sessions::default().cookie("main", &root, &url)?, "");
        assert!(!Path::new(&root).exists(), "纯会话 Cookie 不应创建文件");
        Ok(())
    }

    #[test]
    fn capture_can_shrink_an_oversized_cookie_header() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().display().to_string();
        let url = Url::parse("https://api.example.org/")?;
        let bank = Sessions::default();
        // 每条都合法，但合起来放不进 16 KiB 的出站 Cookie 头。
        let mut headers = HeaderMap::new();
        for i in 0..5 {
            let value = format!("part{i}={}", "x".repeat(3500));
            headers.append(header::SET_COOKIE, HeaderValue::from_str(&value)?);
        }
        bank.capture("site", &root, &url)?.finish(&headers)?;
        let err = bank.cookie("site", &root, &url).unwrap_err();
        assert!(err.to_string().contains("16 KiB"));
        bank.capture("site", &root, &url)?
            .finish(&received(&["part0=; Max-Age=0"]))?;
        let remaining = bank.cookie("site", &root, &url)?;
        assert!(!remaining.contains("part0="));
        assert_eq!(remaining.split("; ").count(), 4);
        Ok(())
    }

    #[test]
    fn simultaneous_responses_merge_and_logout_invalidates_old_tickets() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().display().to_string();
        let url = Url::parse("https://api.example.org/")?;
        let bank = Sessions::default();
        let start = || bank.begin("user", &root, &url, &mut HeaderMap::new());
        let (first, second, stale) = (start()?, start()?, start()?);
        let stale_capture = bank.capture("user", &root, &url)?;
        first.finish(&received(&["first=1"]))?;
        second.finish(&received(&["second=2"]))?;
        let text = bank.cookie("user", &root, &url)?;
        assert!(text.contains("first=1") && text.contains("second=2"));
        bank.clear("user", &root)?;
        start()?.finish(&received(&["first=new"]))?;
        stale.finish(&received(&["first=old"]))?;
        stale_capture.finish(&received(&["first=old_capture"]))?;
        assert_eq!(bank.cookie("user", &root, &url)?, "first=new");
        start()?.finish(&received(&["first=; Max-Age=0"]))?;
        assert_eq!(bank.cookie("user", &root, &url)?, "");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn persistent_cookies_are_encrypted_bound_to_the_target_and_recoverable() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("data").display().to_string();
        let url = Url::parse("https://api.example.org/")?;
        let bank = Sessions::default();
        let start = || bank.begin("user", &root, &url, &mut HeaderMap::new());
        start()?.finish(&received(&["sid=initial; Max-Age=3600"]))?;
        start()?.finish(&received(&[
            "sid=protected-value; Max-Age=3600",
            "temp=memory",
        ]))?;
        let path = session_path("user", &root)?;
        let bytes = fs::read(&path)?;
        assert!(!String::from_utf8_lossy(&bytes).contains("protected-value"));
        assert_eq!(
            Sessions::default().cookie("user", &root, &url)?,
            "sid=protected-value"
        );
        fs::write(session_path("other", &root)?, &bytes)?;
        let err = bank.cookie("other", &root, &url).unwrap_err();
        assert!(err.to_string().contains("https_session_clear"));
        bank.clear("other", &root)?;
        assert_eq!(bank.cookie("other", &root, &url)?, "");
        start()?.finish(&received(&["sid=memory"]))?;
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn rejects_unsafe_paths_and_absent_api2_root() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().display().to_string();
        let bank = Sessions::default();
        for name in ["", "..", "a/b", "a:b", "a\\b", "a b", &"x".repeat(33)] {
            assert!(bank.clear(name, &root).is_err());
        }
        for dir in ["", ".", "relative"] {
            assert!(bank.clear("ok", dir).is_err());
        }
        let target = session_path("ok", &root)?;
        fs::create_dir(&target)?;
        assert!(bank.clear("ok", &root).is_err());
        assert!(target.is_dir());
        Ok(())
    }
}
