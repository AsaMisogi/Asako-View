//! E2 消费端的端到端契约，源范围一律按 UTF-8 字节验证。
use BlockKind::{BlockQuote, CodeBlock, Details, DisplayMath, List, Paragraph, Table};
use asakoview_text::{
    SyntaxLang,
    format::{Format, plan},
    markdown::*,
};
fn parts(d: &MarkdownDoc) -> &[Inline] {
    let Paragraph(p) = &d.blocks[0].kind else {
        panic!("{d:?}")
    };
    p
}
fn restore(src: &str) {
    let d = MarkdownDoc::for_editor(src);
    assert_eq!(
        d.blocks
            .iter()
            .map(|b| &src[b.source_range.clone()])
            .collect::<Vec<_>>()
            .join("\n"),
        src,
        "{d:?}"
    );
}
#[test]
fn notes() {
    let src = "原[^B] 未知[^missing] 【^1】\n\n> 副[^a]\n\n- 也[^b]\n\n|笔记|\n|---|\n|又[^B]|\n\n[^A]: 一\n\n[^b]: **二**\n    续行\n\n[^B]: 重复\n\n[^X]: 孤立\n";
    let d = MarkdownDoc::for_editor(src);
    let b = d.notes.get("B").unwrap();
    assert_eq!(b.number, Some(1));
    assert_eq!(b.duplicates.len(), 1, "{d:?}");
    assert!(src[b.definition.raw.clone()].starts_with("[^b]:"));
    assert!(src[b.duplicates[0].raw.clone()].starts_with("[^B]:"));
    assert_eq!(
        b.references
            .iter()
            .map(|t| &src[t.raw.clone()])
            .collect::<Vec<_>>(),
        ["[^B]", "[^b]", "[^B]"]
    );
    for t in &b.references {
        assert!(d.blocks[t.top].source_range.contains(&t.raw.start));
    }
    assert_eq!(d.notes.get("a").unwrap().number, Some(2));
    assert_eq!(d.notes.get("x").unwrap().number, None);
    assert!(d.notes.get("missing").is_none());
    assert!(plain_text(parts(&d)).contains("未知[^missing] 【^1】"));
    assert_eq!(d.notes.order.len(), 2);
    restore(src);
}
#[test]
fn tex() {
    let src = r"前 $x_i*y$ 中 \(a_b & c\\d\) 后 $$z$$，\[x\]。";
    let d = MarkdownDoc::parse(src);
    let forms: Vec<_> = parts(&d)
        .iter()
        .filter_map(|i| i.style.math.as_ref())
        .map(|m| (&src[m.raw.clone()], m.body.as_str(), m.display))
        .collect();
    assert_eq!(
        forms,
        [
            (r"$x_i*y$", "x_i*y", false),
            (r"\(a_b & c\\d\)", r"a_b & c\\d", false),
            ("$$z$$", "z", true),
            (r"\[x\]", "x", true)
        ]
    );
    for src in [
        "$$\n\\begin{aligned}a&=1\\\\b&=2\\end{aligned}\n$$",
        r"\[x_i\]",
    ] {
        let d = MarkdownDoc::parse(src);
        let DisplayMath(m) = &d.blocks[0].kind else {
            panic!("{d:?}")
        };
        assert_eq!(&src[m.raw.clone()], src);
        assert_eq!(m.body, &src[2..src.len() - 2]);
    }
    let src = "> $$\n> a_b + c\n> $$";
    let d = MarkdownDoc::parse(src);
    let BlockQuote { blocks, .. } = &d.blocks[0].kind else {
        panic!()
    };
    let DisplayMath(m) = &blocks[0].kind else {
        panic!("{d:?}")
    };
    assert_eq!(m.body, "\na_b + c\n");
}
#[test]
fn protected() {
    let src = r"价格 \$9；$5 到 $10；`$c$ \(d\)` [链接](https://e/$x$/doc) <code>$raw$</code> <!-- $hidden$ --> \(未完";
    let d = MarkdownDoc::parse(src);
    let spans = parts(&d);
    assert!(spans.iter().all(|s| s.style.math.is_none()), "{d:?}");
    assert!(
        spans
            .iter()
            .any(|s| s.style.link.as_deref() == Some("https://e/$x$/doc"))
    );
    let text = plain_text(spans);
    assert!(
        text.contains(r"价格 $9；$5 到 $10") && text.contains(r"\(未完"),
        "{text}"
    );
    for src in [
        "$x 永不闭合".to_string(),
        "$".to_owned() + &"x".repeat(asakoview_text::render_svg::MAX_TEX_BYTES + 1) + "$",
        "$$".to_owned() + &"x".repeat(asakoview_text::render_svg::MAX_TEX_BYTES + 1) + "$$",
        r"\[x".to_string(),
    ] {
        let d = MarkdownDoc::parse(&src);
        assert_eq!(plain_text(parts(&d)), src);
        assert!(parts(&d).iter().all(|s| s.style.math.is_none()));
    }
    let doc = MarkdownDoc::parse("```\n$x$ \\[c\\]\n```");
    assert!(matches!(&doc.blocks[0].kind,CodeBlock{code,..}if code=="$x$ \\[c\\]\n"));
}
#[test]
fn code_coordinates() {
    for (pre, cont) in [("> ", "> "), ("- ", "  "), ("> - ", ">   ")] {
        let src = format!(
            "{pre}```MeRmAiD title=\"图 一\"\n{cont}graph LR\n{cont}  A --> B[你好]\n{cont}```\n"
        );
        let d = MarkdownDoc::parse(&src);
        let mut b = &d.blocks[0];
        if let BlockQuote { blocks, .. } = &b.kind {
            b = &blocks[0];
        }
        if let List { items, .. } = &b.kind {
            b = &items[0].blocks[0];
        }
        let CodeBlock {
            language,
            code,
            meta,
        } = &b.kind
        else {
            panic!("{d:?}")
        };
        assert_eq!(language, "mermaid");
        assert!(meta.mermaid);
        let f = meta.fence.as_ref().unwrap();
        assert_eq!(f.title.as_deref(), Some("图 一"));
        assert_eq!(&src[f.opening.clone()], "```MeRmAiD title=\"图 一\"");
        assert_eq!(&src[f.closing.clone().unwrap()], "```");
        assert_eq!(meta.lines.len(), 2);
        for line in &meta.lines {
            assert_eq!(&src[line.raw.clone()], &code[line.code.clone()]);
            for p in &line.pieces {
                assert_eq!(&src[p.raw.clone()], &code[p.code.clone()]);
            }
        }
    }
    let d = MarkdownDoc::parse("~~~rust\nfn main(){}");
    assert!(
        matches!(&d.blocks[0].kind,CodeBlock{meta,..}if meta.fence.as_ref().unwrap().closing.is_none())
    );
    assert_eq!(code_language("", "fn main(){}"), SyntaxLang::Rust);
    assert_eq!(code_language("text", "fn main(){}"), SyntaxLang::Plain);
    assert_eq!(
        code_language("", &(" ".repeat(4096) + "\nfn main(){}")),
        SyntaxLang::Plain
    );
}

#[test]
fn metadata_and_anchors() {
    let src = "---\ntitle: 你好\ntags: [阅读, 笔记]\n...\n# 中文！ A\n\n> ## 中文 A-1\n\n- ## 中文 A\n\n# 中文 A";
    let d = MarkdownDoc::parse(src);
    assert!(matches!(d.blocks[0].kind, BlockKind::Frontmatter { .. }));
    assert_eq!(d.outline.len(), 4);
    assert_eq!(d.outline[0].line, 4);
    for (i, slug) in ["中文-a", "中文-a-1", "中文-a-2", "中文-a-3"]
        .iter()
        .enumerate()
    {
        assert_eq!(d.anchors[*slug].raw.start, d.outline[i].byte_offset);
        assert!(src[d.outline[i].byte_offset..].starts_with('#'));
    }
    restore(src);
    for invalid in [
        "---\n正文\n---",
        "---\ntitle: [bad\n---",
        "---\nx: 1",
        "正文\n\n---\nx: 1\n---",
    ] {
        assert!(
            !MarkdownDoc::parse(invalid)
                .blocks
                .iter()
                .any(|b| matches!(b.kind, BlockKind::Frontmatter { .. }))
        );
    }
}
#[test]
fn html_and_reference_definitions() {
    for src in [
        "<details open><summary><b>目录</b></summary>正文</details>之后",
        "<details open>\n<summary><b>目录</b></summary>\n\n正文\n\n</details>\n\n之后",
    ] {
        let d = MarkdownDoc::parse(src);
        let Details {
            open,
            summary,
            blocks,
        } = &d.blocks[0].kind
        else {
            panic!("{d:?}")
        };
        assert!(*open && summary[0].style.bold);
        assert_eq!(plain_text(summary), "目录");
        assert!(
            matches!(&blocks[0].kind,Paragraph(p)if plain_text(p)=="正文"),
            "{d:?}"
        );
        assert!(
            matches!(&d.blocks[1].kind,Paragraph(p)if plain_text(p)=="之后"),
            "{d:?}"
        );
        restore(src);
    }
    let src = "甲<kbd>K</kbd><br><sup>上</sup><sub>下</sub><mark>亮</mark><u>线</u><del>删</del><code>原</code><em>斜</em><!-- 隐藏 -->乙  \n硬\n软";
    let d = MarkdownDoc::parse(src);
    let p = parts(&d);
    let style = |s: &str| &p.iter().find(|i| i.text == s).unwrap().style;
    assert!(
        style("K").kbd
            && style("亮").highlight
            && style("线").underline
            && style("删").strike
            && style("原").code
            && style("斜").italic
    );
    assert_eq!(style("上").script, Some(ScriptPosition::Super));
    assert_eq!(style("下").script, Some(ScriptPosition::Sub));
    assert!(!plain_text(p).contains("隐藏"));
    assert_eq!(
        p.iter()
            .filter_map(|s| s.style.line_break)
            .collect::<Vec<_>>(),
        [LineBreak::Hard, LineBreak::Hard, LineBreak::Soft]
    );
    let src = "<!-- comment -->\n\n[logo]: img.png\n\n![图][logo]\n";
    let d = MarkdownDoc::for_editor(src);
    assert!(matches!(d.blocks[0].kind, BlockKind::HiddenComment));
    assert!(matches!(d.blocks[2].kind, BlockKind::HiddenDefinition));
    assert!(matches!(&d.blocks[4].kind,BlockKind::Image{url,..}if url=="img.png"));
    restore(src);
}
#[test]
fn cells_links_and_images() {
    let src = "前 [![图](图%20一.png \"题\")](go) 后\n\n| 表 | 数 | 注 | 空 |\n|---|---|---|---|\n| ![图](x) | $a_b$ | [^a] |  |\n| [x](url) |\n\n[^a]: 注";
    let d = MarkdownDoc::parse(src);
    let img = parts(&d)
        .iter()
        .find_map(|i| i.style.image.as_ref())
        .unwrap();
    assert_eq!(img.link.as_deref(), Some("go"));
    assert_eq!(img.url, "图%20一.png");
    assert_eq!(img.title, "题");
    assert_eq!(img.alt, "图");
    let Table { rows, .. } = &d.blocks[1].kind else {
        panic!("{d:?}")
    };
    assert_eq!(&src[rows[1][3].cell_range.clone()], "  ");
    assert_eq!(&src[rows[1][1].cell_range.clone()], " $a_b$ ");
    assert_eq!(rows[2][3].cell_range.start, src.find("\n\n[^a]").unwrap());
    assert!(
        rows[1][0][0].style.image.is_some()
            && rows[1][1][0].style.math.is_some()
            && rows[1][2][0].style.footnote.is_some()
    );
    let doc = MarkdownDoc::parse(
        "<p align='center'><a href='go'><img alt='图' width='20' height=40 src='图 片.png'></a></p>",
    );
    let img = parts(&doc)[0].style.image.as_ref().unwrap();
    assert_eq!(
        (img.width, img.height, img.align),
        (Some(20), Some(40), Some(HtmlAlign::Center))
    );
    assert_eq!(img.url, "图 片.png");
    assert_eq!(img.link.as_deref(), Some("go"));
}
#[test]
fn edit_plans() {
    let e = plan("汉字", 6, 0, Format::Bold).unwrap();
    assert_eq!(e.replacement, "**汉字**");
    assert_eq!((e.anchor, e.head), (8, 2));
    let strip = plan(&e.replacement, e.anchor, e.head, Format::Bold).unwrap();
    assert_eq!(strip.range, 0..10);
    assert_eq!(strip.replacement, "汉字");
    assert_eq!((strip.anchor, strip.head), (6, 0));
    let e = plan("甲", 3, 3, Format::Highlight).unwrap();
    assert_eq!((e.anchor, e.head), (5, 5));
    let e = plan("a```b", 0, 5, Format::CodeBlock).unwrap();
    assert_eq!(e.replacement, "````\na```b\n````");
    let e = plan(
        "a|b\t中",
        0,
        7,
        Format::Table {
            rows: 2,
            columns: 2,
        },
    )
    .unwrap();
    assert_eq!(e.replacement, "| a\\|b | 中 |\n| --- | --- |\n|  |  |");
    assert!(plan("字", 1, 2, Format::Task).is_none());
    assert!(
        plan(
            "1\t2",
            0,
            3,
            Format::Table {
                rows: 1,
                columns: 1
            }
        )
        .is_none()
    );
    let e = plan("一\n二", 7, 0, Format::Ordered).unwrap();
    assert_eq!(e.replacement, "1. 一\n2. 二");
    assert_eq!((e.anchor, e.head), (13, 3));
    for kind in [
        Format::InlineCode,
        Format::Bold,
        Format::Highlight,
        Format::InlineMath,
        Format::DisplayMath,
        Format::Quote,
        Format::Task,
        Format::Ordered,
        Format::Bullet,
        Format::Heading(6),
        Format::Footnote,
        Format::Link,
        Format::Italic,
        Format::Strike,
        Format::CodeBlock,
    ] {
        let e = plan("汉字", 0, 6, kind).unwrap();
        let undo = plan(&e.replacement, e.anchor, e.head, kind).unwrap();
        assert_eq!(undo.replacement, "汉字", "{kind:?}");
    }
}

/// 同一行内混用中英文、未闭合标记及容器，不能产生非 UTF-8 边界或丢行。
#[test]
fn mixed_editor_lines() {
    let atoms = [
        "$",
        "$$",
        r"\(",
        r"\)",
        r"\[",
        r"\]",
        r"\\",
        r"\$",
        "甲",
        "💡",
        "_",
        " ",
        "\n",
        "<details>",
        "</details>",
        "<summary>",
        "</summary>",
        "<br>",
        "<div>",
        "</div>",
        "<!-- 注 -->",
        "> ",
        "# ",
        "[a](b)",
        "`",
        "|",
    ];
    let mut n = 17u32;
    for _ in 0..3000 {
        let mut s = String::new();
        for _ in 0..18 {
            n = n.wrapping_mul(1664525).wrapping_add(1013904223);
            s.push_str(atoms[n as usize % atoms.len()]);
        }
        restore(&s);
    }
    for src in [
        "# 标题\n\n> ```rs\n> let x=1;\n> ```\n\n> $$x$$\n",
        "<details>\n\n<summary>题</summary>\n\n下文\n\n</details>尾",
        "<details><summary>题</summary>未闭合\n\n正文",
        "<details>\n<summary>甲</summary>\n乙\n</details>之后\n",
        "正文\n\n- 列表中\n  ```\n  演示\n  ```\n",
    ] {
        restore(src);
    }
}
#[test]
fn local_shift() {
    let mut src =
        String::from("开始\n\n中间\n\n> ```rs\n> let x=1;\n> ```\n\n|数|\n|---|\n|$x$|\n\n## 后");
    let mut d = MarkdownDoc::for_editor(&src);
    src.insert(0, '新');
    d.edit_blocks(&src, 0..0, 3);
    let full = MarkdownDoc::for_editor(&src);
    assert_eq!(format!("{:?}", d.blocks), format!("{:?}", full.blocks));
    assert_eq!(d.anchors, full.anchors);
}

#[test]
fn malformed_and_nested_html() {
    let src =
        "<div align=\"center\">\n<h2 align=\"right\">标题</h2>\n<p>句子<br>下一行</p>\n</div>";
    let d = MarkdownDoc::parse(src);
    assert_eq!(d.outline[0].title, "标题");
    assert_eq!(d.anchors["标题"].top, 0);
    assert!(
        matches!(&d.blocks[0].kind,BlockKind::Heading{content,..}if content[0].style.align==Some(HtmlAlign::Right))
    );
    assert!(
        matches!(&d.blocks[1].kind,Paragraph(p)if plain_text(p)=="句子\n下一行"&&p[0].style.align==Some(HtmlAlign::Center))
    );
    restore(src);
    let src =
        "<details><summary>甲</summary><details><summary>乙</summary>内容</details>末尾</details>";
    let d = MarkdownDoc::parse(src);
    let Details { blocks, .. } = &d.blocks[0].kind else {
        panic!("{d:?}")
    };
    assert!(matches!(blocks[0].kind, Details { .. }));
    assert!(matches!(&blocks[1].kind,Paragraph(p)if plain_text(p)=="末尾"));
    let src = "前<a href='javascript:run()'>链接</a>后<script>x()</script>保留";
    let d = MarkdownDoc::parse(src);
    assert_eq!(plain_text(parts(&d)), "前链接后保留");
    assert!(
        parts(&d)
            .iter()
            .any(|s| s.style.link.as_deref() == Some("javascript:run()"))
    );
    let d = MarkdownDoc::parse("> [!NOTE]- 可折叠\n> 说明");
    assert!(
        matches!(&d.blocks[0].kind,BlockQuote{callout:Some(c),..}if c.initially_open==Some(false)&&c.title=="可折叠")
    );
}
#[test]
fn metadata_offsets_and_global_edit() {
    let mut src = String::from(
        "---\nname: 中文\n---\n\n一\n\n# 前\n二\n# 标题\n\n引用[^q]\n\n[^q]: 注\n\n[logo]: pic.png\n\n> `x`\n\n$$x$$",
    );
    let mut d = MarkdownDoc::for_editor(&src);
    let start = src.find("二").unwrap();
    let change = "修改\n\n新增";
    src.insert_str(start, change);
    d.edit_blocks(&src, start..start, change.len());
    let full = MarkdownDoc::for_editor(&src);
    assert_eq!(d.definitions, full.definitions);
    assert_eq!(d.anchors, full.anchors);
    assert_eq!(d.outline[1].line, full.outline[1].line);
    assert_eq!(
        d.notes.entries[0].references,
        full.notes.entries[0].references
    );
    assert_eq!(format!("{:?}", d.blocks), format!("{:?}", full.blocks));
    let DisplayMath(m) = &d.blocks.last().unwrap().kind else {
        panic!()
    };
    assert_eq!(&src[m.raw.clone()], "$$x$$");
    let source = format!("---\ntitle: {}\n---\n正文", "x".repeat(65536));
    let d = MarkdownDoc::parse(&source);
    assert!(!matches!(d.blocks[0].kind, BlockKind::Frontmatter { .. }));
}
#[test]
fn mixed_money_and_math() {
    let src = r"预算 $5 到 $10，实付 \$9。公式 $a\_b*c$，<kbd>$x$</kbd> 后 $$z$$。";
    let d = MarkdownDoc::parse(src);
    let formulas: Vec<_> = parts(&d)
        .iter()
        .filter_map(|s| s.style.math.as_ref().map(|m| m.body.as_str()))
        .collect();
    assert_eq!(formulas, [r"a\_b*c", "z"]);
    let revealed = reveal_line(src, 0..src.len(), parts(&d));
    assert_eq!(plain_text(&revealed), src);
    assert!(revealed.iter().all(|s| s.style.math.is_none()));
}

#[test]
fn image_sources_and_obsidian_sizes() {
    let src = r#"前 [![[图.png|别名|right|480]]](reader:book "跳转") ![图|left|320x90](C:\_图\a.png "原图") ![UNC](\\server\share\图.jpg) <a href='file:///C:/a'><img src='data:image/png;base64,A' title='缩略'></a> 后"#;
    let d = MarkdownDoc::parse(src);
    let spans: Vec<_> = parts(&d)
        .iter()
        .filter(|s| s.style.image.is_some())
        .collect();
    let images: Vec<_> = spans
        .iter()
        .map(|s| s.style.image.as_ref().unwrap())
        .collect();
    assert_eq!(images.len(), 4, "{d:?}");
    assert_eq!(
        &src[spans[0].source_range.clone()],
        "![[图.png|别名|right|480]]"
    );
    assert_eq!(spans[0].style.link_title.as_deref(), Some("跳转"));
    assert_eq!(
        (
            images[0].url.as_str(),
            images[0].alt.as_str(),
            images[0].width,
            images[0].align,
            images[0].link.as_deref()
        ),
        (
            "图.png",
            "别名",
            Some(480),
            Some(HtmlAlign::Right),
            Some("reader:book")
        )
    );
    assert_eq!(
        (
            images[1].url.as_str(),
            images[1].title.as_str(),
            images[1].width,
            images[1].height,
            images[1].align
        ),
        (
            r"C:\_图\a.png",
            "原图",
            Some(320),
            Some(90),
            Some(HtmlAlign::Left)
        )
    );
    assert_eq!(images[2].url, r"\\server\share\图.jpg");
    assert_eq!(images[3].link.as_deref(), Some("file:///C:/a"));
    assert_eq!(images[3].url, "data:image/png;base64,A");
    for (input, expected) in [
        ("![[图片.png]]", None),
        ("![[图片.png|320]]", Some(320)),
        ("![alt|480](图片.png)", Some(480)),
    ] {
        let doc = MarkdownDoc::parse(input);
        assert!(
            matches!(&doc.blocks[0].kind, BlockKind::Image{url,width,..} if url=="图片.png" && *width==expected)
        );
    }
    let d = MarkdownDoc::parse("反引号 \u{60}![[x]]\u{60} \\![[x]] 及 [跳转](../a)");
    assert!(parts(&d).iter().all(|s| s.style.image.is_none()));
}
