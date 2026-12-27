//! PDFium 后端。每个进程共享一个工作线程，禁止把 PDFium 句柄发送到 UI。
mod engine;
mod renderer;
mod save;
#[cfg(test)]
mod tests;
mod text;
pub use engine::{Cancelled, PdfEngine, SearchBatch, locate_pdfium};
pub use save::SaveTargetExpectation;
