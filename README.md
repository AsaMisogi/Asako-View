<div align="center">
  <img src="assets/icon.svg" alt="AsakoView 图标" width="92" height="92" />
  <h1>AsakoView</h1>
  <p><strong>轻快、安静、顺手的 Windows 本地多格式阅读与编辑工作台</strong></p>
  <p>
    基于 <strong>Rust + GPUI + PDFium</strong> 原生构建，在同一个窗口里阅读与标注 PDF 和电子书、连看大图与动图、批量处理图片、编写 Markdown 和代码，以及轻编辑 Word 与 Excel。
  </p>
  <p>
    Windows x64 原生应用 ·
    作者：<strong>朝禊ASOGI</strong> ·
    <a href="https://space.bilibili.com/315312">B站空间</a> ·
    <a href="https://github.com/AsaMisogi/Asako-View">GitHub 仓库</a>
  </p>
</div>

<p align="center">
  <img src="docs/media/01-hero-split.png" alt="AsakoView 多栏对照主界面：左侧 PDF 标注阅读与右侧 Markdown 实时阅览笔记" width="100%" />
</p>

---

## 为什么选择 AsakoView？

- **一个窗口，装下日常阅读与轻编辑**：PDF、图片与动图、Markdown、纯文本、代码、JSON、Word、Excel、电子书与漫画统一在标签页里管理，不用在五六个软件之间来回切窗口。
- **原生轻快，大文件依然顺滑**：不内嵌浏览器内核，打开几百页 PDF 只按需渲染当前页；最高 **6400%** 无级放大看小字依然锐利，几千万像素大图只按可见区域切块显示。
- **自由分栏，边看边记**：把任意标签拖到正文左右边缘即可并排对照，可继续加栏、拖分隔线调宽或拆成独立窗口；也能按 `F10` 切到无边框模式悬浮贴边查看。
- **保护原件，安心写作与批注**：单张图片只导出副本，批量处理默认生成副本，覆盖原图需单独确认；纯文本、Office 与 PDF 原地保存前都会核对磁盘版本并采用临时文件安全替换；所有设置与标注独立存放，与程序本体彻底分离。
- **安静克制，高度可定制**：悬停标签页不弹冗余路径挡正文；内置四套温润主题、四套字体独立可搜，支持自定义主题包与开放脚本插件。

---

## 全功能一览

### 1. 多栏对照、跨窗合并与无边框窗口

把标签拖到**正文左边缘或右边缘**，看到放置提示后松手就能并排对照——左边看教材或文献、右边记 Markdown 笔记、再拖一张图到最右边当第三栏。点击或滚动哪一栏，工具栏和快捷键就操作哪一栏；拖动分隔线调宽，双击立刻恢复等宽。也可按 `Ctrl+\` 一键与相邻标签并排，或把标签向下拖出成独立窗口、拖回另一扇窗口的标签栏无重载合并。

<p align="center">
  <img src="docs/media/demo-split-dock.gif" alt="拖拽标签页到正文边缘自动形成双栏、拖动分隔线调宽并双击恢复等宽" width="90%" />
</p>

想把参考图或文档轻巧挂在屏幕一角？按 **`F10`** 进入**无边框纯内容窗口**——界面只留文档或图片本身，左键直接拖动整窗、滚轮围绕鼠标等比缩放，图片与 PDF 纸面自动贴边；按住 `Alt` 仍可滚动或操作正文，右键可单独开启**固定窗口位置**和**窗口置顶**，按 `Esc` 还原。另有 **`F11`** 纯净阅读模式和标题栏 **`Ctrl+Shift+B`** 一键收起/展开上下工具栏。

<p align="center">
  <img src="docs/media/15-borderless.png" alt="F10 无边框纯内容窗口及右键固定位置与窗口置顶菜单" width="92%" />
</p>

---

### 2. 书桌主页、文件树、实时搜索与效率工具

点击标签栏的 **`+`**（`Ctrl+T`）或按 `Alt+Home` 回到书桌主页：拖入任意文件或文件夹即可打开，直接点击卡片就能新建 **Markdown、纯文本、Word、Excel、CSV、JSON** 空白草稿（打开即写，第一次 `Ctrl+S` 再选保存位置），下方书架自动记录最近打开进度，并支持单条移除或一键清空记录（不删原文件）。

<p align="center">
  <img src="docs/media/02-home-welcome.png" alt="AsakoView 书桌主页：六种一键新建空白草稿卡片与最近阅读书架" width="96%" />
</p>

阅读任意文件时按 **`Ctrl+Shift+E`** 展开左侧**文件树**浏览整个项目目录（单击原位切换，`Ctrl+单击` 或点行尾 `+` 新开标签，未保存改动自动保留）。按 **`Ctrl+F`** 边读边找，停笔片刻自动检索并支持展开**结果列表**按上下文摘要直达定位；选中文字右键可在本机文档内查找，或主动点击「用 Bing 搜索所选文字 ↗」交由系统默认浏览器查词。详见 [文档内查找与选词搜索](docs/SEARCH.md)。

<p align="center">
  <img src="docs/media/12-tree-find.png" alt="左侧目录文件树与右侧文档内实时查找及结果列表同屏展示" width="96%" />
</p>

<details>
<summary><strong>展开查看：收藏夹、独立工作区与 Ctrl+K 命令面板</strong></summary>

<br />

点左上角的**叠层图标 ▾**，选「读书」就能回到上次的阅读窗口。第一次用时，点列表底部的 **管理工作区**，输入名称后点 **新建工作区**，再添加文件、文件夹，或点 **加入全部标签**。列表里的对勾表示当前窗口，圆点表示其他已打开的工作区。

- **切换与恢复**：普通窗口默认不记忆标签，工作区默认各自记忆。单独关闭一个工作区会保存它的标签，但不会在下次启动时主动打开它。按 `Ctrl+Q` 完全退出后，直接启动会恢复退出时仍开着且启用了记忆和自动加载的窗口。双击文件则只打开对应的窗口，并优先显示指定文件。
- **设置**：在工作区中打开设置，或在管理界面点 **偏好设置**。外观、字体、看图、阅读、双击关闭标签和启动选项可分开调整。**还原默认值**只重置当前范围；语言、自动分流、托盘等标有「全局」的选项在 **系统与数据 → 还原全局设置** 单独重置。
- **另存与导入**：在管理界面选中工作区，点 **另存为工作区文件…**，用 **导入工作区文件** 加回。文件（`.asakoworkspace`）包含路径、偏好和启用记忆时的文件标签，不含文档内容。导入同名工作区会自动编号。分享前请注意路径中可能包含个人信息。
- **收藏夹**：点星标或按 `Ctrl+D`，管理常用路径。旧版标记为工作区的收藏分组会复制成独立工作区，之后两边的增删互不影响。关闭 **系统与数据 → 自动在所属工作区打开文件** 后，双击文件将使用普通窗口，仍可从下拉列表进入工作区。

按 **`Ctrl+K`** 呼出**命令面板**，输入中英文关键词即可快速执行功能、切换主题、触发插件或新建 HTML / Python 等草稿：

<p align="center">
  <img src="docs/media/14-palette.png" alt="Ctrl+K 全局命令面板按关键词检索命令与快捷键" width="92%" />
</p>

</details>

---

### 3. PDF 纸面阅读、完整标注与提取文字

支持 **10% ～ 6400%** 鼠标锚点无级缩放与平滑阻尼滚动（兼容精确触控板直跟与双指捏合），无论快速翻阅几百页扫描教材还是放大单字细读都清晰跟手。

<p align="center">
  <img src="docs/media/demo-pdf-zoom.gif" alt="PDF 丝滑翻页与鼠标锚点无级缩放演示" width="90%" />
</p>

- **完整标注体系**：划词后可通过智能浮条或右键添加**四色高亮（琥珀金 / 青苔绿 / 晴空蓝 / 珊瑚粉）、下划线、删除线与便签批注**；按 **`P`** 切换**手绘墨迹**（四色 + 三档笔宽，扫描件同样可画），全程支持 `Ctrl+Z` / `Ctrl+Y` 撤销重做。
- **侧栏与双模导航轨**：左侧提供目录大纲、缩略图与标注列表；右侧可在紧凑滚动条与缩略图导航轨之间一键切换，橙色刻度标出搜索命中，彩色圆点标出标注页。
- **安全保存与文字提取**：平时标注自动保存在本机笔记库，不惊动原文件；按 `Ctrl+S` 安全写回原 PDF，`Ctrl+Shift+S` 另存带标注副本。按 `Ctrl+E` 可切到按页提取的只读纯文本视图，并支持一键导出 `.txt`（扫描件无文字层时不内置 OCR）。

<p align="center">
  <img src="docs/media/03-pdf-reading-annotate.png" alt="PDF 标注列表、四色高亮、下划线、删除线、手绘墨迹、便签与右侧缩略导航轨" width="96%" />
</p>

顶栏「页面布局」下拉菜单一站集合**单页 / 双页对开**（支持左 1 右 2 / 左 2 右 1）、**连续滚动 / 传统切页**、**无缝拼接**、**旋转**与各种适配方式；暗色主题下还可随时开启**夜间护眼纸面**，让白底黑字 PDF 在深夜柔和不刺眼。

<p align="center">
  <img src="docs/media/04-pdf-double-night.png" alt="PDF 曜石暗色主题下的夜间护眼纸面、双页对开与展开的页面布局下拉菜单" width="96%" />
</p>

---

### 4. 看图连翻、动图时间轴与批量编辑

拖入任意一张图片，即可在**同一标签页**顺滑浏览整个文件夹：支持按修改时间、名称、大小、类型排序及升降序，支持左右双页浏览、鼠标锚点缩放、放大后的**右上角缩略定位小窗**，以及在设置中独立定制看图翻页按键与滚轮组合。按 `Ctrl+C` 复制时自动智能处理——普通静图与动图复制原文件，PSD 与 ≥ 64 MiB 超大静图自动复制原分辨率合成图。详见 [看图、动图播放与格式支持](docs/IMAGE_ENGINE.md)。

<p align="center">
  <img src="docs/media/07-image-viewer.png" alt="图片浏览模式：多维排序栏、底部文件夹进度条与放大时右上角定位小窗" width="96%" />
</p>

打开多帧 **GIF、动画 WebP 或 APNG** 时，工具栏下方自动出现**动图时间轴**（显示帧数与时间，拖动精准定帧、按 `空格` 播放或暂停），与底部的文件夹切图进度条互不干扰；窗口最小化或隐藏至托盘时动图后台自动休眠省电。

<p align="center">
  <img src="docs/media/08-image-animation.png" alt="动图播放模式：顶部动图时间轴帧控与底部文件夹进度条清晰分离" width="96%" />
</p>

在 Windows 资源管理器中右键图片，选择 **通过AsakoView编辑** 或 **通过AsakoView批量编辑**。Windows 11 安装版启用扩展后默认在第一层显示两项。在 **设置 → 文件关联 → 图片右键菜单** 可改为 **收纳到子菜单**，也可同时移除两个入口。右键托盘图标也可以进入 **批量编辑图片…** 和 **设置**。

资源管理器的两个编辑命令和所有批量编辑入口都会打开**独立窗口**。同时打开原图或其他文件时，仍在看图或阅读窗口打开，不会打断编辑。

**单张编辑**：看图时按 `Ctrl+E` 默认在当前标签编辑。想保留原图对照，可在 **设置 → 系统与数据** 打开 **编辑当前图片时打开新窗口**。编辑器里可裁剪、旋转、翻转，添加画笔、箭头、马赛克、高斯模糊、文字与内边框，再导出 PNG、JPEG、WebP、TIFF 或 BMP 副本。

**批量编辑**：左侧勾选文件，按住 `Shift` 点击末行可连选。中间逐张检查裁剪效果，右侧选择原图文件夹或粘贴输出路径，设置前后缀与连续编号。开始前能看新文件名、成片与大小，处理时能看进度和逐项结果。默认不覆盖，选择 **直接覆盖原图** 后需再次确认。详见 [图片轻编辑与批量导出](docs/IMAGE_EDIT.md)。

<p align="center">
  <img src="docs/media/26-image-batch.png" alt="批量图片编辑：勾选文件、检查裁剪效果、设置输出和编号" width="96%" />
</p>

---

### 5. Markdown、纯文本与代码：实时阅览、源码高亮与 9 种编码

在 Markdown **实时阅览模式**下，点击任意标题、段落、表格或代码块即可**原位直接编辑**，无需切屏也无突兀编辑框，仅柔和显露当前块标记；支持直点勾选待办任务、上下方向键跨块漫游，以及按 **`Ctrl+E`** 随时与多行中文输入源码模式一键切换。

<p align="center">
  <img src="docs/media/demo-markdown-live.gif" alt="Markdown 实时阅览点击原位编辑、勾选待办任务与 Ctrl+E 源码模式切换演示" width="90%" />
</p>

完整呈现 H1–H6 层级、提示块（Callout）、表格、带语法高亮与一键复制的代码块、本地插图，以及右侧可切换的细滚动条 / 微缩导航；阅读时可按 `Ctrl+Alt+[` / `]` 实时调节 `0%–35%` 左右留白，源码模式支持 `Alt+Z` 自动换行，原地保存前自动核对磁盘版本防止覆盖外部编辑器的修改。

<p align="center">
  <img src="docs/media/05-markdown-dual.png" alt="Markdown 实时阅览模式与源码模式对照展示" width="96%" />
</p>

打开代码、JSON 或历史编码文本时，支持多语言语法高亮、JSON 自动美化与结构大纲；点击底栏编码胶囊即可在 **UTF-8 / UTF-8 BOM / UTF-16 LE·BE / GB18030·GBK / Big5 / Shift-JIS / EUC-KR / Windows-1252** 与 **LF / CRLF** 之间自由**以指定编码重开（秒修乱码）、原地转码保存或另存副本**。

<p align="center">
  <img src="docs/media/06-code-encoding.png" alt="代码与 JSON 语法高亮、右侧微缩导航及底部 9 种编码与换行符切换菜单" width="96%" />
</p>

---

### 6. 电子书开篇试读、漫画直通与 Office 轻编辑

- **电子书与漫画**：首次打开 EPUB、FB2、MOBI、AZW、AZW3 等电子书时，能提取正文的书先立刻呈现**开篇试读**，后台同时完成全本分页；常见 JPEG 漫画 **CBZ** 无需等待外部组件直接原画质排页。全本复用完整的缩放、双页、目录、搜索与标注，原书永不改动（`Ctrl+S` 存至本地阅读副本，`Ctrl+Shift+S` 另存独立带标注 PDF）。首次需要排版器时可直接点 **下载并安装**，完成后继续打开原书。也可以随时在 **设置 → 组件** 检查排版器、Windows 图像扩展和旧版 Office 文档转换支持。详见 [电子书与漫画阅读](docs/EBOOK.md)。

<p align="center">
  <img src="docs/media/22-components.png" alt="打开电子书时按需安装排版器" width="90%" />
</p>

<p align="center">
  <img src="docs/media/10-ebook-comic.png" alt="左侧 EPUB 电子书全本分页与目录，右侧 CBZ 漫画双页浏览" width="96%" />
</p>

- **Word 与 Excel 免装 Office 轻编辑**：无需安装 Microsoft Office，直接打开、修改并保存 `.docx` 正文与 `.xlsx` 多工作表（支持工作表切换、`Tab`/`Enter` 网格移动、多行多列粘贴，展示原始值与公式，保存时保留原包未改动部分并做冲突校验）。旧版 `.doc` / `.xls` 可在装有 Office 转换器时导入并另存为新版格式。*注：定位为快速查看与轻量文字/数据编辑，复杂版式排版与公式重算仍建议使用专业办公软件。*

<p align="center">
  <img src="docs/media/11-office-word-excel.png" alt="双栏同屏展示 Word 正文轻编辑与 Excel 多工作表及公式单元格" width="96%" />
</p>

---

### 7. 四套内置主题、双语字体搜索、插件与系统集成

内置 **宣纸（Paper）**、**护眼纸感（Sepia）**、**曜石暗色（Obsidian）**、**深夜 OLED（Midnight）** 四套温润主题，工具栏下拉菜单带三色预览点一键切换，护眼不刺眼：

<p align="center">
  <img src="docs/media/16-themes-4grid.png" alt="四套内置配色主题（宣纸、护眼纸感、曜石暗色、深夜 OLED）同文档实拍对比" width="96%" />
</p>

按 **`Ctrl+,`** 打开设置中心。界面默认跟随系统，也可在 **外观与字体** 即时切换简体中文、繁體中文、English、日本語。可分别为**界面默认、文档正文、文档标题、等宽源码**四个角色通过中英文别名搜索本机任意字体并实时预览，还可调整 `85%–140%` 全局界面字号与「减弱界面动效」：

<p align="center">
  <img src="docs/media/17-settings-fonts.png" alt="设置中心外观与字体页及界面语言选择" width="96%" />
</p>

<details>
<summary><strong>展开查看：插件与 Mod 管理、Windows 文件关联、软件更新与数据备份</strong></summary>

<br />

- **插件与自定义主题**（[插件指南](docs/PLUGINS.md)）：在 **设置 → 插件与 Mod → 插件市场** 选择「探索发现」，搜索 GitHub 上带 `asakoview-plugin` 主题的公开插件，或直接粘贴公开仓库地址。可离线阅读开发指南、试装两款示例。市场插件安装后默认停用，请检查来源再到本地列表启用。也支持把插件放入 `%APPDATA%\AsakoView\plugins\` 后重新扫描，支持零代码 `theme.toml` 主题包与 Rhai 开放脚本命令/钩子，并提供 Console 日志面板与 `--safe-mode` 安全启动参数（脚本插件具备本机权限，请仅安装信任来源）：
  <p align="center">
    <img src="docs/media/21-market.png" alt="插件市场：发现公开仓库和打开开发指南" width="92%" />
    <img src="docs/media/18-settings-plugins.png" alt="设置中心插件与 Mod 管理页：管理示例插件和主题" width="92%" />
  </p>

- **Windows 文件关联**：清晰展示当前默认应用，支持按「常用 13 项 / 分类 / 全部 321 种扩展名」向当前用户注册打开方式，注册后留在本页。需要改默认程序时才点「系统默认应用」，也可一键撤销注册（卸载便携版前建议先撤销注册）：
  <p align="center">
    <img src="docs/media/19-associations.png" alt="设置中心文件关联页：按分组勾选注册打开方式与查看当前系统默认应用" width="92%" />
  </p>

- **关于与客户端更新**（[更新与备份说明](docs/UPDATE.md)）：支持启动静默检查更新（可关闭，不自动下载替换）、选择「国内优先 / 仅国内镜像 / 仅 GitHub」下载源、签名增量更新与失败回滚；个人设置、标注与插件支持一键导出/导入 `.asakoviewbak` 备份（兼容旧 `.asakobak`）：
  <p align="center">
    <img src="docs/media/20-about-update.png" alt="设置中心关于页：版本信息、检查更新与国内优先/镜像/GitHub 下载线路设置" width="88%" />
  </p>

</details>

---

## 支持格式速览

AsakoView 共可识别 **321 个扩展名**（及 `README`、`Makefile`、`Dockerfile` 等 37 种常见无后缀文件名），按日常用途分为 8 类：

| 类别 | 常见格式 | 说明 |
| :--- | :--- | :--- |
| **PDF** | `.pdf` | 内置 PDFium 引擎，支持缩放、双页、搜索、完整标注与写回 |
| **内置图像与动图** | `.png` `.apng` `.jpg` `.jpeg` `.webp` `.gif` `.bmp` `.tif` `.tiff` `.ico` `.psd` `.tga` `.qoi` `.pnm` `.dds` `.hdr` `.svgz` 等 | 开箱即用；PSD 读取标准 8 位兼容合成图；`.svg` 默认源码编辑并支持一键预览图片 |
| **系统解码图像** | `.heic` `.heif` `.avif` `.jxl` `.jp2` `.jxr` 及相机 RAW（`.dng` `.arw` `.cr2` `.cr3` `.nef` `.orf` `.raf` `.rw2` 等） | 依赖 Windows 本机已安装的图像解码扩展，建议先试开样片再关联 |
| **电子书与漫画** | `.cbz` `.epub` `.mobi` `.azw` `.azw3` `.fb2` `.cbr` `.cb7` `.djvu` `.chm` `.rtf` `.odt` 等 | 普通 JPEG 漫画 `.cbz` 直接排页；其余流式书与复杂格式依赖可选的本机 Calibre 排版 |
| **Markdown** | `.md` `.mdx` `.markdown` 等 | 实时阅览原位编辑 + 源码双模式 |
| **Word / Excel** | `.docx` `.xlsx`（以及经本机 Office 转换器导入的 `.doc` `.xls`） | 免装 Office 轻量读写正文与工作表；保留原包其余部件 |
| **纯文本** | `.txt` `.log` `.csv` `.tsv` `.srt` `.ass` `.lrc` `.tex` `.diff` 等 | 支持 9 种编码切换、换行符管理与大文件流畅浏览 |
| **代码与配置** | `.rs` `.py` `.js` `.ts` `.c` `.cpp` `.go` `.java` `.html` `.css` `.json` `.toml` `.yaml` `.xml` `.sql` `.sh` `.ps1` 等 | 语法高亮、JSON 美化与文档符号大纲 |

---

## 快速上手（Windows x64）

### 普通用户直接使用
在 [Releases](https://github.com/AsaMisogi/Asako-View/releases) 选择一种：

- **安装版（推荐）**：运行 `AsakoView-vX.Y.Z-Setup-x64.exe`。默认安装到 `C:\Program Files\AsakoView`（系统盘的 64 位程序目录），按 Windows 提示确认管理员权限。可以勾选**桌面快捷方式**、**开机自启动**和要注册的格式。自启动只对当前用户生效，也可在「设置 → 系统与数据」调整是否最小化到托盘。日后可从 Windows「已安装的应用」卸载。注册指加入候选打开方式，切换其他应用的默认格式仍由 Windows 请你确认。
- **便携版**：将 `AsakoView-vX.Y.Z-win64.zip` 完整解压到可写文件夹，双击 **`asako-view.exe`**。两个版本共用当前 Windows 用户的配置，无需来回导入。

<p align="center">
  <img src="docs/media/25-setup-welcome.png" alt="AsakoView 安装向导欢迎页" width="48%" />
  <img src="docs/media/24-setup.png" alt="选择桌面快捷方式、开机自启动和文件格式" width="48%" />
</p>

> **关于可选组件与隐私的坦诚说明**
> - **电子书排版（可选）**：仅在打开 EPUB / MOBI / AZW3 等流式电子书或复杂漫画时需要本机 Calibre；不看这类电子书则无需安装。安装方法见 [电子书与漫画阅读](docs/EBOOK.md)。
> - **数据与联网**：所有文档阅读、标注与编辑都在本机完成，个人数据存放在 `%APPDATA%\AsakoView\`。软件默认在启动 5 秒后检查一次新版本（可在「设置 → 关于」关闭，绝不自动下载安装）；插件发现、仓库识别、下载组件或插件、Bing 选词搜索和外链都由你主动触发。市场筛选在本地完成，不上传你的书籍或搜索词。
> - **卸载便携版前**：若曾注册过文件关联，请先在「设置 → 文件关联」把格式切换给其他应用并点击「撤销注册」，再删除程序文件夹。

### 常用快捷键速查

| 快捷键 / 操作 | 作用 |
| :--- | :--- |
| `Ctrl + \` / 拖标签到正文边缘 | 并排对照 / 插入多栏（再按 `Ctrl+\` 返回单栏） |
| `F10` / `Esc` | 切换无边框纯内容窗口 / 关闭浮层或退出无边框 |
| `F11` / `Ctrl + Shift + B` | 纯净阅读模式 / 一键收起或展开上下工具栏 |
| `Ctrl + E` | 切换「阅览 / 源码（或提取文字）」；看图时进入图片编辑与导出 |
| `Ctrl + O` / `Ctrl + Shift + O` | 打开文件 / 在新独立窗口打开 |
| `Ctrl + N` / `Ctrl + T` / `Alt + Home` | 新建 Markdown 草稿 / 新建主页标签 / 临时切回主页 |
| `Ctrl + Shift + E` / `Ctrl + D` | 展开或关闭左侧文件树 / 打开收藏夹 |
| `Ctrl + F` / `F3` / `Shift + F3` | 实时查找 / 下一处 / 上一处 |
| `Ctrl + G` | PDF 跳页或按图片序号直达 |
| `Ctrl + S` / `Ctrl + Shift + S` | 保存文档或标注 / 另存为 |
| `Ctrl + Z` / `Ctrl + Y` | 撤销 / 重做（文本编辑、PDF 标注、图片编辑均支持） |
| `滚轮` / `Ctrl + 滚轮` | 文档滚动与缩放（看图时默认滚轮缩放、`Ctrl+滚轮` 切图，设置中可自由定制） |
| `Ctrl + =` / `-` / `0` / `1` / `2` | 放大 / 缩小 / 100% 原尺寸 / 适宽 / 适页 |
| `Ctrl + Alt + =` / `-` / `0` | 调整文本阅读字号 / 重置字号 |
| `Ctrl + Alt + [` / `]` / `Alt + Z` | 调节文本左右留白 / 切换源码自动换行 |
| `V` / `H` / `P` | PDF 划词模式 / 抓手平移 / 手绘墨迹 |
| `Ctrl + K` / `Ctrl + ,` / `Ctrl + Q` | 命令面板 / 打开设置中心 / 完整退出程序 |

<details>
<summary><strong>给开发者：从源码编译与启动</strong></summary>

<br />

需要 Windows x64 与 Rust 工具链（见 `rust-toolchain.toml`）：

```powershell
# 1. 首次拉取预编译非 V8 版 pdfium.dll 到 runtime/pdfium.dll
.\scripts\fetch-pdfium.ps1

# 可选：安装便携版 Calibre（仅阅读流式电子书时需要，已有系统版可跳过）
.\scripts\fetch-calibre.ps1

# 2. 编译 Release 版本
cargo build --release -p asakoview-app

# 3. 启动（支持传入一个或多个文件路径，支持 --minimized 和 --safe-mode）
.\target\release\asako-view.exe
```

编译完成后，也可以直接双击根目录的 [启动AsakoView.bat](启动AsakoView.bat) 或将文档拖到脚本上快速打开。

</details>

---

## 文档导航

- **使用指南**：
  [看图、动图与格式支持](docs/IMAGE_ENGINE.md) ·
  [图片轻编辑与批量导出](docs/IMAGE_EDIT.md) ·
  [电子书与漫画阅读](docs/EBOOK.md) ·
  [文档内查找与选词搜索](docs/SEARCH.md) ·
  [软件更新、备份与旧版迁移](docs/UPDATE.md)
- **扩展与设计**：
  [插件与自定义主题指南](docs/PLUGINS.md) ·
  [示例插件目录](plugins/README.md) ·
  [视觉外观与交互设计](docs/DESIGN_SYSTEM.md)
- **架构与变更**：
  [项目架构与技术说明](docs/ARCHITECTURE.md) ·
  [更新日志（CHANGELOG）](CHANGELOG.md)
