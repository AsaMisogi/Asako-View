<div align="center">
  <img src="assets/icon.svg" alt="AsakoView Logo" width="96" height="96" />
  <h1>AsakoView</h1>
  <p><strong>极速、丝滑、现代化的本地原生多格式阅读与编辑工作台</strong></p>
  <p>
    基于 <strong>Rust + GPUI + PDFium</strong>，在同一窗口阅读和标注 PDF 与电子书、浏览大图、批量处理图片、编辑文本和 Markdown。完全本地运行，无内嵌浏览器。
  </p>
  <p>
    作者：<strong>朝禊ASOGI</strong> ·
    <a href="https://space.bilibili.com/315312">B站空间</a> ·
    <a href="https://github.com/AsaMisogi/Asako-View">GitHub 仓库</a>
  </p>
</div>

---

## 为什么做 AsakoView？

**AsakoView** 把原生性能与当代出版级审美融为一体（详见 [产品愿景与路线图](docs/VISION.md)）：

- **Honeyview 级别的冷启动速度与克制感**：秒开窗口、不预解析整本大书、纯原生桌面二进制。
- **Xodo 级别的自由缩放与无缝滚动**：PDF 支持 **10% ～ 6400%** 焦点锚定无级缩放（单字放大满屏仍锐利零掉帧）、0px 无缝拼接与双页对开。
- **Obsidian 级别的双模式文本与 Markdown 体验**：默认实时美化阅览（支持点击块原位编辑），一键切换多行中文 IME 源码编辑器；PDF 同样支持代码级易读的纯文本源码模式。
- **Zed 级别的原生 GPU 现代界面**：基于 Rust + GPUI 原生 DirectX/DirectWrite 渲染，解除框架默认 30/60 帧节流，跟随 144Hz / 160Hz+ 高刷显示器原生 VSync 丝滑运行。
- **完全开放的开源 Mod 生态**：放入 `plugins/` 目录即可自由扩展主题、本机脚本命令与生命周期钩子，无过度沙箱束缚。

---

## 文件树、实时搜索与动图（v0.9.0）

- **从文件夹开始**：点主页的「打开文件夹」，或把文件夹拖进窗口。已打开文件时用 `Ctrl+Shift+E` 展开左侧文件树，单击在当前标签切换，`Ctrl+单击` 或点行尾的 ＋ 另开标签。遇到未保存的修改会保留原标签。子目录按需读取。
- **边读边找**：`Ctrl+F` 输入后自动检索。可在框里拖选、复制和替换关键词。点「结果列表」按摘要、页码或行号跳转；回到正文后搜索框与高亮仍在。见[实时搜索](docs/SEARCH.md)。
- **分清两条进度条**：动图上方按时间定位，拖动后暂停，空格继续；底部在文件夹内切图，右起双页时首张和进度起点都在右边。右键图片可直接进入编辑或批量处理。
- **设置 → 文件关联**：查看当前默认程序，选常用、分组、单项或「关联全部」。程序向当前 Windows 用户注册打开方式，默认程序由你在系统设置里确认。不会替你改脚本执行方式。见[文件关联说明](crates/asako-app/README.md#文件关联与关于)。
- **设置 → 关于**：查看作者、版本、微信赞赏码与更新状态。默认启动时后台检查、下载优先国内线路，可指定 GitHub。正式便携版支持签名增量更新；开发构建只下载，不覆盖项目。见[客户端更新与首次发版](docs/UPDATE.md)。

## 看图与批量编辑

把一张图片拖进窗口，就可以在**同一标签**看完整个文件夹。默认按修改时间从早到晚排列，工具栏可改为按名称、大小或类型排序，也能反转顺序。

- **找图**：按方向键或 `Ctrl+滚轮` 切换，拖底部进度条快速跳图。到「设置 → 阅读与编辑 → 图片浏览」可单独改键和滚轮组合。双页支持左右两种阅读方向。
- **看细节**：滚轮以鼠标为中心缩放，左键或中键拖动画面。双击切换适应与原尺寸。放大后可点右上角缩略图，或拖动其中的方框定位。支持 PNG、JPEG、WebP、GIF、TIFF、兼容 PSD 合成图等，详见[格式与大图性能](docs/IMAGE_ENGINE.md)。
- **改一张或一批**：按 `Ctrl+E` 裁剪、旋转、翻转，添加笔迹、箭头、文字和边框，或局部打马赛克、高斯模糊。选 PNG、JPEG、WebP（有损或无损）、TIFF 或 BMP 导出副本。批量时把同一套操作按比例应用到选中的图片，**不覆盖原件**。见[图片编辑与批量导出](docs/IMAGE_EDIT.md)。

## 电子书：先读开篇

首次打开 EPUB、FB2、MOBI、AZW 或 AZW3 时，能提取正文的书先显示「开篇试读」，本机 Calibre 同时在后台排全本。滚动过试读后，按 Enter 再进入全本。普通 JPEG 漫画 CBZ 可直接排页，不再等待 Calibre。已有阅读副本和标注继续沿用。[格式限制与六种样书实测](docs/EBOOK.md)

全本支持缩放、双页、跳页和标注。划词和搜索需要文字层，不解密或做 OCR。`Ctrl+S` 把标注写到阅读副本，不改原书；`Ctrl+Shift+S` 另存带标注的 PDF。

## 从空白页开始

点标签栏的 **+**（`Ctrl+T`），在主页选 **Markdown、纯文本、Word、Excel、CSV 或 JSON**。选完直接输入，第一次按 `Ctrl+S` 时再选文件名和位置。用 `Ctrl+N` 直接写 Markdown；用 `Ctrl+K` 搜「新建」还能创建 HTML 和 Python 文件。

- **写作**：在阅览或源码里拖选，按退格、Delete 或直接打字替换。连续按 Enter 保留空行；Markdown 阅览里 Enter 续写列表，再按一次退出空项，Shift+Enter 只换行。源码编辑不再把当前行反复顶到屏幕上方。
- **Word / Excel**：直接打开、编辑和保存 `.docx` 正文、`.xlsx` 工作表，不要求安装 Office。Word 展示标题、正文和部分行内样式；Excel 支持切换工作表、按 Tab / Enter 移动和粘贴多行多列。显示的是原始值和公式，计算和复杂版式请用 Office。旧版 `.doc` / `.xls` 需要本机 Microsoft Office 转换器，保存为新版格式，保留旧文件。

## 核心特性

### 一、多格式文本 / Markdown / 代码 / JSON 无感阅读与编辑
- **主流格式与 9 种编码自由切换**：支持 Markdown（`.md`/`.markdown`/`.mdx`）、JSON/配置（`.json`/`.toml`/`.yaml`/`.xml`/`.csv`）、主流源代码与纯文本；内置 `UTF-8`、`UTF-8 BOM`、`UTF-16 LE`、`UTF-16 BE`、`GB18030 / GBK`、`Big5`、`Shift-JIS`、`EUC-KR`、`Windows-1252` 与 `LF`/`CRLF` 换行符管理，点击底栏编码胶囊或文件菜单即可随时**以指定编码重新打开（秒修乱码）**、**转换保存编码**或**以指定编码另存为独立副本**。
- **差异化图标、醒目脏标与跨窗自由合并**：PDF、Markdown、代码/JSON、纯文本与主页标签页并存且图标区分鲜明；修改后的标签（正文编辑、编码转换、草稿或 PDF 标注）常显固定 7px 未保存圆点；**支持拖出成独立窗口，也支持将独立窗口的标签直接拖回合并到其他窗口标签栏**（零重载保留 6400% 高清纹理、滚动位与撤销栈）。
- **无感类 Obsidian 双模式（`Ctrl+E` 切换）**：
  - **无感实时阅览模式**：点击任意段落、标题、表格单元格或代码围栏直接原位落光标编辑，无突兀灰框与字号/位置跳变，仅柔和显露当前块 Markdown 标记，支持上下方向键跨块平滑漫游、任务框直点勾选与本地图片渲染；设置中提供「阅览模式显示行号」（默认隐藏）与 **0%–35% 左右留白自由滑块**（`Ctrl+Alt+[` / `Ctrl+Alt+]` 实时调宽窄）。
  - **右侧导航**：12 px 滚动条与缩略图可以随时切换。文本缩略图宽 108 px，拖动框最小高度 48 px，PDF 保持原有尺寸。支持触控板、中键或空格抓手平移、顶部进度线与搜索刻度。
  - **源码模式**：虚拟化多行原生编辑器，配备独立多行 Windows 中文 IME 桥接、等宽行号槽、当前行高亮、多语言语法高亮、`Ctrl+S` 原子保存、`Ctrl+Shift+S` 另存为、`Ctrl+N` 新建空白 Markdown，以及**源码模式超出宽度自动换行**（默认启用，`Alt+Z` 快捷切换）。
- **PDF 代码级只读源码模式**：PDF 同样支持 `Ctrl+E` 切换至纯文本源码视图，按需懒提取当前页与邻近页文字，带分节页眉（跳回原页 / 复制本页）、行号槽、清晰段落排版、双向页码同步与「导出纯文本…」功能。

### 二、Xodo 级 PDF 物理引擎与快捷比例 / 字号缩放
- **无吞格零回弹物理滚动与 10%–6400% 自由缩放**：100% 守恒输入 + 解析指数阻尼追随，支持单页 / 双页对开（左 1 右 2 / 左 2 右 1）、连续无缝拼接 / 传统切页、在途保活差分瓦片调度 + 相邻倍率接力，以及右侧双模导航轨（常规滚动条 ↔ VS Code 缩略图 Minimap）。
- **比例缩放与字号缩放兼备**：`Ctrl+滚轮`、`Ctrl+=`/`Ctrl+-`/`Ctrl+0` 快捷缩放 PDF 与文本比例；`Ctrl+Alt+=`/`Ctrl+Alt+-`/`Ctrl+Alt+0` 及工具栏/底栏 `A−`/`A+` 快捷调整内容字号；设置中心支持 **85%–140% 全局界面字号缩放**。
- **五类完整 PDF 标注与原子写回**：高亮、下划线、删除线、手绘墨迹（`P`）、便签批注，`Ctrl+Z/Y` 撤销重做，后台异步落盘并支持 `Ctrl+S` 原子写回原 PDF。

### 三、现代化桌面交互、字体自定义与数据安全
- **左上角【文件】菜单**：点击左上角 AsakoView 图标弹出完整文件菜单（打开、新窗打开、新建空白文档、新建主页、最近 5 份文件、保存/另存/导出、打开文件所在目录、备份导出导入、设置、插件、关于、关闭与退出）。
- **标签栏全面升级**：`+` 按钮（`Ctrl+T`）新建真实「主页」标签页（在其内打开文件自动原位替换）；右键标签页支持**打开文件所在目录**（系统资源管理器精准定位选中文件）与复制路径；拖拽标签配备 5px 防误触阈值、凹槽占位符、插入线、跟随光标的浮起幽灵卡片与拖出独立窗口预览。
- **顶栏一键收起/展开双栏（`Ctrl+Shift+B`）**：标题栏常驻收展按钮，一键同时收起顶部工具栏与底部悬浮阅读栏，再次点击精准展开。
- **下拉式主题选择器**：工具栏主题按钮改为锚定下拉菜单，带三色预览点、当前勾选与 `Mod` 徽章，直接点选全部内置主题与插件主题。
- **六页固定外框设置中心 + 平滑滚动条 + 中英双语字体搜索**：重构为「外观与字体 / 阅读与编辑 / 系统与数据 / 插件与 Mod / 文件关联 / 关于」，配备可拖拽自定义滚动条、阻尼平滑滚轮与边缘渐隐提示；基于 DirectWrite 枚举本机全部字体并建立中英双语别名索引，可分别为**界面默认、文档阅读、文档标题、等宽源码**搜索切换任意已安装字体并实时预览。
- **用户数据分离与 `.asakobak` 备份导出/导入**：所有配置、书签、标注与用户插件独立存储在 `%APPDATA%\AsakoView\`；支持一键导出完整 `.asakobak`（ZIP）备份，导入前自动校验并留存回滚快照至 `backups/`，导入后全窗热重载。

### 四、完全开放的开源插件 / Mod 体系
- 自动扫描程序目录 `plugins/` 与 `%APPDATA%\AsakoView\plugins/`，单个插件支持同时提供**主题 + 脚本命令 + 生命周期钩子**。
- 彻底取消人工操作步数、文件大小与动作数量限制，开放 Rhai 完整语言能力（模块 `import`、闭包、`eval`、Console 日志）与全套本机 API（文件读写列删、进程/Shell、环境变量、JSON/TOML、时间），提供 15 种宿主动作与协作式停止按钮，并提供 `--safe-mode` 安全启动参数。
- 详见 [完全开放插件 / Mod 开发指南](docs/PLUGINS.md)。

---

## 真实文件性能实测（Windows 11 / Release）

图片和文本测量隐藏窗口中的 GPUI 场景构建，不含启动程序、样本复制与桌面合成，未清空系统磁盘缓存。电子书和 PDF 测量后端耗时，PDF 沿用此前基准。

| 测试样本 | 规格 | 核心指标 |
| :--- | :--- | :--- |
| 11.1 MB PNG | 11555 × 6500 | 首屏 **314.9 ms**；原尺寸拖动 60 帧 **P50 0.59 ms / P95 0.94 ms** |
| 电子书 / 漫画 | 5 种文字书、1 本 16 页 JPEG 漫画 | 取出开篇文字 **0.15–0.34 ms**，全本排版仍约 4–7 秒；CBZ 全本含首屏 **11.60 ms** |
| 1.61 MB 长篇 Markdown《文学创作论》 | 8,974 个布局项（含可编辑空行） | 开启行号与缩略图，60 帧 **P50 1.32 ms / P95 1.79 ms** |
| 187.0 MB 扫描全彩教材 PDF | 379 页 | 元数据打开 **3.84 ms**；首屏 Base **24.91 ms**；6400% 单瓦片热页 **0.55 ms** |
| 43.4 MB 文本层大部头 PDF | 521 页 / 31 目录 | 元数据打开 **8.98 ms**；单页文本提取 **0.38 ms**；6400% 单瓦片热页 **0.44 ms** |

---

## 快速开始（Windows）

### 已有本地构建
双击根目录 **[启动AsakoView.bat](启动AsakoView.bat)** 即可启动，也可以将文档拖到脚本上。脚本使用已有的 `target/release/asako-app.exe`；首次从 Git 克隆请先编译。

### 从源码构建
```powershell
# 1. 下载预编译轻量版 pdfium.dll 到 runtime/pdfium.dll（首次执行）
.\scripts\fetch-pdfium.ps1

# 可选：流式电子书及复杂 CBZ 排版需要。已有系统版 Calibre 可跳过。
.\scripts\fetch-calibre.ps1

# 2. 编译 Release 版本
cargo build --release -p asako-app

# 3. 启动（支持传入多格式路径、--minimized 静默驻留、--safe-mode 禁用插件）
.\target\release\asako-app.exe
.\target\release\asako-app.exe "D:\Notes\README.md" "D:\Books\example.pdf"
```

[Calibre 便携版](https://calibre-ebook.com/download_portable) 与文档均不进入仓库。安装目录过长或使用自定义安装时，将环境变量 `ASAKO_EBOOK_CONVERT` 设为 [ebook-convert](https://manual.calibre-ebook.com/generated/en/ebook-convert.html) 的绝对路径。没有排版器仍可使用其他格式。

### 运行测试与回归检查
冒烟测试需要样书，路径参数见[测试说明](crates/asako-app/README.md)。
```powershell
cargo test --workspace
# 已安装 Calibre 和 PDFium 时再跑电子书端到端测试
cargo test -p asako-app ebook::tests -- --ignored
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
.\target\release\asako-app.exe --smoke
.\target\release\asako-app.exe --smoke-text
.\target\release\asako-app.exe --smoke-text --safe-mode
.\target\release\asako-app.exe --smoke-image "D:\样图\长边超过2300像素.png" "D:\样图\照片.jpg"
```

---

## 常用快捷键一览

| 快捷键 / 操作 | 功能说明 |
| :--- | :--- |
| `Ctrl + E` | 图片进入编辑与导出；文本 / Markdown / 代码 / PDF 切换阅览与源码 |
| 图片：`滚轮` / `Ctrl + 滚轮` | 缩放 / 同标签切图；默认也可用 ← ↑ 上一张、→ ↓ 下一张 |
| 图片浏览：`Ctrl + 0` / `Ctrl + 1` / `Ctrl + 2` | 实际大小 / 适宽 / 适页 |
| `Alt + Z` | 切换源码模式超出宽度自动换行 |
| `滚轮` / `Ctrl + 滚轮` | 丝滑上下滚动 / 内容比例缩放（PDF 10%–6400%，文本平滑缩放） |
| `Ctrl + =` / `Ctrl + -` / `Ctrl + 0` | 放大 / 缩小 / 重置比例（PDF 支持 `Ctrl+1` 适宽、`Ctrl+2` 适页） |
| `Ctrl + Alt + =` / `-` / `0` | 放大 / 缩小 / 重置阅读字号 |
| `Ctrl + Alt + [` / `]` | 减小 / 增大文本左右留白（实时调宽窄） |
| `Ctrl + Shift + B` | 一键收起 / 展开顶部工具栏与底部小工具栏 |
| `Ctrl + O` / `Ctrl + Shift + O` | 打开文档 / 强制在新独立窗口打开 |
| `Ctrl + N` / `Ctrl + T` | 新建空白 Markdown 草稿 / 打开可选择格式的新主页 |
| `Alt + Home` | 临时切回主页书桌（保留全部标签，按 `Esc` 瞬回阅读） |
| `Ctrl + S` / `Ctrl + Shift + S` | 保存文档或标注 / 另存为 |
| `Ctrl + Z` / `Ctrl + Y` | 撤销 / 重做（编辑与 PDF 标注均支持） |
| `Ctrl + Shift + E` | 展开或关闭当前文件的文件树 |
| `Ctrl + F` / `Enter` / `Shift + Enter` | 输入自动搜索 / 下一个 / 上一个；回到正文也可用 F3 / Shift+F3 |
| `Ctrl + G` | PDF 按页码、图片按当前排序的序号跳转 |
| `Ctrl + W` / `中键标签` / `Ctrl + Tab` | 关闭标签 / 切换标签（向下拖出标签栏拆分为独立窗口） |
| `Ctrl + K` | 打开 Zed 风格命令面板（含主题与插件命令） |
| `Ctrl + ,` | 打开设置中心 |
| `F11` / `Ctrl + Shift + F` | 切换纯净阅读模式 |
| `Ctrl + Q` | 检查未保存草稿、保存会话并彻底退出 |

---

## 项目结构

```text
Asako-View/
├── assets/                 # 品牌矢量图标与多分辨率 icon.ico
├── crates/
│   ├── asako-core/         # 格式无关核心层（能力契约、虚拟布局、瓦片调度、标注、配置、独立存储与 ZIP 备份）
│   ├── asako-pdf/          # PDFium 后端（7 级优先级工作线程、16px 抗锯齿瓦片、划词检索、原子写回）
│   ├── asako-text/         # 纯文本与 Markdown 引擎（多编码识别、编辑缓冲、GFM/Callout 解析、语法高亮、PDF 源码排版）
│   ├── asako-office/       # Word 正文与 Excel 工作表、空白模板、旧格式导入、保存前回读校验
│   ├── asako-image/        # 图片解码、多级分辨率、动图、像素编辑与批量导出
│   ├── asako-update/       # 公开发行包、签名校验、差分重建与重启安装
│   ├── asako-plugin/       # 完全开放插件引擎（混合主题/脚本/钩子、全能力 Rhai 运行时、日志与协作取消）
│   └── asako-app/          # GPUI 原生桌面前端（多格式标签、双模式阅读编辑、文件菜单、字体搜索、平滑滚动与托盘）
├── plugins/                # 开箱即用示例 Mod（Markdown 摘录、抹茶宣纸主题）
├── scripts/                # PDFium、可选 Calibre 便携版安装脚本与图标生成脚本
├── docs/                   # 愿景、架构、设计规范与开放插件开发指南
├── 启动AsakoView.bat        # Windows 免编译一键启动脚本（支持拖入多格式文档）
└── CHANGELOG.md            # 版本更新日志
```

## 文档导航

- [更新日志（CHANGELOG）](CHANGELOG.md)
- [产品愿景与长期路线图](docs/VISION.md)
- [系统架构与核心性能设计](docs/ARCHITECTURE.md)
- [图片解码与大图性能](docs/IMAGE_ENGINE.md) · [图片编辑与批量导出](docs/IMAGE_EDIT.md)
- [电子书开篇试读、完整排版与实测](docs/EBOOK.md)
- [实时搜索与结果列表](docs/SEARCH.md) · [软件更新与发布](docs/UPDATE.md)
- [前端视觉与交互设计规范](docs/DESIGN_SYSTEM.md)
- [插件 / Mod 开放开发指南](docs/PLUGINS.md)
- [阅读器日常使用与内部实现说明](crates/asako-app/README.md)
