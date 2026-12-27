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

pub const MAX_TEX_BYTES: usize = 64 * 1024;
pub const MAX_DIAGRAM_BYTES: usize = 1024 * 1024;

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
        return Err(RenderError::Limit("公式超过 64 KiB"));
    }
    // 按控制词读，跳过注释和转义符。递归宏由 RaTeX 的展开次数和分配预算终止，
    // 不把普通定义或 \includegraphics、\href 当成文件操作。
    let mut depth = 0usize;
    let mut chars = tex.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        match ch {
            '%' => {
                chars.find(|(_, ch)| *ch == '\n');
            }
            '\\' => {
                let Some((_, first)) = chars.next() else {
                    break;
                };
                if !first.is_ascii_alphabetic() {
                    continue;
                }
                while chars.next_if(|(_, c)| c.is_ascii_alphabetic()).is_some() {}
                let end = chars.peek().map_or(tex.len(), |&(j, _)| j);
                if matches!(&tex[i + 1..end], "write" | "openout") {
                    return Err(RenderError::Unsupported("公式写文件命令"));
                }
            }
            '{' => {
                depth += 1;
                if depth > 128 {
                    return Err(RenderError::Limit("公式嵌套超过 128 层"));
                }
            }
            '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Ok(())
}

#[test]
fn tex_control_words() {
    assert!(check_tex(r"\includegraphics{a.png}\href{file:x}{x}\url{u}\\write").is_ok());
    assert!(check_tex(r"\openout1").is_err());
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
    if list.items.len() > 16384 {
        return Err(RenderError::Limit("公式绘制项超过 16384"));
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
    static_svg(&svg)?;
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
        return Err(RenderError::Limit("图表超过 1 MiB"));
    }
    // 静态 click 链接可以保留；回调不属于离线绘制。节点文字、样式由图表引擎解析。
    for line in source.split(['\n', ';']) {
        let mut words = line.split_whitespace();
        if words.next() == Some("click")
            && let Some(action) = words.nth(1)
            && !action.starts_with(['"', '\''])
            && action != "href"
            && !action.contains("://")
        {
            return Err(RenderError::Unsupported("图表脚本回调"));
        }
    }
    Ok(())
}

/// 统一检查实际输出的元素和属性，不因标签文字、CSS 或静态子图而拒绝整张图。
fn static_svg(svg: &str) -> Result<roxmltree::Document<'_>, RenderError> {
    if svg.len() > 32 << 20 {
        return Err(RenderError::Limit("SVG 超过 32 MiB"));
    }
    let xml = roxmltree::Document::parse_with_options(
        svg,
        roxmltree::ParsingOptions {
            nodes_limit: 262144,
            ..Default::default()
        },
    )
    .map_err(|e| RenderError::InvalidSvg(e.to_string()))?;
    for node in xml.descendants().filter(|n| n.is_element()) {
        if node.tag_name().name().eq_ignore_ascii_case("script")
            || node.attributes().any(|a| {
                a.name()
                    .get(..2)
                    .is_some_and(|p| p.eq_ignore_ascii_case("on"))
                    || (a.name() == "href"
                        && a.value()
                            .trim_start()
                            .get(..11)
                            .is_some_and(|p| p.eq_ignore_ascii_case("javascript:")))
            })
        {
            return Err(RenderError::Unsupported("SVG 脚本或事件"));
        }
    }
    Ok(xml)
}

/// 优先紧凑输出；交互链接或复杂样式走 Merman 的兼容 SVG，仍只做静态绘制。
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
        .with_limit(Limit::MaxModelItems, 16384)
        .and_then(|p| p.with_limit(Limit::MaxModelNestingDepth, 96))
        .and_then(|p| p.with_limit(Limit::MaxModelTextBytes, 2 << 20))
        .map_err(|e| RenderError::Diagram(e.to_string()))?;
    let renderer = merman::Renderer::builder()
        .with_input_resource_policy(budget)
        .with_site_config(config)
        .with_auto_output_profile()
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
    let xml = static_svg(svg)?;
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
