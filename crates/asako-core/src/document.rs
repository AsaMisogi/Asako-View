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

#[derive(Debug, Clone, Copy, PartialEq)]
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
