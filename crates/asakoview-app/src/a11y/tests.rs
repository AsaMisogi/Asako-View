use super::*;

#[test]
fn inactive_frame_never_enters_body_pipeline() {
    let mut work = 0;
    for _ in 0..60 {
        assert!(
            activated(false, || {
                work += 1;
                Some(())
            })
            .is_none()
        );
    }
    assert_eq!(work, 0);
    assert!(
        activated(true, || {
            work += 1;
            Some(())
        })
        .is_some()
    );
    assert_eq!(work, 1);
}

fn row(s: &str) -> Line {
    Line::new(s.to_string(), |bytes| {
        let rect = Rect::new(bytes.start as f64, 0., bytes.end as f64, 20.);
        (bytes, rect)
    })
}
fn runs(line: &Line) -> Vec<Fragment> {
    fragments(
        line,
        TextDirection::LeftToRight,
        Rect::new(0., 0., 1e6, 30.),
        |r| r,
        None,
    )
}

#[test]
fn utf8_clusters_newlines_and_u8_limits() {
    let mix = "A中e\u{301}👩🏽‍💻🇨🇳\r\n";
    let r = runs(&row(mix));
    assert_eq!(r[0].node.character_lengths(), &[1, 3, 3, 15, 8, 2]);
    let text = format!("{}a{}", "中文 hello 🦋 ".repeat(300), "\u{301}".repeat(400));
    let parts = runs(&row(&text));
    assert!(parts.len() > 10);
    let mut all = String::new();
    for part in parts {
        let n = part.node;
        let value = n.value().unwrap();
        let lengths = n.character_lengths();
        assert!(lengths.len() <= 255);
        let mut bytes = 0;
        for &len in lengths {
            assert!(len > 0);
            bytes += len as usize;
            assert!(value.is_char_boundary(bytes));
        }
        assert_eq!(bytes, value.len());
        assert!(n.word_starts().is_sorted());
        assert!(
            n.word_starts()
                .iter()
                .all(|&i| (i as usize) < lengths.len())
        );
        assert_eq!(n.character_positions().unwrap().len(), lengths.len());
        assert_eq!(n.character_widths().unwrap().len(), lengths.len());
        all.push_str(value);
    }
    assert_eq!(all, text);
}

#[test]
fn selection_needs_every_run_and_both_endpoints() {
    let view = View::Extracted(DocumentId(42), 1);
    let line = row(&"a".repeat(700));
    let mut map: Vec<_> = runs(&line)
        .into_iter()
        .enumerate()
        .map(|(i, f)| (NodeId(i as u64 + 1), f.mapping))
        .collect();
    let s = selection(&map, 681, 11, view).unwrap();
    assert_eq!((s.anchor.node, s.focus.node), (NodeId(3), NodeId(1)));
    assert_eq!(actions::source(&map, s, view), Some((681, 11)));
    assert!(selection(&map, 0, 701, view).is_none());
    map.remove(1);
    assert!(selection(&map, 11, 681, view).is_none());
    assert!(actions::source(&map, s, view).is_none());
    map.pop();
    assert!(actions::source(&map, s, view).is_none());
}

#[test]
fn clipping_rebases_positions_and_leaves_offscreen_selection_unlocated() {
    let line = row("abcdef");
    let parts = fragments(
        &line,
        TextDirection::LeftToRight,
        Rect::new(1.5, 5., 4.5, 16.),
        |r| r,
        Some((6, 0)),
    );
    assert_eq!(parts.len(), 3);
    assert!(parts[0].node.bounds().is_none() && parts[2].node.bounds().is_none());
    let run = &parts[1].node;
    assert_eq!(run.bounds(), Some(Rect::new(1.5, 5., 4.5, 16.)));
    assert_eq!(run.character_positions().unwrap(), &[0., 0.5, 1.5, 2.5]);
    assert_eq!(run.character_widths().unwrap(), &[0.5, 1., 1., 0.5]);
}

#[test]
fn markdown_both_edges_are_inward_even_at_a_soft_wrap() {
    let raw = "**甲**[Link](https://example.org)`乙`";
    let mut spans = vec![];
    let mut value = String::new();
    let mut expected = vec![];
    for word in ["甲", "Link", "乙"] {
        let at = raw.find(word).unwrap();
        let src = at..at + word.len();
        let start = value.len();
        value.push_str(word);
        spans.push((start..value.len(), src.clone(), None));
        expected.push(src);
    }
    // Link 后半段换到下一视觉行；换行点不占源字节，也不生成 LF。
    let mut map = vec![];
    let mut joined = String::new();
    for (n, r) in [0..5, 5..value.len()].into_iter().enumerate() {
        let line = Line::new(value[r.clone()].to_owned(), |b| {
            (
                flow::source(&spans, 0, r.start + b.start..r.start + b.end),
                Rect::new(1., 1., 2., 2.),
            )
        });
        let part = runs(&line).pop().unwrap();
        map.push((NodeId(n as u64 + 1), part.mapping));
        joined.push_str(part.node.value().unwrap());
    }
    assert_eq!(joined, "甲Link乙");
    let view = View::Extracted(DocumentId(1), 0);
    for r in expected {
        let s = selection(&map, r.end, r.start, view).unwrap();
        assert_eq!(actions::source(&map, s, view), Some((r.end, r.start)));
    }
}
