//! 远程提供方的基本类型：LLM 的协议与结构化输出方式、区域协议 `descrit.region.v1` 的查询与原始结果
//! （docs/05 §6.3，契约 `contracts/region-provider.yaml`）。
//!
//! 区域提供方的原始结果由适配器（descrit-llm）宽容地解析成这里的结构；坐标的夹取、丢弃、换算、去重与
//! 条目的生成都在 [`crate::region`] 中，是纯函数。

use serde::{Deserialize, Serialize};

/// 区域协议的标识。
pub const REGION_PROTOCOL: &str = "descrit.region.v1";

/// LLM 提供方的协议（契约 `LlmProtocol`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum LlmProtocol {
    /// OpenAI 兼容的 Chat Completions（`POST {base}/chat/completions`、`GET {base}/models`）
    #[serde(rename = "openai")]
    OpenAi,
    /// Anthropic Messages API（`POST {base}/v1/messages`、`GET {base}/v1/models`）
    #[serde(rename = "anthropic")]
    Anthropic,
}

impl LlmProtocol {
    pub const ALL: [LlmProtocol; 2] = [Self::OpenAi, Self::Anthropic];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == s)
    }
}

/// 要求结构化输出的方式（契约 `LlmJsonMode`）。无论哪种，回复都按同一套宽容的规则解析。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JsonMode {
    /// 按 JSON Schema 约束输出
    JsonSchema,
    /// 只要求输出一个 JSON 对象（只有 openai 协议支持）
    JsonObject,
    /// 只靠提示词
    None,
}

impl JsonMode {
    pub const ALL: [JsonMode; 3] = [Self::JsonSchema, Self::JsonObject, Self::None];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::JsonSchema => "json_schema",
            Self::JsonObject => "json_object",
            Self::None => "none",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }

    /// 协议是否支持这种方式：anthropic 不支持 json_object。
    pub fn supported_by(self, protocol: LlmProtocol) -> bool {
        !(protocol == LlmProtocol::Anthropic && self == Self::JsonObject)
    }
}

/// 区域查询的类型（契约 `RegionQueryKind`，协议的 `QueryKind`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegionQueryKind {
    /// 可定位词条的表面形式
    Term,
    /// 用户写的查询文字
    Custom,
    /// 水印或署名
    Watermark,
    /// 画面中的文字
    Text,
    /// 边框
    Border,
}

impl RegionQueryKind {
    pub const ALL: [RegionQueryKind; 5] = [
        Self::Term,
        Self::Custom,
        Self::Watermark,
        Self::Text,
        Self::Border,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Term => "term",
            Self::Custom => "custom",
            Self::Watermark => "watermark",
            Self::Text => "text",
            Self::Border => "border",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// 固定查询（watermark、text、border）的查询文字就是类型名。
    pub fn is_fixed(self) -> bool {
        matches!(self, Self::Watermark | Self::Text | Self::Border)
    }
}

/// 发给区域提供方的一个查询。`id` 在一次请求中唯一（`q1`、`q2`……）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegionQuery {
    pub id: String,
    pub text: String,
    pub kind: RegionQueryKind,
}

/// 一个查询结果的状态（协议 `QueryResult.status`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegionStatus {
    Ok,
    Empty,
    Error,
}

impl RegionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Empty => "empty",
            Self::Error => "error",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Ok, Self::Empty, Self::Error]
            .into_iter()
            .find(|v| v.as_str() == s)
    }
}

/// 区域提供方给出的一个框（原样，未夹取）：`[x_min, y_min, x_max, y_max]`，相对于发送的图像归一化。
#[derive(Clone, Debug, PartialEq)]
pub struct RegionBox {
    pub bbox: [f64; 4],
    /// 不在 [0, 1] 内或不是有限数时为 None（不伪造置信度）
    pub score: Option<f64>,
    /// 框中文字的原文（未清理）
    pub text: Option<String>,
}

/// 一个查询的原始结果。
#[derive(Clone, Debug, PartialEq)]
pub struct RegionResult {
    pub id: String,
    pub status: RegionStatus,
    pub boxes: Vec<RegionBox>,
    /// 点 `[x, y]`（不转成框，只随结果记录）
    pub points: Vec<[f64; 2]>,
    pub message: Option<String>,
}

/// `/locate` 的响应，由适配器宽容地解析：
/// - 缺少 id、id 不是字符串或 status 无法识别的结果计入 `dropped_results`，不出现在 `results` 中；
/// - 不是 4 个有限数的框计入 `invalid_boxes`；不是 2 个有限数的点忽略。
///
/// id 重复或不在请求中的结果由 [`crate::region`] 丢弃并计数（它知道请求的查询）。
#[derive(Clone, Debug, PartialEq)]
pub struct RegionReply {
    pub model: String,
    pub revision: Option<String>,
    pub results: Vec<RegionResult>,
    pub dropped_results: u32,
    pub invalid_boxes: u32,
}

/// 区域提供方 `/info` 报告的内容。`protocol` 原样保留（不是 [`REGION_PROTOCOL`] 时由调用方报告不支持）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionInfo {
    pub protocol: String,
    pub model: String,
    pub revision: Option<String>,
    pub adapter: Option<String>,
    pub max_queries: u32,
    pub max_image_edge: Option<u32>,
}

impl RegionInfo {
    /// 提议的 `provider_version`：`<model>@<revision 或 ->`。
    pub fn provider_version(&self) -> String {
        format!("{}@{}", self.model, self.revision.as_deref().unwrap_or("-"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enums_round_trip() {
        for p in LlmProtocol::ALL {
            assert_eq!(LlmProtocol::parse(p.as_str()), Some(p));
            assert_eq!(
                serde_json::to_value(p).unwrap(),
                serde_json::json!(p.as_str())
            );
        }
        for m in JsonMode::ALL {
            assert_eq!(JsonMode::parse(m.as_str()), Some(m));
            assert_eq!(
                serde_json::to_value(m).unwrap(),
                serde_json::json!(m.as_str())
            );
        }
        for k in RegionQueryKind::ALL {
            assert_eq!(RegionQueryKind::parse(k.as_str()), Some(k));
        }
        assert!(!JsonMode::JsonObject.supported_by(LlmProtocol::Anthropic));
        assert!(JsonMode::JsonObject.supported_by(LlmProtocol::OpenAi));
        assert!(JsonMode::JsonSchema.supported_by(LlmProtocol::Anthropic));
        let info = RegionInfo {
            protocol: REGION_PROTOCOL.into(),
            model: "LocateAnything-3B".into(),
            revision: None,
            adapter: None,
            max_queries: 32,
            max_image_edge: None,
        };
        assert_eq!(info.provider_version(), "LocateAnything-3B@-");
    }
}
