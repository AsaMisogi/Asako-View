#[cfg(windows)]
mod version_resource;
fn main() {
    #[cfg(windows)]
    {
        let rc = version_resource::generate(
            "asakoview-maintenance",
            "软件更新助手",
            "Software update helper",
        );
        // 系统 UAC 对话框使用独立的助手说明与应用图标；离线探针也需真实版本资源。
        embed_resource::compile_for(&rc, ["asakoview-maintenance"], embed_resource::NONE)
            .manifest_required()
            .expect("无法生成更新助手资源");
        embed_resource::compile_for_examples(&rc, embed_resource::NONE)
            .manifest_required()
            .expect("无法生成更新探针资源");
    }
    println!("cargo:rerun-if-env-changed=ASAKOVIEW_UPDATE_REPO");
    let repo =
        std::env::var("ASAKOVIEW_UPDATE_REPO").unwrap_or_else(|_| "AsaMisogi/Asako-View".into());
    assert!(
        repo.split('/').count() == 2
            && repo.split('/').all(|s| {
                !matches!(s, "" | "." | "..")
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            }),
        "ASAKOVIEW_UPDATE_REPO 应为公开的 owner/repo"
    );
    println!("cargo:rustc-env=ASAKOVIEW_REPO={repo}");
}
