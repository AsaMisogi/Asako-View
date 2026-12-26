//! 通过公开 GitHub Release 安装 AsakoView 便携版和系统安装版更新。网络和文件操作只从后台任务调用。
mod install;
mod package;
mod transport;

#[cfg(any(test, feature = "publisher"))]
pub mod publish;

#[cfg(windows)]
pub use install::machine::maintenance;
pub use install::{ApprovalFailed, Ready, cleanup_old_stages, run_helper, started};
pub use transport::{FetchIssue, Offer, Source, check, download};

/// 普通开发构建没有发布者公钥，只允许查看公开发布和下载，不自替换。
pub const SIGNED: bool = option_env!("ASAKOVIEW_UPDATE_KEY").is_some();
pub const RELEASES: &str = concat!("https://github.com/", env!("ASAKOVIEW_REPO"), "/releases");
const VERSION: &str = env!("CARGO_PKG_VERSION");
const REPO: &str = env!("ASAKOVIEW_REPO");
