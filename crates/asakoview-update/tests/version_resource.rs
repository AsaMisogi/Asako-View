#[path = "../version_resource.rs"]
mod version_resource;

#[test]
fn fixed_and_translated_versions_agree() {
    for name in ["asako-view", "asakoview-maintenance"] {
        let rc = version_resource::render("12.34.567", name, "中文版", "English");
        for key in ["FILEVERSION", "PRODUCTVERSION"] {
            assert!(rc.contains(&format!("{key} 12,34,567,0")));
        }
        for key in ["FileVersion", "ProductVersion"] {
            assert_eq!(
                rc.lines()
                    .filter(|line| line.contains(key) && line.ends_with("\"12.34.567.0\""))
                    .count(),
                2
            );
        }
        for literal in [
            "中文版",
            "English",
            "080404B0",
            "040904B0",
            &format!("{name}.exe"),
        ] {
            assert!(rc.contains(literal));
        }
    }
}
