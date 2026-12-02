//! 远程 LLM 的提示词与回复的解析。system 消息为提示词预设的正文加上固定的输出约定；固定部分（输出约定、
//! 修复模板、输出 schema、解析的宽容度与参考的选择规则）带版本号（`prompt_version`），任何一项改变都换新的
//! 版本号，正文另以 SHA-256 标识。

pub mod desc;
mod preset;

pub use preset::*;

/// 按回复的宽容规则取出第一个 JSON 对象：去掉 BOM、首尾空白、一个 `<think>…</think>` 块与一层代码围栏之后，
/// 整段解析，失败时取第一个 `{` 到最后一个 `}` 之间的内容或开头的第一个 JSON 值。
pub fn lenient_json_object(raw: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    desc::json_object(desc::strip_wrappers(raw))
}
