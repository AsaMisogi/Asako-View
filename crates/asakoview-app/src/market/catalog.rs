//! 市场展示模型与排序规则。时间只在载入时解析，渲染和切换排序不需要访问网络。
use super::{Item, net::Failure, tr};
use std::cmp::Ordering;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SortBy {
    #[default]
    Newest,
    Updated,
    Popular,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SortOrder {
    #[default]
    Desc,
    Asc,
}

/// 两个方向都把未知值排在已知值之后；相等时优先活跃、星标多的项目。
/// 最后用名称排齐，同名保持输入顺序；示例始终另列在社区之后，保留内置顺序。
pub fn sort_items(items: &mut [Item], by: SortBy, order: SortOrder) {
    items.sort_by(|a, b| compare(a, b, by, order));
}

impl super::Panel {
    /// 只重排命中的社区卡片，确认栏和下载任务仍然持有原始下标。
    pub fn sort_indices(&self, indices: &mut [usize]) {
        indices.sort_by(|&a, &b| {
            compare(
                &self.items[a],
                &self.items[b],
                self.sort_by,
                self.sort_order,
            )
        });
    }
}

fn compare(a: &Item, b: &Item, by: SortBy, order: SortOrder) -> Ordering {
    fn metric<T: Ord>(a: Option<T>, b: Option<T>, order: SortOrder) -> Ordering {
        match (a, b) {
            (Some(a), Some(b)) if order == SortOrder::Asc => a.cmp(&b),
            (a, b) => b.cmp(&a),
        }
    }
    if a.is_sample() || b.is_sample() {
        return a.is_sample().cmp(&b.is_sample());
    }
    match by {
        SortBy::Newest => metric(a.created_ts, b.created_ts, order),
        SortBy::Updated => metric(a.updated_ts, b.updated_ts, order),
        SortBy::Popular => metric(a.stars, b.stars, order),
    }
    .then_with(|| b.updated_ts.cmp(&a.updated_ts))
    .then_with(|| b.stars.cmp(&a.stars))
    .then_with(|| a.name.cmp(&b.name))
}

pub(super) fn timestamp(value: Option<&str>) -> Option<i64> {
    Some(
        OffsetDateTime::parse(value?, &Rfc3339)
            .ok()?
            .unix_timestamp(),
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SkipReason {
    MissingManifest,
    InvalidManifest,
    MissingEntry,
    Network,
    RateLimited,
    Other,
}

impl SkipReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::MissingManifest => tr("根目录未找到 plugin.toml"),
            Self::InvalidManifest => tr("plugin.toml 校验未通过"),
            Self::MissingEntry => tr("缺少清单声明的入口文件"),
            Self::Network => tr("网络连接失败或超时"),
            Self::RateLimited => tr("GitHub 接口限流或访问受限"),
            Self::Other => tr("无法读取仓库内容"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct SkippedRepo {
    pub repo: String,
    pub reason: SkipReason,
    pub detail: String,
    pub retryable: bool,
}

impl SkippedRepo {
    pub(super) fn new(repo: &str, reason: SkipReason, detail: &str) -> Self {
        let detail: String = detail
            .chars()
            .take(200)
            .filter(|c| !c.is_control())
            .collect();
        Self {
            repo: repo.to_owned(),
            reason,
            detail,
            retryable: matches!(reason, SkipReason::Network | SkipReason::RateLimited),
        }
    }

    pub(super) fn request(repo: &str, entry: Option<&str>, error: Failure) -> Self {
        use SkipReason::*;
        match error {
            Failure::Status(404 | 410, _) => match entry {
                Some(path) => Self::new(repo, MissingEntry, path),
                None => Self::new(repo, MissingManifest, ""),
            },
            Failure::Status(code @ (403 | 429), _) => {
                Self::new(repo, RateLimited, &format!("HTTP {code}"))
            }
            Failure::Request(ureq::Error::BodyExceedsLimit(_)) if entry.is_none() => {
                Self::new(repo, InvalidManifest, "plugin.toml > 64 KiB")
            }
            _ => {
                let transient = error.transient();
                let reason = if transient || matches!(error, Failure::Request(_)) {
                    Network
                } else {
                    Other
                };
                let mut skipped = Self::new(repo, reason, &error.to_string());
                skipped.retryable = transient;
                skipped
            }
        }
    }
}

impl std::fmt::Display for SkippedRepo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} · {}", self.repo, self.reason.label())?;
        if !self.detail.is_empty() {
            write!(f, " · {}", self.detail)?;
        }
        Ok(())
    }
}
impl std::error::Error for SkippedRepo {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::examples;

    #[test]
    fn stable_sort_all_keys_and_directions() {
        let sample = examples().remove(0);
        let mut items = vec![sample.clone()];
        for (name, created_ts, updated_ts, stars) in [
            ("B", Some(1), Some(4), Some(9)),
            ("C", Some(3), Some(2), Some(6)),
            ("A", Some(2), Some(5), Some(0)),
            ("?", None, None, None),
        ] {
            let mut item = sample.clone();
            item.sample = false;
            item.name = name.into();
            item.created_ts = created_ts;
            item.updated_ts = updated_ts;
            item.stars = stars;
            items.push(item);
        }
        for (by, order, expected) in [
            (SortBy::default(), SortOrder::default(), "CAB?"),
            (SortBy::Newest, SortOrder::Asc, "BAC?"),
            (SortBy::Updated, SortOrder::Desc, "ABC?"),
            (SortBy::Updated, SortOrder::Asc, "CBA?"),
            (SortBy::Popular, SortOrder::Desc, "BCA?"),
            (SortBy::Popular, SortOrder::Asc, "ACB?"),
        ] {
            let mut panel = crate::market::Panel::default();
            panel.items = items.clone();
            panel.sort_by = by;
            panel.sort_order = order;
            panel.confirm = Some(1);
            let mut indices = (0..items.len()).collect::<Vec<_>>();
            panel.sort_indices(&mut indices);
            assert_eq!(panel.items[panel.confirm.unwrap()].name, items[1].name);
            panel.installing = panel.confirm.take();
            panel.sort_indices(&mut indices);
            assert_eq!(panel.items[panel.installing.unwrap()].name, items[1].name);
            sort_items(&mut items, by, order);
            assert!(
                indices
                    .into_iter()
                    .zip(&items)
                    .all(|(i, item)| panel.items[i].name == item.name)
            );
            assert!(items.last().unwrap().is_sample());
            assert_eq!(
                items[..4]
                    .iter()
                    .map(|i| i.name.as_str())
                    .collect::<String>(),
                expected
            );
        }
        let mut twins = vec![items[0].clone(); 2];
        twins[0].repo = "z/z".into();
        twins[1].repo = "a/a".into();
        sort_items(&mut twins, SortBy::Newest, SortOrder::Desc);
        assert_eq!(twins[0].repo, "z/z");
    }
}
