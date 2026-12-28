---
title: AsakoView v1.7.0 Markdown 渲染与交互全功能验收样例
author: AsakoView Team
version: 1.7.0
tags:
  - Markdown
  - LaTeX
  - Mermaid
  - Footnotes
---

<!-- 这是一段 HTML 注释：阅读模式下会自动隐藏，切到源码模式（Ctrl+E）或全文搜索时可查看 -->

[asako-logo]: ../assets/icon-small.png "AsakoView 图标"
[asako-repo]: https://github.com/AsaMisogi/Asako-View "AsakoView GitHub 仓库"

# AsakoView v1.7.0 Markdown 全面渲染测试文档

欢迎直接用 **AsakoView v1.7.0** 打开本文档[^intro]！本文档覆盖了本次全新支持与深度修复的所有 Markdown 语法、离线公式、离线图表、图片缩放、长代码折叠、HTML 容错及编辑辅助能力，纯离线开箱即可逐项验收[^guide]。

> [!TIP]
> **建议这样测试本文档**：
> 1. 选择 Paper、Sepia、Obsidian 或 Midnight，再切换浅色与深色。打开 **设置 → 外观与字体 → 新建自定义主题**，预览强调色变化，观察公式、Mermaid、表格与提示块如何跟随；
> 2. 按 `Ctrl+E` 在「阅读模式」与「源码模式」间切换，体验 Markdown 快捷编辑格式栏与 8×10 网格与自定义行列插表；
> 3. 纯浏览、展开/折叠代码块、拖动调整图片大小或切换主题时，顶部标签不会出现未保存圆点（完全非破坏性，绝不改写原文件）。

---

## 快速目录锚点测试

点击下方目录链接测试中文标题锚点与同名标题自动去重跳转（松手才触发，划词选字不会被抢占）：

- [1. 脚注引用与精准返回](#1-脚注引用与精准返回)
- [2. LaTeX 数学公式（行内与块级）](#2-latex-数学公式行内与块级)
- [3. Mermaid 离线矢量图表](#3-mermaid-离线矢量图表)
- [4. HTML 容错、可折叠 Details 与文本样式](#4-html-容错可折叠-details-与文本样式)
- [5. GFM 宽表格对齐、局部横滚与单元格内联](#5-gfm-宽表格对齐局部横滚与单元格内联)
- [6. 图片、动图 GIF、链接套图与可视化拖柄缩放](#6-图片动图-gif链接套图与可视化拖柄缩放)
- [7. 长代码块优雅折叠与短代码块直出](#7-长代码块优雅折叠与短代码块直出)
- [8. 五类 GitHub 提示块与中文同名标题去重](#8-五类-github-提示块与中文同名标题去重)
  - [跳到第一个「同名测试章节」](#同名测试章节)
  - [跳到第二个「同名测试章节」](#同名测试章节-1)
- [9. 相对文档跳转测试：打开项目 ARCHITECTURE.md](./ARCHITECTURE.md)

---

## 1. 脚注引用与精准返回

1. **按首次引用顺序自动编号**：前面已经引用了 `[^intro]` 与 `[^guide]`，现在我们再次引用第一次出现过的同一个脚注[^intro]，然后引入新的命名脚注[^multi-para]。
2. **点击跳转 + 精准返回**：
   - 鼠标悬停时上标变色，不弹出预览；
   - 点击上标会平滑滚动到文末对应定义并短暂高亮；
   - 点击文末定义旁的 `↩`，会**精准返回你刚刚点击的那一次引用**（而不是盲目跳回第一处！），旁边还列有多次引用分项入口。
3. **安全边界验证（不误跳、不改写源码）**：
   - 未定义脚注引用保持原样不伪造跳转：[^undefined-note]
   - 全角中文方括号保持原样不擅自替换：【^1】
   - 行内代码中的脚注语法受保护：`[^intro]`
   - 反斜杠转义受保护：\[^intro]

---

## 2. LaTeX 数学公式（行内与块级）

### 2.1 行内公式与真基线混排

使用 `$...$` 和 `\(...\)` 两种定界符，公式与前后中英文文字共享同一条视觉基线，不裁切上下标：

- 二次方程求根公式：$x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}$，以及欧拉恒等式 \(e^{i\pi} + 1 = 0\)。
- 带根次、上下标与希腊字母：\(\sqrt[n]{x_i^2 + \alpha_i \beta_j}\)，以及支持中文文本的公式：$v = \frac{\text{路程}}{\text{时间}}$ 与局部自定义颜色：$x + {\color{red}y} = z$。

### 2.2 块级展示式（矩阵、对齐、分情况、积分求和）

支持 `$$...$$` 与 `\[...\]` 两种块级写法，点击任意公式可进入共用放大查看器，支持复制原始 LaTeX 代码：

$$
\begin{aligned}
S_n &= \sum_{i=1}^{n} i = \frac{n(n+1)}{2} \\
I &= \int_0^1 \sqrt{x}\,dx = \frac{2}{3}
\end{aligned}
$$

\[
A = \begin{pmatrix} 1 & 2 & 3 \\ 4 & 5 & 6 \\ 7 & 8 & 9 \end{pmatrix},
\qquad
f(x) = \begin{cases}
x^2 + 1, & x \ge 0 \\
-x, & x < 0
\end{cases}
\]

### 2.3 货币保护与错误公式优雅回退

- 普通价格与货币绝不误判成公式：一本书售价 \$9，预算在 $5 到 $10 之间；代码中的美元符 `$HOME` 与 `$x_i$` 也原样保护。
- 语法错误的公式会体面展示原式和错误原因，绝不吞掉后面的正常段落：

$$\frac{1}{$$

> 上方故意写了一个不完整的公式，可以看到它被优雅降级展示，而本行正常正文完全不受影响。

---

## 3. Mermaid 离线矢量图表

图表由随程序压缩内置的 **Mermaid.js** 在本地排版。首次使用时会启动独立隐藏的系统 WebView2；它没有扩展权限，也不访问网络。静态 SVG 校验后由 resvg 与 GPUI 绘制，颜色跟随当前主题。点击任意图表可打开放大查看器，顶部可切换「源码 / 预览」或一键复制源码。

### 3.1 流程图（Flowchart）

```mermaid
flowchart LR
  A[打开 Markdown 文档] --> B{包含公式或图表？}
  B -->|否| C[零媒体初始化 · 极速直出]
  B -->|是| D[按需后台离线排版]
  D --> E[RaTeX 公式 / Mermaid.js 图表]
  E --> F[安全光栅化与 GPU 缓存]
  F --> G[GPUI 原生流畅渲染]
```

### 3.2 时序图（Sequence Diagram）

```mermaid
sequenceDiagram
  autonumber
  participant U as 用户
  participant UI as GPUI 视图
  participant Q as 离线渲染队列
  U->>UI: 滚动至 Mermaid 图表
  UI->>Q: 提交按需渲染任务（去重）
  participant M as 离线 Mermaid.js
  Q->>M: 发送源码和当前配色
  M-->>Q: 返回静态 SVG
  Q-->>UI: 校验后渲染到当前倍率
  UI-->>U: 原生无缝呈现（支持点击放大）
```

### 3.3 状态图与类图（State & Class）

```mermaid
stateDiagram-v2
  [*] --> 阅读模式
  阅读模式 --> 源码模式: Ctrl+E
  源码模式 --> 阅读模式: Ctrl+E
  阅读模式 --> 大图查看器: 点击图片 / 图表 / 公式
  大图查看器 --> 阅读模式: Esc 返回原位
```

```mermaid
classDiagram
  class MarkdownDoc {
    +blocks: Vec~Block~
    +notes: NoteIndex
    +anchors: AnchorIndex
    +parse(source)
  }
  class MediaCache {
    +svg_budget: 8MiB
    +gpu_budget: 32MiB
    +render_math()
    +render_mermaid()
  }
  MarkdownDoc --> MediaCache : 按需请求
```

### 3.4 饼图、思维导图与甘特图（Pie / Mindmap / Gantt）

```mermaid
pie showData
  title AsakoView 核心场景分布
  "PDF 与电子书" : 35
  "漫画与超大图浏览" : 30
  "Markdown 与代码阅读" : 25
  "扩展与 3D/CAD 查看" : 10
```

```mermaid
mindmap
  root((AsakoView v1.7))
    标签体验
      浏览器自适应宽度
      Edge 垂直标签页
      智能自动分组
    看图手感
      零留白贴边
      零模糊快拖
      跟手滚轮
    Markdown 升级
      脚注往返
      RaTeX 公式
      Mermaid.js 图表
```

```mermaid
gantt
  title 阅读器验收计划（示例）
  dateFormat YYYY-MM-DD
  section 底层架构
  Prefab工作区继承与扩展接口 :done, a1, 2026-12-24, 1d
  section 核心体验
  看图与悬停工作台升级 :done, b1, after a1, 1d
  自适应与垂直标签分组 :done, d1, after b1, 1d
  Markdown 全特性打通 :active, e1, after d1, 1d
```

### 3.5 用流程图对照五类双视图

```mermaid
flowchart LR
  A[共享文本] --> B[HTML 网页]
  A --> C[SVG 画布]
  A --> D[CSV 与 TSV 表格]
  A --> E[CSS 色板与变量]
  A --> F[JSON 与 XML 结构树]
```

试着在另一个标签打开 [SVG 图标](../assets/icon.svg)，用 `Ctrl+E` 在图形与源码之间切换，再回来检查本文。切换不应产生未保存标记。此示例使用正常阅读入口，开发用的 `smoke` 功能只在测试构建中启用。

### 3.6 错误 Mermaid 诊断回退测试

```mermaid
flowchart LR
  A[故意写错语法 --> --> ???
```

---

## 4. HTML 容错、可折叠 Details 与文本样式

### 4.1 可交互 `<details>` / `<summary>`（绝不吞掉同块或后续正文）

<details><summary>点击展开：同块内联正文测试（默认收起）</summary>这段文字与 summary 位于同一个 HTML 块中，修复后能够完整呈现且可自由折叠展开，还支持 **加粗** 与 `行内代码`。</details>

<details open>
<summary>默认展开的跨块 Details（包含列表、公式与引用）</summary>

展开区域里可以嵌套标准 Markdown 块级元素：

- 支持嵌套列表与任务项：
  - [x] 修复同块正文被吞的问题
  - [x] 修复 `Ctrl+F` 搜索命中折叠内容时自动展开
- 内部行内公式：$\sum_{k=1}^{m} k^2$

</details>

### 4.2 常见内联 HTML 标签与对齐

- 快捷键按键样式：按 <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>,</kbd> 切换垂直标签页，按 <kbd>Ctrl</kbd> + <kbd>E</kbd> 切换源码模式。
- 上下标、下划线与高亮：水的化学式是 H<sub>2</sub>O，平方是 2<sup>10</sup> = 1024；支持 <u>下划线</u>、<mark>HTML 高亮</mark> 与 ==Markdown 双等号高亮== 以及 ~~删除线~~。
- 硬换行标签：第一行内容<br>使用 `<br>` 强制换行后的第二行。

<div align="center">
  <strong>这是一段通过 <code>&lt;div align="center"&gt;</code> 居中排版的提示文字</strong>
</div>

---

## 5. GFM 宽表格对齐、局部横滚与单元格内联

下方宽表格包含 **左对齐 / 居中对齐 / 右对齐**、单元格折行、行内公式、脚注引用[^guide]、转义管道符 `\|` 与较宽列数（窄窗口下可直接横向滚动查看，不再粗暴挤扁裁切）：

| 模块名称 | 对齐测试（居中） | 目标延迟（右对齐） | 单元格内联公式与符号 | 关键特性说明与长文本折行验证 | 状态 | 备注 |
| :--- | :---: | ---: | :---: | :--- | :---: | :--- |
| 脚注引擎 | 居中对齐 | `0.1 ms` | `[^id]` \| 转义管道 | 按首次引用自动编号，支持多处引用精准返回原位[^intro] | ✅ 完成 | UniCase 匹配 |
| 公式引擎 | 居中对齐 | `0.5 ms` | $\frac{a+b}{c}$ | 纯 Rust `RaTeX` 离线渲染，共享文字基线，支持中文 | ✅ 完成 | 零 WebView2 |
| 图表引擎 | 居中对齐 | 按需 | `mermaid` | 内置 Mermaid.js 离线排版，随昼夜色板更新 | ✅ 完成 | 点击可放大 |
| 代码折叠 | 居中对齐 | `1.5 ms` | `min(8行, 38%)` | 短块直出，长块预览折叠，展开吸顶，搜索自动展开 | ✅ 完成 | 默认不抢纵轮 |

---

## 6. 图片、动图 GIF、链接套图与可视化拖柄缩放

> [!NOTE]
> **请亲手试试图片交互**：
> - 默认情况下，大图高度会优雅限制在当前阅读区高度的 **38%** 内，不会霸占整屏（可在「设置 → 阅读与编辑 → 限制 Markdown 图片预览高度（38%）」随时关闭）；
> - 鼠标悬停在下方任意大图上，**拖动底角的小手柄**即可实时等比缩放并显示尺寸，右键图片可调整对齐方式、按栏宽缩放或重置；
> - 点击普通图片可打开共用**大图查看器**（含可视化缩放滑杆、指针中心滚轮缩放、拖拽平移、`Esc` 返回原位）。

### 6.1 本地静态图（测试 38% 限高、底角拖柄缩放与大图查看器）

![AsakoView 纸面阅读效果](./media/03-pdf-reading-annotate.png "悬停拖动右下角可等比缩放，点击打开大图查看器")

### 6.2 本地动图 GIF（验证流式逐帧播放，减弱动效时自动静帧）

![Markdown 实时体验动图](./media/demo-markdown-live.gif "本地 GIF 动图播放测试")

### 6.3 行内图片、引用式图片、本地 SVG 与链接套图

- 行内小图标 ![小图标](../assets/icon-small.png) 与文字自然同行混排，引用式图片 ![引用图标][asako-logo] 正常显示（文首的 `[asako-logo]: ...` 定义已在阅读态清爽隐藏）。
- 本地矢量 SVG（支持引用本地或网络子图）：

<img src="../assets/icon.svg" alt="AsakoView 矢量图标" width="72" height="72" />

- 链接套图（单击放大，Ctrl + 单击打开链接）：

[![点击访问 AsakoView 仓库](../assets/icon-small.png "点击打开仓库链接")][asako-repo]

---

## 7. 长代码块优雅折叠与短代码块直出

### 7.1 短代码块（≤ 8 行，不显示多余折叠箭头）

```rust
fn greet(name: &str) -> String {
    format!("你好，{name}！欢迎体验 AsakoView v1.7.0")
}
```

### 7.2 长代码块（> 8 行，自动折叠预览 + 顶/底开合 + 展开吸顶 + 完整复制）

```rust title="长代码块折叠与搜索自动展开测试.rs"
//! 本代码块共 28 行：默认折叠至最多 8 行预览。
//! 1. 直接在上方滚动滚轮不会抢占整页滚动；点击聚焦代码区后可块内滚动。
//! 2. 点击顶部或底部的「展开」可完整展开，长块展开时顶栏会自动吸顶。
//! 3. 即使折叠状态下点击「复制」，复制到的依然是完整 28 行源码。
//! 4. 按 Ctrl+F 搜索最底行的关键字 `MARKER_BOTTOM_LINE` 会自动展开定位！

use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct ReaderStats {
    pub pages_read: usize,
    pub notes_count: usize,
    pub formulas_rendered: usize,
    pub diagrams_rendered: usize,
}

impl ReaderStats {
    pub fn summary(&self) -> String {
        let mut map = BTreeMap::new();
        map.insert("pages", self.pages_read);
        map.insert("notes", self.notes_count);
        map.insert("formulas", self.formulas_rendered);
        map.insert("diagrams", self.diagrams_rendered);
        format!("统计结果：{map:?}")
    }
}

// MARKER_BOTTOM_LINE: 搜索我可验证折叠代码块自动展开并精准定位
```

---

## 8. 五类 GitHub 提示块与中文同名标题去重

> [!NOTE]
> **NOTE 备注**：五类提示块拥有各自独立的语义图标与主题配色。

> [!IMPORTANT]
> **IMPORTANT 重要**：阅读与缩放、折叠等视图操作均只保存在当前会话，绝不污染你的原始 Markdown 文件。

> [!WARNING]
> **WARNING 警告**：若某段公式或图表语法有误，阅读器会保留源码并给出原因提示，绝不静默丢内容。

> [!CAUTION]
> **CAUTION 注意**：文档可直接加载目录外的本地图片和网络图片，网络引用会向对应站点发出请求。

### 同名测试章节

这是**第一个**名为「同名测试章节」的小节（锚点为 `#同名测试章节`）。

### 同名测试章节

这是**第二个**名为「同名测试章节」的小节（自动去重为 `#同名测试章节-1`），点击文首目录的第二项会精准跳到这里！

---

## 脚注定义区

[^intro]: **AsakoView v1.7.0 Markdown 引擎**：正文、选字与撤销由原生阅读器处理。RaTeX 离线绘制公式，Mermaid.js 只负责图表排版。点击右侧 `↩` 可精准回到你刚刚点击的那一处引用！

[^guide]: **验证建议**：试着在「编辑模式」中选中任意文字，使用划词浮条或顶部快捷格式栏一键加粗、插链接、或通过 8×10 可视网格插入表格，然后按 `Ctrl+Z` 验证一步干净撤销。

[^multi-para]: 这是一个**多段落复杂脚注**示例，包含行内样式与 `代码`：

    第二段内容同样归属于该脚注，还可以在脚注内继续嵌套列表：
    - 脚注子项 A
    - 脚注子项 B（含公式 $E = mc^2$）
