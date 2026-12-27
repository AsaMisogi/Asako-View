//! 只有宿主可以把独立登录窗的一批结果交给这里。Rhai 没有接收 Cookie 写入参数的接口。
use super::*;
use crate::WebLoginSpec;
use cookie_store::{CookieDomain, RawCookie};
use std::time::Instant;
use time::OffsetDateTime;

#[cfg(test)]
#[path = "login_tests.rs"]
mod tests;

/// 只负责投递一次唤醒，可能从任意工作线程调用，不能捕获浏览器对象本身。
pub type LoginWake = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginCommitOutcome {
    Committed,
    Stale,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginSameSite {
    None,
    Lax,
    Strict,
}

/// 一次 GetCookies(cookie_url) 的名单内结果。不要跨轮次累计，不要传其他 Cookie。
/// expires_at 仅在 IsSession 为 false 时填 UTC Unix 秒。属性缺失不能猜成长期有效。
#[derive(Clone)]
pub struct LoginCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: Option<LoginSameSite>,
    pub expires_at: Option<i64>,
}

impl std::fmt::Debug for LoginCookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LoginCookie(<redacted>)")
    }
}

const INVALID: &str = "登录凭据不完整或无效";

impl LoginCookie {
    /// WebView2 使用浮点秒；先检查有限性，向下取整，不能将 NaN 或无穷转成整数哨兵。
    pub fn persistent_expiry(seconds: f64) -> Result<i64> {
        ensure!(seconds.is_finite() && seconds > 0.0, INVALID);
        let at = seconds.floor() as i64;
        expiry(at)?;
        Ok(at)
    }

    fn raw(&self, url: &Url) -> Result<RawCookie<'static>> {
        let value = &self.value;
        // RFC 6265 cookie-octet；拒绝引号、空白、非 ASCII 和可插入额外字段的分隔符。
        ensure!(
            (1..=4096).contains(&value.len())
                && value.bytes().all(|b| {
                    matches!(b, 0x21 | 0x23..=0x2b | 0x2d..=0x3a | 0x3c..=0x5b | 0x5d..=0x7e)
                })
                && ![
                    "deleted",
                    "delete",
                    "removed",
                    "expired",
                    "null",
                    "undefined"
                ]
                .iter()
                .any(|s| value.eq_ignore_ascii_case(s)),
            INVALID
        );
        if self.name == "ipb_member_id" {
            ensure!(
                value.bytes().all(|b| b.is_ascii_digit()) && value.bytes().any(|b| b != b'0'),
                INVALID
            );
        }
        ensure!(
            self.path.starts_with('/')
                && self.path.len() <= 4096
                && !self.path.contains(';')
                && !self.path.chars().any(char::is_control),
            INVALID
        );
        // Chromium 在域 Cookie 前加点。校验它覆盖 cookie_url，导入时始终不设置 Domain，
        // 因此父域名、允许跳转的其他站点和非默认端口都不会扩大投递范围。
        let domain = self.domain.to_ascii_lowercase();
        let scope = if let Some(parent) = domain.strip_prefix('.') {
            ensure!(!parent.is_empty() && !parent.starts_with('.'), INVALID);
            CookieDomain::Suffix(parent.to_owned())
        } else {
            CookieDomain::HostOnly(domain)
        };
        ensure!(scope.matches(url), INVALID);

        // cookie_store 只重导出 RawCookie。只解析常量属性模板，所有外部数据走结构化 setter，
        // 绝不把值拼成 Set-Cookie 字符串，也不让 Domain、Max-Age 等覆盖已核对的字段。
        let mut raw = RawCookie::parse(match self.same_site {
            None => "x=x",
            Some(LoginSameSite::None) => "x=x; SameSite=None",
            Some(LoginSameSite::Strict) => "x=x; SameSite=Strict",
            Some(LoginSameSite::Lax) => "x=x; SameSite=Lax",
        })
        .ok()
        .context(INVALID)?;
        raw.set_name(self.name.clone());
        raw.set_value(value.clone());
        raw.set_path(self.path.clone());
        raw.set_secure(self.secure);
        raw.set_http_only(self.http_only);
        if let Some(at) = self.expires_at {
            raw.set_expires(expiry(at)?);
        }
        ensure!(
            raw.path() == Some(&self.path) && raw.to_string().len() <= 4096,
            INVALID
        );
        Ok(raw)
    }
}

fn expiry(at: i64) -> Result<OffsetDateTime> {
    let expires = OffsetDateTime::from_unix_timestamp(at)
        .ok()
        .context(INVALID)?;
    ensure!(
        expires > OffsetDateTime::now_utc() && expires.year() <= 9999,
        INVALID
    );
    Ok(expires)
}

/// 一扇窗口一个门。取消与发布只可能有一个先把 pending 从 true 改成 false。
/// 普通请求的 cancel 标志仍用于轮询；宿主取消登录必须同时调用 lease.cancel()。
pub(super) struct LoginGate {
    pending: AtomicBool,
    wake: Option<LoginWake>,
}
impl LoginGate {
    /// 在会话锁内先关门、取出回调，避免迟到的提交线程抢先取消而吞掉唤醒。
    pub(super) fn revoke(gate: Weak<Self>) -> Option<LoginWake> {
        let gate = gate.upgrade()?;
        if !gate.pending.swap(false, Ordering::AcqRel) {
            return None;
        }
        gate.wake.clone()
    }
}

#[derive(Clone)]
pub struct LoginLease {
    sessions: Sessions,
    path: PathBuf,
    spec: WebLoginSpec,
    gate: Arc<LoginGate>,
    revision: u64,
    generation: SessionEpoch,
}

impl Sessions {
    pub(crate) fn prepare_login(
        &self,
        root: &str,
        spec: &WebLoginSpec,
        checkpoint: &SessionCheckpoint,
        wake: Option<LoginWake>,
    ) -> Result<LoginLease> {
        let path = session_path(spec.session(), root)?;
        let mut state = self.state();
        let entry = state.checked_entry(self, &path, checkpoint)?;
        ensure!(entry.revision <= checkpoint.at, "stale_session");
        ensure!(
            !entry
                .login
                .upgrade()
                .is_some_and(|g| g.pending.load(Ordering::Acquire)),
            "login_busy"
        );
        let gate = Arc::new(LoginGate {
            pending: AtomicBool::new(true),
            wake,
        });
        entry.login = Arc::downgrade(&gate);
        Ok(LoginLease {
            sessions: self.clone(),
            path,
            spec: spec.clone(),
            gate,
            revision: entry.revision,
            generation: entry.generation.clone(),
        })
    }
}

impl LoginLease {
    pub fn is_current(&self) -> bool {
        self.generation.is_current() && self.gate.pending.load(Ordering::Acquire)
    }

    /// true 表示取消夺得提交权；false 时不得再用 clear 回滚，避免清掉稍后登录的新账号。
    pub fn cancel(&self) -> bool {
        self.gate.pending.swap(false, Ordering::AcqRel)
    }

    /// 非终态检测：只有一整批均合格才启动提交。未登录、验证码、同名歧义均继续等待。
    pub fn accepts(&self, cookies: &[LoginCookie]) -> bool {
        self.is_current()
            && self
                .insert_batch(&mut CookieStore::default(), cookies)
                .is_ok()
    }

    fn insert_batch(&self, jar: &mut CookieStore, cookies: &[LoginCookie]) -> Result<()> {
        let url = self.spec.cookie_url();
        let names = self.spec.required_cookies();
        ensure!(cookies.len() == names.len(), INVALID);
        for name in names {
            let mut found = cookies.iter().filter(|c| c.name == *name);
            let cookie = found.next().context(INVALID)?;
            ensure!(found.next().is_none(), INVALID);
            let raw = cookie.raw(url)?;
            jar.insert_raw(&raw, url).ok().context(INVALID)?;
        }
        self.verify(jar, cookies)
    }

    fn verify(&self, jar: &CookieStore, cookies: &[LoginCookie]) -> Result<()> {
        let selected = jar.matches(self.spec.cookie_url());
        let bytes = selected
            .iter()
            .map(|c| c.name().len() + c.value().len() + 1)
            .sum::<usize>()
            + 2 * selected.len().saturating_sub(1);
        ensure!(bytes <= 16 << 10, INVALID);
        for cookie in cookies {
            let mut matching = selected.iter().filter(|c| c.name() == cookie.name);
            let actual = matching.next().context(INVALID)?;
            ensure!(
                matching.next().is_none()
                    && actual.value() == cookie.value
                    && actual.is_persistent() == cookie.expires_at.is_some(),
                INVALID
            );
        }
        Ok(())
    }

    fn matches(&self, entry: &Entry) -> bool {
        entry.generation == self.generation
            && entry.revision == self.revision
            && entry.login.ptr_eq(&Arc::downgrade(&self.gate))
    }

    /// 后台调用。先制作完整候选和同目录密文临时文件，最后在锁内重新检查时限、撤销门、
    /// 版本和 Cookie 有效期。没有任何一步会以部分结果更新旧库；失败仅返回固定状态。
    pub fn commit_login(
        &self,
        cookies: &[LoginCookie],
        deadline: Instant,
        cancel: &AtomicBool,
    ) -> LoginCommitOutcome {
        self.commit_with(cookies, deadline, cancel, stage)
    }

    fn commit_with(
        &self,
        cookies: &[LoginCookie],
        deadline: Instant,
        cancel: &AtomicBool,
        stage_candidate: impl FnOnce(&Path, &[u8]) -> Result<Option<tempfile::NamedTempFile>>,
    ) -> LoginCommitOutcome {
        use LoginCommitOutcome::*;
        let live =
            || self.is_current() && !cancel.load(Ordering::Acquire) && Instant::now() < deadline;
        let commit = || -> Result<LoginCommitOutcome> {
            if !live() {
                return Ok(Stale);
            }
            let mut stores = {
                let state = self.sessions.state();
                let Some(entry) = state.entries.get(&self.path).filter(|e| self.matches(e)) else {
                    return Ok(Stale);
                };
                entry.stores.clone()
            };
            let url = self.spec.cookie_url();
            let origin = url.origin().ascii_serialization();
            let jar = stores.entry(origin.clone()).or_default();
            // 删除该来源下所有同名旧路径，保留不相关字段、其他来源；不从旧库拼凑新凭据。
            *jar = CookieStore::from_cookies(
                jar.iter_unexpired()
                    .filter(|c| !self.spec.required_cookies().iter().any(|n| n == c.name()))
                    .cloned()
                    .map(Ok::<_, std::convert::Infallible>),
                false,
            )?;
            self.insert_batch(jar, cookies)?;
            compact(&mut stores)?;
            let tmp = stage_candidate(&self.path, &persistent(&stores)?)?;

            let mut state = self.sessions.state();
            let Some(entry) = state
                .entries
                .get_mut(&self.path)
                .filter(|e| self.matches(e))
            else {
                return Ok(Stale);
            };
            self.verify(stores.get(&origin).context(INVALID)?, cookies)?;
            if !live() || !self.gate.pending.swap(false, Ordering::AcqRel) {
                return Ok(Stale);
            }
            publish(&self.path, tmp)?;
            entry.revision = self.sessions.tick();
            entry.renew(entry.revision);
            entry.account = Some((origin, self.spec.required_cookies().to_vec()));
            entry.stores = stores;
            entry.login = Weak::new();
            Ok(Committed)
        };
        let outcome = commit().unwrap_or(Failed);
        if outcome != Committed {
            self.cancel();
        }
        outcome
    }
}
