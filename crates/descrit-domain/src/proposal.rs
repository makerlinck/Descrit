//! 提议：条目的计算、满足与状态推导（docs/02 §4）。

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use sha2::{Digest, Sha256};

use crate::{
    AssetId, BaselineContent, BaselineItem, DomainError, NlLink, ProposalId, Rating,
    RegionQueryHit, RegionQueryKind, Timestamp,
};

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

/// 条目的内容，按提议的类型（`entries_json` 中以 `type` 区分）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum EntryValue {
    /// tags 的 add / remove：WD14 带置信度；LLM 的分歧（remove）没有置信度，带理由
    Tag {
        tag: String,
        confidence: Option<f64>,
        reason: Option<String>,
    },
    /// rating 的 set
    Rating { rating: Rating, confidence: f64 },
    /// nl 的 set：英文 NL 与它的片段链接（区间相对于这段 NL）
    Nl { nl: String, nl_links: Vec<NlLink> },
    /// items 的 add：完整的区域条目，产生它的查询与分数，并入它的其它查询，以及与它重叠而没有合并的查询的文字
    /// （较早的提议没有后两项：按空读取；为空时不写出）
    Item {
        item: BaselineItem,
        query: ItemQuery,
        score: Option<f64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        also_matched: Vec<RegionQueryHit>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        overlaps: Vec<String>,
    },
}

/// 产生区域条目的查询（契约 `ItemProposalEntry.query`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemQuery {
    pub kind: RegionQueryKind,
    pub text: String,
}

/// 提议的一个条目（`entries_json` 中的一项）。`key` 在提议内唯一：`add:<tag>`、`remove:<tag>`、`set`
/// （rating）、`set:<NL 的 SHA-256 前 16 位十六进制>`（nl）、`add:<item_id>`（items）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposalEntry {
    pub key: String,
    pub op: EntryOp,
    pub resolution: EntryResolution,
    pub value: EntryValue,
}

/// 置信度保留 4 位小数存储。
pub fn round_confidence(v: f64) -> f64 {
    ((v * 10_000.0).round() / 10_000.0).clamp(0.0, 1.0)
}

/// 分歧理由的最大字符数（契约 `TagProposalEntry.reason`）。
pub const MAX_REASON_CHARS: usize = 300;

/// nl 条目的 key：`set:` 加 nl 的 SHA-256 前 16 位十六进制。
pub fn nl_entry_key(nl: &str) -> String {
    let digest = Sha256::digest(nl.as_bytes());
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("set:{hex}")
}

impl ProposalEntry {
    fn open(key: String, op: EntryOp, value: EntryValue) -> Self {
        Self {
            key,
            op,
            resolution: EntryResolution::Open,
            value,
        }
    }

    /// tags 的 add（带置信度）。
    pub fn add(tag: &str, confidence: f64) -> Self {
        Self::open(
            format!("add:{tag}"),
            EntryOp::Add,
            EntryValue::Tag {
                tag: tag.to_string(),
                confidence: Some(round_confidence(confidence)),
                reason: None,
            },
        )
    }

    /// tags 的 remove。LLM 的分歧没有置信度（None），理由截断到 300 个字符。
    pub fn remove(tag: &str, confidence: Option<f64>, reason: Option<&str>) -> Self {
        Self::open(
            format!("remove:{tag}"),
            EntryOp::Remove,
            EntryValue::Tag {
                tag: tag.to_string(),
                confidence: confidence.map(round_confidence),
                reason: reason.map(|r| r.chars().take(MAX_REASON_CHARS).collect()),
            },
        )
    }

    /// rating 的 set。
    pub fn set(rating: Rating, confidence: f64) -> Self {
        Self::open(
            "set".into(),
            EntryOp::Set,
            EntryValue::Rating {
                rating,
                confidence: round_confidence(confidence),
            },
        )
    }

    /// nl 的 set（key 为内容哈希）。
    pub fn nl(nl: &str, nl_links: Vec<NlLink>) -> Self {
        Self::open(
            nl_entry_key(nl),
            EntryOp::Set,
            EntryValue::Nl {
                nl: nl.to_string(),
                nl_links,
            },
        )
    }

    /// items 的 add（key 为 `add:<item_id>`）。分数（含并入的查询的分数）保留 4 位小数。
    pub fn item(
        item: BaselineItem,
        query: ItemQuery,
        score: Option<f64>,
        also_matched: Vec<RegionQueryHit>,
        overlaps: Vec<String>,
    ) -> Self {
        Self::open(
            format!("add:{}", item.id),
            EntryOp::Add,
            EntryValue::Item {
                item,
                query,
                score: score.map(round_confidence),
                also_matched: also_matched
                    .into_iter()
                    .map(|h| RegionQueryHit {
                        score: h.score.map(round_confidence),
                        ..h
                    })
                    .collect(),
                overlaps,
            },
        )
    }

    pub fn is_open(&self) -> bool {
        self.resolution == EntryResolution::Open
    }

    /// tags 条目的词条名。
    pub fn tag(&self) -> Option<&str> {
        match &self.value {
            EntryValue::Tag { tag, .. } => Some(tag),
            _ => None,
        }
    }

    /// tags 与 rating 条目的置信度。
    pub fn confidence(&self) -> Option<f64> {
        match &self.value {
            EntryValue::Tag { confidence, .. } => *confidence,
            EntryValue::Rating { confidence, .. } => Some(*confidence),
            _ => None,
        }
    }

    pub fn rating(&self) -> Option<Rating> {
        match &self.value {
            EntryValue::Rating { rating, .. } => Some(*rating),
            _ => None,
        }
    }

    /// 「满足」：tags 的 add 的 tag 在基准 tags 中、remove 的不在；rating 的 set 等于基准 rating；nl 的 set
    /// 等于基准 nl；items 的 add 的条目 id 在基准 items 中（接受后调整过 bbox 或文字也算）。
    pub fn satisfied_by(&self, content: &BaselineContent) -> bool {
        match (&self.value, self.op) {
            (EntryValue::Tag { tag, .. }, EntryOp::Add) => content.tags.iter().any(|x| x == tag),
            (EntryValue::Tag { tag, .. }, EntryOp::Remove) => {
                !content.tags.iter().any(|x| x == tag)
            }
            (EntryValue::Rating { rating, .. }, _) => content.rating == Some(*rating),
            (EntryValue::Nl { nl, .. }, _) => content.nl.as_deref() == Some(nl.as_str()),
            (EntryValue::Item { item, .. }, _) => content.items.iter().any(|i| i.id == item.id),
            (EntryValue::Tag { .. }, EntryOp::Set) => false,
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

    /// 显式接受条目（人工提交的 `accept`）：不存在的 key 为错误（`path` 指向它）；已不是 open 的条目忽略。
    /// 返回是否有条目状态变化。
    pub fn accept(&mut self, keys: &[String], path: &str) -> Result<bool, DomainError> {
        if let Some((i, k)) = keys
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
            if keys.contains(&e.key) && e.is_open() {
                e.resolution = EntryResolution::Accepted;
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
        assert_eq!(e[2].confidence(), Some(0.85));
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
        assert_eq!(
            (e.key.as_str(), e.rating()),
            ("set", Some(Rating::Sensitive))
        );
        assert!(rating_entry(Some(Rating::Sensitive), &scores).is_none());
        assert!(rating_entry(None, &scores).is_some());
    }

    #[test]
    fn satisfaction_and_status() {
        let item = |id: &str| BaselineItem {
            id: id.into(),
            label: crate::ItemLabel::Object,
            text: "x".into(),
            content: None,
            bbox: [-1.0, -1.0, 1.0, 1.0],
            terms: vec![],
        };
        let content = BaselineContent {
            tags: s(&["a"]),
            nl: Some("A cat.".into()),
            nl_links: vec![],
            rating: Some(Rating::General),
            items: vec![item("it_1")],
        };
        assert!(ProposalEntry::add("a", 0.5).satisfied_by(&content));
        assert!(!ProposalEntry::add("b", 0.5).satisfied_by(&content));
        assert!(ProposalEntry::remove("b", None, Some("no b")).satisfied_by(&content));
        assert!(!ProposalEntry::remove("a", Some(0.5), None).satisfied_by(&content));
        assert!(ProposalEntry::set(Rating::General, 0.5).satisfied_by(&content));
        assert!(ProposalEntry::nl("A cat.", vec![]).satisfied_by(&content));
        assert!(!ProposalEntry::nl("A dog.", vec![]).satisfied_by(&content));
        let query = ItemQuery {
            kind: RegionQueryKind::Custom,
            text: "cat".into(),
        };
        let mut moved = item("it_1");
        moved.bbox = [-5.0, -5.0, 5.0, 5.0];
        assert!(
            ProposalEntry::item(moved, query.clone(), None, vec![], vec![]).satisfied_by(&content),
            "按 id 判断：调整过 bbox 也算满足"
        );
        assert!(
            !ProposalEntry::item(item("it_2"), query, Some(0.3), vec![], vec![])
                .satisfied_by(&content)
        );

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
            serde_json::json!({"key":"add:x","op":"add","resolution":"open",
                "value":{"type":"tag","tag":"x","confidence":0.1235,"reason":null}})
        );
        let v = serde_json::to_value(ProposalEntry::set(Rating::Explicit, 0.5)).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"key":"set","op":"set","resolution":"open",
                "value":{"type":"rating","rating":"explicit","confidence":0.5}})
        );
        let long = "r".repeat(400);
        let e = ProposalEntry::remove("x", None, Some(&long));
        match &e.value {
            EntryValue::Tag { reason, .. } => {
                assert_eq!(reason.as_ref().unwrap().chars().count(), MAX_REASON_CHARS)
            }
            other => panic!("{other:?}"),
        }
        // 往返
        for e in [
            ProposalEntry::add("x", 0.5),
            e,
            ProposalEntry::nl("A cat.", vec![]),
        ] {
            let back: ProposalEntry =
                serde_json::from_value(serde_json::to_value(&e).unwrap()).unwrap();
            assert_eq!(back, e);
        }
        // nl 的 key：sha256("A cat.") 的前 16 位十六进制
        assert_eq!(
            nl_entry_key("A cat."),
            format!("set:{}", &sha256_hex("A cat.")[..16])
        );
    }

    #[test]
    fn item_entries_with_and_without_matches() {
        let item = BaselineItem {
            id: "it_1".into(),
            label: crate::ItemLabel::Object,
            text: "blue bow".into(),
            content: None,
            bbox: [0.0, 0.0, 10.0, 10.0],
            terms: vec!["blue_bow".into(), "bow".into()],
        };
        let query = ItemQuery {
            kind: RegionQueryKind::Term,
            text: "blue bow".into(),
        };
        let merged = ProposalEntry::item(
            item.clone(),
            query.clone(),
            Some(0.9),
            vec![RegionQueryHit {
                text: "bow".into(),
                score: Some(0.123_456),
            }],
            vec!["red bow".into()],
        );
        let v = serde_json::to_value(&merged).unwrap();
        assert_eq!(
            v["value"]["also_matched"],
            serde_json::json!([{"text": "bow", "score": 0.1235}])
        );
        assert_eq!(v["value"]["overlaps"], serde_json::json!(["red bow"]));
        let back: ProposalEntry = serde_json::from_value(v).unwrap();
        assert_eq!(back, merged);
        // 为空时不写出；较早的提议没有这两项：按空读取
        let plain = ProposalEntry::item(item, query, None, vec![], vec![]);
        let v = serde_json::to_value(&plain).unwrap();
        assert!(v["value"].get("also_matched").is_none());
        assert!(v["value"].get("overlaps").is_none());
        let back: ProposalEntry = serde_json::from_value(v).unwrap();
        assert_eq!(back, plain);
    }

    fn sha256_hex(s: &str) -> String {
        Sha256::digest(s.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    #[test]
    fn explicit_accept() {
        let mut p = proposal(vec![ProposalEntry::nl("A cat.", vec![])]);
        p.kind = ProposalKind::Nl;
        let key = p.entries[0].key.clone();
        assert!(matches!(
            p.accept(&s(&["set:0000000000000000"]), "accept[0].keys"),
            Err(DomainError::InvalidAt { path, .. }) if path == "accept[0].keys[0]"
        ));
        assert!(p.accept(std::slice::from_ref(&key), "k").unwrap());
        assert!(!p.accept(&[key], "k").unwrap(), "已不是 open 的条目忽略");
        p.settle(Timestamp::from_unix_millis(1));
        assert_eq!(p.status, ProposalStatus::Accepted);
    }
}
