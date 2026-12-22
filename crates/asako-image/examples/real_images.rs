//! 命令行只读基准：计时范围从打开文件到交付可显示的预览层，不含图集上传、
//! GPUI 合成和磁盘缓存清空。每张图传入独立路径，避免意外遍历真实文档目录。
use anyhow::{Result, ensure};
use std::{env, path::PathBuf, time::Instant};

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1).peekable();
    let rotate = args.next_if(|arg| arg == "--rotate").is_some();
    let files: Vec<_> = args.map(PathBuf::from).collect();
    ensure!(
        !files.is_empty(),
        "用法：real_images [--rotate] <图片路径> …"
    );
    for path in files {
        let mut first = None;
        let mut full = None;
        let mut bytes = 0;
        let start = Instant::now();
        asako_image::load(&path, |layer| {
            first.get_or_insert((start.elapsed(), layer.pixels.dimensions()));
            bytes += layer.pixels.len();
            if layer.scale == 1 {
                full = Some(layer.pixels);
            }
            true
        })?;
        let (time, (pw, ph)) = first.unwrap();
        let original = full.unwrap();
        let (w, h) = original.dimensions();
        println!(
            "{} {w}×{h} → {pw}×{ph}：{:.1} ms，全部层 {:.1} MiB",
            path.extension().unwrap_or_default().to_string_lossy(),
            time.as_secs_f64() * 1e3,
            bytes as f64 / (1 << 20) as f64
        );
        if rotate {
            // 可选的参考比对同时占用原图和两张旋转结果；时间不含像素比对。
            let t = Instant::now();
            let reference = image::imageops::rotate90(&original);
            let old = t.elapsed();
            let t = Instant::now();
            let result = asako_image::rotate(original, 1);
            let new = t.elapsed();
            ensure!(reference == result, "旋转像素与参考实现不一致");
            println!(
                "  顺时针 90°：image {:.1} ms，分条 {:.1} ms",
                old.as_secs_f64() * 1e3,
                new.as_secs_f64() * 1e3
            );
        }
    }
    Ok(())
}
