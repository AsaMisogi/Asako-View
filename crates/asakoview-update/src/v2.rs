//! v2 清单与纯规划器。版本用于防降级和标识发行来源，能不能打补丁只看实际字节。
//! 文件角色是固定相对路径，不接受安装目录、可执行命令或自定义下载地址。
use crate::{REPO, package::*};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};

pub const MANIFEST_V2: &str = "update-v2.json";
pub const PURPOSE: &str = "AsakoView/windows-x64/stable/update";
pub(crate) const MAX_MANIFEST: u64 = 4 * 1024 * 1024;
pub fn setup_name(v: &str) -> String {
    format!("AsakoView-v{v}-Setup-x64.exe")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Asset {
    pub filename: String,
    #[serde(flatten)]
    pub blob: Blob,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Full {
    pub portable: Asset,
    pub setup: Option<Asset>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Target {
    pub role: String,
    #[serde(flatten)]
    pub blob: Blob,
    pub archive: Option<Asset>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeltaV2 {
    pub role: String,
    pub from_version: String,
    pub source_size: u64,
    pub source_sha256: String,
    pub target_sha256: String,
    pub archive: Asset,
}
impl DeltaV2 {
    pub(crate) fn source(&self) -> Blob {
        Blob {
            size: self.source_size,
            sha256: self.source_sha256.clone(),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestV2 {
    pub schema: u32,
    pub purpose: String,
    pub repo: String,
    pub version: String,
    pub full: Full,
    pub targets: Vec<Target>,
    pub deltas: Vec<DeltaV2>,
    pub legacy_manifest: Option<Asset>,
}

pub(crate) fn valid_role(role: &str) -> bool {
    if FILES.contains(&role) || role == "PDFium/LICENSE" {
        return true;
    }
    // 单层许可证名。保留真实文件的大小写，文件名冲突按 Windows 的大小写无关语义检查。
    let Some(leaf) = role.strip_prefix("PDFium/licenses/") else {
        return false;
    };
    if leaf.is_empty()
        || leaf.starts_with('.')
        || leaf.ends_with('.')
        || !leaf
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
    {
        return false;
    }
    let stem = leaf.split('.').next().unwrap().to_ascii_uppercase();
    !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !(stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
}

impl ManifestV2 {
    /// 公开解析入口必须显式提供信任根；开发版只在 GitHub API 摘要通过后走内部入口。
    pub fn verify(data: &[u8], key: &str) -> Result<Self> {
        Self::parse(data, Some(key))
    }
    pub(crate) fn parse(data: &[u8], key: Option<&str>) -> Result<Self> {
        ensure!(data.len() as u64 <= MAX_MANIFEST, "更新清单过大");
        let m: Self = serde_json::from_str(&payload(data, key)?)?;
        m.validate()?;
        Ok(m)
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema == 2 && self.purpose == PURPOSE && self.repo == REPO,
            "更新清单用途、协议或发行仓不匹配"
        );
        let v = version(&self.version)?;
        let mut names = HashSet::new();
        let mut check = |a: &Asset| {
            ensure!(
                a.blob.valid() && names.insert(a.filename.to_ascii_lowercase()),
                "重复或无效的发行附件"
            );
            Ok::<_, anyhow::Error>(())
        };
        check(&self.full.portable)?;
        ensure!(
            self.full.portable.filename == full_name(&self.version),
            "便携包名不匹配"
        );
        if let Some(a) = &self.full.setup {
            check(a)?;
            ensure!(a.filename == setup_name(&self.version), "安装包名不匹配");
        }
        if let Some(a) = &self.legacy_manifest {
            check(a)?;
            ensure!(
                a.filename == MANIFEST && a.blob.size <= 65536,
                "旧清单规格错误"
            );
        }
        let mut roles = HashMap::new();
        let mut total = 0;
        let mut archive = |a: &Asset| {
            check(a)?;
            ensure!(
                a.filename.starts_with("AsakoView-v")
                    && a.filename.ends_with(".zip")
                    && a.filename
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
                "不安全的附件名"
            );
            Ok::<_, anyhow::Error>(())
        };
        for t in &self.targets {
            ensure!(
                valid_role(&t.role)
                    && t.blob.valid()
                    && roles.insert(t.role.to_ascii_lowercase(), t).is_none(),
                "非法或重复的文件角色"
            );
            total += t.blob.size;
            if let Some(a) = &t.archive {
                archive(a)?;
            }
        }
        ensure!(
            total <= 4 * LIMIT
                && FILES.iter().all(|s| roles.contains_key(*s))
                && roles.contains_key("pdfium/license"),
            "受管文件不完整或过大"
        );
        let mut sources = HashSet::new();
        for d in &self.deltas {
            let t = roles
                .get(&d.role.to_ascii_lowercase())
                .context("补丁缺少目标")?;
            ensure!(
                d.role == t.role
                    && d.target_sha256 == t.blob.sha256
                    && d.source().valid()
                    && version(&d.from_version)? < v
                    && sources.insert((&d.role, &d.from_version, &d.source_sha256)),
                "补丁基线或目标错误"
            );
            archive(&d.archive)?;
        }
        Ok(())
    }
    pub(crate) fn compatible(&self, old: &Manifest) -> bool {
        self.version == old.version
            && self.full.portable.blob == old.full
            && FILES.iter().zip(&old.files).all(|(role, blob)| {
                self.targets
                    .iter()
                    .any(|t| t.role == *role && &t.blob == blob)
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallKind {
    Installed,
    PortableWritable,
    ManualOnly,
}
/// 安装身份和助手能力独立。旧助手只认原样签名的 v1 双文件，不能替换声明或修复缺失的 DLL。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperKind {
    Unavailable,
    Legacy,
    V2,
}
pub type Inventory = BTreeMap<String, Blob>;
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileAction {
    Keep,
    Patch(DeltaV2),
    DownloadFile(Asset),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePlan {
    pub role: String,
    pub action: FileAction,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdatePlan {
    Incremental {
        files: Vec<FilePlan>,
        legacy_manifest: Option<Asset>,
    },
    FullSetup(Asset),
    FullPortable(Asset),
    ManualDownload(Asset),
}

impl UpdatePlan {
    pub fn bytes(&self) -> u64 {
        match self {
            Self::Incremental {
                files,
                legacy_manifest,
            } => {
                files
                    .iter()
                    .map(|f| match &f.action {
                        FileAction::Keep => 0,
                        FileAction::Patch(d) => d.archive.blob.size,
                        FileAction::DownloadFile(a) => a.blob.size,
                    })
                    .sum::<u64>()
                    + legacy_manifest.as_ref().map_or(0, |a| a.blob.size)
            }
            Self::FullSetup(a) | Self::FullPortable(a) | Self::ManualDownload(a) => a.blob.size,
        }
    }
}

/// 安装版缺少 Setup 时不把便携包当安装包；仅提供手动导出，绝不自动覆盖安装目录。
pub fn full_plan(m: &ManifestV2, kind: InstallKind) -> UpdatePlan {
    match kind {
        InstallKind::Installed if let Some(a) = &m.full.setup => UpdatePlan::FullSetup(a.clone()),
        InstallKind::PortableWritable => UpdatePlan::FullPortable(m.full.portable.clone()),
        _ => UpdatePlan::ManualDownload(m.full.portable.clone()),
    }
}

pub fn plan(
    m: &ManifestV2,
    kind: InstallKind,
    helper: HelperKind,
    local: &Inventory,
) -> UpdatePlan {
    let full = full_plan(m, kind);
    if kind == InstallKind::ManualOnly
        || (kind == InstallKind::Installed && helper == HelperKind::Unavailable)
    {
        return full;
    }
    let legacy = kind == InstallKind::Installed && helper == HelperKind::Legacy;
    let legacy_manifest = if legacy {
        let Some(asset) = &m.legacy_manifest else {
            return full;
        };
        if !FILES.iter().all(|r| local.contains_key(*r)) {
            return full;
        }
        Some(asset.clone())
    } else {
        None
    };
    let mut files = Vec::new();
    for t in &m.targets {
        let old = local.get(&t.role);
        let action = if old == Some(&t.blob) {
            FileAction::Keep
        } else {
            if legacy && !FILES.contains(&t.role.as_str()) {
                return full;
            }
            let patch = m
                .deltas
                .iter()
                .filter(|d| {
                    d.role == t.role
                        && d.target_sha256 == t.blob.sha256
                        && old
                            .is_some_and(|b| b.size == d.source_size && b.sha256 == d.source_sha256)
                })
                .min_by_key(|d| d.archive.blob.size);
            match (patch, &t.archive) {
                (Some(d), a) if a.as_ref().is_none_or(|a| d.archive.blob.size < a.blob.size) => {
                    FileAction::Patch(d.clone())
                }
                (_, Some(a)) => FileAction::DownloadFile(a.clone()),
                _ => return full,
            }
        };
        files.push(FilePlan {
            role: t.role.clone(),
            action,
        });
    }
    let delta = UpdatePlan::Incremental {
        files,
        legacy_manifest,
    };
    if delta.bytes() < full.bytes() {
        delta
    } else {
        full
    }
}

/// 只扫描长度可能匹配的受管项；不存在或被改动的项独立回退，不能连累其他补丁。
pub(crate) fn inventory(root: &Path, m: &ManifestV2) -> Inventory {
    m.targets
        .iter()
        .filter_map(|t| {
            let path = root.join(&t.role);
            let len = path.symlink_metadata().ok()?.len();
            if len != t.blob.size
                && !m
                    .deltas
                    .iter()
                    .any(|d| d.role == t.role && d.source_size == len)
                && !FILES.contains(&t.role.as_str())
            {
                return None;
            }
            Some((t.role.clone(), Blob::file(&path).ok()?))
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    fn a(filename: &str, size: u64) -> Asset {
        Asset {
            filename: filename.into(),
            blob: Blob {
                size,
                sha256: Blob::read(filename.as_bytes()).sha256,
            },
        }
    }
    pub(crate) fn fixture() -> ManifestV2 {
        let v = "9999.0.0";
        let targets = [
            EXE,
            FILES[1],
            "PDFium/LICENSE",
            "PDFium/licenses/pdfium.txt",
        ]
        .iter()
        .enumerate()
        .map(|(i, r)| Target {
            role: r.to_string(),
            blob: Blob::read(r.as_bytes()),
            archive: Some(a(
                &format!("AsakoView-v{v}-file-{i}.zip"),
                [850, 200, 30, 20][i],
            )),
        })
        .collect::<Vec<_>>();
        let deltas = ["1.0.0", "1.3.3"]
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let source = Blob::read(v.as_bytes());
                DeltaV2 {
                    role: EXE.into(),
                    from_version: v.to_string(),
                    source_size: source.size,
                    source_sha256: source.sha256,
                    target_sha256: targets[0].blob.sha256.clone(),
                    archive: a(&format!("AsakoView-v{v}-to-v9999.0.0-0.zip"), [300, 100][i]),
                }
            })
            .collect();
        ManifestV2 {
            schema: 2,
            purpose: PURPOSE.into(),
            repo: REPO.into(),
            version: v.into(),
            full: Full {
                portable: a(&full_name(v), 1080),
                setup: Some(a(&setup_name(v), 950)),
            },
            legacy_manifest: Some(a(MANIFEST, 30)),
            targets,
            deltas,
        }
    }
    fn current(m: &ManifestV2) -> Inventory {
        m.targets
            .iter()
            .map(|t| (t.role.clone(), t.blob.clone()))
            .collect()
    }
    #[test]
    fn arbitrary_bases_keep_exe_delta_when_dll_changes_or_disappears() -> Result<()> {
        let m = fixture();
        m.validate()?;
        for d in &m.deltas {
            let mut local = current(&m);
            local.insert(EXE.into(), d.source());
            for dll in [None, Some(Blob::read(b"other dll"))] {
                local.remove(FILES[1]);
                if let Some(b) = dll {
                    local.insert(FILES[1].into(), b);
                }
                let p = plan(&m, InstallKind::Installed, HelperKind::V2, &local);
                assert_eq!(p.bytes(), d.archive.blob.size + 200);
                let UpdatePlan::Incremental { files, .. } = p else {
                    panic!("不应丢弃 EXE 补丁")
                };
                assert_eq!(files[0].action, FileAction::Patch(d.clone()));
                assert!(matches!(files[1].action, FileAction::DownloadFile(_)));
                assert_eq!(files[2].action, FileAction::Keep);
            }
            let mut wrong = d.source();
            wrong.size += 1;
            local.insert(EXE.into(), wrong);
            assert!(matches!(
                plan(&m, InstallKind::Installed, HelperKind::V2, &local),
                UpdatePlan::FullSetup(_)
            ));
            assert!(matches!(
                plan(
                    &m,
                    InstallKind::PortableWritable,
                    HelperKind::Unavailable,
                    &local
                ),
                UpdatePlan::Incremental { .. }
            ));
        }
        Ok(())
    }

    #[test]
    fn old_helper_needs_compatible_dual_file_manifest_and_exact_notices() {
        let mut m = fixture();
        let mut local = current(&m);
        local.insert(EXE.into(), m.deltas[1].source());
        let pick =
            |m: &ManifestV2, l: &Inventory| plan(m, InstallKind::Installed, HelperKind::Legacy, l);
        assert_eq!(pick(&m, &local).bytes(), 130);
        local.remove("PDFium/LICENSE");
        assert!(matches!(pick(&m, &local), UpdatePlan::FullSetup(_)));
        local.insert("PDFium/LICENSE".into(), m.targets[2].blob.clone());
        m.legacy_manifest = None;
        assert!(matches!(pick(&m, &local), UpdatePlan::FullSetup(_)));
        m.full.setup = None;
        assert!(matches!(pick(&m, &local), UpdatePlan::ManualDownload(_)));
    }

    #[test]
    fn role_whitelist_and_envelope_do_not_cross_protocols() -> Result<()> {
        let m = fixture();
        let raw = serde_json::to_vec(
            &serde_json::json!({"payload":serde_json::to_string(&m)?,"signature":""}),
        )?;
        ManifestV2::parse(&raw, None)?;
        assert!(manifest(&raw, None).is_err());
        assert!(ManifestV2::verify(&raw, "00").is_err());
        for role in [
            "../asako-view.exe",
            "PDFium/licenses/aux.txt",
            "PDFium/licenses/dir/a",
            "PDFium/licenses/.",
            "PDFium/licenses/pdfium.txt:stream",
            "PDFium/licenses/a.",
            "PDFium/licenses/COM2",
        ] {
            assert!(!valid_role(role), "{role}");
        }
        for change in 0..7 {
            let mut bad = m.clone();
            match change {
                0 => bad.schema = 1,
                1 => bad.purpose = "other".into(),
                2 => bad.repo = "other/repo".into(),
                3 => bad.full.setup.as_mut().unwrap().filename = EXE.into(),
                4 => bad.deltas[0].target_sha256 = "0".repeat(64),
                5 => bad.targets[0].blob.sha256 = "z".repeat(64),
                _ => bad.targets.push(Target {
                    role: "PDFium/licenses/PDFIUM.txt".into(),
                    blob: Blob::read(b"notice"),
                    archive: None,
                }),
            }
            assert!(bad.validate().is_err());
        }
        Ok(())
    }
}
