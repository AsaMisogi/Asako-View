//! 按内容取源。固定页保留原始页号，重排流直到需要像素才分页。绝不借用视口缩略图。
use super::*;
use asakoview_image::{
    self as im,
    edit::doc::{EditDocument, EditSource},
};
use asakoview_text::{BlockKind, MarkdownDoc, delimited};
pub(super) enum Document {
    PdfBytes(PdfEngine, DocumentId, PathBuf),
    Original(PathBuf, Option<storage::Version>),
    Fixed(Pinned),
    Photo(Photo),
    Flow(Flow),
}
pub(super) struct Pinned {
    pub engine: PdfEngine,
    pub id: DocumentId,
    pub draft: Option<Arc<EditSnapshot>>,
    pub layer: Option<NativeLayer>,
    pub marks: Vec<LocalMark>,
    pub deck: Option<Arc<crate::presentation::CopyInfo>>,
}
pub(super) struct Fixed {
    pub engine: PdfEngine,
    pub s: Arc<EditSnapshot>,
    deck: Option<Arc<crate::presentation::CopyInfo>>,
}
impl Drop for Fixed {
    fn drop(&mut self) {
        let _ = self.engine.close(self.s.document).recv_blocking();
    }
}
impl Pinned {
    pub fn open(self, extract: bool) -> Result<Fixed> {
        let pin = self.engine.pin_export(self.id, extract).recv_blocking()??;
        let mut s = if let Some(draft) = self.draft {
            draft
        } else {
            let mut s = EditSnapshot::new(&pin.meta, pin.stamp);
            s.original_layer = self.layer.or(pin.layer).unwrap_or_default();
            s.marks = self.marks;
            Arc::new(s)
        };
        Arc::make_mut(&mut s).document = pin.meta.id;
        let f = Fixed {
            engine: self.engine,
            s,
            deck: self.deck,
        };
        ensure!(f.s.source_stamp == pin.stamp, FileIssue::PdfChanged);
        Ok(f)
    }
}
impl Fixed {
    pub fn generated(path: PathBuf) -> Result<Self> {
        let engine = PdfEngine::new()?;
        let stamp = storage::version(&path)?.context(tr("文件不存在或无法读取"))?;
        let meta = engine.open_layer_background(path, None).recv_blocking()??;
        Ok(Self {
            s: Arc::new(EditSnapshot::new(&meta, stamp)),
            engine,
            deck: None,
        })
    }
    fn part(&self, i: usize, marks: bool, r: PageRequest) -> Result<PagePart> {
        self.engine
            .export_part(self.s.clone(), i, marks, r)
            .recv_blocking()?
    }
    pub fn band(&self, i: usize, marks: bool, r: tile::Region) -> Result<RgbaImage> {
        self.pixels(i, marks, PageRequest::Band(r))
    }
    fn pixels(&self, i: usize, marks: bool, request: PageRequest) -> Result<RgbaImage> {
        let PagePart::Pixels(mut p) = self.part(i, marks, request)? else {
            unreachable!()
        };
        for c in p.bgra.as_chunks_mut::<4>().0 {
            c.swap(0, 2)
        }
        Ok(RgbaImage::from_raw(p.width, p.height, p.bgra).unwrap())
    }
    pub fn extract(&self, j: &Job, i: usize, s: &mut Section) -> Result<()> {
        let o = j.o;
        if matches!(o.target, Txt | Slides | Json) {
            if let PagePart::Text(t) = self.part(i, false, PageRequest::Text)? {
                s.blocks.push(Block::Text(0, lf(&t)));
            }
        } else {
            let images = o.target == Word || o.target == Markdown && o.assets != Assets::Skip;
            let PagePart::Blocks(blocks) = self.part(i, false, PageRequest::Blocks(images))? else {
                unreachable!()
            };
            for b in blocks {
                j.progress.check()?;
                s.blocks.push(match b {
                    PageBlock::Heading(n, t) => Block::Text(n as u8, t),
                    PageBlock::Paragraph(t) => Block::Text(0, t),
                    PageBlock::Table(rows) => Block::Table(Grid::new(rows)),
                    PageBlock::Image(r) => {
                        let scale = o.dpi as f64 / 72.;
                        let img = self.pixels(
                            i,
                            o.marks,
                            PageRequest::BodyBand(tile::Region {
                                scale,
                                x: (r.x * scale).floor() as _,
                                y: (r.y * scale).floor() as _,
                                width: (r.width * scale).ceil() as _,
                                height: (r.height * scale).ceil() as _,
                            }),
                        )?;
                        Block::Picture(
                            j.png(img, &format!("block-{i}-{}", s.blocks.len()))?,
                            String::new(),
                        )
                    }
                });
            }
        }
        if o.marks {
            for m in &self.s.marks {
                if m.annotation.page == i
                    && let annotation::Mark::Note { text, .. } = &m.annotation.mark
                {
                    s.blocks.push(Block::Text(0, text.clone()));
                }
            }
        }
        Ok(())
    }
}
pub(super) enum Photo {
    File(PathBuf, Option<storage::Version>),
    Edited(Box<(EditDocument, EditSource)>),
}
pub(super) struct Photos {
    file: Option<(PathBuf, storage::Version)>,
    still: Option<RgbaImage>,
    n: usize,
    frames: Option<im::AnimationFrames>,
    next: usize,
}
impl Photo {
    pub fn open(self) -> Result<Photos> {
        match self {
            Photo::Edited(pair) => Ok(Photos::still(im::edit::render_document(&pair.0, &pair.1)?)),
            Photo::File(path, version) => {
                let stamp = storage::version(&path)?.context(tr("文件不存在或无法读取"))?;
                ensure!(
                    version.is_none_or(|v| v == stamp),
                    tr("图片已被其他程序更改，请重新打开")
                );
                let mut header = [0u8; 16];
                let used = File::open(&path)?.read(&mut header)?;
                let n = match image::guess_format(&header[..used]) {
                    Ok(
                        image::ImageFormat::Png
                        | image::ImageFormat::Gif
                        | image::ImageFormat::WebP,
                    ) => im::timeline(&path, || true)?.map_or(1, |t| t.count()),
                    _ => 1,
                };
                Ok(Photos {
                    file: Some((path, stamp)),
                    n,
                    frames: None,
                    next: 0,
                    still: None,
                })
            }
        }
    }
}
impl Photos {
    fn still(img: RgbaImage) -> Self {
        Self {
            file: None,
            still: Some(img),
            frames: None,
            n: 1,
            next: 0,
        }
    }
    pub fn svg(text: &str) -> Result<Self> {
        let doc = im::SvgDocument::read(text)?;
        let (w, h) = doc.size();
        Ok(Self::still(doc.region(
            [1., 0., 0., 1., 0., 0.],
            w.ceil() as _,
            h.ceil() as _,
            0,
        )?))
    }
    pub fn image(&mut self, i: usize, progress: &Progress) -> Result<RgbaImage> {
        if let Some(img) = self.still.take() {
            return Ok(img);
        }
        let (path, stamp) = self.file.as_ref().context(tr("没有可导出的内容"))?;
        let img = if self.n == 1 {
            im::decode(path)?
        } else {
            if self.frames.is_none() || i < self.next {
                self.frames = im::animation_frames(path)?;
                self.next = 0;
            }
            let frames = self.frames.as_mut().context(tr("没有可导出的内容"))?;
            loop {
                progress.check()?;
                let (img, _) = frames.next().context(tr("没有可导出的内容"))??;
                self.next += 1;
                if self.next > i {
                    break img;
                }
            }
        };
        ensure!(
            storage::version(path)? == Some(*stamp),
            tr("图片已被其他程序更改，请重新打开")
        );
        Ok(img)
    }
}
pub(super) enum Pages {
    Pdf(Fixed),
    Flow(Fixed),
    Photo(Photos),
}
impl Pages {
    pub fn len(&self) -> usize {
        match self {
            Self::Pdf(f) | Self::Flow(f) => f.s.pages.len(),
            Self::Photo(p) => p.n,
        }
    }
    pub fn notes(&self, i: usize, include: bool) -> String {
        if include
            && let Self::Pdf(f) = self
            && let Some(slide) = f.deck.as_ref().and_then(|d| d.info.slides.get(i))
        {
            return slide.notes.clone();
        }
        String::new()
    }
    pub fn image(&mut self, i: usize, j: &Job) -> Result<RgbaImage> {
        let o = j.o;
        match self {
            Self::Photo(p) => {
                let img = p.image(i, j.progress)?;
                let scale = if o.target == Image {
                    o.scale as f64 / 100.
                } else {
                    1.
                };
                if scale == 1. {
                    return Ok(img);
                }
                let (w, h) = raster::dimensions(img.width() as f64, img.height() as f64, scale)?;
                Ok(image::imageops::resize(
                    &img,
                    w,
                    h,
                    image::imageops::FilterType::Lanczos3,
                ))
            }
            Self::Pdf(f) | Self::Flow(f) => {
                let size = f.s.pages[i].size();
                let scale = o.dpi as f64 / 72.;
                let (w, h) = raster::dimensions(size.width, size.height, scale)?;
                let mut out = RgbaImage::new(w, h);
                raster::bands(f, i, j, scale, w, h, |y, img| {
                    image::imageops::replace(&mut out, &img, 0, y as i64);
                    Ok(())
                })?;
                Ok(out)
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Section {
    pub index: usize,
    pub blocks: Vec<Block>,
    pub notes: String,
}
pub(super) enum Block {
    Text(u8, String),
    Code(String),
    List(String),
    Table(Grid),
    Picture(PathBuf, String),
}
#[derive(Default)]
pub(super) struct Grid {
    pub name: String,
    pub rows: Vec<Vec<String>>,
    // 仅稀疏工作簿保留坐标，不为孤立的 XFD1048576 展开矩形。
    pub sparse: Option<BTreeMap<(usize, usize), String>>,
}
impl Grid {
    pub fn new(rows: Vec<Vec<String>>) -> Self {
        Self {
            rows,
            ..Default::default()
        }
    }
}
impl Section {
    pub fn text(&self) -> String {
        let mut lines = vec![];
        for b in &self.blocks {
            match b {
                Block::Text(_, s) | Block::Code(s) => lines.push(s.clone()),
                Block::List(s) => lines.push(format!("• {s}")),
                Block::Table(t) => lines.extend(t.rows.iter().map(|r| r.join("\t"))),
                Block::Picture(_, alt) if !alt.is_empty() => lines.push(alt.clone()),
                _ => {}
            }
        }
        lines.join("\n")
    }
}
pub(super) fn lf(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}
pub(super) struct Flow {
    pub text: String,
    pub rich: RichViewKind,
    pub code: bool,
    pub sep: Option<u8>,
    pub root: PathBuf,
    pub office: Option<Arc<OfficeFile>>,
    pub row: usize,
}
impl Flow {
    pub fn resource(&self, url: &str) -> Result<PathBuf> {
        let name = percent_encoding::percent_decode_str(url.split('#').next().unwrap_or(""))
            .decode_utf8()?;
        let root = self.root.canonicalize()?;
        ensure!(
            Path::new(name.as_ref()).components().all(|c| matches!(
                c,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )) && !name.contains(':'),
            tr("请只使用文档目录内的本地图片，或选择跳过图片")
        );
        let p = root.join(name.as_ref()).canonicalize()?;
        ensure!(
            p.starts_with(root) && p.is_file() && p.metadata()?.len() <= 64 << 20,
            tr("请只使用文档目录内的本地图片，或选择跳过图片")
        );
        Ok(p)
    }
    fn md(&self, blocks: &[asakoview_text::Block], out: &mut Vec<Block>, j: &Job) -> Result<()> {
        use BlockKind::*;
        let inline = |spans: &[asakoview_text::markdown::Inline]| -> String {
            spans
                .iter()
                .filter(|s| !s.style.hidden && !s.style.marker)
                .map(|s| s.text.as_str())
                .collect()
        };
        let picture = |out: &mut Vec<Block>, url: &str, alt: &str| -> Result<()> {
            if matches!(j.o.target, Txt | Csv | Excel | Json | Slides)
                || j.o.target == Markdown && j.o.assets == Assets::Skip
            {
                if !alt.is_empty() {
                    out.push(Block::Text(0, alt.to_string()))
                }
            } else if j.o.target == Markdown && j.o.assets == Assets::Link {
                out.push(Block::Picture(url.into(), alt.to_owned()))
            } else if url.starts_with("http://") || url.starts_with("https://") {
                out.push(Block::Text(0, format!("[{alt}]({url})")))
            } else {
                out.push(Block::Picture(self.resource(url)?, alt.to_owned()))
            }
            Ok(())
        };
        for b in blocks {
            j.progress.check()?;
            match &b.kind {
                HiddenDefinition | HiddenComment | Frontmatter { .. } => {}
                Heading { level, content } => out.push(Block::Text(*level, inline(content))),
                Paragraph(content) => {
                    out.push(Block::Text(0, inline(content)));
                    for span in content {
                        if let Some(img) = &span.style.image {
                            picture(out, &img.url, &img.alt)?;
                        }
                    }
                }
                CodeBlock { code, .. } | HtmlBlock(code) => out.push(Block::Code(code.clone())),
                LiteralLine => out.push(Block::Code(self.text[b.source_range.clone()].to_owned())),
                DisplayMath(m) => out.push(Block::Text(0, m.body.clone())),
                Rule => out.push(Block::Text(0, "---".into())),
                Image { url, alt, .. } => picture(out, url, alt)?,
                Details {
                    summary, blocks, ..
                } => {
                    out.push(Block::Text(0, inline(summary)));
                    self.md(blocks, out, j)?;
                }
                HtmlGroup { blocks } | BlockQuote { blocks, .. } | Footnote { blocks, .. } => {
                    self.md(blocks, out, j)?
                }
                List { items, .. } => {
                    for item in items {
                        let at = out.len();
                        self.md(&item.blocks, out, j)?;
                        if let Some(Block::Text(_, t)) = out.get_mut(at) {
                            out[at] = Block::List(std::mem::take(t));
                        }
                    }
                }
                Table { rows, .. } => out.push(Block::Table(Grid::new(
                    rows.iter()
                        .map(|r| r.iter().map(|c| inline(c)).collect())
                        .collect(),
                ))),
            }
        }
        Ok(())
    }
    pub fn sections(&mut self, j: &Job) -> Result<Vec<Section>> {
        let o = j.o;
        let mut out = Vec::new();
        let mut blocks = vec![];
        match self.rich {
            RichViewKind::Markdown => {
                let md = MarkdownDoc::parse(&self.text);
                self.md(&md.blocks, &mut blocks, j)?;
            }
            RichViewKind::Delimited(preferred) => {
                let table = delimited::Table::parse(
                    &self.text,
                    self.sep
                        .unwrap_or_else(|| delimited::detect(&self.text, preferred)),
                );
                ensure!(
                    !matches!(table.warning, Some((_, delimited::Issue::Quote))),
                    tr("请先修复表格中的引号")
                );
                let mut rows = Vec::with_capacity(table.rows.len());
                for i in 0..table.rows.len() {
                    if i % 512 == 0 {
                        j.progress.page(i + 1, table.rows.len())?;
                    }
                    rows.push(
                        table
                            .fields(&self.text, i, 0)
                            .map(|r| delimited::Table::value(&self.text[r]).into_owned())
                            .collect(),
                    );
                }
                blocks.push(Block::Table(Grid::new(rows)));
            }
            RichViewKind::Office if self.office.is_some() => {
                let file = self.office.as_ref().unwrap();
                match &file.layout {
                    asakoview_office::Layout::Word(_) => {
                        use asakoview_office::WordBlock;
                        let images = o.pixels()
                            || matches!(o.target, Pdf | Word)
                            || o.target == Markdown && o.assets == Assets::Copy;
                        for item in file.export_word(&self.text, images).map_err(|_| {
                            anyhow::anyhow!(tr("无法重排 Word 正文，请检查段落或表格结构"))
                        })? {
                            j.progress.check()?;
                            blocks.push(match item {
                                WordBlock::Paragraph(n, t) => Block::Text(n, t),
                                WordBlock::List(t) => Block::List(t),
                                WordBlock::Table(rows) => Block::Table(Grid::new(rows)),
                                WordBlock::Picture(name) => {
                                    let raw = file.word_image(&name).map_err(|_| {
                                        anyhow::anyhow!(tr(
                                            "无法读取 Word 内嵌图片，请检查文件或图片大小"
                                        ))
                                    })?;
                                    let mut reader =
                                        image::ImageReader::new(std::io::Cursor::new(raw))
                                            .with_guessed_format()?;
                                    let mut limits = image::Limits::default();
                                    limits.max_alloc = Some(128 << 20);
                                    reader.limits(limits);
                                    let img = reader.decode()?.into_rgba8();
                                    Block::Picture(
                                        j.png(img, &format!("word-{}", blocks.len()))?,
                                        String::new(),
                                    )
                                }
                            })
                        }
                    }
                    asakoview_office::Layout::Workbook(sheets) => {
                        for (i, s) in sheets.iter().enumerate() {
                            if !o.all && !(s.start..s.start + s.rows.len()).contains(&self.row) {
                                continue;
                            }
                            let cells = file.export_cells(s, &self.text)?;
                            let h = cells.keys().map(|k| k.0).max().unwrap_or(1);
                            let w = cells.keys().map(|k| k.1).max().unwrap_or(1);
                            let mut g = Grid {
                                name: s.name.clone(),
                                ..Default::default()
                            };
                            if o.target == Excel {
                                g.sparse = Some(cells);
                            } else {
                                ensure!(
                                    w.saturating_mul(h) <= 4_000_000,
                                    tr("表格过于稀疏，请选择 Excel 保留原坐标")
                                );
                                g.rows = vec![vec![String::new(); w]; h];
                                for ((r, c), v) in cells {
                                    g.rows[r - 1][c - 1] = v;
                                }
                            }
                            out.push(Section {
                                index: i + 1,
                                blocks: vec![Block::Table(g)],
                                ..Default::default()
                            });
                        }
                        return Ok(out);
                    }
                }
            }
            RichViewKind::JsonTree
                if matches!(o.target, Csv | Excel)
                    || o.target == Json && matches!(o.shape, Shape::Records | Shape::Matrix) =>
            {
                blocks.push(Block::Table(data::json_grid(&self.text)?));
            }
            _ => {
                let text = std::mem::take(&mut self.text);
                blocks.push(if self.code {
                    Block::Code(text)
                } else {
                    Block::Text(0, text)
                });
            }
        }
        let mut section = Section {
            index: 1,
            ..Default::default()
        };
        let top = blocks
            .iter()
            .filter_map(|b| {
                if let Block::Text(n, _) = b
                    && *n > 0
                {
                    Some(*n)
                } else {
                    None
                }
            })
            .min();
        for b in blocks {
            if matches!(&b,Block::Text(n,_) if Some(*n)==top) && !section.blocks.is_empty() {
                out.push(section);
                section = Section {
                    index: out.len() + 1,
                    ..Default::default()
                };
            }
            section.blocks.push(b);
        }
        out.push(section);
        if !o.chapters.is_empty() {
            let ids = select(&o.chapters, out.len())?;
            return Ok(ids
                .into_iter()
                .map(|i| std::mem::take(&mut out[i]))
                .collect());
        }
        Ok(out)
    }
}
