# AsakoView 系统架构与核心性能设计

## 一、技术栈选型结论与对比

用户最初设想为 `Rust + GPUI + MuPDF`。经结合 Windows 桌面工程实际、开源许可、编译体验、超大文件与 6400% 极端缩放能力综合评估，V1 最终采用：

> **Rust + GPUI (`gpui 0.3` / `gpui_platform 0.3`) + PDFium (`pdfium-render` + 轻量非 V8 `pdfium.dll`)**，并通过 `asako-core::DocumentBackend` trait 与具体引擎解耦。

### 为什么优先选择 PDFium 而非 MuPDF（同时保留引擎可替换性）？

| 维度 | PDFium (`pdfium-render`) | MuPDF (`mupdf-rs`) | 结论 |
| :--- | :--- | :--- | :--- |
| **开源协议** | BSD / Apache-2.0 宽松许可 | AGPLv3 强传染许可 | PDFium 允许 AsakoView 采用 MIT/Apache-2.0 宽松开源，用户写 Mod/插件零协议顾虑 |
| **Windows 编译与分发** | 纯 Rust 绑定 + 运行时动态加载预编译 `pdfium.dll`（非 V8 版约 5~6 MB），零 C/CMake/Clang 编译折磨 | 需 MSVC/Clang/Makefile 编译整套 C 库及子依赖，Windows 构建脆弱 | PDFium 编译极稳、极快，便于个人与社区长期维护 |
| **极端缩放（单字满屏）** | 原生提供 `FPDF_RenderPageBitmapWithMatrix`（仿射矩阵 + 设备裁剪框），可精准光栅化任意局部 512×512 瓦片 | 同样支持矩阵裁剪，但 C 绑定层封装薄 | PDFium 在 6400% 缩放下内存恒定在数 MB 内 |
| **字体、CJK 与复杂 PDF** | Chrome / Edge 同源引擎，中文/复杂渐变/透明叠加/扫描件兼容性行业顶尖 | 速度优秀，但极少数复杂中文/表单 PDF 存在边缘兼容差异 | PDFium 面对国内教材、扫描书、学术 PDF 还原度最稳 |
| **标注写回与选词** | 完整字符级包围盒、全文搜索、原生 PDF 标注读取/创建/写回 | 支持标注，Rust 封装较底层 | PDFium 开箱即用覆盖 V1 全部交互需求 |
| **未来多格式兼容** | 专注 PDF | 内置 EPUB/XPS 等，但耦合重且体验不如专用引擎 | 通过 `DocumentBackend` 分格式挂载专用引擎（如 `asako-markdown`、`asako-image`），架构更干净 |

> 若未来确有需要，只需新增 `crates/asako-mupdf` 实现同一套 `DocumentBackend` trait，即可零侵入切换或并存。

## 二、Workspace 模块化架构（面向全能阅读器）

```text
Asako-View/
├── Cargo.toml                  # Rust Workspace 定义（v0.5.0）
├── crates/
│   ├── asako-core/             # 统一核心抽象层（与任何 UI 或后端引擎无关）
│   │   ├── document.rs         # DocumentBackend / DocumentKind(含 Code) / DocumentCapabilities / ViewMode / TextBookmark
│   │   ├── viewport.rs         # 单页与双页对开虚拟布局（L1R2/L2R1、0px 无缝/装订缝、Prefix-Sum O(log N) 定位与无漂移缩放）
│   │   ├── tile.rs             # 双层 LOD 瓦片金字塔调度、PaintTicket 在途保活队列、LRU 缓存预算策略
│   │   ├── annotation.rs       # 通用标注数据模型（Highlight/Underline/Strikeout/Ink/Note）与 Undo/Redo 栈
│   │   ├── config.rs           # 用户配置模型与 TOML 持久化（含四角色字体、字号缩放、源码折行、双栏收展与文本书签）
│   │   └── storage.rs          # 系统独立数据目录（%APPDATA%\AsakoView\）与 .asakobak ZIP 备份导出/校验/导入回滚
│   ├── asako-pdf/              # PDF 格式后端实现（基于 pdfium-render）
│   │   ├── engine.rs           # 独占后台 PDF 工作线程 + 7 级优先级调度 + 代次（Generation）瞬时取消
│   │   ├── renderer.rs         # Base 层与 512×512 局部裁剪瓦片渲染（BGRA 零冗余转换）
│   │   ├── text.rs             # 延迟按页提取字符框、词/行聚类、选区文本合并与全文搜索
│   │   └── save.rs             # 原生 PDF 标注读取、写入与原子安全保存（写临时文件再替换）
│   ├── asako-text/             # 纯逻辑多格式文本 / Markdown 引擎（零 GPUI 依赖）
│   │   ├── encoding.rs         # BOM / UTF-8 / UTF-16 LE·BE / GB18030 检测、往返编码、有损写保护与原子保存
│   │   ├── buffer.rs           # 行索引编辑缓冲、UTF-16/UTF-8 映射、撤销重做与全文搜索
│   │   ├── markdown.rs         # pulldown-cmark 块模型（Callouts/表格/任务框/原位编辑源区间）
│   │   ├── highlight.rs        # 可扩展多语言逐行语义语法高亮器
│   │   ├── outline.rs          # Markdown 标题、JSON 顶层键、代码符号与中文章节目录提取
│   │   └── pdf_source.rs       # 将 PDF PageText 重构为代码级易读的纯文本页结构
│   ├── asako-plugin/           # 完全开放的插件 / Mod 引擎
│   │   ├── manifest.rs         # plugin.toml 解析（支持主题 + 脚本 + 生命周期钩子混合声明）
│   │   ├── host.rs             # 开放本机宿主 API（FS、exec/shell、环境变量、时间、JSON/TOML）
│   │   └── runtime.rs          # 无人工上限的 Rhai 运行时、目录模块解析、Console 日志采集与协作式取消
│   └── asako-app/              # GPUI 桌面前端应用
│       ├── app_state.rs        # 全局跨窗口状态（TabEntry 统一主页/PDF/文本会话、写者排空协调与纹理缓存）
│       ├── text_session.rs     # 共享文本缓冲、后台 Markdown/JSON 预览解析与主页原位替换
│       ├── text_view.rs        # 虚拟化实时阅览渲染、原位块编辑、任务框翻转与文本 HUD
│       ├── text_editor.rs      # 虚拟化多行源码编辑器与独立多行中文 IME EntityInputHandler
│       ├── pdf_source_view.rs  # PDF 懒加载只读源码模式、双向页码同步与纯文本导出
│       ├── syntax_theme.rs     # 主题明暗自适应语法高亮配色
│       ├── font_index.rs       # DirectWrite 中英双语系统字体别名索引与异步搜索缓存
│       ├── scroll.rs           # 自定义可拖拽平滑滚动条与无过冲阻尼滚轮
│       ├── backup.rs           # .asakobak 备份导入导出事务、后台写者排空与全窗热重载
│       ├── save.rs             # 文本原子保存、另存为与未保存草稿关闭保护（ClosePlan）
│       ├── motion.rs           # Xodo 级防过头滚动/对数缩放物理引擎、速度窗口与解析阻尼曲线
│       ├── anim.rs             # 零空转微动画调度、双向弹窗状态机（Sheets）与多实例动态图标状态池
│       ├── icons.rs            # 全量多部件动态图标库（含多格式图标与 B站/GitHub 品牌矢量）
│       ├── theme.rs            # AsakoView 设计令牌、4 套精选内置主题、动态字体角色与插件主题叠加
│       ├── window.rs           # 无边框主窗口、统一命令分发、双模式与字号缩放路由
│       ├── tabbar.rs           # 无边框融合标签栏（左上角文件菜单、+ 新建主页、幽灵拖拽反馈、一键双栏收展）
│       ├── canvas.rs           # 144Hz+ 高刷 PDF 阅读画布（相邻倍率瓦片接力、on_pinch 捏合、drop_image 回收）
│       ├── rail.rs             # 右侧双模快速导航轨（12px 现代滚动条 ↔ 86px 虚拟化缩略图 Minimap）
│       ├── sidebar.rs          # 左侧可折叠面板（PDF/Markdown/代码目录大纲 / 缩略图 / 标注列表）
│       ├── annotations.rs      # 划词浮条、四色标注投影、Undo/Redo 与后台异步单写者本地持久化
│       ├── ink.rs              # 手绘自由墨迹采样、抗旋转归一化与二次曲线渲染
│       ├── overlays.rs         # 文件菜单、主题下拉、标签右键、命令面板、HUD、四页设置中心与字体选择器
│       └── welcome.rs          # 现代书桌主页（多格式拖放区、最近阅读书架与作者朝禊ASOGI落款外链）
├── plugins/                    # 开箱即用的示例 Mod 插件
│   ├── markdown-quote/         # 示例脚本插件：将选中文本格式化为 Markdown 引用（含书名与页码）
│   └── matcha-paper-theme/     # 示例主题插件：抹茶纸感自定义主题包
├── scripts/
│   └── fetch-pdfium.ps1        # 一键拉取匹配平台的官方预编译 pdfium.dll
└── docs/                       # 愿景、架构、设计规范与插件文档
```

## 三、核心性能架构：如何实现 Xodo 级 6400% 缩放与 200MB 大书丝滑体验

### 1. 毫秒级冷启动与瞬时开书
- 窗口创建与 `pdfium.dll` 初始化解耦，主界面首帧零阻塞启动。
- 打开 PDF 时**绝不**全量解码页面内容：仅调用 `FPDF_GetPageSizeByIndexF` 批量读取每页宽高（即便是 600 页 187 MB 扫描书也只需 < 10 ms），立即构建整本书的前缀和虚拟坐标系 `DocumentLayout`，首屏即刻定位并仅渲染当前可见页。

### 2. 双层 LOD 纹理金字塔（Base Layer + Viewport-Clipped Tiles）
- **交互期零延迟 GPU 变换**：用户 `Ctrl + 滚轮` 或拖动缩放时，UI 线程立即以鼠标光标为锚点更新逻辑缩放倍率 `zoom` 和滚动偏移 `scroll`，直接通过 GPU 缩放已有纹理，保持 120 FPS 丝滑响应，绝不等待后台重新光栅化。
- **Tier 0 — 基础页图层（Base Layer）**：每页维护一张轻量整页纹理（物理长边封顶约 1024~1440 px），用于快速翻页、缩放瞬间兜底与远距浏览。
- **Tier 1 — 局部高清瓦片层（LOD Tile Layer）**：
  - 当单页在当前缩放 + 系统 DPI 下的目标渲染宽度超过基础层阈值（尤其在 200% ~ 6400% 深度放大时），系统**永不**分配整页大图！
  - 将页面划分为 **512×512 物理像素瓦片网格**，按离散缩放阶梯（如每 `2^(1/2)` 或最终稳定缩放）计算仅与当前可见视口（加少量边缘预留）相交的瓦片集合。
  - 后台调用 PDFium `FPDF_RenderPageBitmapWithMatrix`（传入精准缩放和平移矩阵 + `[0, 0, tile_w, tile_h]` 裁剪框），单瓦片内存恒定仅 **1 MB**（512×512×4 bytes），耗时通常 2~15 ms！
  - 瓦片上传为 GPUI `Arc<RenderImage>` 后直接叠绘在 Base Layer 之上，实现从模糊到刀锋般锐利的无缝渐进呈现。

### 3. 在途保活差分调度（`PaintTicket`）与相邻倍率瓦片接力
- 将「文档内容失效（`content_gen`：仅在关闭、写回、旋转、切换夜读滤镜时推进）」与「视口需求变更」彻底解耦。
- 后台 PDF 工作线程维护七级可原地升档队列（`PriorityQueue::pop_ranked` + `PaintTicket`）：
  1. `P0 VisibleBase`：当前显示视口内缺失的整页基础层
  2. `P1 VisibleTile`：当前显示视口中心优先的高清瓦片
  3. `P2 Text`：用户正在进行的划词与字符框提取
  4. `P3 Landing`：滚动/缩放落点与预测方向的关键图块
  5. `P4 Prefetch`：前后 ±2 页的预取基础层
  6. `P5 Thumbnail`：左侧栏与右侧 Minimap 并集去重后的低分辨率缩略图
  7. `P6 Search`：全文搜索后台分页索引（每页主动让出，且在取消时立即从队列移除）
- 说明：PDFium 的矩阵局部裁剪接口（`FPDF_RenderPageBitmapWithMatrix`）为单次同步调用，但因瓦片严格裁剪为 512×512 物理像素（实测 0.4–6 ms）且 Base 封顶 1440 px（实测 6–16 ms），不存在整页 300 ms 级阻塞；滚动与缩放期间按需差分并**保留交集在途工单**，排队中任务可原地升档或无锁撤回，失败带 80/240/720ms 三次受限退避重试。
- 缩放期间若目标级瓦片尚未到达，`canvas.rs` 的 `Relay` 自动检索同书、同页、同旋转、同滤镜下最近相邻倍率的已缓存瓦片，用当前显示视口坐标精确重投影并经 `ContentMask` 裁剪兜底，目标块到达后直接无缝替换。

### 4. 严格的显存/内存 LRU 预算与 GPUI `drop_image` 卫生
- 纹理缓存管理器维护全局硬上限（默认 256 MB，可在设置调整，面向超大书可放心翻阅数百页不涨内存）。
- 每次淘汰过期或低优先级纹理、切换缩放层级或关闭标签页时，严格调用 `cx.drop_image(image, Some(window))` 显式释放 GPUI 图集中的 GPU 纹理，杜绝显存泄漏。

## 四、多标签页与拖出独立窗口架构

- 所有打开的文档以 `DocumentSession`（含文档句柄、独立渲染任务通道、视口状态、标注与撤销栈、搜索状态）托管在全局 `AppState` 中，通过 `TabId` 引用。
- 每个原生 GPUI `WorkspaceWindow` 仅持有 `Vec<TabId>` 与 `active_tab: Option<TabId>`。
- **同窗重排**：水平拖动标签直接交换索引。
- **拖出成独立窗口（Tear-off）**：当标签拖动垂直偏移超过阈值（如 36 px）或拖出窗口边界后释放，或通过标签右键菜单「移到独立窗口」触发时，从原窗口移除 `TabId` 并通过 `cx.open_window(...)` 在鼠标当前屏幕坐标附近打开新 `WorkspaceWindow` 接管同一个 `TabId`——**阅读位置、缩放倍率、已加载纹理与未保存标注 100% 原样继承，零重新加载**。
- 当某窗口关闭最后一个标签页时（若还有其他窗口），优雅关闭该副窗口；最后一个窗口回到欢迎页。

## 五、安全标注与非破坏性持久化

- 支持高亮、下划线、删除线、手绘墨迹与便签批注，所有操作进入 `UndoStack`（支持 `Ctrl+Z` / `Ctrl+Y`）。
- **原子安全保存**：用户按 `Ctrl+S` 保存到 PDF 时，先通过 PDFium 写入同目录临时文件 `*.asako.tmp`，校验写入成功后再原子替换目标文件，杜绝中途异常损坏珍贵电子书。同时提供 `Ctrl+Shift+S`「另存为」和自动轻量会话恢复（记录每本书的上次页码与缩放）。

## 六、完全开放的插件 / Mod 系统与用户数据分离（v0.5.0）

- **独立用户数据与备份（`asako-core/src/storage.rs` + `backup.rs`）**：配置（`settings.toml`）、本地标注（`annotations.toml`）与用户插件（`plugins\`）严格存放在系统目录 `%APPDATA%\AsakoView\` 下，与软件程序本体彻底分离；支持 `.asakobak`（ZIP）完整导出与导入（导入前全量验包、排空后台写者并在 `backups\` 自动留存回滚副本，导入后全窗热重载）。
- **完全开放的开源插件体系**：启动时自动扫描 `./plugins/` 与 `%APPDATA%\AsakoView\plugins/`，允许同一插件同时提供主题、多文件 Rhai 脚本与 5 类生命周期钩子；取消操作数/大小/动作数硬限制，开放文件读写、进程/Shell、JSON/TOML、时间与 15 种宿主动作，并通过协作式取消令牌、Console 日志面板与 `--safe-mode` 保障可控调试体验。

## 七、面向未来的多格式文档能力架构（`DocumentCapabilities`）

随着 AsakoView 从原生 PDF 阅读器逐步演进为统一本地文档工作台（图片/漫画包、Markdown、EPUB、纯文本等），不同格式天然拥有差异化的专属能力（例如图片/漫画需要双页对开、右翻顺序与画布缩放但没有字符划词和 PDF 写回；Markdown/EPUB 需要目录大纲、全文检索和字号重排而非画布旋转）。

为避免前端 UI 散落大量 `if kind == Pdf` 硬编码，系统在 `asako-core/src/document.rs` 中建立了声明式的 **能力驱动 UI 契约**：
- `DocumentKind` 枚举预留 `Pdf`、`Image`、`Comic`、`Markdown`、`Epub`、`PlainText` 六类格式。
- 每份文档通过 `DocumentMetadata::capabilities() -> DocumentCapabilities` 对外声明 11 项原子能力：`paginated`、`spread_layout`、`canvas_zoom`、`rotate`、`text_selection`、`text_search`、`canvas_annotations`、`outline`、`thumbnails`、`save_back`、`paper_invert`。
- 前端工具栏（`tabbar.rs`）、侧栏页签（`sidebar.rs`）、底部阅读栏与视图下拉（`overlays.rs`）、右键菜单及命令路由（`window.rs`）全部通过能力位决定按钮显隐与快捷键生效范围。未来接入任何新格式引擎，只需实现 `DocumentBackend` 并声明对应能力位即可自动获得干净、克制、专属的界面形态。
