//! 真实隐藏窗口 + 隔离插件根目录；不从用户插件目录加载任何代码，默认不访问网络。
//! 以侧栏命令作为往返完成信号，而不是简单断言 WebView 创建成功。
//! 单次联网复测（PowerShell，示例只用公开小图；不要传账号、令牌或私人地址）：
//! ```powershell
//! $saved = $env:ASAKOVIEW_GALLERY_SAMPLE
//! try {
//!   $env:ASAKOVIEW_GALLERY_SAMPLE = 'https://raw.githubusercontent.com/AsaMisogi/Asako-View/v1.3.1/assets/icon.png?sample=gallery'
//!   cargo run --offline --locked -p asakoview-app -- --smoke-extensions
//! } finally { $env:ASAKOVIEW_GALLERY_SAMPLE = $saved }
//! ```
use super::*;
use crate::smoke::{FOLD, LAUNCH, click, hover};
use anyhow::{Result, ensure};
use asakoview_core::config::ExtensionBar;
use std::{cell::Cell, fs, rc::Rc};

pub fn prepare(root: &Path) -> Result<()> {
    let dir = root.join("plugins/probe");
    fs::create_dir_all(&dir)?;
    fs::write(
        dir.join("plugin.toml"),
        r#"api=2
id="probe"
version="1.9.0"
name="Probe"
capabilities=["reader"]
launcher="command:start"
icon="M4 4L20 12L4 20Z"
[[commands]]
id="start"
title="Start"
entry="start"
placement=["palette"]
[[commands]]
id="gallery"
title="Gallery"
entry="gallery"
placement=["palette"]
[[commands]]
id="online"
title="Online"
entry="online"
placement=["palette"]
[[commands]]
id="dynamic"
title="Dynamic"
entry="dynamic"
placement=["palette"]
[[commands]]
id="logout"
title="Logout"
entry="logout"
placement=["palette"]
[gallery_provider]
resolve="resolve_page"
[[contributions]]
anchor="status.trailing"
title="Exit"
owns_gallery=true
target="command:logout"
kinds=["image"]
is_local=false
[[contributions]]
anchor="palette"
title="Dynamic gallery"
target="command:dynamic"
[[contributions]]
anchor="file.context"
title="Check file"
target="command:check_file"
extensions=["txt"]
[[commands]]
id="check_file"
title="Check"
entry="check_file"
[[views]]
id="work"
title="Surface"
page="index.html"
extensions=["mesh","txt"]
handler="echo"
tab_style={badge="EX"}
[[views]]
id="side"
title="Inspector"
location="sidebar"
dock="left"
width=260
page="panel.html"
[[views]]
id="orbit"
title="Orbit"
page="orbit.html"
extensions=["obj"]
[[views]]
id="drawing"
title="Draft"
page="draft.html"
extensions=["dxf"]
[[views]]
id="layers"
title="Layers"
page="draft.html"
location="sidebar"
width=280
"#,
    )?;
    fs::write(
        dir.join("main.rhai"),
        r#"
fn start(ctx) { if ctx.doc_path != "" {throw "expected home";} #{action:"open_view",id:"work"} }
fn echo(ctx) {
    if ctx.message=="asset" {
        fs_mkdir(ctx.plugin_data_dir);
        fs_write(path_join(ctx.plugin_data_dir,"chunk.txt"),"abcde");
        return #{action:"reply",data:register_asset("chunk.txt")};
    }
    let url = env_get("ASAKOVIEW_GALLERY_SAMPLE");
    if url != "" && ctx.message=="probe" {
        fs_mkdir(ctx.plugin_data_dir);
        let file = path_join(ctx.plugin_data_dir, "sample.png");
        let size = https_download(#{url:url,session:"probe"},file);
        return #{action:"reply",data:size};
    }
    #{action:"reply",data:ctx.message+"!"}
}
fn gallery(ctx) {
    if ctx.plugin_data_dir == "" { throw "missing data path"; }
    let a = path_join(ctx.data_dir, "A.png");
    let b = path_join(ctx.data_dir, "B.png");
    #{action:"open_gallery", paths:[b,a,b], title:"Owned", galleryId:"owned", page:2}
}
fn dynamic(ctx) {
    #{action:"open_dynamic_gallery",chapter:path_join(ctx.data_dir,"resolved.txt"),count:500,title:"Lazy",session:"test"}
}
fn check_file(ctx) {fs_write(path_join(ctx.data_dir,"clicked.txt"),ctx.doc_path);}
fn logout(ctx) {https_session_clear("test");}
fn resolve_page(ctx) {
    fs_append(ctx.chapter,ctx.page.to_string()+":"+ctx.reason+";");
    if ctx.page==380 && ctx.reason=="visible" { return #{url:"https://example.invalid/",expires_at:1}; }
    #{error:"login_required"}
}
fn online(ctx) {
    let url = env_get("ASAKOVIEW_GALLERY_SAMPLE");
    let a = path_join(ctx.data_dir, "A.png");
    let b = path_join(ctx.data_dir, "B.png");
    #{action:"open_gallery", title:"网络样本", paths:[a,url,url,b], page:2}
}
"#,
    )?;
    fs::write(
        dir.join("index.html"),
        r#"<meta charset="utf-8"><script>
const app=window.chrome.webview;
let opened=false;
app.addEventListener("message",async ({data:m})=>{
  if(m.type==="init" && m.launch?.part===42) {
    if(!m.capabilities?.tab_style || !m.capabilities.view_controls) return;
    app.postMessage({type:"view_bars",collapsed:true});
    // 伪造的全屏通知没有浏览器用户手势，不能改变宿主窗口。
    app.postMessage({type:"view_fullscreen"});
    app.postMessage({type:"set_title",title:"零件 42"});
    asako.setTabStyle({title:"图纸 · 42",icon:"book",accent:'#306AC5',tint:'#5296EC',badge:"12",dot:'#16A472'});
    asako.setTabStyle({icon:null});
  }
  if(m.type==="init" && m.file) {
    if (m.file.name.endsWith("MESH")) {
      if (!m.capabilities?.dynamic_gallery || !m.capabilities.read_asset) return;
      const key = await asako.invoke("asset");
      const chunk = new Uint8Array(await asako.readAsset(key,{offset:1,length:3}));
      if (chunk.length!==3 || String.fromCharCode(...chunk)!=="bcd") return;
      if (await asako.readAsset("../other").then(()=>true,()=>false)) return;
      const buf = await asako.readBytes({offset:1,length:2});
      const b = new Uint8Array(buf);
      if (!(buf instanceof ArrayBuffer) || b.length!==2 || b[0]!==255 || b[1]!==2) return;
      b[0]=1;
      if (b[0]!==1) return;
    }
    app.postMessage({type:"read",id:"a",offset:1,length:2});
  }
  if(m.id==="a" && m.data.base64==="/wI=" && await window.asako.invoke("ok")==="ok!") {
    let bytes=0;
    const result=await window.asako.invoke("probe",{onProgress:p=>{bytes=p.received}});
    if(result!=="probe!" && (bytes===0 || result!==bytes)) return;
    app.postMessage({type:"share",data:{part:42}});
    app.postMessage({type:"open_view",view:"side"});
  }
  if(!opened && m.file && m.peer?.data?.part===42) {
    opened=true;
    app.postMessage({type:"new_view",view:"work",data:m.peer.data});
  }
});
</script>"#,
    )?;
    fs::write(
        dir.join("panel.html"),
        r#"<script>
const app=window.chrome.webview;
app.addEventListener("message",({data:m})=>{
  if(m.type==="init" && m.capabilities?.web_login) return;
  if(m.peer?.data?.part===42) app.postMessage({type:"share",data:m.peer.data});
  if(m.type==="gallery_progress" && m.galleryId==="owned" && m.page===3 && m.count===3) {
    app.postMessage({type:"share",data:"owned-progress"});
  }
  if(m.type==="gallery_closed" && m.galleryId==="owned" && m.page===3) {
    app.postMessage({type:"share",data:"owned-closed"});
  }
  if(m.document?.kind==="image" && m.document.count===3 && m.document.page===2) {
    app.postMessage({type:"next_page",document:m.document.id});
  }
});
</script>"#,
    )?;
    for name in ["A.png", "B.png"] {
        fs::write(
            root.join(name),
            include_bytes!("../../../../assets/icon.png"),
        )?;
    }
    // 直接装载随仓库交付的示例；只有脚本在真实内嵌页中读到并解析出三角形后才发信号。
    let orbit = include_str!("../../../../plugins/orbit/index.html").to_string()
        + r#"<script>
const done=new MutationObserver(()=>{
  if(document.getElementById('vertices').textContent==='3' && document.getElementById('faces').textContent==='1'){
    done.disconnect();
    window.chrome.webview.postMessage({type:"open_view",view:"side"});
  }
});
done.observe(document.body,{subtree:true,childList:true});
</script>"#;
    fs::write(dir.join("orbit.html"), orbit)?;
    // 读真实双层 DXF，点击侧栏首层。只有主画布实际减去一个可见实体才上报成功，
    // 不能把 HTML 加载完成、侧栏显示了按钮误当成整个往返已经通过。
    let draft = include_str!("../../../../plugins/draft/index.html").to_owned()
        + r##"<script>
(() => {
  let opened = false, clicked = false;
  const check = new MutationObserver(() => {
    const row = document.querySelector("#layerRows button");
    if (row && !clicked) { clicked=true; row.click(); }
    if (document.getElementById("entities").textContent!=="2") return;
    if (!opened) { opened=true; document.getElementById("layers").click(); }
    if (document.getElementById("visible").textContent==="1") {
      check.disconnect();
      window.chrome.webview.postMessage({type:"share", data:"drawing-ok"});
    }
  });
  check.observe(document.body,{subtree:true,childList:true});
})();
</script>"##;
    fs::write(dir.join("draft.html"), draft)?;
    fs::write(
        root.join("图层.dxf"),
        concat!(
            "0\nSECTION\n2\nENTITIES\n",
            "0\nLINE\n8\nFrame\n10\n0\n20\n0\n11\n30\n21\n18\n",
            "0\nCIRCLE\n8\nLens\n10\n12\n20\n16\n40\n7\n0\nENDSEC\n0\nEOF\n"
        ),
    )?;
    fs::write(
        root.join("三角.obj"),
        "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
    )?;
    fs::write(root.join("正常.txt"), "文本仍可用")?;
    fs::write(root.join("模型.MESH"), [0, 255, 2, 3])?;
    Ok(())
}

/// 不把地址拼到 Rhai 源文件或报错里。逐页检查实际画面与原图均已就绪，不能只看
/// 指示器；重复 URL 仍然占两个位置，且远程页不能作为文件暴露给其它扩展或会话恢复。
fn sample_ready(v: &WorkspaceWindow, cx: &App, index: usize) -> Result<bool> {
    let Some(id) = v.nav.reading() else {
        ensure!(!app(cx).mods.running.is_empty(), "网络图集命令未打开阅读器");
        return Ok(false);
    };
    let tab = tab(cx, id);
    let Some(pic) = tab.picture() else {
        anyhow::bail!("网络图集未使用原生看图器");
    };
    ensure!(
        pic.online() && pic.files.len() == 4 && pic.index == index,
        "图集页序错误"
    );
    ensure!(!pic.failed(), "图集第 {} 页下载或解码失败", index + 1);
    ensure!(tab.path().is_none() && tab.session_path().is_none());
    ensure!(
        !v.supports(Cmd::PictureEdit, cx)
            && v.supports(Cmd::Copy, cx)
            && v.supports(Cmd::PictureReload, cx)
    );
    if matches!(index, 1 | 2) {
        ensure!(pic.remote());
        ensure!(pic.gallery_title() == Some("网络样本") && tab.title().contains("网络样本"));
    } else {
        let name = if index == 0 { "A.png" } else { "B.png" };
        ensure!(!pic.remote() && pic.path.ends_with(name), "图集本地页错位");
    }
    Ok(pic.strip_frame().1)
}

/// 接着安装/卸载回归，在同一隔离窗口操作真实目录。只跳过系统文件选择器：
/// 从识别清单、用户确认到发布、重新扫描都走和设置页相同的入口。每帧最多发起一次任务，
/// 外层等 busy/loading 结束才进入下一步，避免用固定延时猜测文件系统操作是否完成。
fn upgrade_step(stage: u8, v: &mut WorkspaceWindow, cx: &mut Cx) -> Result<()> {
    use market::UpdateStatus;
    let a = app(cx);
    let root = a.data_dir.as_ref().unwrap();
    let installed = &a.mods.catalog.installed;
    let probe = &installed[0].plugin;
    let input = root.join("探针新版");
    let data = root.join("plugin-data").join(data_key("probe"));
    let orbit = root.join("plugins/旧版模型查看器");
    ensure!(!v.market.failed, "{}", v.market.note);
    ensure!(probe.manifest.id == "probe");
    match stage {
        14 => {
            // 1.10.0 按字符串会排在 1.9.0 之前。新版保留全部入口，便于后续可选的联网回归。
            fs::create_dir(&input)?;
            for entry in fs::read_dir(&probe.directory)? {
                let entry = entry?;
                fs::copy(entry.path(), input.join(entry.file_name()))?;
            }
            let file = input.join("plugin.toml");
            fs::write(&file, fs::read_to_string(&file)?.replace("1.9.0", "1.10.0"))?;
            fs::write(probe.directory.join("old.txt"), "只存在于旧版")?;
            fs::create_dir_all(&data)?;
            fs::write(data.join("notes"), "用户收藏")?;
            mods::toggle(0, cx);
            v.import_path(input, true, cx);
        }
        15 => {
            ensure!(v.market.upgrade.is_some(), "{}", v.market.note);
            ensure!(probe.enabled && probe.manifest.version == "1.9.0");
            ensure!(probe.directory.join("old.txt").is_file());
            ensure!(a.config.extension_grants.contains(&bound_grant(probe)));
            v.confirm_upgrade(cx);
        }
        16 => {
            ensure!(installed.len() == 1 && probe.directory == root.join("plugins/probe"));
            ensure!(probe.pending && !probe.enabled && probe.manifest.version == "1.10.0");
            ensure!(!probe.directory.join("old.txt").exists());
            ensure!(a.config.extension_grants.is_empty() && a.mods.running.is_empty());
            ensure!(!installed[0].script().unwrap().activated());
            ensure!(
                v.commands(cx)
                    .iter()
                    .all(|(cmd, ..)| *cmd != Cmd::Run(0, 0))
            );
            ensure!(fs::read_to_string(data.join("notes"))? == "用户收藏");
            // 同版本换了文件也不能覆盖，尤其不能以原来的授权直接执行。
            fs::write(input.join("same.txt"), "同版不同内容")?;
            mods::toggle(0, cx);
            v.import_path(input, true, cx);
        }
        17 => {
            ensure!(v.market.upgrade.is_none() && v.market.completed.as_deref() == Some("probe"));
            ensure!(
                v.market.note.contains(tr("已是最新版本")),
                "{}",
                v.market.note
            );
            ensure!(installed.len() == 1 && probe.enabled && !probe.pending);
            ensure!(!probe.directory.join("same.txt").exists() && input.join("same.txt").is_file());
            // 模拟旧版市场安装：来源仅记在待启用标记内，文件夹名也不等于插件 ID。
            let sample = v.market.items.iter().find(|i| i.id == "orbit").unwrap();
            fs::create_dir(&orbit)?;
            let mut manifest =
                include_str!("../../../../plugins/orbit/plugin.toml").parse::<toml::Table>()?;
            manifest.insert("version".into(), "0.9.0".into());
            fs::write(orbit.join("plugin.toml"), toml::to_string(&manifest)?)?;
            fs::write(orbit.join("index.html"), "旧版")?;
            fs::write(
                orbit.join(asakoview_plugin::manifest::PENDING),
                sample.url(),
            )?;
            mods::reload(cx);
        }
        18 => {
            ensure!(installed.len() == 2 && installed[1].plugin.directory == orbit);
            ensure!(probe.enabled && probe.manifest.version == "1.10.0");
            v.check_plugins(None, cx);
        }
        19 => {
            let sample = v.market.items.iter().find(|i| i.id == "orbit").unwrap();
            ensure!(matches!(v.market.update_status(0, cx), UpdateStatus::Local));
            ensure!(
                matches!(v.market.update_status(1, cx), UpdateStatus::Available(version) if version == sample.version)
            );
            v.update_plugin(1, cx);
        }
        20 => {
            ensure!(v.market.upgrade.is_some(), "{}", v.market.note);
            ensure!(fs::read_to_string(orbit.join("index.html"))? == "旧版");
            v.confirm_upgrade(cx);
        }
        21 => {
            let item = &installed[1].plugin;
            let sample = v.market.items.iter().find(|i| i.id == "orbit").unwrap();
            ensure!(
                installed.len() == 2 && item.directory == orbit && item.pending && !item.enabled
            );
            ensure!(item.manifest.version == sample.version && probe.enabled);
            ensure!(
                fs::read_to_string(orbit.join("index.html"))?
                    == include_str!("../../../../plugins/orbit/index.html")
            );
            mods::toggle(1, cx);
            mods::reload(cx);
        }
        22 => {
            // 删除 pending 后仍须知道从哪里检查更新，不应变成纯本地插件。
            ensure!(installed.len() == 2 && probe.enabled && installed[1].plugin.enabled);
            v.check_plugins(Some(1), cx);
        }
        _ => unreachable!(),
    }
    Ok(())
}

pub fn run(w: &mut Window, cx: &mut Cx, ok: Rc<Cell<bool>>) {
    let handle = w.window_handle();
    let root = cx.entity();
    let start = Instant::now();
    cx.spawn(async move |_,cx|{
        let mut stage=0;
        loop {
            cx.background_executor().timer(Duration::from_millis(16)).await;
            let result=handle.update(cx,|_,w,cx|->Result<bool>{
                let timeout = if stage < 24 { 35 } else { 105 };
                ensure!(start.elapsed()<Duration::from_secs(timeout),"等待阶段 {stage} 超时");
                w.refresh();
                w.draw(cx).clear(cx);
                if app(cx).mods.loading {return Ok(false);}
                let a=app(cx);
                let v=root.read(cx);
                for mount in v.extensions.mounts.values() {
                    ensure!(mount.error.is_none(),"{:?}",mount.error);
                }
                match stage {
                    0=>{
                        ensure!(a.mods.catalog.installed.len()==1 && a.mods.catalog.views().next().is_none());
                        mods::toggle(0,cx);
                    }
                    1=>{
                        ensure!(v.extensions.mounts.is_empty());
                        ensure!(!a.mods.catalog.installed[0].script().unwrap().activated());
                        ensure!(v.commands(cx).iter().any(|(cmd,..)| *cmd==Cmd::Run(0,0)));
                        // 此处只验终态和真实命中；轨道与中间帧在 anim 的纯单测中覆盖。
                        if v.ui.launcher_width.running() {return Ok(false);}
                        let reduced = a.config.reduce_motion;
                        let right=v.chrome.launcher.ok_or_else(||anyhow::anyhow!("缺少主动扩展栏"))?;
                        ensure!(right.x==v.chrome.pane_host.w&&right.w==38.);
                        state(cx).config.reduce_motion=true;
                        let lay=|w:&mut Window,cx:&mut App|{w.refresh();w.draw(cx).clear(cx);};
                        state(cx).config.set_leaf(None,"extension_bar_side",config::DockSide::Left)?;
                        lay(w,cx);
                        let left=root.read(cx).chrome;
                        ensure!(left.launcher.is_some_and(|r|r.x==0.&&r.w==left.pane_host.x));
                        state(cx).config.set_leaf(None,"extension_bar",ExtensionBar::Hidden)?;
                        lay(w,cx);
                        ensure!(root.read(cx).chrome.launcher.is_none());
                        state(cx).config.set_leaf(None,"extension_bar_side",config::DockSide::Right)?;
                        state(cx).config.set_leaf(None,"extension_bar",ExtensionBar::WhenAvailable)?;
                        lay(w,cx);
                        let fold=root.read(cx).probes[FOLD].get();
                        ensure!(fold.size.width>px(0.));
                        hover(w,cx,fold.center());
                        click(w,cx,fold.center());
                        w.refresh();w.draw(cx).clear(cx);
                        ensure!(!root.read(cx).extensions.bar.open(),"收起失败");
                        click(w,cx,root.read(cx).probes[FOLD].get().center());
                        ensure!(root.read(cx).extensions.bar.open(),"展开失败");
                        state(cx).config.set_leaf(None,"extension_bar",ExtensionBar::Hover)?;
                        hover(w,cx,point(px(40.),px(200.)));
                        w.refresh();w.draw(cx).clear(cx);
                        ensure!(!root.read(cx).extensions.bar.open(),"悬停模式应先折叠");
                        hover(w,cx,point(w.viewport_size().width-px(2.),px(200.)));
                        w.refresh();w.draw(cx).clear(cx);
                        ensure!(root.read(cx).extensions.bar.open(),"靠近未展开");
                        let icon=root.read(cx).probes[LAUNCH].get();
                        ensure!(icon.size.width>px(0.));
                        hover(w,cx,icon.center());click(w,cx,icon.center());
                        state(cx).config.reduce_motion=reduced;
                    }
                    2=>{
                        if v.extensions.mounts.values().all(|m|!m.ready) {return Ok(false);}
                        ensure!(v.nav.reading().is_none() && v.nav.tabs.len()==1);
                        let path=a.data_dir.as_ref().unwrap().join("模型.MESH");
                        root.update(cx,|v,cx|{
                            v.act(Cmd::Close,w,cx);
                            v.load_tabs(vec![path],None,w,cx);
                        });
                    }
                    3=>{
                        if v.nav.tabs.len()!=2 || tab(cx,v.nav.tabs[1]).title()!="零件 42" {return Ok(false);}
                        let look = v.tab_look(v.nav.tabs[1],cx);
                        let original = v.tab_look(v.nav.tabs[0],cx);
                        ensure!(original.badge.as_deref()==Some("EX") && original.accent.is_none());
                        // 第二签的 icon:null 必须恢复同一插件的路径，不能丢掉上一帧的其他字段。
                        let mut expected = original;
                        expected.title = Some("图纸 · 42".into());
                        expected.badge = Some("12".into());
                        expected.accent = Some(rgb(0x306AC5));
                        expected.dot = Some(rgb(0x16A472));
                        expected.tint = Some(rgb(0x5296EC));
                        if look != expected || !v.bars_collapsed(cx) {return Ok(false);}
                        ensure!(!v.preferences(cx).bars_collapsed && !v.immersive_view(cx));
                        root.update(cx,|v,cx|v.act(Cmd::BarsToggle,w,cx));
                        ensure!(!root.read(cx).bars_collapsed(cx));
                        ensure!(!root.read(cx).preferences(cx).bars_collapsed);
                        root.update(cx,|v,cx| {
                            let toolbar = v.preferences(cx).toolbar;
                            for collapsed in [true,false] {
                                v.smoke_view_bars_menu(w,cx);
                                assert_eq!(v.bars_collapsed(cx),collapsed);
                                assert_eq!(v.preferences(cx).toolbar,toolbar);
                                assert!(!v.preferences(cx).bars_collapsed);
                            }
                        });
                        #[cfg(windows)]
                        root.update(cx,|v,cx| -> Result<()> {
                            // 冒烟父窗始终 SW_HIDE，不能真的 toggle。构造“已进入”状态，
                            // 由真实 WebView2 查询已退出的 DOM，验证面板下归还、隐藏时待恢复。
                            let slot=v.main_surface(cx).unwrap().0;
                            let owner=Fullscreen {slot,tab:v.nav.active,serial:v.extensions.mounts[&slot].serial};
                            ensure!(tray::hidden(w));
                            v.extensions.fullscreen=Some(owner);
                            v.modal=Modal::Palette;
                            v.receive(slot,&json!({"type":"view_fullscreen"}),"",w,cx)?;
                            ensure!(v.extensions.fullscreen.is_none() && v.extensions.restore_pending);
                            ensure!(v.modal==Modal::Palette);
                            v.extensions.restore_pending=false;
                            v.extensions.fullscreen=Some(owner);
                            v.act(Cmd::Borderless,w,cx);
                            ensure!(v.extensions.fullscreen.is_none() && !v.immersive_view(cx));
                            v.extensions.restore_pending=false;
                            v.extensions.fullscreen=Some(owner);
                            v.act(Cmd::OpenView(0,1),w,cx);
                            ensure!(!v.immersive_view(cx) && v.extensions.side.as_deref()==Some("probe/side"));
                            v.extensions.restore_pending=false;
                            Ok(())
                        })?;
                        let v=root.read(cx);
                        ensure!(v.extensions.mounts.len()==3);
                        let ext=v.chrome.ext_l.ok_or_else(||anyhow::anyhow!("侧面板未分配空间"))?;
                        ensure!(ext.x+ext.w<=v.chrome.pane_host.x && v.chrome.content.w>0.);
                        let side=v.extensions.side.clone();
                        root.update(cx,|v,cx|v.act(Cmd::FoldExtensions,w,cx));
                        ensure!(root.read(cx).extensions.side==side);
                        ensure!(tab(cx,root.read(cx).nav.tabs[0]).title()=="模型.MESH");
                        root.update(cx,|v,cx| v.act(Cmd::Borderless,w,cx));
                        w.refresh();w.draw(cx).clear(cx);
                        ensure!(root.read(cx).immersive_view(cx) && root.read(cx).header(cx)==0.);
                        root.update(cx,|v,cx| v.act(Cmd::Cancel,w,cx));
                        w.refresh();w.draw(cx).clear(cx);
                        ensure!(!root.read(cx).immersive_view(cx) && root.read(cx).header(cx)==36.);
                        root.update(cx,|v,cx| {
                            v.act(Cmd::Borderless,w,cx);
                            v.act(Cmd::OpenView(0,1),w,cx);
                            assert!(!v.immersive_view(cx) && v.extensions.side.as_deref()==Some("probe/side"));
                            v.act(Cmd::Close,w,cx);
                            v.act(Cmd::Run(0,1),w,cx);
                        });
                    }
                    4 if v.nav.reading().is_some()=>{
                        // 第二页 A 由脚本指定，第三页 B 必须由侧栏接收 reader 上下文后翻到。
                        let Some(pic)=v.nav.reading().and_then(|id|tab(cx,id).picture()) else{return Ok(false);};
                        if pic.index!=2 || !v.extensions.mounts.get(&Slot::Side).is_some_and(|m|m.shared=="owned-progress"){return Ok(false);}
                        ensure!(pic.gallery_title()==Some("Owned"));
                        let actions=super::slots::Target::capture(v.nav.reading(),None,cx).entries(asakoview_plugin::Anchor::StatusTrailing,cx);
                        ensure!(actions.len()==1&&actions[0].title=="Exit","本地图集未正确挂载归属命令");
                        ensure!(pic.files.len()==3 && pic.files[0]==pic.files[2] && pic.path.ends_with("B.png"));
                        root.update(cx,|v,cx|v.act(Cmd::Close,w,cx));
                        return Ok(false);
                    }
                    4 if v.nav.reading().is_none()=>{
                        if !v.extensions.mounts.get(&Slot::Side).is_some_and(|m|m.shared=="owned-closed"){return Ok(false);}
                        eprintln!("SharedBuffer readAsset、归属图集进度与关闭事件通过");
                        let path=a.data_dir.as_ref().unwrap().join("三角.obj");
                        root.update(cx,|v,cx|{
                            v.act(Cmd::Cancel,w,cx);v.act(Cmd::Close,w,cx);
                            v.load_tabs(vec![path],None,w,cx);
                        });
                    }
                    5=>{
                        if !v.extensions.mounts.get(&Slot::Side).is_some_and(|m|m.ready) {return Ok(false);}
                        ensure!(tab(cx,v.nav.tabs[0]).title()=="三角.obj");
                        let path=a.data_dir.as_ref().unwrap().join("图层.dxf");
                        root.update(cx,|v,cx|{
                            v.act(Cmd::Cancel,w,cx);v.act(Cmd::Close,w,cx);
                            v.load_tabs(vec![path],None,w,cx);
                        });
                    }
                    6=>{
                        #[cfg(windows)]
                        if !v.extensions.mounts.values().any(|m|m.key=="probe/drawing" && m.shared=="drawing-ok") {return Ok(false);}
                        ensure!(tab(cx,v.nav.tabs[0]).title()=="图层.dxf");
                        let path=a.data_dir.as_ref().unwrap().join("正常.txt");
                        choose_default(0,0,cx);
                        root.update(cx,|v,cx|{
                            v.act(Cmd::Cancel,w,cx);v.act(Cmd::Close,w,cx);
                            v.load_tabs(vec![path],None,w,cx);
                        });
                    }
                    7=>{
                        if v.nav.tabs.is_empty() {return Ok(false);}
                        ensure!(tab(cx,v.nav.tabs[0]).is_surface());
                        root.update(cx,|v,cx|v.act(Cmd::UseNative,w,cx));
                    }
                    8=>{
                        let Some(id)=v.nav.reading() else{return Ok(false);};
                        ensure!(tab(cx,id).text().is_some());
                        ensure!(v.nav.tabs.len()==2,"内置打开未保留扩展标签 {:?}",v.nav.tabs);
                        let b=a.data_dir.as_ref().unwrap().join("B.txt");
                        fs::write(&b,"B")?;
                        let target=super::slots::Target::capture(None,Some(b),cx);
                        let items=target.entries(asakoview_plugin::Anchor::FileContext,cx);
                        ensure!(items.len()==1);
                        root.update(cx,|v,cx|{target.execute(&items[0],v,w,cx);v.act(Cmd::Close,w,cx);});
                        choose_home(0,0,cx);
                        root.update(cx,|v,cx|v.act(Cmd::Close,w,cx));
                        let v=root.read(cx);
                        ensure!(v.nav.tabs.is_empty() && v.main_surface(cx).is_some(),
                            "主页未激活: {:?} active={:?} home={} loading={} side={:?} key={:?}",v.nav.tabs,v.nav.active,v.nav.home,v.loading,v.extensions.side,app(cx).config.extension_home);
                    }
                    9=>{
                        if !v.extensions.mounts.get(&Slot::Home).is_some_and(|m|m.ready) {return Ok(false);}
                        ensure!(v.nav.tabs.is_empty() && v.extensions.mounts.len()==1);
                        if !a.mods.running.is_empty(){return Ok(false);}
                        let base=a.data_dir.as_ref().unwrap();
                        ensure!(Path::new(&fs::read_to_string(base.join("clicked.txt"))?)==base.join("B.txt"),"右键目标错位");
                        // 主页挂载不变时，Ctrl+T 和关闭当前主页仍要各归还一次。
                        #[cfg(windows)]
                        root.update(cx,|v,cx| {
                            let serial=v.extensions.mounts[&Slot::Home].serial;
                            v.extensions.fullscreen=Some(Fullscreen{slot:Slot::Home,tab:None,serial});
                            v.act(Cmd::NewHome,w,cx);
                            assert!(v.extensions.fullscreen.is_none() && v.extensions.restore_pending);
                            v.extensions.restore_pending=false;
                            v.extensions.fullscreen=Some(Fullscreen{slot:Slot::Home,tab:v.nav.active,serial});
                            v.remove_confirmed(v.nav.active.unwrap(),false,w,cx);
                            assert!(v.extensions.fullscreen.is_none() && v.extensions.restore_pending);
                            v.extensions.restore_pending=false;
                        });
                        mods::toggle(0,cx);
                    }
                    10=>{
                        ensure!(a.config.extension_overrides.is_empty());
                        ensure!(!a.mods.catalog.installed[0].script().unwrap().activated());
                        ensure!(v.extensions.mounts.is_empty() && v.main_surface(cx).is_none());
                        ensure!(a.config.extension_home.is_none() && a.config.extension_grants.is_empty());
                        ensure!(a.mods.running.is_empty());
                        root.update(cx,|v,cx|{
                            v.market.items=market::examples();
                            let i=v.market.items.iter().position(|p| p.id=="orbit").unwrap();
                            v.install_item(i,cx);
                            v.install_item(i,cx);
                        });
                    }
                    11=>{
                        if v.market.busy {return Ok(false);}
                        ensure!(v.market.completed.as_deref()==Some("orbit"),"{}",v.market.note);
                        ensure!(a.mods.catalog.installed.len()==2 && a.mods.catalog.installed[1].plugin.pending);
                        mods::toggle(1,cx);
                        choose_home(1,0,cx);
                        choose_default(1,0,cx);
                    }
                    12=>{
                        if !v.extensions.mounts.get(&Slot::Home).is_some_and(|m|m.ready) {return Ok(false);}
                        ensure!(!a.config.extension_overrides.is_empty());
                        root.update(cx,|v,cx|{
                            v.uninstall_plugin(1,cx);
                            assert!(app(cx).data_dir.as_ref().unwrap().join("plugins/orbit").is_dir());
                            v.uninstall_plugin(1,cx);
                        });
                    }
                    13=>{
                        if v.market.busy {return Ok(false);}
                        ensure!(!v.market.failed,"{}",v.market.note);
                        ensure!(a.mods.catalog.installed.len()==1 && !a.data_dir.as_ref().unwrap().join("plugins/orbit").exists());
                        ensure!(a.config.extension_home.is_none() && a.config.extension_grants.is_empty() && a.config.extension_overrides.is_empty());
                        ensure!(v.extensions.mounts.is_empty() && v.main_surface(cx).is_none());
                        eprintln!("扩展通过：惰性加载、图标栏、脚本往返、跨视图共享、子标签、沉浸模式、原生图集与翻页、Orbit、Draft 图层、格式接管、安装与卸载恢复");
                    }
                    14..=22=>{
                        if v.market.busy {return Ok(false);}
                        root.update(cx,|v,cx|upgrade_step(stage,v,cx))?;
                    }
                    23=>{
                        if v.market.busy {return Ok(false);}
                        ensure!(!v.market.failed && matches!(v.market.update_status(1,cx),market::UpdateStatus::Current),"{}",v.market.note);
                        eprintln!("插件更新通过：同 ID 原位升级、撤销旧授权、保留数据、拒绝同版覆盖、市场全查和升级、启用后重扫单查");
                        let commands=v.commands(cx);
                        ensure!(commands.iter().filter(|(c,..)|*c==Cmd::Run(0,3)).count()==1);
                        ensure!(commands.iter().any(|(c,title,..)|*c==Cmd::Run(0,3)&&title=="Dynamic gallery"));
                        root.update(cx,|v,cx|v.act(Cmd::Run(0,3),w,cx));
                    }
                    24..=26=>{
                        let Some(id)=v.nav.reading() else{return Ok(false)};
                        let Some(p)=tab(cx,id).picture() else{return Ok(false)};
                        if stage<26 && !p.failed(){return Ok(false);}
                        ensure!(p.online() && p.files.len()==500 && tab(cx,id).path().is_none());
                        let base=a.data_dir.as_ref().unwrap();
                        let trace=fs::read_to_string(base.join("resolved.txt"))?;
                        if stage==24 {
                            ensure!(trace=="1:visible;","首屏不得预取消耗额外额度");
                            let Some(g)=v.tracks.geometry(0) else{return Ok(false)};
                            let at=|index:f32|point(g.track.left()+g.track.size.width*(index/499.),g.track.center().y);
                            crate::smoke::drag_strip(w,cx,at(0.),at(379.));
                            ensure!(tab(cx,id).picture().unwrap().index==379,"未拖到指定页");
                        }else if stage==25 {
                            ensure!(p.index==379 && trace=="1:visible;380:visible;380:refresh;","按需解析或续签次数错误");
                            let bytes=fs::read(base.join("A.png"))?;
                            tab_mut(cx,id).picture_mut().unwrap().smoke_cached_page(499,bytes);
                            root.update(cx,|v,cx|v.act(Cmd::Jump(499),w,cx));
                        }else{
                            ensure!(p.index==499 && !p.failed() && trace=="1:visible;380:visible;380:refresh;","已缓存的页不应重新解析");
                            if !p.strip_frame().0{return Ok(false);}
                            let target=super::slots::Target::capture(Some(id),None,cx);
                            let actions=target.entries(asakoview_plugin::Anchor::StatusTrailing,cx);
                            ensure!(actions.len()==1);
                            root.update(cx,|v,cx|target.execute(&actions[0],v,w,cx));
                        }
                    }
                    27=>{
                        if !a.mods.running.is_empty(){return Ok(false);}
                        ensure!(v.nav.tabs.iter().all(|id|tab(cx,*id).picture().is_none()),"退出未撤销图集");
                        root.update(cx,|v,cx|{
                            v.act(Cmd::Close,w,cx);
                            v.clear_plugin_data(0,cx);
                            assert!(app(cx).mods.catalog.installed[0].plugin.enabled);
                            v.clear_plugin_data(0,cx);
                        });
                    }
                    28=>{
                        if v.market.busy {return Ok(false);}
                        let base=a.data_dir.as_ref().unwrap();
                        ensure!(!v.market.failed && !a.mods.catalog.installed[0].plugin.enabled);
                        ensure!(!base.join("plugin-data").join(data_key("probe")).exists());
                        ensure!(!base.join("view-data").join(data_key("probe")).exists());
                        ensure!(base.join("plugins/probe").is_dir());
                        eprintln!("扩展接线通过：readBytes 读写副本、右键 B 文件、插槽去重、500 页按需解析、实拖到 380 页仅续签一次、500 页缓存直出、退出撤销、独立清理");
                        mods::toggle(0,cx);
                        if std::env::var_os("ASAKOVIEW_GALLERY_SAMPLE").is_none_or(|s|s.is_empty()) {
                            return Ok(true);
                        }
                        root.update(cx,|v,cx|v.act(Cmd::Run(0,2),w,cx));
                    }
                    29..=32=>{
                        // 起始第 2 页 → 重复的第 3 页 → 本地末页 → 循环至本地首页。
                        if !sample_ready(v,cx,usize::from((stage-28)%4))? {return Ok(false);}
                        if stage==32 {
                            root.update(cx,|v,cx|v.act(Cmd::Close,w,cx));
                            ensure!(root.read(cx).nav.tabs.is_empty());
                            eprintln!("网络图集通过：HTTPS 原生显示、起始页、重复页、混排循环、标题和路径隔离");
                            return Ok(true);
                        }
                        root.update(cx,|v,cx|v.act(Cmd::Next,w,cx));
                    }
                    _=>unreachable!()
                }
                stage+=1;
                Ok(false)
            });
            match result {
                Ok(Ok(false))=>continue,
                Ok(Ok(true))=>ok.set(true),
                other=>eprintln!("扩展冒烟失败，阶段 {stage}：{other:?}")
            }
            cx.update(|cx|cx.quit());
            break;
        }
    }).detach();
}
