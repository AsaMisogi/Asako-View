//! 共享的是只读 AST 和每个插件的日志，不共享活动调用的引擎状态。
//! 每次调用独立绑定目录、模块缓存与取消令牌，两个窗口并发运行时互不取消。
use super::{Command, host};
use anyhow::{Context as _, Result, bail, ensure};
use rhai::{AST, Array, Dynamic, Engine, Map, Scope, module_resolvers::FileModuleResolver};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Default, serde::Serialize)]
pub struct Context {
    pub doc_title: String,
    pub doc_path: String,
    pub page_number: usize,
    pub page_count: usize,
    pub selected_text: String,
    pub zoom_percent: f64,
    pub doc_kind: String,
    pub view_mode: String,
    pub document_text: String,
    pub theme_id: String,
    pub plugin_dir: String,
    pub data_dir: String,
}

#[derive(Debug, PartialEq)]
pub enum Action {
    Copy(String, String),
    Toast(String),
    Goto(usize, String),
    AddNote(String, String, String),
    OpenFile(String),
    OpenUrl(String),
    ReplaceSelection(String),
    InsertText(String),
    SetDocumentText(String),
    SaveDocument,
    SetTheme(String),
    SetViewMode(String),
    SetConfig(String, serde_json::Value),
    RunCommand(String),
    Log(String),
}
impl Action {
    fn parse(value: Dynamic) -> Result<Self> {
        let m = value
            .try_cast::<Map>()
            .context("命令应返回动作 Map、数组或 ()")?;
        let string = |k: &str| m.get(k).and_then(|v| v.clone().into_string().ok());
        let required = |k: &str| {
            string(k)
                .filter(|s| !s.is_empty())
                .with_context(|| format!("缺少 {k}"))
        };
        // 空文本也是合法编辑（删除选区或清空全文），但字段本身不能省略。
        let text = || string("text").context("需要字符串 text");
        let toast = string("toast").unwrap_or_default();
        Ok(match required("action")?.as_str() {
            "copy" => Self::Copy(required("text")?, toast),
            "toast" => Self::Toast(required("message")?),
            "goto_page" => Self::Goto(
                m.get("page")
                    .and_then(|v| v.as_int().ok())
                    .filter(|p| *p > 0)
                    .context("页码应从 1 开始")? as usize,
                toast,
            ),
            "add_note" => Self::AddNote(
                required("note")?,
                string("color").unwrap_or_else(|| "amber".into()),
                toast,
            ),
            "open_file" => Self::OpenFile(required("path")?),
            "open_url" => Self::OpenUrl(required("url")?),
            "replace_selection" => Self::ReplaceSelection(text()?),
            "insert_text" => Self::InsertText(text()?),
            "set_document_text" => Self::SetDocumentText(text()?),
            "save_document" => Self::SaveDocument,
            "set_theme" => Self::SetTheme(required("theme_id").or_else(|_| required("id"))?),
            "set_view_mode" => {
                let mode = required("mode")?;
                ensure!(
                    matches!(mode.as_str(), "reading" | "source"),
                    "无效的文档模式 {mode}"
                );
                Self::SetViewMode(mode)
            }
            "set_config" => Self::SetConfig(
                required("key")?,
                rhai::serde::from_dynamic(m.get("value").context("缺少 value")?)?,
            ),
            "run_command" => Self::RunCommand(required("command").or_else(|_| required("id"))?),
            "log" => Self::Log(required("message")?),
            name => bail!("未知的 Mod 动作：{name}"),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Print,
    Debug,
    Log,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub level: LogLevel,
    pub message: String,
}

#[derive(Default)]
struct Logs(Mutex<VecDeque<LogEntry>>);
impl Logs {
    fn push(&self, level: LogLevel, message: String) {
        let mut q = self.0.lock().unwrap_or_else(|e| e.into_inner());
        // 只淘汰过期的显示记录，避免循环 print 占满宿主内存，不限制脚本或返回动作数。
        if q.len() >= 1024 {
            q.pop_front();
        }
        q.push_back(LogEntry { level, message });
    }
}

pub(crate) fn isolate<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .map_err(|_| anyhow::anyhow!("脚本异常，已中止"))?
}

struct ScriptInner {
    source: String,
    entries: Vec<String>,
    directory: PathBuf,
    ast: OnceLock<std::result::Result<AST, String>>,
    logs: Arc<Logs>,
}
#[derive(Clone)]
pub struct Script(Arc<ScriptInner>);
impl Script {
    fn engine(&self, cancel: Arc<AtomicBool>) -> Engine {
        let mut engine = Engine::new();
        engine
            .set_max_operations(0)
            .set_max_string_size(0)
            .set_max_array_size(0)
            .set_max_map_size(0)
            // 保留安全表达式嵌套深度上限，防止恶意/异常脚本触发原生栈溢出击穿 catch_unwind。
            .set_max_expr_depths(64, 64)
            .set_module_resolver(FileModuleResolver::new_with_path(&self.0.directory));
        host::register(&mut engine, cancel);
        engine
    }

    fn ast(&self, engine: &Engine) -> Result<&AST> {
        let compiled = self.0.ast.get_or_init(|| {
            let ast = engine.compile(&self.0.source).map_err(|e| e.to_string())?;
            for entry in &self.0.entries {
                if !ast
                    .iter_functions()
                    .any(|f| f.name == *entry && f.params.len() == 1)
                {
                    return Err(format!("找不到函数 {entry}(ctx)"));
                }
            }
            Ok(ast)
        });
        compiled.as_ref().map_err(|msg| anyhow::anyhow!("{msg}"))
    }

    pub(crate) fn new(
        source: String,
        entries: Vec<String>,
        directory: PathBuf,
        enabled: bool,
    ) -> Result<Self> {
        let script = Self(Arc::new(ScriptInner {
            source,
            entries,
            directory,
            ast: OnceLock::new(),
            logs: Arc::default(),
        }));
        if enabled {
            script.ast(&script.engine(Arc::default()))?;
        }
        Ok(script)
    }

    /// 无清单的独立脚本。目录插件应通过 Catalog 加载，以便模块按其所在目录解析。
    pub fn compile(src: &str, commands: &[Command]) -> Result<Self> {
        Self::new(
            src.into(),
            commands.iter().map(|c| c.entry.clone()).collect(),
            std::env::current_dir()?,
            true,
        )
    }

    pub fn logs(&self) -> Vec<LogEntry> {
        self.0
            .logs
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }
    pub fn drain_logs(&self) -> Vec<LogEntry> {
        self.0
            .logs
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect()
    }

    pub fn run(&self, entry: &str, ctx: Context) -> Result<Vec<Action>> {
        self.run_cancellable(entry, ctx, Arc::default())
    }
    /// 在宿主后台线程调用。用户将 cancel 设为 true 后，下一个 Rhai 进度点或外部命令轮询点
    /// 抛出终止异常，同时终止仍在运行的子进程。
    pub fn run_cancellable(
        &self,
        entry: &str,
        mut ctx: Context,
        cancel: Arc<AtomicBool>,
    ) -> Result<Vec<Action>> {
        isolate(|| {
            ensure!(!cancel.load(Ordering::Relaxed), "脚本已取消");
            let mut engine = self.engine(cancel.clone());
            let ast = self.ast(&engine)?;
            let print = self.0.logs.clone();
            let debug = print.clone();
            engine
                .on_print(move |msg| print.push(LogLevel::Print, msg.into()))
                .on_debug(move |msg, src, pos| {
                    debug.push(
                        LogLevel::Debug,
                        format!("{} {pos}: {msg}", src.unwrap_or("Mod")),
                    )
                })
                .on_progress(move |_| {
                    cancel
                        .load(Ordering::Relaxed)
                        .then(|| Dynamic::from("脚本已取消"))
                });
            ctx.plugin_dir = self.0.directory.to_string_lossy().into_owned();
            let snapshot = rhai::serde::to_dynamic(ctx)?;
            let result = match engine.call_fn::<Dynamic>(&mut Scope::new(), ast, entry, (snapshot,))
            {
                // Rhai 的 Display 只给出 Script terminated，显式保留取消与脚本报错的区别。
                Err(e) if matches!(e.unwrap_inner(), rhai::EvalAltResult::ErrorTerminated(..)) => {
                    bail!("脚本已取消")
                }
                other => other?,
            };
            if result.is_unit() {
                return Ok(vec![]);
            }
            let values = if result.is_array() {
                result.cast::<Array>()
            } else {
                vec![result]
            };
            let actions = values
                .into_iter()
                .map(Action::parse)
                .collect::<Result<Vec<_>>>()?;
            for action in &actions {
                if let Action::Log(msg) = action {
                    self.0.logs.push(LogLevel::Log, msg.clone());
                }
            }
            Ok(actions)
        })
    }
}

#[cfg(test)]
mod tests;
