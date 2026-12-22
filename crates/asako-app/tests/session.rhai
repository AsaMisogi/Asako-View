// 仅 --smoke-text 的隔离目录里注册。验证由宿主填充的字段和返回动作，而非模拟动作解析器。
fn opened(ctx) {
    if ctx.data_dir == "" || ctx.plugin_dir == "" { throw "目录缺失"; }
    #{action: "log", message: "打开:" + ctx.doc_kind}
}
fn switched(ctx) { #{action: "log", message: "模式:" + ctx.view_mode} }
fn saved(ctx) { #{action: "log", message: "保存:" + ctx.doc_title} }
fn change(ctx) {
    if ctx.doc_kind != "markdown" || ctx.document_text == "" { throw "正文缺失"; }
    [
        #{action: "set_document_text", text: "替换"},
        #{action: "insert_text", text: "插入"},
        #{action: "replace_selection", text: "完成"},
        #{action: "set_theme", theme_id: "obsidian"},
        #{action: "set_view_mode", mode: "reading"},
        #{action: "set_config", key: "content_font_size", value: 19},
        #{action: "run_command", command: "zoom_in"},
        #{action: "save_document"}
    ]
}
