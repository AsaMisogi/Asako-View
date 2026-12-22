fn main() {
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
