//! 提示词预设（docs/05 §6.4）：按用途分组；每种用途一个只读的内置预设（正文来自程序，只有版本 1），
//! 用户预设由名称与从 1 起递增、不可变的版本组成。LLM 的 system 消息为预设的正文、一个换行与这种用途固定的
//! 输出约定。

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use crate::{IdError, Timestamp, UserPresetId};

use super::desc;

/// 内置预设的名称（每种用途一个，固定）。
pub const BUILTIN_NAME: &str = "默认";
/// 预设名称的字符数上限（去掉首尾空白之后）。
pub const MAX_PRESET_NAME_CHARS: usize = 64;
/// 正文的字符数（Unicode 码点）上限（规范化之后）。
pub const MAX_PROMPT_BODY_CHARS: usize = 8000;

/// 提示词的用途（契约 `PromptPurpose`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum PromptPurpose {
    /// 采集中的画面描述
    #[serde(rename = "acquire.description")]
    AcquireDescription,
}

impl PromptPurpose {
    /// 固定的顺序（列表按它分组）。
    pub const ALL: [PromptPurpose; 1] = [Self::AcquireDescription];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AcquireDescription => "acquire.description",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == s)
    }

    /// 内置预设的 id（`builtin:<用途>`）。
    pub fn builtin(self) -> PresetId {
        PresetId::Builtin(self)
    }

    /// 内置预设的正文。
    pub fn builtin_body(self) -> &'static str {
        match self {
            Self::AcquireDescription => desc::BUILTIN_BODY,
        }
    }

    /// 固定部分的版本（如 `desc.v2`）。
    pub fn prompt_version(self) -> &'static str {
        match self {
            Self::AcquireDescription => desc::PROMPT_VERSION,
        }
    }

    /// 输出约定的全文。
    pub fn output_contract(self) -> &'static str {
        match self {
            Self::AcquireDescription => desc::OUTPUT_CONTRACT,
        }
    }

    /// system 消息：正文、一个换行与输出约定。
    pub fn system_message(self, body: &str) -> String {
        match self {
            Self::AcquireDescription => desc::system_message(body),
        }
    }
}

/// 预设的 id（契约 `PromptPresetId`）：内置预设为 `builtin:<用途>`，用户预设为 ULID。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PresetId {
    Builtin(PromptPurpose),
    User(UserPresetId),
}

impl PresetId {
    /// 解析；`builtin:` 后不是已知的用途、或不是 ULID 时为错误（按不存在处理）。
    pub fn parse(s: &str) -> Result<Self, IdError> {
        if let Some(purpose) = s.strip_prefix("builtin:") {
            return PromptPurpose::parse(purpose)
                .map(Self::Builtin)
                .ok_or_else(|| IdError::Ulid(s.to_string()));
        }
        UserPresetId::parse(s).map(Self::User)
    }

    pub fn is_builtin(self) -> bool {
        matches!(self, Self::Builtin(_))
    }
}

impl fmt::Display for PresetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Builtin(p) => write!(f, "builtin:{}", p.as_str()),
            Self::User(id) => fmt::Display::fmt(id, f),
        }
    }
}

impl Serialize for PresetId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PresetId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        PresetId::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// 运行标注时引用的预设与版本（契约 `PromptRef`，持久化在任务参数中）。version 为 None 时跟随最新版本。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptRef {
    pub preset: PresetId,
    pub version: Option<u32>,
}

impl PromptRef {
    /// 用途的内置预设（省略 prompt 时）。
    pub fn builtin(purpose: PromptPurpose) -> Self {
        Self {
            preset: purpose.builtin(),
            version: None,
        }
    }
}

/// 用户预设（不含版本）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptPreset {
    pub id: UserPresetId,
    pub purpose: PromptPurpose,
    pub name: String,
    pub created_at: Timestamp,
    /// 最近一次改名或保存新版本的时间
    pub updated_at: Timestamp,
}

/// 预设的一个版本。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptVersion {
    /// 从 1 起
    pub version: u32,
    /// 规范化之后的正文
    pub body: String,
    pub sha256: String,
    /// 内置预设为 None
    pub created_at: Option<Timestamp>,
}

impl PromptVersion {
    /// 内置预设唯一的版本。
    pub fn builtin(purpose: PromptPurpose) -> Self {
        let body = purpose.builtin_body().to_string();
        Self {
            version: 1,
            sha256: body_sha256(&body),
            body,
            created_at: None,
        }
    }
}

/// 开始执行时解析出的提示词：预设、版本与正文（本次执行的快照）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPrompt {
    pub purpose: PromptPurpose,
    pub preset: PresetId,
    pub version: u32,
    pub body: String,
    pub sha256: String,
}

impl ResolvedPrompt {
    /// 完整的 system 消息。
    pub fn system_message(&self) -> String {
        self.purpose.system_message(&self.body)
    }
}

/// 规范化之后正文的 SHA-256（小写十六进制）。
pub fn body_sha256(body: &str) -> String {
    Sha256::digest(body.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 规范化正文（契约 `PromptBody`）：CRLF 与单独的 CR 换成 LF、去掉首尾空白，之后为 1–8000 个码点，除换行与
/// 制表符外不得含控制字符（Unicode 通用类别 Cc）。
pub fn normalize_prompt_body(raw: &str) -> Result<String, String> {
    let body = raw.replace("\r\n", "\n").replace('\r', "\n");
    let body = body.trim();
    let chars = body.chars().count();
    if chars == 0 {
        return Err("the prompt body is empty".into());
    }
    if chars > MAX_PROMPT_BODY_CHARS {
        return Err(format!(
            "the prompt body has {chars} characters (at most {MAX_PROMPT_BODY_CHARS})"
        ));
    }
    if let Some(c) = body
        .chars()
        .find(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Err(format!(
            "the prompt body contains the control character U+{:04X}",
            c as u32
        ));
    }
    Ok(body.to_string())
}

/// 规范化预设名称（契约 `PromptPresetName`）：去掉首尾空白之后为 1–64 个字符，不得含控制字符。
pub fn normalize_preset_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    let chars = name.chars().count();
    if chars == 0 {
        return Err("the name is empty".into());
    }
    if chars > MAX_PRESET_NAME_CHARS {
        return Err(format!(
            "the name has {chars} characters (at most {MAX_PRESET_NAME_CHARS})"
        ));
    }
    if let Some(c) = name.chars().find(|c| c.is_control()) {
        return Err(format!(
            "the name contains the control character U+{:04X}",
            c as u32
        ));
    }
    Ok(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_is_normalized_and_validated() {
        assert_eq!(
            normalize_prompt_body("  \r\nLine one\r\nLine two\rLine\tthree \n\n").unwrap(),
            "Line one\nLine two\nLine\tthree"
        );
        assert!(normalize_prompt_body(" \r\n\t ").is_err());
        assert!(normalize_prompt_body("bell \u{7} here").is_err());
        assert!(normalize_prompt_body("nul \u{0} here").is_err());
        assert!(normalize_prompt_body("del \u{7f} here").is_err());
        assert!(normalize_prompt_body("c1 \u{85} here").is_err());
        // 码点计数：8000 个汉字可以，8001 个不行（首尾空白不计）
        let max = "字".repeat(MAX_PROMPT_BODY_CHARS);
        assert_eq!(normalize_prompt_body(&format!(" {max}\n")).unwrap(), max);
        assert!(normalize_prompt_body(&format!("{max}字")).is_err());
        // sha256 按规范化之后的字节
        let a = normalize_prompt_body("Be brief.\r\n").unwrap();
        let b = normalize_prompt_body("Be brief.").unwrap();
        assert_eq!(body_sha256(&a), body_sha256(&b));
        assert_eq!(
            body_sha256("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    /// 首尾空白为 Unicode White_Space 属性的字符；U+FEFF 与零宽空格不是空白，保留（它们也不是控制字符）。
    #[test]
    fn body_trims_unicode_white_space_only() {
        let ws = "\u{3000}\u{a0}\u{2028}\u{2029}\u{85}\u{1680}\u{2000}\u{200a}\u{202f}\u{205f}\u{b}\u{c}";
        assert_eq!(
            normalize_prompt_body(&format!("{ws}正文 body{ws}")).unwrap(),
            "正文 body"
        );
        assert_eq!(
            normalize_prompt_body("\u{feff}正文\u{feff}").unwrap(),
            "\u{feff}正文\u{feff}"
        );
        assert_eq!(
            normalize_prompt_body("\u{200b}x\u{200b}").unwrap(),
            "\u{200b}x\u{200b}"
        );
        assert!(normalize_prompt_body(&format!("{ws}\u{feff}{ws}")).is_ok());
        assert!(normalize_prompt_body(ws).is_err());
    }

    #[test]
    fn names_are_trimmed_and_validated() {
        assert_eq!(normalize_preset_name("  简洁 v2 ").unwrap(), "简洁 v2");
        assert!(normalize_preset_name("   ").is_err());
        assert!(normalize_preset_name("a\tb").is_err());
        assert!(normalize_preset_name("a\nb").is_err());
        assert!(normalize_preset_name(&"名".repeat(64)).is_ok());
        assert!(normalize_preset_name(&"名".repeat(65)).is_err());
    }

    #[test]
    fn preset_ids_round_trip() {
        let b = PresetId::parse("builtin:acquire.description").unwrap();
        assert_eq!(b, PresetId::Builtin(PromptPurpose::AcquireDescription));
        assert_eq!(b.to_string(), "builtin:acquire.description");
        assert!(PresetId::parse("builtin:other").is_err());
        assert!(PresetId::parse("builtin:").is_err());
        let u = PresetId::parse("01J00000000000000000000000").unwrap();
        assert_eq!(u.to_string(), "01J00000000000000000000000");
        assert!(!u.is_builtin());
        assert!(PresetId::parse("01j00000000000000000000000x").is_err());
        let r: PromptRef =
            serde_json::from_str(r#"{"preset": "builtin:acquire.description", "version": null}"#)
                .unwrap();
        assert_eq!(r, PromptRef::builtin(PromptPurpose::AcquireDescription));
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"preset":"builtin:acquire.description","version":null}"#
        );
    }

    #[test]
    fn builtin_version_is_the_program_body() {
        let v = PromptVersion::builtin(PromptPurpose::AcquireDescription);
        assert_eq!(v.version, 1);
        assert_eq!(v.body, desc::BUILTIN_BODY);
        assert_eq!(v.sha256, body_sha256(desc::BUILTIN_BODY));
        assert_eq!(
            normalize_prompt_body(desc::BUILTIN_BODY).unwrap(),
            desc::BUILTIN_BODY,
            "内置正文已是规范的"
        );
        assert_eq!(v.created_at, None);
    }
}
