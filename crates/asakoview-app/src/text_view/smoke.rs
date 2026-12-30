//! --smoke-text 的额外验收在原测试完成后运行。所有夹具来自程序内置样本的
//! 临时副本，绝不把编辑、保存或测试图写进工作目录或用户笔记。
use super::*;
use crate::smoke::{click, draw, press, release, scroll_at, shortcut};
use anyhow::ensure;
use formatting::{Choice, Target};
use gpui::{Entity, EntityInputHandler};

pub(crate) fn start(
    root: &Entity<WorkspaceWindow>,
    w: &mut Window,
    cx: &mut App,
) -> anyhow::Result<()> {
    let dir = app(cx).data_dir.as_ref().unwrap().join("markdown-smoke");
    std::fs::create_dir_all(dir.join("assets"))?;
    std::fs::write(
        dir.join("assets/icon.svg"),
        include_bytes!("../../../../assets/icon.svg"),
    )?;
    let fixture = dir.join("数学与注释.md");
    let mut content = include_str!("../smoke/markdown.md").to_owned();
    // 同一围栏跨过若干万行，末行命中不得只展开第一屏。
    content = content.replace(
        "    println!",
        &("    // a line in the middle\n".repeat(20_000) + "    println!"),
    );
    std::fs::write(&fixture, content)?;
    std::fs::write(dir.join("README.md"), include_str!("../../../../README.md"))?;
    w.resize(size(px(1160.), px(850.)));
    root.update(cx, |v, cx| v.load_tabs(vec![fixture], None, w, cx));
    Ok(())
}
fn region(s: &TextSession, filter: impl Fn(&Follow) -> bool) -> Option<Point<Pixels>> {
    s.reading
        .regions
        .borrow()
        .iter()
        .find(|r| r.action.as_ref().is_some_and(&filter))
        .map(|r| r.bounds.center())
}
fn search(root: &Entity<WorkspaceWindow>, w: &mut Window, cx: &mut App, query: &str) {
    shortcut(w, cx, "ctrl-f");
    root.update(cx, |v, cx| v.replace_text_in_range(None, query, w, cx));
}
pub(crate) fn step(
    stage: &mut usize,
    root: &Entity<WorkspaceWindow>,
    id: TabId,
    w: &mut Window,
    cx: &mut App,
) -> anyhow::Result<bool> {
    let s = tab(cx, id).text().unwrap();
    let file = s.file.clone();
    let fixture = file.borrow();
    let text = fixture.buf.text();
    let md = fixture.preview.md.as_ref().unwrap();
    ensure!(!fixture.is_dirty(), "纯阅读改变了保存点");
    match *stage {
        60 => {
            ensure!(
                fixture.preview.outline.len() == 3 && md.anchors.contains_key("术语-1"),
                "文首或标题索引异常"
            );
            let equations=s.reading.regions.borrow().iter().filter(|r|matches!(&r.action,Some(Follow::Enlarge(a)) if matches!(a.key.source.content,mm::Content::Formula(..)))).count();
            let Some(p) = region(
                s,
                |a| matches!(a,Follow::Enlarge(asset) if matches!(asset.key.source.content,mm::Content::Diagram(..))),
            ) else {
                return Ok(false);
            };
            if equations < 3 {
                return Ok(false);
            }
            let before = s.flow.list.logical_scroll_top();
            let already_open = s.reading.viewing();
            drop(fixture);
            // 首次打开要异步生成高对比 SVG，等待灯箱自己的滑杆上屏再操作。
            // 不重复点击：第二次点击同一位置可能命中灯箱外侧而把它关闭。
            if !already_open {
                click(w, cx, p);
            }
            draw(w, cx);
            ensure!(
                tab(cx, id).text().unwrap().reading.viewing(),
                "图表点击未放大"
            );
            if root.read(cx).probes[crate::smoke::MD_ZOOM].get().size.width <= px(0.) {
                return Ok(false);
            }
            scroll_at(w, cx, p, false, 1.);
            draw(w, cx);
            ensure!(
                tab(cx, id)
                    .text()
                    .unwrap()
                    .reading
                    .viewer
                    .as_ref()
                    .is_some_and(|v| matches!(v.zoom, media::ViewerZoom::Free(_))),
                "滚轮未改变查看器倍率"
            );
            // 使用本帧轨道坐标操作真实滑杆，向右拖四分之一轨道应从原大放至约四倍。
            let track = root.read(cx).probes[crate::smoke::MD_ZOOM].get();
            ensure!(track.size.width > px(60.), "缩放轨道没有上屏");
            let end = track.center() + point(track.size.width / 4., px(0.));
            crate::smoke::drag_strip(w, cx, track.center(), end);
            draw(w, cx);
            let z = tab(cx, id)
                .text()
                .unwrap()
                .reading
                .viewer
                .as_ref()
                .and_then(|v| match v.zoom {
                    media::ViewerZoom::Free(z) => Some(z),
                    _ => None,
                });
            ensure!(
                z.is_some_and(|n| (n - 4.).abs() < 0.15),
                "大图滑杆拖动后倍率错误 {z:?}"
            );
            shortcut(w, cx, "escape");
            draw(w, cx);
            let s = tab(cx, id).text().unwrap();
            ensure!(!s.reading.viewing() && s.flow.list.logical_scroll_top() == before);
            println!(
                "Markdown · 浅/深色独立键，中文公式、展示式与 Mermaid 实际上屏，指针缩放 / 拖动滑杆至 400% / Esc 回位"
            );
        }
        61 => {
            let note = md.notes.get("a").unwrap();
            let second = note.references[1].raw.start;
            let def = note.definition.raw.start;
            let p = region(s, |a| matches!(a,Follow::Note(n) if *n==second))
                .ok_or_else(|| anyhow::anyhow!("未绘制脚注"))?;
            drop(fixture);
            press(w, cx, p, MouseButton::Left, 1);
            ensure!(tab(cx, id).flow().unwrap().head != def, "按下不应跳转");
            release(w, cx, p, 1);
            let s = tab(cx, id).text().unwrap();
            ensure!(
                s.flow.head == def && s.reading.back(def) == 1,
                "未记住第二处引用"
            );
        }
        62 => {
            if s.flow.jump.is_some() {
                return Ok(false);
            }
            let n = md.notes.get("a").unwrap();
            let at = n.definition.raw.start;
            let second = n.references[1].raw.start;
            let r = s
                .reading
                .regions
                .borrow()
                .iter()
                .find(|r| r.raw.start == at)
                .map(|r| r.bounds);
            let Some(b) = r else { return Ok(false) };
            drop(fixture);
            click(w, cx, b.origin + point(px(46.), px(22.)));
            ensure!(
                tab(cx, id).flow().unwrap().head == second,
                "未从定义精确返回"
            );
            println!("Markdown · 重复脚注松手跳转、定义按钮返回第二处引用");
        }
        63 => {
            if s.flow.jump.is_some() {
                return Ok(false);
            }
            drop(fixture);
            search(root, w, cx, "折叠深处的说明");
        }
        64 | 65 => {
            if s.flow.pending.is_some() || s.flow.reveal {
                return Ok(false);
            }
            // 第一次 paint 取得虚拟代码行的真实坐标并重锚，下一帧才有目标字形。
            drop(fixture);
            draw(w, cx);
            let s = tab(cx, id).text().unwrap();
            let q = if *stage == 64 {
                "折叠深处的说明"
            } else {
                "代码末端命中"
            };
            ensure!(
                s.selected() == q
                    && s.flow
                        .geometry
                        .borrow()
                        .iter()
                        .any(|h| h.line.text.contains(q)
                            && s.flow.list.viewport_bounds().contains(&h.origin)),
                "搜索没有展开目标：{q}, selected={}, top={:?}, head={}, geometry={}",
                s.selected(),
                s.flow.list.logical_scroll_top(),
                s.flow.head,
                s.flow.geometry.borrow().len()
            );
            ensure!(s.flow.geometry.borrow().len() < 180, "长代码失去虚拟化");
            shortcut(w, cx, "escape");
            if *stage == 64 {
                search(root, w, cx, "代码末端命中");
            } else {
                let s = tab_mut(cx, id).text_mut().unwrap();
                let pos = file.borrow().buf.text().find("| 名称").unwrap();
                s.jump_markdown(pos);
            }
        }
        66 => {
            if s.flow.jump.is_some() {
                return Ok(false);
            }
            let Some(rect) = s
                .reading
                .regions
                .borrow()
                .iter()
                .find(|r| r.limit.0 > 0.)
                .map(|r| r.bounds)
            else {
                return Ok(false);
            };
            let path = fixture.path.clone().unwrap();
            ensure!(std::fs::read_to_string(&path)?.replace("\r\n", "\n") == text);
            drop(fixture);
            let p = rect.center();
            w.dispatch_event(
                gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                    position: p,
                    delta: gpui::ScrollDelta::Pixels(point(px(-84.), px(0.))),
                    ..Default::default()
                }),
                cx,
            );
            draw(w, cx);
            let s = tab_mut(cx, id).text_mut().unwrap();
            ensure!(
                s.reading
                    .local(file.borrow().buf.text().find("| 名称").unwrap())
                    .x
                    > 0.,
                "宽表横滚未生效"
            );
            println!("Markdown · details 和 2 万行代码命中展开，宽表局部横滚，浏览未修改原文件");
            let pos = file.borrow().buf.text().find("![双笺]").unwrap();
            s.jump_markdown(pos);
        }
        67 => {
            if s.flow.jump.is_some() {
                return Ok(false);
            }
            let pos = text.find("![双笺]").unwrap();
            let rect = |cx: &App| {
                tab(cx, id)
                    .text()
                    .unwrap()
                    .reading
                    .regions
                    .borrow()
                    .iter()
                    .find(|r| r.raw.start == pos && matches!(r.action, Some(Follow::Enlarge(_))))
                    .map(|r| r.bounds)
            };
            let Some(before) = rect(cx) else {
                return Ok(false);
            };
            if !s
                .reading
                .photo_at(before.center())
                .is_some_and(|a| a.photo.as_ref().unwrap().loaded)
            {
                return Ok(false);
            }
            let h = s.flow.list.viewport_bounds().size.height;
            let anchor = text.find("文学").unwrap();
            let path = fixture.path.clone().unwrap();
            drop(fixture);
            ensure!(
                before.size.height <= h * 0.38 + px(1.) && before.size.height > px(40.),
                "预览未限高 {before:?}"
            );
            let handle = before.bottom_right() - point(px(8.), px(8.));
            crate::smoke::hover(w, cx, handle);
            draw(w, cx);
            crate::smoke::drag_strip(w, cx, handle, handle + point(px(48.), px(48.)));
            draw(w, cx);
            let enlarged = rect(cx).ok_or_else(|| anyhow::anyhow!("拖拽后图片离开视口"))?;
            ensure!(
                enlarged.size.width > before.size.width + px(30.)
                    && (enlarged.size.width - enlarged.size.height).abs() < px(2.),
                "图片拖柄失效 {before:?} -> {enlarged:?}"
            );
            // 编辑中的选区和输入法都必须留在原处，轻点角柄与图面同样进入查看器。
            let s = tab_mut(cx, id).text_mut().unwrap();
            s.flow.anchor = anchor + "文学".len();
            s.flow.head = anchor;
            s.bind_inline(&file.borrow());
            let selection = s.flow.range();
            let scroll = s.flow.list.logical_scroll_top();
            s.flow.marked = Some(selection.clone());
            let handle = enlarged.bottom_right() - point(px(8.), px(8.));
            press(w, cx, handle, MouseButton::Left, 1);
            ensure!(tab(cx, id).flow().unwrap().marked.as_ref() == Some(&selection));
            release(w, cx, handle, 1);
            draw(w, cx);
            ensure!(
                tab(cx, id).text().unwrap().reading.viewing(),
                "编辑中轻点角柄未放大"
            );
            let input = root.read(cx).text_input.clone();
            input.update(cx, |v, cx| {
                v.replace_and_mark_text_in_range(None, "穿透", None, w, cx)
            });
            for key in ["ctrl-a", "ctrl-x", "ctrl-v", "ctrl-z"] {
                shortcut(w, cx, key);
            }
            shortcut(w, cx, "escape");
            draw(w, cx);
            let s = tab_mut(cx, id).text_mut().unwrap();
            ensure!(
                !s.reading.viewing()
                    && s.flow.range() == selection
                    && s.flow.marked.as_ref() == Some(&selection)
            );
            ensure!(
                s.flow.list.logical_scroll_top() == scroll && !file.borrow().is_dirty(),
                "查看器改变了正文或阅读位置"
            );
            s.flow.marked = None;
            let linked = s
                .reading
                .regions
                .borrow()
                .iter()
                .find_map(|r| match &r.action {
                    Some(Follow::Enlarge(a))
                        if a.photo.as_ref().is_some_and(|p| p.link.is_some()) =>
                    {
                        Some(r.bounds.center())
                    }
                    _ => None,
                })
                .ok_or_else(|| anyhow::anyhow!("未绘制链接套图"))?;
            click(w, cx, linked);
            draw(w, cx);
            ensure!(
                tab(cx, id).text().unwrap().reading.viewing(),
                "链接套图劫持单击"
            );
            shortcut(w, cx, "escape");
            draw(w, cx);
            println!(
                "Markdown · 38% 限高、拖柄缩放、编辑中轻点与链接套图放大、IME/快捷键隔离、关闭原位"
            );
            let target = Target::capture(id, cx).unwrap();
            root.update(cx, |v, cx| {
                v.format_markdown(
                    target,
                    Choice::Apply(asakoview_text::format::Format::Bold),
                    w,
                    cx,
                )
            });
            let s = tab(cx, id).text().unwrap();
            ensure!(s.flow.anchor > s.flow.head && file.borrow().buf.text().contains("**文学**"));
            shortcut(w, cx, "ctrl-z");
            ensure!(!file.borrow().is_dirty(), "格式化撤销没有还原保存点");
            let target = Target::capture(id, cx).unwrap();
            root.update(cx, |v, cx| v.format_markdown(target, Choice::Grid, w, cx));
            draw(w, cx);
            ensure!(tab(cx, id).text().unwrap().reading.menu.is_some());
            root.update(cx, |v, cx| {
                v.format_markdown(
                    target,
                    Choice::Apply(asakoview_text::format::Format::Table {
                        rows: 8,
                        columns: 10,
                    }),
                    w,
                    cx,
                )
            });
            ensure!(file.borrow().is_dirty());
            shortcut(w, cx, "ctrl-z");
            ensure!(!file.borrow().is_dirty(), "插表无法一次撤销");
            root.update(cx, |v, cx| {
                v.load_tabs(vec![path.with_file_name("README.md")], None, w, cx)
            });
        }
        _ => {
            ensure!(fixture.path.as_ref().unwrap().ends_with("README.md"));
            if region(s,|a|matches!(a,Follow::Enlarge(asset) if matches!(asset.key.source.content,mm::Content::External(..)))).is_none(){return Ok(false)}
            ensure!(
                s.flow
                    .geometry
                    .borrow()
                    .iter()
                    .any(|h| h.line.text.contains("AsakoView"))
            );
            println!("Markdown · 反选格式化和一次撤销、项目 README 与图标上屏 OK");
            return Ok(true);
        }
    }
    *stage += 1;
    Ok(false)
}
