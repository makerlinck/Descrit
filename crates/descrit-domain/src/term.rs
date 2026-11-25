//! 词表：词条名的校验与清理、近似键、分类与特征。

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::DomainError;

/// 词条名（与别名）的最大字符数（契约 `TermName`）。
pub const TERM_NAME_MAX_CHARS: usize = 200;

/// 词条 ID：正整数（契约 `TermId`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TermId(pub i64);

impl TermId {
    /// 路径参数：十进制正整数，不带符号与前导零。
    pub fn parse(s: &str) -> Option<Self> {
        if s.is_empty()
            || s.len() > 18
            || s.starts_with('0')
            || !s.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        s.parse::<i64>().ok().filter(|n| *n >= 1).map(Self)
    }
}

impl fmt::Display for TermId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TermCategory {
    General,
    Character,
    Copyright,
    Artist,
    Meta,
    /// 自动来源给出的词表外标签
    Unknown,
}

impl TermCategory {
    pub const ALL: [TermCategory; 6] = [
        Self::General,
        Self::Character,
        Self::Copyright,
        Self::Artist,
        Self::Meta,
        Self::Unknown,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Character => "character",
            Self::Copyright => "copyright",
            Self::Artist => "artist",
            Self::Meta => "meta",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == s)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TermTrait {
    /// 构图类
    Framing,
    /// 方向性
    Directional,
    /// 画质类
    Quality,
    /// 渲染时不做字符转换
    Verbatim,
}

impl TermTrait {
    pub const ALL: [TermTrait; 4] = [
        Self::Framing,
        Self::Directional,
        Self::Quality,
        Self::Verbatim,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Framing => "framing",
            Self::Directional => "directional",
            Self::Quality => "quality",
            Self::Verbatim => "verbatim",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == s)
    }
}

/// 特征的存储形式（`terms.traits`）：去重、按固定顺序、逗号分隔。
pub fn traits_to_column(traits: &[TermTrait]) -> String {
    let mut sorted: Vec<TermTrait> = traits.to_vec();
    sorted.sort();
    sorted.dedup();
    sorted
        .iter()
        .map(|t| t.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

/// 读取 `terms.traits`；无法识别的项忽略。
pub fn traits_from_column(s: &str) -> Vec<TermTrait> {
    let mut out: Vec<TermTrait> = s.split(',').filter_map(TermTrait::parse).collect();
    out.sort();
    out.dedup();
    out
}

/// 契约 `TermName` 不允许的字符：逗号与控制字符（U+0000–U+001F、U+007F）。
fn forbidden_in_name(c: char) -> bool {
    c == ',' || c <= '\u{1f}' || c == '\u{7f}'
}

/// 经接口传入的名称（新建词条、别名、基准内容、筛选、解析）：
/// 原文 1–200 个字符、不含逗号与控制字符；去掉首尾空白后不得为空。返回去掉首尾空白后的名称（原样，不改大小写、
/// 不转换空格与下划线）。
pub fn validate_term_name(raw: &str) -> Result<String, DomainError> {
    let n = raw.chars().count();
    if n == 0 || n > TERM_NAME_MAX_CHARS {
        return Err(DomainError::Invalid(format!(
            "term name must be 1..={TERM_NAME_MAX_CHARS} characters"
        )));
    }
    if raw.chars().any(forbidden_in_name) {
        return Err(DomainError::Invalid(format!(
            "term name must not contain commas or control characters: {raw:?}"
        )));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DomainError::Invalid("term name must not be blank".into()));
    }
    Ok(trimmed.to_string())
}

/// 提供方与模型标签表给出的标签先清理再使用：删除逗号，控制字符视为空白，连续空白合并为一个空格，
/// 去掉首尾空白。清理后为空（或超过词条名的长度上限）时返回 None，调用方丢弃这个标签。
pub fn clean_provider_tag(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for c in raw.chars() {
        if c == ',' {
            continue;
        }
        if c.is_whitespace() || c.is_control() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(c);
    }
    if out.is_empty() || out.chars().count() > TERM_NAME_MAX_CHARS {
        return None;
    }
    Some(out)
}

/// 近似键：Unicode 小写，空格换成下划线。两个名称近似键相同而原文不同，即为近似重复。
pub fn near_key(s: &str) -> String {
    s.to_lowercase().replace(' ', "_")
}

/// verbatim 名单 `wd14-kaomoji`：SmilingWolf 推理代码中的颜文字列表（这些标签不做下划线替换）。
pub const WD14_KAOMOJI: [&str; 19] = [
    "0_0", "(o)_(o)", "+_+", "+_-", "._.", "<o>_<o>", "<|>_<|>", "=_=", ">_<", "3_3", "6_9", ">_o",
    "@_@", "^_^", "o_o", "u_u", "x_x", "|_|", "||_||",
];

/// verbatim 名单的标识（模型 manifest 的 `verbatim` 字段）。
pub const VERBATIM_WD14_KAOMOJI: &str = "wd14-kaomoji";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn term_id_parsing() {
        assert_eq!(TermId::parse("1"), Some(TermId(1)));
        assert_eq!(TermId::parse("123456"), Some(TermId(123_456)));
        for bad in [
            "",
            "0",
            "01",
            "-1",
            "+1",
            "1.0",
            "abc",
            "9999999999999999999",
        ] {
            assert_eq!(TermId::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn names_are_kept_verbatim_after_trimming() {
        assert_eq!(validate_term_name("  long_hair ").unwrap(), "long_hair");
        assert_eq!(validate_term_name("Long Hair").unwrap(), "Long Hair");
        assert_eq!(validate_term_name("@tag_a").unwrap(), "@tag_a");
        assert_eq!(validate_term_name("^_^").unwrap(), "^_^");
        for bad in [
            "",
            "   ",
            "a,b",
            "tab\there",
            "nul\0",
            "del\u{7f}",
            "line\nbreak",
        ] {
            assert!(validate_term_name(bad).is_err(), "{bad:?}");
        }
        assert!(validate_term_name(&"字".repeat(200)).is_ok());
        assert!(validate_term_name(&"字".repeat(201)).is_err());
    }

    #[test]
    fn provider_tags_are_cleaned() {
        assert_eq!(
            clean_provider_tag("long_hair").as_deref(),
            Some("long_hair")
        );
        assert_eq!(clean_provider_tag("a,b").as_deref(), Some("ab"));
        assert_eq!(clean_provider_tag(" ,a , b, ").as_deref(), Some("a b"));
        assert_eq!(
            clean_provider_tag("a\t\n  b\u{7}c").as_deref(),
            Some("a b c")
        );
        assert_eq!(clean_provider_tag(" , ,"), None);
        assert_eq!(clean_provider_tag(""), None);
        assert_eq!(clean_provider_tag(&"x".repeat(201)), None);
        // 清理结果总能通过接口的校验
        for raw in ["a,,b", "\u{1}x\u{1f}", "  y  "] {
            let cleaned = clean_provider_tag(raw).unwrap();
            assert_eq!(validate_term_name(&cleaned).unwrap(), cleaned);
        }
    }

    #[test]
    fn near_keys() {
        assert_eq!(near_key("Long Hair"), "long_hair");
        assert_eq!(near_key("long_hair"), "long_hair");
        assert_eq!(near_key("ÉTÉ Ω"), "été_ω");
        assert_ne!(near_key("long-hair"), near_key("long_hair"));
    }

    #[test]
    fn traits_round_trip() {
        let col = traits_to_column(&[TermTrait::Verbatim, TermTrait::Framing, TermTrait::Verbatim]);
        assert_eq!(col, "framing,verbatim");
        assert_eq!(
            traits_from_column(&col),
            vec![TermTrait::Framing, TermTrait::Verbatim]
        );
        assert!(traits_from_column("").is_empty());
    }
}
