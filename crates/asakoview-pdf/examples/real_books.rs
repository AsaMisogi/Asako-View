//! 运行：cargo run --release -p asakoview-pdf --example real_books -- 书一.pdf 书二.pdf
//! 时间包含跨线程往返，不含 DLL 首次绑定。指定的样本缺失时明确报错。
use anyhow::{Context, Result, ensure};
use asakoview_core::{tile::*, viewport::Rotation, *};
use asakoview_pdf::{Cancelled, PdfEngine};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

fn wait<T>(r: Reply<T>) -> Result<T> {
    r.recv_blocking()?
}
fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.
}

/// 从封面预览中选择靠中心、颜色较深的一格，不把找图或扫描像素的时间算成光栅时间。
/// 仅选完整的 512 × 512 格；白纸空白处是合法渲染，不应误用为校验目标。
fn sample(size: PageMetrics, base: &Raster) -> Result<Tile> {
    let level = Level::for_scale(64.);
    let k = level.scale() / TILE as f64;
    let cols = (size.width * k).floor() as u32;
    let rows = (size.height * k).floor() as u32;
    let tile = (0..rows)
        .flat_map(|row| (0..cols).map(move |col| Tile { row, col, level }))
        .min_by_key(|t| {
            let x = ((t.col as f64 + 0.5) / k / size.width * base.width as f64) as usize;
            let y = ((t.row as f64 + 0.5) / k / size.height * base.height as f64) as usize;
            let i = 4 * (y * base.width as usize + x);
            let light: u32 = base.bgra[i..i + 3].iter().map(|v| *v as u32).sum();
            light + (cols / 2).abs_diff(t.col) + (rows / 2).abs_diff(t.row)
        })
        .context("找不到完整瓦片")?;
    Ok(tile)
}
fn inspect(engine: &PdfEngine, path: &Path, query: &str) -> Result<()> {
    println!("\n{}  bytes={}", path.display(), path.metadata()?.len());
    let t = Instant::now();
    let info = wait(engine.open(path.into()))?;
    let open = ms(t);
    let size = info.pages[0];
    println!(
        "metadata={open:.3} ms  pages={}  outline={} (local={})  first={:.2}x{:.2} pt",
        info.pages.len(),
        info.outline.len(),
        info.outline.iter().filter(|v| v.page.is_some()).count(),
        size.width,
        size.height
    );
    let clock = ViewportClock::default();
    let key = RasterKey {
        document: info.id,
        page: 0,
        rotation: Rotation::R0,
        layer: Layer::Base {
            long_edge: BASE_LONG_EDGE,
        },
    };
    let t = Instant::now();
    let base = wait(engine.render(key, Priority::VisibleBase, clock.current()))?;
    let base_ms = ms(t);
    ensure!(
        base.bgra
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[..3] != [255; 3]),
        "封面为空白"
    );
    println!("Base={}x{} {base_ms:.3} ms", base.width, base.height);
    let tile = sample(size, &base)?;
    let key = RasterKey {
        layer: Layer::Detail(tile),
        ..key
    };
    let t = Instant::now();
    let raster = wait(engine.render(key, Priority::VisibleTile, clock.advance()))?;
    let tile_ms = ms(t);
    let pixels = raster.bgra.as_chunks::<4>().0.iter();
    let ink = pixels
        .clone()
        .filter(|p| p[3] != 0 && p[..3] != [255; 3])
        .count();
    let opaque = pixels.filter(|p| p[3] == 255).count();
    println!(
        "6400% tile=({},{}) {}x{} {tile_ms:.3} ms  non_white={ink} opaque={opaque} bytes={}",
        tile.col,
        tile.row,
        raster.width,
        raster.height,
        raster.bgra.len()
    );
    ensure!(
        raster.width == TILE
            && raster.height == TILE
            && ink > 0
            && opaque == 512 * 512
            && raster.bgra.len() == 1_048_576,
        "高清瓦片像素异常"
    );
    // 对照实验：重新打开独立文档，先画高清块，不借用刚才 Base 的页对象或解码缓存。
    // 此时 OS 文件缓存可能已热，因此称“新页”，而非“冷磁盘”。
    let fresh = wait(engine.open(path.into()))?;
    let t = Instant::now();
    let direct = wait(engine.render(
        RasterKey {
            document: fresh.id,
            ..key
        },
        Priority::VisibleTile,
        clock.current(),
    ))?;
    let first_ms = ms(t);
    ensure!(direct.bgra == raster.bgra, "新页与热页渲染不一致");
    println!("fresh 6400%={first_ms:.3} ms (same pixels)");
    wait(engine.close(fresh.id))?;
    let old = clock.current();
    clock.advance();
    ensure!(
        wait(engine.render(key, Priority::VisibleTile, old))
            .unwrap_err()
            .is::<Cancelled>()
    );
    let page = 20.min(info.pages.len()) - 1;
    let t = Instant::now();
    let text = wait(engine.page_text(info.id, page))?;
    let extract_ms = ms(t);
    let count = text.chars.len();
    let sel = text.selection(0..count.min(16)).context("无法提取选区")?;
    ensure!(text.text().starts_with(&sel));
    println!(
        "page={} text={count} boxes={} selection={} {extract_ms:.3} ms",
        page + 1,
        text.chars.iter().filter(|c| c.bounds.is_some()).count(),
        sel.chars().count()
    );
    // 先计时实时查询，确保首批计时不受同词全书检索预热。
    let t = Instant::now();
    let stream = engine.search_stream(info.id, query.into());
    let mut first_ms = None;
    let mut collected = Vec::new();
    let mut snippets = 0;
    while let Ok(batch) = stream.recv_blocking() {
        let batch = batch?;
        first_ms.get_or_insert_with(|| ms(t));
        ensure!(batch.excerpts.len() == batch.hits.len());
        snippets += batch.excerpts.iter().filter(|s| !s.is_empty()).count();
        collected.extend(batch.hits);
    }
    println!(
        "live first={first_ms:.3?} ms all={:.3} ms excerpts={snippets}/{}",
        ms(t),
        collected.len()
    );
    let t = Instant::now();
    let hits = wait(engine.search(info.id, query.into()))?;
    let search_ms = ms(t);
    println!(
        "query={query} hits={} pages={} rects={} first_page={:?} search={search_ms:.3} ms",
        hits.len(),
        hits.iter()
            .map(|v| v.page)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        hits.iter().map(|v| v.rects.len()).sum::<usize>(),
        hits.first().map(|m| m.page + 1)
    );
    // 同一本书、同一查询，验证边搜边看的页序和实际高亮框都没有变化。
    ensure!(collected.len() == hits.len());
    for (a, b) in collected.iter().zip(&hits) {
        ensure!(a.page == b.page && a.rects == b.rects);
    }
    wait(engine.close(info.id))?;
    Ok(())
}
fn main() -> Result<()> {
    let mut paths: Vec<_> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if paths.is_empty() {
        paths = std::env::var_os("ASAKOVIEW_REAL_BOOKS").map_or_else(
            || {
                ["samples/first.pdf", "samples/second.pdf"]
                    .into_iter()
                    .map(PathBuf::from)
                    .filter(|p| p.is_file())
                    .collect()
            },
            |list| std::env::split_paths(&list).collect(),
        );
    }
    ensure!(
        !paths.is_empty() && paths.iter().all(|p| p.is_file()),
        "样本不存在。用法：cargo run --release -p asakoview-pdf --example real_books -- <书一.pdf> [书二.pdf …]；也可设置 ASAKOVIEW_REAL_BOOKS 路径列表或放置 samples/first.pdf"
    );
    let query = std::env::var("ASAKOVIEW_SEARCH").unwrap_or_else(|_| "的".into());
    let t = Instant::now();
    let engine = PdfEngine::new()?;
    println!("DLL + worker={:.3} ms", ms(t));
    for path in paths {
        inspect(&engine, &path, &query)?;
    }
    Ok(())
}
