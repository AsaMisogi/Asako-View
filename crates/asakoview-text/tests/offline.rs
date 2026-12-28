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
// 文本库独立覆盖渲染器的输入和输出契约，不要求安装 WebView2。
#[test]
fn static_diagram_contract() {
    let source = "flowchart LR\n 开始 --> 结束\n click A \"https://example.org\"";
    check_diagram(source).unwrap();
    check_diagram(&"a".repeat(MAX_DIAGRAM_BYTES)).unwrap();
    let raw = r#"<svg viewBox="-4, -2, 10.5, 20"><text>开始</text></svg>"#;
    let diagram = DiagramSvg::from_svg(raw.into()).unwrap();
    assert_eq!((diagram.width, diagram.height), (10.5, 20.));
    assert_eq!(diagram.svg, raw);
    for invalid in [
        "",
        "0 0 1",
        "NaN 0 5 5",
        "0 0 inf 2",
        "0 1 2 0",
        "0 0 1 -1",
        "0 0 1 2 3",
    ] {
        assert!(DiagramSvg::from_svg(format!(r#"<svg viewBox="{invalid}"/>"#)).is_err());
    }
    for payload in [
        "<html/>",
        "<svg><script/></svg>",
        "<svg onLoad='x'/>",
        "<svg><foreignObject/></svg>",
        "<svg><animate/></svg>",
        "<svg xmlns:x='urn:test'><a x:href='Java&#x9;Script:foo'/></svg>",
        "<!DOCTYPE svg [<!ENTITY ext 'bad'>]><svg>&ext;</svg>",
    ] {
        assert!(static_svg(payload).is_err(), "{payload}");
    }
    for dark in [false, true] {
        let p = DiagramPalette::for_theme(dark);
        assert_eq!(p.ink > p.surface, dark);
        assert_eq!(p.ink > p.node, dark);
        assert_ne!(p.accent, p.surface);
    }
    assert!(LICENSES.contains("Mermaid 13.0.0"));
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
        assert!(check_diagram(&s).is_err());
    }
}
