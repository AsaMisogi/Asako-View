//! 统一文档协议与纯数学模型。这里不持有任何窗口、GPU 或 PDFium 句柄。
pub mod annotation;
pub mod config;
pub mod document;
pub mod storage;
pub mod tile;
pub mod viewport;

pub use document::*;
