//! 所有分隔符都对解码后的字段重新引用。按记录编码，BOM 只写一次。
//! JSON 原树走词法片段，既不舍入大整数，也不合并重复键。
use super::*;
use asakoview_text::tree_doc::{Kind, TreeDoc};
use serde_json::{Value, json};
use std::fmt::Write as _;
struct Text {
    out: BufWriter<File>,
    enc: TextEncoding,
    crlf: bool,
}
impl Text {
    fn new(path: &Path, o: &Options) -> Result<Self> {
        use TextEncoding::*;
        let mut out = BufWriter::new(File::create_new(path)?);
        let enc = o.encoding;
        match enc {
            Utf8Bom => out.write_all(b"\xef\xbb\xbf")?,
            Utf16Le => out.write_all(b"\xff\xfe")?,
            Utf16Be => out.write_all(b"\xfe\xff")?,
            _ => {}
        }
        Ok(Self {
            out,
            enc,
            crlf: o.crlf,
        })
    }
    fn put(&mut self, text: &str) -> Result<()> {
        use TextEncoding::*;
        let mut s = lf(text);
        if self.crlf {
            s = s.replace('\n', "\r\n")
        }
        match self.enc {
            Utf8 | Utf8Bom => self.out.write_all(s.as_bytes())?,
            Utf16Le | Utf16Be => {
                for u in s.encode_utf16() {
                    let bytes = if self.enc == Utf16Le {
                        u.to_le_bytes()
                    } else {
                        u.to_be_bytes()
                    };
                    self.out.write_all(&bytes)?;
                }
            }
            enc => {
                let (data, _, loss) = enc.codec().encode(&s);
                ensure!(!loss, tr("当前编码无法表示部分字符，请使用 UTF-8"));
                self.out.write_all(&data)?;
            }
        }
        Ok(())
    }
    fn finish(mut self) -> Result<()> {
        self.out.flush()?;
        self.out.get_ref().sync_all()?;
        Ok(())
    }
}
pub fn text(j: &Job, pages: impl IntoIterator<Item = (usize, String)>) -> Result<()> {
    let mut w = Text::new(&j.file, j.o)?;
    let mut nonempty = false;
    for (at, (n, page)) in pages.into_iter().enumerate() {
        j.progress.check()?;
        if at > 0 {
            w.put(if j.o.split == 1 { "\n\u{c}\n" } else { "\n\n" })?
        }
        if j.o.split == 2 {
            w.put(&format!("—— {n} ——\n"))?;
        }
        nonempty |= !page.is_empty();
        w.put(&page)?;
    }
    ensure!(nonempty, tr("没有可提取的文字，请改选整页图片"));
    w.finish()
}
fn csv(j: &Job, grid: &Grid, path: &Path) -> Result<()> {
    let o = j.o;
    let mut out = Text::new(path, o)?;
    let mut row = String::new();
    for (at, r) in grid.rows.iter().enumerate().skip(usize::from(!o.headers)) {
        if at % 256 == 0 {
            j.progress.page(at + 1, grid.rows.len())?;
        }
        row.clear();
        for (i, v) in r.iter().enumerate() {
            if i > 0 {
                row.push(o.sep)
            }
            if o.quotes || v.contains([o.sep, '\n', '\r', '"']) {
                row.push('"');
                row.push_str(&v.replace('"', "\"\""));
                row.push('"');
            } else {
                row.push_str(v)
            }
        }
        row.push('\n');
        out.put(&row)?;
    }
    out.finish()
}
fn pretty(value: &Value, indent: usize) -> Result<String> {
    if indent == 0 {
        return Ok(serde_json::to_string(value)?);
    }
    let mut out = vec![];
    let fmt = serde_json::ser::PrettyFormatter::with_indent(&b"    "[..indent]);
    serde::Serialize::serialize(
        value,
        &mut serde_json::Serializer::with_formatter(&mut out, fmt),
    )?;
    Ok(String::from_utf8(out)?)
}
fn records(j: &Job, items: impl IntoIterator<Item = Value>) -> Result<()> {
    let o = j.o;
    let mut out = BufWriter::new(File::create_new(&j.file)?);
    let n = if o.jsonl { 0 } else { o.indent };
    let pad = " ".repeat(n);
    if !o.jsonl {
        write!(out, "[")?;
    }
    for (i, item) in items.into_iter().enumerate() {
        j.progress.check()?;
        if !o.jsonl && i > 0 {
            write!(out, ",")?;
        }
        let s = pretty(&item, n)?;
        if n > 0 {
            for line in s.lines() {
                write!(out, "\n{pad}{line}")?;
            }
        } else {
            write!(out, "{s}")?;
        }
        if o.jsonl {
            writeln!(out)?;
        }
    }
    if !o.jsonl {
        if n > 0 {
            writeln!(out)?;
        }
        write!(out, "]")?;
    }
    out.flush()?;
    Ok(())
}
fn tree(text: &str) -> Result<TreeDoc> {
    TreeDoc::json(text).map_err(|e| anyhow::anyhow!("{}:{} {}", e.line, e.column, e.message))
}
pub fn native(j: &Job, f: &Flow) -> Result<()> {
    let text = &f.text;
    if f.rich == RichViewKind::XmlTree {
        let doc = TreeDoc::xml(text)
            .map_err(|e| anyhow::anyhow!("{}:{} {}", e.line, e.column, e.message))?;
        return records(j,doc.nodes.iter().enumerate().map(|(i,n)|json!({"kind":format!("{:?}",n.kind),"name":doc.name(text,i),"parent":n.parent,"value":if n.child_count==0{doc.value(text,i).to_string()}else{String::new()}})));
    }
    let doc = tree(text)?;
    let mut out = BufWriter::new(File::create_new(&j.file)?);
    if j.o.jsonl && doc.nodes[0].kind == Kind::Array {
        for i in doc.children(0) {
            j.progress.check()?;
            let v = &text[doc.nodes[i].value_span.clone()];
            writeln!(
                out,
                "{}",
                tree(v)?
                    .format(v, false)
                    .map_err(|e| anyhow::anyhow!(e.message))?
            )?;
        }
    } else {
        let n = if j.o.jsonl { 0 } else { j.o.indent };
        let data = doc
            .format(text, n != 0)
            .map_err(|e| anyhow::anyhow!(e.message))?;
        if n == 4 {
            for (i, line) in data.lines().enumerate() {
                if i > 0 {
                    writeln!(out)?;
                }
                write!(
                    out,
                    "{}{line}",
                    " ".repeat(line.len() - line.trim_start().len())
                )?;
            }
        } else {
            write!(out, "{data}")?;
        }
        if j.o.jsonl {
            writeln!(out)?;
        }
    }
    out.flush()?;
    Ok(())
}
pub fn manifest(j: &Job, pages: &mut Pages, ids: &[usize]) -> Result<()> {
    let mut rows = vec![];
    for (at, &i) in ids.iter().enumerate() {
        j.progress.page(at + 1, ids.len())?;
        let img = pages.image(i, j)?;
        let mut v = json!({"width":img.width(),"height":img.height()});
        if j.o.meta {
            v["frame"] = json!(i + 1);
            v["alpha"] = json!(img.pixels().any(|p| p[3] != 255));
        }
        rows.push(v);
    }
    records(j, rows)
}
pub fn json_grid(text: &str) -> Result<Grid> {
    let d = tree(text)?;
    let ids: Vec<_> = if d.nodes[0].kind == Kind::Array {
        d.children(0).collect()
    } else {
        vec![0]
    };
    let mut keys = vec![];
    let mut rows = vec![];
    for &id in &ids {
        if d.nodes[id].kind == Kind::Object {
            for k in d.children(id) {
                let key = d.name(text, k).to_string();
                if !keys.contains(&key) {
                    keys.push(key)
                }
            }
        }
    }
    if !keys.is_empty() {
        rows.push(keys.clone())
    }
    for id in ids {
        let row = match d.nodes[id].kind {
            Kind::Object => {
                let mut r = vec![String::new(); keys.len()];
                for k in d.children(id) {
                    let name = d.name(text, k);
                    let col = keys.iter().position(|key| key == &name).unwrap();
                    ensure!(
                        d.nodes[k].occurrence == 1,
                        tr("存在重名字段，请选择保留原结构")
                    );
                    r[col] = d.value(text, k).into_owned();
                }
                r
            }
            Kind::Array => d
                .children(id)
                .map(|k| d.value(text, k).into_owned())
                .collect(),
            _ => vec![d.value(text, id).into_owned()],
        };
        rows.push(row);
    }
    Ok(Grid::new(rows))
}
pub fn tables(j: &Job, sections: &[Section]) -> Result<()> {
    let o = j.o;
    if o.target == Json && o.shape == Shape::Document {
        return records(j,sections.iter().map(|s|{
            let mut v=json!({"blocks":s.blocks.iter().map(|b|match b{
                Block::Text(level,t)=>json!({"level":level,"text":t}),
                Block::Table(t)=>json!({"sheet":t.name,"rows":t.rows}),
                Block::Code(t)=>json!({"code":t}),Block::List(t)=>json!({"item":t}),Block::Picture(_,alt)=>json!({"alt":alt})
            }).collect::<Vec<_>>()});
            if o.meta{v["page"]=json!(s.index);}
            if !s.notes.is_empty(){v["notes"]=json!(s.notes);}
            v
        }));
    }
    let mut grids: Vec<_> = sections
        .iter()
        .flat_map(|s| &s.blocks)
        .filter_map(|b| {
            if let Block::Table(t) = b {
                Some(t)
            } else {
                None
            }
        })
        .collect();
    let mut lines = Grid::default();
    if grids.is_empty() {
        lines
            .rows
            .push(vec!["page".into(), "line".into(), "text".into()]);
        for s in sections {
            for (i, line) in s.text().lines().enumerate() {
                lines.rows.push(vec![
                    s.index.to_string(),
                    (i + 1).to_string(),
                    line.to_string(),
                ]);
            }
        }
        ensure!(lines.rows.len() > 1, tr("没有可提取的文字，请改选整页图片"));
        grids.push(&lines)
    }
    if o.target == Excel {
        return office::excel(j, &grids);
    }
    if o.target == Csv {
        if grids.len() == 1 {
            return csv(j, grids[0], &j.file);
        }
        fs::create_dir(&j.folder)?;
        for (i, g) in grids.iter().enumerate() {
            let name = g
                .name
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '-')
                .take(40)
                .collect::<String>();
            csv(
                j,
                g,
                &j.folder.join(format!("{:03}-{name}.{}", i + 1, o.ext())),
            )?;
        }
        return Ok(());
    }
    records(
        j,
        grids.iter().enumerate().flat_map(|(index, g)| {
            let object = o.shape == Shape::Records;
            let keys = g.rows.first().cloned().unwrap_or_default();
            g.rows
                .iter()
                .skip(usize::from(object && o.headers))
                .map(move |r| {
                    let row = if object {
                        let mut obj = serde_json::Map::new();
                        for i in 0..r.len().max(keys.len()) {
                            let name = keys
                                .get(i)
                                .filter(|s| o.headers && !s.is_empty())
                                .cloned()
                                .unwrap_or_else(|| asakoview_office::column(i + 1));
                            let mut key = name.clone();
                            let mut k = 2;
                            while obj.contains_key(&key) {
                                key = format!("{name}_{k}");
                                k += 1;
                            }
                            obj.insert(key, json!(r.get(i)));
                        }
                        Value::Object(obj)
                    } else {
                        json!(r)
                    };
                    if o.meta && !g.name.is_empty() {
                        json!({"sheet":g.name,"index":index+1,"row":row})
                    } else {
                        row
                    }
                })
        }),
    )
}
fn media(j: &Job, path: &Path, index: usize) -> Result<String> {
    fs::create_dir_all(&j.assets)?;
    let name = format!("image-{index:04}.png");
    raster::encode(
        &j.assets.join(&name),
        asakoview_image::decode(path)?,
        &Options {
            target: Image,
            ..Default::default()
        },
    )?;
    let dir = j.dest.with_extension("assets");
    let folder = dir.file_name().unwrap().to_string_lossy();
    const LINK: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'.')
        .remove(b'-')
        .remove(b'_');
    Ok(format!(
        "{}/{name}",
        percent_encoding::utf8_percent_encode(&folder, LINK)
    ))
}
/// 保留原始围栏、脚注和链接定义。根据解析器给出的范围只改真正的图片语法，不碰代码示例。
pub fn markdown_source(j: &Job, f: &Flow) -> Result<()> {
    use pulldown_cmark::{Event, Parser, Tag};
    let mut out = Text::new(&j.file, j.o)?;
    let mut at = 0;
    let mut index = 0;
    if j.o.assets != Assets::Link {
        for (event, span) in
            Parser::new_ext(&f.text, pulldown_cmark::Options::all()).into_offset_iter()
        {
            let Event::Start(Tag::Image { dest_url, .. }) = event else {
                continue;
            };
            if span.start < at {
                continue;
            }
            j.progress.check()?;
            out.put(&f.text[at..span.start])?;
            let raw = &f.text[span.clone()];
            let alt = raw.trim_start_matches("![").split(']').next().unwrap_or("");
            if j.o.assets == Assets::Skip {
                out.put(alt)?
            } else if dest_url.starts_with("https://") || dest_url.starts_with("http://") {
                out.put(raw)?;
            } else {
                index += 1;
                let link = media(j, &f.resource(&dest_url)?, index)?;
                out.put(&format!("![{alt}]({link})"))?;
            }
            at = span.end;
        }
    }
    out.put(&f.text[at..])?;
    out.finish()
}
pub fn markdown(j: &Job, sections: &[Section]) -> Result<()> {
    let mut out = Text::new(&j.file, j.o)?;
    let mut index = 0;
    for s in sections {
        for b in &s.blocks {
            j.progress.check()?;
            let mut t = String::new();
            match b {
                Block::Text(n, v) => {
                    if *n > 0 {
                        write!(t, "{} ", "#".repeat(*n as usize))?;
                    }
                    t.push_str(v);
                }
                Block::List(v) => write!(t, "- {v}")?,
                Block::Code(v) => {
                    let fence = "~".repeat(
                        v.lines()
                            .map(|l| l.chars().take_while(|&c| c == '~').count())
                            .max()
                            .unwrap_or(0)
                            .max(2)
                            + 1,
                    );
                    write!(t, "{fence}\n{v}\n{fence}")?;
                }
                Block::Table(g) => {
                    if j.o.simple {
                        t.push_str("~~~\n")
                    }
                    for (i, row) in g.rows.iter().enumerate() {
                        if j.o.simple {
                            writeln!(t, "{}", row.join("\t"))?;
                        } else {
                            writeln!(
                                t,
                                "| {} |",
                                row.iter()
                                    .map(|c| lf(c).replace('|', "\\|").replace('\n', "<br>"))
                                    .collect::<Vec<_>>()
                                    .join(" | ")
                            )?;
                            if i == 0 {
                                writeln!(t, "|{}", " --- |".repeat(row.len()))?;
                            }
                        }
                    }
                    if j.o.simple {
                        t.push_str("~~~")
                    }
                }
                Block::Picture(path, alt) => {
                    if j.o.assets == Assets::Skip {
                        continue;
                    }
                    index += 1;
                    let link = if j.o.assets == Assets::Link && !path.starts_with(j.dir) {
                        path.to_string_lossy().to_string()
                    } else {
                        media(j, path, index)?
                    };
                    write!(t, "![{}]({link})", alt.replace(']', "\\]"))?;
                }
            }
            out.put(&t)?;
            out.put("\n\n")?;
        }
    }
    out.finish()
}

/// 纯文本正文只取静态内容。网页不运行脚本、不触发外部加载，SVG 仅提取文字节点。
pub fn body(f: &Flow) -> Result<Option<String>> {
    if f.rich == RichViewKind::JsonTree {
        let t = tree(&f.text)?
            .format(&f.text, true)
            .map_err(|e| anyhow::anyhow!(e.message))?;
        return Ok(Some(t));
    }
    if !matches!(
        f.rich,
        RichViewKind::Html | RichViewKind::Svg | RichViewKind::XmlTree
    ) {
        return Ok(None);
    }
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(&f.text);
    reader.config_mut().check_end_names = false;
    let mut hidden = None;
    let mut out = String::new();
    let mut svg_depth = 0u32;
    loop {
        match reader.read_event()? {
            Event::Eof => break,
            Event::Start(n) => {
                let tag = String::from_utf8_lossy(n.local_name().as_ref()).to_ascii_lowercase();
                if f.rich == RichViewKind::Html
                    && matches!(tag.as_str(), "script" | "style" | "head" | "template")
                    && hidden.is_none()
                {
                    hidden = Some(tag.clone());
                }
                if tag == "text" {
                    svg_depth += 1;
                }
                if matches!(
                    tag.as_str(),
                    "br" | "p" | "div" | "h1" | "h2" | "h3" | "li" | "tr"
                ) && !out.ends_with('\n')
                    && !out.is_empty()
                {
                    out.push('\n');
                }
            }
            Event::End(n) => {
                let tag = String::from_utf8_lossy(n.local_name().as_ref()).to_ascii_lowercase();
                if hidden.as_ref() == Some(&tag) {
                    hidden = None;
                }
                if tag == "text" {
                    svg_depth = svg_depth.saturating_sub(1);
                }
                if f.rich != RichViewKind::Html && !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            Event::Text(t)
                if hidden.is_none() && (f.rich != RichViewKind::Svg || svg_depth > 0) =>
            {
                out.push_str(&t.decode()?)
            }
            Event::CData(t)
                if hidden.is_none() && (f.rich != RichViewKind::Svg || svg_depth > 0) =>
            {
                out.push_str(&t.decode()?)
            }
            Event::GeneralRef(r)
                if hidden.is_none() && (f.rich != RichViewKind::Svg || svg_depth > 0) =>
            {
                let raw = format!("&{};", r.decode()?);
                out.push_str(&quick_xml::escape::unescape(&raw)?);
            }
            _ => {}
        }
    }
    Ok(Some(out.trim().to_string()))
}
