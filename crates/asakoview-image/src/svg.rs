//! Markdown 媒体走独立的静态 SVG 子集；不复用允许内嵌位图的普通图片路径。
use super::extra::svg_fonts;
use anyhow::{Context, Result, ensure};
use resvg::{tiny_skia, usvg};
use roxmltree::{Document, ParsingOptions};

/// 每行恰好 width × 4 字节，透明像素为零；不要再预乘或交换红蓝。
#[derive(Debug)]
pub struct RenderedImage {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// 只接受 UTF-8，既不解压 SVGZ，也不允许 data: 递归解码。
/// 目标是逻辑 viewBox 的物理像素尺寸，调用方按 aspect ratio 给出宽高；超限明确报错。
pub fn render_svg_bytes(
    svg: &[u8],
    target_w: u32,
    target_h: u32,
    max_pixels: u64,
) -> Result<RenderedImage> {
    ensure!(
        !svg.is_empty() && svg.len() <= 8 << 20,
        "SVG 字节数不在 1..=8 MiB 范围"
    );
    let pixels = u64::from(target_w) * u64::from(target_h);
    ensure!(
        pixels > 0 && pixels <= max_pixels.min(4_194_304) && target_w.max(target_h) <= 16384,
        "SVG 输出尺寸超限"
    );
    let xml = std::str::from_utf8(svg)?;
    let doc = Document::parse_with_options(
        xml,
        ParsingOptions {
            nodes_limit: 32_768,
            allow_dtd: false,
            ..Default::default()
        },
    )?;
    ensure!(doc.root_element().has_tag_name("svg"), "需要 SVG 根元素");
    let mut text = false;
    for node in doc.descendants().filter(|n| n.is_element()) {
        let tag = node.tag_name().name();
        ensure!(node.ancestors().take(66).count() <= 65, "SVG 嵌套过深");
        // 不接受可递归引用的 use、pattern，亦不接受可申请额外巨大画布的滤镜。
        ensure!(
            matches!(
                tag,
                "svg"
                    | "g"
                    | "defs"
                    | "path"
                    | "rect"
                    | "circle"
                    | "ellipse"
                    | "line"
                    | "polyline"
                    | "polygon"
                    | "title"
                    | "desc"
                    | "text"
                    | "tspan"
                    | "clipPath"
                    | "mask"
                    | "marker"
                    | "linearGradient"
                    | "radialGradient"
                    | "stop"
            ),
            "不支持的 SVG 元素：{tag}"
        );
        text |= tag == "text";
        for a in node.attributes() {
            ensure!(
                !matches!(a.name(), "href" | "src" | "base") && !a.name().starts_with("on"),
                "SVG 不能引用外部资源或事件"
            );
            // 箭头、裁剪等可用 url(#id)；禁止跨文件引用与 CSS 转义。
            let v = a.value().to_ascii_lowercase();
            if v.contains("url(") {
                ensure!(
                    !node
                        .ancestors()
                        .any(|n| matches!(n.tag_name().name(), "marker" | "clipPath" | "mask")),
                    "禁止嵌套 SVG 资源引用"
                );
            }
            ensure!(
                !v.contains(['\\', '@'])
                    && !v.contains("/*")
                    && v.split("url(")
                        .skip(1)
                        .all(|x| x.trim_start().starts_with('#')),
                "不允许外部 SVG 样式"
            );
        }
    }
    let mut opts = usvg::Options::default();
    opts.image_href_resolver.resolve_string = Box::new(|_, _| None);
    opts.image_href_resolver.resolve_data = Box::new(|_, _, _| None);
    if text {
        opts.fontdb = svg_fonts().clone();
        opts.font_family = "Microsoft YaHei".into();
        // 紧凑 SVG 的默认拉丁字体缺少汉字。优先用同一套中西文字体，
        // 避免默认回退器为每个汉字重新打开并探测整套系统字体。
        use usvg::fontdb::{Family, Query};
        let preferred = opts.fontdb.query(&Query {
            families: &[
                Family::Name("Microsoft YaHei"),
                Family::Name("Noto Sans CJK SC"),
                Family::Name("Noto Sans SC"),
                Family::Name("PingFang SC"),
            ],
            ..Default::default()
        });
        if let Some(id) = preferred {
            opts.font_resolver.select_font = Box::new(move |_, _| Some(id));
        }
    }
    // 使用已验证的同一棵 XML 树，不让另一个解析器重新解释 DTD/实体。
    let tree = usvg::Tree::from_xmltree(&doc, &opts).context("静态 SVG 解析失败")?;
    let size = tree.size();
    let mut pixmap = tiny_skia::Pixmap::new(target_w, target_h).context("SVG 画布分配失败")?;
    let scale = tiny_skia::Transform::from_scale(
        target_w as f32 / size.width(),
        target_h as f32 / size.height(),
    );
    resvg::render(&tree, scale, &mut pixmap.as_mut());
    let mut bgra = pixmap.take();
    for p in bgra.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    Ok(RenderedImage {
        width: target_w,
        height: target_h,
        bgra,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_resources_or_oversize() {
        for body in [
            r#"<image href="file:///C:/private.png"/>"#,
            r#"<image href="https://example.org/a"/>"#,
            r#"<use href="data:image/svg+xml,xxx"/>"#,
            r#"<rect fill="url(http://example.org/x)"/>"#,
            "<script/>",
            r#"<svg onload="x"/>"#,
            "<style>@import 'file';</style>",
        ] {
            let xml = format!(r#"<svg xmlns="http://www.w3.org/2000/svg">{body}</svg>"#);
            assert!(render_svg_bytes(xml.as_bytes(), 20, 20, 400).is_err());
        }
        let red=br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"><rect width="1" height="1" fill="red" opacity=".5"/></svg>"#;
        for (w, h, limit) in [
            (0, 1, 100),
            (1, 2, 1),
            (2049, 2048, u64::MAX),
            (u32::MAX, u32::MAX, u64::MAX),
        ] {
            assert!(render_svg_bytes(red, w, h, limit).is_err());
        }
        assert_eq!(
            render_svg_bytes(red, 1, 1, 1).unwrap().bgra,
            [0, 0, 128, 128]
        );
        for body in [
            "<g/>".repeat(32768),
            format!("{}{}", "<g>".repeat(70), "</g>".repeat(70)),
        ] {
            assert!(render_svg_bytes(format!("<svg>{body}</svg>").as_bytes(), 1, 1, 1).is_err());
        }
    }
    #[test]
    fn chinese_text() {
        let xml = r#"<svg xmlns="http://www.w3.org/2000/svg" width="90" height="50"><text x="2" y="36" font-size="32">速度</text></svg>"#;
        let image = render_svg_bytes(xml.as_bytes(), 180, 100, 18000).unwrap();
        assert!(
            image
                .bgra
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] > 0)
                .count()
                > 300
        );
    }
}
