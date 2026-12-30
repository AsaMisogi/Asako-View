# AsakoView 扩展开发指南 · API 2

想把阅读器用成图纸工作台？在 **Ctrl+, → 插件与 Mod → 插件市场** 安装 **Draft**，点「定位插件」后启用。打开示例相机，点「图层」隐藏镜头，再按 **F10** 只看画布，按 **Esc** 返回。也可以把它设为主页，或直接拖入文本 DXF。想转动三维模型，试试同样能离线安装的 **Orbit** 和 OBJ 文件。

这两个示例都只用本地 HTML 和 JavaScript，不需要本机脚本。`dock`、`width`、`share`、`new_view`、`set_title`、本地图集与分块脚本接口从 **AsakoView 1.3** 起可用。**1.3.2** 起，Rhai 可用 `https_request` 调用外部 API，并把网络图片直接交给 `open_gallery`。**1.4.0** 起，新增原生隔离网页登录 `web_login`、按需单页解析动态图集 `open_dynamic_gallery`、WebView2 `SharedBuffer` 高速二进制通道 `window.asako.readBytes`、声明式原生 UI 插槽 `[[contributions]]`、稳定内置命令 ID 以及带二次确认的独立私有数据清理。**1.5.0** 起，独立扩展启动栏迁至可配置左右停靠的瘦侧栏并按 `show_in_bar` / 主动入口精准过滤；`web_login` 支持受信任来源的 HTTP 403/503/429/401 验证页留窗供用户手动验证；新增 `window.asako.readAsset` 私有资产 `SharedBuffer` 通道、动态图集本地私有 `asset` 零网络配额复用、归属图集 `gallery_progress`/`gallery_closed` 事件推送、`[[contributions]]` 的 `owns_gallery` 条件及双页失败单页重试与 `Retry-After` 倒计时。清单仍写 `api = 2`。

## 1. 使用、安装与退出

- **右侧主动扩展侧栏**：独立停靠在窗口右侧边缘（可在设置切换至左侧，遵循工作区 Prefab 继承），仅展示已启用且具备明确主动入口的扩展（纯主题、纯 Hook 与无独立入口的纯文件处理器不入栏）。点图标执行主功能，点收起柄随时折起（不关闭已打开的扩展面板），右键打开管理页。设置可选「无扩展时隐藏」（默认）、「保持显示」、「保持隐藏」或「隐藏，鼠标靠近时显示」。手动切换只影响当前窗口；隐藏后可用文件菜单或 Ctrl+K 搜「扩展栏」找回。
- **入口**：Ctrl+K 搜视图名或命令名。标签页可独立打开，侧栏可与原文并排使用。默认先按内置格式识别，再交给声明后缀的扩展；多个扩展支持同一格式时，先发现的生效。在管理页点「优先用此视图打开」可让它优先接管所列后缀。想临时跳过它？在扩展文件标签的文件菜单选「用内置阅读器打开」，不改偏好。
- **本地导入**：在「本地插件 → 导入插件」选文件夹或 ZIP。文件夹里应有 `plugin.toml`；ZIP 可以直接包含这个文件，也可只包一层目录。一次一个插件，清单至多 64 KiB，压缩包和解压内容各至多 256 MiB、16,384 项。目录导入跳过 .git；拒绝链接、非法路径、保留标记和冲突的主题 ID。只复制，不移动原件。**导入和市场安装后都须手动启用**，旧版脚本也不例外。
- **本地开发**：也可把包放进 `%APPDATA%\AsakoView\plugins\`，点「重新扫描」。程序旁的 plugins 及从本项目 Cargo 调试或发布目录运行时的仓库示例也会被发现。不要重复放同一 ID。手动放置的旧版脚本可能直接生效。新 API 2 包和版本或权限范围改变的包需重新授权。重新扫描会重建页面，请把需要跨会话恢复的状态单独保存。
- **退出与恢复**：停用撤下图标、命令、插槽贡献、主题、页面、登录会话活动和文件接管。卸载时先看清卡片路径，确认后会删除用户插件目录下**这一个文件夹和其中所有文件**（默认保留 `plugin-data` 与 `view-data`）。管理页另提供带二次确认的独立 **清理插件数据** 入口，可按需彻底清空指定插件的私有数据与登录状态而不影响其他插件。程序旁或仓库中的外部目录只提供停用，点路径可定位源码。切换到扩展主题前的内置主题和跟随系统偏好按工作区保存。若启动异常，用 `asako-view.exe --safe-mode` 跳过扩展，移走问题插件后再正常启动。

> **只启用可信来源。** 页面可以联网，声明 reader 的页面能看当前文档信息及选区。Rhai 脚本具备当前 Windows 用户的本机权限，能读写文件、联网和执行程序；context 不构成沙箱。停用和卸载不会撤销已写入的文件、主动修改的设置或已发出的请求。插件目录随备份打包；API 2 授权、接管规则和扩展主页不会随备份导入生效。页面数据 `view-data\` 和脚本数据 `plugin-data\` 按 ID 存放，卸载会保留，同 ID 重装后可再次使用；需自行备份。

### 更新已安装的插件（1.3.3 起）

在「本地插件」或「插件市场」点 **检查全部更新**，或在一个插件旁点 **检查更新**。两个页面共用检查结果；批量检查不受搜索词限制，可以取消。不会在启动时自动联网检查插件，也不会批量替换代码。

- **市场插件**：社区插件查询安装时记录的 GitHub 仓库默认分支；内置示例对比当前程序自带的版本，无需联网。点 **更新**，核对版本与来源，再点 **确认更新**。仓库离线、插件 ID 改变、版本无法比较时会提示检查失败。
- **本地插件**：点 **导入更新** 选新版文件夹或 ZIP。没有在线来源时，单独检查也会让你选包比对，批量检查则列出需要手动导入的数量。直接使用普通「导入插件」也能认出相同 ID 的新版，不会重复安装。指定某个插件更新时，选错包不会顺带安装其他插件。
- **以前安装的插件**：1.3.2 及更早版本在启用时会删除原仓库记录。没有来源的按本地插件处理。可在市场粘贴原仓库地址并识别；若同 ID 有更新版本，核实作者与仓库后选 **改用此来源**。反过来，手动导入本地新版会改用本地来源。切换来源后新版可以访问同 ID 的原数据，请谨慎确认。
- **更新之前**：先保存工作，确认会替换整个已安装文件夹。原始导入包及单独存放的 `plugin-data`、`view-data` 不受影响。请勿将用户文件放在插件程序目录中。更新后需重新启用；扩展主页、文件接管和主题按停用规则退回，按需重新选择。程序旁与开发仓库的外部目录请由开发者更新，再重新扫描。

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

**发布新版时保持 `id` 不变（区分大小写），递增 `version`。** 推荐用 `1.10.0` 这样的三段版本。比较遵循 SemVer，兼容 `v1.2`、`1` 等简写；`1.10.0` 高于 `1.9.0`，正式版高于对应预发布版，只改 `+build` 不算更新。名称和文件夹名不决定插件身份。同版不会覆盖原文件，也不支持通过导入降级。

1. **一个插件，一个公开 GitHub 仓库**。把 plugin.toml 直接放在默认分支的根目录，旁边提交所有入口和构建好的资源。不要把整个 plugins/ 目录、仅有源码的前端项目或一个 ZIP 当作插件。无需发布 Release。
2. **先直接识别**：在「插件市场」粘贴公开仓库网址 `https://github.com/作者/仓库` 或 `作者/仓库`，点「识别仓库」。市场从默认分支 HEAD 读取 Raw 清单（UTF-8，最多 64 KiB），并检查每个声明的页面、主题、脚本入口。路径大小写必须与 Git 一致。不要提交宿主保留的 `.asakoview-pending` 和 `.asakoview-source`。
3. **再让大家搜到**：在 GitHub 仓库首页的 About → Topics 加上 [asakoview-plugin](https://github.com/topics/asakoview-plugin)，等公开主题页收录后点「探索发现」。搜索名称、作者、ID、简介和仓库名在本机完成。主题扫描最多 20 页；没收录、被限流或排位太靠后时仍可直接识别仓库。
4. **安装验收**：市场经 codeload 下载默认分支 ZIP，重新核对插件信息与文件。新装不会覆盖已有同名目录，更新须明确确认。压缩包和解压总量分别不超过 16 MiB，最多 512 项，只用 Windows 安全相对路径，不能有符号链接。发布变化时同步更新 version。请在干净目录中试装、启用、关闭、重新扫描，再检查离线资源是否齐全。市场识别不等于安全审核。

## 4. 一份清单可以同时提供哪些功能？

顶层字段写在第一个 [hooks] 或 [[...]] 之前。id 用字母或数字开头，仅用 ASCII 字母数字、点、下划线、短横线，最多 96 字符；视图 ID 同理。插件名、版本必填，建议写清作者和用途。新插件使用 api = 2。

| 项 | 规则 |
| --- | --- |
| icon | 24 × 24 坐标系的 SVG 路径 d，M 或 m 开头，最多 2048 字节。只写路径；描边、悬停与明暗色由宿主处理。可省略，默认用主题配色或名称首字。 |
| launcher | 每包一个主入口："view:视图ID"、"command:命令ID" 或 "theme"。省略时优先第一个视图，其次第一条命令、主题、管理页。 |
| show_in_bar | 1.5.0+ 可选布尔值。设为 `false` 显式隐藏于侧栏启动器；省略时由宿主按是否具备主动入口（显式 `launcher`、独立 `View` 或公开主动命令）自动过滤，纯主题与纯 Hook 默认不显示。 |
| [[views]] | id、title、page 必填。入口是包内 .html 相对路径，资源用相对 URL。location 为 tab 或 sidebar。仅 tab 可声明 extensions：不带点和星号，大小写不敏感，同包不能重复。handler 指定可从这个页面调用的本机函数。1.5.0+ 支持可选 `standalone: bool` 声明是否作为主动独立视图。 |
| `[[views]].icon` / `tab_style` | 可选的[标签页图标与样式](#标签页图标与样式)。留空时沿用插件图标和宿主主题。 |
| dock / width | 仅 sidebar 可设。dock 为 left 或 right（默认）；width 为 180–960 逻辑像素的整数，省略则自适应。与扩展画布并排时不超过窗口宽度的 72%；在原生阅读器上方按侧栏叠加。 |
| capabilities | 默认省略。仅支持 ["reader"]，允许页面访问前台阅读器的标题、页码、选区和导航。无需此能力也可读取自己的文件。 |
| theme / entry | 主题 TOML、主脚本的相对路径。声明命令、钩子或 handler 时默认为 main.rhai。纯页面不必引入脚本。 |
| `[gallery_provider]` | 1.4.0+ 可选。设置 `resolve = "resolve_page"` 声明动态图集单页解析入口，供 `open_dynamic_gallery` 在缓存未命中时按需解析短期图片地址。 |
| `[[contributions]]` | 1.4.0+ 可选。静态声明原生界面插槽：`anchor` 支持 `reader.toolbar.more`、`file.context`、`selection.context`、`status.trailing`、`palette`；`target` 为同包 `"command:id"` 或 `"view:id"`（纯 Web 视图包无需脚本也可挂载按钮）；支持 `title_i18n` 四语回退及 `kinds`/`extensions`/`has_selection`/`editable`/`is_local`/`owns_gallery`（1.5.0+，仅在当前插件打开的图集上挂载）/`group`/`order` 条件过滤。 |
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

### 标签页图标与样式

如果只想让标签和扩展栏使用同一图标，保留顶层 `icon` 即可。要区分同一插件的多个视图，可在对应的 `[[views]]` 内设置：

```toml
[[views]]
id = "shelf"
title = "书架"
page = "shelf.html"
icon = "book"

[views.tab_style]
accent = "#3374BD"
tint = "#589BE8"
badge = "EX"
dot = "#259B76"
```

图标按 **运行时 icon → 视图 icon → 插件顶层 icon → puzzle** 选取。视图和运行时支持 24 × 24 的 SVG 路径数据（同顶层规则）或内置图标名，如 `book`、`picture`、`star`、`search`。不要传完整 SVG、文件路径或网址。

四个样式字段都可省略。`accent` 用于图标和活动签指示线，`tint` 只给主题底色轻微染色，`dot` 是 6 像素状态点；颜色均为 `#RRGGBB`。`badge` 最多保留 12 个字符，细轨建议使用两三个字符。

## 5. 页面与宿主怎样通信？

页面在首次可见时才创建，需要 Windows WebView2 Runtime。使用本地 HTML、CSS 和 JS，可按需选用 Canvas、WebGL、WebAssembly。页面来源为包目录的虚拟 HTTPS 主机；不支持跳转外站、弹窗、嵌套框架或浏览器下载。跨域请求仍受浏览器限制。要做网络书库，可用页面展示目录、按需载入内容；需要本机缓存或不支持跨域的服务时再添加可信脚本。

### 动态更新当前标签

收到 `init` 后检测 `capabilities.tab_style`。只有标签页实例有此能力，主页和侧栏没有；无需在清单的 `capabilities` 中添加权限。以下示例在同步时更新标题、图标和进度：

```js
window.chrome.webview.addEventListener("message", ({data: m}) => {
  if (m.type !== "init" || !m.capabilities?.tab_style) return;
  window.asako.setTabStyle({
    title: "书架 · 同步中", icon: "refresh", badge: "12",
    accent: "#3374BD", tint: "#589BE8", dot: "#259B76"
  });
});

// 同步完成时只恢复标题、图标和徽章，保留其他动态值：
// window.asako.setTabStyle({title: null, icon: null, badge: null});
// 全部恢复：window.asako.setTabStyle(null);  // 或 setTabStyle({})
```

`setTabStyle(style)` 是单向消息。未传的字段保持现状，字段值为 `null` 时恢复对应默认值；空标题也恢复默认标题。`title` 是最多 100 个字符的单行显示名，标签搜索与拖拽预览同步更新，不会改文件名或窗口标题。无效颜色、图标或控制字符会使整次更新失效。每个标签独立，关闭、停用、重扫或拆窗重挂后清除动态值，需要时在新一轮 `init` 中重设。

### 实时显示外部数据（1.3.2+）

最快的起点是插件市场里的 **[Pulse · 发布动态](../plugins/pulse/)**。安装并启用，点侧栏图标 →「连接 GitHub」。把 `main.rhai` 中的 API 和字段映射换成自己的，再改 `pulse.js` 的列表渲染即可。首次请求取完整内容，后续发送 ETag；收到 304 时不重画列表。

- **服务允许浏览器跨域访问**：页面可直接用 `fetch`，或用 `EventSource`、`WebSocket` 接收服务端实时推送。监听 `asako:active`，页面不可见时暂停定时器、断开不需要的连接，恢复时再同步。服务端是否支持推送由该服务决定。
- **需要登录、自定义请求头或本机下载**：在清单的 `[[views]]` 指定 `handler`，用 Rhai 固定目标站点、检查输入、调用第 8 节的 HTTPS 接口。页面只接收脚本选择返回的字段，不能直接调用任意本机函数。在线阅读可直接返回 `open_gallery`，不必逐张传 Base64。

SDK 由宿主提供，不用导入任何包。收到 `init` 后，或在用户点击按钮时调用：

```js
// 配合 Pulse 的 releases(ctx)；这里只展示一次交互。完整的缓存与重试在示例中。
let current;
async function refresh() {
  if (!window.asako.active) return;
  current?.abort();
  const request = current = new AbortController();
  const output = document.querySelector("output");
  try {
    const data = await window.asako.invoke("", {signal: request.signal, timeoutMs: 15000});
    if (current === request) output.textContent = data.status === 200
      ? (data.items[0]?.version ?? "暂无版本") : "HTTP " + data.status;
  } catch (error) {
    if (!request.signal.aborted) output.textContent = error.message;
  }
}
window.addEventListener("asako:active", () => {
  if (!window.asako.active) current?.abort();
});
```

`invoke(data, options?)` 把 data 传给 `ctx.message`，Promise 返回 `reply.data`（无 reply 为 null）。每页最多 8 个在途调用。超时默认 35 秒；下载大文件时可传 `{timeoutMs: 125000, signal, onProgress({received, total}) { … }}`。进度单位为字节，长度未知时 total 为 null，传输中约每 100 毫秒至多一次；最终以 Promise 完成为准。多个下载需逐项控制时，每次调用处理一个文件。

中止或超时会立即停止等待并通知后台协作取消；正阻塞的网络操作需等到下一次检查或超时，已发送给服务端的操作不能撤回。手写消息时，invoke 可传 `progress:true` 接收 `{type:"progress",id,received,total}`，发送 `{type:"cancel",id}` 停止同一页面的指定调用。不要复用请求 ID。

### 底层消息协议

在入口脚本里同步注册 window.chrome.webview 的 message 监听器，通过 event.data 接收对象；发送时用 window.chrome.webview.postMessage(对象)，不要先 JSON.stringify。

- **init**：页面就绪后收到，含 api、view、theme、language（zh-CN / zh-TW / en / ja）、colors（下节九个色值）、immersive（F10）、`capabilities`（1.4.0+ 运行时能力标记，如 `web_login`、`read_bytes`、`dynamic_gallery`，仅在宿主当前环境满足全部安全与运行时前提时为 `true`）、file（文件标签为 {name}，其他为 null）、peer（下文）、document（有 reader 且前台有原生文档时为 {id,title,kind,page,count,mode,zoomPercent,selectionVersion}，否则为 null）。页码从 1 开始。通过 new_view 创建时另有 launch。
- **`capabilities.capture_session`**：已启用的 API 2 插件有脚本和私有数据目录、当前视图已绑定 `handler` 且仍属于本次激活时，`init` 才带此标记，值为 `true`。它不依赖网页登录或 SharedBuffer，清单不用新增权限。后续 `context` 不重发能力表，页面应保留首次收到的值。见[只接收站点 Cookie](#只接收站点-cookie)。

### 工具栏联动与无边框全屏（可选）

主视图收到 `init.capabilities.view_controls === true` 后，可发送 `{type:"view_bars", collapsed:init.barsCollapsed}` 接入工具栏开关。之后原生按钮、右键菜单和对应快捷键通过 `context.barsCollapsed` 同步；页面操作发送同一消息，指定布尔目标值即可。该状态只在当前挂载期间有效，不写入全局偏好。各扩展标签独立，同一窗口的默认主页共用一次挂载。侧栏和未接入的扩展保留原有行为。

接入后，在用户点击时对页面根元素调用 `requestFullscreen()`；每次 `fullscreenchange` 发送 `{type:"view_fullscreen"}`，宿主从 WebView2 核实全屏状态后才调整窗口。仅支持活动的单窗格主视图。收到 `exit_fullscreen` 且仍有全屏元素时调用 `document.exitFullscreen()`。页面应提供退出按钮。全屏时 Esc / F10 可由宿主退出，切换标签时还原窗口；`context.fullscreen` 与原窗口内的 F10 `immersive` 独立。非沉浸时 Esc 留给已接入的主视图处理。

### 高速读取大文件（`window.asako.readBytes`，1.4.0+）

CAD、3D 模型等大文件视图推荐调用 `await window.asako.readBytes({offset, length, signal})`（每次 1 至 1,048,576 字节）。当运行时支持 WebView2 `SharedBuffer`（`init.capabilities.read_bytes === true`）时，宿主直接通过只读共享内存投递二进制块（SDK 自动复制为可安全修改的普通 `ArrayBuffer` 并释放映射，省去 Base64 编解码），并在同句柄核对文件修订防止读中篡改；旧运行时自动无缝回退原有 `read` 路径。

### 原生网页登录（`web_login`，1.4.0+）

当扩展页 `init.capabilities.web_login === true` 时，可向用户提供内置网页登录入口：页面经 `await window.asako.invoke({op: "web_login"}, {signal, timeoutMs: 300000})` 调用已授权 handler，脚本检查未登录后返回唯一动作：

```rust
#{
    action: "web_login",
    url: "https://forums.example/login",
    session: "forum",
    cookie_url: "https://forums.example/index.php",
    required_cookies: ["member_id", "pass_hash"],
    allowed_origins: ["https://forums.example", "https://example"]
}
```

- 宿主弹出完全独立的临时 `InPrivate` WebView2 窗口（不映射本地虚拟域、不注入 SDK/HostObjects/WebMessage，展示真实 ASCII 来源、插件信息与取消按钮），拒绝越界跳转、新窗口、下载、外部协议与证书异常；代理遵循与 `https_request` 相同的显式/默认策略且不静默改直连。
- 等待期间低频通过 `CookieManager.GetCookies(cookie_url)` 按名单检查，凭据整批齐备后原子提交至本插件的对应 `session`（持久项沿用 DPAPI 加密），关闭登录窗并释放临时目录，随后对原请求仅回复一次 `{"ok": true}`。关窗返回 `cancelled`，超时返回 `Timeout`，同插件同会话同时仅允许一个登录。缺省能力标记时扩展应回退原有账号或临时 Cookie 入口。
- **context**：可见时按变化推送上述状态（不重复发送 launch 和 capabilities）。页码、缩放、选区和配对视图的变化都可触发，同一帧可能合并多次操作。selectionVersion 是当前页面的变化序号，切文档、修改正文、移动光标也可能递增。需要文字时再发 selection，不必轮询。
- **reply**：{type:"reply", id, data} 或 {type:"reply", id, error}。请求使用唯一字符串 id，最多 128 字节。切换文档、取消或忙时可能返回 stale_document、stale_context、inactive、cancelled 或 busy。只把响应交回原页面；关页后不要等待回复。
- **宿主超时**：`invoke` 触发的原生网页登录超时时，宿主的原始 `reply` 保留 `error: "Timeout"`，另带 `effectiveTimeoutMs`，即本次实际预算（默认 35,000 毫秒，最多 300,000 毫秒）。SDK 本地计时到期仍抛出 `TimeoutError`，异常对象不带这个字段。

| 页面发给宿主 | 效果 |
| --- | --- |
| {type:"open"} | 由用户选择文件。页面不能自己传任意本机路径。 |
| {type:"open_view", view:"inspector"} | 打开本包视图；同一侧栏再次调用则收起。 |
| {type:"new_view", view:"detail", data:{part:42}} | 为本包 tab 创建独立实例，启动参数从 init.launch 读取。拆窗重建时保留，关闭后不再保存。 |
| {type:"set_title", title:"零件 42"} | 改当前非文件标签的标题，限 1–100 个字符。主页、侧栏及文件名不可改。 |
| `{type:"tab_style", style:{badge:"12"}}` | 等同于 `window.asako.setTabStyle({badge:"12"})`，仅更新发送页面自己的标签，无需等待回复。 |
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
| `ctx.doc_path` | `String` | 文档完整路径；未保存草稿、在线图集（包括混排中的本地页）为空字符串 |
| `ctx.doc_kind` | `String` | 文档类型（`"pdf"` / `"presentation"` / `"ebook"` / `"image"` / `"markdown"` / `"code"` / `"text"` / `"word"` / `"excel"`） |
| `ctx.view_mode` | `String` | 当前视图模式（`"reading"` / `"source"`） |
| `ctx.page_number` | `i64` | 当前页码（从 1 开始；图片为当前目录或图集中的序号；纯文本/Office 固定为 1） |
| `ctx.page_count` | `i64` | 总页数（图片为已发现的同目录图片数或图集页数；纯文本/Office 固定为 1） |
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
| **外部 API** | `https_request(options)`、`https_download(options, path)` | 自定方法、请求头、请求体和代理。前者返回 `#{status, headers, body, redirect_url}`；后者流式保存二进制，返回字节数。 |
| **登录会话** | `https_session_cookie(name, url)`、`https_session_clear(name)` | 获取指定 HTTPS 地址匹配的 Cookie 文本，或清除插件自己的命名会话。需要 API 2 数据目录。 |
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
| `"open_gallery"` | `paths`，可选 `page`；在线图集还可传 `title`、`headers`、`proxy` | 用原生看图器按指定顺序打开 1–10,000 张图片。可混排本地绝对路径和 HTTPS 图片，保留重复项，从第 `page` 张开始（默认 1），不混入目录里的其它图片。 |
| `"open_dynamic_gallery"` | `chapter`、`count`（1–10,000）、`title`，可选 `page`、`session`、`proxy`、`prefetch`（`"none"`/`"next"`） | 1.4.0+。按固定总页数打开动态在线图集，仅在缓存未命中时回调 `[gallery_provider].resolve` 解析单页短期 URL 与请求头；登出或停用自动撤销。 |
| `"web_login"` | `url`、`session`、`cookie_url`、`required_cookies`、`allowed_origins`（可选 `proxy`） | 1.4.0+。须为已授权前台视图 handler 的唯一动作；弹出隔离 WebView2 登录窗并在凭据齐备后原子写入本插件会话，完成后向原请求回复 `{"ok": true}`。 |
| `"open_url"` | `url` | 调用系统默认浏览器打开网址 |
| `"replace_selection"` | `text` | 替换当前可编辑文本文档中的选区内容 |
| `"insert_text"` | `text` | 在当前文本光标处插入文字 |
| `"set_document_text"` | `text` | 替换当前可编辑文本文档全文（可撤销；Excel 按单元格区域处理，不支持跨表整换） |
| `"save_document"` | — | 保存当前文档 |
| `"set_theme"` | `theme_id`（或 `id`） | 切换全局主题 |
| `"set_view_mode"` | `mode`（`"reading"` / `"source"`） | 切换当前标签的阅览或源码模式 |
| `"set_config"` | `key`, `value` | 调整受支持的配置项 |
| `"run_command"` | `command`（或 `id`） | 触发内置命令；1.4.0+ 推荐使用稳定命令 ID（如 `file.save`、`view.toggle_mode`、`reader.next`、`app.home`、`app.plugins`、`app.settings` 等），旧别名继续兼容。 |
| `"open_view"` | `id` | 打开本包声明的视图 |
| `"reply"` | `data` | 把可序列化的结果交回原来发起 invoke 的页面 |

## 8. 把线上漫画交给原生看图器

**已有图片地址时，只需返回 `open_gallery`。** 不必先下载整章，也不用把图片转为 Base64 传给页面。下面从第二页开始阅读，封面是插件包里的本地文件，后两页是网络图片。示例中的 `.example` 地址请换成你有权访问的服务。

```rust
fn read_chapter(ctx) {
    #{
        action: "open_gallery", title: "第七话", page: 2,
        headers: #{Referer: "https://books.example/"},
        paths: [
            path_join(ctx.plugin_dir, "cover.jpg"),
            "https://cdn.books.example/image?id=71",
            #{
                url: "https://cdn.books.example/72.webp",
                headers: #{Referer: "https://books.example/chapter/7"}
            }
        ]
    }
}
```

- **页清单**：纯本地仍用 `paths: [cover, first]`。网络页可用完整 HTTPS 字符串或 `#{url, headers}`，支持签名查询参数和无后缀地址。`title` 为可选标签标题（1–256 个字符，不能全为空白或含控制字符）；省略时显示「在线图集」。
- **请求头**：图集公共 `headers` 只发给网络页，可设 `Referer`、`Origin`、`User-Agent`、`Accept`。单页同名头覆盖公共值，不区分大小写。`Cookie`、`Authorization` **只能逐页指定**。值须为非空、无控制字符的 ASCII 字符串，公共头和单页头各自的值合计最多 16 KiB。最多跟随 3 次 HTTPS 重定向，一旦主机或端口改变，就丢弃全部自定义头，跳回原站也不会恢复。
- **按需加载**：每张网络图片限 32 MiB、45 秒（含重定向），需返回 HTTP 200 和实际的 JPEG、PNG、WebP 或 GIF 图片。临时缓存仅供本次阅读；在线图集不随会话恢复。签名过期时，插件应重新获取地址并传入上次读到的 `page`。需要离线保存时，仍可用 `https_download` 下载到自建目录，再打开本地清单。

- **按需单页解析（`open_dynamic_gallery`，1.4.0+）**：若站点要求翻到某一页时才临时签发该页图片 URL（例如图床短时 token），无需提前拉全整章。在 `plugin.toml` 中声明 `[gallery_provider] resolve = "resolve_page"`，打开时返回 `#{ action: "open_dynamic_gallery", chapter: "ch-7", count: 500, page: 1, title: "第七话", session: "forum", prefetch: "none" }`。宿主仅在缓存未命中时于后台调用 `resolve_page(ctx)`（`ctx` 含 `chapter`、`page`、`reason`），返回 `#{ url, headers?, expires_at? }` 或结构化错误 `#{ error: "login_required" | "not_found" | "rate_limited", retry_after_ms? }`。默认 `prefetch: "none"` 不浪费配额，显式设为 `"next"` 才预取行进方向 1 页；登出或停用自动撤销整个图集会话。

### 先用 `https_request` 取章节目录

假设章节 API 返回 `{"images":["https://cdn.books.example/71.jpg", "https://cdn.books.example/72.jpg"]}`。下面的 Rhai 命令也可以作为视图的 `handler`，由页面发 `invoke` 调用。只从响应中选取预期站点的图片，避免把外部返回值当作本地路径、请求头或宿主动作。

```rust
fn fetch_chapter(ctx) {
    let response = https_request(#{
        url: "https://books.example/api/chapter",
        method: "POST", timeout_ms: 12000,
        headers: #{Accept: "application/json"},
        json: #{chapter: 7}
    });
    if response.status != 200 {
        throw "章节请求失败：HTTP " + response.status.to_string();
    }
    let data = json_parse(response.body);
    let pages = [];
    for url in data.images {
        if type_of(url) != "string" || !url.starts_with("https://cdn.books.example/") {
            throw "图片地址不属于预期站点";
        }
        pages.push(url);
    }
    #{ action: "open_gallery", title: "第七话", paths: pages }
}
```

| `https_request` 选项 | 规则 |
| --- | --- |
| `url` | 必填。与在线图片一样，须为不含账号和密码的完整 HTTPS 地址，最多 16 KiB。 |
| `method` | GET（默认）、HEAD、POST、PUT、PATCH、DELETE，不区分大小写。 |
| `json`、`form` 或 `body` | 最多填一项。`json` 序列化为 JSON；`form: #{q: "雪", page: 2}` 把字符串、数字或布尔值编码成表单。前两者自动补上相应的 Content-Type（application/json、application/x-www-form-urlencoded）。`body` 直接发送 UTF-8 字符串。编码后最多 1 MiB，GET、HEAD 不接受请求体。 |
| `headers` | 字符串键值表，共 16 KiB 以内，同名头不分大小写、不可重复。支持 Accept、Accept-Language、Authorization、Cookie、Content-Type、If-Match、If-None-Match、If-Modified-Since、If-Unmodified-Since、Cache-Control、User-Agent、Referer、Origin、API-Key、Client-ID 和常用 X-* 自定义头；不允许改写主机、代理、转发或请求方法。 |
| `timeout_ms` | 1–30,000 的整数，默认 30,000 毫秒。连接、等待响应和单次读写也有独立超时。 |
| `session` | 可选会话名，如 `"account"`。自动发送匹配的 Cookie，并接收本次响应的 Set-Cookie。不能与 `headers.Cookie` 或 `capture_session` 同用。 |
| `capture_session` | 可选会话名，如 `"site_1"`。只接收本次响应的 Set-Cookie，不自动发送已有 Cookie。允许手填 `headers.Cookie`，不与存量合并，手填值本身不入库。与 `session` 同传会在联网前报错。仅 `https_request` 支持。 |
| `proxy` | 默认先读代理环境变量，再读 Windows 手动代理设置，不执行 PAC 脚本。这项策略只用于插件。`"direct"` 表示直连；也可填不含凭据、路径、查询参数的 HTTP(S) CONNECT 代理地址，如 `"http://127.0.0.1:7890"`。覆盖仅影响这次请求；要让图片走同一代理，请在 `open_gallery` 顶层也传入 `proxy`。目标地址始终必须是 HTTPS。 |

**先检查 `response.status`，再处理 `response.body`。** 3xx、4xx、5xx 也返回状态码。正文为 UTF-8 字符串（最多 8 MiB），HEAD、204、304 的正文为空字符串。网络错误、无效参数、超限和非 UTF-8 正文会抛出异常，可用 `try/catch` 处理。

- `response.headers` 用小写键，重复头取第一项，省略非可打印文本及 Cookie、Set-Cookie、Authorization、Proxy-Authorization。
- 不自动重定向。`response.redirect_url` 把单个有效 Location 解析成完整 HTTPS 地址；缺失、重复或无效时为空字符串。请核对目标再发新请求，尤其不要向另一站点转发凭据。
- **带请求头下载文件**：`https_download(#{url: src, headers: #{Referer: "https://books.example/"}}, path)` 复用上述选项，但不支持 HEAD，且会把 `capture_session` 视为未知参数。仍支持 `session`，`timeout_ms` 上限和默认值均为 120,000。与旧版字符串传参不同，这种写法不自动重定向；两者都要求最终状态 200、父目录已存在、文件尚不存在，限 128 MiB。

这些网络函数只供可信 Rhai 脚本调用。同一插件复用连接，在线图集有独立连接池，两者都不借用浏览器登录状态。向需要认证的服务发请求前，先确认目标站点；不要把凭据、带签名的链接写进标题、日志、插件包或返回页面的 `reply`。

### 需要登录才能阅读时

需要自动收发时，在登录请求和后续 `https_request`、`https_download` 的选项中传入同一个 `session: "account"`。两种会话模式都按原请求地址处理 Set-Cookie，收到响应头就更新会话（包括 302、304、4xx、5xx 和 HEAD），不等正文读取成功。不同插件、会话名、主机和端口之间不共享 Cookie；即使服务端指定了父域，也不会把 API 站点的 Cookie 自动发给图片子域。

`open_gallery` 不自动读取会话。需要给某页附加登录状态时，按**该页的实际地址**取出匹配的 Cookie；没有匹配项时返回空字符串。下面的辅助函数可在上面的循环中替换 `pages.push(url)` 为 `pages.push(private_page(url))`：

```rust
fn private_page(url) {
    let cookies = https_session_cookie("account", url);
    if cookies == "" { return url; }
    #{ url: url, headers: #{Cookie: cookies} }
}
```

- `session` 和 `capture_session` 的名称均为区分大小写的字符串，限 1–32 个英文字母、数字、`_` 或 `-`。每个插件激活期间最多使用 32 个会话；每个会话最多 32 个来源、128 个 Cookie。单条 Set-Cookie 超过 4 KiB 会被忽略，发出的 Cookie 文本最多 16 KiB。
- 会话型 Cookie 只留在内存中；持久 Cookie 在当前 Windows 用户下用 DPAPI 加密，存于插件数据目录，每个会话最多 1 MiB。这个目录在卸载时会保留。换用户、移动数据或文件损坏导致无法解密时，先 `https_session_clear("account")` 再登录。
- **退出登录**：按服务要求先调用登出 API，再执行 `https_session_clear("account")`，清除该会话的全部站点数据。清除前发出的请求不会重新写回旧 Cookie。已交给图集的单页头是快照，请同时关闭这些图集。

#### 只接收站点 Cookie

例如，访问书站时需要手填论坛登录信息，同时希望记住书站在 302 响应里下发的排序偏好。先在页面保存 `init` 的能力标记，只把判断结果传给脚本：

```js
let context = {};
window.chrome.webview.addEventListener("message", ({data: m}) => {
  if (m?.type === "init") context = m;
  else if (m?.type === "context") Object.assign(context, m);
});
function refreshSite() {
  return window.asako.invoke({canCapture: context.capabilities?.capture_session === true});
}
```

由可信 `handler` 调用下面的辅助函数。`forum_header` 由脚本按目标站点允许的字段构造，不从页面接收。旧宿主会拒绝未知参数，缺少标记时要**完全省略** `capture_session`，不要传 `false` 或 `null`。

```rust
fn request_site(ctx, forum_header) {
    let opts = #{url: "https://books.example/list", headers: #{Cookie: forum_header}};
    if type_of(ctx.message) == "map" && ctx.message.contains("canCapture")
        && ctx.message.canCapture == true {
        opts["capture_session"] = "site_1";
    }
    let r = https_request(opts);
    // 只把业务结果交给页面，不返回凭据或完整响应。
    #{ action: "reply", data: #{status: r.status} }
}
```

脚本可用 `https_session_cookie("site_1", "https://books.example/list")` 读取匹配的 Cookie。若书站只下发排序偏好，下一次用 `session: "site_1"` 也只会自动发送该偏好，不会补上手填的论坛登录信息。
