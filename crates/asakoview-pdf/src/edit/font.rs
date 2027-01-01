//! 字体索引首次真正写字才初始化。索引只存文件信息；按需映射字面，绝不跨文档复用 FPDF_FONT。
use super::*;
use fontdb::{Database, ID, Style};
use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write,
    sync::OnceLock,
};
use ttf_parser::{Face, Permissions};

fn database() -> &'static Database {
    static DB: OnceLock<Database> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = Database::new();
        db.load_system_fonts();
        db
    })
}
pub(super) struct Fonts<'a> {
    b: &'a dyn PdfiumLibraryBindings,
    doc: FPDF_DOCUMENT,
    entries: Vec<(ID, Loaded)>,
    coverage: std::collections::BTreeSet<char>,
    /// 页码每页不同，字面候选却相同。缓存候选和已加载字面的单位宽度，不按每个槽枚举系统字体。
    candidates: HashMap<(String, bool), Vec<ID>>,
    widths: HashMap<(ID, char), f64>,
}
pub(super) struct Loaded {
    pub handle: FPDF_FONT,
    codes: Option<HashMap<char, u32>>,
}
impl Drop for Fonts<'_> {
    fn drop(&mut self) {
        for (_, font) in &self.entries {
            unsafe { self.b.FPDFFont_Close(font.handle) }
        }
    }
}
impl Loaded {
    pub fn set(&self, b: &dyn PdfiumLibraryBindings, o: FPDF_PAGEOBJECT, text: &str) -> Result<()> {
        let ok = if let Some(map) = &self.codes {
            let codes = text.chars().map(|c| map[&c]).collect::<Vec<_>>();
            unsafe { b.FPDFText_SetCharcodes(o, codes.as_ptr(), codes.len() as _) }
        } else {
            unsafe { b.FPDFText_SetText_str(o, text) }
        };
        ensure!(ok != 0, "文本对象写入失败");
        Ok(())
    }
}

impl<'a> Fonts<'a> {
    pub fn new<'s>(
        b: &'a dyn PdfiumLibraryBindings,
        doc: FPDF_DOCUMENT,
        changes: impl Iterator<Item = &'s PageChanges>,
        extra: impl IntoIterator<Item = char>,
    ) -> Self {
        // PDFium 保存时可能合并同名字体资源。若逐行从 CID 1 重新编号，第二行会套上
        // 第一行的 ToUnicode。整笔事务预收集唯一字符，使每个字面只加载一份 CID 字体。
        let coverage = changes
            .flat_map(|c| {
                c.boxes
                    .iter()
                    .map(|bx| &bx.text)
                    .chain(c.replacements.iter().map(|r| &r.text))
            })
            .flat_map(|t| t.chars())
            .chain(extra)
            .filter(|c| !c.is_control())
            .collect();
        Self {
            b,
            doc,
            entries: vec![],
            coverage,
            candidates: Default::default(),
            widths: Default::default(),
        }
    }
    /// 一行只使用能覆盖全行的真字面。缺字或禁止嵌入时换候选；绝不生成 .notdef 方框。
    pub fn line(&mut self, style: &PdfTextStyle, text: &str) -> Result<(&Loaded, f64)> {
        let db = database();
        let wanted = style.family.trim();
        let key = (wanted.to_string(), style.bold);
        let candidates = self
            .candidates
            .entry(key)
            .or_insert_with(|| {
                let mut candidates = vec![];
                for f in db.faces() {
                    if f.style != Style::Normal || (f.weight.0 >= 600) != style.bold {
                        continue;
                    }
                    let named = |name: &str| {
                        f.post_script_name.eq_ignore_ascii_case(name)
                            || f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(name))
                    };
                    let Some(rank) = [
                        wanted,
                        "Microsoft YaHei",
                        "SimSun",
                        "SimHei",
                        "LXGW WenKai GB",
                        "Arial",
                        "Noto Sans CJK SC",
                        "Noto Sans SC",
                        "DejaVu Sans",
                    ]
                    .iter()
                    .position(|v| named(v)) else {
                        continue;
                    };
                    candidates.push((
                        rank,
                        f.weight.0.abs_diff(if style.bold { 700 } else { 400 }),
                        f.id,
                    ));
                }
                candidates.sort_by_key(|v| (v.0, v.1));
                candidates.into_iter().map(|(_, _, id)| id).collect()
            })
            .clone();
        for &id in &candidates {
            if let Some(at) = self.entries.iter().position(|(key, _)| *key == id)
                && let Some(w) = text
                    .chars()
                    .map(|ch| self.widths.get(&(id, ch)).copied())
                    .sum::<Option<f64>>()
            {
                return Ok((&self.entries[at].1, w * f64::from(style.size_pt)));
            }
            let Some(Some((index, advance))) = db.with_face_data(id, |data, index| {
                let face = Face::parse(data, index).ok()?;
                if !face.is_outline_embedding_allowed()
                    || !face.is_subsetting_allowed()
                    || matches!(
                        face.permissions(),
                        Some(Permissions::Restricted | Permissions::PreviewAndPrint)
                    )
                {
                    return None;
                }
                let mut width = 0f64;
                for ch in text.chars() {
                    let gid = face.glyph_index(ch)?;
                    if gid.0 == 0 {
                        return None;
                    }
                    let advance = f64::from(face.glyph_hor_advance(gid)?);
                    self.widths
                        .insert((id, ch), advance / f64::from(face.units_per_em()));
                    width += advance;
                }
                width *= f64::from(style.size_pt) / f64::from(face.units_per_em());
                if let Some(i) = self.entries.iter().position(|(key, f)| {
                    *key == id
                        && f.codes
                            .as_ref()
                            .is_none_or(|m| text.chars().all(|c| m.contains_key(&c)))
                }) {
                    return Some((i, width));
                }
                let loaded = if data.starts_with(b"ttcf")
                    || self.coverage.last().is_some_and(|c| c.len_utf16() == 2)
                {
                    if face.tables().glyf.is_none() {
                        return None;
                    }
                    self.cid(data, index, &face)?
                } else {
                    // FPDF_FONT_TRUETYPE=2，CID=1；保存时由 PDFium 自动取使用过的字形。
                    let handle = unsafe {
                        self.b.FPDFText_LoadFont(
                            self.doc,
                            data.as_ptr(),
                            data.len().try_into().ok()?,
                            2,
                            1,
                        )
                    };
                    if handle.is_null() {
                        return None;
                    }
                    Loaded {
                        handle,
                        codes: None,
                    }
                };
                let i = self.entries.len();
                self.entries.push((id, loaded));
                Some((i, width))
            }) else {
                continue;
            };
            return Ok((&self.entries[index].1, advance));
        }
        // 只在失败路径区分「具体缺哪个字」与「有单字但没有可嵌入的整行字面」。
        let missing = text
            .chars()
            .filter(|&ch| {
                !candidates.iter().any(|&id| {
                    db.with_face_data(id, |data, index| {
                        Face::parse(data, index)
                            .ok()
                            .and_then(|f| f.glyph_index(ch))
                            .is_some_and(|g| g.0 != 0)
                    })
                    .unwrap_or(false)
                })
            })
            .collect::<std::collections::BTreeSet<_>>();
        if !missing.is_empty() {
            let list = missing
                .iter()
                .map(|c| format!("‘{c}’ U+{:04X}", *c as u32))
                .collect::<Vec<_>>()
                .join(", ");
            anyhow::bail!("字体缺字：{list}")
        }
        anyhow::bail!(
            "找不到覆盖全部字符且允许子集嵌入的{}字体：{}",
            if style.bold { "粗体" } else { "常规" },
            wanted
        )
    }
    /// TTC 不能把整个集合当作单个 TTF。显式生成稠密 CID，Unicode 与 GID 各有一张映射，
    /// 因此即使两个码位共用同一轮廓，复制出来的仍是各自的原字符。
    fn cid(&self, data: &[u8], index: u32, face: &Face<'_>) -> Option<Loaded> {
        let mut remap = subsetter::GlyphRemapper::new();
        let mut chars = BTreeMap::new();
        for &ch in &self.coverage {
            if let Some(g) = face.glyph_index(ch) {
                chars.insert(ch, remap.remap(g.0));
            }
        }
        if chars.len() > 65534 {
            return None;
        }
        let subset = subsetter::subset(data, index, &remap).ok()?;
        let mut map = vec![0u8; 2];
        let mut codes = HashMap::new();
        let mut cmap = String::from(
            "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Asako-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
        );
        let len = chars.len();
        for (i, (ch, gid)) in chars.into_iter().enumerate() {
            if i % 100 == 0 {
                writeln!(cmap, "{} beginbfchar", (len - i).min(100)).ok()?
            }
            codes.insert(ch, (i + 1) as u32);
            map.extend(gid.to_be_bytes());
            write!(cmap, "<{:04X}> <", i + 1).ok()?;
            for u in ch.encode_utf16(&mut [0; 2]) {
                write!(cmap, "{u:04X}").ok()?
            }
            cmap.push_str(">\n");
            if i % 100 == 99 || i + 1 == len {
                cmap.push_str("endbfchar\n")
            }
        }
        cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
        // SAFETY: 此 API 同步复制三个缓冲区，不会持有 Rust 局部变量。
        let handle = unsafe {
            self.b.FPDFText_LoadCidType2Font(
                self.doc,
                subset.as_ptr(),
                subset.len().try_into().ok()?,
                &cmap,
                map.as_ptr(),
                map.len().try_into().ok()?,
            )
        };
        (!handle.is_null()).then_some(Loaded {
            handle,
            codes: Some(codes),
        })
    }
}
