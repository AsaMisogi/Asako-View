use super::*;
use BlockKind::*;

#[test]
fn editor_preserves_every_gap_and_shifts_nested_task_positions() {
    for text in ["", "\n", "\n\n  \n", "甲\n\n\n乙\n", "# 甲\n\n- 乙\n\n\n"] {
        let doc = MarkdownDoc::for_editor(text);
        let lines: Vec<_> = doc
            .blocks
            .iter()
            .map(|b| &text[b.source_range.clone()])
            .collect();
        assert_eq!(lines.join("\n"), text);
    }
    let mut raw = String::from("# 题\n\n段落\n\n- [ ] 事项\n");
    let mut doc = MarkdownDoc::for_editor(&raw);
    for (range, s) in [(0..0, "😀\n\n"), (0..6, ""), (2..5, "标题")] {
        raw.replace_range(range.clone(), s);
        doc.edit_blocks(&raw, range, s.len());
        assert_eq!(
            format!("{:?}", doc.blocks),
            format!("{:?}", MarkdownDoc::for_editor(&raw).blocks)
        );
    }
}

#[test]
fn quote_table_task_and_ranges() {
    let src = "# **标题**\n\n> [!TIP] 提示标题\n> 这是正文\n\n- [ ] 检查\n  - [X] 子任务\n\n|甲|乙|\n|:--|--:|\n|A|B|\n";
    let doc = MarkdownDoc::parse(src);
    assert_eq!(doc.outline[0].title, "标题");
    assert_eq!(doc.blocks.len(), 4);
    let BlockQuote {
        callout: Some(c),
        blocks,
    } = &doc.blocks[1].kind
    else {
        panic!()
    };
    assert_eq!((c.kind, c.title.as_str()), (CalloutKind::Tip, "提示标题"));
    let Paragraph(p) = &blocks[0].kind else {
        panic!()
    };
    assert_eq!(plain_text(p), "这是正文");
    let List { items, .. } = &doc.blocks[2].kind else {
        panic!()
    };
    let task = items[0].task.as_ref().unwrap();
    assert_eq!(&src[task.source_range.clone()], "[ ]");
    let List { items, .. } = &items[0].blocks[1].kind else {
        panic!()
    };
    assert!(items[0].task.as_ref().unwrap().checked);
    let mut b = TextBuffer::new(src);
    assert!(task.toggle(&mut b));
    assert_eq!(b.text(), src.replace("[ ]", "[x]"));
    assert!(!task.toggle(&mut b));
    assert!(b.undo());
    assert_eq!(b.text(), src);
    let Table { alignments, rows } = &doc.blocks[3].kind else {
        panic!()
    };
    assert_eq!(alignments, &[Alignment::Left, Alignment::Right]);
    assert_eq!(plain_text(&rows[1][1]), "B");
}

#[test]
fn all_callouts_and_inline_styles() {
    for name in ["NOTE", "TIP", "CAUTION", "IMPORTANT", "WARNING"] {
        for title in ["", " 同行标题"] {
            let src = format!("> [!{name}]{title}\n> 正文\n");
            let doc = MarkdownDoc::parse(&src);
            let BlockQuote {
                callout: Some(note),
                blocks,
            } = &doc.blocks[0].kind
            else {
                panic!()
            };
            assert_eq!(note.title, title.trim());
            let Paragraph(p) = &blocks[0].kind else {
                panic!()
            };
            assert_eq!(plain_text(p), "正文");
        }
    }
    let doc = MarkdownDoc::parse(
        "==亮 **粗**== *斜* ~~删~~ `==码==` [跳](url)\n\n![](pic.png)\n\n---\n\n```rust\nlet x=1;\n```\n\n<div>HTML</div>\n",
    );
    let Paragraph(p) = &doc.blocks[0].kind else {
        panic!()
    };
    assert!(p.iter().any(|i| i.style.bold && i.style.highlight));
    assert!(p.iter().any(|i| i.style.italic));
    assert!(p.iter().any(|i| i.style.strike));
    assert!(p.iter().any(|i| i.style.code && !i.style.highlight));
    assert!(p.iter().any(|i| i.style.link.as_deref() == Some("url")));
    assert!(matches!(&doc.blocks[1].kind,Image {url,..} if url=="pic.png"));
    assert!(matches!(doc.blocks[2].kind, Rule));
    assert!(
        matches!(&doc.blocks[3].kind,CodeBlock {language,code} if language=="rust" && code=="let x=1;\n")
    );
    assert!(matches!(doc.blocks[4].kind, HtmlBlock(_)));
}

#[test]
fn real_book_if_present() -> anyhow::Result<()> {
    let path = std::path::Path::new(r"E:\学习\markdown切割工具\草稿\文学创作论-孙绍振著.md");
    if !path.try_exists()? {
        return Ok(());
    }
    let src = crate::encoding::load(path)?.text;
    let doc = MarkdownDoc::parse(&src);
    eprintln!(
        "文学创作论: {} 块，{} 条目录",
        doc.blocks.len(),
        doc.outline.len()
    );
    assert_eq!(doc.outline[0].title, "文学创作论");
    assert!(doc.outline.len() > 250 && doc.outline.iter().any(|i| i.title == "第一章 假定论"));
    assert!(doc.blocks.len() > 1000);
    let buf = TextBuffer::new(&src);
    for item in &doc.outline {
        assert_eq!(item.line, buf.line_of(item.byte_offset));
        assert!(src.is_char_boundary(item.byte_offset));
    }
    for block in &doc.blocks {
        assert!(src.get(block.source_range.clone()).is_some());
    }
    Ok(())
}

#[test]
fn revealed_inline_markers_round_trip_without_losing_styles() {
    let raw = "中文**粗体** *斜体* ~~删~~ ==亮== \u{60}grid\u{60} [链接](url)";
    let doc = MarkdownDoc::parse(raw);
    let Paragraph(parts) = &doc.blocks[0].kind else {
        panic!()
    };
    let visible = reveal_line(raw, 0..raw.len(), parts);
    assert_eq!(plain_text(&visible), raw);
    for part in &visible {
        assert_eq!(&raw[part.source_range.clone()], part.text);
        match part.text.as_str() {
            "粗体" => assert!(part.style.bold),
            "斜体" => assert!(part.style.italic),
            "删" => assert!(part.style.strike),
            "亮" => assert!(part.style.highlight),
            "grid" => assert!(part.style.code),
            "链接" => assert_eq!(part.style.link.as_deref(), Some("url")),
            _ => {}
        }
    }
    let markers = visible
        .iter()
        .filter(|s| s.style.marker)
        .map(|s| s.text.as_str())
        .collect::<String>();
    assert_eq!(markers, "******~~~~====\u{60}\u{60}[](url)");
}
