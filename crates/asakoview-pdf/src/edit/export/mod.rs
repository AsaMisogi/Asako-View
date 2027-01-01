//! 逐页制作，按页交还 worker；正文、ZIP 与媒体均写入同卷临时文件。
//! 多页图片作为新目录一次发布。取消只丢弃本次任务拥有的临时文件。
pub(crate) mod blocks;
mod docx;

use super::*;
use PdfExportFormat::*;
use asakoview_core::annotation::Mark;
use blocks::Block;
use image::{
    ExtendedColorType, ImageEncoder,
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
};
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

fn encode(file: &mut File, mut raster: Raster, format: PdfExportFormat, quality: u8) -> Result<()> {
    let mut out = BufWriter::new(file);
    let (w, h) = (raster.width, raster.height);
    // 已在白底绘制，直接在 BGRA 缓冲中就地收拢成 RGB，避免另分配一幅全页位图。
    let rgb = &mut raster.bgra;
    for i in 0..rgb.len() / 4 {
        let [b, g, r] = [rgb[i * 4], rgb[i * 4 + 1], rgb[i * 4 + 2]];
        rgb[3 * i..3 * i + 3].copy_from_slice(&[r, g, b]);
    }
    rgb.truncate(w as usize * h as usize * 3);
    match format {
        Png => PngEncoder::new(&mut out).write_image(rgb, w, h, ExtendedColorType::Rgb8)?,
        Jpeg => {
            ensure!(w <= 65535 && h <= 65535, "JPEG 单边不能超过 65535 像素");
            JpegEncoder::new_with_quality(&mut out, quality).encode(
                rgb,
                w,
                h,
                ExtendedColorType::Rgb8,
            )?;
        }
        Webp => {
            ensure!(w <= 16383 && h <= 16383, "WebP 单边不能超过 16383 像素");
            let encoder = webp::Encoder::from_rgb(rgb, w, h);
            let bytes = encoder
                .encode_simple(quality == 100, quality as f32)
                .map_err(|e| anyhow::anyhow!("WebP 编码失败：{e:?}"))?;
            out.write_all(&bytes)?;
        }
        _ => unreachable!(),
    }
    out.flush()?;
    Ok(())
}
fn selected(s: &EditSnapshot, opts: &PdfExportOptions) -> Result<Vec<usize>> {
    let n = s.pages.len();
    ensure!(n > 0, "没有页面可导出");
    if opts.ranges.is_empty() {
        return Ok((0..n).collect());
    }
    let mut seen = vec![false; n];
    let mut list = vec![];
    for range in &opts.ranges {
        ensure!(!range.is_empty() && *range.end() < n, "导出范围越界或为空");
        for i in range.clone() {
            ensure!(!seen[i], "重复选择第 {} 页", i + 1);
            seen[i] = true;
            list.push(i);
        }
    }
    Ok(list)
}

fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(crate::Cancelled.into());
    }
    Ok(())
}

pub(crate) struct Task<'a> {
    pdfium: &'a Pdfium,
    path: PathBuf,
    doc: PdfDocument<'a>,
    s: Arc<EditSnapshot>,
    opts: PdfExportOptions,
    cancel: Arc<AtomicBool>,
    selected: Vec<usize>,
    mode: HeaderFooter,
    marks: BTreeMap<usize, Vec<usize>>,
    at: usize,
    output: Output,
}

struct Output {
    word: Option<docx::Word>,
    file: tempfile::NamedTempFile,
    assets: tempfile::TempDir,
    media: usize,
    multi: bool,
    nonempty: bool,
}
impl<'a> Task<'a> {
    pub fn start(
        pdfium: &'a Pdfium,
        path: PathBuf,
        s: Arc<EditSnapshot>,
        opts: PdfExportOptions,
        cancel: Arc<AtomicBool>,
        progress: Option<async_channel::Sender<(usize, usize)>>,
    ) -> Result<Option<Self>> {
        check(&cancel)?;
        let selected = selected(&s, &opts)?;
        if let Some(rule) = s.header_footer.rule() {
            rule.validate(s.pages.len())?;
        }
        ensure!(
            !opts.output.try_exists()?,
            "导出目标已存在，请选择新文件或新目录"
        );
        let mut file = save::stage(&opts.output)?;
        if opts.format == Pdf {
            stage_pdf(
                pdfium,
                &path,
                &s,
                &selected,
                opts.include_annotations,
                opts.renumber,
                &mut file,
                &|page| {
                    check(&cancel)?;
                    if let (Some(tx), Some(current)) = (&progress, page) {
                        let _ = tx.force_send(current);
                    }
                    Ok(())
                },
            )?;
            check(&cancel)?;
            save::publish(
                file.into_temp_path(),
                &path,
                &opts.output,
                None,
                s.source_stamp,
            )?;
            return Ok(None);
        }
        let doc = pdfium.load_pdf_from_file(&path, None)?;
        ensure!(
            unsafe { pdfium.bindings().FPDF_GetDocPermissions(doc_handle(&doc)) } & 16 != 0,
            "此 PDF 不允许提取"
        );
        if matches!(opts.format, Png | Jpeg | Webp)
            || (opts.include_images && matches!(opts.format, Markdown | Docx))
        {
            ensure!(opts.dpi > 0, "DPI 无效");
        }
        if matches!(opts.format, Jpeg | Webp) {
            ensure!((1..=100).contains(&opts.quality), "图片质量无效");
        }
        let assets = tempfile::tempdir_in(file.path().parent().context("导出目录不存在")?)?;
        let word = if opts.format == Docx {
            Some(docx::Word::new(file.reopen()?)?)
        } else {
            None
        };
        let multi = matches!(opts.format, Png | Jpeg | Webp) && selected.len() > 1;
        let output = Output {
            word,
            file,
            assets,
            media: 0,
            multi,
            nonempty: false,
        };
        let mut marks = BTreeMap::<usize, Vec<usize>>::new();
        if opts.include_annotations {
            for (i, m) in s.marks.iter().enumerate() {
                ensure!(m.annotation.page < s.pages.len(), "标注页码越界");
                marks.entry(m.annotation.page).or_default().push(i);
            }
        }
        let mode = s
            .header_footer
            .selection(s.pages.len(), &selected, opts.renumber);
        Ok(Some(Self {
            mode,
            pdfium,
            path,
            doc,
            s,
            opts,
            cancel,
            selected,
            marks,
            at: 0,
            output,
        }))
    }

    /// 返回 true 表示还有下一页。每一步只保留本页源句柄，未编辑的原页复用干净文件流。
    pub fn step(&mut self) -> Result<bool> {
        check(&self.cancel)?;
        let i = self.selected[self.at];
        let marks: Vec<_> = self
            .marks
            .get(&i)
            .into_iter()
            .flatten()
            .map(|&i| &self.s.marks[i])
            .collect();
        with_page(
            self.pdfium,
            &self.path,
            &self.doc,
            &self.s,
            i,
            &marks,
            header::Plan {
                mode: &self.mode,
                i: self.at,
                n: self.selected.len(),
                size: self.s.pages[i].size(),
            },
            matches!(self.opts.format, Txt | Markdown | Docx),
            |page, id, bands| {
                check(&self.cancel)?;
                self.output
                    .write_page(page, id, &self.opts, self.at, &marks, &self.cancel, bands)
            },
        )?;
        self.at += 1;
        Ok(self.at < self.selected.len())
    }
    pub fn finish(self) -> Result<()> {
        let Output {
            word,
            file,
            assets,
            media,
            multi,
            nonempty,
        } = self.output;
        let dest = &self.opts.output;
        check(&self.cancel)?;
        if let Some(word) = word {
            word.finish(assets.path(), media, &|| check(&self.cancel))?;
        }
        if matches!(self.opts.format, Txt | Markdown | Docx) {
            ensure!(nonempty, "没有可导出的文字或图片");
        }
        file.as_file().sync_all()?;
        ensure!(
            save::stamp(&self.path)? == self.s.source_stamp,
            asakoview_core::FileIssue::PdfChanged
        );
        ensure!(!dest.try_exists()?, "导出目标已出现");
        check(&self.cancel)?;
        if multi {
            fs::rename(assets.path(), dest)?;
            return Ok(());
        }
        let media_dir = dest.with_extension("assets");
        let publish_assets = self.opts.format == Markdown && media > 0;
        if publish_assets {
            ensure!(!media_dir.try_exists()?, "Markdown 素材目录已存在");
            fs::rename(assets.path(), &media_dir)?;
        }
        if let Err(e) = file.persist_noclobber(dest) {
            // 若最后一刻出现同名文件，回收本任务刚发布的素材，不删除用户原有目录。
            if publish_assets {
                fs::rename(media_dir, assets.path())?;
            }
            return Err(e.error.into());
        }
        Ok(())
    }
}
impl Output {
    fn write_page(
        &mut self,
        page: &PdfPage<'_>,
        id: PageId,
        opts: &PdfExportOptions,
        at: usize,
        marks: &[&LocalMark],
        cancel: &AtomicBool,
        bands: Bands,
    ) -> Result<()> {
        let file = self.file.as_file_mut();
        let notes = marks.iter().filter_map(|m| match &m.annotation.mark {
            Mark::Note { text, .. } => Some(text.as_str()),
            _ => None,
        });
        match opts.format {
            Png | Jpeg | Webp => {
                let raster = renderer::render_export_page(page, opts.dpi)?;
                check(cancel)?;
                if self.multi {
                    let ext = match opts.format {
                        Png => "png",
                        Jpeg => "jpg",
                        _ => "webp",
                    };
                    let mut page_file =
                        File::create(self.assets.path().join(format!("{:06}.{ext}", at + 1)))?;
                    encode(&mut page_file, raster, opts.format, opts.quality)?;
                    page_file.sync_all()?;
                } else {
                    encode(file, raster, opts.format, opts.quality)?;
                }
            }
            Txt => {
                if at > 0 {
                    write!(file, "\n\n")?
                }
                let text = bands
                    .text(page.text()?.all())
                    .replace("\r\n", "\n")
                    .replace('\r', "\n");
                self.nonempty |= !text.trim().is_empty();
                write!(file, "{text}")?;
                for note in notes {
                    write!(file, "\n{note}")?;
                    self.nonempty |= !note.trim().is_empty();
                }
            }
            Markdown | Docx => {
                if at > 0
                    && let Some(w) = &mut self.word
                {
                    w.new_page()?
                }
                let mut blocks = bands.wrap(blocks::reflow(page, id, opts.include_images)?);
                blocks.extend(notes.map(|s| Block::Paragraph(s.to_owned())));
                self.nonempty |= !blocks.is_empty();
                for block in blocks {
                    check(cancel)?;
                    if let Block::Image(r) = &block {
                        self.media += 1;
                        let name = format!("image{}.png", self.media);
                        let scale = opts.dpi as f64 / 72.;
                        let region = Region {
                            scale,
                            x: (r.x * scale).floor() as _,
                            y: (r.y * scale).floor() as _,
                            width: (r.width * scale).ceil() as _,
                            height: (r.height * scale).ceil() as _,
                        };
                        let raster = renderer::region(page, region)?;
                        let mut img = File::create(self.assets.path().join(&name))?;
                        encode(&mut img, raster, Png, opts.quality)?;
                        if self.word.is_none() {
                            img.sync_all()?;
                            let path = opts.output.with_extension("assets");
                            let folder = path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .context("素材路径非法")?;
                            let folder = folder
                                .replace('%', "%25")
                                .replace('#', "%23")
                                .replace(' ', "%20")
                                .replace('(', "%28")
                                .replace(')', "%29");
                            writeln!(file, "![{}]({folder}/{name})\n", at + 1)?;
                        }
                    }
                    if let Some(w) = &mut self.word {
                        w.block(&block, self.media)?
                    } else if !matches!(block, Block::Image(_)) {
                        blocks::markdown(file, &block)?;
                    }
                }
            }
            Pdf => unreachable!(),
        }
        Ok(())
    }
}

/// 页眉、正文和页脚分别进入语义导出。不能让页码参与段落、表格或标题识别，
/// 更不能使用全局字符串替换（正文可能刚好包含相同文字）。
#[derive(Default)]
struct Bands([Vec<String>; 2]);
impl Bands {
    fn text(self, body: String) -> String {
        let [head, foot] = self.0;
        head.into_iter()
            .chain([body])
            .chain(foot)
            .collect::<Vec<_>>()
            .join("\n")
    }
    fn wrap(self, body: Vec<Block>) -> Vec<Block> {
        let [head, foot] = self.0;
        head.into_iter()
            .map(Block::Paragraph)
            .chain(body)
            .chain(foot.into_iter().map(Block::Paragraph))
            .collect()
    }
}
/// 预览、旧导出与统一导出的外观必须一致。临时文档和子集字库活到消费完页面为止；
/// PDFium 句柄绝不跨线程，向外只返回一带像素或语义块。
fn with_page<'a, T>(
    pdfium: &'a Pdfium,
    path: &Path,
    doc: &PdfDocument<'a>,
    s: &EditSnapshot,
    i: usize,
    marks: &[&LocalMark],
    plan: header::Plan<'_>,
    semantic: bool,
    consume: impl FnOnce(&PdfPage<'_>, PageId, Bands) -> Result<T>,
) -> Result<T> {
    ensure!(i < s.pages.len(), "导出页码越界");
    let slot = &s.pages[i];
    let src = s.source(slot)?;
    pages::check_asset(src)?;
    let changes = s.changes.get(&slot.id);
    let mirror = has_layer(s, slot)? || !marks.is_empty();
    let mut bands = Bands::default();
    let mut clean = false;
    if semantic {
        if let Some((rule, num)) = plan.content() {
            for (at, t) in rule.slots.iter().enumerate().filter(|(_, t)| !t.is_empty()) {
                bands.0[at / 3].push(rule.expand(t, num)?);
            }
        }
        if matches!(plan.mode, HeaderFooter::Keep) {
            // 仅阅读态的原件没有已解析规则。只在存在受管字时，才另开临时流去字。
            let temporary;
            let (source, at) = if let PageSource::Original { index } = src {
                (doc, *index)
            } else {
                temporary = single(pdfium, path, s, slot)?;
                (&temporary.0, temporary.1)
            };
            let page = source.pages().get(at.try_into()?)?;
            let b = page.bindings();
            for item in header::scan(b, b.get_handle_from_page(&page), true)? {
                clean = true;
                bands.0[item.stamp.slot / 3].push(item.text);
            }
        } else {
            clean = true;
        }
    }
    let plan = if clean {
        header::Plan {
            mode: &HeaderFooter::Clear,
            ..plan
        }
    } else {
        plan
    };
    let temporary;
    let (doc, index) = if let PageSource::Original { index } = src
        && matches!(plan.mode, HeaderFooter::Keep)
        && changes.is_none()
        && !mirror
        && slot.turn == Rotation::R0
    {
        (doc, *index)
    } else {
        temporary = single(pdfium, path, s, slot)?;
        (&temporary.0, temporary.1)
    };
    let b = pdfium.bindings();
    let raw = doc_handle(doc);
    // 新建图片页、空白页没有外部 PDF 权限字典，不能把 0 当成用户拒绝提取。
    if matches!(src, PageSource::ImportedPdf { .. }) {
        ensure!(
            unsafe { b.FPDF_GetDocPermissions(raw) } & 16 != 0,
            "源页禁止提取"
        );
    }
    let page = doc.pages().get(index.try_into()?)?;
    let mut fonts = font::Fonts::new(b, raw, changes.into_iter(), plan.chars()?);
    if changes.is_some() || !matches!(plan.mode, HeaderFooter::Keep) {
        apply::apply(
            raw,
            &page,
            slot.id,
            changes.unwrap_or(&PageChanges::default()),
            slot.turn,
            plan,
            &mut fonts,
        )?;
    } else {
        rotate(&page, slot.turn)?;
    }
    if mirror {
        save::replace_marks(
            b,
            b.get_handle_from_page(&page),
            &s.original_layer.prefix(),
            marks,
        )?;
    }

    let out = consume(&page, slot.id, bands)?;
    pages::check_asset(src)?;
    Ok(out)
}

pub enum Request {
    Band(Region),
    /// 语义导出附图专用：受管文字已作为段落输出，附图不能再叠一份。
    BodyBand(Region),
    Text,
    Blocks(bool),
}
pub enum Part {
    Pixels(Raster),
    Text(String),
    Blocks(Vec<Block>),
}

pub(crate) fn read<'a>(
    pdfium: &'a Pdfium,
    path: &Path,
    doc: &PdfDocument<'a>,
    s: &EditSnapshot,
    i: usize,
    annotations: bool,
    req: Request,
) -> Result<Part> {
    let marks: Vec<_> = s
        .marks
        .iter()
        .filter(|m| annotations && m.annotation.page == i)
        .collect();
    with_page(
        pdfium,
        path,
        doc,
        s,
        i,
        &marks,
        header::Plan {
            mode: &s.header_footer,
            i,
            n: s.pages.len(),
            size: s.pages.get(i).context("导出页码越界")?.size(),
        },
        !matches!(req, Request::Band(_)),
        |page, id, bands| {
            Ok(match req {
                Request::Band(r) | Request::BodyBand(r) => Part::Pixels(renderer::region(page, r)?),
                Request::Text => Part::Text(bands.text(page.text()?.all())),
                Request::Blocks(images) => {
                    Part::Blocks(bands.wrap(blocks::reflow(page, id, images)?))
                }
            })
        },
    )
}
