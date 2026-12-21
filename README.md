<div align="center">
  <img src="assets/icon.svg" alt="AsakoView Logo" width="96" height="96" />
  <h1>AsakoView</h1>
  <p><strong>极速、丝滑、现代化的本地原生阅读器</strong></p>
  <p>
    起步于超越 Xodo 体验的原生 PDF 阅读引擎，以 <strong>Rust + GPUI + PDFium</strong> 打造，完全本地运行、零内嵌浏览器，迈向统一的全能本地文档工作台。
  </p>
</div>

---

## 为什么做 AsakoView？

市面上的 PDF 阅读器常常陷入两难：浏览器内置阅读器缩放僵硬、翻页割裂；传统桌面 PDF 套件（如 Xodo 等）虽然缩放丝滑，却越来越商业化、臃肿且冷启动缓慢。

**AsakoView** 的目标很克制，也很明确——把六大标杆的精华以纯原生方式融为一体（详见 [产品愿景与路线图](docs/VISION.md)）：

- **Honeyview 级别的冷启动速度与克制感**：秒开窗口、不预解析整本大书、约 18.5 MiB 单原生二进制。
- **Xodo 级别的自由缩放与无缝滚动**：**10% ～ 6400%** 焦点锚定无级缩放（哪怕把单个汉字放大到占满整个屏幕依然锐利无锯齿、零掉帧），支持 0px 无缝拼接与跟手平移。
- **Zed 级别的原生 GPU 现代界面**：基于 Rust + GPUI 原生 DirectX/DirectWrite 渲染，解除框架默认 30/60 帧节流，跟随 144Hz / 160Hz+ 高刷显示器原生 VSync 丝滑运行。
- **Mod 式插件生态**：放入 `plugins/` 目录即可像打 Mod 一样扩展新命令、划词动作与自定义配色主题。
- **面向未来的统一抽象**：底层通过 `asako-core` 统一文档接口解耦具体格式，为后续 Markdown / 图片 / 电子书 / 批处理转换模块留出清晰演进路径。

---

## 核心特性（v0.1.0 — PDF 核心阅读器）

### 极致阅读性能与高刷体验
- **双层 LOD 瓦片金字塔渲染**：Base 层（长边 1440px）秒出兜底 + 高倍率下 512×512 物理像素局部裁剪瓦片按需叠加，16px 跨缝抗锯齿余量修正，四向旋转零拼缝。
- **10% ～ 6400% 光标锚定自由缩放**：96ms 解析指数阻尼平滑过渡，缩放与滚轮滚动按真实时间增量（`dt`）驱动，自动跟随 60Hz / 120Hz / 144Hz / 160Hz / 240Hz 显示器原生刷新率。
- **严格显存预算管理**：全局跨窗共享纹理 LRU 缓存（默认 256 MiB，可调），淘汰或关闭文档时显式调用 `drop_image` 释放 GPU 图集，长时间翻阅 200 MB 扫描教材不泄漏。
- **无缝拼接与多种阅读辅助**：一键切换 0px 无缝拼接 / 卡片分页间距、四向旋转、目录大纲、虚拟化按需缩略图、全文检索高亮跳转（`Ctrl+F`）。

### 现代美学与多窗口工作流
- **四套精选内置主题 + 夜间纸面护眼滤镜**：`Asako Paper`（暖宣纸亮色）、`Asako Sepia`（护眼纸感）、`Asako Obsidian`（曜石暗色）、`Asako Midnight`（深夜 OLED），暗色下支持一键开启柔和护眼反色。
- **无边框融合多标签栏 & 拖出独立窗口**：支持标签页水平拖拽排序、中键关闭，以及**向下拖出标签栏直接拆分为独立原生窗口**（原样继承页码、缩放、旋转与纹理缓存，零重新加载！）。
- **可自定义默认打开方式**：设置中心随时切换默认「标签页内打开」或「新窗口独立打开」，随时可用 `Ctrl+Shift+O` 临时独立打开。
- **智能悬浮底栏与沉浸模式**：顶部工具栏与底部悬浮阅读 HUD 独立显隐，底栏闲置自动淡出、鼠标靠近下沿优雅唤醒，支持 `F11` 纯净模式。
- **精细化启动页、断点续读与系统托盘**：支持主页显示最近文件、保留退出前打开的会话、自动恢复上次浏览文件并精确回到上次阅读位置（页码 + 页内偏移 + 缩放 + 旋转）；支持开机自启（含 `--minimized` 静默驻留）与最小化/关闭到右下角系统托盘。

### 划词复制、完整标注与安全写回
- **连续整行划词与悬浮操作条**：高精度合并行带选区、`Ctrl+C` 复制、松手弹出悬浮快捷条。
- **五类完整标注工具**：四色柔和荧光高亮、下划线、删除线、手绘自由墨迹（`P` 键切换，四色三档笔宽）、便签批注，支持 `Ctrl+Z` / `Ctrl+Y` 撤销重做与侧边栏标注列表定位管理。
- **非破坏性本地保护 + 原子安全写回 PDF**：日常标注自动原子保存到 `%APPDATA%\AsakoView\annotations.toml` 不改动原书；按 `Ctrl+S` 原子安全写回当前 PDF（同目录暂存 → PDFium 重开校验 → 原子替换，并保留原书既有外来标注），按 `Ctrl+Shift+S` 导出带标注副本。

### 插件 / Mod 体系（V1）
- **开箱即用双目录自动扫描**：同时扫描程序目录 `plugins/` 与 `%APPDATA%\AsakoView\plugins/`。
- **零代码主题包 Mod（`theme.toml`）**：随库附带 [抹茶宣纸 Matcha Paper](plugins/matcha-paper-theme/) 主题 Mod。
- **Rhai 安全脚本运行时（`main.rhai`）**：沙箱限步执行，支持注册命令面板、工具栏与划词悬浮栏动作；随库附带 [Markdown 摘录与字数统计](plugins/markdown-quote/) Mod。
- **可视化 Mod 管理器**：设置 → 插件与 Mod 内一键开关、热重载生效、直达插件文件夹。

---

## 真实书籍性能实测（Windows 11 / Release）

使用真实日常学习书库（从 1.7 MB 小册子到 187 MB 扫描全彩教材）测试结果：

| 测试样书 | 体积 | 页数 / 目录 | 打开读取元数据 | 首屏 Base 渲染 | 6400% 单瓦片（冷页 / 热页） |
| :--- | ---: | ---: | ---: | ---: | ---: |
| 扫描全彩教材（管理学） | 187.0 MB | 379 / 0 | **3.84 ms** | **24.91 ms** | **9.39 ms / 0.55 ms** |
| 文本层大部头（世界戏剧史） | 43.4 MB | 521 / 31 | **8.98 ms** | **12.00 ms** | **6.92 ms / 0.44 ms** |
| 轻量文本书（剧本结构论） | 1.7 MB | 143 / 53 | **2.05 ms** | **3.88 ms** | **1.37 ms / 0.36 ms** |

- 隐藏窗口加载 187 MB 教材至首个可读场景：**~52–61 ms**
- 43.4 MB 文本书原子写回原生 PDF 副本：**~252–436 ms**
- Release 单可执行文件体积：**~18.5 MiB**（另配约 7.5 MiB 非 V8 轻量 `pdfium.dll`）

---

## 快速开始（Windows）

### 方式一：免编译直接运行（已构建好 Release 后）
直接双击项目根目录的 **[启动AsakoView.bat](启动AsakoView.bat)** 即可秒开，也可以直接将一个或多个 PDF 文件拖拽到该脚本图标上打开。

### 方式二：从源码编译构建

#### 前置环境
- **Rust 1.100.1**（仓库根目录 `rust-toolchain.toml` 自动固定，不影响系统全局默认工具链）
- **Visual Studio 2022 C++ 生成工具** 与 **Windows 10/11 SDK**

#### 拉取 PDFium 与编译
```powershell
# 1. 下载官方预编译轻量版 pdfium.dll 到 runtime/pdfium.dll（约 7.5 MiB，首次执行）
.\scripts\fetch-pdfium.ps1

# 2. 编译 Release 版本（内嵌多分辨率应用图标与版本信息）
cargo build --release -p asako-app

# 3. 直接启动（或双击 根目录的 启动AsakoView.bat）
.\target\release\asako-app.exe

# 也支持传入 PDF 路径或以静默托盘模式启动
.\target\release\asako-app.exe "D:\Books\example.pdf"
.\target\release\asako-app.exe --minimized
```

#### 运行测试与检查（全程静默无弹窗）
```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
.\target\release\asako-app.exe --smoke
```

---

## 常用快捷键一览

| 快捷键 / 操作 | 功能说明 |
| :--- | :--- |
| `滚轮` / `Ctrl + 滚轮` | 丝滑上下滚动 / 光标焦点自由缩放（设置中可一键互换） |
| `Shift + 滚轮` | 水平平滑滚动 |
| `H` / `空格+左键` / `中键拖动` | 抓手模式平移画布（`V` 切回划词模式） |
| `P` | 切换手绘墨迹模式 |
| `Ctrl + O` / `Ctrl + Shift + O` | 按默认方式打开 PDF / 强制在新独立窗口打开 PDF |
| `Ctrl + W` / `中键标签` / `Ctrl + Tab` | 关闭标签 / 切换标签（向下拖出标签栏拆为独立窗口） |
| `Ctrl + F` / `Enter` / `Shift + Enter` | 全文搜索 / 下一个命中 / 上一个命中 |
| `Ctrl + G` | 快速输入页码跳转 |
| `Ctrl + 0` / `Ctrl + 1` / `Ctrl + 2` | 实际大小 100% / 适配宽度 / 适配整页 |
| `Ctrl + S` / `Ctrl + Shift + S` | 原子安全写回当前 PDF / 另存为带标注副本 |
| `Ctrl + Z` / `Ctrl + Y` | 撤销 / 重做标注 |
| `Ctrl + K` | 打开 Zed 风格命令面板（含插件命令） |
| `Ctrl + ,` | 打开设置中心（外观与阅读 / 启动与系统 / 插件与 Mod） |
| `F11` / `Ctrl + Shift + F` | 切换纯净阅读模式 |
| `Ctrl + Q` | 保存会话并彻底退出应用（含托盘驻留模式） |

---

## 项目结构

```text
Asako-View/
├── assets/                 # 品牌矢量图标与多分辨率 icon.ico
├── crates/
│   ├── asako-core/         # 格式无关核心抽象（布局、LOD 瓦片调度、LRU 预算、标注、配置）
│   ├── asako-pdf/          # PDFium 后端（后台优先级队列、16px 抗锯齿瓦片、划词检索、原子写回）
│   ├── asako-plugin/       # Mod / 插件引擎（双目录扫描、Rhai 安全沙箱、主题包解析）
│   └── asako-app/          # GPUI 原生桌面前端（无边框多标签、高刷画布、托盘、自启、悬浮 HUD）
├── plugins/                # 开箱即用示例 Mod（Markdown 摘录、抹茶宣纸主题）
├── scripts/                # pdfium.dll 拉取脚本与图标生成脚本
├── docs/                   # 愿景、架构、设计规范与插件开发指南
├── 启动AsakoView.bat        # Windows 免编译一键启动脚本（支持拖入 PDF）
└── CHANGELOG.md            # 版本更新日志
```

## 文档导航

- [更新日志（CHANGELOG）](CHANGELOG.md)
- [产品愿景与长期路线图](docs/VISION.md)
- [系统架构与核心性能设计](docs/ARCHITECTURE.md)
- [前端视觉与交互设计规范](docs/DESIGN_SYSTEM.md)
- [插件 / Mod 开发指南](docs/PLUGINS.md)
- [阅读器日常使用与内部实现说明](crates/asako-app/README.md)
