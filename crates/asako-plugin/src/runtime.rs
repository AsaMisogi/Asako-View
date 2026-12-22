//! 不向 Rhai 注册文件、网络、进程、剪贴板或 GPUI 对象。脚本仅能交回经过类型检查的动作。
use super::Command;
use anyhow::{Context as _, Result, bail, ensure};
use rhai::{AST, Array, Dynamic, Engine, INT, Map, Scope};
use std::sync::{Arc, OnceLock};

/// 全局共享一只只读沙箱 Rhai 引擎，首次需要编译或执行脚本时才惰性初始化；
/// 若用户未启用任何脚本插件，冷启动全程零 Rhai 内存与初始化开销。
fn shared_engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let mut engine = Engine::new();
        engine
            .set_max_operations(50_000)
            .set_max_call_levels(32)
            .set_max_expr_depths(48, 32)
            .set_max_string_size(1 << 20)
            .set_max_map_size(256)
            .set_max_array_size(8192)
            .set_max_variables(256)
            .set_max_functions(128)
            .disable_symbol("eval")
            .disable_symbol("print")
            .disable_symbol("debug");
        // 大段划词由原生单遍统计，避免每个字符都花掉脚本的解释执行预算。
        engine.register_fn("han_count", |s: &str| {
            s.chars()
                .filter(|&c| {
                    matches!(
                        c,
                        '\u{3400}'..='\u{4dbf}'
                            | '\u{4e00}'..='\u{9fff}'
                            | '\u{f900}'..='\u{faff}'
                            | '\u{20000}'..='\u{2fa1f}'
                            | '\u{30000}'..='\u{3347f}'
                    )
                })
                .count() as INT
        });
        engine.register_fn("non_blank_count", |s: &str| {
            s.chars().filter(|c| !c.is_whitespace()).count() as INT
        });
        // Rhai 普通函数形参在入栈时会恢复可写。解析 ctx 时返回只读值，
        // 而不是把底层 Map 借给脚本（on_var 是 1.27 标记为易变的扩展 API）。
        #[allow(deprecated)]
        engine.on_var(|name, _, ctx| {
            Ok(if name == "ctx" {
                ctx.scope()
                    .get_value::<Dynamic>(name)
                    .map(Dynamic::into_read_only)
            } else {
                None
            })
        });
        engine
    })
}

#[derive(Default)]
pub struct Context {
    pub doc_title: String,
    pub doc_path: String,
    pub page_number: usize,
    pub page_count: usize,
    pub selected_text: String,
    pub zoom_percent: f64,
}
impl Context {
    fn snapshot(self) -> Dynamic {
        let map: Map = [
            ("doc_title".into(), self.doc_title.into()),
            ("doc_path".into(), self.doc_path.into()),
            ("page_number".into(), (self.page_number as INT).into()),
            ("page_count".into(), (self.page_count as INT).into()),
            ("selected_text".into(), self.selected_text.into()),
            ("zoom_percent".into(), self.zoom_percent.into()),
        ]
        .into_iter()
        .collect();
        Dynamic::from_map(map).into_read_only()
    }
}
#[derive(Debug, PartialEq)]
pub enum Action {
    Copy(String, String),
    Toast(String),
    Goto(usize, String),
    AddNote(String, String, String),
}
impl Action {
    fn parse(value: Dynamic) -> Result<Self> {
        let m = value
            .try_cast::<Map>()
            .context("命令应返回动作 Map 或数组")?;
        let string = |k: &str| m.get(k).and_then(|v| v.clone().into_string().ok());
        let required = |k: &str| {
            string(k)
                .filter(|s| !s.is_empty())
                .with_context(|| format!("缺少 {k}"))
        };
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
            _ => bail!("未知的 Mod 动作"),
        })
    }
}
pub(crate) fn isolate<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .map_err(|_| anyhow::anyhow!("脚本异常，已中止"))?
}
struct ScriptInner {
    source: String,
    entries: Vec<String>,
    ast: OnceLock<std::result::Result<AST, String>>,
}

#[derive(Clone)]
pub struct Script(Arc<ScriptInner>);
impl Script {
    fn compile_ast(src: &str, entries: &[String]) -> Result<AST> {
        let ast = shared_engine().compile(src)?;
        for entry in entries {
            ensure!(
                ast.iter_functions()
                    .any(|f| f.name == *entry && f.params == ["ctx"]),
                "找不到函数 {entry}(ctx)",
            );
        }
        Ok(ast)
    }
    /// 立即校验并编译（用于已启用脚本的后台健康检查与沙箱测试）。
    pub(crate) fn compile(src: &str, commands: &[Command]) -> Result<Self> {
        let entries: Vec<String> = commands.iter().map(|c| c.entry.clone()).collect();
        let ast = Self::compile_ast(src, &entries)?;
        let cell = OnceLock::new();
        let _ = cell.set(Ok(ast));
        Ok(Self(Arc::new(ScriptInner {
            source: src.to_owned(),
            entries,
            ast: cell,
        })))
    }
    /// 延迟编译（用于已禁用脚本，启动期零 Rhai 初始化开销；启用后首次调用再按需编译）。
    pub(crate) fn deferred(src: String, commands: &[Command]) -> Self {
        Self(Arc::new(ScriptInner {
            source: src,
            entries: commands.iter().map(|c| c.entry.clone()).collect(),
            ast: OnceLock::new(),
        }))
    }
    pub fn run(&self, entry: &str, ctx: Context) -> Result<Vec<Action>> {
        isolate(|| {
            let compiled = self.0.ast.get_or_init(|| {
                Self::compile_ast(&self.0.source, &self.0.entries).map_err(|e| format!("{e:#}"))
            });
            let ast = compiled.as_ref().map_err(|msg| anyhow::anyhow!("{msg}"))?;
            let result = shared_engine().call_fn::<Dynamic>(
                &mut Scope::new(),
                ast,
                entry,
                (ctx.snapshot(),),
            )?;
            let values = if result.is_array() {
                result.cast::<Array>()
            } else {
                vec![result]
            };
            ensure!(values.len() <= 32, "返回动作过多");
            values.into_iter().map(Action::parse).collect()
        })
    }
}
