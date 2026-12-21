//! 页序号、字符序号从 0 开始。所有页内坐标以显示页左上为原点，向右、向下为正。
//! 后端负责消化源文件自带的旋转和裁切；用户旋转是视图变换，不改动标注原始坐标。
use crate::tile::{Priority, RasterKey, ViewportGen};
use std::{ops::Range, path::PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DocumentId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentKind {
    Pdf,
    Markdown,
    Image,
    Ebook,
    Text,
}

/// 1 倍时的逻辑尺寸（PDF 每点对应一个逻辑像素）。设备缩放只在光栅化边界参与。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageMetrics {
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone)]
pub struct OutlineItem {
    pub title: String,
    /// 纯分组或外部链接没有本地目标，不能假装它们指向第一页。
    pub page: Option<usize>,
    /// 深度优先的扁平表示，侧栏虚拟列表可直接按层级缩进。
    pub depth: usize,
}

#[derive(Debug, Clone)]
pub struct DocumentMetadata {
    pub id: DocumentId,
    pub path: PathBuf,
    pub kind: DocumentKind,
    pub title: Option<String>,
    pub author: Option<String>,
    pub pages: Vec<PageMetrics>,
    pub outline: Vec<OutlineItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TextRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone)]
pub struct CharBox {
    pub ch: char,
    /// 换行等合成字符仍占一个序号，但没有可命中的字框。
    pub bounds: Option<TextRect>,
}

#[derive(Debug, Clone)]
pub struct PageText {
    pub chars: Vec<CharBox>,
}
impl PageText {
    /// 逐字紧框适合命中测试，却不适合直接涂底色。把同一行且水平相邻的字、空格和
    /// 标点归到共同的行高；换行、跨栏、明显反向折返都断开。始终在原页坐标上聚合。
    pub fn ribbons(&self, range: Range<usize>) -> Vec<TextRect> {
        let mut lines: Vec<TextRect> = vec![];
        let mut new_line = true;
        for c in self.chars.get(range).unwrap_or_default() {
            if matches!(c.ch, '\r' | '\n') {
                new_line = true;
                continue;
            }
            let Some(b) = c.bounds else { continue };
            if b.width <= 0. || b.height <= 0. {
                continue;
            }
            if !new_line && let Some(row) = lines.last_mut() {
                let em = row.height.max(b.height).max(row.width.min(b.width));
                let overlap = (row.y + row.height).min(b.y + b.height) - row.y.max(b.y);
                let gap = (b.x - row.x - row.width).max(row.x - b.x - b.width);
                if overlap >= -0.12 * em && gap <= 1.25 * em {
                    let right = (row.x + row.width).max(b.x + b.width);
                    let bottom = (row.y + row.height).max(b.y + b.height);
                    row.x = row.x.min(b.x);
                    row.y = row.y.min(b.y);
                    row.width = right - row.x;
                    row.height = bottom - row.y;
                    continue;
                }
            }
            lines.push(b);
            new_line = false;
        }
        for r in &mut lines {
            let pad = r.height * 0.07;
            r.y -= pad;
            r.height += pad * 2.;
        }
        lines
    }
    /// 左闭右开，按字符而不是 UTF-8 字节切片；反向拖选由调用者交换首尾。
    pub fn selection(&self, range: Range<usize>) -> Option<String> {
        Some(self.chars.get(range)?.iter().map(|c| c.ch).collect())
    }
    pub fn text(&self) -> String {
        self.chars.iter().map(|c| c.ch).collect()
    }
}

#[derive(Debug, Clone)]
pub struct SearchMatch {
    pub page: usize,
    /// 同一处跨行命中可能包含多个矩形。
    pub rects: Vec<TextRect>,
}

/// 宽高单位是物理像素。紧密排列、从上至下、每像素 B G R A 四字节。
#[derive(Debug)]
pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// 一次请求只回传一个结果。GPUI 使用 recv().await，命令行基准用 recv_blocking()。
pub type Reply<T> = async_channel::Receiver<anyhow::Result<T>>;

/// 由应用持有后端，窗口仅传文档 ID。换窗口无需重开文件；关闭最后一个引用时调用 close。
pub trait DocumentBackend: Send + Sync {
    fn open(&self, path: PathBuf) -> Reply<DocumentMetadata>;
    fn close(&self, id: DocumentId) -> Reply<()>;
    fn render(
        &self,
        key: RasterKey,
        priority: Priority,
        viewport_gen: ViewportGen,
    ) -> Reply<Raster>;
    fn page_text(&self, id: DocumentId, page: usize) -> Reply<PageText>;
    fn search(&self, id: DocumentId, query: String) -> Reply<Vec<SearchMatch>>;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chinese_punctuation_joins_line_without_crossing_columns() {
        let glyph = |ch, x, y, height| CharBox {
            ch,
            bounds: Some(TextRect {
                x,
                y,
                width: 9.,
                height,
            }),
        };
        let text = PageText {
            chars: vec![
                glyph('戏', 1., 1., 10.),
                glyph('剧', 12., 1., 10.),
                glyph('。', 24., 9., 2.),
                glyph('另', 55., 1., 10.),
                glyph('行', 1., 19., 10.),
            ],
        };
        let rows = text.ribbons(0..5);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].width, 32.);
        assert!(rows[0].height > 10.);
    }
}
