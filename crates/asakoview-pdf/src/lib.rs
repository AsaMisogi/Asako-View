//! PDFium 后端。每个进程共享一个工作线程，禁止把 PDFium 句柄发送到 UI。
mod edit;
mod engine;
mod links;
mod renderer;
mod save;
#[cfg(test)]
mod tests;
mod text;
pub use edit::Restriction;
pub use edit::export::{Part as PagePart, Request as PageRequest, blocks::Block as PageBlock};
pub use engine::ExportSource;
pub use engine::{Cancelled, PdfEngine, SearchBatch, locate_pdfium};
pub use links::{LinkLocation, NativeLinks};
pub use save::SaveTargetExpectation;
pub use text::PositionBatch;
