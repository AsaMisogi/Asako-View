# AsakoView 系统架构与核心性能设计

## 一、技术栈选型结论与对比

用户最初设想为 `Rust + GPUI + MuPDF`。经结合 Windows 桌面工程实际、开源许可、编译体验、超大文件与 6400% 极端缩放能力综合评估，V1 最终采用：

> **Rust + GPUI (`gpui 0.3` / `gpui_platform 0.3`) + PDFium (`pdfium-render` + 轻量非 V8 `pdfium.dll`)**，并通过 `asakoview-core::DocumentBackend` trait 与具体引擎解耦。

### 为什么优先选择 PDFium 而非 MuPDF（同时保留引擎可替换性）？

| 维度 | PDFium (`pdfium-render`) | MuPDF (`mupdf-rs`) | 结论 |
| :--- | :--- | :--- | :--- |
| **开源协议** | BSD / Apache-2.0 宽松许可 | AGPLv3 强传染许可 | PDFium 允许 AsakoView 采用 MIT/Apache-2.0 宽松开源，用户写 Mod/插件零协议顾虑 |
| **Windows 编译与分发** | 纯 Rust 绑定 + 运行时动态加载预编译 `pdfium.dll`（非 V8 版约 5~6 MB），零 C/CMake/Clang 编译折磨 | 需 MSVC/Clang/Makefile 编译整套 C 库及子依赖，Windows 构建脆弱 | PDFium 编译极稳、极快，便于个人与社区长期维护 |
| **极端缩放（单字满屏）** | 原生提供 `FPDF_RenderPageBitmapWithMatrix`（仿射矩阵 + 设备裁剪框），可精准光栅化任意局部 512×512 瓦片 | 同样支持矩阵裁剪，但 C 绑定层封装薄 | PDFium 在 6400% 缩放下内存恒定在数 MB 内 |
| **字体、CJK 与复杂 PDF** | Chrome / Edge 同源引擎，中文/复杂渐变/透明叠加/扫描件兼容性行业顶尖 | 速度优秀，但极少数复杂中文/表单 PDF 存在边缘兼容差异 | PDFium 面对国内教材、扫描书、学术 PDF 还原度最稳 |
| **标注写回与选词** | 完整字符级包围盒、全文搜索、原生 PDF 标注读取/创建/写回 | 支持标注，Rust 封装较底层 | PDFium 开箱即用覆盖 V1 全部交互需求 |
| **未来多格式兼容** | 专注 PDF | 内置 EPUB/XPS 等，但耦合重且体验不如专用引擎 | 通过 `DocumentBackend` 分格式挂载专用引擎（如 `asakoview-text`、`asakoview-office`），架构更干净 |

> 若未来确有需要，只需新增 `crates/asakoview-mupdf` 实现同一套 `DocumentBackend` trait，即可零侵入切换或并存。

## 二、Workspace 模块化架构（面向全能阅读器）

内部命名区分三层：仓库 `Asako-View`；目录和 Cargo 包 `asakoview-*`（Rust 导入 `asakoview_*`，环境变量 `ASAKOVIEW_*`）；用户看到的产品名 `AsakoView`，可执行文件 `asako-view.exe`。以下树中源码文件均位于各包的 `src/` 下。

```text
Asako-View/
├── Cargo.toml                  # Rust Workspace 定义及共享版本
├── crates/
│   ├── asakoview-core/          # 统一核心抽象层（与任何 UI 或后端引擎无关）
│   │   ├── document.rs         # DocumentBackend / DocumentKind(含 Code) / DocumentCapabilities / ViewMode / TextBookmark
│   │   ├── viewport.rs         # 单页与双页对开虚拟布局（L1R2/L2R1、0px 无缝/装订缝、Prefix-Sum O(log N) 定位与无漂移缩放）
│   │   ├── tile.rs             # 双层 LOD 瓦片金字塔调度、PaintTicket 在途保活队列、LRU 缓存预算策略
│   │   ├── annotation.rs       # 通用标注数据模型（Highlight/Underline/Strikeout/Ink/Note）与 Undo/Redo 栈
│   │   ├── config.rs           # 用户配置模型与 TOML 持久化（含四角色字体、字号缩放、源码折行、工具栏策略、收藏分组、阴影与书签）
│   │   └── storage.rs          # 系统独立数据目录（%APPDATA%\AsakoView\）与 .asakoviewbak ZIP 备份导出/校验/导入回滚
│   ├── asakoview-pdf/           # PDF 格式后端实现（基于 pdfium-render）
│   │   ├── engine.rs           # 独占后台 PDF 工作线程 + 7 级优先级调度 + 代次（Generation）瞬时取消
│   │   ├── renderer.rs         # Base 层与 512×512 局部裁剪瓦片渲染（BGRA 零冗余转换）
│   │   ├── text.rs             # 延迟按页提取字符框、词/行聚类、选区文本合并与全文搜索
│   │   └── save.rs             # 原生 PDF 标注读取、写入与原子安全保存（写临时文件再替换）
│   ├── asakoview-office/        # Office 包读写、空白模板、旧版文档导入（零 GPUI 依赖）
│   ├── asakoview-image/         # 解码、分辨率层、动图和像素编辑与导出（零 GPUI 依赖）
│   ├── asakoview-update/        # 便携包发布、更新校验、二进制差分和重启恢复
│   ├── asakoview-text/          # 纯逻辑多格式文本 / Markdown 引擎（零 GPUI 依赖）
│   │   ├── encoding.rs         # BOM / UTF-8 / UTF-16 LE·BE / GB18030 检测、往返编码、有损写保护与原子保存
│   │   ├── buffer.rs           # 行索引编辑缓冲、UTF-16/UTF-8 映射、撤销重做与全文搜索
│   │   ├── markdown.rs         # pulldown-cmark 块模型（Callouts/表格/任务框/原位编辑源区间）
│   │   ├── highlight.rs        # 可扩展多语言逐行语义语法高亮器
│   │   ├── outline.rs          # Markdown 标题、JSON 顶层键、代码符号与中文章节目录提取
│   │   └── pdf_source.rs       # 将 PDF PageText 重构为代码级易读的纯文本页结构
│   ├── asakoview-plugin/        # 完全开放的插件 / Mod 引擎
│   │   ├── manifest.rs         # plugin.toml 解析（支持主题 + 脚本 + 生命周期钩子混合声明）
│   │   ├── host.rs             # 开放本机宿主 API（FS、exec/shell、环境变量、时间、JSON/TOML）
│   │   └── runtime.rs          # 无人工上限的 Rhai 运行时、目录模块解析、Console 日志采集与协作式取消
│   └── asakoview-app/           # GPUI 桌面前端应用
│       ├── app_state.rs        # 全局跨窗口状态（TabEntry 统一主页/PDF/文本会话、写者排空协调与纹理缓存）
│       ├── ebook.rs            # 本机分页转换和缓存，只向引擎提供阅读副本
│       ├── text_view/office.rs # Word 行内样式、工作表列窗口与批量编辑
│       ├── text_session.rs     # 共享文本缓冲、后台 Markdown/JSON 预览解析与主页原位替换
│       ├── text_view.rs        # 虚拟化实时阅览渲染、原位块编辑、任务框翻转与文本 HUD
│       ├── text_editor.rs      # 虚拟化多行源码编辑器与独立多行中文 IME EntityInputHandler
│       ├── pdf_source_view.rs  # PDF 懒加载只读源码模式、双向页码同步与纯文本导出
│       ├── syntax_theme.rs     # 主题明暗自适应语法高亮配色
│       ├── font_index.rs       # DirectWrite 中英双语系统字体别名索引与异步搜索缓存
│       ├── scroll.rs           # 自定义可拖拽平滑滚动条与无过冲阻尼滚轮
│       ├── backup.rs           # .asakoviewbak 备份导入导出事务、后台写者排空与全窗热重载
│       ├── save.rs             # 文本原子保存、另存为与未保存草稿关闭保护（ClosePlan）
│       ├── motion.rs           # Xodo 级防过头滚动/对数缩放物理引擎、速度窗口与解析阻尼曲线
│       ├── anim.rs             # 零空转微动画调度、双向弹窗状态机（Sheets）与多实例动态图标状态池
│       ├── icons.rs            # 全量多部件动态图标库（含多格式图标与 B站/GitHub 品牌矢量）
│       ├── theme.rs            # AsakoView 设计令牌、4 套精选内置主题、动态字体角色与插件主题叠加
│       ├── window.rs           # 窗口、统一命令分发、双模式与字号缩放路由
│       ├── frame.rs            # 当前 HWND 的 DWM 外观、拖动、位置锁和置顶
│       ├── split.rs            # 多栏 TabId 顺序、视口分配、焦点和分隔线
│       ├── favorites.rs        # 路径分组、异步检查和打开
│       ├── associations.rs     # Windows 当前用户的注册与撤销
│       ├── tree.rs / find.rs   # 文件树和文档内查找
│       ├── picture/            # 视口与纹理、动画、编辑、原文件与合成图复制
│       ├── tabbar.rs           # 无边框融合标签栏（左上角文件菜单、+ 新建主页、幽灵拖拽反馈、并排对照、收藏、工具栏收展）
│       ├── canvas.rs           # 144Hz+ 高刷 PDF 阅读画布（相邻倍率瓦片接力、on_pinch 捏合、drop_image 回收）
│       ├── rail.rs             # 右侧双模快速导航轨（12px 现代滚动条 ↔ 86px 虚拟化缩略图 Minimap）
│       ├── sidebar.rs          # 左侧可折叠面板（PDF/Markdown/代码目录大纲 / 缩略图 / 标注列表）
│       ├── annotations.rs      # 划词浮条、四色标注投影、Undo/Redo 与后台异步单写者本地持久化
│       ├── ink.rs              # 手绘自由墨迹采样、抗旋转归一化与二次曲线渲染
│       ├── overlays.rs         # 文件菜单、主题下拉、标签右键、命令面板、HUD、六页设置中心与字体选择器
│       └── welcome.rs          # 现代书桌主页（多格式拖放区、最近阅读书架与作者朝禊ASOGI落款外链）
├── plugins/                    # 开箱即用的示例 Mod 插件
│   ├── markdown-quote/         # 示例脚本插件：将选中文本格式化为 Markdown 引用（含书名与页码）
│   └── matcha-paper-theme/     # 示例主题插件：抹茶纸感自定义主题包
├── scripts/
│   ├── generate-icon.py        # 调用 asakoview-image 的 app_icon 示例从双份 SVG 生成桌面与小尺寸图标
│   ├── fetch-calibre.ps1       # 可选：验证发行者签名，安装便携版电子书排版器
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

## 四、标签、分栏与原生窗口

- `AppState.sessions` 按 `TabId` 托管 `TabEntry`，由 `TabContent` 区分主页、图片、文本与 PDF。标签拥有各自的阅读状态。窗口管理标签顺序、活动项和输入焦点。
- **多栏对照**：[split.rs](../crates/asakoview-app/src/split.rs) 保存有序 `TabId` 列表、宽度权重和当帧矩形，各栏共享原标签的会话。常规分隔线宽 6 逻辑像素，空间允许时每栏至少 240；拖动只改变相邻两栏，双击全部等分。第一次点击或滚动即选中目标栏，跨栏拖选不切换焦点。顶栏、查找框和键盘跟随活动栏。移走一栏保留其余栏，最后一栏自动回到单栏。
- **拖放**：[dock.rs](../crates/asakoview-app/src/tabbar/dock.rs) 按屏幕坐标、原生窗口层级及目标 DPI 进行命中测试。同窗或跨窗拖至正文任一栏左右各 24%（上限 160 逻辑像素）时预览插入位置；拖回标签栏时重排或合并。按下未选标签不会先收掉既有分栏。放开时重新命中，避免快速拖动时采用上一帧的落点。
- **无边框**：[frame.rs](../crates/asakoview-app/src/frame.rs) 在当前 HWND 上保存窗口位置及最大化状态。左键借用 GPUI 已有的鼠标捕获，按客户区位移移动 HWND，不再向 GPUI 反送模拟标题栏按下事件。滚轮以指针为锚点等比缩放，按工作区限制尺寸。切图以进入时或上一次手动缩放后的尺寸为基准，防止横竖图交替时越翻越小。
- **内容适配**：图片按实际宽高比显示；PDF 临时适配当前纸面，退出后恢复原缩放和阅读位置；流式正文按进入时视口缩放。无边框分栏按内容宽高比分配宽度，去掉分隔间隙，退出后恢复普通栏宽。仅阴影偏好持久化，位置锁与置顶按窗口独立管理。
- **托盘**：[tray.rs](../crates/asakoview-app/src/tray.rs) 的弹出菜单单独禁用动画。接收托盘事件的隐藏 HWND 不接收文本，解除它的输入法关联，避免首次打开菜单时唤起候选窗口。这个改动不作用于同线程的阅读或编辑窗口。退出先走统一的关闭检查，只有需确认未保存内容或等待备份时才显示承载提示的窗口；正常退出不先恢复所有隐藏窗口，写入收尾流程不变。
- **独立窗口**：把标签拖出标签栏至正文中部或窗口外，避开插栏与合并区域后松手，也可从标签右键选择「移到独立窗口」。新窗口接管原 `TabId`，复用会话与驻留纹理，并按窗口尺寸调整适应模式。
- 当某窗口关闭最后一个标签页时（若还有其他窗口），优雅关闭该副窗口；最后一个窗口回到欢迎页。

## 五、安全标注与非破坏性持久化

- 支持高亮、下划线、删除线、手绘墨迹与便签批注，所有操作进入 `UndoStack`（支持 `Ctrl+Z` / `Ctrl+Y`）。
- **原子安全保存**：用户按 `Ctrl+S` 保存到 PDF 时，先通过 PDFium 写入同目录临时文件 `*.asakoview.tmp`，校验写入成功后再原子替换目标文件，杜绝中途异常损坏珍贵电子书。同时提供 `Ctrl+Shift+S`「另存为」和自动轻量会话恢复（记录每本书的上次页码与缩放）。

## 六、完全开放的插件 / Mod 系统与用户数据分离（v0.5.0）

- **独立用户数据与备份（`asakoview-core/src/storage.rs` + `backup.rs`）**：配置（`settings.toml`）、本地标注（`annotations.toml`）与用户插件（`plugins\`）严格存放在系统目录 `%APPDATA%\AsakoView\` 下，与软件程序本体彻底分离；支持 `.asakoviewbak`（ZIP）完整导出与导入（导入前全量验包、排空后台写者并在 `backups\` 自动留存回滚副本，导入后全窗热重载）。
- **完全开放的开源插件体系**：启动时自动扫描 `./plugins/` 与 `%APPDATA%\AsakoView\plugins/`，允许同一插件同时提供主题、多文件 Rhai 脚本与 5 类生命周期钩子；取消操作数/大小/动作数硬限制，开放文件读写、进程/Shell、JSON/TOML、时间与 15 种宿主动作，并通过协作式取消令牌、Console 日志面板与 `--safe-mode` 保障可控调试体验。

## 七、文档能力与编辑边界

`asakoview-core/src/document.rs` 以 `DocumentKind` 和 `DocumentCapabilities` 分派打开、工具栏、命令与保存。是否可编辑正文（`editable`）、是否支持编码转换（`text_encoding`）、是否可保存（`save_back`）是三件事。比如 Office 可以编辑但不允许直接把 ZIP 写成纯文本，电子书只能保存标注到阅读副本。

### 文本视图：保持编辑位置

- 主页与命令面板共用 `NewDraft`。扩展名决定语法、空白模板和建议文件名。草稿在首次保存前没有磁盘路径，不会进入最近阅读和会话恢复。
- 一份 `TextFile` 可供多个窗口共享，保存点与撤销记录归文件，光标、选择、滚动和工作表列窗口归视图。内部统一 UTF-8 字节偏移，系统输入边界转换 UTF-16；按可见字符移动和删除。选区、IME 候选框与光标复用实际绘制的行布局。
- `MarkdownDoc::for_editor` 补齐解析器跳过的物理行，包括最后一个换行后的空行。编辑时同步重建受影响块及相邻块、偏移后续源区间；停笔 105 ms 后后台全量校正跨块语法和目录，按修订号过滤过期结果。
- 行数变化只替换虚拟列表中的差异区间。等实际绘制后判断插入点是否越界，不把「尚未测量」误判成「光标在屏幕外」。缩略图只绘制可见区域，文本抓手与 PDF 导航轨分别计算。

### Word 和 Excel：保留原包

`asakoview-office` 保留打开时的临时快照。DOCX 以段落为行，先对比段落再把字符变化分配给原有文字节点。XLSX 记录每张可见工作表的起始行与实际行列号，Tab 分列、LF 分行；跨格修改必须保留结构分隔符。虚拟列表仅为可见行和一屏列创建单元格控件。原始数值、公式和显示格式不混为一谈，阅读器不执行公式。

保存只改有变化的 XML，原样复制其余压缩条目。同目录临时文件写完后回读并核对正文；覆盖前复查大小和修改时间。冲突时保留内存修改与打开时的快照，用户可换路径另存。带数字签名的包、无法安全改写的域、数组公式等不强行覆盖。旧 DOC / XLS 仅通过本机 Office 转换器导入临时目录，保存使用新格式。

### 电子书：原书身份与排版副本分开

首次打开时，`ebook::excerpt` 从容器开头提取有限的正文，`ebook::preview` 独立承载试读滚动，不把临时段落编号写入书签。全本同时在后台生成：`ebook::comic` 用原 JPEG 流直接生成兼容 CBZ 的 PDF 副本，其他书由本机 Calibre 排版。相同书只启动一次排版；多选时最多提前准备下一本。详见[试读与分段计时](EBOOK.md)。

缓存键包含原路径、文件长度、修改时间和版式版本；排版完成并复查源文件后才发布到用户数据目录的 `books/`。传给 PDFium 的路径始终指向 PDF 副本；标签、最近文件、书签、本地批注和插件仍按原书路径识别。保存写入副本，另存为生成可分享的 PDF。原书内容或排版改变时页码可能变化，旧标注不会按文本重新锚定。

### 文件树、关联、搜索与更新

- 收藏夹只把分组名和路径存入 `AppConfig.favorites`，随配置备份。点击时异步查路径；同窗已有文件直接激活，目录交给文件树，失效路径留待用户处理。
- 关联页只在用户确认后写当前用户的 AsakoView ProgID、Capabilities 和 RegisteredApplications 项。撤销按相同扩展表清理并通知 Shell，不修改 `UserChoice`。手动删除 EXE 不会触发卸载逻辑。
- 文件树按标签持有，后台只枚举当前展开的目录，展开编号可使收起、刷新之前的结果失效。替换文档经过既有加载入口，在成功交付前复查请求编号、标签归属与未保存状态。文件类型和 Windows 注册共用 `DocumentKind::EXTENSIONS`。
- [查找](SEARCH.md)的内容与高亮属于文档，输入焦点属于窗口。PDF 每页可让位于可见区域的渲染，匹配分批交付。结果采用虚拟行与独立滚动轨。
- [更新](UPDATE.md)任务由进程共用。正式便携版通过内置公钥校验清单。用户选择重启安装后，先通过统一的退出检查，再交接给更新助手。源码工作区只下载。

### 图片：以路径而非页码识别原件

- `TabContent::Picture` 保存当前路径、目录快照、相机与编辑会话。先打开指定文件，再异步枚举同目录图片。重排后按路径找回当前项，切图无需新建标签。双页仅改变可见文件和步长，不改原图。
- `picture::raster` 限制跨窗重型解码并发，合并快速跳图，撤销过期请求。先显示整图快览，再就近选择分辨率层，按视口切出 768 像素图块。放大至原尺寸时取原图像素；缩略图与主画布共用相机变换。后台标签释放浏览图像资源。详见[图片引擎](IMAGE_ENGINE.md)。
- `picture::clipboard` 在后台准备文件路径或合成位图，在 UI 线程短暂打开剪贴板。大图共用现有 RGBA 层或 BGRA 快览的原尺寸像素，不读取隐藏图层。
- `picture::editor` 按需开启。历史记录保存操作而非整图快照；预览使用小图，导出由 `asakoview_image::edit` 按原始分辨率重放。批量逐张处理，在输出目录生成临时文件并以不覆盖方式发布。详见[编辑与批量导出](IMAGE_EDIT.md)。
