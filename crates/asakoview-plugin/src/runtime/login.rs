//! 登录窗口的不可变输入。只从授权视图脚本返回的动作构造，不从 WebMessage 直接反序列化。
use crate::{
    ProxyPlan,
    host::{https, session::validate_name},
};
use anyhow::{Context, Result, ensure};
use rhai::{Array, Map};
use std::fmt;
use url::Url;

#[derive(Clone, PartialEq, Eq)]
pub struct WebLoginSpec {
    url: Url,
    session: String,
    cookie_url: Url,
    allowed_origins: Vec<String>,
    required_cookies: Vec<String>,
    proxy: ProxyPlan,
    owner: Option<(String, crate::SessionEpoch)>,
}

impl fmt::Debug for WebLoginSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WebLoginSpec(<redacted>)")
    }
}

const INVALID: &str = "网页登录地址无效";

/// 在 WHATWG 解析修复输入前核对原始 authority；路径中的 @ 不表示用户信息。
/// 不能先 normalize 再判断是否为纯源（/a/..、空 ? 和空 # 都不是源）。
pub(crate) fn login_url(raw: &str, origin_only: bool) -> Result<Url> {
    ensure!(
        raw.len() <= 16 << 10
            && !raw.contains(['\\', '*'])
            && !raw.chars().any(|c| c.is_control() || c.is_whitespace()),
        INVALID
    );
    let (scheme, rest) = raw.split_once("://").context(INVALID)?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    ensure!(
        scheme.eq_ignore_ascii_case("https")
            && !authority.is_empty()
            && !authority.contains('@')
            && !authority.ends_with(':')
            && (!origin_only || matches!(&rest[end..], "" | "/")),
        INVALID
    );
    let url = Url::parse(raw).ok().context(INVALID)?;
    let host = url.host_str().context(INVALID)?.trim_end_matches('.');
    ensure!(
        https::valid_host(&url)
            && url.port() != Some(0)
            && url.username().is_empty()
            && url.password().is_none()
            && host != "asako.invalid"
            && !host.ends_with(".asako.invalid"),
        INVALID
    );
    Ok(url)
}

fn list(
    map: &mut Map,
    field: &str,
    parse: impl Fn(String) -> Result<String>,
) -> Result<Vec<String>> {
    const INVALID_LIST: &str = "网页登录列表需含 1–16 个不同的有效字符串";
    let entries = map
        .remove(field)
        .and_then(|v| v.try_cast::<Array>())
        .context(INVALID_LIST)?;
    ensure!((1..=16).contains(&entries.len()), INVALID_LIST);
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let value = parse(entry.into_string().ok().context(INVALID_LIST)?)?;
        ensure!(!out.contains(&value), INVALID_LIST);
        out.push(value);
    }
    Ok(out)
}

impl WebLoginSpec {
    pub(crate) fn parse(mut map: Map) -> Result<Self> {
        map.remove("action");
        let mut string = |key: &str| {
            map.remove(key)
                .and_then(|v| v.into_string().ok())
                .context("网页登录缺少必要的字符串字段")
        };
        let url = login_url(&string("url")?, false)?;
        let cookie_url = login_url(&string("cookie_url")?, false)?;
        let session = string("session")?;
        validate_name(&session)?;
        let allowed_origins = list(&mut map, "allowed_origins", |s| {
            Ok(login_url(&s, true)?.origin().ascii_serialization())
        })?;
        ensure!(
            url.origin() == cookie_url.origin()
                && allowed_origins.contains(&url.origin().ascii_serialization()),
            "网页登录来源不匹配"
        );
        let required_cookies = list(&mut map, "required_cookies", |s| {
            // HeaderName 使用 HTTP token 语法。只借它做语法校验，不折叠 Cookie 名的大小写。
            ensure!(
                (1..=128).contains(&s.len())
                    && !s.contains('*')
                    && ureq::http::HeaderName::from_bytes(s.as_bytes()).is_ok(),
                "网页登录 Cookie 名称无效"
            );
            Ok(s)
        })?;
        let proxy = ProxyPlan::from_dynamic(map.remove("proxy"))?;
        ensure!(map.is_empty(), "网页登录含未知字段");
        Ok(Self {
            url,
            cookie_url,
            session,
            allowed_origins,
            required_cookies,
            proxy,
            owner: None,
        })
    }

    /// 预约时不能把来自旧实例的动作意外提交到同 ID 新实例，也不能写入另一份数据目录。
    pub(super) fn bind(&mut self, root: &str, activation: crate::SessionEpoch) -> Result<()> {
        crate::host::session::session_path(&self.session, root)?;
        self.owner = Some((root.to_owned(), activation));
        Ok(())
    }

    pub(super) fn belongs_to(&self, root: &str, activation: &crate::SessionEpoch) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|(dir, owner)| dir == root && owner == activation && owner.is_current())
    }

    pub fn url(&self) -> &Url {
        &self.url
    }
    pub fn cookie_url(&self) -> &Url {
        &self.cookie_url
    }
    pub fn session(&self) -> &str {
        &self.session
    }
    pub fn allowed_origins(&self) -> &[String] {
        &self.allowed_origins
    }
    pub fn required_cookies(&self) -> &[String] {
        &self.required_cookies
    }
    pub fn proxy(&self) -> &ProxyPlan {
        &self.proxy
    }

    /// 顶层跳转、重定向及导航完成时的实际 Source 共用这一判定，不用域名后缀或 URL 前缀。
    pub fn allows_navigation(&self, raw: &str) -> bool {
        login_url(raw, false).is_ok_and(|url| {
            self.allowed_origins
                .contains(&url.origin().ascii_serialization())
        })
    }
}
