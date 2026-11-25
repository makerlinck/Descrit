//! 提议：条目的计算、满足与状态推导（docs/02 §4、M2a 计划 §3.5.4）。

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::{AssetId, BaselineContent, DomainError, ProposalId, Rating, Timestamp};

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalKind {
    Tags,
    Nl,
    Items,
    Rating,
}

impl ProposalKind {
    pub const ALL: [ProposalKind; 4] = [Self::Tags, Self::Nl, Self::Items, Self::Rating];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tags => "tags",
            Self::Nl => "nl",
            Self::Items => "items",
            Self::Rating => "rating",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    Pending,
    Applied,
    Accepted,
    Rejected,
    Superseded,
}

impl ProposalStatus {
    pub const ALL: [ProposalStatus; 5] = [
        Self::Pending,
        Self::Applied,
        Self::Accepted,
        Self::Rejected,
        Self::Superseded,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Applied => "applied",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
            Self::Superseded => "superseded",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryResolution {
    Open,
    Accepted,
    Rejected,
    Applied,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryOp {
    Add,
    Remove,
    Set,
}

/// 提议的一个条目（`entries_json` 中的形状：契约 `TagProposalEntry` / `RatingProposalEntry` 去掉 category）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposalEntry {
    pub key: String,
    pub op: EntryOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<Rating>,
    pub confidence: f64,
    pub resolution: EntryResolution,
}

/// 置信度保留 4 位小数存储。
pub fn round_confidence(v: f64) -> f64 {
    ((v * 10_000.0).round() / 10_000.0).clamp(0.0, 1.0)
}

impl ProposalEntry {
    pub fn add(tag: &str, confidence: f64) -> Self {
        Self {
            key: format!("add:{tag}"),
            op: EntryOp::Add,
            tag: Some(tag.to_string()),
            rating: None,
            confidence: round_confidence(confidence),
            resolution: EntryResolution::Open,
        }
    }

    pub fn remove(tag: &str, confidence: f64) -> Self {
        Self {
            key: format!("remove:{tag}"),
            op: EntryOp::Remove,
            tag: Some(tag.to_string()),
            rating: None,
            confidence: round_confidence(confidence),
            resolution: EntryResolution::Open,
        }
    }

    pub fn set(rating: Rating, confidence: f64) -> Self {
        Self {
            key: "set".into(),
            op: EntryOp::Set,
            tag: None,
            rating: Some(rating),
            confidence: round_confidence(confidence),
            resolution: EntryResolution::Open,
        }
    }

    pub fn is_open(&self) -> bool {
        self.resolution == EntryResolution::Open
    }

    /// 「满足」：add 的 tag 在基准 tags 中；remove 的 tag 不在；set 的值等于基准 rating。
    pub fn satisfied_by(&self, content: &BaselineContent) -> bool {
        match self.op {
            EntryOp::Add => self
                .tag
                .as_ref()
                .is_some_and(|t| content.tags.iter().any(|x| x == t)),
            EntryOp::Remove => self
                .tag
                .as_ref()
                .is_some_and(|t| !content.tags.iter().any(|x| x == t)),
            EntryOp::Set => self.rating.is_some() && content.rating == self.rating,
        }
    }
}

/// 提议状态由条目推出：还有 open 条目为 pending；没有时至少一条 accepted 为 accepted，否则为 rejected。
pub fn derive_status(entries: &[ProposalEntry]) -> ProposalStatus {
    if entries.iter().any(ProposalEntry::is_open) {
        ProposalStatus::Pending
    } else if entries
        .iter()
        .any(|e| e.resolution == EntryResolution::Accepted)
    {
        ProposalStatus::Accepted
    } else {
        ProposalStatus::Rejected
    }
}

/// rating 提议的四项分数（契约 `RatingScores`）。
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RatingScores {
    pub general: f64,
    pub sensitive: f64,
    pub questionable: f64,
    pub explicit: f64,
}

impl RatingScores {
    pub fn get(&self, rating: Rating) -> f64 {
        match rating {
            Rating::General => self.general,
            Rating::Sensitive => self.sensitive,
            Rating::Questionable => self.questionable,
            Rating::Explicit => self.explicit,
        }
    }

    /// 四项中的最大者（并列时取前者：general、sensitive、questionable、explicit）。
    pub fn top(&self) -> (Rating, f64) {
        Rating::ALL.into_iter().map(|r| (r, self.get(r))).fold(
            (Rating::General, f64::NEG_INFINITY),
            |best, cur| {
                if cur.1 > best.1 { cur } else { best }
            },
        )
    }

    pub fn rounded(&self) -> Self {
        Self {
            general: round_confidence(self.general),
            sensitive: round_confidence(self.sensitive),
            questionable: round_confidence(self.questionable),
            explicit: round_confidence(self.explicit),
        }
    }
}

/// tags 提议的条目：`provider` 为提供方给出的（名称, 置信度），名称已清理、已按别名解析、已按阈值取舍。
/// 基准中没有的标签各产生一个 add 条目（同名取最高置信度），按置信度降序、同分按名称升序。
pub fn tag_entries(base_tags: &[String], provider: &[(String, f64)]) -> Vec<ProposalEntry> {
    let base: HashSet<&str> = base_tags.iter().map(String::as_str).collect();
    let mut best: HashMap<&str, f64> = HashMap::new();
    for (name, conf) in provider {
        if base.contains(name.as_str()) {
            continue;
        }
        let e = best.entry(name.as_str()).or_insert(*conf);
        if *conf > *e {
            *e = *conf;
        }
    }
    let mut out: Vec<(&str, f64)> = best.into_iter().collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    out.into_iter()
        .map(|(name, conf)| ProposalEntry::add(name, conf))
        .collect()
}

/// rating 提议的条目：四项分数的最大者与基准不同时产生一个 set 条目。
pub fn rating_entry(base: Option<Rating>, scores: &RatingScores) -> Option<ProposalEntry> {
    let (top, conf) = scores.top();
    (base != Some(top)).then(|| ProposalEntry::set(top, conf))
}

/// 去掉上一条提议中已被拒绝的条目（同一模型、同一参数的结论不再打扰用户）。
pub fn drop_rejected(
    entries: Vec<ProposalEntry>,
    previous: &[ProposalEntry],
) -> Vec<ProposalEntry> {
    let rejected: HashSet<&str> = previous
        .iter()
        .filter(|e| e.resolution == EntryResolution::Rejected)
        .map(|e| e.key.as_str())
        .collect();
    entries
        .into_iter()
        .filter(|e| !rejected.contains(e.key.as_str()))
        .collect()
}

/// 条目 key 集合是否与上一条提议的 open 条目相同。
pub fn same_open_keys(entries: &[ProposalEntry], previous: &[ProposalEntry]) -> bool {
    let a: HashSet<&str> = entries.iter().map(|e| e.key.as_str()).collect();
    let b: HashSet<&str> = previous
        .iter()
        .filter(|e| e.is_open())
        .map(|e| e.key.as_str())
        .collect();
    a == b
}

/// 一条提议（按资源 × 提供方 × 类型）。
#[derive(Clone, Debug, PartialEq)]
pub struct Proposal {
    pub id: ProposalId,
    pub asset_id: AssetId,
    pub provider: String,
    pub provider_version: String,
    pub params_hash: String,
    pub kind: ProposalKind,
    /// 提供方输出：高于阈值的标签与置信度、rating 的四项分数
    pub payload_json: String,
    pub entries: Vec<ProposalEntry>,
    pub base_revision: u64,
    pub status: ProposalStatus,
    pub created_at: Timestamp,
    pub closed_at: Option<Timestamp>,
}

impl Proposal {
    pub fn open_entries(&self) -> usize {
        self.entries.iter().filter(|e| e.is_open()).count()
    }

    /// 仍待处理的条目数：pending 时为 open 条目数，其它状态为 0。superseded 的提议保留 open 条目
    /// （契约的 `EntryResolution` 没有 superseded，接口照原样返回），但它们已不再处理。
    /// 存储层的 `open_entries` 列存这个值。
    pub fn pending_entries(&self) -> usize {
        if self.status == ProposalStatus::Pending {
            self.open_entries()
        } else {
            0
        }
    }

    /// 可以存储：pending 当且仅当还有待处理的条目（与 schema 中 proposals 的 CHECK 相同）。
    pub fn is_consistent(&self) -> bool {
        (self.status == ProposalStatus::Pending) == (self.pending_entries() > 0)
    }

    /// 条目处理后重新推出状态（只对 pending 的提议）；结束时记录关闭时间。
    pub fn settle(&mut self, now: Timestamp) {
        if self.status != ProposalStatus::Pending {
            return;
        }
        self.status = derive_status(&self.entries);
        if self.status != ProposalStatus::Pending {
            self.closed_at = Some(now);
        }
    }

    /// 被同一提供方的新结果替代，或基准被回退 / 清空。open 条目保持 open（不再处理）。
    pub fn supersede(&mut self, now: Timestamp) {
        if self.status == ProposalStatus::Pending {
            self.status = ProposalStatus::Superseded;
            self.closed_at = Some(now);
        }
    }

    /// 拒绝条目：`keys` 为 None 时拒绝全部 open 条目。不存在的 key 为错误（`path` 指向它）；
    /// 已不是 open 的条目忽略。返回是否有条目状态变化。
    pub fn reject(&mut self, keys: Option<&[String]>, path: &str) -> Result<bool, DomainError> {
        if let Some(keys) = keys
            && let Some((i, k)) = keys
                .iter()
                .enumerate()
                .find(|(_, k)| !self.entries.iter().any(|e| &e.key == *k))
        {
            return Err(DomainError::InvalidAt {
                path: format!("{path}[{i}]"),
                message: format!("proposal {} has no entry {k}", self.id),
            });
        }
        let mut changed = false;
        for e in &mut self.entries {
            let selected = keys.is_none_or(|keys| keys.contains(&e.key));
            if selected && e.is_open() {
                e.resolution = EntryResolution::Rejected;
                changed = true;
            }
        }
        Ok(changed)
    }

    /// 人工保存时：被新内容满足的 open 条目记为 accepted。返回是否有条目被接受。
    pub fn accept_satisfied(&mut self, content: &BaselineContent) -> bool {
        let mut accepted = false;
        for e in &mut self.entries {
            if e.is_open() && e.satisfied_by(content) {
                e.resolution = EntryResolution::Accepted;
                accepted = true;
            }
        }
        accepted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn proposal(entries: Vec<ProposalEntry>) -> Proposal {
        Proposal {
            id: ProposalId(ulid::Ulid(1)),
            asset_id: AssetId::from_digest(&[1; 32]),
            provider: "builtin:wd14".into(),
            provider_version: "m@abc".into(),
            params_hash: "h".into(),
            kind: ProposalKind::Tags,
            payload_json: "{}".into(),
            entries,
            base_revision: 0,
            status: ProposalStatus::Pending,
            created_at: Timestamp::from_unix_millis(0),
            closed_at: None,
        }
    }

    #[test]
    fn tag_entries_only_add_missing_tags_by_confidence() {
        let e = tag_entries(
            &s(&["1girl"]),
            &[
                ("1girl".into(), 0.99),
                ("solo".into(), 0.8),
                ("smile".into(), 0.9),
                ("solo".into(), 0.85),
                ("blush".into(), 0.9),
            ],
        );
        let keys: Vec<&str> = e.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(keys, vec!["add:blush", "add:smile", "add:solo"]);
        assert_eq!(e[2].confidence, 0.85);
        assert!(e.iter().all(|e| e.op == EntryOp::Add && e.is_open()));
    }

    #[test]
    fn rating_entry_takes_the_top_score() {
        let scores = RatingScores {
            general: 0.1,
            sensitive: 0.7,
            questionable: 0.15,
            explicit: 0.05,
        };
        let e = rating_entry(Some(Rating::General), &scores).unwrap();
        assert_eq!((e.key.as_str(), e.rating), ("set", Some(Rating::Sensitive)));
        assert!(rating_entry(Some(Rating::Sensitive), &scores).is_none());
        assert!(rating_entry(None, &scores).is_some());
    }

    #[test]
    fn satisfaction_and_status() {
        let content = BaselineContent {
            tags: s(&["a"]),
            nl: None,
            rating: Some(Rating::General),
            items: vec![],
        };
        assert!(ProposalEntry::add("a", 0.5).satisfied_by(&content));
        assert!(!ProposalEntry::add("b", 0.5).satisfied_by(&content));
        assert!(ProposalEntry::remove("b", 0.5).satisfied_by(&content));
        assert!(!ProposalEntry::remove("a", 0.5).satisfied_by(&content));
        assert!(ProposalEntry::set(Rating::General, 0.5).satisfied_by(&content));

        let mut p = proposal(vec![
            ProposalEntry::add("a", 0.9),
            ProposalEntry::add("b", 0.8),
            ProposalEntry::add("c", 0.7),
        ]);
        assert!(p.reject(Some(&s(&["add:b"])), "reject[0].keys").unwrap());
        assert!(p.accept_satisfied(&content));
        p.settle(Timestamp::from_unix_millis(5));
        assert_eq!(p.status, ProposalStatus::Pending, "add:c 仍是 open");
        assert_eq!(p.open_entries(), 1);
        assert!(
            matches!(p.reject(Some(&s(&["add:zzz"])), "keys"), Err(DomainError::InvalidAt { path, .. }) if path == "keys[0]")
        );
        assert!(
            !p.reject(Some(&s(&["add:a"])), "keys").unwrap(),
            "已不是 open 的条目忽略"
        );
        p.reject(None, "keys").unwrap();
        p.settle(Timestamp::from_unix_millis(6));
        assert_eq!(p.status, ProposalStatus::Accepted);
        assert!(p.closed_at.is_some());

        let mut q = proposal(vec![ProposalEntry::add("x", 0.9)]);
        q.reject(None, "keys").unwrap();
        q.settle(Timestamp::from_unix_millis(1));
        assert_eq!(q.status, ProposalStatus::Rejected);
    }

    /// 被替代后 open 条目保持 open（接口照原样返回），但不再计为待处理：存储的 open_entries 为 0。
    #[test]
    fn superseded_proposals_keep_open_entries_but_none_are_pending() {
        let mut p = proposal(vec![
            ProposalEntry::add("a", 0.9),
            ProposalEntry::add("b", 0.8),
        ]);
        assert!(p.is_consistent());
        assert_eq!((p.open_entries(), p.pending_entries()), (2, 2));
        p.supersede(Timestamp::from_unix_millis(3));
        assert_eq!(p.status, ProposalStatus::Superseded);
        assert_eq!(p.closed_at, Some(Timestamp::from_unix_millis(3)));
        assert_eq!((p.open_entries(), p.pending_entries()), (2, 0));
        assert!(p.is_consistent());
        // 已结束的提议不再被替代
        p.supersede(Timestamp::from_unix_millis(4));
        assert_eq!(p.closed_at, Some(Timestamp::from_unix_millis(3)));

        // pending 却没有 open 条目：不一致（存储层拒绝）
        let mut q = proposal(vec![ProposalEntry::add("x", 0.9)]);
        q.entries[0].resolution = EntryResolution::Rejected;
        assert!(!q.is_consistent());
        q.settle(Timestamp::from_unix_millis(5));
        assert!(q.is_consistent());
    }

    #[test]
    fn rejected_entries_are_dropped_and_open_keys_compared() {
        let mut prev = vec![ProposalEntry::add("a", 0.9), ProposalEntry::add("b", 0.8)];
        prev[1].resolution = EntryResolution::Rejected;
        let fresh = vec![ProposalEntry::add("a", 0.91), ProposalEntry::add("b", 0.8)];
        let kept = drop_rejected(fresh, &prev);
        assert_eq!(kept.len(), 1);
        assert!(same_open_keys(&kept, &prev));
        assert!(!same_open_keys(&[], &prev));
    }

    #[test]
    fn entry_json_shape() {
        let v = serde_json::to_value(ProposalEntry::add("x", 0.123_456)).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"key":"add:x","op":"add","tag":"x","confidence":0.1235,"resolution":"open"})
        );
        let v = serde_json::to_value(ProposalEntry::set(Rating::Explicit, 0.5)).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"key":"set","op":"set","rating":"explicit","confidence":0.5,"resolution":"open"})
        );
    }
}
