fn main() {
    println!("cargo:rerun-if-env-changed=ASAKO_UPDATE_REPO");
    let repo = std::env::var("ASAKO_UPDATE_REPO").unwrap_or_else(|_| "AsaMisogi/Asako-View".into());
    assert!(
        repo.split('/').count() == 2
            && repo.split('/').all(|s| {
                !matches!(s, "" | "." | "..")
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            }),
        "ASAKO_UPDATE_REPO 应为公开的 owner/repo"
    );
    println!("cargo:rustc-env=ASAKO_REPO={repo}");
}
