# AsakoView 插件 / Mod 开发指南（V1）

AsakoView 将插件设计为「**像给游戏打 Mod 一样简单**」：无需编译 Rust，也无需重启软件，只要把一个包含 `plugin.toml` 的文件夹放进插件目录，点击「热重载插件」即可立刻生效。

## 一、插件存放目录

AsakoView 启动及热重载时会自动扫描以下两个目录（同 `id` 时用户目录优先覆盖内置目录）：

1. **内置 / 便携目录**：程序所在目录或仓库根目录下的 `plugins\`
2. **用户个人目录**：`%APPDATA%\AsakoView\plugins\`（可在设置 →「插件与 Mod」中点击「打开插件目录」一键打开）

每个插件占一个独立子目录，目录结构示例：

```text
%APPDATA%\AsakoView\plugins\
├── my-quote-mod\
│   ├── plugin.toml
│   └── main.rhai
└── my-warm-theme\
    ├── plugin.toml
    └── theme.toml
```

> 单个插件如果配置或脚本出错，只会被隔离并在插件管理器中标示错误详情，绝不会影响软件本体或其他正常插件。

---

## 二、制作脚本命令 Mod（`plugin.toml` + `main.rhai`）

### 1. 清单文件 `plugin.toml`

```toml
id = "my-reading-tool"
name = "阅读札记助手"
version = "1.0.0"
author = "你的名字"
description = "把划选文字一键标为待复习，或整理为笔记格式。"
entry = "main.rhai"

[[commands]]
id = "mark_review"
title = "标为待复习"
entry = "mark_review"
placement = ["selection", "palette", "toolbar"]
```

- `placement` 可自由组合三个挂载点：
  - `"selection"`：显示在划词松手后的悬浮操作条（超过两条时自动收纳到浮条右侧扩展入口，保持克制整洁）。
  - `"palette"`：注册到 `Ctrl+K` 命令面板，支持模糊检索与键盘执行。
  - `"toolbar"`：出现在顶部工具栏的插件命令菜单中。

### 2. Rhai 脚本入口 `main.rhai`

每个命令对应的 Rhai 函数接收一个只读快照参数 `ctx`：

| 字段 | 类型 | 说明 |
| :--- | :--- | :--- |
| `ctx.doc_title` | `String` | 当前文档标题（或文件名） |
| `ctx.doc_path` | `String` | 当前文档的完整路径 |
| `ctx.page_number` | `i64` | 页码（从 1 开始；若有划词则为划词所在页） |
| `ctx.page_count` | `i64` | 文档总页数 |
| `ctx.selected_text` | `String` | 当前划选文本（无选区时为空字符串 `""`） |
| `ctx.zoom_percent` | `f64` | 当前缩放百分比（如 100% 为 `100.0`） |

#### 内置中文辅助函数
- `han_count(text)`：统计字符串中的中文汉字数量。
- `non_blank_count(text)`：统计非空白字符数。

#### 支持返回的动作（单个 Map 或动作数组）

| `action` | 必填字段 | 可选字段 | 效果 |
| :--- | :--- | :--- | :--- |
| `"copy"` | `text: String` | `toast: String` | 写入系统剪贴板，可选弹提示 |
| `"toast"` | `message: String` | — | 在界面显示轻提示条 |
| `"goto_page"` | `page: i64`（≥1） | `toast: String` | 跳转到指定页码 |
| `"add_note"` | `note: String` | `color`（`amber`/`sage`/`sky`/`rose`）、`toast` | 为当前划词选区创建高亮并附带便签备注 |

示例脚本：

```rhai
fn mark_review(ctx) {
    if ctx.selected_text == "" {
        return #{ action: "toast", message: "请先在页面中划选一段文字" };
    }
    #{
        action: "add_note",
        note: "待复习（第 " + ctx.page_number + " 页）",
        color: "sage",
        toast: "已加入待复习标注"
    }
}
```

### 3. 安全沙箱边界
- 所有脚本均在后台线程执行，绝不阻塞 GPU 绘制帧率；文档切换、选区变更或热重载后，过期的脚本返回结果会自动丢弃。
- 禁用模块导入、动态 `eval`、文件系统、网络与系统命令执行。
- 单次执行限制：最多 `50,000` 次操作、`32` 层调用栈、单文件/字符串上限 `1 MiB`、单次最多返回 `32` 个动作。

---

## 三、制作零代码主题包 Mod（`plugin.toml` + `theme.toml`）

不需要写任何脚本，只要提供 `plugin.toml` 与 `theme.toml` 即可新增一套全应用配色主题：

`plugin.toml`：
```toml
id = "matcha-paper-theme"
name = "抹茶宣纸主题"
version = "1.0.0"
author = "AsakoView"
description = "柔和草木绿纸感护眼主题。"
theme = "theme.toml"
```

`theme.toml`（9 个标准 `#RRGGBB` 令牌）：
```toml
id = "matcha-paper"
name = "抹茶宣纸 Matcha Paper"
canvas = "#dfe6d6"    # 阅读画布背景
chrome = "#eaf0e2"    # 顶部标题与标签栏
surface = "#f7f9ef"   # 工具栏与侧边栏
elevated = "#fffff7"  # 弹窗与悬浮胶囊
line = "#d4dfca"      # 细分隔线
ink = "#203b30"       # 主文字
muted = "#5c705e"     # 次要辅助文字
accent = "#34694d"    # 强调色
soft = "#deedda"      # 柔和强调浅底
```

完整参考可直接查看仓库自带的两个开箱示例：
- [plugins/markdown-quote](../plugins/markdown-quote)
- [plugins/matcha-paper-theme](../plugins/matcha-paper-theme)
