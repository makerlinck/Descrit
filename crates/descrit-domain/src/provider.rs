//! 远程提供方的名称、模型 key 与凭据的规则（契约 `ProviderName`、`CredentialName`、
//! `LlmModelInput.key`、`CredentialPut`）。

use serde::{Deserialize, Serialize};

/// 提供方名称中不能使用的值：与固定的路径（`/api/llm/providers/models`、`…/test`）冲突。
pub const RESERVED_PROVIDER_NAMES: [&str; 2] = ["models", "test"];

/// 名称与模型 key 的最大长度。
pub const MAX_NAME_LEN: usize = 64;

/// 凭据明文的最大字节数（UTF-8）。
pub const MAX_SECRET_BYTES: usize = 4096;

/// `^[a-z0-9][a-z0-9._-]{0,63}$`（提供方名称、凭据名称与模型 key 共用）。
pub fn valid_slug(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= MAX_NAME_LEN
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-')
        })
}

/// 契约 `ProviderName`：slug，且不是保留的 `models`、`test`。
pub fn valid_provider_name(s: &str) -> bool {
    valid_slug(s) && !RESERVED_PROVIDER_NAMES.contains(&s)
}

/// 契约 `CredentialName`。
pub fn valid_credential_name(s: &str) -> bool {
    valid_slug(s)
}

/// 从上游模型 id 推导模型 key：转小写，不在 `a-z0-9._-` 中的字符换成 `-`，去掉开头不是字母或数字的字符，截断到 64 个
/// 字符，为空时为 `model`；与 `taken` 中的 key 重复时依次加 `-2`、`-3`……（必要时先截短）。
pub fn derive_model_key(model: &str, taken: &[String]) -> String {
    let mapped: String = model
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = mapped.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    let mut base: String = trimmed.chars().take(MAX_NAME_LEN).collect();
    if base.is_empty() {
        base = "model".into();
    }
    if !taken.contains(&base) {
        return base;
    }
    for n in 2u32.. {
        let suffix = format!("-{n}");
        let head: String = base.chars().take(MAX_NAME_LEN - suffix.len()).collect();
        let candidate = format!("{head}{suffix}");
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!("an unused key always exists")
}

/// 凭据明文的规则：去掉首尾空白后不得为空、不超过 4096 字节、不含控制字符（它会作为 HTTP 头的值发送）。
/// 错误信息不含明文。
pub fn normalize_secret(raw: &str) -> Result<String, &'static str> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("secret must not be empty");
    }
    if s.len() > MAX_SECRET_BYTES {
        return Err("secret must be at most 4096 bytes");
    }
    if s.chars().any(char::is_control) {
        return Err("secret must not contain control characters");
    }
    Ok(s.to_string())
}

/// 提供方的类型（契约 `ProviderRef.type`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderType {
    Llm,
    Region,
}

/// 对一个 LLM 提供方或区域提供方的引用（契约 `ProviderRef`）。
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderRef {
    #[serde(rename = "type")]
    pub kind: ProviderType,
    pub name: String,
}

/// 远程提供方不可用的原因中界面需要区分的一种（契约 `RemoteProviderProblem`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteProviderProblem {
    /// 引用的凭据不存在
    CredentialMissing,
}

impl RemoteProviderProblem {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CredentialMissing => "credential_missing",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_ids() {
        for ok in ["a", "openai", "local-vllm_2.0", &"a".repeat(64)] {
            assert!(valid_provider_name(ok), "{ok}");
        }
        for bad in [
            "",
            "A",
            "-a",
            ".a",
            "a b",
            "a/b",
            "models",
            "test",
            &"a".repeat(65),
        ] {
            assert!(!valid_provider_name(bad), "{bad}");
        }
        assert!(valid_credential_name("test"), "凭据名称没有保留值");
    }

    #[test]
    fn model_keys() {
        let none: Vec<String> = Vec::new();
        assert_eq!(derive_model_key("gpt-4o", &none), "gpt-4o");
        assert_eq!(
            derive_model_key("Qwen/Qwen2.5-VL-7B-Instruct", &none),
            "qwen-qwen2.5-vl-7b-instruct"
        );
        assert_eq!(derive_model_key("qwen2.5vl:7b", &none), "qwen2.5vl-7b");
        assert_eq!(derive_model_key("  ::  ", &none), "model");
        assert_eq!(derive_model_key("模型", &none), "model");
        assert_eq!(derive_model_key("_.-x", &none), "x");
        let taken = ["gpt-4o".to_string(), "gpt-4o-2".to_string()];
        assert_eq!(derive_model_key("GPT-4o", &taken), "gpt-4o-3");
        let long = "a".repeat(80);
        let k = derive_model_key(&long, &none);
        assert_eq!(k.len(), 64);
        let k2 = derive_model_key(&long, std::slice::from_ref(&k));
        assert_eq!(k2, format!("{}-2", "a".repeat(62)));
        assert!(valid_slug(&k2));
    }

    #[test]
    fn secrets() {
        assert_eq!(normalize_secret("  sk-abc \n").unwrap(), "sk-abc");
        assert!(normalize_secret("   ").is_err());
        assert!(normalize_secret("a\u{0}b").is_err());
        assert!(normalize_secret("a\nb").is_err());
        assert!(normalize_secret(&"x".repeat(4097)).is_err());
        assert!(normalize_secret(&"x".repeat(4096)).is_ok());
        let e = normalize_secret("sk-secret\u{7}").unwrap_err();
        assert!(!e.contains("sk-secret"));
    }
}
