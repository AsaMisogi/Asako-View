//! Windows 构建期资源嵌入脚本：把多分辨率 `assets/icon.ico` 与版本元数据写入可执行文件。

fn main() {
    println!("cargo:rerun-if-changed=asakoview.rc");
    println!("cargo:rerun-if-changed=../../assets/icon.ico");
    #[cfg(windows)]
    {
        embed_resource::compile("asakoview.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("无法编译并嵌入 Windows 图标资源");
    }
}
