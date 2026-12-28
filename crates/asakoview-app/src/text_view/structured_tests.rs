//! 独立真窗回归测试。GPUI 消息循环在一个进程只能启动一次，需单独执行。
//! 使用临时文档与隔离 AppState，不加载个人配置、不使用系统剪贴板。
use super::*;
use anyhow::{Context as _, ensure};
use gpui::EntityInputHandler;
use std::cell::RefCell;

#[test]
#[ignore = "独立运行 GPUI 消息循环: cargo test -p asakoview-app structured_roundtrip -- --ignored"]
fn structured_roundtrip() -> anyhow::Result<()> {
    let result = Rc::new(RefCell::new(None));
    let done = result.clone();
    gpui_platform::application()
        .with_assets(icons::Assets)
        .run(move |cx| {
            cx.set_global(AppState::new(true));
            state(cx).config.reduce_motion = true;
            let open = open_window(None, None, false, cx);
            cx.spawn(async move |cx| {
                let status = exercise(open, cx).await;
                *done.borrow_mut() = Some(status);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    result.take().context("真窗测试未结束")?
}

/// 先验证编辑和查找，再落盘检验实际编码、重分类及大表滚动。
async fn exercise(
    open: gpui::Task<anyhow::Result<gpui::WindowHandle<WorkspaceWindow>>>,
    cx: &mut gpui::AsyncApp,
) -> anyhow::Result<()> {
    let window = open.await?;
    let tmp = tempfile::tempdir()?;
    let csv = tmp.path().join("交付清单.csv");
    let json = tmp.path().join("订单.json");
    let xml = tmp.path().join("书目.xml");
    let data = "订单,名称,类别,数量,交付日期,备注\n00123,青瓷,家居,32,2026-01-08,\"一层, 北侧\"\n00124,水墨,画册,16,2026-02-15,保留包装\n00125,琥珀,摆件,24,2026-03-10,加急\n";
    let raw = r#"{"name":"城市书房","open":true,"staff":12,"address":{"city":"香港","street":"西营盘","floor":2},"notes":null,"titles":["银河铁道之夜","夏目漱石","浮生六记"],"title":"四季","title":"续篇"}"#;
    std::fs::write(&csv, data)?;
    std::fs::write(&json, raw)?;
    std::fs::write(
        &xml,
        "<root xmlns:p='urn:library'><p:book id='0123'><name>四季</name></p:book><p:book id='0234'/></root>",
    )?;
    let files = [csv, json, xml].map(|p| Rc::new(RefCell::new(TextFile::load(Some(p)).unwrap())));
    let (wh, ids, input) = window.update(cx, |v, w, cx| {
        w.resize(size(px(1120.), px(740.)));
        let ids = files.each_ref().map(|file| {
            v.add_text(file.clone(), true, false, None, w, cx);
            v.nav.reading().unwrap()
        });
        v.activate(ids[0], w, cx);
        w.focus(&v.focus, cx);
        (w.window_handle(), ids, v.text_input.clone())
    })?;
    cx.background_executor()
        .timer(Duration::from_millis(120))
        .await;
    wh.update(cx, |_, w, cx| test_input::draw(w, cx))?;
    let key = |k: &'static str, cx: &mut gpui::AsyncApp| {
        wh.update(cx, |_, w, cx| {
            w.dispatch_keystroke(gpui::Keystroke::parse(k).unwrap(), cx);
            test_input::draw(w, cx);
        })
        .unwrap();
    };
    let table = ids[0];
    window.update(cx, |v, w, cx| {
        assert_eq!(tab(cx, table).mode_labels(), [tr("表格"), tr("源码")]);
        assert!(v.supports(Cmd::Mode, cx));
        assert!(v.focus.is_focused(w));
    })?;
    key("down", cx);
    key("right", cx);
    key("a", cx);
    ensure!(
        files[0].borrow().buf.text().contains("00123,a,家居"),
        "直接输入未提交: {}",
        files[0].borrow().buf.text()
    );
    wh.update(cx, |_, w, cx| {
        input.update(cx, |e, cx| {
            e.replace_and_mark_text_in_range(None, "zhong", Some(5..5), w, cx);
            e.replace_text_in_range(None, "中", w, cx);
        });
    })?;
    key("shift-enter", cx);
    key("b", cx);
    key("tab", cx);
    ensure!(
        files[0]
            .borrow()
            .buf
            .text()
            .contains("00123,\"a中\nb\",家居"),
        "格内 IME/换行异常: {}",
        files[0].borrow().buf.text()
    );
    key("shift-tab", cx);
    key("ctrl-e", cx);
    window.update(cx, |_, _, cx| {
        let s = tab(cx, table).text().unwrap();
        assert_eq!(s.mode, ViewMode::Source);
        assert_eq!(
            s.flow.head,
            files[0].borrow().buf.text().find("\"a中").unwrap()
        );
    })?;
    key("ctrl-e", cx);
    window.update(cx, |_, _, cx| {
        assert_eq!(tab(cx, table).text().unwrap().structured.cell, (1, 1))
    })?;
    key("ctrl-z", cx);
    ensure!(files[0].borrow().buf.text() == data, "整格撤销没有恢复原文");
    // Ctrl+F 使用解转义值，冻结标题后仍应跳到真实的第二条数据。
    window.update(cx, |v, w, cx| {
        let s = tab_mut(cx, table).text_mut().unwrap();
        s.structured.header = true;
        s.refresh_grid();
        v.act(Cmd::Search, w, cx);
        v.field.set("水墨");
        v.search(false, cx);
    })?;
    let start = Instant::now();
    while window.update(cx, |_, _, cx| {
        tab(cx, table).flow().unwrap().pending.is_some()
    })? {
        ensure!(start.elapsed() < Duration::from_secs(5), "表格查找超时");
        cx.background_executor()
            .timer(Duration::from_millis(15))
            .await;
    }
    window.update(cx, |v, _, cx| {
        let s = tab_mut(cx, table).text_mut().unwrap();
        assert_eq!(s.structured.cell, (2, 1));
        s.structured.filtered = true;
        s.refresh_grid();
        assert_eq!(s.grid_row_number(0), Some(2));
        assert_eq!(s.flow.list.item_count(), 1);
        v.close_find(cx);
    })?;
    for &id in &[ids[1], ids[2]] {
        window.update(cx, |v, w, cx| {
            v.activate(id, w, cx);
            w.focus(&v.focus, cx);
        })?;
        wh.update(cx, |_, w, cx| test_input::draw(w, cx))?;
        let file = window.update(cx, |_, _, cx| tab(cx, id).text().unwrap().file.clone())?;
        let before = file.borrow().buf.text().to_owned();
        window.update(cx, |v, w, cx| {
            v.act(Cmd::Search, w, cx);
            v.field
                .set(if id == ids[1] { "/address/city" } else { "@id" });
            v.search(false, cx);
        })?;
        let start = Instant::now();
        while window.update(cx, |_, _, cx| tab(cx, id).flow().unwrap().pending.is_some())? {
            ensure!(start.elapsed() < Duration::from_secs(5), "查找超时");
            cx.background_executor()
                .timer(Duration::from_millis(15))
                .await;
        }
        window.update(cx, |v, _, cx| {
            let s = tab(cx, id).text().unwrap();
            assert!(
                !s.flow.hits.is_empty(),
                "查找失败: {} {:?}, 问题 {:?}, 查询 {} 模式 {:?}",
                id,
                s.file.borrow().rich,
                s.file.borrow().preview.problem,
                s.flow.query,
                s.mode
            );
            assert_eq!(s.selected(), if id == ids[1] { "香港" } else { "0123" });
            v.close_find(cx);
            tree_view::format_document(id, true, cx);
        })?;
        let start = Instant::now();
        while !file.borrow().fresh() || !file.borrow().buf.is_dirty() {
            ensure!(start.elapsed() < Duration::from_secs(5), "排版超时");
            cx.background_executor()
                .timer(Duration::from_millis(15))
                .await;
        }
        ensure!(file.borrow().buf.text().contains('\n'));
        let pretty = file.borrow().buf.text().to_owned();
        window.update(cx, |_, _, cx| tree_view::format_document(id, false, cx))?;
        let start = Instant::now();
        while !file.borrow().fresh() || file.borrow().buf.text() == pretty {
            ensure!(start.elapsed() < Duration::from_secs(5), "压缩超时");
            cx.background_executor()
                .timer(Duration::from_millis(15))
                .await;
        }
        ensure!(file.borrow().buf.text() == before, "压缩未还原紧凑原文");
        key("ctrl-z", cx);
        ensure!(file.borrow().buf.text() == pretty, "压缩未单步撤销");
        key("ctrl-z", cx);
        ensure!(file.borrow().buf.text() == before, "排版撤销没有恢复原文");
    }
    // 真正走异步写盘和路径重分类：即使正文修订不变也不能沿用旧索引。
    for (idx, name, route) in [
        (0, "表格.txt", RichViewKind::Text),
        (0, "恢复.csv", RichViewKind::Delimited(b',')),
        (0, "保留原分隔符.tsv", RichViewKind::Delimited(b'\t')),
        (1, "错误类型.xml", RichViewKind::XmlTree),
        (1, "恢复.json", RichViewKind::JsonTree),
    ] {
        let path = tmp.path().join(name);
        let file = files[idx].clone();
        let original = file.borrow().buf.text().to_owned();
        let previous = file.borrow().parse_key();
        window.update(cx, |v, w, cx| {
            v.activate(ids[idx], w, cx);
            text_editor::rebuild(&file, cx);
            v.write_text(
                ids[idx],
                file.clone(),
                save::Destination {
                    path: path.clone(),
                    baseline: None,
                },
                None,
                w,
                cx,
            );
        })?;
        let start = Instant::now();
        while file.borrow().saving || !file.borrow().fresh() {
            ensure!(start.elapsed() < Duration::from_secs(5), "另存重分类超时");
            cx.background_executor()
                .timer(Duration::from_millis(15))
                .await;
        }
        ensure!(file.borrow().parse_key() != previous && file.borrow().rich == route);
        ensure!(std::fs::read(&path)? == original.as_bytes());
        match route {
            RichViewKind::Delimited(_) => {
                ensure!(file.borrow().preview.table.as_ref().unwrap().sep == b',')
            }
            RichViewKind::XmlTree => ensure!(file.borrow().preview.problem.is_some()),
            RichViewKind::JsonTree => ensure!(file.borrow().preview.tree.is_some()),
            _ => ensure!(file.borrow().preview.table.is_none()),
        }
    }
    // 在独立真窗中抽样超宽表稳态帧开销，不把构建索引算进滚动时间。
    let path = tmp.path().join("wide.tsv");
    let line = "1\t".repeat(199) + "1\n";
    std::fs::write(&path, line.repeat(50_000))?;
    let wide = Rc::new(RefCell::new(TextFile::load(Some(path))?));
    let id = window.update(cx, |v, w, cx| {
        v.add_text(wide, true, false, None, w, cx);
        let id = v.nav.reading().unwrap();
        let s = tab_mut(cx, id).text_mut().unwrap();
        s.first_col = 187;
        s.flow.reveal = false;
        s.flow.scroll(25000);
        id
    })?;
    wh.update(cx, |_, w, cx| {
        test_input::draw(w, cx);
        let mut elapsed = vec![];
        for _ in 0..60 {
            let start = Instant::now();
            tab(cx, id).flow().unwrap().list.scroll_by(px(38.));
            test_input::draw(w, cx);
            elapsed.push(start.elapsed());
        }
        elapsed.sort();
        eprintln!(
            "50k × 200 · GPUI layout+draw p50 {:?} p95 {:?}",
            elapsed[30], elapsed[56]
        );
    })?;
    window.update(cx, |v, w, cx| {
        let s = tab(cx, id).text().unwrap();
        let mut config = AppConfig::default();
        assert!(s.remember(&mut config));
        let restored = TextSession::new(s.file.clone(), &config, true);
        assert!(restored.structured.cell.0 >= 25000);
        assert_eq!(restored.structured.cell.1, 187);
        v.pair(Some(table), w, cx);
    })?;
    wh.update(cx, |_, w, cx| test_input::draw(w, cx))?;
    // 真正从分栏拆出标签。新窗必须接管同一文件和撤销历史，而不是重新读盘。
    let (owner, cell) = window.update(cx, |v, w, cx| {
        assert!(v.split.is_some());
        let e = tab(cx, table);
        let previous = (e.owner, e.text().unwrap().structured.cell);
        v.tear(table, point(px(128.), px(72.)), w, cx);
        previous
    })?;
    let start = Instant::now();
    while window.update(cx, |v, _, _| v.transferring.is_some())? {
        ensure!(start.elapsed() < Duration::from_secs(5), "拆窗超时");
        cx.background_executor()
            .timer(Duration::from_millis(15))
            .await;
    }
    let moved = window.update(cx, |v, _, cx| {
        let entry = tab(cx, table);
        let s = entry.text().unwrap();
        !v.nav.tabs.contains(&table)
            && owner != entry.owner
            && Rc::ptr_eq(&s.file, &files[0])
            && s.grid()
            && s.structured.cell == cell
    })?;
    ensure!(moved, "拆窗丢失文件身份或单元格定位");
    Ok::<_, anyhow::Error>(())
}
