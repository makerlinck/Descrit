//! 远程 LLM 的提示词与回复的解析。每套提示词带版本号（`prompt_version`）：提示词文本、修复模板、输出 schema、
//! 解析的宽容度与参考的选择规则，任何一项改变都换新的版本号。

pub mod desc;

/// 按回复的宽容规则取出第一个 JSON 对象：去掉 BOM、首尾空白、一个 `<think>…</think>` 块与一层代码围栏之后，
/// 整段解析，失败时取第一个 `{` 到最后一个 `}` 之间的内容或开头的第一个 JSON 值。
pub fn lenient_json_object(raw: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    desc::json_object(desc::strip_wrappers(raw))
}
