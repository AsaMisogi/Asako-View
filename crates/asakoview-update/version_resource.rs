//! 主程序与维护助手共享同一份版本资源生成器。数字字段供安装器比较，
//! 字符串字段供文件属性页显示，二者均从构建目标自己的 Cargo 版本生成。
pub fn render(version: &str, name: &str, zh: &str, en: &str) -> String {
    let [major, minor, patch]: [u16; 3] = version
        .split('.')
        .map(|part| part.parse().expect("Windows 版本分量须为 0–65535 的整数"))
        .collect::<Vec<_>>()
        .try_into()
        .expect("正式版本号应为 X.Y.Z");
    let numbers = format!("{major},{minor},{patch},0");
    let strings = |lang: &str, description: &str| {
        format!(
            r#"
        BLOCK "{lang}04B0"
        BEGIN
            VALUE "CompanyName",      "AsakoView"
            VALUE "FileDescription",  "AsakoView — {description}"
            VALUE "FileVersion",      "{version}.0"
            VALUE "InternalName",     "{name}"
            VALUE "OriginalFilename", "{name}.exe"
            VALUE "ProductName",      "AsakoView"
            VALUE "ProductVersion",   "{version}.0"
        END"#
        )
    };
    format!(
        r#"#pragma code_page(65001)
1 ICON "../../assets/icon.ico"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
    BLOCK "StringFileInfo"
    BEGIN{}{}
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0804, 1200, 0x0409, 1200
    END
END
"#,
        strings("0804", zh),
        strings("0409", en)
    )
}

#[cfg(not(test))]
pub fn generate(name: &str, zh: &str, en: &str) -> std::path::PathBuf {
    println!("cargo:rerun-if-changed=../../assets/icon.ico");
    let path = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("version.rc");
    std::fs::write(&path, render(env!("CARGO_PKG_VERSION"), name, zh, en)).unwrap();
    path
}
