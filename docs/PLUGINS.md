# AsakoView 扩展开发指南 · API 2

想把阅读器用成图纸工作台？在 **Ctrl+, → 插件与 Mod → 插件市场** 安装 **Draft**，点「定位插件」后启用。打开示例相机，点「图层」隐藏镜头，再按 **F10** 只看画布，按 **Esc** 返回。也可以把它设为主页，或直接拖入文本 DXF。想转动三维模型，试试同样能离线安装的 **Orbit** 和 OBJ 文件。

这两个示例都只用本地 HTML 和 JavaScript，不需要本机脚本。本文的 `dock`、`width`、`share`、`new_view`、`set_title`、图集与分块脚本接口从 **AsakoView 1.3** 起可用，清单仍写 `api = 2`。

## 1. 使用、安装与退出

- **扩展图标栏**：点图标执行主功能，拼图按钮收起或展开，右键打开管理页。放不下时用箭头翻页。设置可选「无扩展时隐藏」（默认，按已启用数）、「保持显示」、「保持隐藏」或「隐藏，鼠标靠近时显示」。手动切换只影响当前窗口；隐藏后可用文件菜单或 Ctrl+K 搜「扩展栏」找回。极窄窗口优先保留窗口控制键。
- **入口**：Ctrl+K 搜视图名或命令名。标签页可独立打开，侧栏可与原文并排使用。默认先按内置格式识别，再交给声明后缀的扩展；多个扩展支持同一格式时，先发现的生效。在管理页点「优先用此视图打开」可让它优先接管所列后缀。想临时跳过它？在扩展文件标签的文件菜单选「用内置阅读器打开」，不改偏好。
- **本地导入**：在「本地插件 → 导入插件」选文件夹或 ZIP。文件夹里应有 `plugin.toml`；ZIP 可以直接包含这个文件，也可只包一层目录。一次一个插件，清单至多 64 KiB，压缩包和解压内容各至多 256 MiB、16,384 项。目录导入跳过 .git；拒绝链接、非法路径、保留标记和同名冲突。只复制，不移动原件。**导入和市场安装后都须手动启用**，旧版脚本也不例外。
- **本地开发**：也可把包放进 `%APPDATA%\AsakoView\plugins\`，点「重新扫描」。程序旁的 plugins 及从本项目 Cargo 调试或发布目录运行时的仓库示例也会被发现。不要重复放同一 ID。手动放置的旧版脚本可能直接生效。新 API 2 包和版本或权限范围改变的包需重新授权。重新扫描会重建页面，请把需要跨会话恢复的状态单独保存。
- **退出与恢复**：停用撤下图标、命令、主题、页面和文件接管。卸载时先看清卡片路径，确认后会删除用户插件目录下**这一个文件夹和其中所有文件**。程序旁或仓库中的外部目录只提供停用，点路径可定位源码。切换到扩展主题前的内置主题和跟随系统偏好按工作区保存。若启动异常，用 `asako-view.exe --safe-mode` 跳过扩展，移走问题插件后再正常启动。

> **只启用可信来源。** 页面可以联网，声明 reader 的页面能看当前文档信息及选区。Rhai 脚本具备当前 Windows 用户的本机权限，能读写文件、联网和执行程序；context 不构成沙箱。停用和卸载不会撤销已写入的文件、主动修改的设置或已发出的请求。插件目录随备份打包；API 2 授权、接管规则和扩展主页不会随备份导入生效。页面数据 `view-data\` 和脚本数据 `plugin-data\` 按 ID 存放，卸载会保留，同 ID 重装后可再次使用；需自行备份。

## 2. 两个文件做一个侧栏

在插件目录新建 my-inspector 文件夹。先写下面的 **plugin.toml**：

```toml
api = 2
id = "my-inspector"
name = "阅读助手"
version = "1.0.0"
author = "你的名字"
description = "查看当前标题和页码，点击读取选区。"
capabilities = ["reader"]
launcher = "view:inspector"
icon = "M4 4H20V20H4ZM13 4V20"

[[views]]
id = "inspector"
title = "查看选区"
location = "sidebar"
page = "index.html"
```

在同一目录放 **index.html**。保存、重扫、启用后打开一本书，划词，点图标再点「查看选区」。换页或切换系统外观时不需要轮询。

```html
<!doctype html><meta charset="utf-8">
<style>
  body { margin: 16px; font: 15px/1.6 system-ui; overflow-wrap: anywhere }
  button { padding: 6px 12px; border: 0; border-radius: 6px }
  output { display: block; white-space: pre-wrap }
</style>
<p id="title"></p><button disabled>查看选区</button><output></output>
<script>
const host = window.chrome.webview;
const button = document.querySelector("button"), out = document.querySelector("output");
let doc, seq = 0;
host.addEventListener("message", ({data: m}) => {
  if (m.type === "reply") {
    if (m.id === String(seq)) out.textContent = m.error ?? (m.data || "请先划词");
    return;
  }
  if (!["init", "context"].includes(m.type)) return;
  const {surface, ink, soft, accent} = m.colors;
  Object.assign(document.body.style, {background: surface, color: ink});
  Object.assign(button.style, {background: soft, color: accent});
  if (doc?.id !== m.document?.id) { seq++; out.textContent = ""; }
  doc = m.document;
  document.querySelector("#title").textContent = doc
    ? doc.title + " · " + doc.page + "/" + doc.count : "打开文档后可查看选区";
  button.disabled = !doc;
});
button.onclick = () => host.postMessage({type:"selection", id:String(++seq), document:doc.id});
</script>
```

要做独立应用，把 location 改为 "tab"（默认），即可在设置里选作主页。再加 extensions = ["obj"] 之类的后缀即可读取用户交给它的文件。完整的分块解码、WebGL 2 绘制和交互见 [Orbit 源码](../plugins/orbit/index.html)。它演示 OBJ 几何网格，不含材质与贴图；限制 32 MiB、30 万顶点、40 万三角形、每面最多 256 个顶点。

## 3. 让市场识别你的插件

1. **一个插件，一个公开 GitHub 仓库**。把 plugin.toml 直接放在默认分支的根目录，旁边提交所有入口和构建好的资源。不要把整个 plugins/ 目录、仅有源码的前端项目或一个 ZIP 当作插件。无需发布 Release。
2. **先直接识别**：在「插件市场」粘贴公开仓库网址 `https://github.com/作者/仓库` 或 `作者/仓库`，点「识别仓库」。市场从默认分支 HEAD 读取 Raw 清单（UTF-8，最多 64 KiB），并检查每个声明的页面、主题、脚本入口。路径大小写必须与 Git 一致。不要提交 .asakoview-pending。
3. **再让大家搜到**：在 GitHub 仓库首页的 About → Topics 加上 [asakoview-plugin](https://github.com/topics/asakoview-plugin)，等公开主题页收录后点「探索发现」。搜索名称、作者、ID、简介和仓库名在本机完成。主题扫描最多 20 页；没收录、被限流或排位太靠后时仍可直接识别仓库。
4. **安装验收**：市场经 codeload 下载默认分支 ZIP，重新核对插件信息与文件，不覆盖已有同名目录。压缩包和解压总量分别不超过 16 MiB，最多 512 项，只用 Windows 安全相对路径，不能有符号链接。发布变化时同步更新 version。请在干净目录中试装、启用、关闭、重新扫描，再检查离线资源是否齐全。市场识别不等于安全审核。

## 4. 一份清单可以同时提供哪些功能？

顶层字段写在第一个 [hooks] 或 [[...]] 之前。id 用字母或数字开头，仅用 ASCII 字母数字、点、下划线、短横线，最多 96 字符；视图 ID 同理。插件名、版本必填，建议写清作者和用途。新插件使用 api = 2。

| 项 | 规则 |
| --- | --- |
| icon | 24 × 24 坐标系的 SVG 路径 d，M 或 m 开头，最多 2048 字节。只写路径；描边、悬停与明暗色由宿主处理。可省略，默认用主题配色或名称首字。 |
| launcher | 每包一个主入口："view:视图ID"、"command:命令ID" 或 "theme"。省略时优先第一个视图，其次第一条命令、主题、管理页。 |
| [[views]] | id、title、page 必填。入口是包内 .html 相对路径，资源用相对 URL。location 为 tab 或 sidebar。仅 tab 可声明 extensions：不带点和星号，大小写不敏感，同包不能重复。handler 指定可从这个页面调用的本机函数。 |
| dock / width | 仅 sidebar 可设。dock 为 left 或 right（默认）；width 为 180–960 逻辑像素的整数，省略则自适应。与扩展画布并排时不超过窗口宽度的 72%；在原生阅读器上方按侧栏叠加。 |
| capabilities | 默认省略。仅支持 ["reader"]，允许页面访问前台阅读器的标题、页码、选区和导航。无需此能力也可读取自己的文件。 |
| theme / entry | 主题 TOML、主脚本的相对路径。声明命令、钩子或 handler 时默认为 main.rhai。纯页面不必引入脚本。 |
| context | metadata（API 2 默认）只取元信息；selection 再取选区；document 再取文本。命令可单独覆盖；能用选区就不要复制全文。 |

例如为上面的侧栏增加一个命令：把下面内容追加到清单，另建 main.rhai。只做这个命令也可以删除上面的 [[views]]、capabilities 并改用 launcher = "command:count"。

```toml
[[commands]]
id = "count"
title = "统计选中字数"
entry = "count"
placement = ["palette", "selection", "toolbar"]
requires_document = true
context = "selection"
```
```rust
fn count(ctx) {
    #{ action: "toast", message: "已选 " + non_blank_count(ctx.selected_text).to_string() + " 个非空字符" }
}
```

- placement 分别对应 Ctrl+K、划词菜单和工具栏的扩展菜单。API 2 命令默认也可从主页调用；需要原生阅读标签时填 requires_document = true。没有文档时不能执行撤销等文档命令。
- [hooks] 表可以按需填写 on_open_document、on_save_document、on_selection、on_mode_change，值为入口函数名，各接收一个 ctx。on_load 不在启动或扫描时执行。避免用钩子反复触发同一操作。
- 发现时仅登记入口、读取主题；第一次执行才编译脚本，同包复用编译结果。调试时改完文件点「重新扫描」，在本地插件页查看 Console 或「停止运行」。停止是协作式的，阻塞中的操作可能需要等到超时。
- 未写 api 的旧包按 API 1 读取，默认要求打开文档并复制文本。迁移时显式写 api = 2、所需的 context 和 requires_document，重新启用后再测试。

## 5. 页面与宿主怎样通信？

页面在首次可见时才创建，需要 Windows WebView2 Runtime。使用本地 HTML、CSS 和 JS，可按需选用 Canvas、WebGL、WebAssembly。页面来源为包目录的虚拟 HTTPS 主机；不支持跳转外站、弹窗、嵌套框架或浏览器下载。跨域请求仍受浏览器限制。要做网络书库，可用页面展示目录、按需载入内容；需要本机缓存或不支持跨域的服务时再添加可信脚本。

在入口脚本里同步注册 window.chrome.webview 的 message 监听器，通过 event.data 接收对象；发送时用 window.chrome.webview.postMessage(对象)，不要先 JSON.stringify。

- **init**：页面就绪后收到，含 api、view、theme、language（zh-CN / zh-TW / en / ja）、colors（下节九个色值）、immersive（F10）、file（文件标签为 {name}，其他为 null）、peer（下文）、document（有 reader 且前台有原生文档时为 {id,title,kind,page,count,mode,zoomPercent,selectionVersion}，否则为 null）。页码从 1 开始。通过 new_view 创建时另有 launch。
- **context**：可见时按变化推送上述状态（不重复发送 launch）。页码、缩放、选区和配对视图的变化都可触发，同一帧可能合并多次操作。selectionVersion 是当前页面的变化序号，切文档、修改正文、移动光标也可能递增。需要文字时再发 selection，不必轮询。
- **reply**：{type:"reply", id, data} 或 {type:"reply", id, error}。请求使用唯一字符串 id，最多 128 字节。切换文档、取消或忙时可能返回 stale_document、stale_context、inactive、cancelled 或 busy。只把响应交回原页面；关页后不要等待回复。

| 页面发给宿主 | 效果 |
| --- | --- |
| {type:"open"} | 由用户选择文件。页面不能自己传任意本机路径。 |
| {type:"open_view", view:"inspector"} | 打开本包视图；同一侧栏再次调用则收起。 |
| {type:"new_view", view:"detail", data:{part:42}} | 为本包 tab 创建独立实例，启动参数从 init.launch 读取。拆窗重建时保留，关闭后不再保存。 |
| {type:"set_title", title:"零件 42"} | 改当前非文件标签的标题，限 1–100 个字符。主页、侧栏及文件名不可改。 |
| {type:"share", data:{layer:"轮廓"}} | 将本页最新状态交给本窗口同包的另一侧。share 和 new_view 的 data 分别最多 64 KiB（序列化的 UTF-8 JSON）。 |
| {type:"read", id:"p1", offset:0, length:524288} | 只读这个文件标签对应的文件，字节偏移从 0 开始。每次 1 至 1,048,576 字节，一次只发一个。返回 {base64,offset,size}，size 为文件总字节数；按实际解码长度移动偏移，读完即停。 |
| {type:"selection", id:"s1", document:doc.id} | 需要 reader，返回当前选区文本。 |
| {type:"goto_page", document:doc.id, page:2} | 需要 reader，在支持分页的文档跳页；同样可发 next_page、prev_page、zoom_in、zoom_out、zoom_reset，无需 page。 |
| {type:"invoke", id:"q1", data:"hello"} | 调用本视图唯一声明的 handler，最多 8 个在途调用。返回最后一个 reply 的 data，没有 reply 时为 null。 |

只有 read、selection、invoke 需要等待成功回复。不要把外部网页或模型里的文字直接拼进 HTML、命令行或路径；显示文字用 textContent，启动进程用固定程序和参数数组。用本机脚本接收消息时，先验证数据类型、长度和允许的操作。

**让图纸和侧栏一起工作**：主画布用 share 发布图层列表，再打开侧栏。侧栏从 init 或 context 的 `peer = {view, instance, revision, data}` 读取最新列表，再用 share 回传选择。没有同包可见伙伴时 peer 为 null。instance 区别同一视图打开的不同标签，revision 在对方状态实际改变时递增。这里传的是最新状态，不能当逐条消息队列使用；建议带上图纸标识，避免切签时把旧选择用到新图上。完整例子见 [Draft](../plugins/draft/index.html)。

例如在 [[views]] 内加 handler = "answer"，再向 main.rhai 添加函数：

```rust
fn answer(ctx) {
    if type_of(ctx.message) != "string" { throw "需要字符串"; }
    #{ action: "reply", data: ctx.message + "!" }
}
```

页面发上表的 invoke 会得到 "hello!"。ctx.view_id 是视图 ID，ctx.message 是传入的 data；自定义文件视图可用 ctx.doc_path 取得文件路径。标签搜索、关闭、设置等宿主入口保留，页面不替换宿主的窗口控件。

## 6. 零代码制作主题包（`theme.toml`）

只需填写唯一的 `id`、展示名称 `name` 以及 9 个 `#RRGGBB` 颜色值，即可添加一套新主题（不会覆盖内置主题，在顶栏主题菜单和设置中均会带 `Mod` 标识显示）：

```toml
id = "matcha-paper"
name = "抹茶宣纸 Matcha Paper"
canvas = "#dfe6d6"    # 阅读画布背景
chrome = "#eaf0e2"    # 顶部标题与标签栏
surface = "#f7f9ef"   # 工具栏与侧边栏
elevated = "#fffff7"  # 弹窗与悬浮条
line = "#d4dfca"      # 细分隔线
ink = "#203b30"       # 主文字
muted = "#5c705e"     # 次要辅助文字
accent = "#34694d"    # 强调色
soft = "#deedda"      # 柔和强调浅底
```

## 7. Rhai 脚本运行环境与上下文 `ctx`

脚本在后台独立线程执行，不阻塞界面绘制，并支持同目录模块 `import`、闭包、`eval` 以及 `print(...)` / `debug(...)` 日志输出（显示在插件设置页的 Console 面板中）。

每个命令或钩子函数都会接收一个当前状态的快照 `ctx`：

| 字段 | 类型 | 说明 |
| :--- | :--- | :--- |
| `ctx.doc_title` | `String` | 当前文档标题或文件名 |
| `ctx.doc_path` | `String` | 文档完整路径（未保存草稿为空字符串） |
| `ctx.doc_kind` | `String` | 文档类型（`"pdf"` / `"presentation"` / `"ebook"` / `"image"` / `"markdown"` / `"code"` / `"text"` / `"word"` / `"excel"`） |
| `ctx.view_mode` | `String` | 当前视图模式（`"reading"` / `"source"`） |
| `ctx.page_number` | `i64` | 当前页码（从 1 开始；图片为当前目录中的序号；纯文本/Office 固定为 1） |
| `ctx.page_count` | `i64` | 总页数（图片为已发现的同目录图片总数；纯文本/Office 固定为 1） |
| `ctx.selected_text` | `String` | 选中文字（selection / document） |
| `ctx.document_text` | `String` | 仅 document；文本/代码/Markdown 为全文；PDF/电子书为当前页文字；Word 为按段分行的正文；Excel 为可见工作表拼接缓冲；图片为空 |
| `ctx.zoom_percent` | `f64` | 当前缩放百分比（如 `100.0`） |
| `ctx.theme_id` | `String` | 当前生效主题的 ID |
| `ctx.plugin_dir` | `String` | 当前插件文件夹路径 |
| `ctx.plugin_data_dir` | `String` | API 2 对应的独立存储路径。为空时不可用；首次写入前调用 `fs_mkdir(ctx.plugin_data_dir)`。不要把收藏等个人数据写进 plugin_dir。 |
| `ctx.data_dir` | `String` | 用户数据目录路径（`%APPDATA%\AsakoView`） |

### 内置本机与辅助函数

| 分类 | 函数 | 说明 |
| :--- | :--- | :--- |
| **文件读写** | `fs_read(path)`、`fs_write(path, text)`、`fs_append(path, text)` | 读取、覆盖或追加文本文件 |
| **二进制资源** | `fs_read_chunk(path, offset, length)` | 与页面 read 的偏移、长度限制和返回结构一致。适合将可信脚本转换的网格、图片等分块 reply 给页面。 |
| **目录操作** | `fs_exists(path)`、`fs_list(dir)`、`fs_mkdir(dir)`、`fs_remove(path)`、`path_join(base, part)` | 路径检测、遍历、建目录、删除与拼接 |
| **外部命令** | `exec(program, args_array)`、`shell(command_line)` | 执行本机程序或命令，返回 `#{ success, code, stdout, stderr }` |
| **环境与时间** | `env_get(name)`、`now_unix()`、`now_iso()` | 读取环境变量、Unix 时间戳与 UTC ISO-8601 时间 |
| **结构化数据** | `json_parse(s)`、`json_stringify(v)`、`toml_parse(s)`、`toml_stringify(v)` | JSON 与 TOML 相互转换 |
| **HTTPS** | `https_get(url)`、`https_download(url, path)` | 前者读 UTF-8（8 MiB / 30 秒）；后者下载二进制并返回字节数（128 MiB / 120 秒，父目录须存在，不覆盖）。仅 HTTPS，至多 3 次重定向，要求最终响应 200。 |
| **中文计数** | `han_count(s)`、`non_blank_count(s)` | 统计汉字数与非空白字符数 |

### 脚本可返回的宿主动作

命令或钩子可返回单个动作 Map、按顺序执行的动作数组，或 `()`（不执行额外动作）：

| `action` | 关键参数 | 作用 |
| :--- | :--- | :--- |
| `"copy"` | `text`（可选 `toast`） | 复制文字到系统剪贴板 |
| `"toast"` | `message` | 在界面弹出轻提示 |
| `"log"` | `message` | 写入该插件的 Console 日志 |
| `"goto_page"` | `page`（≥1，可选 `toast`） | PDF 跳转到指定页，文本跳转到指定行 |
| `"add_note"` | `note`（可选 `color`: `amber`/`sage`/`sky`/`rose`、`toast`） | 为当前 PDF/电子书划词选区添加高亮与批注（仅在有纸面选区时生效） |
| `"open_file"` | `path` | 在 AsakoView 中打开指定文件 |
| `"open_gallery"` | `paths`，可选 `page` | 用原生看图器打开 1–10,000 张本地图片的绝对路径列表。可跨文件夹，保留顺序和重复项，从第 page 张开始（默认 1），不混入目录里的其它图片。 |
| `"open_url"` | `url` | 调用系统默认浏览器打开网址 |
| `"replace_selection"` | `text` | 替换当前可编辑文本文档中的选区内容 |
| `"insert_text"` | `text` | 在当前文本光标处插入文字 |
| `"set_document_text"` | `text` | 替换当前可编辑文本文档全文（可撤销；Excel 按单元格区域处理，不支持跨表整换） |
| `"save_document"` | — | 保存当前文档 |
| `"set_theme"` | `theme_id`（或 `id`） | 切换全局主题 |
| `"set_view_mode"` | `mode`（`"reading"` / `"source"`） | 切换当前标签的阅览或源码模式 |
| `"set_config"` | `key`, `value` | 调整受支持的配置项 |
| `"run_command"` | `command`（或 `id`） | 触发内置命令 |
| `"open_view"` | `id` | 打开本包声明的视图 |
| `"reply"` | `data` | 把可序列化的结果交回原来发起 invoke 的页面 |

例如，在线书库先用脚本把允许下载的图片存到自己的数据目录，再把书页交给原生阅读器。以下函数假定两页已在本机，直接复用双页显示、缩放和图片缓存，页面无需一次收到整本书的 Base64。

```rust
fn read_chapter(ctx) {
    if ctx.plugin_data_dir == "" { throw "数据目录不可用"; }
    let cover = path_join(ctx.plugin_data_dir, "cover.jpg");
    let first = path_join(ctx.plugin_data_dir, "01.jpg");
    #{ action: "open_gallery", paths: [cover, first], page: 1 }
}
```
