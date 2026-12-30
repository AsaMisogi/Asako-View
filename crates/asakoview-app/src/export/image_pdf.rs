//! 只写图像 XObject 的 PDF。流直接落盘，常驻的只有交叉引用表和本页的绘制指令。
use super::*;
use std::{fmt::Write as _, io::Seek};
struct Writer {
    file: BufWriter<File>,
    offsets: Vec<u64>,
    kids: String,
    count: usize,
}
impl Writer {
    fn start(&mut self) -> Result<usize> {
        let id = self.offsets.len() + 1;
        self.offsets.push(self.file.stream_position()?);
        writeln!(self.file, "{id} 0 obj")?;
        Ok(id)
    }
    fn object(&mut self, body: &str) -> Result<usize> {
        let id = self.start()?;
        writeln!(self.file, "{body}\nendobj")?;
        Ok(id)
    }
    fn stream(&mut self, attrs: &str, bytes: &[u8]) -> Result<usize> {
        let id = self.start()?;
        writeln!(self.file, "<< {attrs} /Length {} >>\nstream", bytes.len())?;
        self.file.write_all(bytes)?;
        writeln!(self.file, "\nendstream\nendobj")?;
        Ok(id)
    }
    fn image(&mut self, mut img: RgbaImage, o: &Options) -> Result<usize> {
        use image::{DynamicImage, ExtendedColorType, codecs::jpeg::JpegEncoder};
        let (w, h) = img.dimensions();
        raster::matte(&mut img, o.bg());
        let img = DynamicImage::ImageRgba8(img);
        let (data, space, kind) = if o.gray {
            (
                img.into_luma8().into_raw(),
                "DeviceGray",
                ExtendedColorType::L8,
            )
        } else {
            (
                img.into_rgb8().into_raw(),
                "DeviceRGB",
                ExtendedColorType::Rgb8,
            )
        };
        let mut packed = Vec::new();
        let filter = if o.jpeg {
            ensure!(w.max(h) <= 65535, tr("图片过大，请降低分辨率或逐页输出"));
            JpegEncoder::new_with_quality(&mut packed, o.quality).encode(&data, w, h, kind)?;
            "DCTDecode"
        } else {
            let mut z = flate2::write::ZlibEncoder::new(&mut packed, flate2::Compression::fast());
            z.write_all(&data)?;
            z.finish()?;
            "FlateDecode"
        };
        self.stream(&format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /{space} /BitsPerComponent 8 /Filter /{filter}"),&packed)
    }
    fn page(&mut self, w: f64, h: f64, resources: &str, ops: &str) -> Result<()> {
        let stream = self.stream("", ops.as_bytes())?;
        let page=self.object(&format!("<< /Type /Page /Parent 1 0 R /MediaBox [0 0 {w:.5} {h:.5}] /Resources << /XObject << {resources} >> >> /Contents {stream} 0 R >>"))?;
        write!(self.kids, "{page} 0 R ")?;
        self.count += 1;
        Ok(())
    }
    fn finish(mut self) -> Result<()> {
        self.offsets[0] = self.file.stream_position()?;
        writeln!(
            self.file,
            "1 0 obj\n<< /Type /Pages /Count {} /Kids [{}] >>\nendobj",
            self.count, self.kids
        )?;
        let root = self.object("<< /Type /Catalog /Pages 1 0 R >>")?;
        let pos = self.file.stream_position()?;
        ensure!(pos < 10_000_000_000, tr("输出文件过大，请分段导出"));
        let size = self.offsets.len() + 1;
        writeln!(self.file, "xref\n0 {size}\n0000000000 65535 f ")?;
        for offset in self.offsets {
            writeln!(self.file, "{offset:010} 00000 n ")?;
        }
        writeln!(
            self.file,
            "trailer\n<< /Root {root} 0 R /Size {size} >>\nstartxref\n{pos}\n%%EOF"
        )?;
        self.file.flush()?;
        Ok(())
    }
}
pub fn write(j: &Job, pages: &mut Pages, ids: &[usize]) -> Result<()> {
    let o = j.o;
    let mut pdf = Writer {
        file: BufWriter::new(File::create_new(&j.file)?),
        offsets: vec![0],
        kids: String::new(),
        count: 0,
    };
    pdf.file.write_all(b"%PDF-1.7\n%\xD0\xD4\xC5\xD8\n")?;
    let p = o.paper();
    for (at, &i) in ids.iter().enumerate() {
        j.progress.page(at + 1, ids.len())?;
        let mut photo = None;
        let (w, h) = match pages {
            Pages::Pdf(f) | Pages::Flow(f) => {
                let size = f.s.pages[i].size();
                (size.width, size.height)
            }
            Pages::Photo(f) => {
                let img = f.image(i, j.progress)?;
                let pt = 72. / o.dpi as f64;
                let size = (img.width() as f64 * pt, img.height() as f64 * pt);
                photo = Some(img);
                size
            }
        };
        let (pw, ph, m) = if o.paper == 0 || matches!(pages, Pages::Flow(_)) {
            (w, h, 0.)
        } else {
            (p.width as f64, p.height as f64, p.margin as f64)
        };
        let ratio = ((pw - 2. * m) / w).min((ph - 2. * m) / h);
        ensure!(ratio > 0., tr("纸张边距或字号无效"));
        let (dw, dh) = (w * ratio, h * ratio);
        let (x, y) = ((pw - dw) / 2., (ph - dh) / 2.);
        let mut ops = String::new();
        let mut res = String::new();
        let scale = o.dpi as f64 / 72. * ratio;
        let height = (h * scale).round().max(1.) as u32;
        let mut draw = |row: u32, img: RgbaImage| -> Result<()> {
            let end = row + img.height();
            let top = y + dh * (1. - row as f64 / height as f64);
            let bottom = y + dh * (1. - end as f64 / height as f64);
            let id = pdf.image(img, o)?;
            write!(res, "/I{id} {id} 0 R ")?;
            writeln!(
                ops,
                "q {dw:.6} 0 0 {:.6} {x:.6} {bottom:.6} cm /I{id} Do Q",
                top - bottom
            )?;
            Ok(())
        };
        if let Some(img) = photo {
            let (tw, th) = raster::dimensions(w, h, scale)?;
            let img = if img.dimensions() == (tw, th) {
                img
            } else {
                image::imageops::resize(&img, tw, th, image::imageops::FilterType::Lanczos3)
            };
            draw(0, img)?;
        } else if let Pages::Pdf(f) | Pages::Flow(f) = pages {
            let width = (w * scale).round().max(1.) as u32;
            ensure!(
                width.max(height) <= 100000,
                tr("图片过大，请降低分辨率或逐页输出")
            );
            raster::bands(f, i, j, scale, width, height, draw)?;
        }
        pdf.page(pw, ph, &res, &ops)?;
    }
    pdf.finish()
}
