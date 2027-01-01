//! 一次扫描顶层对象，再沿 TextPage 的阅读次序聚合字符。句柄只在本页内用于连接两张表。
use super::*;
use std::collections::{BTreeMap, HashMap};

pub(super) struct Text<'a> {
    b: &'a dyn PdfiumLibraryBindings,
    raw: FPDF_TEXTPAGE,
}
impl<'a> Text<'a> {
    pub fn new(b: &'a dyn PdfiumLibraryBindings, page: FPDF_PAGE) -> Result<Self> {
        // SAFETY: 持有期间不删改页面对象；离开作用域先释放文字页。
        let raw = unsafe { b.FPDFText_LoadPage(page) };
        ensure!(!raw.is_null(), "文字页加载失败");
        Ok(Self { b, raw })
    }
    /// PDFium 为同一基线上的左右槽插入分隔空格，GetText 可能把它归入左槽。
    /// 只剔除明确标成 generated 的分隔符，不能 trim 用户实际输入的前后空格。
    pub fn literal(&self, obj: FPDF_PAGEOBJECT) -> Result<String> {
        let raw = self.object(obj)?;
        if !raw.ends_with(' ') && !raw.starts_with(' ') {
            return Ok(raw);
        }
        let mut units = vec![];
        // SAFETY: self.raw 和 obj 属于同一活动页面；字符索引由该 TextPage 提供。
        unsafe {
            for i in 0..self.b.FPDFText_CountChars(self.raw) {
                if self.b.FPDFText_GetTextObject(self.raw, i) == obj
                    && self.b.FPDFText_IsGenerated(self.raw, i) == 0
                {
                    let u = self.b.FPDFText_GetUnicode(self.raw, i);
                    if u <= 65535 {
                        units.push(u as u16)
                    } else if let Some(c) = char::from_u32(u) {
                        units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
                    }
                }
            }
        }
        Ok(String::from_utf16(&units)?)
    }
    pub fn object(&self, obj: FPDF_PAGEOBJECT) -> Result<String> {
        // PDFium 报字节数，不是 UTF-16 单元数；只剥离末尾的 NUL，不能 trim 原文。
        unsafe {
            let n = self
                .b
                .FPDFTextObj_GetText(obj, self.raw, std::ptr::null_mut(), 0);
            ensure!(n % 2 == 0 && n <= 32 * 1024 * 1024, "对象文本长度异常");
            if n == 0 {
                return Ok(String::new());
            }
            let mut buf = vec![0u16; n as usize / 2];
            ensure!(
                self.b
                    .FPDFTextObj_GetText(obj, self.raw, buf.as_mut_ptr(), n)
                    == n,
                "对象读回失败"
            );
            Ok(String::from_utf16(buf.strip_suffix(&[0]).unwrap_or(&buf))?)
        }
    }
}
impl Drop for Text<'_> {
    fn drop(&mut self) {
        unsafe { self.b.FPDFText_ClosePage(self.raw) }
    }
}

struct Object {
    index: usize,
    matrix: [f32; 6],
    style: PdfTextStyle,
    id: Option<u64>,
    safe: bool,
}

fn tag(b: &dyn PdfiumLibraryBindings, obj: FPDF_PAGEOBJECT) -> Option<(u64, String)> {
    unsafe {
        for j in 0..b.FPDFPageObj_CountMarks(obj) {
            let m = b.FPDFPageObj_GetMark(obj, j as _);
            if m.is_null() {
                continue;
            }
            let read = |key: Option<&str>| {
                let mut buf = [0u16; 256];
                let mut n = 0;
                let ok = match key {
                    None => b.FPDFPageObjMark_GetName(m, buf.as_mut_ptr(), 512, &mut n),
                    Some(k) => {
                        b.FPDFPageObjMark_GetParamStringValue(m, k, buf.as_mut_ptr(), 512, &mut n)
                    }
                };
                (ok != 0 && n <= 512).then(|| {
                    String::from_utf16_lossy(&buf[..n as usize / 2])
                        .trim_end_matches('\0')
                        .to_owned()
                })
            };
            if read(None).as_deref() == Some("AsakoText") {
                return Some((
                    read(Some("BoxID"))?.parse().ok()?,
                    read(Some("Frame")).unwrap_or_default(),
                ));
            }
        }
    }
    None
}
pub(super) fn box_id(b: &dyn PdfiumLibraryBindings, obj: FPDF_PAGEOBJECT) -> Option<u64> {
    tag(b, obj).map(|v| v.0)
}

fn bounds(s: &Space, l: f64, b: f64, r: f64, t: f64) -> TextRect {
    let c = s.crop;
    let rect = TextRect {
        x: l - c.left as f64,
        y: c.top as f64 - t,
        width: r - l,
        height: t - b,
    };
    [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270][s.rot as usize].rect(
        rect,
        PageMetrics {
            width: (c.right - c.left) as _,
            height: (c.top - c.bottom) as _,
        },
    )
}
fn union(r: &mut TextRect, q: TextRect) {
    let right = (r.x + r.width).max(q.x + q.width);
    let bottom = (r.y + r.height).max(q.y + q.height);
    r.x = r.x.min(q.x);
    r.y = r.y.min(q.y);
    r.width = right - r.x;
    r.height = bottom - r.y;
}
fn font_name(b: &dyn PdfiumLibraryBindings, font: FPDF_FONT) -> String {
    let mut buf = [0u8; 256];
    let n = unsafe { b.FPDFFont_GetBaseFontName(font, buf.as_mut_ptr().cast(), buf.len() as _) }
        as usize;
    if n == 0 || n > buf.len() {
        return String::new();
    }
    let name = String::from_utf8_lossy(&buf[..n - 1]);
    // PDF 子集随机前缀不是系统字体家族名。
    name.split_once('+')
        .filter(|(p, _)| p.len() == 6)
        .map_or(name.as_ref(), |(_, v)| v)
        .into()
}

pub(super) fn scan(page: &PdfPage<'_>, page_id: PageId) -> Result<PdfEditProbe> {
    let b = page.bindings();
    let p = b.get_handle_from_page(page);
    let space = Space::new(b, p)?;
    let text = Text::new(b, p)?;
    let mut images = vec![];
    let mut objects = HashMap::new();
    let mut managed = std::collections::HashSet::new();
    let mut boxes = BTreeMap::<u64, (PdfTextBox, BTreeMap<usize, String>, usize)>::new();
    let mut lines: Vec<ProbedTextLine> = vec![];
    // SAFETY: 所有借用对象均来自当前页；字体由文字对象持有，不能自行 Close。
    unsafe {
        for i in 0..b.FPDFPage_CountObjects(p) {
            let o = b.FPDFPage_GetObject(p, i);
            if o.is_null() {
                continue;
            }
            let kind = b.FPDFPageObj_GetType(o) as u32;
            if kind != FPDF_PAGEOBJ_TEXT && kind != FPDF_PAGEOBJ_IMAGE {
                continue;
            }
            let mut active = 0;
            if b.FPDFPageObj_GetIsActive(o, &mut active) != 0 && active == 0 {
                continue;
            }
            let (mut l, mut bot, mut r, mut t) = (0., 0., 0., 0.);
            if b.FPDFPageObj_GetBounds(o, &mut l, &mut bot, &mut r, &mut t) == 0 {
                continue;
            }
            let rect = bounds(&space, l as _, bot as _, r as _, t as _);
            if kind == FPDF_PAGEOBJ_IMAGE {
                images.push(rect);
                continue;
            }
            if header::mark(b, o).is_some() {
                managed.insert(o);
                continue;
            }
            let mut m = FS_MATRIX {
                a: 1.,
                b: 0.,
                c: 0.,
                d: 1.,
                e: 0.,
                f: 0.,
            };
            let mut pt = 0.;
            let mut color = [0, 0, 0, 255];
            let [red, green, blue, alpha] = &mut color;
            let font = b.FPDFTextObj_GetFont(o);
            let safe = b.FPDFPageObj_GetMatrix(o, &mut m) != 0
                && b.FPDFTextObj_GetFontSize(o, &mut pt) != 0
                && b.FPDFPageObj_GetFillColor(o, red, green, blue, alpha) != 0
                && color[3] > 0
                && b.FPDFTextObj_GetTextRenderMode(o) == 0
                && !font.is_null()
                && m.a * m.d - m.b * m.c > 0.;
            let mut style = PdfTextStyle {
                family: if font.is_null() {
                    String::new()
                } else {
                    font_name(b, font)
                },
                size_pt: pt * m.c.hypot(m.d),
                bold: !font.is_null() && b.FPDFFont_GetWeight(font) >= 600,
                rgba: color.map(|c| c as u8),
                align: Default::default(),
            };
            let mark = tag(b, o);
            if let Some((id, frame)) = &mark {
                let fields: Vec<f64> = frame
                    .split_whitespace()
                    .filter_map(|v| v.parse().ok())
                    .collect();
                let (frame, row, count) = if let &[x, y, u, v, a, row, n] = fields.as_slice()
                    && fields.iter().all(|v| v.is_finite())
                    && row >= 0.
                    && row < n
                    && n <= 65536.
                {
                    style.align = match a as i32 {
                        1 => PdfTextAlign::Center,
                        2 => PdfTextAlign::Right,
                        _ => PdfTextAlign::Left,
                    };
                    (
                        bounds(&space, x.min(u), y.min(v), x.max(u), y.max(v)),
                        row as usize,
                        n as usize,
                    )
                } else {
                    (rect, i as usize, 0)
                };
                let entry = boxes.entry(*id).or_insert_with(|| {
                    (
                        PdfTextBox {
                            box_id: *id,
                            page_id,
                            rect: frame,
                            text: String::new(),
                            style: style.clone(),
                        },
                        BTreeMap::new(),
                        count,
                    )
                });
                union(&mut entry.0.rect, frame);
                entry.1.insert(row, text.object(o)?);
            }
            objects.insert(
                o,
                Object {
                    index: i as usize,
                    matrix: [m.a, m.b, m.c, m.d, m.e, m.f],
                    style,
                    id: mark.map(|v| v.0),
                    safe,
                },
            );
        }
        let raw = text.raw;
        let n = b.FPDFText_CountChars(raw);
        ensure!(n >= 0, "读取字符数失败");
        let mut baseline = 0.;
        let mut angle = 0.;
        let mut space_pending = false;
        let mut owners = HashMap::<usize, usize>::new();
        for i in 0..n {
            let ch = char::from_u32(b.FPDFText_GetUnicode(raw, i))
                .unwrap_or(char::REPLACEMENT_CHARACTER);
            if ch.is_control() {
                space_pending = false;
                continue;
            }
            if b.FPDFText_IsGenerated(raw, i) == 1 {
                space_pending |= ch == ' ';
                continue;
            }
            let obj = b.FPDFText_GetTextObject(raw, i);
            // 原 TextPage 中仍有受管字形，不可再聚合成可编辑正文行。
            if managed.contains(&obj) {
                space_pending = false;
                continue;
            }
            let info = objects.get(&obj);
            let (mut l, mut r, mut bot, mut t, mut x, mut y) = (0., 0., 0., 0., 0., 0.);
            if b.FPDFText_GetCharBox(raw, i, &mut l, &mut r, &mut bot, &mut t) == 0 {
                continue;
            }
            let rect = bounds(&space, l, bot, r, t);
            let a = b.FPDFText_GetCharAngle(raw, i) as f64;
            let (sin, cos) = a.sin_cos();
            let origin = b.FPDFText_GetCharOrigin(raw, i, &mut x, &mut y) != 0;
            let base = if origin { y * cos - x * sin } else { bot };
            let vertical = (sin.abs() > cos.abs()) ^ (space.rot % 2 == 1);
            let em = info
                .map_or_else(
                    || b.FPDFText_GetFontSize(raw, i),
                    |o| f64::from(o.style.size_pt),
                )
                .abs()
                .max(1.);
            let id = info.and_then(|v| v.id);
            let merge = lines.last().is_some_and(|line| {
                let prev = line.anchor.rect;
                let gap = if vertical {
                    (rect.y - prev.y - prev.height).max(prev.y - rect.y - rect.height)
                } else {
                    (rect.x - prev.x - prev.width).max(prev.x - rect.x - rect.width)
                };
                line.anchor.box_id == id
                    && (angle - a).abs() < 0.05
                    && (base - baseline).abs() < em * 0.32
                    && gap < em * 1.6
            });
            if !merge {
                let mut anchor = ObjectAnchor::area(page_id, rect);
                if let Some(info) = info {
                    anchor.matrix = info.matrix;
                    anchor.style = info.style.clone();
                    anchor.box_id = id;
                } else {
                    anchor.style.size_pt = em as f32;
                }
                lines.push(ProbedTextLine {
                    anchor,
                    vertical,
                    editable: true,
                });
                angle = a;
                baseline = base;
            }
            let at = lines.len() - 1;
            let line = &mut lines[at];
            union(&mut line.anchor.rect, rect);
            if merge && space_pending {
                line.anchor.original.push(' ')
            }
            space_pending = false;
            line.anchor.original.push(ch);
            line.editable &= info.is_some_and(|o| o.safe)
                && b.FPDFText_HasUnicodeMapError(raw, i) == 0
                && ch != char::REPLACEMENT_CHARACTER;
            if let Some(info) = info {
                if line.anchor.object_indices.last() != Some(&info.index) {
                    line.anchor.object_indices.push(info.index);
                }
                if let Some(&other) = owners.get(&info.index)
                    && other != at
                {
                    // 一个对象跨视觉行时，删一行会误删另一行。
                    line.editable = false;
                    lines[other].editable = false;
                }
                owners.insert(info.index, at);
            }
        }
    }
    for l in &mut lines {
        l.anchor.object_indices.sort_unstable();
        l.anchor.object_indices.dedup();
    }
    let boxes = boxes
        .into_values()
        .map(|(mut bx, mut rows, n)| {
            if n == 0 {
                bx.text = rows.into_values().collect::<Vec<_>>().join("\n");
            } else {
                // Frame 来自外部文档，不按它声称的行数分配 String 数组。
                for i in 0..n {
                    if i > 0 {
                        bx.text.push('\n')
                    }
                    if let Some(line) = rows.remove(&i) {
                        bx.text.push_str(&line)
                    }
                }
            }
            bx
        })
        .collect();
    Ok(PdfEditProbe {
        page_id,
        overlay_recommended: !lines.iter().any(|l| l.editable),
        lines,
        images,
        boxes,
    })
}
