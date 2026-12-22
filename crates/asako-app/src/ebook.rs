//! 电子书只在打开边界转换。书签、最近文件、标注和插件都看原路径；
//! PDFium 得到的却始终是版式副本，因此连 Ctrl+S 也绝不会改写 EPUB 容器。
use anyhow::{Context, Result, bail, ensure};
use std::{
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    process::Command,
};

fn converter() -> Result<PathBuf> {
    if let Some(path) = env::var_os("ASAKO_EBOOK_CONVERT") {
        let path = PathBuf::from(path);
        ensure!(
            path.is_absolute() && path.is_file(),
            "请把 ASAKO_EBOOK_CONVERT 指向 ebook-convert 可执行文件的完整路径"
        );
        return Ok(path);
    }
    let exe = env::current_exe()?;
    let bin = exe.parent().context("程序路径不可用")?;
    let mut roots = vec![bin.to_owned(), bin.join("runtime")];
    if let Some(root) = bin
        .ancestors()
        .find(|p| p.ends_with("target"))
        .and_then(Path::parent)
    {
        roots.push(if root.ends_with("runtime") {
            root.to_owned()
        } else {
            root.join("runtime")
        });
    }
    let name = format!("ebook-convert{}", env::consts::EXE_SUFFIX);
    let mut tools: Vec<_> = roots
        .iter()
        .map(|p| p.join("Calibre Portable/Calibre").join(&name))
        .collect();
    if let Some(p) = env::var_os("ProgramFiles") {
        tools.push(PathBuf::from(p).join("Calibre2").join(&name));
    }
    #[cfg(not(windows))]
    tools.push(PathBuf::from("/usr/bin/ebook-convert"));
    tools
        .into_iter()
        .find(|p| p.is_file())
        .context("未找到电子书排版器。请运行 scripts\\fetch-calibre.ps1 或指定 ASAKO_EBOOK_CONVERT")
}

fn identity(source: &Path) -> Result<u64> {
    let info = fs::metadata(source)?;
    // 仅用作缓存键，不读取整本书。排版参数变化时递增版本，避免套用旧版式。
    let mut key = DefaultHasher::new();
    (1u32, source, info.len(), info.modified()?).hash(&mut key);
    Ok(key.finish())
}

pub fn paginate(path: &Path, cache: &Path) -> Result<PathBuf> {
    let source = std::path::absolute(path)?;
    let key = identity(&source)?;
    let target = cache.join(format!("{key:016x}.pdf"));
    if target.is_file() {
        return Ok(target);
    }
    fs::create_dir_all(cache)?;
    // 不把未完成的半本书暴露给其他窗口；失败、取消均由临时目录回收。
    let stage = tempfile::tempdir_in(cache)?;
    let output = stage.path().join("book.pdf");
    let mut cmd = Command::new(converter()?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let result = cmd
        .current_dir(stage.path())
        .env("CALIBRE_CONFIG_DIRECTORY", stage.path().join("settings"))
        .arg(&source)
        .arg(&output)
        .args([
            "--paper-size",
            "a5",
            "--output-profile",
            "tablet",
            "--pdf-default-font-size",
            "12",
            "--pdf-serif-family",
            "Microsoft YaHei",
            "--pdf-sans-family",
            "Microsoft YaHei",
            "--pdf-page-margin-left",
            "32",
            "--pdf-page-margin-right",
            "32",
            "--pdf-page-margin-top",
            "32",
            "--pdf-page-margin-bottom",
            "36",
        ])
        .output()
        .context("无法启动 Calibre 排版器")?;
    if !result.status.success() {
        let err = String::from_utf8_lossy(&result.stderr);
        let detail = err
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("请确认文件完整且未加密");
        bail!(
            "电子书排版失败：{}",
            detail.chars().take(160).collect::<String>()
        );
    }
    ensure!(identity(&source)? == key, "排版期间原书已变更，请重新打开");
    ensure!(output.metadata()?.len() > 0, "未生成有效书页");
    // 同一时间打开两次时用先完成的副本，不能覆写已打开、可能带标注的版本。
    if let Err(e) = fs::hard_link(&output, &target)
        && !target.exists()
    {
        #[cfg(windows)]
        fs::rename(&output, &target).with_context(|| format!("保存阅读副本失败：{e}"))?;
        #[cfg(not(windows))]
        return Err(e.into());
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use asako_core::DocumentBackend;

    #[test]
    #[ignore = "需要本机 Calibre 与 PDFium"]
    fn searchable_book_and_reusable_copy() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let book = tmp.path().join("春日笔记.fb2");
        let content = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
            <FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">
              <description><title-info><book-title>春日笔记</book-title><lang>zh</lang></title-info></description>
              <body><section>{}</section></body>
            </FictionBook>"#,
            "<p>窗前有两株玉兰，花开在清晨。</p>".repeat(100)
        );
        fs::write(&book, &content)?;
        let cache = tmp.path().join("books");
        let copy = paginate(&book, &cache)?;
        let engine = asako_pdf::PdfEngine::new()?;
        let meta = engine.open(copy.clone()).recv_blocking()??;
        assert!(meta.pages.len() > 1);
        let hits = engine.search(meta.id, "玉兰".into()).recv_blocking()??;
        assert!(!hits.is_empty());
        assert_eq!(paginate(&book, &cache)?, copy);
        assert_eq!(fs::read_to_string(book)?, content);
        Ok(())
    }
}
