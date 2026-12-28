//! 一个任务一个 STA，打印 DC、字体、页面与文档的寿命全在此线程内。
//! PDF 句柄仍只归 PDFium 工作线程所有，打印线程最多持有当前一页的像素。
use super::{Source, text};
use crate::{PdfEngine, tr};
use anyhow::{Context, Result, ensure};
use asakoview_core::{DocumentBackend, DocumentId, FileIssue, Raster};
use asakoview_image::{SvgDocument, edit::SourceStamp};
use std::{ops::Range, path::PathBuf};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::{
    Foundation::{ERROR_CANCELLED, ERROR_PRINT_CANCELLED, GlobalFree, HWND},
    Graphics::Gdi::*,
    Storage::Xps::{AbortDoc, DOCINFOW, EndDoc, EndPage, StartDocW, StartPage},
    UI::{Controls::Dialogs::*, WindowsAndMessaging::IsWindow},
};

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

pub(super) fn run(owner: usize, title: &str, source: Source) -> Result<bool> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let _apartment = Apartment;
    let document = Document::prepare(source)?;
    let Some((dc, pages)) = dialog(owner as HWND, &document)? else {
        return Ok(false);
    };
    dc.submit(&document, &pages, title, None)
}

enum Document {
    Pages {
        engine: PdfEngine,
        copy: DocumentId,
        count: usize,
        current: usize,
    },
    Picture(PathBuf, SourceStamp),
    Svg(Box<SvgDocument>),
    Text(String),
}
impl Drop for Document {
    fn drop(&mut self) {
        if let Self::Pages { engine, copy, .. } = self {
            // 关闭队列已接收时不必等实际析构；不能顺手关闭读者正在浏览的原句柄。
            drop(engine.close(*copy));
        }
    }
}
impl Document {
    fn prepare(source: Source) -> Result<Self> {
        Ok(match source {
            Source::Pages {
                engine,
                id,
                current,
            } => {
                let (copy, count) = engine
                    .print_copy(id)
                    .recv_blocking()?
                    .map_err(|e| {
                        if matches!(e.downcast_ref(), Some(FileIssue::PdfChanged)) {
                            anyhow::anyhow!(tr("PDF 原件已更改，请重新打开。"))
                        } else {
                            e
                        }
                    })?
                    .context(tr("此 PDF 不允许打印。"))?;
                Self::Pages {
                    engine,
                    copy,
                    count,
                    current,
                }
            }
            Source::Picture(path, displayed) => {
                // 快速预览帧尚无戳时至少核对弹窗前后；已取到原始戳则再对照画布。
                let stamp = SourceStamp::read(&path)?;
                ensure!(
                    displayed.is_none_or(|s| s == stamp),
                    tr("图片已被其他程序更改，请重新打开")
                );
                Self::Picture(path, stamp)
            }
            Source::Svg(body) => Self::Svg(Box::new(SvgDocument::read(&body)?)),
            Source::Markdown(body) => Self::Text(text::markdown(&body)?),
            Source::Text(body) => Self::Text(body),
        })
    }
}

/// 不把“应用”或“取消”当成打印。由驱动处理份数和逐份打印，避免重复送印。
fn dialog(owner: HWND, document: &Document) -> Result<Option<(Device, Vec<Range<usize>>)>> {
    if unsafe { IsWindow(owner) } == 0 {
        return Ok(None);
    }
    let (count, current) = match document {
        Document::Pages { count, current, .. } => (*count, *current),
        // 图片只有一页。文本页数依赖用户在打印对话框里选定的纸张和字体度量。
        _ => (1, 0),
    };
    let mut ranges = [PRINTPAGERANGE::default(); 16];
    let mut dlg = PRINTDLGEXW {
        lStructSize: size_of::<PRINTDLGEXW>() as u32,
        hwndOwner: owner,
        Flags: PD_RETURNDC | PD_NOSELECTION | PD_HIDEPRINTTOFILE | PD_USEDEVMODECOPIESANDCOLLATE,
        nMinPage: 1,
        nMaxPage: count.try_into()?,
        nCopies: 1,
        nStartPage: START_PAGE_GENERAL,
        ..Default::default()
    };
    if count > 1 {
        dlg.nMaxPageRanges = ranges.len() as u32;
        dlg.lpPageRanges = ranges.as_mut_ptr();
    } else {
        dlg.Flags |= PD_NOPAGENUMS | PD_NOCURRENTPAGE;
    }
    // SAFETY: 页码数组在整个同步调用中有效；返回的两个 HGLOBAL 由调用方释放，
    // 即使驱动最终取消或返回错误，也要收回已创建的 DC。
    let status = unsafe { PrintDlgExW(&mut dlg) };
    let dc = Device(dlg.hDC);
    unsafe {
        if !dlg.hDevMode.is_null() {
            GlobalFree(dlg.hDevMode);
        }
        if !dlg.hDevNames.is_null() {
            GlobalFree(dlg.hDevNames);
        }
    }
    windows::core::HRESULT(status).ok()?;
    if dlg.dwResultAction != PD_RESULT_PRINT {
        return Ok(None);
    }
    ensure!(
        !dc.0.is_null(),
        tr("无法获取打印机或纸张尺寸，请检查打印机设置。")
    );
    let chosen = ranges
        .get(..dlg.nPageRanges as usize)
        .context(tr("请选择有效的打印页码。"))?;
    Ok(Some((dc, page_ranges(dlg.Flags, count, current, chosen)?)))
}

/// Windows 页码从 1 起、两端都包含；引擎用从 0 起的半开区间。
/// 对话框给出的空范围、越界范围决不能降级为“打印全部”。
fn page_ranges(
    flags: u32,
    count: usize,
    current: usize,
    chosen: &[PRINTPAGERANGE],
) -> Result<Vec<Range<usize>>> {
    let invalid = tr("请选择有效的打印页码。");
    if flags & PD_CURRENTPAGE != 0 {
        ensure!(current < count, invalid);
        return Ok(std::iter::once(current..current + 1).collect());
    }
    if flags & PD_PAGENUMS == 0 {
        return Ok(std::iter::once(0..count).collect());
    }
    ensure!(!chosen.is_empty(), invalid);
    chosen
        .iter()
        .map(|r| {
            ensure!(
                r.nFromPage > 0 && r.nFromPage <= r.nToPage && r.nToPage as usize <= count,
                invalid
            );
            Ok((r.nFromPage as usize - 1)..r.nToPage as usize)
        })
        .collect()
}

struct Device(HDC);
impl Drop for Device {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                DeleteDC(self.0);
            }
        }
    }
}
struct Pending(HDC);
impl Drop for Pending {
    fn drop(&mut self) {
        // 已开始但没有正常结束的作业必须中止，不能把残缺页当作完整文档提交。
        unsafe {
            AbortDoc(self.0);
        }
    }
}

pub(super) struct Paper {
    pub dc: HDC,
    pub width: i32,
    pub height: i32,
    pub dpi_x: i32,
    pub dpi_y: i32,
}
impl Device {
    fn paper(&self) -> Result<Paper> {
        let cap = |i: u32| unsafe { GetDeviceCaps(self.0, i as i32) };
        let sheet = Paper {
            dc: self.0,
            width: cap(HORZRES),
            height: cap(VERTRES),
            dpi_x: cap(LOGPIXELSX),
            dpi_y: cap(LOGPIXELSY),
        };
        ensure!(
            sheet.width > 0 && sheet.height > 0 && sheet.dpi_x > 0 && sheet.dpi_y > 0,
            tr("无法获取打印机或纸张尺寸，请检查打印机设置。")
        );
        Ok(sheet)
    }

    fn submit(
        &self,
        document: &Document,
        pages: &[Range<usize>],
        title: &str,
        output: Option<&[u16]>,
    ) -> Result<bool> {
        let paper = self.paper()?;
        let title: Vec<_> = title.encode_utf16().chain([0]).collect();
        let info = DOCINFOW {
            cbSize: size_of::<DOCINFOW>() as i32,
            lpszDocName: title.as_ptr(),
            // 正常打印交由驱动自行询问输出位置；仅虚拟打印回归测试传递明确路径。
            lpszOutput: output.map_or(std::ptr::null(), |s| s.as_ptr()),
            ..Default::default()
        };
        let status = unsafe { StartDocW(self.0, &info) };
        if status <= 0 {
            let error = std::io::Error::last_os_error();
            if status == SP_USERABORT
                || matches!(
                    error.raw_os_error().map(|n| n as u32),
                    Some(ERROR_CANCELLED | ERROR_PRINT_CANCELLED)
                )
            {
                return Ok(false);
            }
            return Err(error.into());
        }
        let pending = Pending(self.0);
        match document {
            Document::Pages { engine, copy, .. } => {
                for i in pages.iter().cloned().flatten() {
                    let raster = engine
                        .print_page(*copy, i, paper.resolution())
                        .recv_blocking()??;
                    paper.draw(raster)?;
                }
            }
            Document::Picture(path, stamp) => {
                let pixels = asakoview_image::decode(path)?;
                ensure!(
                    *stamp == SourceStamp::read(path)?,
                    tr("图片已被其他程序更改，请重新打开")
                );
                paper.draw(on_white(pixels))?;
            }
            Document::Svg(tree) => {
                let (w, h) = tree.size();
                let (x, y) = paper.resolution();
                let k = (f64::from(x) / w).min(f64::from(y) / h);
                let pixels = tree.region(
                    [k as f32, 0., 0., k as f32, 0., 0.],
                    (w * k).round().max(1.) as u32,
                    (h * k).round().max(1.) as u32,
                    0,
                )?;
                paper.draw(on_white(pixels))?;
            }
            Document::Text(body) => text::draw(&paper, body)?,
        }
        check(unsafe { EndDoc(self.0) })?;
        std::mem::forget(pending);
        Ok(true)
    }
}

pub(super) fn check(ok: i32) -> Result<()> {
    ensure!(ok > 0, std::io::Error::last_os_error());
    Ok(())
}

impl Paper {
    /// 按纸张实际长宽求 300 DPI 上限；大幅面再限制最长边 4096，单页至多 64 MiB。
    /// 不能直接拿打印机 1200/2400 DPI 的设备像素申请整页位图。
    fn resolution(&self) -> (u32, u32) {
        let w = f64::from(self.width) / f64::from(self.dpi_x);
        let h = f64::from(self.height) / f64::from(self.dpi_y);
        let dpi = f64::from(self.dpi_x.min(self.dpi_y).min(300)).min(4096. / w.max(h));
        (
            (w * dpi).round().max(1.) as u32,
            (h * dpi).round().max(1.) as u32,
        )
    }
    fn fit(&self, w: i32, h: i32) -> (i32, i32, i32, i32) {
        // 两轴 DPI 不一定相同，按物理长度等比缩放后再回到设备坐标。
        let w = f64::from(w) * f64::from(self.dpi_x);
        let h = f64::from(h) * f64::from(self.dpi_y);
        let k = (f64::from(self.width) / w).min(f64::from(self.height) / h);
        let dw = (w * k).round().max(1.) as i32;
        let dh = (h * k).round().max(1.) as i32;
        ((self.width - dw) / 2, (self.height - dh) / 2, dw, dh)
    }
    pub fn begin(&self) -> Result<()> {
        check(unsafe { StartPage(self.dc) })
    }
    pub fn end(&self) -> Result<()> {
        check(unsafe { EndPage(self.dc) })
    }
    fn draw(&self, raster: Raster) -> Result<()> {
        let (w, h) = (i32::try_from(raster.width)?, i32::try_from(raster.height)?);
        ensure!(
            w > 0 && h > 0 && raster.bgra.len() == w as usize * h as usize * 4,
            tr("图像数据不完整")
        );
        let (x, y, dw, dh) = self.fit(w, h);
        // 32 位 BI_RGB + 负高度即逐行向下的 BGRX，PDFium 结果可直接使用。
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        self.begin()?;
        unsafe {
            if SetStretchBltMode(self.dc, HALFTONE) != 0 {
                SetBrushOrgEx(self.dc, 0, 0, std::ptr::null_mut());
            }
            check(StretchDIBits(
                self.dc,
                x,
                y,
                dw,
                dh,
                0,
                0,
                w,
                h,
                raster.bgra.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            ))?;
        }
        self.end()
    }
}

/// 直通 RGBA 在纸张白底上合成并交换红蓝。原位处理，不复制大图片。
fn on_white(pixels: image::RgbaImage) -> Raster {
    let (width, height) = pixels.dimensions();
    let mut bgra = pixels.into_raw();
    for pixel in bgra.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = *pixel;
        let blend = |c: u8| 255 - ((u16::from(255 - c) * u16::from(a) + 127) / 255) as u8;
        *pixel = [blend(b), blend(g), blend(r), 255];
    }
    Raster {
        width,
        height,
        bgra,
    }
}

#[cfg(test)]
mod tests;
