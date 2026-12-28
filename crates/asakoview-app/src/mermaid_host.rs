//! 懒加载的离线排版器。媒体线程只交付不可变源码和颜色，GPUI 不接触浏览器，
//! COM 对象也不跨线程。JS 结果和外部图片走不同入口：前者绝不解析外部子资源。
use asakoview_text::render_svg::{DiagramSvg, RenderError, check_diagram};

#[cfg(windows)]
mod sta;
#[cfg(all(test, windows))]
mod tests;

pub(crate) fn render_mermaid(
    source: &str,
    dark: bool,
    palette: [u32; 9],
    on_paper: bool,
) -> Result<DiagramSvg, RenderError> {
    check_diagram(source)?;
    #[cfg(windows)]
    {
        // 只发送 JSON 数据；绝不把文档拼入 HTML、JS 或 URL。
        let rgb = |n: u32| format!("#{:06x}", n & 0xffffff);
        // 与 Theme / Source 使用同一顺序；分组、注释和边线也随实际色板变化。
        let [
            canvas,
            chrome,
            surface,
            elevated,
            line,
            ink,
            muted,
            accent,
            node,
        ] = palette.map(rgb);
        let request = serde_json::json!({
            // 只由宿主决定是否使用放大版标签，文档自身不能覆盖此开关。
            "source": source, "dark": dark, "onPaper": on_paper,
            "canvas":canvas,"chrome":chrome,"surface":surface,"elevated":elevated,"line":line,
            "ink":ink,"muted":muted,"accent":accent,"node":node
        });
        let svg =
            sta::render(request.to_string()).map_err(|e| RenderError::Diagram(e.to_string()))?;
        // from_svg 以 static_svg 解析的同一棵树取尺寸，通过前不能进入媒体缓存。
        DiagramSvg::from_svg(svg)
    }
    #[cfg(not(windows))]
    {
        let _ = (dark, palette, on_paper);
        Err(RenderError::Unsupported(
            "图表排版需要 Windows WebView2 运行时",
        ))
    }
}
