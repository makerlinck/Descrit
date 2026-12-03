//! 远程标注（区域定位与画面描述）：运行的参数（持久化在标注任务的参数中）、提议的信号与分歧的归属。

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::prompt::{PromptPurpose, PromptRef};
use crate::{
    DEFAULT_OVERLAP_IOU, GateResult, JsonMode, LinkDrops, MAX_REASON_CHARS, MergeOptions,
    ProposalEntry, RegionOverlapPair, RegionQueryKind, RegionStatus,
};

/// LLM 提供方下一个模型的标注提供方 id：`llm:<提供方>/<模型 key>`。
pub fn llm_provider_id(provider: &str, key: &str) -> String {
    format!("llm:{provider}/{key}")
}

/// 区域提供方的标注提供方 id：`region:<名称>`。
pub fn region_provider_id(name: &str) -> String {
    format!("region:{name}")
}

/// `llm:<提供方>/<模型 key>` → (提供方, key)。
pub fn parse_llm_provider_id(id: &str) -> Option<(&str, &str)> {
    let (provider, key) = id.strip_prefix("llm:")?.split_once('/')?;
    (valid_remote_name(provider) && valid_remote_name(key)).then_some((provider, key))
}

/// `region:<名称>` → 名称。
pub fn parse_region_provider_id(id: &str) -> Option<&str> {
    id.strip_prefix("region:").filter(|n| valid_remote_name(n))
}

/// 提供方名称与模型 key 的格式：`^[a-z0-9][a-z0-9._-]{0,63}$`。
fn valid_remote_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-')
        })
}

/// 区域运行（契约 `RegionRun`，默认值已补全、自定义查询已规范化）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegionRunSpec {
    /// `region:<名称>`
    pub provider: String,
    pub localizable_terms: bool,
    pub custom: Vec<String>,
    /// watermark、text、border 中的若干个
    pub fixed: Vec<RegionQueryKind>,
    pub max_boxes_per_query: u32,
    /// 合并相关查询的重复框（较早的任务参数没有这一项：取契约的默认值）
    #[serde(default = "default_merge_related")]
    pub merge_related: bool,
    /// 合并与重叠标记的 IoU 下限，0.5–0.95
    #[serde(default = "default_overlap_iou")]
    pub overlap_iou: f64,
}

fn default_merge_related() -> bool {
    true
}

fn default_overlap_iou() -> f64 {
    DEFAULT_OVERLAP_IOU
}

impl RegionRunSpec {
    pub fn name(&self) -> &str {
        parse_region_provider_id(&self.provider).unwrap_or(&self.provider)
    }

    pub fn merge(&self) -> MergeOptions {
        MergeOptions {
            merge_related: self.merge_related,
            overlap_iou: self.overlap_iou,
        }
    }

    /// 参数的哈希：查询的配置、相关查询的合并（只在可定位词条的查询之间进行：不查询可定位词条时两个参数都不计入；
    /// 不合并时 IoU 下限不影响结果，不计入），以及实际使用的图像长边上限（提供方的设置与 `/info` 报告的较小者）。
    /// 同一提供方、同样参数的重跑才沿用上次拒绝的条目。
    pub fn params_hash(&self, max_image_edge: u32) -> String {
        let mut v = serde_json::to_value(self).expect("serializable");
        if let Some(o) = v.as_object_mut() {
            if !self.localizable_terms {
                o.remove("merge_related");
            }
            if !self.localizable_terms || !self.merge_related {
                o.remove("overlap_iou");
            }
        }
        v["max_image_edge"] = max_image_edge.into();
        params_hash(&v)
    }
}

/// 画面描述运行（契约 `DescriptionRun`，默认值已补全）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DescriptionRunSpec {
    /// `llm:<提供方>/<模型 key>`
    pub provider: String,
    pub character: bool,
    pub localizable: bool,
    pub other_general: bool,
    pub regions: bool,
    pub max_reference_terms: u32,
    /// 所用的提示词预设与版本（省略时为内置预设）；每次开始执行时解析为具体的版本与正文
    #[serde(default = "builtin_description_prompt")]
    pub prompt: PromptRef,
}

fn builtin_description_prompt() -> PromptRef {
    PromptRef::builtin(PromptPurpose::AcquireDescription)
}

impl DescriptionRunSpec {
    /// (提供方, 模型 key)。
    pub fn names(&self) -> (&str, &str) {
        parse_llm_provider_id(&self.provider).unwrap_or((&self.provider, ""))
    }

    /// 参数的哈希：参考的配置、提示词（固定部分的版本与开始执行时解析出的正文的 SHA-256，不计预设的 id、名称与
    /// 版本号），以及模型的结构化输出方式、图像长边上限与最大输出 token。提示词、解析规则或模型的这些参数变化后
    /// 不沿用上次拒绝的条目；内容相同的两个预设（或版本）参数相同。
    pub fn params_hash(
        &self,
        prompt_sha256: &str,
        json_mode: JsonMode,
        max_image_edge: u32,
        max_output_tokens: u32,
    ) -> String {
        let mut v = serde_json::to_value(self).expect("serializable");
        if let Some(o) = v.as_object_mut() {
            o.remove("prompt");
        }
        v["prompt_version"] = crate::prompt::desc::PROMPT_VERSION.into();
        v["prompt_sha256"] = prompt_sha256.into();
        v["json_mode"] = serde_json::to_value(json_mode).expect("serializable");
        v["max_image_edge"] = max_image_edge.into();
        v["max_output_tokens"] = max_output_tokens.into();
        params_hash(&v)
    }
}

/// 规范化 JSON 的 SHA-256（十六进制）。
fn params_hash(v: &serde_json::Value) -> String {
    // serde_json 的 Map 按键排序（未启用 preserve_order），输出是规范的
    let digest = Sha256::digest(v.to_string().as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// 契约 `NlDisagreement`。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NlDisagreement {
    pub term: String,
    pub reason: String,
}

/// 契约 `NlSignals`。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NlSignals {
    pub links_total: u32,
    pub links_dropped: LinkDrops,
    pub reference_terms: Vec<String>,
    pub covered_terms: Vec<String>,
    pub gate: GateResult,
    pub base_nl_empty: bool,
    pub disagreements_outside_base: Vec<NlDisagreement>,
}

/// 契约 `RegionQueryResult`。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegionQuerySignal {
    pub kind: RegionQueryKind,
    pub text: String,
    pub status: RegionStatus,
    pub boxes: u32,
    /// 并入其它查询的条目的框数（较早的提议没有这一项：按 0 读取）
    #[serde(default)]
    pub merged: u32,
}

/// 契约 `ItemsSignals`。较早的提议没有 merged_boxes 与 overlap_pairs：按 0 与空读取。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemsSignals {
    pub queries: Vec<RegionQuerySignal>,
    pub truncated_queries: u32,
    pub not_located: Vec<String>,
    pub dropped_boxes: u32,
    pub dropped_results: u32,
    #[serde(default)]
    pub merged_boxes: u32,
    #[serde(default)]
    pub overlap_pairs: Vec<RegionOverlapPair>,
}

/// 分歧数的上限（契约 `NlSignals.disagreements_outside_base`）。
pub const MAX_OUTSIDE_DISAGREEMENTS: usize = 32;

/// 分歧的归属：词条在写入后的基准 tags 中的，各成一个 tags 提议的 remove 条目（没有置信度、带理由）；
/// 其余放进 NL 提议的信号（至多 32 个）。同名的只取第一个。
pub fn split_disagreements(
    written_tags: &[String],
    disagreements: &[(String, String)],
) -> (Vec<ProposalEntry>, Vec<NlDisagreement>) {
    let mut removes: Vec<ProposalEntry> = Vec::new();
    let mut outside: Vec<NlDisagreement> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (term, reason) in disagreements {
        if !seen.insert(term.as_str()) {
            continue;
        }
        let reason: String = reason.chars().take(MAX_REASON_CHARS).collect();
        if written_tags.iter().any(|t| t == term) {
            let reason = (!reason.is_empty()).then_some(reason);
            removes.push(ProposalEntry::remove(term, None, reason.as_deref()));
        } else if outside.len() < MAX_OUTSIDE_DISAGREEMENTS {
            outside.push(NlDisagreement {
                term: term.clone(),
                reason,
            });
        }
    }
    (removes, outside)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EntryOp, EntryValue};

    #[test]
    fn provider_ids() {
        assert_eq!(
            llm_provider_id("local", "qwen2.5vl-7b"),
            "llm:local/qwen2.5vl-7b"
        );
        assert_eq!(
            parse_llm_provider_id("llm:local/qwen2.5vl-7b"),
            Some(("local", "qwen2.5vl-7b"))
        );
        for bad in [
            "llm:local",
            "llm:/x",
            "llm:Local/x",
            "region:x",
            "llm:a/b/c",
        ] {
            assert_eq!(parse_llm_provider_id(bad), None, "{bad}");
        }
        assert_eq!(parse_region_provider_id("region:la"), Some("la"));
        assert_eq!(parse_region_provider_id("region:"), None);
        assert_eq!(region_provider_id("la"), "region:la");
    }

    #[test]
    fn params_hashes_change_with_parameters() {
        let r = RegionRunSpec {
            provider: "region:la".into(),
            localizable_terms: true,
            custom: vec![],
            fixed: vec![RegionQueryKind::Watermark],
            max_boxes_per_query: 4,
            merge_related: true,
            overlap_iou: 0.8,
        };
        assert_eq!(r.params_hash(1280).len(), 64);
        assert_eq!(r.params_hash(1280), r.clone().params_hash(1280));
        for other in [
            RegionRunSpec {
                max_boxes_per_query: 5,
                ..r.clone()
            },
            RegionRunSpec {
                merge_related: false,
                ..r.clone()
            },
            RegionRunSpec {
                overlap_iou: 0.85,
                ..r.clone()
            },
        ] {
            assert_ne!(r.params_hash(1280), other.params_hash(1280), "{other:?}");
        }
        // 不合并时 IoU 下限不进入参数：只有 merge_related 为 false
        let off = RegionRunSpec {
            merge_related: false,
            ..r.clone()
        };
        assert_eq!(
            off.params_hash(1280),
            RegionRunSpec {
                overlap_iou: 0.5,
                ..off.clone()
            }
            .params_hash(1280)
        );
        let mut hashed = serde_json::to_value(&off).unwrap();
        hashed.as_object_mut().unwrap().remove("overlap_iou");
        hashed["max_image_edge"] = 1280.into();
        assert_eq!(off.params_hash(1280), params_hash(&hashed));
        // 不查询可定位词条时没有可合并的查询：两个参数都不进入
        let fixed_only = RegionRunSpec {
            localizable_terms: false,
            ..r.clone()
        };
        for other in [
            RegionRunSpec {
                merge_related: false,
                ..fixed_only.clone()
            },
            RegionRunSpec {
                overlap_iou: 0.5,
                ..fixed_only.clone()
            },
        ] {
            assert_eq!(fixed_only.params_hash(1280), other.params_hash(1280));
        }
        let mut hashed = serde_json::to_value(&fixed_only).unwrap();
        let o = hashed.as_object_mut().unwrap();
        o.remove("merge_related");
        o.remove("overlap_iou");
        hashed["max_image_edge"] = 1280.into();
        assert_eq!(fixed_only.params_hash(1280), params_hash(&hashed));
        assert_ne!(
            r.params_hash(1280),
            r.params_hash(1024),
            "实际使用的长边上限"
        );
        let d = DescriptionRunSpec {
            provider: "llm:local/qwen".into(),
            character: true,
            localizable: true,
            other_general: true,
            regions: true,
            max_reference_terms: 48,
            prompt: PromptRef::builtin(PromptPurpose::AcquireDescription),
        };
        assert_eq!(d.names(), ("local", "qwen"));
        let sha = crate::prompt::body_sha256(crate::prompt::desc::BUILTIN_BODY);
        let base = d.params_hash(&sha, JsonMode::JsonSchema, 1568, 4096);
        assert_eq!(
            base,
            d.clone()
                .params_hash(&sha, JsonMode::JsonSchema, 1568, 4096)
        );
        for other in [
            DescriptionRunSpec {
                regions: false,
                ..d.clone()
            }
            .params_hash(&sha, JsonMode::JsonSchema, 1568, 4096),
            d.params_hash(&sha, JsonMode::JsonObject, 1568, 4096),
            d.params_hash(&sha, JsonMode::JsonSchema, 1024, 4096),
            d.params_hash(&sha, JsonMode::JsonSchema, 1568, 2048),
            // 正文的内容不同
            d.params_hash(
                &crate::prompt::body_sha256("Be brief."),
                JsonMode::JsonSchema,
                1568,
                4096,
            ),
        ] {
            assert_ne!(base, other);
        }
        // 只计正文的内容：引用的预设与版本号（以及名称）不进入参数
        let user = DescriptionRunSpec {
            prompt: PromptRef {
                preset: crate::prompt::PresetId::parse("01J00000000000000000000000").unwrap(),
                version: Some(3),
            },
            ..d.clone()
        };
        assert_eq!(
            user.params_hash(&sha, JsonMode::JsonSchema, 1568, 4096),
            base,
            "内容相同的两个预设参数相同"
        );
        // 任务参数中省略 prompt 时为内置预设
        let parsed: DescriptionRunSpec = serde_json::from_value(serde_json::json!({
            "provider": "llm:local/qwen", "character": true, "localizable": true,
            "other_general": true, "regions": true, "max_reference_terms": 48
        }))
        .unwrap();
        assert_eq!(parsed, d);
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            serde_json::json!({"provider": "region:la", "localizable_terms": true, "custom": [],
                "fixed": ["watermark"], "max_boxes_per_query": 4, "merge_related": true,
                "overlap_iou": 0.8})
        );
        // 较早的任务参数没有合并的两项：取契约的默认值
        let older: RegionRunSpec = serde_json::from_value(serde_json::json!({
            "provider": "region:la", "localizable_terms": true, "custom": [],
            "fixed": ["watermark"], "max_boxes_per_query": 4
        }))
        .unwrap();
        assert_eq!(older, r);
    }

    #[test]
    fn older_items_signals_read_with_defaults() {
        let older: ItemsSignals = serde_json::from_value(serde_json::json!({
            "queries": [{"kind": "term", "text": "bow", "status": "ok", "boxes": 1}],
            "truncated_queries": 0, "not_located": [], "dropped_boxes": 0, "dropped_results": 0
        }))
        .unwrap();
        assert_eq!(older.queries[0].merged, 0);
        assert_eq!(older.merged_boxes, 0);
        assert!(older.overlap_pairs.is_empty());
        // 新的字段总是写出
        let v = serde_json::to_value(&older).unwrap();
        assert_eq!(v["queries"][0]["merged"], 0);
        assert_eq!(v["merged_boxes"], 0);
        assert_eq!(v["overlap_pairs"], serde_json::json!([]));
    }

    #[test]
    fn disagreements_go_to_tags_or_signals() {
        let tags = vec!["hat".to_string(), "scarf".to_string()];
        let long = "r".repeat(400);
        let (removes, outside) = split_disagreements(
            &tags,
            &[
                ("hat".into(), "no hat is visible".into()),
                ("glasses".into(), long.clone()),
                ("hat".into(), "again".into()),
                ("scarf".into(), String::new()),
            ],
        );
        assert_eq!(removes.len(), 2);
        assert_eq!(removes[0].key, "remove:hat");
        assert_eq!(removes[0].op, EntryOp::Remove);
        assert_eq!(
            removes[0].value,
            EntryValue::Tag {
                tag: "hat".into(),
                confidence: None,
                reason: Some("no hat is visible".into())
            }
        );
        assert_eq!(removes[1].confidence(), None);
        assert_eq!(outside.len(), 1);
        assert_eq!(outside[0].term, "glasses");
        assert_eq!(outside[0].reason.chars().count(), MAX_REASON_CHARS);
    }
}
