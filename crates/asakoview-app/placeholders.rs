/// 保留重复次数、匿名参数和格式说明；排序只允许译者调整参数顺序。
pub fn slots(text: &str) -> Vec<&str> {
    let mut fields = arguments(text);
    fields.sort_unstable();
    fields
}

/// 生成宏的参数顺序仍须取自简中原文，不能使用比较用的排序结果。
/// 跳过 Rust 格式字符串中表示字面花括号的 {{ 和 }}，未配对的括号在构建时直接报错。
pub fn arguments(mut text: &str) -> Vec<&str> {
    let mut fields = Vec::new();
    while let Some(i) = text.find(['{', '}']) {
        text = &text[i..];
        if text.starts_with("{{") || text.starts_with("}}") {
            text = &text[2..];
            continue;
        }
        let (slot, tail) = text
            .strip_prefix('{')
            .and_then(|s| s.split_once('}'))
            .unwrap_or_else(|| panic!("占位符括号不匹配：{text}"));
        assert!(!slot.contains('{'), "占位符嵌套：{text}");
        fields.push(slot);
        text = tail;
    }
    fields
}
