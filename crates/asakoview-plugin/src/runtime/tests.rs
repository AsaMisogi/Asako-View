use super::*;
use crate::{Catalog, Hook, Placement};
mod login;
use std::{
    fs,
    path::Path,
    thread,
    time::{Duration, Instant},
};

#[test]
fn staged_script_reads_binary_data_after_install() -> Result<()> {
    let root = tempfile::tempdir()?;
    let stage = root.path().join("stage");
    let package = root.path().join("installed");
    let storage = root.path().join("plugin-data/41");
    let entry = PathBuf::from("main.rhai");
    fs::create_dir(&stage)?;
    fs::write(stage.join("util.rhai"), r#"fn file() { "网格.bin" }"#)?;
    fs::write(
        stage.join(&entry),
        r#"
        import "util" as util;
        fn read(ctx) {
            let path=path_join(ctx.plugin_data_dir,util::file());
            #{action:"reply",data:fs_read_chunk(path,ctx.message.offset,ctx.message.length)}
        }
        "#,
    )?;
    let mut script = Script::lazy(
        None,
        stage.clone(),
        entry,
        vec!["read".into()],
        vec![],
        None,
    );
    fs::rename(&stage, &package)?;
    script.relocate_pending(package.clone());
    assert!(!script.activated());
    assert!(!storage.exists());
    fs::create_dir_all(&storage)?;
    let blob = storage.join("网格.bin");
    fs::write(&blob, [0, 255, 2, 3])?;
    let ctx = |offset: i64, length: i64| Context {
        plugin_data_dir: storage.display().to_string(),
        message: serde_json::json!({"offset":offset,"length":length}),
        ..Default::default()
    };
    assert!(
        script
            .run_cancellable("read", ctx(1, 3), Arc::new(AtomicBool::new(true)))
            .is_err()
    );
    assert!(!script.activated());
    for (offset, length, expected) in [(1, 2, "/wI="), (1, 1 << 20, "/wID"), (4, 1, "")] {
        assert_eq!(
            script.run("read", ctx(offset, length))?,
            vec![Action::Reply(serde_json::json!({
                "base64": expected,"offset": offset,"size":4
            }))]
        );
    }
    for (offset, length) in [(-1, 1), (5, 1), (0, -1), (0, 0), (0, (1 << 20) + 1)] {
        assert!(script.run("read", ctx(offset, length)).is_err());
    }
    script.unload();
    assert!(!script.activated());
    fs::remove_dir_all(package)?;
    assert_eq!(fs::read(blob)?, [0, 255, 2, 3]);
    Ok(())
}

#[test]
fn gallery_preserves_order_and_checks_all_paths_and_start_page() -> Result<()> {
    let script = Script::compile(
        r#"
        fn open(ctx) {
            let gallery=#{action:"open_gallery",paths:ctx.message.paths};
            if "page" in ctx.message { gallery.page=ctx.message.page; }
            gallery
        }
        "#,
        &[],
    )?;
    let run = |message| {
        script.run(
            "open",
            Context {
                message,
                ..Default::default()
            },
        )
    };
    use serde_json::json;
    let paths = vec![
        "B.png".to_string(),
        "甲.jpg".to_string(),
        "B.png".to_string(),
    ];
    assert_eq!(
        run(json!({"paths":paths}))?,
        vec![Action::OpenGallery(paths.clone(), 1)]
    );
    assert_eq!(
        run(json!({"paths":paths,"page":3}))?,
        vec![Action::OpenGallery(paths, 3)]
    );
    for page in [json!(0), json!(-2), json!(2), json!("1"), json!(1.5)] {
        assert!(run(json!({"paths":["p"],"page":page})).is_err());
    }
    for paths in [
        json!([]),
        json!("p"),
        json!(["p", " "]),
        json!(["p", 7]),
        json!(vec!["p"; 10_001]),
    ] {
        assert!(run(json!({"paths":paths})).is_err());
    }
    Ok(())
}

#[test]
fn console_caps_text_without_splitting_unicode_or_truncating_actions() -> Result<()> {
    let script = Script::compile(
        r#"fn show(ctx) {
            for i in 0..60 { print(ctx.message); }
            #{action:"log", message:ctx.message}
        }"#,
        &[],
    )?;
    let text = "雪".repeat(Logs::ENTRY_LIMIT);
    let ctx = Context {
        message: text.clone().into(),
        ..Default::default()
    };
    let actions = script.run("show", ctx)?;
    assert_eq!(actions, vec![Action::Log(text)]);
    let logs = script.drain_logs();
    assert!(!logs.is_empty() && logs.len() < 61);
    assert!(
        logs.iter()
            .all(|e| e.message.ends_with('…') && e.message.len() <= Logs::ENTRY_LIMIT)
    );
    assert!(logs.iter().map(|e| e.message.len()).sum::<usize>() <= Logs::BUFFER_LIMIT);
    assert!(script.logs().is_empty());
    Ok(())
}

#[test]
fn cancellation_is_per_invocation() -> Result<()> {
    let script = Script::compile(
        r#"
        fn spin(ctx){print("started");loop{}}
        fn normal(ctx){let n=0; for i in 0..30000 {n+=1;} #{action:"toast",message:n.to_string()}}
        fn fail(ctx){throw "错误";}
    "#,
        &[],
    )?;
    let cancel = Arc::new(AtomicBool::new(false));
    let worker = script.clone();
    let token = cancel.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let runner = thread::spawn(move || {
        let _ = tx.send(worker.run_cancellable("spin", Context::default(), token));
    });
    let start = Instant::now();
    while script.logs().is_empty() && start.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(1));
    }
    cancel.store(true, Ordering::Relaxed);
    let err = rx.recv_timeout(Duration::from_secs(5))?.unwrap_err();
    runner.join().unwrap();
    assert_eq!(script.logs()[0].message, "started");
    assert!(err.to_string().contains("取消"), "{err:#}");
    assert_eq!(
        script.run("normal", Context::default())?,
        vec![Action::Toast("30000".into())]
    );
    assert!(script.run("fail", Context::default()).is_err());
    Ok(())
}

#[test]
fn native_calls_and_data_roundtrip() -> Result<()> {
    let root = tempfile::tempdir()?;
    let script = Script::compile(
        r#"
        fn test(ctx) {
            let dir=path_join(ctx.data_dir,"资料");
            fs_mkdir(dir);
            let path=path_join(dir,"记录.txt");
            fs_write(path,"甲");
            fs_append(path,"乙");
            if !fs_exists(path) || fs_read(path)!="甲乙" || fs_list(dir)[0]!=path {throw "文件";}
            fs_remove(path);
            fs_remove(dir);
            if fs_exists(dir) {throw "删除";}
            let data=#{title:"你好", number:1, wrap:true, list:[1,3]};
            let json=json_parse(json_stringify(data));
            let toml=toml_parse(toml_stringify(data));
            if json.title!=toml.title || !toml.wrap || toml.list[1]!=3 || json.number!=1 {throw "格式";}
            if now_unix()<=0 || now_iso().len()!=20 {throw "时间";}
            let p=exec(ctx.doc_path,[ctx.doc_title,"echo native"]);
            if !p.success || p.code!=0 || !p.stdout.contains("native") {throw p.stderr;}
            let s=shell("echo shell-ok");
            if !s.success || !s.stdout.contains("shell-ok") {throw s.stderr;}
            let add=|x|x+1;
            print("测试");
            debug(add.call(eval("40+1")));
            #{action:"log",message:"完成"}
        }
    "#,
        &[],
    )?;
    let (cmd, arg) = if cfg!(windows) {
        ("cmd.exe", "/C")
    } else {
        ("/bin/sh", "-c")
    };
    let out = script.run(
        "test",
        Context {
            data_dir: root.path().display().to_string(),
            doc_path: cmd.into(),
            doc_title: arg.into(),
            ..Default::default()
        },
    )?;
    assert_eq!(out, vec![Action::Log("完成".into())]);
    let logs = script.drain_logs();
    assert_eq!(logs[0].message, "测试");
    assert_eq!(logs[1].level, LogLevel::Debug);
    assert!(logs[1].message.contains("42"));
    assert_eq!(logs[2].level, LogLevel::Log);
    assert!(script.logs().is_empty());
    Ok(())
}

#[test]
fn theme_script_hooks_modules_and_deferred_compile() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("hybrid");
    fs::create_dir(&dir)?;
    let example =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/matcha-paper-theme/theme.toml");
    fs::copy(example, dir.join("theme.toml"))?;
    fs::write(
        dir.join("plugin.toml"),
        r#"
        id="hybrid"
        name="混合包"
        version="1"
        theme="theme.toml"
        entry="main.rhai"
        [hooks]
        on_load="load"
        on_open_document="run"
        on_save_document="run"
        on_selection="run"
        on_mode_change="run"
        [[commands]]
        id="run"
        title="执行"
        placement=["palette"]
        entry="run"
    "#,
    )?;
    fs::write(dir.join("util.rhai"), r#"fn hello() {"模块"}"#)?;
    fs::write(
        dir.join("main.rhai"),
        format!("//{}\n", "x".repeat(1024 * 1024))
            + r#"
        import "util" as util;
        fn load(ctx){print(ctx.plugin_dir);}
        fn run(ctx){#{action:"toast",message:util::hello()}}
    "#,
    )?;
    let roots = [root.path().to_owned()];
    for disabled in [vec![], vec!["hybrid".to_string()]] {
        let mut catalog = Catalog::discover(&roots, &disabled);
        assert!(
            catalog.errors.is_empty(),
            "{:?}",
            catalog.errors.first().map(|f| &f.message)
        );
        if !disabled.is_empty() {
            assert_eq!(catalog.themes().count(), 0);
            assert_eq!(catalog.hooks(Hook::Load).count(), 0);
            assert!(catalog.script(0, 0).is_none());
            catalog.installed[0].plugin.enabled = true;
        }
        assert_eq!(catalog.themes().next().unwrap().id, "matcha-paper");
        assert_eq!(catalog.commands(Placement::Palette).count(), 1);
        let (_, script, entry) = catalog.hooks(Hook::Load).next().unwrap();
        assert!(script.run(&entry, Context::default())?.is_empty());
        assert_eq!(script.logs()[0].message, dir.display().to_string());
        for hook in [
            Hook::OpenDocument,
            Hook::SaveDocument,
            Hook::Selection,
            Hook::ModeChange,
        ] {
            assert_eq!(catalog.hooks(hook).next().unwrap().2, "run");
        }
        let (script, name) = catalog.script(0, 0).unwrap();
        assert_eq!(
            script.run(&name, Context::default())?,
            vec![Action::Toast("模块".into())]
        );
    }
    Ok(())
}

#[test]
fn actions_keep_types_and_empty_edits() -> Result<()> {
    let script = Script::compile(
        r#"
      fn run(ctx){
        let actions=[
          #{action:"goto_page",page:12},
          #{action:"add_note",note:"读后感",color:"rose"},
          #{action:"open_file",path:"笔记.md"},
          #{action:"open_url",url:"https://example.org"},
          #{action:"replace_selection",text:""},
          #{action:"insert_text",text:ctx.doc_kind},
          #{action:"set_document_text",text:ctx.document_text},
          #{action:"save_document"},
          #{action:"set_theme",theme_id:ctx.theme_id + ":" + ctx.theme_variant},
          #{action:"set_view_mode",mode:ctx.view_mode},
          #{action:"set_config",key:"source_word_wrap",value:false},
          #{action:"run_command",command:"search"}
        ];
        for i in 0..40 {actions.push(#{action:"log",message:"test"});}
        actions
      }
    "#,
        &[],
    )?;
    let actions = script.run(
        "run",
        Context {
            doc_kind: "markdown".into(),
            view_mode: "source".into(),
            document_text: "文".into(),
            theme_id: "paper".into(),
            theme_variant: "dark".into(),
            ..Default::default()
        },
    )?;
    assert_eq!(actions.len(), 52);
    assert_eq!(
        &actions[..12],
        &[
            Action::Goto(12, String::new()),
            Action::AddNote("读后感".into(), "rose".into(), String::new()),
            Action::OpenFile("笔记.md".into()),
            Action::OpenUrl("https://example.org".into()),
            Action::ReplaceSelection(String::new()),
            Action::InsertText("markdown".into()),
            Action::SetDocumentText("文".into()),
            Action::SaveDocument,
            Action::SetTheme("paper:dark".into()),
            Action::SetViewMode("source".into()),
            Action::SetConfig("source_word_wrap".into(), false.into()),
            Action::RunCommand("search".into()),
        ]
    );
    Ok(())
}
