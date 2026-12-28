use super::*;
use asakoview_text::render_svg::DiagramPalette;

/// 用原先离线套件的四个基准色覆盖对应角色，其余五色来自该面的生产色板。
fn palette_for_test(dark: bool, p: DiagramPalette) -> [u32; 9] {
    let mut colors = crate::themes()[0].face(dark).palette();
    colors[2] = p.surface;
    colors[5] = p.ink;
    colors[7] = p.accent;
    colors[8] = p.node;
    colors
}
use asakoview_image::render_svg_bytes;
use asakoview_text::render_svg::static_svg;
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
    // 既要有实际笔画，也要有像素变化；整块单色背景不能算成功。
    assert!(
        image
            .bgra
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p != &image.bgra[..4]),
        "{name}: 单色画布"
    );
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
fn diagrams() {
    // 单测也只吃发布包内的 gzip，不访问 npm；切换版本时防止误选分块 ESM 构建。
    use std::io::Read;
    let mut bundle = String::new();
    flate2::read::GzDecoder::new(&include_bytes!("../../assets/mermaid.min.js.gz")[..])
        .read_to_string(&mut bundle)
        .unwrap();
    assert!(bundle.contains("13.0.0"));
    for loader in ["import(", "importScripts(", "sourceMappingURL="] {
        assert!(!bundle.contains(loader), "不应依赖外部资源：{loader}");
    }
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
        "xychart-beta\n title \"销量\"\n x-axis [Jan, Feb, Mar]\n y-axis 0 --> 10\n bar [1,2,5]\n line [3,5,6]",
        "timeline\n title 版本\n 2025 : 起步\n 2026 : 完成",
    ] {
        let mut light = None;
        for dark in [false, true] {
            let name = format!("{}-{dark}", source.split_whitespace().next().unwrap());
            let start = Instant::now();
            match render_mermaid(
                source,
                dark,
                palette_for_test(dark, DiagramPalette::for_theme(dark)),
                false, // 原始配色回归覆盖正文；灯箱另测最终像素和主题切换。
            ) {
                Ok(d) => {
                    let svg_ms = start.elapsed();
                    let xml = static_svg(&d.svg).unwrap();
                    for attr in ["width", "height"] {
                        assert!(
                            xml.root_element()
                                .attribute(attr)
                                .unwrap()
                                .parse::<f32>()
                                .unwrap()
                                > 0.
                        );
                    }
                    assert!(
                        xml.descendants().any(|n| n.has_tag_name("text")),
                        "{name} 缺文字"
                    );
                    assert!(
                        !d.svg.contains("var(") && !d.svg.contains("foreignObject"),
                        "{name} 非静态 SVG"
                    );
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
    // 语法错误走源码卡片；同一引擎紧接着应能正常处理下一张图。
    let palette = palette_for_test(false, DiagramPalette::for_theme(false));
    let error = render_mermaid("flowchart LR\nA[未闭合", false, palette, false).unwrap_err();
    eprintln!("语法错误：{error}");
    assert!(matches!(error, RenderError::Diagram(_)));
    let sample = "flowchart LR\nA[恢复] --> B[正常]";
    for i in 1..=2 {
        let start = Instant::now();
        let d = render_mermaid(sample, false, palette, false).unwrap();
        eprintln!("恢复 #{i}: {:?}", start.elapsed());
        assert!(d.svg.contains("恢复"));
    }
    // 前置元数据允许定义图表内容，但不能覆盖宿主的颜色和输出策略。
    let custom = DiagramPalette {
        surface: 0x170f22,
        node: 0x433363,
        accent: 0xbcaff7,
        ink: 0xf2ede1,
    };
    let diagram = render_mermaid(
        "---\nconfig:\n theme: default\n themeVariables:\n  primaryColor: '#ff0000'\n---\nflowchart LR\n A[甲] -->|测试| B[乙]",
        true, palette_for_test(true,custom), false,
    ).unwrap();
    for value in ["#170f22", "#433363", "#bcaff7", "#f2ede1"] {
        assert!(diagram.svg.contains(value), "未应用自定义颜色 {value}");
    }
    assert!(!diagram.svg.contains("#ff0000"));
    let scripts = sta::SCRIPT_REQUESTS.lock().unwrap().clone();
    eprintln!("WebView2 实际脚本请求：{scripts:?}");
    assert_eq!(scripts, ["https://mermaid.asako.invalid/mermaid.min.js"]);
    assert!(failures.is_empty(), "{failures:#?}");
}
