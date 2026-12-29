//! 电子书只在打开边界转换。书签、最近文件、标注和插件都看原路径；
//! 原生阅读使用只读的流式投影；PDFium 只接触版式副本，绝不改写电子书容器。
use crate::tr;
use asakoview_core::config::EbookEngine;
mod comic;
mod excerpt;
mod kindle;
pub(crate) mod native;
mod preview;
pub use preview::Opening;

use anyhow::{Context, Result, bail, ensure};
use std::{
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, Weak},
};

#[derive(Debug)]
pub struct MissingConverter;
impl std::fmt::Display for MissingConverter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(tr("需要电子书排版组件"))
    }
}
impl std::error::Error for MissingConverter {}

pub fn converter() -> Result<PathBuf> {
    // 旧版允许用户自定工具位置；显式配置的新路径优先，旧名仅供已有安装读取。
    if let Some(path) =
        env::var_os("ASAKOVIEW_EBOOK_CONVERT").or_else(|| env::var_os("ASAKO_EBOOK_CONVERT"))
    {
        let path = PathBuf::from(path);
        ensure!(
            path.is_absolute() && path.is_file(),
            tr("请把 ASAKOVIEW_EBOOK_CONVERT 指向 ebook-convert 可执行文件的完整路径")
        );
        return Ok(path);
    }
    let exe = env::current_exe()?;
    let bin = exe.parent().context(tr("程序路径不可用"))?;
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
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("AsakoView"));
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
        .context(MissingConverter)
}

/// 使用跨编译器版本稳定的 FNV-1a 64 位哈希作为阅读副本文件名，
/// 避免升级 Rust 工具链后 DefaultHasher 算法变化导致历史标注与阅读副本失联。
fn fnv1a_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub(crate) fn stable_identity(source: &Path) -> Result<u64> {
    identity_for(source, &fs::metadata(source)?)
}

fn identity_for(source: &Path, info: &fs::Metadata) -> Result<u64> {
    let mtime = info
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let mut h = 0xcbf29ce484222325u64;
    h = fnv1a_bytes(h, &2u32.to_le_bytes());
    h = fnv1a_bytes(h, source.to_string_lossy().as_bytes());
    h = fnv1a_bytes(h, &info.len().to_le_bytes());
    h = fnv1a_bytes(h, &mtime.as_secs().to_le_bytes());
    h = fnv1a_bytes(h, &mtime.subsec_nanos().to_le_bytes());
    Ok(h)
}

fn identity(source: &Path) -> Result<u64> {
    stable_identity(source)
}

fn legacy_identity(source: &Path) -> Result<u64> {
    legacy_for(source, &fs::metadata(source)?)
}
fn legacy_for(source: &Path, info: &fs::Metadata) -> Result<u64> {
    let mut key = DefaultHasher::new();
    (1u32, source, info.len(), info.modified()?).hash(&mut key);
    Ok(key.finish())
}

/// 按 paginate 的查找顺序迁移带标注的阅读副本；仅名称变化，版本来自原书。
/// 旧算法与稳定算法都要检查目标，不能让遗留副本在重启后遮住刚迁移的批注。
pub(crate) fn copy_move(old: &Path, new: &Path, dir: &Path) -> Result<Option<(PathBuf, PathBuf)>> {
    let old = std::path::absolute(old)?;
    let new = std::path::absolute(new)?;
    let info = fs::metadata(&old)?;
    let keys = |p: &Path| -> Result<_> {
        Ok([legacy_for(p, &info)?, identity_for(p, &info)?]
            .map(|key| dir.join(format!("{key:016x}.pdf"))))
    };
    let [legacy, stable] = keys(&old)?;
    let from = if legacy.try_exists()? {
        legacy
    } else if stable.try_exists()? {
        stable
    } else {
        return Ok(None);
    };
    let [prior, to] = keys(&new)?;
    if prior.try_exists()? || to.try_exists()? {
        return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists).into());
    }
    Ok(Some((from, to)))
}

pub fn paginate(path: &Path, cache: &Path) -> Result<PathBuf> {
    let source = std::path::absolute(path)?;
    // 兼容旧版 DefaultHasher 生成的已存在副本（可能已带有用户标注），新书统一使用稳定哈希。
    if let Ok(old_key) = legacy_identity(&source) {
        let old_target = cache.join(format!("{old_key:016x}.pdf"));
        if old_target.is_file() {
            return Ok(old_target);
        }
    }
    let key = stable_identity(&source)?;
    let target = cache.join(format!("{key:016x}.pdf"));
    if target.is_file() {
        return Ok(target);
    }
    // 同一原书被拖入两个窗口时，只启动一次昂贵的排版。全局锁只保护登记表，
    // 等待者持有的是这一本的锁，完全不阻塞其他文件或已经命中的副本。
    type Job = (u64, Weak<Mutex<()>>);
    static RUNNING: Mutex<Vec<Job>> = Mutex::new(Vec::new());
    let guard = {
        let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        running.retain(|(_, job)| job.strong_count() != 0);
        if let Some(lock) = running
            .iter()
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v.upgrade())
        {
            lock
        } else {
            let lock = Arc::new(Mutex::new(()));
            running.push((key, Arc::downgrade(&lock)));
            lock
        }
    };
    let _hold = guard.lock().unwrap_or_else(|e| e.into_inner());
    if target.is_file() {
        return Ok(target);
    }
    fs::create_dir_all(cache)?;
    // 不把未完成的半本书暴露给其他窗口；失败、取消均由临时目录回收。
    let stage = tempfile::tempdir_in(cache)?;
    let output = stage.path().join("book.pdf");
    // 旧缓存可能已带标注，始终由上面的命中分支接管。新画册才尝试直接嵌入；
    // 对非 JPEG、特殊色彩/方向或格式异常的包，交回原有排版器处理整本书。
    if !is_comic(&source) || comic::direct(&source, &output).is_err() {
        // 即使直接嵌入在中途停止，也不能把半本 PDF 当作 Calibre 的成功结果。
        if output.exists() {
            fs::remove_file(&output)?;
        }
        convert(&source, &output, stage.path())?;
    }
    ensure!(
        stable_identity(&source)? == key,
        tr("排版期间原书已变更，请重新打开")
    );
    ensure!(output.metadata()?.len() > 0, tr("未生成有效书页"));
    // 同一时间打开两次时用先完成的副本，不能覆写已打开、可能带标注的版本。
    if let Err(e) = tempfile::TempPath::try_from_path(output)?.persist_noclobber(&target)
        && !target.is_file()
    {
        return Err(e).context(tr("保存阅读副本失败"));
    }
    Ok(target)
}

pub(crate) fn is_comic(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cbz"))
}

/// 只有本次打开的目标决定引擎。CBZ 和其它仅排版器支持的格式保留原有入口。
pub(crate) fn use_native(path: &Path, pref: EbookEngine, installed: bool) -> bool {
    !is_comic(path)
        && match pref {
            EbookEngine::Native => true,
            EbookEngine::Auto => !installed && native::supports(path),
            EbookEngine::Calibre => false,
        }
}

impl crate::TabEntry {
    pub fn other_book_engine(&self) -> Option<EbookEngine> {
        if self.text().is_some_and(|s| s.file.borrow().native_ebook()) {
            Some(EbookEngine::Calibre)
        } else if self.pdf().is_some_and(|s| {
            s.meta.kind == crate::DocumentKind::Epub && native::supports(&s.meta.path)
        }) {
            Some(EbookEngine::Native)
        } else {
            None
        }
    }
}

fn convert(source: &Path, output: &Path, stage: &Path) -> Result<()> {
    let mut cmd = Command::new(converter()?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut result = cmd
        .current_dir(stage)
        .env("CALIBRE_CONFIG_DIRECTORY", stage.join("settings"))
        .arg(source)
        .arg(output)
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
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .context(tr("无法启动 Calibre 排版器"))?;
    let err_reader = result.stderr.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = std::io::Read::read_to_end(&mut s, &mut buf);
            buf
        })
    });
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = result.try_wait()? {
            break status;
        }
        // 为外部排版进程设置 180 秒上限，防止损坏电子书让 ebook-convert 永久卡死占锁。
        if start.elapsed() > std::time::Duration::from_secs(180) {
            let _ = result.kill();
            let _ = result.wait();
            if let Some(h) = err_reader {
                let _ = h.join();
            }
            bail!(tr("电子书排版超时，请确认文件完整且未损坏"));
        }
        std::thread::sleep(std::time::Duration::from_millis(60));
    };
    let stderr = err_reader.and_then(|h| h.join().ok()).unwrap_or_default();
    if !status.success() {
        let err = String::from_utf8_lossy(&stderr);
        let detail = err
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or(tr("请确认文件完整且未加密"));
        bail!(trf!(
            "电子书排版失败：{}",
            detail.chars().take(160).collect::<String>()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use asakoview_core::DocumentBackend;
    use std::io::Write;

    fn archive(path: &Path, files: &[(&str, &[u8])]) -> Result<()> {
        let mut zip = zip::ZipWriter::new(fs::File::create(path)?);
        for &(name, data) in files {
            zip.start_file(name, zip::write::SimpleFileOptions::default())?;
            zip.write_all(data)?;
        }
        zip.finish()?;
        Ok(())
    }

    #[test]
    fn package_reading_order_and_preview_limits() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("sample.epub");
        archive(
            &path,
            &[
                (
                    "META-INF/container.xml",
                    br#"<container><rootfile full-path="sub/package.opf"/></container>"#,
                ),
                (
                    "sub/package.opf",
                    br#"<package><manifest>
                <item id="b" href="b.xhtml" media-type="application/xhtml+xml"/>
                <item id="a" href="../a%20a.xhtml" media-type="application/xhtml+xml"/>
                </manifest><spine><itemref idref="a"/><itemref idref="b"/></spine></package>"#,
                ),
                ("sub/b.xhtml", b"<p>second</p>"),
                ("a a.xhtml", b"<style>first</style><p>one &amp; two</p>"),
            ],
        )?;
        assert_eq!(excerpt::read(&path)?, ["one & two", "second"]);
        Ok(())
    }

    #[test]
    fn jpeg_comic_has_natural_order_and_unchanged_compressed_pages() -> Result<()> {
        use image::{ExtendedColorType, codecs::jpeg::JpegEncoder};
        let tmp = tempfile::tempdir()?;
        let file = tmp.path().join("画册.cbz");
        let mut red = vec![];
        let mut blue = vec![];
        JpegEncoder::new(&mut red).encode(&[255, 0, 0], 1, 1, ExtendedColorType::Rgb8)?;
        JpegEncoder::new(&mut blue).encode(&[0, 0, 255], 1, 1, ExtendedColorType::Rgb8)?;
        archive(&file, &[("10.jpg", &blue), ("2.jpg", &red)])?;
        let sample = comic::cover(&file)?;
        assert!(sample[(0, 0)][2] > 240); // 预览送入 GPUI 的是 BGRA
        let copy = paginate(&file, tmp.path())?;
        let pdf = fs::read(&copy)?;
        let find = |bytes: &[u8]| pdf.windows(bytes.len()).position(|s| s == bytes).unwrap();
        assert!(find(&red) < find(&blue));
        // 模拟副本被写入新标注，二次打开绝不能按源书重新生成。
        fs::write(&copy, "annotated")?;
        assert_eq!(fs::read(paginate(&file, tmp.path())?)?, b"annotated");
        archive(&file, &[("2.jpg", &red), ("3.png", &blue)])?;
        assert!(comic::direct(&file, &tmp.path().join("partial.pdf")).is_err());
        Ok(())
    }

    /// 仅在提供用户测试包时运行。速度受机器、杀毒软件、文件系统缓存影响，
    /// 不设会偶发失败的绝对时间断言；校验首屏确实含正文/图像和完整阅读副本。
    #[test]
    #[ignore = "设置 ASAKOVIEW_EBOOK_SAMPLES 指向测试包内的“03 电子书与漫画”"]
    fn sample_timings() -> Result<()> {
        use asakoview_core::{tile::*, viewport::Rotation};
        use std::time::Instant;
        let Some(dir) = env::var_os("ASAKOVIEW_EBOOK_SAMPLES") else {
            eprintln!("未指定 ASAKOVIEW_EBOOK_SAMPLES，跳过外部样本计时");
            return Ok(());
        };
        let files = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
        let engine = asakoview_pdf::PdfEngine::new()?;
        let tmp = tempfile::tempdir()?;
        for ext in ["epub", "fb2", "mobi", "azw", "azw3", "cbz"] {
            let file = files
                .iter()
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|e| e == ext))
                .with_context(|| format!("缺少 {ext} 样本"))?;
            let t = Instant::now();
            if is_comic(&file) {
                let cover = comic::cover(&file)?;
                assert!(cover.width() > 100);
            } else {
                let lines = excerpt::read(&file)?;
                assert!(
                    lines.iter().any(|line| line.contains("阿禾")),
                    "{ext} 试读缺少正文"
                );
            }
            let preview = t.elapsed();
            let t = Instant::now();
            let copy = paginate(&file, tmp.path())?;
            let layout = t.elapsed();
            let meta = engine.open(copy).recv_blocking()??;
            let clock = ViewportClock::default();
            let raster = engine
                .render(
                    RasterKey {
                        document: meta.id,
                        page: 0,
                        rotation: Rotation::R0,
                        layer: Layer::Base {
                            long_edge: BASE_LONG_EDGE,
                        },
                    },
                    Priority::VisibleBase,
                    clock.current(),
                )
                .recv_blocking()??;
            let first = t.elapsed();
            let non_blank = raster
                .bgra
                .as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[..3] != [255; 3]);
            assert!(non_blank, "{ext} 首屏空白");
            if is_comic(&file) {
                assert_eq!(meta.pages.len(), 16);
            } else {
                assert!(
                    !engine
                        .search(meta.id, "阿禾".into())
                        .recv_blocking()??
                        .is_empty(),
                    "{ext} 全文查询未命中"
                );
            }
            engine.close(meta.id).recv_blocking()??;
            println!(
                "{ext}: preview={preview:?}, layout={layout:?}, PDF Base={first:?}, pages={}",
                meta.pages.len()
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "需要本机 Calibre 与 PDFium"]
    fn rtf_is_searchable_without_changing_source() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let book = tmp.path().join("排版测试.rtf");
        let source = br"{\rtf1\ansi AsakoView reader\par}";
        fs::write(&book, source)?;
        let copy = paginate(&book, &tmp.path().join("books"))?;
        let engine = asakoview_pdf::PdfEngine::new()?;
        let meta = engine.open(copy).recv_blocking()??;
        assert!(
            !engine
                .search(meta.id, "reader".into())
                .recv_blocking()??
                .is_empty()
        );
        assert_eq!(fs::read(book)?, source);
        Ok(())
    }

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
        let engine = asakoview_pdf::PdfEngine::new()?;
        let meta = engine.open(copy.clone()).recv_blocking()??;
        assert!(meta.pages.len() > 1);
        let hits = engine.search(meta.id, "玉兰".into()).recv_blocking()??;
        assert!(!hits.is_empty());
        assert_eq!(paginate(&book, &cache)?, copy);
        assert_eq!(fs::read_to_string(book)?, content);
        Ok(())
    }
}
