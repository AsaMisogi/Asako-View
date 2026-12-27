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
        // 三个探针分别带真实 PE 数字资源，不能只篡改测试清单上的版本号。
        #[cfg(feature = "update-fixture")]
        let rc = {
            println!("cargo:rerun-if-env-changed=ASAKOVIEW_QA_NEXT");
            let path = rc.with_file_name("probe.rc");
            let v = std::env::var("ASAKOVIEW_QA_NEXT")
                .unwrap_or_else(|_| env!("CARGO_PKG_VERSION").into());
            std::fs::write(
                &path,
                version_resource::render(&v, "asako-view", "测试探针", "Update probe"),
            )
            .unwrap();
            path
        };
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
