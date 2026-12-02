//! 标注：提供方、自动填充设置、推理运行库与模型的状态、NL 语言判定的结果。

use serde::{Deserialize, Serialize};

use crate::ProposalKind;

/// 内置的 WD14 提供方。
pub const PROVIDER_WD14: &str = "builtin:wd14";
/// 人工提交的修订的 actor。
pub const ACTOR_HUMAN: &str = "human";

/// 契约 `ProviderId`：`^(builtin|plugin|source|llm|region):[A-Za-z0-9._@:/-]+$`。
pub fn valid_provider_id(s: &str) -> bool {
    let Some((ns, rest)) = s.split_once(':') else {
        return false;
    };
    matches!(ns, "builtin" | "plugin" | "source" | "llm" | "region")
        && !rest.is_empty()
        && rest.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'@' | b':' | b'/' | b'-')
        })
}

/// 契约 `ModelId`（模型目录名）：`^[a-z0-9][a-z0-9._-]{0,63}$`。
pub fn valid_model_id(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-')
        })
}

/// 提议的 `provider_version`（`<model_id>@<model.onnx 的 sha256 前 12 位>`）中的 model_id；格式不符时为 None。
pub fn provider_version_model(version: &str) -> Option<&str> {
    let (model, _) = version.split_once('@')?;
    valid_model_id(model).then_some(model)
}

/// 各类型的自动填充主来源（契约 `AutofillSettings`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutofillSettings {
    pub tags: Option<String>,
    pub rating: Option<String>,
    pub nl: Option<String>,
    pub items: Option<String>,
}

impl Default for AutofillSettings {
    /// 默认 tags 与 rating 为 builtin:wd14。
    fn default() -> Self {
        Self {
            tags: Some(PROVIDER_WD14.into()),
            rating: Some(PROVIDER_WD14.into()),
            nl: None,
            items: None,
        }
    }
}

impl AutofillSettings {
    pub fn source(&self, kind: ProposalKind) -> Option<&str> {
        match kind {
            ProposalKind::Tags => self.tags.as_deref(),
            ProposalKind::Rating => self.rating.as_deref(),
            ProposalKind::Nl => self.nl.as_deref(),
            ProposalKind::Items => self.items.as_deref(),
        }
    }

    pub fn set(&mut self, kind: ProposalKind, provider: Option<String>) {
        match kind {
            ProposalKind::Tags => self.tags = provider,
            ProposalKind::Rating => self.rating = provider,
            ProposalKind::Nl => self.nl = provider,
            ProposalKind::Items => self.items = provider,
        }
    }
}

/// 契约 `ExecutionProvider`。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum ExecutionProvider {
    #[serde(rename = "cpu")]
    Cpu,
    #[serde(rename = "cuda")]
    Cuda,
    #[serde(rename = "directml")]
    DirectMl,
    #[serde(rename = "coreml")]
    CoreMl,
}

impl ExecutionProvider {
    pub const ALL: [ExecutionProvider; 4] = [Self::Cpu, Self::Cuda, Self::DirectMl, Self::CoreMl];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Cuda => "cuda",
            Self::DirectMl => "directml",
            Self::CoreMl => "coreml",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.as_str() == s)
    }

    pub fn is_gpu(self) -> bool {
        self != Self::Cpu
    }
}

/// 契约 `ModelProblem`。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelProblem {
    RuntimeMissing,
    RuntimeIncompatible,
    FilesMissing,
    /// 模型目录中的文件不是普通文件，或解析到模型目录之外（例如指向目录外的符号链接）
    FileRejected,
    ManifestInvalid,
    TagsInvalid,
    ChecksumMismatch,
    LoadFailed,
}

impl ModelProblem {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RuntimeMissing => "runtime_missing",
            Self::RuntimeIncompatible => "runtime_incompatible",
            Self::FilesMissing => "files_missing",
            Self::FileRejected => "file_rejected",
            Self::ManifestInvalid => "manifest_invalid",
            Self::TagsInvalid => "tags_invalid",
            Self::ChecksumMismatch => "checksum_mismatch",
            Self::LoadFailed => "load_failed",
        }
    }
}

/// 契约 `NlVerdict`。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NlVerdict {
    English,
    NotEnglish,
    /// 文本过短或无法判断，界面不提示
    Undetermined,
}

/// 标注任务中一个提供方的运行（阈值已按模型默认值补全），持久化在任务参数中，重试与续跑时不变。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnnotateRun {
    pub provider: String,
    pub model_id: String,
    pub kinds: Vec<ProposalKind>,
    pub general_threshold: f64,
    pub character_threshold: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_versions_name_the_model() {
        assert_eq!(
            provider_version_model("wd-vit-tagger-v3@0123456789ab"),
            Some("wd-vit-tagger-v3")
        );
        assert_eq!(provider_version_model("wd@"), Some("wd"));
        assert_eq!(provider_version_model("no-at"), None);
        assert_eq!(provider_version_model("Bad@1"), None);
    }

    #[test]
    fn provider_and_model_ids() {
        for ok in [
            "builtin:wd14",
            "plugin:x@1.0",
            "source:01ABC",
            "plugin:a:b-c_d.e",
            "llm:openai/gpt-4o",
            "region:la",
        ] {
            assert!(valid_provider_id(ok), "{ok}");
        }
        for bad in ["wd14", "builtin:", "other:x", "plugin:a b", "plugin:é"] {
            assert!(!valid_provider_id(bad), "{bad}");
        }
        for ok in ["wd-vit-tagger-v3", "0", "a.b_c-d", &"a".repeat(64)] {
            assert!(valid_model_id(ok), "{ok}");
        }
        for bad in ["", "-a", ".a", "A", "a/b", "a b", &"a".repeat(65)] {
            assert!(!valid_model_id(bad), "{bad}");
        }
    }

    #[test]
    fn autofill_defaults() {
        let d = AutofillSettings::default();
        assert_eq!(d.source(ProposalKind::Tags), Some(PROVIDER_WD14));
        assert_eq!(d.source(ProposalKind::Nl), None);
        assert_eq!(
            serde_json::to_value(&d).unwrap(),
            serde_json::json!({"tags":"builtin:wd14","rating":"builtin:wd14","nl":null,"items":null})
        );
    }
}
