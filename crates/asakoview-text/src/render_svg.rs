//! 离线、无窗口的 Markdown 媒体后端。仅在调用时初始化引擎；应在后台线程执行。
//! 图与公式的缓存分别由源码、主题和字号决定，错误也属于当前修订，不要覆盖原文。
use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_types::{color::Color, math_style::MathStyle};
use std::fmt;

/// 发布包的第三方声明可直接引用这段原文，勿漏掉字体自己的 OFL。
pub const LICENSES: &str = concat!(
    "RaTeX 0.1.16\n",
    include_str!("../licenses/RaTeX-MIT.txt"),
    "\nMerman 0.14.0\n",
    include_str!("../licenses/Merman-MIT.txt"),
    "\n",
    include_str!("../licenses/FONT_NOTICE.txt"),
    "\n",
    include_str!("../licenses/KaTeX-fonts-NOTICE.txt"),
    "\n",
    include_str!("../licenses/OFL.txt"),
    "\n",
    include_str!("../licenses/Markdown-dependencies.txt")
);

pub const MAX_TEX_BYTES: usize = 16 * 1024;
pub const MAX_DIAGRAM_BYTES: usize = 128 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderError {
    Limit(&'static str),
    Unsupported(&'static str),
    Formula(String),
    Diagram(String),
    InvalidSvg(String),
}
impl std::error::Error for RenderError {}
impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Limit(s) => write!(f, "超出渲染限制：{s}"),
            Self::Unsupported(s) => write!(f, "不支持：{s}"),
            Self::Formula(s) => write!(f, "公式排版失败：{s}"),
            Self::Diagram(s) => write!(f, "图表排版失败：{s}"),
            Self::InvalidSvg(s) => write!(f, "无效的矢量输出：{s}"),
        }
    }
}

#[derive(Debug)]
pub struct MathSvg {
    pub svg: String,
    pub width_em: f32,
    /// 基线以上的高度。无额外内边距，基线位置为 height_em × 字号。
    pub height_em: f32,
    pub depth_em: f32,
}

fn check_tex(tex: &str) -> Result<(), RenderError> {
    if tex.len() > MAX_TEX_BYTES {
        return Err(RenderError::Limit("公式超过 16 KiB"));
    }
    let mut depth = 0usize;
    let mut escaped = false;
    for ch in tex.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '{' => {
                depth += 1;
                if depth > 32 {
                    return Err(RenderError::Limit("公式嵌套超过 32 层"));
                }
            }
            '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    if [
        r"\input",
        r"\include",
        r"\href",
        r"\url",
        r"\html",
        r"\def",
        r"\gdef",
        r"\newcommand",
        r"\renewcommand",
        r"\write",
        r"\openout",
    ]
    .iter()
    .any(|s| tex.contains(s))
    {
        return Err(RenderError::Unsupported("外部资源、HTML 或自定义宏"));
    }
    Ok(())
}

/// 排版颜色作为默认值进入盒模型，不覆盖公式局部的显式颜色。
pub fn render_math(
    tex: &str,
    display: bool,
    ink_rgb: u32,
    font_size_px: f32,
) -> Result<MathSvg, RenderError> {
    check_tex(tex)?;
    if !(1.0..=1024.).contains(&font_size_px) {
        return Err(RenderError::Limit("字号应在 1..=1024 px"));
    }
    let ast = ratex_parser::parse(tex).map_err(|e| RenderError::Formula(e.to_string()))?;
    let channel = |n: u32| ((ink_rgb >> n) & 255) as f32 / 255.;
    let options = LayoutOptions {
        style: if display {
            MathStyle::Display
        } else {
            MathStyle::Text
        },
        color: Color::rgb(channel(16), channel(8), channel(0)),
        ..Default::default()
    };
    let tree = layout(&ast, &options);
    validate_layout(&tree).map_err(RenderError::Formula)?;
    let list = to_display_list(&tree);
    if list.items.len() > 4096 {
        return Err(RenderError::Limit("公式绘制项超过 4096"));
    }
    if list.items.is_empty() || list.width <= 0. || list.height + list.depth <= 0. {
        return Err(RenderError::Formula("没有可见内容".into()));
    }
    let svg = ratex_svg::render_to_svg_with_color_syntax(
        &list,
        &ratex_svg::SvgOptions {
            font_size: font_size_px.into(),
            padding: 0.,
            stroke_width: f64::from(font_size_px) * 0.0375,
            embed_glyphs: true,
            ..Default::default()
        },
        ratex_svg::SvgColorSyntax::Rgb,
    );
    if svg.len() > 8 << 20 {
        return Err(RenderError::Limit("公式轮廓超过 8 MiB"));
    }
    if svg.contains("<text") || svg.contains("<image") {
        return Err(RenderError::Unsupported("当前字体没有可嵌入的矢量字形"));
    }
    Ok(MathSvg {
        svg,
        width_em: list.width as f32,
        height_em: list.height as f32,
        depth_em: list.depth as f32,
    })
}

#[derive(Debug)]
pub struct DiagramSvg {
    pub svg: String,
    pub width: f32,
    pub height: f32,
}

/// 窗口传入 0xRRGGBB 主题色；不要让笔记覆盖站点配置。
#[derive(Clone, Copy, Debug)]
pub struct DiagramPalette {
    pub surface: u32,
    pub ink: u32,
    pub accent: u32,
    pub node: u32,
}
impl DiagramPalette {
    pub fn for_theme(dark: bool) -> Self {
        if dark {
            Self {
                surface: 0x1c2029,
                ink: 0xe4eaf2,
                accent: 0x91b7eb,
                node: 0x293951,
            }
        } else {
            Self {
                surface: 0xffffff,
                ink: 0x20334b,
                accent: 0x3c6693,
                node: 0xe5effb,
            }
        }
    }
}

fn check_diagram(source: &str) -> Result<(), RenderError> {
    if source.len() > MAX_DIAGRAM_BYTES {
        return Err(RenderError::Limit("图表超过 128 KiB"));
    }
    let lower = source.to_ascii_lowercase();
    if lower
        .trim_start_matches(['\u{feff}', ' ', '\n', '\r', '\t'])
        .starts_with("---")
        || [
            "%%{",
            "javascript:",
            "file:",
            "data:",
            "http:",
            "https:",
            "url(",
            "@import",
            "<script",
            "<style",
            "<img",
            "<iframe",
            "<svg",
            "<a ",
            "onload=",
            "onerror=",
            "themecss",
        ]
        .iter()
        .any(|s| lower.contains(s))
        || lower.split(['\n', ';']).any(|line| {
            matches!(
                line.split_whitespace().next(),
                Some(
                    "click"
                        | "style"
                        | "classdef"
                        | "linkstyle"
                        | "link"
                        | "links"
                        | "callback"
                        | "href"
                        | "cssclass"
                )
            )
        })
    {
        return Err(RenderError::Unsupported("图表外链、脚本、样式或配置指令"));
    }
    // 只有字节上限无法限制极密的短边、分号写法及深层子图。
    if source.split(['\n', ';']).count() > 1024
        || source.lines().any(|l| l.len() > 4096)
        || ["--", "==", "->", "..", "&", "["]
            .iter()
            .map(|s| source.matches(s).count())
            .sum::<usize>()
            > 2048
        || lower.matches("subgraph ").count() > 32
    {
        return Err(RenderError::Limit("图表节点、边或嵌套过多"));
    }
    Ok(())
}

/// 只取紧凑静态 SVG，不初始化浏览器、CLI、位图导出或磁盘资源。
pub fn render_mermaid(
    source: &str,
    dark: bool,
    palette: DiagramPalette,
) -> Result<DiagramSvg, RenderError> {
    check_diagram(source)?;
    let rgb = |n: u32| format!("#{:06x}", n & 0xffffff);
    // Auto 会把默认渐变的类图、状态图、ER 图与脑图送入 parity 分支。
    // 显式使用经典实色材质，使这些图也在 NativeCompact 内完成。
    let mut config = serde_json::json!({
        "theme":if dark {"dark"}else{"base"},
        "securityLevel":"strict","look":"classic","htmlLabels":false,
        "themeVariables":{
            "darkMode":dark,"background":rgb(palette.surface),"useGradient":false,
            "git0":rgb(palette.accent),"gitBranchLabel0":rgb(palette.surface),
            "mainBkg":rgb(palette.node),"nodeBorder":rgb(palette.accent),
            "primaryColor":rgb(palette.node),"primaryBorderColor":rgb(palette.accent),
            "primaryTextColor":rgb(palette.ink),"textColor":rgb(palette.ink),
            "lineColor":rgb(palette.ink),"edgeLabelBackground":rgb(palette.surface)
        }
    });
    // 上游 dark 的部分色阶仍配黑字，脑图和时间轴需同时设置底色、文字和连线。
    let theme = &mut config["themeVariables"];
    for i in 0..12 {
        let tones = if dark {
            [palette.node, 0x354944, 0x55415b, 0x534333]
        } else {
            [palette.node, 0xd5f0e8, 0xece0f4, 0xffebd3]
        };
        theme[format!("cScale{i}")] = rgb(tones[i % 4]).into();
        theme[format!("cScaleLabel{i}")] = rgb(palette.ink).into();
        theme[format!("cScaleInv{i}")] = rgb(palette.accent).into();
    }
    let config = merman::MermaidConfig::from_value(config);
    // 语义模型可能比输入行数大得多（例如 A & B --> C & D 的笛卡尔积）。
    // 排版前再检查展开后的模型，不只依赖近似的输入计数。
    use merman::model::resources::{InputResourceLimitId as Limit, InputResourcePolicy};
    let budget = InputResourcePolicy::default()
        .with_limit(Limit::MaxModelItems, 2048)
        .and_then(|p| p.with_limit(Limit::MaxModelNestingDepth, 32))
        .and_then(|p| p.with_limit(Limit::MaxModelTextBytes, 256 * 1024))
        .map_err(|e| RenderError::Diagram(e.to_string()))?;
    let renderer = merman::Renderer::builder()
        .with_input_resource_policy(budget)
        .with_site_config(config)
        .with_output_profile(merman::svg::SvgOutputProfile::NativeCompact)
        .build()
        .map_err(|e| RenderError::Diagram(e.to_string()))?;
    let output = renderer
        .render_svg_with(
            source,
            renderer.default_svg_request(),
            // 合作式中断：密集拓扑即使没碰到输入上限，也不能长期占用媒体工作线程。
            merman::OperationControl::new().with_deadline(std::time::Duration::from_secs(3)),
        )
        .map_err(|e| RenderError::Diagram(e.to_string()))?;
    let svg = output.svg();
    if svg.len() > 8 << 20 {
        return Err(RenderError::Limit("图表超过 8 MiB"));
    }
    let xml = roxmltree::Document::parse_with_options(
        svg,
        roxmltree::ParsingOptions {
            nodes_limit: 32768,
            ..Default::default()
        },
    )
    .map_err(|e| RenderError::InvalidSvg(e.to_string()))?;
    for node in xml.descendants().filter(|n| n.is_element()) {
        if matches!(
            node.tag_name().name(),
            "script" | "foreignObject" | "image" | "a" | "style"
        ) || node.attributes().any(|a| {
            a.name().starts_with("on") || (a.name() == "href" && !a.value().starts_with('#'))
        }) {
            return Err(RenderError::Unsupported("非静态图表元素"));
        }
    }
    let mut view = xml
        .root_element()
        .attribute("viewBox")
        .unwrap_or("")
        .split_ascii_whitespace()
        .skip(2);
    let mut dimension = || {
        view.next()
            .and_then(|n| n.parse::<f32>().ok())
            .filter(|n| n.is_finite() && *n > 0.)
            .ok_or_else(|| RenderError::InvalidSvg("缺少有效的 viewBox".into()))
    };
    Ok(DiagramSvg {
        width: dimension()?,
        height: dimension()?,
        svg: svg.to_owned(),
    })
}
