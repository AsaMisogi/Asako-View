//! Windows 构建期资源嵌入脚本：把多分辨率 `assets/icon.ico` 与版本元数据写入可执行文件。

mod placeholders;
#[cfg(windows)]
#[path = "../asakoview-update/version_resource.rs"]
mod version_resource;

fn main() {
    translations();
    #[cfg(windows)]
    {
        let rc = version_resource::generate(
            "asako-view",
            "图片与多格式文档阅读器",
            "Image and document viewer",
        );
        file_icons(&rc);
        embed_resource::compile(rc, embed_resource::NONE)
            .manifest_required()
            .expect("无法编译并嵌入 Windows 图标及版本资源");
    }
}

/// 图标组 ID 是已经写进用户注册表的协议，新增时只追加，不重排、不复用。
/// 同一份清单生成 RC 和 Rust 常量；只嵌入主程序，不给维护助手和升级探针增重。
#[cfg(windows)]
fn file_icons(rc: &std::path::Path) {
    use std::{fs, io::Write};
    let mut resources = fs::OpenOptions::new().append(true).open(rc).unwrap();
    let mut constants = fs::File::create(rc.with_file_name("file_icons.rs")).unwrap();
    for (id, name) in [
        (101, "pdf"),
        (102, "image"),
        (103, "book"),
        (104, "word"),
        (105, "sheet"),
        (106, "slides"),
        (107, "markdown"),
        (108, "text"),
        (109, "code"),
    ] {
        let icon = format!("../../assets/file-icons/{name}.ico");
        println!("cargo:rerun-if-changed={icon}");
        writeln!(resources, r#"{id} ICON "{icon}""#).unwrap();
        writeln!(
            constants,
            "pub const {}: u16 = {id};",
            name.to_ascii_uppercase()
        )
        .unwrap();
    }
}

/// 源文同时是键。静态文案直接返回字符串切片；带参数的每个译文都交给 Rust 的
/// format! 检查参数和格式。宏从调用处接收具名变量，避免展开时丢失标识符作用域。
fn translations() {
    use std::{collections::HashSet, fmt::Write};
    println!("cargo:rerun-if-changed=locales.tsv");
    let mut seen = HashSet::new();
    let mut plain = String::from("pub fn tr(key: &'static str) -> &'static str {match key {\n");
    let mut dynamic = String::from("macro_rules! trf {\n");
    // Cargo 可只重跑已编译的构建脚本。执行时读取词表，增量构建也能看到刚新增的文案。
    let table = std::fs::read_to_string("locales.tsv").expect("无法读取翻译词表");
    for line in table.lines().skip(1) {
        let cols: Vec<_> = line.split('\t').collect();
        assert!(
            cols.len() == 4 && cols.iter().all(|s| !s.trim().is_empty()),
            "缺少译文：{line}"
        );
        let key = cols[0];
        assert!(seen.insert(key), "重复文案：{key}");
        let expected = placeholders::slots(key);
        for (language, value) in ["繁中", "英文", "日文"].into_iter().zip(&cols[1..]) {
            assert_eq!(
                expected,
                placeholders::slots(value),
                "{language}占位符与简中不一致：{key} → {value}"
            );
        }
        if !key.contains('{') {
            writeln!(plain, r#""{key}" => ["{}"][column()],"#, cols.join("\",\"")).unwrap();
            continue;
        }
        let mut names = Vec::new();
        for field in placeholders::arguments(key) {
            let name = field.split(':').next().unwrap();
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
            if let Some(width) = field.strip_prefix(":>").and_then(|w| w.strip_suffix('$'))
                && !names.contains(&width)
            {
                names.push(width);
            }
        }
        write!(dynamic, "(\"{key}\"").unwrap();
        if !names.is_empty() {
            let vars = names
                .iter()
                .map(|n| format!("$SLOT{n}:ident"))
                .collect::<Vec<_>>()
                .join(",");
            write!(dynamic, ", [{vars}]").unwrap();
        }
        dynamic.push_str(" $(, $arg:expr)* $(,)?) => {match crate::i18n::column() {\n");
        for (i, value) in cols.iter().enumerate() {
            let pat = if i == 3 { "_".into() } else { i.to_string() };
            write!(dynamic, "{pat} => format!(\"{value}\" $(, $arg)*").unwrap();
            for name in &names {
                write!(dynamic, ", {name}=$SLOT{name}").unwrap();
            }
            dynamic.push_str("),\n");
        }
        dynamic.push_str("}};\n");
    }
    plain.push_str("_ => key }}\n");
    dynamic.push_str("}\n");
    let dest =
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("translations.rs");
    std::fs::write(dest, plain + &dynamic).unwrap();
}
