//! 真实引擎端到端：不以 SVG 字符串非空代替字形、文字和光栅验证。
use asakoview_image::render_svg_bytes;
use asakoview_text::render_svg::*;
use std::time::Instant;

fn pixels(name: &str, svg: &str, w: f32, h: f32) -> usize {
    assert!(w.is_finite() && w > 0. && h.is_finite() && h > 0.);
    let (w, h) = (w.ceil() as u32, h.ceil() as u32);
    let image = render_svg_bytes(svg.as_bytes(), w, h, 4_194_304).unwrap_or_else(|e| {
        panic!(
            "{name}: {e}\n{}",
            &svg[..svg.floor_char_boundary(700.min(svg.len()))]
        )
    });
    let visible = image
        .bgra
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[3] > 0)
        .count();
    assert!(visible > 5, "{name}: 无像素");
    visible
}
#[test]
fn math() {
    for (i, tex) in [
        r"\frac{1}{2}",
        r"\sqrt[n]{x}",
        r"\sum_{i=1}^n i",
        r"\int_0^1 x\,dx",
        r"\begin{pmatrix}1&2\\3&4\end{pmatrix}",
        r"\begin{aligned}a&=b+c\\d&=e\end{aligned}",
        r"f(x)=\begin{cases}x&x>0\\0&x\leq 0\end{cases}",
        r"\alpha_i^2+\beta",
        r"\text{速度}",
        r"x+{\color{red}y}",
        r"\href{file:x}{x} + \url{https://example.org}",
        r"\def\square#1{#1^2}\square{x}",
    ]
    .into_iter()
    .enumerate()
    {
        let start = Instant::now();
        let f = render_math(tex, i != 7, 0x234567, 48.).unwrap_or_else(|e| panic!("{tex}: {e}"));
        assert!(
            f.height_em > 0.
                && f.depth_em >= 0.
                && f.svg.contains("<path")
                && !f.svg.contains("<text")
        );
        let visible = pixels(
            &format!("math{i}"),
            &f.svg,
            f.width_em * 48.,
            (f.height_em + f.depth_em) * 48.,
        );
        eprintln!(
            "{tex}: {:?}, {} px, {:?}",
            start.elapsed(),
            visible,
            (f.width_em, f.height_em, f.depth_em)
        );
        if i == 9 {
            assert!(f.svg.contains("rgb(255,0,0)") && f.svg.contains("rgb(35,69,103)"));
        }
    }
}
#[test]
fn diagrams() {
    let mut failures = vec![];
    for source in [
        "flowchart LR\nA[https://example.org] --- B[style]\nclassDef red fill:red\nstyle A fill:#ccc\nlinkStyle 0 stroke:blue\nclick A \"https://example.org/link\"",
        "flowchart LR\n A[开始] -->|确认| B{完成吗}\n B --> C[结束]",
        "sequenceDiagram\n participant A as 读者\n participant B as 书库\n A->>B: 查询\n B-->>A: 返回图书",
        "classDiagram\n class Book {\n +String title\n }\n Reader --> Book : 阅读",
        "stateDiagram-v2\n [*] --> 运行\n 运行 --> 停止 : 暂停\n 停止 --> [*]",
        "erDiagram\n READER ||--o{ BOOK : \"借阅\"",
        "gantt\n title 开发计划\n dateFormat YYYY-MM-DD\n section 研发\n 设计 :a1, 2026-01-01, 3d\n 测试 :after a1, 2d",
        "pie title 书籍\n \"小说\" : 40\n \"散文\" : 60",
        "mindmap\n  root((阅读))\n    历史\n    科学",
        "gitGraph\n commit id: \"初版\"\n branch dev\n checkout dev\n commit\n checkout main\n merge dev",
        "timeline\n title 版本\n 2025 : 起步\n 2026 : 完成",
    ] {
        let mut light = None;
        for dark in [false, true] {
            let name = format!("{}-{dark}", source.split_whitespace().next().unwrap());
            let start = Instant::now();
            match render_mermaid(source, dark, DiagramPalette::for_theme(dark)) {
                Ok(d) => {
                    let svg_ms = start.elapsed();
                    let visible = pixels(&name, &d.svg, d.width, d.height);
                    eprintln!(
                        "{name}: SVG {svg_ms:?}, total {:?}, {visible} px",
                        start.elapsed()
                    );
                    if let Some(svg) = &light {
                        assert_ne!(svg, &d.svg, "{name}: 未响应主题切换");
                    }
                    if source.contains("click A") {
                        assert!(d.svg.contains("https://example.org/link"));
                    }
                    if source.contains("开始") {
                        assert!(d.svg.contains("开始") && d.svg.contains("确认"));
                    }
                    if source.contains("借阅") {
                        assert!(d.svg.contains("借阅"));
                    }
                    if source.starts_with("mindmap") || source.starts_with("timeline") {
                        assert!(d.svg.to_ascii_lowercase().contains(if dark {
                            "#e4eaf2"
                        } else {
                            "#20334b"
                        }));
                    }
                    light = Some(d.svg);
                }
                Err(e) => failures.push(format!("{name}: {e}")),
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
#[test]
fn limits() {
    for tex in [
        "x".repeat(MAX_TEX_BYTES + 1),
        "{".repeat(129),
        r"\frac{".into(),
        r"\write18{x}".into(),
        r"\def\a{\a}\a".into(),
    ] {
        assert!(render_math(&tex, false, 0, 24.).is_err());
    }
    for s in [
        "a".repeat(MAX_DIAGRAM_BYTES + 1),
        "graph LR\n click A callback".into(),
    ] {
        assert!(render_mermaid(&s, false, DiagramPalette::for_theme(false)).is_err());
    }
}
