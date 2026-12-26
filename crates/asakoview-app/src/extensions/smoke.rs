//! 真实隐藏窗口 + 隔离插件根目录；不从用户插件目录加载任何代码，不访问网络。
//! 以侧栏命令作为往返完成信号，而不是简单断言 WebView 创建成功。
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
version="1"
name="Probe"
launcher="command:start"
icon="M4 4L20 12L4 20Z"
[[commands]]
id="start"
title="Start"
entry="start"
placement=["palette"]
[[views]]
id="work"
title="Surface"
page="index.html"
extensions=["mesh","txt"]
handler="echo"
[[views]]
id="side"
title="Inspector"
location="sidebar"
page="panel.html"
[[views]]
id="orbit"
title="Orbit"
page="orbit.html"
extensions=["obj"]
"#,
    )?;
    fs::write(
        dir.join("main.rhai"),
        r#"
fn start(ctx) { if ctx.doc_path != "" {throw "expected home";} #{action:"open_view",id:"work"} }
fn echo(ctx) { #{action:"reply",data:ctx.message+"!"} }
"#,
    )?;
    fs::write(
        dir.join("index.html"),
        r#"<meta charset="utf-8"><script>
const app=window.chrome.webview;
app.addEventListener("message",({data:m})=>{
  if(m.type==="init" && m.file) app.postMessage({type:"read",id:"a",offset:1,length:2});
  if(m.id==="a" && m.data.base64==="/wI=") app.postMessage({type:"invoke",id:"b",data:"ok"});
  if(m.id==="b" && m.data==="ok!") app.postMessage({type:"open_view",view:"side"});
});
</script>"#,
    )?;
    fs::write(dir.join("panel.html"), "<p>Inspector</p>")?;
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
    fs::write(
        root.join("三角.obj"),
        "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
    )?;
    fs::write(root.join("正常.txt"), "文本仍可用")?;
    fs::write(root.join("模型.MESH"), [0, 255, 2, 3])?;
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
                ensure!(start.elapsed()<Duration::from_secs(35),"等待阶段 {stage} 超时");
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
                        let fold=v.probes[FOLD].get();
                        ensure!(fold.size.width>px(0.));
                        hover(w,cx,fold.center());
                        click(w,cx,fold.center());
                        w.refresh();w.draw(cx).clear(cx);
                        ensure!(!root.read(cx).extensions.bar.open(),"收起失败");
                        click(w,cx,root.read(cx).probes[FOLD].get().center());
                        ensure!(root.read(cx).extensions.bar.open(),"展开失败");
                        state(cx).config.extension_bar=ExtensionBar::Hover;
                        hover(w,cx,point(px(40.),px(200.)));
                        w.refresh();w.draw(cx).clear(cx);
                        ensure!(!root.read(cx).extensions.bar.open(),"悬停模式应先折叠");
                        hover(w,cx,root.read(cx).probes[FOLD].get().center());
                        w.refresh();w.draw(cx).clear(cx);
                        ensure!(root.read(cx).extensions.bar.open(),"靠近未展开");
                        let icon=root.read(cx).probes[LAUNCH].get();
                        ensure!(icon.size.width>px(0.));
                        hover(w,cx,icon.center());click(w,cx,icon.center());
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
                        if !v.extensions.mounts.get(&Slot::Side).is_some_and(|m|m.ready) {return Ok(false);}
                        ensure!(v.extensions.mounts.len()==2 && v.nav.tabs.len()==1);
                        ensure!(tab(cx,v.nav.tabs[0]).title()=="模型.MESH");
                        let path=a.data_dir.as_ref().unwrap().join("三角.obj");
                        root.update(cx,|v,cx|{
                            v.act(Cmd::Cancel,w,cx);v.act(Cmd::Close,w,cx);
                            v.load_tabs(vec![path],None,w,cx);
                        });
                    }
                    4=>{
                        if !v.extensions.mounts.get(&Slot::Side).is_some_and(|m|m.ready) {return Ok(false);}
                        ensure!(tab(cx,v.nav.tabs[0]).title()=="三角.obj");
                        let path=a.data_dir.as_ref().unwrap().join("正常.txt");
                        choose_default(0,0,cx);
                        root.update(cx,|v,cx|{
                            v.act(Cmd::Cancel,w,cx);v.act(Cmd::Close,w,cx);
                            v.load_tabs(vec![path],None,w,cx);
                        });
                    }
                    5=>{
                        if v.nav.tabs.is_empty() {return Ok(false);}
                        ensure!(tab(cx,v.nav.tabs[0]).is_surface());
                        root.update(cx,|v,cx|v.act(Cmd::UseNative,w,cx));
                    }
                    6=>{
                        let Some(id)=v.nav.reading() else{return Ok(false);};
                        ensure!(tab(cx,id).text().is_some());
                        ensure!(v.nav.tabs.len()==2,"内置打开未保留扩展标签 {:?}",v.nav.tabs);
                        root.update(cx,|v,cx|v.act(Cmd::Close,w,cx));
                        choose_home(0,0,cx);
                        root.update(cx,|v,cx|v.act(Cmd::Close,w,cx));
                        let v=root.read(cx);
                        ensure!(v.nav.tabs.is_empty() && v.main_surface(cx).is_some(),
                            "主页未激活: {:?} active={:?} home={} loading={} side={:?} key={:?}",v.nav.tabs,v.nav.active,v.nav.home,v.loading,v.extensions.side,app(cx).config.extension_home);
                    }
                    7=>{
                        if !v.extensions.mounts.get(&Slot::Home).is_some_and(|m|m.ready) {return Ok(false);}
                        ensure!(v.nav.tabs.is_empty() && v.extensions.mounts.len()==1);
                        mods::toggle(0,cx);
                    }
                    8=>{
                        ensure!(a.config.extension_overrides.is_empty());
                        ensure!(!a.mods.catalog.installed[0].script().unwrap().activated());
                        ensure!(v.extensions.mounts.is_empty() && v.main_surface(cx).is_none());
                        ensure!(a.config.extension_home.is_none() && a.config.extension_grants.is_empty());
                        ensure!(a.mods.running.is_empty());
                        eprintln!("扩展通过：停用起步、图标栏折叠与悬停、无文档命令、分块、脚本往返、侧栏、Orbit、覆盖与原生打开、主页、卸载");
                        return Ok(true);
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
