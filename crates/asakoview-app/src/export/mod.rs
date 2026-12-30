//! 统一输出。Document 只携带不可变输入，不持有 GPUI 实体、撤销栈、保存点或最近文件。
//! 面板只改变 Options；所有转换先落入目标旁的私有目录，最后一次提交只新建。
use crate::{RichViewKind, TabId, tr};
use anyhow::{Context as _, Result, bail, ensure};
use asakoview_core::{
    annotation::{LocalMark, NativeLayer},
    pdf_edit::*,
    *,
};
use asakoview_office::{
    OfficeFile,
    presentation::{Paper, Typesetter},
};
use asakoview_pdf::{PageBlock, PagePart, PageRequest, PdfEngine};
use asakoview_text::TextEncoding;
use image::{Rgba, RgbaImage};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
mod data;
mod image_pdf;
mod office;
mod raster;
mod source;
mod ui;
pub(crate) use ui::State;
#[cfg(test)]
mod tests;
use Target::*;
use source::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Original,
    Pdf,
    Scan,
    Word,
    Slides,
    Excel,
    Csv,
    Json,
    Markdown,
    Txt,
    Image,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Codec {
    Png,
    Jpeg,
    Webp,
    Bmp,
    Tiff,
    Gif,
    Ico,
}
impl Codec {
    const ALL: [Self; 7] = [
        Self::Png,
        Self::Jpeg,
        Self::Webp,
        Self::Bmp,
        Self::Tiff,
        Self::Gif,
        Self::Ico,
    ];
    fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
            Self::Bmp => "bmp",
            Self::Tiff => "tiff",
            Self::Gif => "gif",
            Self::Ico => "ico",
        }
    }
}
const ICONS: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    Files,
    Vertical,
    Horizontal,
    Animation,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Assets {
    Skip,
    Copy,
    Link,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Document,
    Records,
    Matrix,
    Native,
}
#[derive(Clone)]
struct Options {
    target: Target,
    range: String,
    chapters: String,
    marks: bool,
    notes: bool,
    paper: usize,
    landscape: bool,
    margin: u32,
    size: u32,
    leading: u32,
    wrap: bool,
    numbers: bool,
    dpi: u32,
    jpeg: bool,
    gray: bool,
    quality: u8,
    fixed: bool,
    wide: bool,
    simple: bool,
    assets: Assets,
    source: bool,
    crlf: bool,
    encoding: TextEncoding,
    split: usize,
    all: bool,
    headers: bool,
    freeze: bool,
    filter: bool,
    width: bool,
    numeric: bool,
    sep: char,
    quotes: bool,
    shape: Shape,
    indent: usize,
    jsonl: bool,
    meta: bool,
    codec: Codec,
    lossless: bool,
    scale: u32,
    matte: usize,
    layout: Layout,
    gap: u32,
    align: usize,
    delay: u32,
    repeat: bool,
    icons: u8,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            target: Pdf,
            range: String::new(),
            chapters: String::new(),
            marks: true,
            notes: false,
            paper: 1,
            landscape: false,
            margin: 18,
            size: 12,
            leading: 150,
            wrap: true,
            numbers: false,
            dpi: 150,
            jpeg: false,
            gray: false,
            quality: 90,
            fixed: false,
            wide: true,
            simple: false,
            assets: Assets::Copy,
            source: false,
            crlf: false,
            encoding: TextEncoding::Utf8,
            split: 0,
            all: false,
            headers: true,
            freeze: true,
            filter: true,
            width: true,
            numeric: true,
            sep: ',',
            quotes: false,
            shape: Shape::Document,
            indent: 2,
            jsonl: false,
            meta: true,
            codec: Codec::Png,
            lossless: true,
            scale: 100,
            matte: 0,
            layout: Layout::Files,
            gap: 8,
            align: 1,
            delay: 120,
            repeat: true,
            icons: 127,
        }
    }
}
impl Options {
    fn ext(&self) -> &'static str {
        match self.target {
            Original => "",
            Pdf | Scan => "pdf",
            Word => "docx",
            Slides => "pptx",
            Excel => "xlsx",
            Csv if self.sep == '\t' => "tsv",
            Csv => "csv",
            Json if self.jsonl => "jsonl",
            Json => "json",
            Markdown => "md",
            Txt => "txt",
            Image => self.codec.extension(),
        }
    }
    fn paper(&self) -> Paper {
        let (mut width, mut height) = match self.paper {
            2 => (419.53, 595.28),
            3 => (612., 792.),
            _ => (595.28, 841.89),
        };
        if self.landscape {
            std::mem::swap(&mut width, &mut height)
        }
        Paper {
            width,
            height,
            margin: self.margin as f32 * 72. / 25.4,
            size: self.size as f32,
            leading: self.leading as f32 / 100.,
            wrap: self.wrap,
            numbers: self.numbers,
        }
    }
    fn pixels(&self) -> bool {
        matches!(self.target, Scan | Image) || self.fixed && matches!(self.target, Word | Slides)
    }
    fn bg(&self) -> Rgba<u8> {
        match self.matte {
            0 if self.target == Image && self.codec != Codec::Jpeg => Rgba([0; 4]),
            2 => Rgba([0, 0, 0, 255]),
            3 => Rgba([240, 236, 223, 255]),
            _ => Rgba([255; 4]),
        }
    }
}
fn select(range: &str, n: usize) -> Result<Vec<usize>> {
    ensure!(n > 0, tr("没有可导出的内容"));
    let spans = crate::pdf_edit::output::ranges(range, n)
        .context(tr("范围无效：请检查页码、顺序和重复项"))?;
    Ok(if spans.is_empty() {
        (0..n).collect()
    } else {
        spans.into_iter().flatten().collect()
    })
}

#[derive(Default, Clone)]
struct Progress {
    stop: Arc<AtomicBool>,
    tx: Option<async_channel::Sender<(usize, usize)>>,
}
impl Progress {
    fn check(&self) -> Result<()> {
        ensure!(!self.stop.load(Ordering::Acquire), tr("已取消"));
        Ok(())
    }
    fn page(&self, i: usize, n: usize) -> Result<()> {
        self.check()?;
        if let Some(tx) = &self.tx {
            let _ = tx.force_send((i, n));
        }
        Ok(())
    }
}
struct Job<'a> {
    dest: &'a Path,
    o: &'a Options,
    progress: &'a Progress,
    dir: &'a Path,
    file: PathBuf,
    assets: PathBuf,
    folder: PathBuf,
}
impl Job<'_> {
    fn png(&self, img: RgbaImage, name: &str) -> Result<PathBuf> {
        let p = self.dir.join(format!("{name}.png"));
        raster::encode(
            &p,
            img,
            &Options {
                target: Image,
                ..Default::default()
            },
        )?;
        Ok(p)
    }
    fn convert(&self, input: Document) -> Result<()> {
        let o = self.o;
        self.progress.check()?;
        let mut sections: Vec<Section>;
        let mut pages = match input {
            Document::PdfBytes(engine, id, path) => {
                let pinned = engine.pin_export(id, false).recv_blocking()??;
                engine.close(pinned.meta.id).recv_blocking()??;
                return self.convert(Document::Original(path, Some(pinned.stamp)));
            }
            Document::Original(path, stamp) => {
                let version = storage::version(&path)?.context(tr("文件不存在或无法读取"))?;
                ensure!(
                    stamp.is_none_or(|s| s == version),
                    tr("原文件已变化，请重新打开")
                );
                let mut input = File::open(&path)?;
                let mut file = File::create_new(&self.file)?;
                let mut block = vec![0; 256 * 1024];
                loop {
                    self.progress.check()?;
                    let n = input.read(&mut block)?;
                    if n == 0 {
                        break;
                    }
                    file.write_all(&block[..n])?;
                }
                ensure!(
                    file.metadata()?.len() == version.0
                        && storage::version(&path)? == Some(version),
                    tr("原文件已变化，请重新打开")
                );
                return Ok(());
            }
            Document::Fixed(f) => Pages::Pdf(f.open(o.target != Pdf)?),
            Document::Photo(photo) => Pages::Photo(photo.open()?),
            Document::Flow(mut f) => {
                if o.target == Json && o.shape == Shape::Native {
                    return data::native(self, &f);
                }
                if o.target == Txt {
                    if o.source {
                        return data::text(self, [(1, f.text)]);
                    }
                    if let Some(body) = data::body(&f)? {
                        return data::text(self, [(1, body)]);
                    }
                }
                if o.target == Markdown
                    && f.rich == RichViewKind::Markdown
                    && !o.simple
                    && o.chapters.is_empty()
                {
                    return data::markdown_source(self, &f);
                }
                if f.rich == RichViewKind::Svg && o.pixels() {
                    Pages::Photo(Photos::svg(&f.text)?)
                } else {
                    sections = f.sections(self)?;
                    if !o.pixels() && o.target != Pdf {
                        return self.semantic(sections);
                    }
                    let path = self.dir.join("flow.pdf");
                    let mut layout = Typesetter::new(o.paper())?;
                    for (i, s) in sections.iter().enumerate() {
                        self.progress.page(i + 1, sections.len())?;
                        layout.page_break()?;
                        for b in &s.blocks {
                            self.progress.check()?;
                            match b {
                                Block::Text(level, text) => {
                                    layout.paragraph(text, *level, false)?
                                }
                                Block::Code(t) => layout.paragraph(t, 0, true)?,
                                Block::List(t) => layout.paragraph(&format!("• {t}"), 0, false)?,
                                Block::Table(t) => {
                                    for row in &t.rows {
                                        layout.paragraph(&row.join("  |  "), 0, false)?;
                                    }
                                }
                                Block::Picture(path, _) => layout
                                    .picture(&path.to_string_lossy(), || Ok(fs::read(path)?))?,
                            }
                        }
                    }
                    drop(sections);
                    fs::write(&path, layout.finish()?)?;
                    if o.target == Pdf && o.range.is_empty() {
                        fs::rename(path, &self.file)?;
                        return Ok(());
                    }
                    Pages::Flow(Fixed::generated(path)?)
                }
            }
        };
        let mut ids = select(&o.range, pages.len())?;
        if o.target == Pdf {
            let (Pages::Pdf(f) | Pages::Flow(f)) = pages else {
                bail!(tr("图片没有文字层，请选择纯图片 PDF"))
            };
            let mut opts = PdfExportOptions::new(PdfExportFormat::Pdf, self.file.clone());
            opts.include_annotations = o.marks;
            opts.ranges = ids.iter().map(|&i| i..=i).collect();
            self.progress.page(1, ids.len())?;
            f.engine
                .export_tracked(
                    f.s.clone(),
                    opts,
                    self.progress.stop.clone(),
                    self.progress.tx.clone(),
                )
                .recv_blocking()??;
            self.progress.page(ids.len(), ids.len())?;
            return Ok(());
        }
        if o.target == Scan {
            return image_pdf::write(self, &mut pages, &ids);
        }
        if o.target == Image {
            return raster::write(self, &mut pages, &ids);
        }
        if o.target == Json && matches!(pages, Pages::Photo(_)) {
            return data::manifest(self, &mut pages, &ids);
        }
        sections = vec![];
        let total = ids.len();
        for (at, i) in ids.drain(..).enumerate() {
            self.progress.page(at + 1, total)?;
            let mut s = Section {
                index: i + 1,
                notes: pages.notes(i, o.notes),
                ..Default::default()
            };
            if o.pixels() || matches!(pages, Pages::Photo(_)) {
                let img = pages.image(i, self)?;
                s.blocks.push(Block::Picture(
                    self.png(img, &format!("page-{i}"))?,
                    String::new(),
                ));
            } else if let Pages::Pdf(f) = &pages {
                f.extract(self, i, &mut s)?
            }
            sections.push(s);
        }
        self.semantic(sections)
    }
    fn semantic(&self, sections: Vec<Section>) -> Result<()> {
        self.progress.check()?;
        ensure!(!sections.is_empty(), tr("没有可导出的内容"));
        if matches!(self.o.target, Word | Markdown) && sections.iter().all(|s| s.blocks.is_empty())
        {
            bail!(tr("没有可提取的文字，请改选整页图片"))
        }
        match self.o.target {
            Word => office::word(self, &sections),
            Slides => office::slides(self, &sections),
            Txt => data::text(self, sections.iter().map(|s| (s.index, s.text()))),
            Markdown => data::markdown(self, &sections),
            Excel | Csv | Json => data::tables(self, &sections),
            _ => unreachable!(),
        }
    }
}

/// 文件和整组输出都只允许新建。私有目录包含中间纸面、抽取素材和最终候选；
/// 任意一步失败/取消时 TempDir 一并回收。Markdown 先放素材，再放引用它的文件。
fn run(input: Document, o: &Options, dest: &Path, progress: &Progress) -> Result<PathBuf> {
    progress.check()?;
    ensure!(!dest.try_exists()?, tr("目标已存在，请使用新名称"));
    let parent = dest.parent().context(tr("导出目录不存在"))?;
    let stage = tempfile::Builder::new()
        .prefix(".asako-")
        .tempdir_in(parent)?;
    let root = stage.path();
    let job = Job {
        dest,
        o,
        progress,
        dir: root,
        file: root.join(format!("result.{}", o.ext())),
        assets: root.join("assets"),
        folder: root.join("group"),
    };
    job.convert(input)?;
    progress.check()?;
    if job.folder.is_dir() {
        let folder = dest.with_extension("");
        ensure!(!folder.try_exists()?, tr("目标已存在，请使用新名称"));
        fs::rename(&job.folder, &folder)?;
        return Ok(folder);
    }
    if matches!(o.target, Pdf | Scan) {
        let engine = PdfEngine::new()?;
        let meta = engine.open(job.file.clone()).recv_blocking()??;
        engine.close(meta.id).recv_blocking()??;
        ensure!(!meta.pages.is_empty(), tr("没有可导出的内容"));
    }
    File::options().write(true).open(&job.file)?.sync_all()?;
    progress.check()?;
    let assets = dest.with_extension("assets");
    let media = job.assets.is_dir();
    if media {
        ensure!(!assets.try_exists()?, tr("目标已存在，请使用新名称"));
        fs::rename(&job.assets, &assets)?;
    }
    if let Err(e) = tempfile::TempPath::try_from_path(&job.file)?.persist_noclobber(dest) {
        if media {
            fs::rename(&assets, &job.assets)?;
        }
        return Err(e.error.into());
    }
    Ok(dest.into())
}
