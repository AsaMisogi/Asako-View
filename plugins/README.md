# AsakoView Mod V1

从 [Markdown 摘录](markdown-quote/) 或 [抹茶宣纸](matcha-paper-theme/) 复制一个目录，改为独有的 `id`，在设置 → 插件与 Mod 中热重载。新包默认启用。目录示例：

```text
%APPDATA%\AsakoView\plugins\
  my-reading-tool\
    plugin.toml
    main.rhai
```

## 写一条命令

```toml
id = "my-reading-tool"
name = "阅读札记"
version = "1.0.0"
author = "我"
description = "把划词标成待复习"
entry = "main.rhai"

[[commands]]
id = "review"
title = "标为待复习"
entry = "review"
placement = ["selection", "palette", "toolbar"]
```

```rhai
fn review(ctx) {
    if ctx.selected_text == "" {
        return #{ action: "toast", message: "请先选中文字" };
    }
    #{ action: "add_note", note: "待复习", color: "sage", toast: "已标为待复习" }
}
```

- `selection` 在划词浮条；超过两条时由拼图按钮展开。`palette` 在 Ctrl+K；`toolbar` 在工具栏的 Mod 命令下拉入口，拼图本身直达管理器。
- 入口函数的唯一参数名为 `ctx`，是只读快照：`doc_title`、`doc_path`、`page_number`、`page_count`、`selected_text`、`zoom_percent`。有划词时使用其页码，否则是当前页。页码从 1 开始；100% 缩放传 100.0。
- 返回单个动作 Map，或按顺序返回动作数组。`copy` 要求 `text`，`toast` 要求 `message`，`goto_page` 要求正整数 `page`，`add_note` 要求 `note`，会给当前选区加高亮和便签。颜色为 `amber`、`sage`、`sky`、`rose`。除 toast 本身，其他动作均可附带 `toast` 字符串。
- 脚本在调用命令时于后台运行。没有导入模块、动态 eval、文件、网络或系统命令接口。每次执行最多 50,000 次操作、32 层调用，单个入口文件及脚本字符串最多 1 MiB，最多返回 32 个动作。切换文档、改变选区或热重载后丢弃过时结果。只安装你信任的包：运行命令会把文档路径和划词交给该脚本，且复制动作会改写剪贴板。

## 制作主题

在清单保留基本信息，用 `theme = "theme.toml"` 代替脚本和命令。参考 [theme.toml](matcha-paper-theme/theme.toml)，给主题指定独有的 `id` 与显示用 `name`，再填写 9 个 `#RRGGBB` 色值：

- `canvas` 画布、`chrome` 窗框、`surface` 工具面、`elevated` 浮层；
- `line` 分隔线、`ink` 主文字、`muted` 辅助文字；
- `accent` 强调色、`soft` 选中底色。
