//! 工作线程保留原始错误和类型，直到展示时才翻译。绝不拿路径或底层错误文本查词表。
use super::*;
use asakoview_update::{ApprovalFailed, FetchIssue, InvalidPackage, Ready};

/// 只在更新流程中解释共享冲突，不把保存、解码等其他操作的系统错误翻译成更新提示。
/// 校验器会在底层 I/O 错误外包一层 InvalidPackage，必须先辨认临时占用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateIssue {
    Approval,
    InUse,
    Invalid,
    Consumed,
    InstallChanged,
}

impl UpdateIssue {
    /// 在工作线程上调用。底座把已消费的任务与损坏文件都归到 InvalidPackage；
    /// 仅在失败时检查同一任务的终态回执，不解析本地化错误字符串。
    pub fn classify(e: &anyhow::Error, ready: Option<&Ready>) -> Option<Self> {
        if e.is::<ApprovalFailed>() {
            return Some(Self::Approval);
        }
        if let Some(io) = e.root_cause().downcast_ref::<std::io::Error>()
            && matches!(io.raw_os_error(), Some(32 | 33))
        {
            return Some(Self::InUse);
        }
        if let Some(stage) = ready.and_then(|r| r.path.parent())
            && (stage.join("started").exists() || stage.join("launch-failed").exists())
        {
            return Some(Self::Consumed);
        }
        e.is::<InvalidPackage>().then_some(Self::Invalid)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Approval => tr("已取消安装授权或向导。阅读器仍可使用，可再次尝试安装。"),
            Self::InUse => tr("更新文件正被占用。请关闭占用它的程序后重试。"),
            Self::Invalid => tr("更新文件已移走或校验失败，请重新下载。"),
            Self::Consumed => tr("此更新任务已执行，不能重复安装。请重新检查更新。"),
            Self::InstallChanged => tr("安装目录或写入权限已变化，请重新检查更新。"),
        }
    }
}

pub fn reason(e: &anyhow::Error) -> String {
    let office = e
        .downcast_ref::<asakoview_office::WriteIssue>()
        .map(|issue| match issue {
            asakoview_office::WriteIssue::ReadOnly => FileIssue::ReadOnly,
            asakoview_office::WriteIssue::InUse => FileIssue::WriteDenied,
        });
    let label = if let Some(issue) = e.downcast_ref::<FileIssue>().or(office.as_ref()) {
        match issue {
            FileIssue::ReadOnly => tr("文件为只读，未覆盖。请另存副本。"),
            FileIssue::WriteDenied => tr("文件被占用或无写入权限。请关闭其他程序或另存副本。"),
            FileIssue::PdfChanged => tr("PDF 原件已变化，未覆盖。请重新打开后再保存。"),
            FileIssue::PdfBusy => tr("PDF 被占用或无写入权限。请关闭其他程序或换个位置另存副本。"),
            FileIssue::ImageHeader => tr("图片头损坏或格式不受支持。请检查原图或转换格式。"),
            FileIssue::ImagePixels => tr("图片解码失败。请检查文件是否完整或重新导出图片。"),
            FileIssue::ImageExists(path) => {
                return trf!("同名文件已存在，未覆盖。请换个文件名：{}", path.display());
            }
            FileIssue::BackupSize => tr("备份数据超过 512 MiB。请减少文件或选择较小的备份。"),
            FileIssue::BackupEntries => tr("备份超过 32768 个条目。请减少文件和文件夹数量。"),
            FileIssue::BackupManifest => tr("备份清单缺失、无效或与内容不符。请选择其他备份。"),
            FileIssue::WorkspaceExtension => tr("请使用 .asakoworkspace 扩展名保存工作区。"),
            FileIssue::WorkspaceSize => tr("工作区文件超过 8 MiB。请选择较小的文件。"),
            FileIssue::WorkspaceFormat => tr("工作区格式无效。请选择由 AsakoView 导出的工作区。"),
        }
    } else if let Some(issue) = e.downcast_ref::<FetchIssue>() {
        match issue {
            FetchIssue::NoRelease => tr("没有可用的公开发行包，请稍后再检查。"),
            FetchIssue::RateLimited => tr("更新源暂时限制访问，请稍后重试或切换下载源。"),
            FetchIssue::Network => tr("无法连接更新源。请检查网络或切换下载源。"),
        }
    } else if e.is::<ApprovalFailed>() {
        UpdateIssue::Approval.label()
    } else if e.is::<InvalidPackage>() {
        UpdateIssue::Invalid.label()
    } else {
        return format!("{e:#}");
    };
    // 原生诊断保留系统错误号、HTTP 状态及解码器原因；不把上层中文 context 再拼回译文。
    // TOML 解析器可能回显整行用户数据，工作区格式错误只给出位置。
    if let Some(io) = e.root_cause().downcast_ref::<std::io::Error>()
        && let Some(code) = io.raw_os_error()
    {
        return format!("{label} (OS {code})");
    }
    if let Some(parse) = e.downcast_ref::<toml::de::Error>()
        && let Some(span) = parse.span()
    {
        return format!("{label} (TOML {}..{})", span.start, span.end);
    }
    if e.is::<ureq::Error>() || e.is::<image::ImageError>() || e.is::<serde_json::Error>() {
        return format!("{label} · {}", e.root_cause());
    }
    label.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use asakoview_core::config::Language;

    #[test]
    fn localized_reasons_preserve_user_data() -> anyhow::Result<()> {
        // i18n 是进程全局状态；在独立测试进程中切换，避免并发测试随机读到另一种语言。
        if std::env::var_os("ASAKOVIEW_TEST_LANGUAGES").is_none() {
            let result = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "diagnostics::tests::localized_reasons_preserve_user_data",
                ])
                .env("ASAKOVIEW_TEST_LANGUAGES", "1")
                .status()?;
            anyhow::ensure!(result.success());
            return Ok(());
        }
        let path = PathBuf::from(r"C:\我的收藏\保存失败.png");
        // 走真实解析器的错误链，防止上层 context 或过早转成 String 丢失类型。
        let dir = tempfile::tempdir()?;
        let png = dir.path().join("损坏图片.png");
        std::fs::write(&png, "broken")?;
        let bad_image = asakoview_image::decode(&png).unwrap_err();
        assert!(matches!(
            bad_image.downcast_ref::<FileIssue>(),
            Some(FileIssue::ImageHeader)
        ));
        let work = dir.path().join("工作区.asakoworkspace");
        std::fs::write(&work, "not toml")?;
        let bad_workspace = config::Workspace::load(&work).unwrap_err();
        assert!(matches!(
            bad_workspace.downcast_ref::<FileIssue>(),
            Some(FileIssue::WorkspaceFormat)
        ));
        let errors: Vec<anyhow::Error> = vec![
            FileIssue::ReadOnly.into(),
            asakoview_office::WriteIssue::ReadOnly.into(),
            FileIssue::PdfChanged.into(),
            FileIssue::PdfBusy.into(),
            bad_image,
            FileIssue::ImagePixels.into(),
            FileIssue::BackupSize.into(),
            FileIssue::BackupEntries.into(),
            FileIssue::BackupManifest.into(),
            FileIssue::WorkspaceExtension.into(),
            FileIssue::WorkspaceSize.into(),
            bad_workspace,
            FetchIssue::NoRelease.into(),
            FetchIssue::RateLimited.into(),
            FetchIssue::Network.into(),
            ApprovalFailed.into(),
            InvalidPackage.into(),
        ];
        let mut seen = vec![HashSet::new(); errors.len()];
        for (lang, expected) in [
            (Language::ZhHans, "只读"),
            (Language::ZhHant, "唯讀"),
            (Language::En, "read-only"),
            (Language::Ja, "読み取り専用"),
        ] {
            i18n::apply(lang);
            let mut group = AppConfig::default().favorites.remove(0);
            assert_eq!(favorites::display_name(&group), tr("我的收藏"));
            group.id = config::FavoriteId::User;
            assert_eq!(favorites::display_name(&group), "我的收藏");
            for (e, labels) in errors.iter().zip(&mut seen) {
                let message = reason(e);
                assert!(
                    !message.is_empty() && labels.insert(message.clone()),
                    "{lang:?}: {message}"
                );
                if lang != Language::ZhHans {
                    for untranslated in [
                        "文件为只读",
                        "原件已变化",
                        "图片头损坏",
                        "备份清单",
                        "暂未找到公开",
                        "已取消安装授权",
                        "校验失败",
                    ] {
                        assert!(!message.contains(untranslated), "{message}");
                    }
                }
            }
            for e in &errors[..2] {
                assert!(save::failure(e).contains(expected));
            }
            for e in [
                storage::Changed(path.clone()).into(),
                asakoview_office::Changed(path.clone()).into(),
                FileIssue::ImageExists(path.clone()).into(),
            ] {
                assert!(save::failure(&e).contains(path.to_str().unwrap()));
            }
            let unknown = anyhow::anyhow!("decoder: E1234");
            assert_eq!(reason(&unknown), "decoder: E1234");
        }
        Ok(())
    }
}
