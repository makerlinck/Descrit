//! LLM 画面描述自动填入 nl 的最低门槛（docs/02 §4.2）。只决定直接填入还是进入待审，不是质量评分。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{DomainError, NlLink, NlVerdict};

/// 门槛的设置（契约 `NlGateSettings`，存在 settings 的 `nl_gate` 键下）。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NlGateSettings {
    pub min_chars: u32,
    pub max_chars: u32,
    pub max_unaligned_ratio: f64,
    pub min_reference_coverage: f64,
}

impl Default for NlGateSettings {
    fn default() -> Self {
        Self {
            min_chars: 40,
            max_chars: 4000,
            max_unaligned_ratio: 0.25,
            min_reference_coverage: 0.5,
        }
    }
}

/// 字符数的上限（与 nl 的上限相同）。
pub const GATE_MAX_CHARS: u32 = 10_000;

impl NlGateSettings {
    /// 各字段的范围（min_chars 0..=10000、max_chars 1..=10000、两个比例 0..=1）与 max_chars ≥ min_chars。
    pub fn validate(&self) -> Result<(), DomainError> {
        let at = |path: &str, message: &str| DomainError::InvalidAt {
            path: format!("nl_gate.{path}"),
            message: message.into(),
        };
        if self.min_chars > GATE_MAX_CHARS {
            return Err(at("min_chars", "must be in 0..=10000"));
        }
        if !(1..=GATE_MAX_CHARS).contains(&self.max_chars) {
            return Err(at("max_chars", "must be in 1..=10000"));
        }
        let ratio = |v: f64| v.is_finite() && (0.0..=1.0).contains(&v);
        if !ratio(self.max_unaligned_ratio) {
            return Err(at("max_unaligned_ratio", "must be in [0, 1]"));
        }
        if !ratio(self.min_reference_coverage) {
            return Err(at("min_reference_coverage", "must be in [0, 1]"));
        }
        if self.max_chars < self.min_chars {
            return Err(at("max_chars", "must not be less than min_chars"));
        }
        Ok(())
    }
}

/// 丢弃的模型链接（契约 `NlSignals.links_dropped`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkDrops {
    /// 片段在 NL 中找不到
    pub unaligned: u32,
    /// 引用的词条或区域无法解析
    pub unresolved: u32,
    /// 与已保留的链接部分交叉
    pub crossing: u32,
}

impl LinkDrops {
    pub fn total(&self) -> u32 {
        self.unaligned + self.unresolved + self.crossing
    }
}

/// 门槛的一项检查的名称（契约 `NlGateCheck.name`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateCheckName {
    English,
    Length,
    UnalignedRatio,
    Coverage,
}

/// 门槛的一项检查（契约 `NlGateCheck`）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateCheck {
    pub name: GateCheckName,
    pub passed: bool,
    pub value: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// 门槛的结果（契约 `NlSignals.gate`）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateResult {
    pub passed: bool,
    pub checks: Vec<GateCheck>,
}

/// 显著参考词条的个数上限：参考词条中的角色与可定位词条，按参考顺序取前 16 个。
pub const SALIENT_TERMS: usize = 16;

/// 门槛的输入。
pub struct GateInput<'a> {
    pub nl: &'a str,
    pub verdict: NlVerdict,
    /// 模型给出的链接数（丢弃之前，不含表面补链）
    pub links_total: u32,
    pub dropped: LinkDrops,
    /// 显著参考词条（已截断到 [`SALIENT_TERMS`] 个）
    pub salient_terms: &'a [String],
    /// 对齐与补链之后的全部链接（model 与 surface）
    pub links: &'a [NlLink],
}

/// 显著参考词条中出现在任一链接里的（按参考顺序）。
pub fn covered_terms(salient: &[String], links: &[NlLink]) -> Vec<String> {
    let linked: HashSet<&str> = links
        .iter()
        .flat_map(|l| l.terms.iter().map(String::as_str))
        .collect();
    salient
        .iter()
        .filter(|t| linked.contains(t.as_str()))
        .cloned()
        .collect()
}

/// 计算门槛的四项检查（english、length、unaligned_ratio、coverage，按这个顺序）。
pub fn evaluate_gate(settings: &NlGateSettings, input: &GateInput<'_>) -> GateResult {
    let english = GateCheck {
        name: GateCheckName::English,
        passed: input.verdict == NlVerdict::English,
        value: None,
        min: None,
        max: None,
    };
    let chars = input.nl.chars().count() as f64;
    let (min_chars, max_chars) = (f64::from(settings.min_chars), f64::from(settings.max_chars));
    let length = GateCheck {
        name: GateCheckName::Length,
        passed: min_chars <= chars && chars <= max_chars,
        value: Some(chars),
        min: Some(min_chars),
        max: Some(max_chars),
    };
    let ratio = if input.links_total == 0 {
        0.0
    } else {
        f64::from(input.dropped.total()) / f64::from(input.links_total)
    };
    let unaligned = GateCheck {
        name: GateCheckName::UnalignedRatio,
        passed: ratio <= settings.max_unaligned_ratio,
        value: Some(round4(ratio)),
        min: None,
        max: Some(settings.max_unaligned_ratio),
    };
    let salient = &input.salient_terms[..input.salient_terms.len().min(SALIENT_TERMS)];
    let coverage = if salient.is_empty() {
        GateCheck {
            name: GateCheckName::Coverage,
            passed: true,
            value: None,
            min: Some(settings.min_reference_coverage),
            max: None,
        }
    } else {
        let covered = covered_terms(salient, input.links).len() as f64;
        let value = covered / salient.len() as f64;
        GateCheck {
            name: GateCheckName::Coverage,
            passed: value >= settings.min_reference_coverage,
            value: Some(round4(value)),
            min: Some(settings.min_reference_coverage),
            max: None,
        }
    };
    let checks = vec![english, length, unaligned, coverage];
    GateResult {
        passed: checks.iter().all(|c| c.passed),
        checks,
    }
}

/// 比例保留 4 位小数（比较在取整之前进行）。
fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LinkOrigin;

    fn link(terms: &[&str], origin: LinkOrigin) -> NlLink {
        NlLink {
            span: [0, 1],
            terms: terms.iter().map(|t| t.to_string()).collect(),
            item: None,
            origin,
        }
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn settings_defaults_and_validation() {
        let d = NlGateSettings::default();
        assert_eq!(
            serde_json::to_value(d).unwrap(),
            serde_json::json!({"min_chars":40,"max_chars":4000,"max_unaligned_ratio":0.25,"min_reference_coverage":0.5})
        );
        assert!(d.validate().is_ok());
        let bad = |s: NlGateSettings, path: &str| match s.validate() {
            Err(DomainError::InvalidAt { path: p, .. }) => assert_eq!(p, path),
            other => panic!("{other:?}"),
        };
        bad(NlGateSettings { max_chars: 30, ..d }, "nl_gate.max_chars");
        bad(
            NlGateSettings {
                min_chars: 10_001,
                ..d
            },
            "nl_gate.min_chars",
        );
        bad(
            NlGateSettings {
                max_chars: 0,
                min_chars: 0,
                ..d
            },
            "nl_gate.max_chars",
        );
        bad(
            NlGateSettings {
                max_unaligned_ratio: 1.5,
                ..d
            },
            "nl_gate.max_unaligned_ratio",
        );
        bad(
            NlGateSettings {
                min_reference_coverage: f64::NAN,
                ..d
            },
            "nl_gate.min_reference_coverage",
        );
    }

    #[test]
    fn each_check_and_its_edges() {
        let s = NlGateSettings::default();
        let nl = "A girl with long hair holds a red umbrella in the rain.";
        let salient = names(&["alice", "red_umbrella", "hat", "scarf"]);
        let links = vec![
            link(&["red_umbrella"], LinkOrigin::Model),
            link(&["alice"], LinkOrigin::Surface),
        ];
        let base = GateInput {
            nl,
            verdict: NlVerdict::English,
            links_total: 4,
            dropped: LinkDrops {
                unaligned: 1,
                unresolved: 0,
                crossing: 0,
            },
            salient_terms: &salient,
            links: &links,
        };
        let r = evaluate_gate(&s, &base);
        assert!(r.passed, "{r:?}");
        let names: Vec<GateCheckName> = r.checks.iter().map(|c| c.name).collect();
        assert_eq!(
            names,
            [
                GateCheckName::English,
                GateCheckName::Length,
                GateCheckName::UnalignedRatio,
                GateCheckName::Coverage
            ]
        );
        assert_eq!(r.checks[2].value, Some(0.25), "比例等于上限时通过");
        assert_eq!(r.checks[3].value, Some(0.5), "覆盖率等于下限时通过");
        assert_eq!(covered_terms(&salient, &links), ["alice", "red_umbrella"]);

        let undetermined = evaluate_gate(
            &s,
            &GateInput {
                verdict: NlVerdict::Undetermined,
                ..base
            },
        );
        assert!(!undetermined.passed && !undetermined.checks[0].passed);
        let short = evaluate_gate(
            &s,
            &GateInput {
                nl: "A cat.",
                ..base
            },
        );
        assert!(!short.checks[1].passed);
        assert_eq!(short.checks[1].value, Some(6.0));
        let more_dropped = evaluate_gate(
            &s,
            &GateInput {
                dropped: LinkDrops {
                    unaligned: 1,
                    unresolved: 1,
                    crossing: 0,
                },
                ..base
            },
        );
        assert!(!more_dropped.checks[2].passed);
        let no_links = evaluate_gate(
            &s,
            &GateInput {
                links_total: 0,
                dropped: LinkDrops::default(),
                ..base
            },
        );
        assert_eq!(no_links.checks[2].value, Some(0.0), "没有模型链接时为 0");
        let none: Vec<String> = Vec::new();
        let no_salient = evaluate_gate(
            &s,
            &GateInput {
                salient_terms: &none,
                ..base
            },
        );
        assert!(no_salient.checks[3].passed && no_salient.checks[3].value.is_none());
        let low = evaluate_gate(
            &s,
            &GateInput {
                links: &links[..1],
                ..base
            },
        );
        assert!(!low.checks[3].passed && !low.passed);
        assert_eq!(low.checks[3].value, Some(0.25));
        // 多字节字符按字符计
        let cjk = "雨".repeat(40);
        assert!(evaluate_gate(&s, &GateInput { nl: &cjk, ..base }).checks[1].passed);
    }
}
