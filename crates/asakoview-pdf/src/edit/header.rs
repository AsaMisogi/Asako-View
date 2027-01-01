//! 仅凭内容标记认领真字对象。不得依靠位置、相似文字或普通文本框 ID 猜测。
//! 句柄限当前页；跨线程和事务边界只传有界、可独立校验的数据。
use super::*;
pub(super) const TAG: &str = "AsakoHeaderFooter";

pub(super) fn mark(
    b: &dyn PdfiumLibraryBindings,
    o: FPDF_PAGEOBJECT,
) -> Option<FPDF_PAGEOBJECTMARK> {
    // SAFETY: 调用者从活动页取得非空对象；名称缓冲区以字节计。
    unsafe {
        for j in 0..b.FPDFPageObj_CountMarks(o) {
            let m = b.FPDFPageObj_GetMark(o, j as _);
            let mut buf = [0u16; 32];
            let mut n = 0;
            if !m.is_null()
                && b.FPDFPageObjMark_GetName(m, buf.as_mut_ptr(), 64, &mut n) != 0
                && n <= 64
                && buf[..n as usize / 2]
                    .iter()
                    .copied()
                    .take_while(|v| *v != 0)
                    .eq(TAG.encode_utf16())
            {
                return Some(m);
            }
        }
    }
    None
}

fn read(b: &dyn PdfiumLibraryBindings, m: FPDF_PAGEOBJECTMARK) -> Result<HeaderStamp> {
    // SAFETY: 先查长度并设上限，第二次读取必须返回相同的偶数字节数。
    unsafe {
        let mut n = 0;
        b.FPDFPageObjMark_GetParamStringValue(m, "Rule", std::ptr::null_mut(), 0, &mut n);
        ensure!(
            (2..=131074).contains(&n) && n % 2 == 0,
            "页眉和页脚标记长度无效"
        );
        let mut buf = vec![0u16; n as usize / 2];
        let mut actual = 0;
        ensure!(
            b.FPDFPageObjMark_GetParamStringValue(m, "Rule", buf.as_mut_ptr(), n, &mut actual) != 0
                && n == actual,
            "页眉和页脚标记不可读"
        );
        HeaderStamp::decode(&String::from_utf16(buf.strip_suffix(&[0]).unwrap_or(&buf))?)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Item {
    pub index: usize,
    pub stamp: HeaderStamp,
    pub matrix: [f32; 6],
    pub rgba: [u8; 4],
    pub text: String,
}
/// 未命中标记时不创建 TextPage，后台发现只读取顶层对象和参数。
pub(crate) fn scan(b: &dyn PdfiumLibraryBindings, p: FPDF_PAGE, verify: bool) -> Result<Vec<Item>> {
    let mut out = vec![];
    let mut text = None;
    // SAFETY: 循环中不修改页面，TextPage 在返回前释放。
    unsafe {
        let n = b.FPDFPage_CountObjects(p);
        ensure!(n >= 0, "无法读取页面对象");
        for i in 0..n {
            let o = b.FPDFPage_GetObject(p, i);
            if o.is_null() || b.FPDFPageObj_GetType(o) as u32 != FPDF_PAGEOBJ_TEXT {
                continue;
            }
            let Some(m) = mark(b, o) else { continue };
            let stamp = read(b, m)?;
            let mut mat = FS_MATRIX {
                a: 0.,
                b: 0.,
                c: 0.,
                d: 0.,
                e: 0.,
                f: 0.,
            };
            let mut rgba = [0; 4];
            let [r, g, blue, a] = &mut rgba;
            ensure!(
                b.FPDFPageObj_GetMatrix(o, &mut mat) != 0
                    && b.FPDFPageObj_GetFillColor(o, r, g, blue, a) != 0,
                "读取页眉或页脚位置、颜色失败"
            );
            let value = if verify {
                if text.is_none() {
                    text = Some(probe::Text::new(b, p)?)
                }
                text.as_ref().unwrap().literal(o)?
            } else {
                String::new()
            };
            out.push(Item {
                index: i as _,
                stamp,
                matrix: [mat.a, mat.b, mat.c, mat.d, mat.e, mat.f],
                rgba: rgba.map(|v| v as u8),
                text: value,
            });
        }
    }
    Ok(out)
}
pub(crate) fn verify(expected: &[Item], actual: &[Item]) -> Result<()> {
    ensure!(expected.len() == actual.len(), "页眉和页脚数量不一致");
    for (e, a) in expected.iter().zip(actual) {
        ensure!(
            e.stamp == a.stamp
                && e.text == a.text
                && e.index == a.index
                && e.matrix
                    .iter()
                    .zip(a.matrix)
                    .all(|(x, y)| (x - y).abs() < 0.02)
                && e.rgba.iter().zip(a.rgba).all(|(x, y)| x.abs_diff(y) <= 1),
            "页眉和页脚槽位 {} 标记、文字、颜色或位置不一致",
            e.stamp.slot + 1
        )
    }
    Ok(())
}

/// 单页计划的序号、页数属于完整输出，不从临时单页 PDF 推算。
#[derive(Clone, Copy)]
pub(super) struct Plan<'a> {
    pub mode: &'a HeaderFooter,
    pub i: usize,
    pub n: usize,
    pub size: PageMetrics,
}
impl<'a> Plan<'a> {
    pub fn content(self) -> Option<(&'a HeaderFooterSpec, HeaderNumber)> {
        let r = self.mode.rule()?;
        Some((r, r.number(self.i, self.n)?))
    }
    pub fn chars(self) -> Result<std::collections::BTreeSet<char>> {
        let mut chars = std::collections::BTreeSet::new();
        if let Some((r, num)) = self.content() {
            for t in &r.slots {
                chars.extend(r.expand(t, num)?.chars());
            }
        }
        Ok(chars)
    }
}

/// 扫描时只保留一份规则与每张参与页的编号事实，不能假定第一页一定带标记。
#[derive(Default)]
pub(crate) struct Inventory {
    rule: Option<HeaderFooterSpec>,
    members: BTreeMap<usize, HeaderNumber>,
    fixed: bool,
}
impl Inventory {
    pub fn add(&mut self, page: &PdfPage<'_>, i: usize) -> Result<()> {
        let b = page.bindings();
        let mut slots = std::collections::BTreeSet::new();
        for item in scan(b, b.get_handle_from_page(page), false)? {
            let stamp = item.stamp;
            ensure!(
                slots.insert(stamp.slot) && self.rule.as_ref().is_none_or(|r| *r == stamp.rule),
                "存在多套页眉和页脚规则，不能自动合并"
            );
            self.fixed |= stamp.fixed;
            self.rule.get_or_insert(stamp.rule);
            ensure!(
                self.members
                    .insert(i, stamp.number)
                    .is_none_or(|old| old == stamp.number),
                "同页编号不一致"
            );
        }
        Ok(())
    }
    pub fn finish(self, n: usize) -> Result<Option<HeaderFooterSpec>> {
        let Some(mut rule) = self.rule else {
            return Ok(None);
        };
        // 其他软件拆分或导入后原范围不再成立，按实际成员重建范围，保留所见编号。
        if self.fixed || (0..n).any(|i| rule.number(i, n).as_ref() != self.members.get(&i)) {
            rule.ranges.clear();
            rule.skip_first = false;
            for &i in self.members.keys() {
                push_member(&mut rule.ranges, i);
            }
            if self.members.len() == n {
                rule.ranges.clear()
            }
            rule.fixed = self.members.into();
        }
        rule.validate(n)?;
        Ok(Some(rule))
    }
}
