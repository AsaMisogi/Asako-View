//! 每个插件复用只读 AST、日志和惰性 HTTPS 连接池，不共享活动调用的引擎状态。
//! 每次调用独立绑定目录、模块缓存与取消令牌，两个窗口并发运行时互不取消。
use super::{Command, host};
mod login;
use anyhow::{Context as _, Result, bail, ensure};
pub use login::WebLoginSpec;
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
    /// 配色家族不因系统外观变化而改变；另传当前使用的实际一面。
    pub theme_variant: String,
    pub plugin_dir: String,
    /// API 2 的可写数据目录，与会被卸载的插件代码分离。宿主只给出路径，
    /// 脚本第一次写入时自行创建；用户数据目录不可用或旧版脚本时为空。
    pub plugin_data_dir: String,
    pub data_dir: String,
    pub view_id: String,
    pub message: serde_json::Value,
}

#[derive(Debug, PartialEq)]
pub enum Action {
    Copy(String, String),
    Toast(String),
    Goto(usize, String),
    AddNote(String, String, String),
    OpenFile(String),
    /// 顺序由脚本决定，起始页与 goto_page 一样从 1 开始。
    OpenGallery(Vec<String>, usize),
    OpenOnlineGallery(crate::OnlineGallery),
    OpenDynamicGallery(crate::DynamicGallerySpec),
    WebLogin(WebLoginSpec),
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
    OpenView(String),
    Reply(serde_json::Value),
}
impl Action {
    fn parse(
        value: Dynamic,
        script: &Script,
        root: &str,
        provider: Option<&crate::SessionCheckpoint>,
    ) -> Result<Self> {
        let mut m = value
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
            "web_login" => {
                let mut spec = WebLoginSpec::parse(m)?;
                spec.bind(root, script.0.activation.clone())?;
                Self::WebLogin(spec)
            }
            "open_dynamic_gallery" => Self::OpenDynamicGallery(crate::DynamicGallerySpec::parse(
                m,
                &script.0.sessions,
                provider.context("未声明 gallery_provider.resolve")?,
                root,
                script.0.activation.clone(),
                script.0.plugin_id.as_deref(),
            )?),
            "open_gallery" => {
                // 目录可跨卷，页面次序未必是文件名次序；解析时不排序、去重或遍历磁盘。
                // 直接取走数组，避免大图库在 Rhai 与 Rust 交界处复制一整份路径清单。
                let items = m
                    .remove("paths")
                    .and_then(|v| v.try_cast::<Array>())
                    .context("paths 应为图片路径数组")?;
                ensure!(
                    (1..=10_000).contains(&items.len()),
                    "图库应有 1 至 10000 张图片"
                );
                let page = match m.get("page") {
                    None => 1,
                    Some(n) => n
                        .as_int()
                        .ok()
                        .and_then(|n| usize::try_from(n).ok())
                        .filter(|n| (1..=items.len()).contains(n))
                        .context("起始页应在图库页码范围内")?,
                };
                crate::gallery::parse(
                    items,
                    page,
                    m,
                    script.0.plugin_id.as_deref(),
                    &script.0.activation,
                )?
            }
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
            "open_view" => Self::OpenView(required("id")?),
            "reply" => Self::Reply(rhai::serde::from_dynamic(
                m.get("data").context("缺少 data")?,
            )?),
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
struct LogBuffer {
    entries: VecDeque<LogEntry>,
    bytes: usize,
}

#[derive(Default)]
struct Logs(Mutex<LogBuffer>);

impl Logs {
    // 插件停用后仍保留控制台。不能仅限制行数：一条调试输出就可能包含整张
    // 图片的 Base64。这里只限制显示副本，脚本结果和交给页面的数据保持原样。
    const ENTRY_LIMIT: usize = 16 << 10;
    const BUFFER_LIMIT: usize = 512 << 10;

    fn push(&self, level: LogLevel, message: &str) {
        let message = if message.len() > Self::ENTRY_LIMIT {
            let end = message.floor_char_boundary(Self::ENTRY_LIMIT - "…".len());
            format!("{}…", &message[..end])
        } else {
            message.to_owned()
        };
        let mut q = self.0.lock().unwrap_or_else(|e| e.into_inner());
        while q.entries.len() >= 1024 || q.bytes + message.len() > Self::BUFFER_LIMIT {
            q.bytes -= q.entries.pop_front().unwrap().message.len();
        }
        q.bytes += message.len();
        q.entries.push_back(LogEntry { level, message });
    }
}

pub(crate) fn isolate<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .map_err(|_| anyhow::anyhow!("脚本异常，已中止"))?
}

struct ScriptInner {
    plugin_id: Option<String>,
    assets: Arc<crate::assets::Registry>,
    entry: Option<PathBuf>,
    entries: Vec<String>,
    // 清单已验证的视图与入口成对匹配，不能让同名命令或钩子冒充 handler。
    handlers: Vec<(String, String)>,
    resolver: Option<String>,
    activation: crate::SessionEpoch,
    directory: PathBuf,
    ast: OnceLock<std::result::Result<AST, String>>,
    // 请求参数、认证头和取消状态只属于单次调用；停用插件后不再复用旧连接。
    api_pool: Arc<OnceLock<ureq::Agent>>,
    sessions: host::session::Sessions,
    logs: Arc<Logs>,
}
#[derive(Clone)]
pub struct Script(Arc<ScriptInner>);
impl Script {
    fn engine(
        &self,
        cancel: Arc<AtomicBool>,
        root: String,
        progress: Option<crate::DownloadProgress>,
    ) -> Engine {
        let mut engine = Engine::new();
        engine
            .set_max_operations(0)
            .set_max_string_size(0)
            .set_max_array_size(0)
            .set_max_map_size(0)
            // 保留安全表达式嵌套深度上限，防止恶意/异常脚本触发原生栈溢出击穿 catch_unwind。
            .set_max_expr_depths(64, 64)
            .set_module_resolver(FileModuleResolver::new_with_path(&self.0.directory));
        // 脚本只提供相对文件名。根和登记簿由本次调用绑定，不接受页面指定其他插件。
        let assets = self.0.assets.clone();
        let activation = self.0.activation.clone();
        let base = root.clone();
        engine.register_fn(
            "register_asset",
            move |relative: &str| -> Result<String, Box<rhai::EvalAltResult>> {
                crate::PrivateAsset::new(&base, relative, &activation)
                    .and_then(|a| assets.register(a))
                    .map_err(|_| "invalid_asset".into())
            },
        );
        let assets = self.0.assets.clone();
        engine.register_fn("release_asset", move |id: &str| assets.release(id));
        host::register(
            &mut engine,
            cancel,
            self.0.api_pool.clone(),
            host::Network {
                root,
                progress,
                sessions: self.0.sessions.clone(),
            },
        );
        engine
    }

    fn ast(&self, engine: &Engine, inline: Option<&str>) -> Result<&AST> {
        let compiled = self.0.ast.get_or_init(|| {
            // 首次调用前再校验一次路径，防止扫描后入口被替换为目录外的链接。
            // 编译成功后只保留 AST，不再同时驻留源码。
            let source;
            let text = match inline {
                Some(text) => text,
                None => {
                    let entry = self.0.entry.as_ref().ok_or("脚本入口不存在")?;
                    let file = super::asset(&self.0.directory, entry).map_err(|e| e.to_string())?;
                    source = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
                    &source
                }
            };
            let ast = engine.compile(text).map_err(|e| e.to_string())?;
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

    fn new(directory: PathBuf, entry: Option<PathBuf>, entries: Vec<String>) -> Self {
        Self(Arc::new(ScriptInner {
            plugin_id: None,
            assets: Default::default(),
            entry,
            entries,
            handlers: vec![],
            resolver: None,
            activation: Default::default(),
            directory,
            ast: OnceLock::new(),
            api_pool: Arc::default(),
            sessions: Default::default(),
            logs: Arc::default(),
        }))
    }
    pub(crate) fn lazy(
        plugin_id: Option<String>,
        directory: PathBuf,
        entry: PathBuf,
        entries: Vec<String>,
        handlers: Vec<(String, String)>,
        resolver: Option<String>,
    ) -> Self {
        let mut script = Self::new(directory, Some(entry), entries);
        let inner = Arc::get_mut(&mut script.0).unwrap();
        inner.plugin_id = plugin_id;
        inner.handlers = handlers;
        inner.resolver = resolver;
        script
    }
    /// 安装包从暂存目录原子移入用户目录后，脚本和相对模块须从新位置延迟加载。
    /// 此时插件从未运行过；若调用方仍持有克隆，也不向它共享一份会变化的入口。
    pub(crate) fn relocate_pending(&mut self, directory: PathBuf) {
        debug_assert!(!self.activated());
        if let Some(inner) = Arc::get_mut(&mut self.0) {
            inner.directory = directory;
        } else {
            *self = Self::lazy(
                self.0.plugin_id.clone(),
                directory,
                self.0.entry.clone().unwrap(),
                self.0.entries.clone(),
                self.0.handlers.clone(),
                self.0.resolver.clone(),
            );
        }
    }
    /// 关闭插件时立刻断开目录对编译结果的引用。在途任务持有旧实例，
    /// 退出后自行释放；保留控制台记录，重新启用时再读取脚本。
    pub(crate) fn unload(&mut self) {
        let old = &self.0;
        if old.entry.is_some() {
            self.revoke_sessions();
            self.0 = Arc::new(ScriptInner {
                plugin_id: old.plugin_id.clone(),
                assets: Default::default(),
                directory: old.directory.clone(),
                entry: old.entry.clone(),
                entries: old.entries.clone(),
                handlers: old.handlers.clone(),
                resolver: old.resolver.clone(),
                activation: Default::default(),
                ast: OnceLock::new(),
                api_pool: Arc::default(),
                sessions: Default::default(),
                logs: old.logs.clone(),
            });
        }
    }
    pub fn activated(&self) -> bool {
        self.0.ast.get().is_some()
    }

    /// 宿主在 invoke 入队时记录，不需要预知脚本将选用的会话名。
    pub fn session_checkpoint(&self) -> crate::SessionCheckpoint {
        self.0.sessions.checkpoint()
    }

    pub fn session_epoch(&self, root: &str, name: &str) -> Result<crate::SessionEpoch> {
        self.0.sessions.epoch(name, root)
    }

    /// 只由宿主在确认原视图、授权、请求及前台身份后调用。root 与 Context.plugin_data_dir 相同。
    pub fn prepare_login(
        &self,
        root: &str,
        spec: &WebLoginSpec,
        checkpoint: &crate::SessionCheckpoint,
        wake: Option<crate::LoginWake>,
    ) -> Result<crate::LoginLease> {
        ensure!(spec.belongs_to(root, &self.0.activation), "stale_session");
        self.0.sessions.prepare_login(root, spec, checkpoint, wake)
    }

    /// 停用、替换目录或退出时撤销整个旧实例；不删除用户保存的会话。
    pub fn revoke_sessions(&self) {
        self.0.activation.revoke();
        self.0.assets.clear();
        self.0.sessions.retire();
    }

    /// SharedBuffer 的宿主入口。root 必须来自与 Context.plugin_data_dir 相同的宿主路径；
    /// 页面只能提交 asset_id、偏移和长度，不能把任意磁盘路径交给此方法。
    pub fn register_asset(&self, root: &str, relative: &str) -> Result<String> {
        self.0.assets.register(crate::PrivateAsset::new(
            root,
            relative,
            &self.0.activation,
        )?)
    }
    pub fn read_asset(
        &self,
        root: &str,
        id: &str,
        offset: u64,
        length: u64,
    ) -> Result<crate::ByteChunk> {
        self.0.assets.get(id, root)?.read_bytes(offset, length)
    }
    pub fn release_asset(&self, id: &str) {
        self.0.assets.release(id)
    }
    pub fn owns_gallery(&self, gallery: &crate::GalleryIdentity) -> bool {
        gallery.matches(self.0.plugin_id.as_deref(), &self.0.activation)
    }
    /// 由候选视图自己的 Script 调用。未授权、已停用或同名插件重载后都拿不到载荷。
    pub fn gallery_event(
        &self,
        gallery: &crate::GalleryIdentity,
        kind: crate::GalleryEventKind,
        page: usize,
    ) -> Option<crate::GalleryEvent> {
        if !self.owns_gallery(gallery) {
            return None;
        }
        gallery.payload(kind, page)
    }

    /// 无清单的独立脚本。目录插件应通过 Catalog 加载，以便模块按其所在目录解析。
    pub fn compile(src: &str, commands: &[Command]) -> Result<Self> {
        let script = Self::new(
            std::env::current_dir()?,
            None,
            commands.iter().map(|c| c.entry.clone()).collect(),
        );
        script.ast(
            &script.engine(Arc::default(), String::new(), None),
            Some(src),
        )?;
        Ok(script)
    }

    pub fn logs(&self) -> Vec<LogEntry> {
        self.0
            .logs
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .iter()
            .cloned()
            .collect()
    }
    pub fn drain_logs(&self) -> Vec<LogEntry> {
        let mut q = self.0.logs.0.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *q).entries.into()
    }

    pub fn run(&self, entry: &str, ctx: Context) -> Result<Vec<Action>> {
        self.run_cancellable(entry, ctx, Arc::default())
    }

    /// 在后台、且尚未占用图片下载或像素解码名额时调用。只传章节、1 起算页码和原因，
    /// 不复制文档正文、选区或页面消息。解析结果永远不送进 Action::parse。
    pub fn resolve_gallery_page(
        &self,
        spec: &crate::DynamicGallerySpec,
        page: usize,
        reason: crate::GalleryReason,
        cancel: Arc<AtomicBool>,
    ) -> Result<crate::ResolvedGalleryPage, crate::GalleryError> {
        use crate::GalleryError::*;
        let entry = self.0.resolver.as_deref().ok_or(InvalidRequest)?;
        if !spec.belongs_to(&self.0.activation)
            || !(1..=spec.count()).contains(&page)
            || (reason == crate::GalleryReason::Prefetch
                && spec.prefetch() == crate::GalleryPrefetch::None)
        {
            return Err(InvalidRequest);
        }
        let live = || spec.is_current() && !cancel.load(Ordering::Acquire);
        if !live() {
            return Err(Cancelled);
        }
        let result = isolate(|| {
            let mut engine = self.engine(cancel.clone(), spec.root.clone(), None);
            let token = cancel.clone();
            let owner = spec.clone();
            // 不把签名、头或 resolver 抛出的文本带到控制台/错误提示。
            engine
                .on_print(|_| {})
                .on_debug(|_, _, _| {})
                .on_progress(move |_| {
                    (!owner.is_current() || token.load(Ordering::Acquire)).then_some(Dynamic::UNIT)
                });
            let ast = self.ast(&engine, None)?;
            let ctx = rhai::serde::to_dynamic(serde_json::json!({
                "chapter": spec.chapter(), "page": page, "reason": reason.as_str()
            }))?;
            Ok(engine.call_fn::<Dynamic>(&mut Scope::new(), ast, entry, (ctx,))?)
        });
        if !live() {
            return Err(Cancelled);
        }
        let resolved = crate::ResolvedGalleryPage::parse(
            result.map_err(|_| ResolverFailed)?,
            spec,
            &self.0.sessions,
            &self.0.assets,
        );
        if !live() {
            return Err(Cancelled);
        }
        resolved
    }
    /// 在宿主后台线程调用。用户将 cancel 设为 true 后，下一个 Rhai 进度点或外部命令轮询点
    /// 抛出终止异常，同时终止仍在运行的子进程。
    pub fn run_cancellable(
        &self,
        entry: &str,
        ctx: Context,
        cancel: Arc<AtomicBool>,
    ) -> Result<Vec<Action>> {
        self.run_observed(entry, ctx, cancel, None)
    }

    pub fn run_observed(
        &self,
        entry: &str,
        mut ctx: Context,
        cancel: Arc<AtomicBool>,
        progress: Option<crate::DownloadProgress>,
    ) -> Result<Vec<Action>> {
        isolate(|| {
            ensure!(
                self.0.activation.is_current() && !cancel.load(Ordering::Relaxed),
                "脚本已取消"
            );
            ensure!(
                self.0.resolver.as_deref() != Some(entry),
                "图集解析入口不能作为普通动作执行"
            );
            let provider = self.0.resolver.as_ref().map(|_| self.session_checkpoint());
            let mut engine = self.engine(cancel.clone(), ctx.plugin_data_dir.clone(), progress);
            let ast = self.ast(&engine, None)?;
            // 任务可能刚等完首次编译或等到同一插件的其他窗口完成编译。
            // 取消只属于本次调用，不应当被 OnceLock 当成编译错误永久缓存。
            ensure!(!cancel.load(Ordering::Relaxed), "脚本已取消");
            let print = self.0.logs.clone();
            let debug = print.clone();
            engine
                .on_print(move |msg| print.push(LogLevel::Print, msg))
                .on_debug(move |msg, src, pos| {
                    debug.push(
                        LogLevel::Debug,
                        &format!("{} {pos}: {msg}", src.unwrap_or("Mod")),
                    )
                })
                .on_progress(move |_| {
                    cancel
                        .load(Ordering::Relaxed)
                        .then(|| Dynamic::from("脚本已取消"))
                });
            ctx.plugin_dir = self.0.directory.to_string_lossy().into_owned();
            let login_handler = !ctx.plugin_data_dir.is_empty()
                && self
                    .0
                    .handlers
                    .iter()
                    .any(|(view, handler)| *view == ctx.view_id && handler == entry);
            let root = if login_handler || self.0.resolver.is_some() {
                ctx.plugin_data_dir.clone()
            } else {
                String::new()
            };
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
            // 先看原始数组，避免前置 log 生效，或另一个非法动作的错误文本泄漏登录参数。
            if values.iter().any(|v| {
                v.read_lock::<Map>().is_some_and(|m| {
                    m.get("action")
                        .and_then(|a| a.clone().into_string().ok())
                        .as_deref()
                        == Some("web_login")
                })
            }) {
                ensure!(values.len() == 1, "web_login 必须是唯一动作");
                ensure!(login_handler, "网页登录仅支持 API 2 视图处理器");
            }
            let actions = values
                .into_iter()
                .map(|v| Action::parse(v, self, &root, provider.as_ref()))
                .collect::<Result<Vec<_>>>()?;
            ensure!(self.0.activation.is_current(), "插件已停用");
            for action in &actions {
                if let Action::Log(msg) = action {
                    self.0.logs.push(LogLevel::Log, msg);
                }
            }
            Ok(actions)
        })
    }
}

#[cfg(test)]
mod tests;
