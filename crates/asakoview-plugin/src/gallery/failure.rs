//! 错误卡只消费白名单原因和可操作提示。保留旧错误枚举的毫秒字段，
//! 给新 UI 的剩余秒数向上取整，避免提前发出下一次有配额的请求。
use super::*;
use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, format_description::well_known::Rfc2822};

/// Retry-After 的两种标准形态。注入当前 UTC 秒以便测试和批量响应共用时钟。
pub fn retry_after_secs(value: &str, now_unix: i64) -> Option<u64> {
    let value = value.trim();
    if value.bytes().all(|b| b.is_ascii_digit()) {
        return value.parse().ok();
    }
    // IMF-fixdate 是固定长度、GMT 的 RFC 2822 子集，不接受本地时区或无时区的时间。
    if value.len() != 29 || !value.ends_with(" GMT") || !value.is_ascii() || &value[3..5] != ", " {
        return None;
    }
    let until = OffsetDateTime::parse(value, &Rfc2822)
        .ok()?
        .unix_timestamp();
    Some(until.saturating_sub(now_unix).max(0) as u64)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GalleryCode {
    ChallengeRequired,
    LoginRequired,
    RateLimited,
    Forbidden,
    NotFound,
    QuotaExhausted,
    NetworkError,
    Expired,
    Cancelled,
    InvalidRequest,
    InvalidResponse,
    ResolverFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct GalleryFailure {
    pub code: GalleryCode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login_available: Option<bool>,
}

impl GalleryError {
    pub fn details(self) -> GalleryFailure {
        use GalleryCode as Code;
        use GalleryError::*;
        let (code, ms) = match self {
            Failure(f) => return f,
            LoginRequired => (Code::LoginRequired, None),
            NotFound => (Code::NotFound, None),
            RateLimited { retry_after_ms } => (Code::RateLimited, retry_after_ms),
            Http {
                status,
                retry_after_ms,
            } => (
                match status {
                    401 => Code::LoginRequired,
                    403 => Code::Forbidden,
                    404 | 410 => Code::NotFound,
                    429 => Code::RateLimited,
                    _ => Code::NetworkError,
                },
                retry_after_ms,
            ),
            Expired => (Code::Expired, None),
            Cancelled => (Code::Cancelled, None),
            InvalidRequest => (Code::InvalidRequest, None),
            InvalidResponse => (Code::InvalidResponse, None),
            ResolverFailed => (Code::ResolverFailed, None),
        };
        GalleryFailure {
            code,
            retry_after_secs: ms.map(|n| n.div_ceil(1000)),
            login_available: None,
        }
    }

    pub(super) fn network() -> Self {
        Self::Failure(GalleryFailure {
            code: GalleryCode::NetworkError,
            retry_after_secs: None,
            login_available: None,
        })
    }

    pub(super) fn from_resolver(error: Dynamic, mut map: Map) -> Self {
        use GalleryCode as Code;
        use GalleryError::*;
        let code = match error.into_string().ok().as_deref() {
            Some("challenge_required") => Code::ChallengeRequired,
            Some("login_required") => Code::LoginRequired,
            Some("rate_limited") => Code::RateLimited,
            Some("forbidden") => Code::Forbidden,
            Some("not_found") => Code::NotFound,
            Some("quota_exhausted") => Code::QuotaExhausted,
            Some("network_error") => Code::NetworkError,
            _ => return InvalidResponse,
        };
        let login_available = match map.remove("login_available") {
            Some(v) => match v.as_bool() {
                Ok(v) => Some(v),
                Err(_) => return InvalidResponse,
            },
            None => None,
        };
        let mut delay = None;
        for (name, scale) in [("retry_after_ms", 1), ("retry_after_secs", 1000)] {
            if let Some(v) = map.remove(name) {
                if delay.is_some() {
                    return InvalidResponse;
                }
                let Some(ms) = v
                    .as_int()
                    .ok()
                    .and_then(|v| u64::try_from(v).ok())
                    .and_then(|n| n.checked_mul(scale))
                else {
                    return InvalidResponse;
                };
                delay = Some(ms);
            }
        }
        if !map.is_empty() {
            return InvalidResponse;
        }
        match (code, login_available, delay) {
            (Code::LoginRequired, None, None) => LoginRequired,
            (Code::NotFound, None, None) => NotFound,
            (Code::RateLimited, None, retry_after_ms) => RateLimited { retry_after_ms },
            _ => Failure(GalleryFailure {
                code,
                login_available,
                retry_after_secs: delay.map(|n| n.div_ceil(1000)),
            }),
        }
    }
}
