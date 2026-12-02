//! 区域提供方：查询的组成，以及把 `locate` 的结果变成区域条目（docs/05 §6、`contracts/region-provider.yaml`）。纯函数。
//!
//! - 查询依次为固定查询、自定义查询、可定位词条，超过 `max_queries` 时从末尾截去；词条的查询文字为表面形式，
//!   表面形式相同的词条合并为一个查询（条目的 terms 为这几个词条）；
//! - 坐标相对于发送的图像归一化到 [0, 1]（`[x_min, y_min, x_max, y_max]`）：落在 [-0.01, 1.01] 内的值夹到 [0, 1]；
//!   超出、退化（`x_max ≤ x_min` 或 `y_max ≤ y_min`）或面积小于整图 0.05% 的框丢弃并计数；
//! - 同一查询内 IoU ≥ 0.9 的框只保留第一个；watermark 与 text 的框 IoU ≥ 0.9 时合并为一个 watermark 条目，
//!   content 取 text 的原文；border 找到任何框都只产生一个整图条目；每次至多 64 个条目，多出的丢弃并计数；
//! - 转成基准坐标（abs_centralized，yxyx，两位小数）：`[y_min·H − H/2, x_min·W − W/2, y_max·H − H/2, x_max·W − W/2]`；
//! - 条目 id 由内容确定性地生成（[`region_item_id`]），重跑时同一个框得到同一个 id，被拒绝过的框不再提出。

use std::collections::HashSet;

use sha2::{Digest, Sha256};

use crate::{
    BaselineItem, DomainError, ItemLabel, ItemQuery, MAX_ITEM_CONTENT_CHARS, ProposalEntry,
    ReferenceSize, RegionQuery, RegionQueryKind, RegionReply, RegionStatus, surface_form,
};

/// 一次结果至多产生的条目数。
pub const MAX_REGION_ITEMS: usize = 64;
/// 自定义查询的个数上限与每个的字符数上限。
pub const MAX_CUSTOM_QUERIES: usize = 16;
pub const MAX_CUSTOM_QUERY_CHARS: usize = 64;
/// 每个查询的框数上限的范围与默认值。
pub const MAX_BOXES_PER_QUERY: u32 = 16;
pub const DEFAULT_BOXES_PER_QUERY: u32 = 4;

/// 坐标允许的越界量：落在 [-0.01, 1.01] 内的值夹到 [0, 1]。
const CLAMP_MARGIN: f64 = 0.01;
/// 面积下限（占整图的比例）。
const MIN_AREA: f64 = 0.0005;
/// 去重与合并的 IoU 下限。
const DEDUP_IOU: f64 = 0.9;
/// id 的位置量化：归一化坐标乘 200 后取整。
const ID_QUANTUM: f64 = 200.0;

/// 规范化自定义查询：去掉首尾空白，1–64 个字符，不含控制字符；去掉首尾空白后重复的只保留第一个。
/// `path` 为请求中数组的路径（如 `runs[1].queries.custom`）。
pub fn normalize_custom_queries(raw: &[String], path: &str) -> Result<Vec<String>, DomainError> {
    if raw.len() > MAX_CUSTOM_QUERIES {
        return Err(DomainError::InvalidAt {
            path: path.into(),
            message: format!("at most {MAX_CUSTOM_QUERIES} custom queries"),
        });
    }
    let mut out: Vec<String> = Vec::new();
    for (i, q) in raw.iter().enumerate() {
        let q = q.trim();
        let n = q.chars().count();
        if n == 0 || n > MAX_CUSTOM_QUERY_CHARS || q.chars().any(char::is_control) {
            return Err(DomainError::InvalidAt {
                path: format!("{path}[{i}]"),
                message: format!(
                    "a custom query must be 1-{MAX_CUSTOM_QUERY_CHARS} characters without control characters"
                ),
            });
        }
        if !out.iter().any(|o| o == q) {
            out.push(q.to_string());
        }
    }
    Ok(out)
}

/// 计划中的一个查询。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedQuery {
    pub query: RegionQuery,
    /// term 查询对应的词条（表面形式相同的合并在一起）；其余为空
    pub terms: Vec<String>,
}

/// 发送的查询。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryPlan {
    pub queries: Vec<PlannedQuery>,
    /// 超过 `max_queries` 而没有发送的查询数
    pub truncated: u32,
}

/// 固定查询的查询文字（也是条目的 text，text 查询的条目 text 为空串）。
fn fixed_text(kind: RegionQueryKind) -> &'static str {
    match kind {
        RegionQueryKind::Watermark => "watermark",
        RegionQueryKind::Text => "text",
        RegionQueryKind::Border => "border",
        RegionQueryKind::Term | RegionQueryKind::Custom => "",
    }
}

/// 组成查询：固定查询（按给出的顺序，重复的忽略）、自定义查询（已规范化）、可定位词条（已排序），
/// 截断到 `max_queries`。查询 id 为 `q1`、`q2`……
pub fn plan_region_queries(
    fixed: &[RegionQueryKind],
    custom: &[String],
    terms: &[String],
    max_queries: u32,
) -> QueryPlan {
    let mut all: Vec<(RegionQueryKind, String, Vec<String>)> = Vec::new();
    for &kind in fixed {
        if kind.is_fixed() && !all.iter().any(|(k, _, _)| *k == kind) {
            all.push((kind, fixed_text(kind).to_string(), Vec::new()));
        }
    }
    for q in custom {
        all.push((RegionQueryKind::Custom, q.clone(), Vec::new()));
    }
    for name in terms {
        let text = surface_form(name);
        if text.is_empty() {
            continue;
        }
        match all
            .iter_mut()
            .find(|(k, t, _)| *k == RegionQueryKind::Term && *t == text)
        {
            Some((_, _, names)) => {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
            None => all.push((RegionQueryKind::Term, text, vec![name.clone()])),
        }
    }
    let keep = all.len().min(max_queries as usize);
    let truncated = (all.len() - keep) as u32;
    let queries = all
        .into_iter()
        .take(keep)
        .enumerate()
        .map(|(i, (kind, text, terms))| PlannedQuery {
            query: RegionQuery {
                id: format!("q{}", i + 1),
                text,
                kind,
            },
            terms,
        })
        .collect();
    QueryPlan { queries, truncated }
}

/// 一个可定位词条（排序查询用）。
#[derive(Clone, Debug, PartialEq)]
pub struct LocalizableTerm {
    pub name: String,
    pub character: bool,
    /// 本次 tagger 给出的置信度
    pub confidence: Option<f64>,
}

/// 可定位词条的查询顺序：角色在前，其余按本次 tagger 的置信度降序，没有置信度的排在最后、保持给出的顺序。
/// 同名的只取第一个。
pub fn order_localizable_terms(terms: &[LocalizableTerm]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut v: Vec<(usize, &LocalizableTerm)> = terms
        .iter()
        .filter(|t| seen.insert(t.name.as_str()))
        .enumerate()
        .collect();
    v.sort_by(|(ia, a), (ib, b)| {
        b.character
            .cmp(&a.character)
            .then_with(|| match (a.confidence, b.confidence) {
                (Some(x), Some(y)) => y.total_cmp(&x),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then(ia.cmp(ib))
    });
    v.into_iter().map(|(_, t)| t.name.clone()).collect()
}

/// 一个查询的结果（契约 `RegionQueryResult`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryOutcome {
    pub kind: RegionQueryKind,
    pub text: String,
    pub status: RegionStatus,
    /// 最终成为条目的框数
    pub boxes: u32,
    /// 提供方给出的点（只存进 payload）
    pub points: Vec<[u64; 2]>,
}

/// 一个区域条目提议。
#[derive(Clone, Debug, PartialEq)]
pub struct RegionEntry {
    pub item: BaselineItem,
    pub query: ItemQuery,
    pub score: Option<f64>,
}

impl RegionEntry {
    pub fn into_proposal_entry(self) -> ProposalEntry {
        ProposalEntry::item(self.item, self.query, self.score)
    }
}

/// 处理后的结果。
#[derive(Clone, Debug, PartialEq)]
pub struct RegionOutcome {
    /// 按查询的顺序，同一查询内按提供方给出的顺序；至多 64 个
    pub entries: Vec<RegionEntry>,
    /// 与计划中的查询一一对应
    pub queries: Vec<QueryOutcome>,
    /// 查询过但没有得到任何条目的可定位词条（出错的查询不在其中）
    pub not_located: Vec<String>,
    pub dropped_boxes: u32,
    pub dropped_results: u32,
}

impl RegionOutcome {
    /// 全部查询都出错（输出无效）。
    pub fn all_failed(&self) -> bool {
        !self.queries.is_empty() && self.queries.iter().all(|q| q.status == RegionStatus::Error)
    }
}

/// 夹到 [0, 1] 之后的归一化框 `[x0, y0, x1, y1]`；需要丢弃时为 None。
fn clamp_box(b: [f64; 4]) -> Option<[f64; 4]> {
    if b.iter()
        .any(|v| !v.is_finite() || *v < -CLAMP_MARGIN || *v > 1.0 + CLAMP_MARGIN)
    {
        return None;
    }
    let [x0, y0, x1, y1] = b.map(|v| v.clamp(0.0, 1.0));
    if x1 <= x0 || y1 <= y0 || (x1 - x0) * (y1 - y0) < MIN_AREA {
        return None;
    }
    Some([x0, y0, x1, y1])
}

fn iou(a: &[f64; 4], b: &[f64; 4]) -> f64 {
    let iw = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let ih = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    let inter = iw * ih;
    let union = (a[2] - a[0]) * (a[3] - a[1]) + (b[2] - b[0]) * (b[3] - b[1]) - inter;
    if union <= 0.0 { 0.0 } else { inter / union }
}

/// 保留两位小数；-0 归为 0。
fn round2(v: f64) -> f64 {
    let r = (v * 100.0).round() / 100.0;
    if r == 0.0 { 0.0 } else { r }
}

/// 归一化的 `[x0, y0, x1, y1]` → 基准坐标 `[y_min, x_min, y_max, x_max]`（abs_centralized，两位小数）。
pub fn to_baseline_bbox(b: [f64; 4], size: ReferenceSize) -> [f64; 4] {
    let (w, h) = (f64::from(size.width), f64::from(size.height));
    [
        round2(b[1] * h - h / 2.0),
        round2(b[0] * w - w / 2.0),
        round2(b[3] * h - h / 2.0),
        round2(b[2] * w - w / 2.0),
    ]
}

/// 基准坐标 → 相对于图像的 0–1000 整数 `[x0, y0, x1, y1]`（画面描述的参考区域）。
pub fn to_permille_box(bbox: [f64; 4], size: ReferenceSize) -> [u32; 4] {
    let (w, h) = (f64::from(size.width.max(1)), f64::from(size.height.max(1)));
    let p = |v: f64, len: f64| {
        (((v + len / 2.0) / len) * 1000.0)
            .round()
            .clamp(0.0, 1000.0) as u32
    };
    [p(bbox[1], w), p(bbox[0], h), p(bbox[3], w), p(bbox[2], h)]
}

/// 摘要作为大端无符号整数的 base36（小写，左补零到 50 位）。
fn base36(digest: &[u8]) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut n = digest.to_vec();
    let mut out = Vec::with_capacity(50);
    while n.iter().any(|&b| b != 0) {
        let mut rem = 0u32;
        for b in n.iter_mut() {
            let cur = (rem << 8) | u32::from(*b);
            *b = (cur / 36) as u8;
            rem = cur % 36;
        }
        out.push(DIGITS[rem as usize]);
    }
    while out.len() < 50 {
        out.push(b'0');
    }
    out.reverse();
    String::from_utf8(out).expect("ascii")
}

/// 区域条目的 id：`it_` 加 `sha256("<provider_version>|<label>|<查询文字>|<x0>,<y0>,<x1>,<y1>")` 的 base36 前 12 位，
/// 坐标为夹到 [0, 1] 之后的归一化坐标乘 200 取整；`seq` 大于 0 时在哈希输入后追加 `|<seq>`（id 冲突时）。
pub fn region_item_id(
    provider_version: &str,
    label: ItemLabel,
    query_text: &str,
    normalized: [f64; 4],
    seq: u32,
) -> String {
    let q = normalized.map(|v| (v * ID_QUANTUM).round() as i64);
    let mut input = format!(
        "{provider_version}|{}|{query_text}|{},{},{},{}",
        label.as_str(),
        q[0],
        q[1],
        q[2],
        q[3]
    );
    if seq > 0 {
        input.push_str(&format!("|{seq}"));
    }
    let digest = Sha256::digest(input.as_bytes());
    format!("it_{}", &base36(&digest)[..12])
}

/// 原文：去掉首尾空白，空串为 None，至多 500 个字符。
fn content_of(text: Option<&str>) -> Option<String> {
    let t = text?.trim();
    (!t.is_empty()).then(|| t.chars().take(MAX_ITEM_CONTENT_CHARS).collect())
}

/// 一个候选条目（转换坐标与分配 id 之前）。
struct Candidate {
    query: usize,
    label: ItemLabel,
    normalized: [f64; 4],
    score: Option<f64>,
    content: Option<String>,
}

/// 处理 `locate` 的结果。`base_items` 为写入时基准的条目：确定性 id 与其中 label 不同的条目同名时，
/// 在哈希输入后追加序号重新生成（同一结果内的 id 也不重复）。每个查询只取返回顺序中的前
/// `max_boxes_per_query` 个框，多出的丢弃并计入 dropped_boxes。
pub fn process_region_reply(
    plan: &QueryPlan,
    reply: &RegionReply,
    size: ReferenceSize,
    provider_version: &str,
    base_items: &[BaselineItem],
    max_boxes_per_query: u32,
) -> RegionOutcome {
    let n = plan.queries.len();
    let mut dropped_results = reply.dropped_results;
    let mut dropped_boxes = reply.invalid_boxes;
    let mut by_query: Vec<Option<&crate::RegionResult>> = vec![None; n];
    for r in &reply.results {
        match plan.queries.iter().position(|q| q.query.id == r.id) {
            Some(i) if by_query[i].is_none() => by_query[i] = Some(r),
            _ => dropped_results += 1,
        }
    }

    let mut queries: Vec<QueryOutcome> = Vec::with_capacity(n);
    let mut candidates: Vec<Candidate> = Vec::new();
    for (i, planned) in plan.queries.iter().enumerate() {
        let kind = planned.query.kind;
        let result = by_query[i];
        let status = result.map_or(RegionStatus::Error, |r| r.status);
        let points = result
            .map(|r| {
                r.points
                    .iter()
                    .filter(|p| p.iter().all(|v| v.is_finite()))
                    .map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 1000.0).round() as u64))
                    .collect()
            })
            .unwrap_or_default();
        queries.push(QueryOutcome {
            kind,
            text: planned.query.text.clone(),
            status,
            boxes: 0,
            points,
        });
        let Some(result) = result.filter(|r| r.status == RegionStatus::Ok) else {
            continue;
        };
        let mut kept: Vec<[f64; 4]> = Vec::new();
        let limit = max_boxes_per_query.max(1) as usize;
        dropped_boxes += result.boxes.len().saturating_sub(limit) as u32;
        for b in result.boxes.iter().take(limit) {
            let Some(nb) = clamp_box(b.bbox) else {
                dropped_boxes += 1;
                continue;
            };
            if kept.iter().any(|k| iou(k, &nb) >= DEDUP_IOU) {
                continue;
            }
            kept.push(nb);
            let (label, normalized) = match kind {
                RegionQueryKind::Term | RegionQueryKind::Custom => (ItemLabel::Object, nb),
                RegionQueryKind::Watermark => (ItemLabel::Watermark, nb),
                RegionQueryKind::Text => (ItemLabel::Text, nb),
                RegionQueryKind::Border => (ItemLabel::Border, [0.0, 0.0, 1.0, 1.0]),
            };
            if kind == RegionQueryKind::Border && kept.len() > 1 {
                // 整图条目只有一个
                continue;
            }
            candidates.push(Candidate {
                query: i,
                label,
                normalized,
                score: b.score.filter(|s| s.is_finite() && (0.0..=1.0).contains(s)),
                content: if label.has_content() {
                    content_of(b.text.as_deref())
                } else {
                    None
                },
            });
        }
    }

    // watermark 与 text 的框 IoU ≥ 0.9：合并为 watermark 条目，content 取 text 的原文
    let mut merged_away: HashSet<usize> = HashSet::new();
    for w in 0..candidates.len() {
        if candidates[w].label != ItemLabel::Watermark {
            continue;
        }
        let found = (0..candidates.len()).find(|&t| {
            candidates[t].label == ItemLabel::Text
                && !merged_away.contains(&t)
                && iou(&candidates[w].normalized, &candidates[t].normalized) >= DEDUP_IOU
        });
        if let Some(t) = found {
            merged_away.insert(t);
            if let Some(c) = candidates[t].content.take() {
                candidates[w].content = Some(c);
            }
        }
    }

    let mut used_ids: HashSet<String> = HashSet::new();
    let mut entries: Vec<RegionEntry> = Vec::new();
    for (ci, c) in candidates.into_iter().enumerate() {
        if merged_away.contains(&ci) {
            continue;
        }
        if entries.len() >= MAX_REGION_ITEMS {
            dropped_boxes += 1;
            continue;
        }
        let planned = &plan.queries[c.query];
        let bbox = to_baseline_bbox(c.normalized, size);
        // 两位小数之后退化（极小的图）：丢弃
        if !(bbox[0] < bbox[2] && bbox[1] < bbox[3]) {
            dropped_boxes += 1;
            continue;
        }
        let mut seq = 0;
        let id = loop {
            let id = region_item_id(
                provider_version,
                c.label,
                &planned.query.text,
                c.normalized,
                seq,
            );
            let clash = used_ids.contains(&id)
                || base_items.iter().any(|b| b.id == id && b.label != c.label);
            if !clash {
                break id;
            }
            seq += 1;
        };
        used_ids.insert(id.clone());
        let text = match planned.query.kind {
            RegionQueryKind::Term | RegionQueryKind::Custom => planned.query.text.clone(),
            RegionQueryKind::Text => String::new(),
            k => fixed_text(k).to_string(),
        };
        queries[c.query].boxes += 1;
        entries.push(RegionEntry {
            item: BaselineItem {
                id,
                label: c.label,
                text,
                content: c.content,
                bbox,
                terms: planned.terms.clone(),
            },
            query: ItemQuery {
                kind: planned.query.kind,
                text: planned.query.text.clone(),
            },
            score: c.score,
        });
    }

    let not_located = plan
        .queries
        .iter()
        .zip(&queries)
        .filter(|(p, q)| {
            p.query.kind == RegionQueryKind::Term && q.status != RegionStatus::Error && q.boxes == 0
        })
        .flat_map(|(p, _)| p.terms.iter().cloned())
        .collect();

    RegionOutcome {
        entries,
        queries,
        not_located,
        dropped_boxes,
        dropped_results,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RegionBox, RegionResult};

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn query_plan_order_merge_and_truncation() {
        use RegionQueryKind::*;
        let plan = plan_region_queries(
            &[Text, Watermark, Text],
            &names(&["signboard"]),
            &names(&["red_umbrella", "hat_(object)", "hat", "^_^"]),
            32,
        );
        let shown: Vec<(&str, RegionQueryKind, &str, Vec<String>)> = plan
            .queries
            .iter()
            .map(|p| {
                (
                    p.query.id.as_str(),
                    p.query.kind,
                    p.query.text.as_str(),
                    p.terms.clone(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            vec![
                ("q1", Text, "text", vec![]),
                ("q2", Watermark, "watermark", vec![]),
                ("q3", Custom, "signboard", vec![]),
                ("q4", Term, "red umbrella", names(&["red_umbrella"])),
                ("q5", Term, "hat", names(&["hat_(object)", "hat"])),
                ("q6", Term, "^ ^", names(&["^_^"])),
            ]
        );
        assert_eq!(plan.truncated, 0);
        let cut = plan_region_queries(&[Border], &[], &names(&["a", "b", "c"]), 2);
        assert_eq!(cut.queries.len(), 2);
        assert_eq!(cut.truncated, 2);
        assert_eq!(cut.queries[1].query.text, "a");
    }

    #[test]
    fn custom_queries_and_term_order() {
        assert_eq!(
            normalize_custom_queries(&names(&[" sign ", "sign", "cup"]), "q").unwrap(),
            names(&["sign", "cup"])
        );
        for bad in ["  ", "a\u{7}b", &"x".repeat(65)] {
            match normalize_custom_queries(&names(&["ok", bad]), "runs[0].queries.custom") {
                Err(DomainError::InvalidAt { path, .. }) => {
                    assert_eq!(path, "runs[0].queries.custom[1]")
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(normalize_custom_queries(&vec!["a".to_string(); 17], "q").is_err());
        let t = |name: &str, character: bool, confidence: Option<f64>| LocalizableTerm {
            name: name.into(),
            character,
            confidence,
        };
        let ordered = order_localizable_terms(&[
            t("hat", false, None),
            t("cup", false, Some(0.5)),
            t("alice", true, None),
            t("bag", false, Some(0.9)),
            t("scarf", false, None),
            t("cup", false, Some(0.99)),
        ]);
        assert_eq!(ordered, names(&["alice", "bag", "cup", "hat", "scarf"]));
    }

    fn bx(b: [f64; 4], text: Option<&str>) -> RegionBox {
        RegionBox {
            bbox: b,
            score: None,
            text: text.map(str::to_string),
        }
    }

    fn result(id: &str, status: RegionStatus, boxes: Vec<RegionBox>) -> RegionResult {
        RegionResult {
            id: id.into(),
            status,
            boxes,
            points: vec![],
            message: None,
        }
    }

    fn reply(results: Vec<RegionResult>) -> RegionReply {
        RegionReply {
            model: "m".into(),
            revision: None,
            results,
            dropped_results: 0,
            invalid_boxes: 0,
        }
    }

    const SIZE: ReferenceSize = ReferenceSize {
        width: 1000,
        height: 500,
    };

    #[test]
    fn boxes_are_clamped_converted_and_counted() {
        use RegionQueryKind::*;
        let plan = plan_region_queries(
            &[Border],
            &names(&["cup"]),
            &names(&["red_umbrella", "hat"]),
            32,
        );
        let mut r = reply(vec![
            result(
                "q4",
                RegionStatus::Ok,
                vec![
                    // 越界但在 1% 以内：夹到边上
                    bx([-0.005, 0.1, 0.5, 1.008], None),
                    // 与上一个 IoU ≥ 0.9：去重，不计入丢弃
                    bx([0.0, 0.1, 0.49, 1.0], None),
                    // 超出 [-0.01, 1.01]
                    bx([0.1, 0.1, 1.02, 0.5], None),
                    // 退化
                    bx([0.5, 0.1, 0.5, 0.5], None),
                    // 面积小于 0.05%
                    bx([0.1, 0.1, 0.12, 0.12], None),
                ],
            ),
            result("q2", RegionStatus::Empty, vec![]),
            result(
                "q1",
                RegionStatus::Ok,
                vec![
                    bx([0.2, 0.2, 0.3, 0.3], None),
                    bx([0.5, 0.5, 0.9, 0.9], None),
                ],
            ),
            // 重复与不在请求中的结果
            result("q1", RegionStatus::Ok, vec![]),
            result("q9", RegionStatus::Ok, vec![]),
        ]);
        r.dropped_results = 1;
        r.invalid_boxes = 2;
        let out = process_region_reply(&plan, &r, SIZE, "m@-", &[], 16);
        assert_eq!(out.dropped_results, 3);
        assert_eq!(out.dropped_boxes, 2 + 3);
        let statuses: Vec<(RegionQueryKind, RegionStatus, u32)> = out
            .queries
            .iter()
            .map(|q| (q.kind, q.status, q.boxes))
            .collect();
        assert_eq!(
            statuses,
            vec![
                (Border, RegionStatus::Ok, 1),
                (Custom, RegionStatus::Empty, 0),
                (Term, RegionStatus::Error, 0),
                (Term, RegionStatus::Ok, 1),
            ]
        );
        assert_eq!(out.entries.len(), 2);
        let border = &out.entries[0].item;
        assert_eq!(border.label, ItemLabel::Border);
        assert_eq!(border.bbox, [-250.0, -500.0, 250.0, 500.0], "border 为整图");
        assert_eq!(border.text, "border");
        let hat = &out.entries[1];
        assert_eq!(hat.item.label, ItemLabel::Object);
        assert_eq!(hat.item.text, "hat");
        assert_eq!(hat.item.terms, names(&["hat"]));
        assert_eq!(hat.item.bbox, [-200.0, -500.0, 250.0, 0.0]);
        assert_eq!(
            hat.query,
            ItemQuery {
                kind: Term,
                text: "hat".into()
            }
        );
        // 出错的查询不算未定位；custom 不是词条
        assert!(out.not_located.is_empty());
        assert!(!out.all_failed());
        // 结果全部出错
        let none = process_region_reply(&plan, &reply(vec![]), SIZE, "m@-", &[], 16);
        assert!(none.all_failed());
        assert!(none.entries.is_empty());
    }

    #[test]
    fn watermark_text_merge_and_not_located() {
        let plan = plan_region_queries(
            &[RegionQueryKind::Watermark, RegionQueryKind::Text],
            &[],
            &names(&["red_umbrella"]),
            32,
        );
        let out = process_region_reply(
            &plan,
            &reply(vec![
                result(
                    "q1",
                    RegionStatus::Ok,
                    vec![bx([0.7, 0.9, 0.98, 0.97], None)],
                ),
                result(
                    "q2",
                    RegionStatus::Ok,
                    vec![
                        bx([0.7, 0.9, 0.979, 0.97], Some("  @mira_draws ")),
                        bx([0.1, 0.1, 0.4, 0.2], Some("OPEN")),
                        bx([0.1, 0.5, 0.4, 0.6], Some("  ")),
                    ],
                ),
                result(
                    "q3",
                    RegionStatus::Ok,
                    vec![bx([0.1, 0.1, 0.10001, 0.2], None)],
                ),
            ]),
            SIZE,
            "m@-",
            &[],
            16,
        );
        let items: Vec<(ItemLabel, &str, Option<&str>)> = out
            .entries
            .iter()
            .map(|e| {
                (
                    e.item.label,
                    e.item.text.as_str(),
                    e.item.content.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            items,
            vec![
                (ItemLabel::Watermark, "watermark", Some("@mira_draws")),
                (ItemLabel::Text, "", Some("OPEN")),
                (ItemLabel::Text, "", None),
            ]
        );
        assert_eq!(out.queries[1].boxes, 2, "合并进 watermark 的框不算 text 的");
        assert_eq!(out.not_located, names(&["red_umbrella"]), "框全部被丢弃");
        assert_eq!(out.dropped_boxes, 1);
    }

    #[test]
    fn deterministic_ids_and_collisions() {
        // 固定向量：sha256("m@r1|object|red umbrella|24,60,96,182") 的 base36 前 12 位
        let id = region_item_id(
            "m@r1",
            ItemLabel::Object,
            "red umbrella",
            [0.12, 0.30, 0.48, 0.91],
            0,
        );
        assert_eq!(
            id,
            format!(
                "it_{}",
                &base36(&Sha256::digest(b"m@r1|object|red umbrella|24,60,96,182"))[..12]
            )
        );
        assert_eq!(id.len(), 15);
        // 量化：1/200 以内的抖动得到同一个 id
        assert_eq!(
            id,
            region_item_id(
                "m@r1",
                ItemLabel::Object,
                "red umbrella",
                [0.1201, 0.2999, 0.4802, 0.9101],
                0
            )
        );
        assert_ne!(
            id,
            region_item_id(
                "m@r2",
                ItemLabel::Object,
                "red umbrella",
                [0.12, 0.30, 0.48, 0.91],
                0
            )
        );
        assert_ne!(
            id,
            region_item_id(
                "m@r1",
                ItemLabel::Object,
                "red umbrella",
                [0.12, 0.30, 0.48, 0.91],
                1
            )
        );
        assert_eq!(base36(&[0]), "0".repeat(50));
        assert_eq!(&base36(&[1, 0])[44..], "000074", "256 = 7·36 + 4");

        let plan = plan_region_queries(&[], &names(&["cup", "mug"]), &[], 32);
        let boxes = vec![bx([0.1, 0.1, 0.5, 0.5], None)];
        let rr = reply(vec![
            result("q1", RegionStatus::Ok, boxes.clone()),
            result("q2", RegionStatus::Ok, boxes),
        ]);
        let first = process_region_reply(&plan, &rr, SIZE, "m@-", &[], 16);
        let again = process_region_reply(&plan, &rr, SIZE, "m@-", &[], 16);
        assert_eq!(first, again, "确定性");
        let cup_id = first.entries[0].item.id.clone();
        // 基准中同名、label 相同（接受后改过 bbox）：沿用 id
        let mut adjusted = first.entries[0].item.clone();
        adjusted.bbox = [0.0, 0.0, 10.0, 10.0];
        let same = process_region_reply(&plan, &rr, SIZE, "m@-", &[adjusted], 16);
        assert_eq!(same.entries[0].item.id, cup_id);
        // 基准中同名、label 不同：改用追加序号的 id
        let mut other = first.entries[0].item.clone();
        other.label = ItemLabel::Censor;
        let moved = process_region_reply(&plan, &rr, SIZE, "m@-", &[other], 16);
        assert_ne!(moved.entries[0].item.id, cup_id);
        assert_eq!(
            moved.entries[0].item.id,
            region_item_id("m@-", ItemLabel::Object, "cup", [0.1, 0.1, 0.5, 0.5], 1)
        );
    }

    #[test]
    fn boxes_beyond_the_per_query_limit_are_dropped_in_order() {
        let plan = plan_region_queries(&[], &[], &names(&["cat", "dog"]), 32);
        let four: Vec<RegionBox> = (0..4)
            .map(|j| {
                let x = f64::from(j) * 0.25;
                bx([x, 0.0, x + 0.2, 0.5], None)
            })
            .collect();
        let out = process_region_reply(
            &plan,
            &reply(vec![
                result("q1", RegionStatus::Ok, four.clone()),
                result("q2", RegionStatus::Ok, four[..1].to_vec()),
            ]),
            SIZE,
            "m@-",
            &[],
            2,
        );
        assert_eq!(
            out.queries.iter().map(|q| q.boxes).collect::<Vec<_>>(),
            vec![2, 1]
        );
        assert_eq!(out.dropped_boxes, 2, "多出的框计入 dropped_boxes");
        // 按返回的顺序取前两个
        let xs: Vec<f64> = out.entries.iter().map(|e| e.item.bbox[0]).collect();
        let first = process_region_reply(
            &plan,
            &reply(vec![result("q1", RegionStatus::Ok, four[..2].to_vec())]),
            SIZE,
            "m@-",
            &[],
            2,
        );
        assert_eq!(
            xs[..2],
            first
                .entries
                .iter()
                .map(|e| e.item.bbox[0])
                .collect::<Vec<_>>()[..]
        );
    }

    #[test]
    fn at_most_64_items_and_points() {
        let terms: Vec<String> = (0..20).map(|i| format!("thing_{i}")).collect();
        let plan = plan_region_queries(&[], &[], &terms, 32);
        let results: Vec<RegionResult> = (0..20)
            .map(|i| {
                let mut r = result(
                    &format!("q{}", i + 1),
                    RegionStatus::Ok,
                    (0..4)
                        .map(|j| {
                            let x = f64::from(j) * 0.25;
                            bx([x, 0.0, x + 0.2, 0.5], None)
                        })
                        .collect(),
                );
                r.points = vec![[0.5, 0.25], [f64::NAN, 0.0], [1.2, -0.1]];
                r
            })
            .collect();
        let out = process_region_reply(&plan, &reply(results), SIZE, "m@-", &[], 16);
        assert_eq!(out.entries.len(), MAX_REGION_ITEMS);
        assert_eq!(out.dropped_boxes, 80 - 64);
        assert_eq!(out.queries[15].boxes, 4);
        assert_eq!(out.queries[16].boxes, 0);
        assert_eq!(
            out.not_located,
            names(&["thing_16", "thing_17", "thing_18", "thing_19"])
        );
        assert_eq!(out.queries[0].points, vec![[500, 250], [1000, 0]]);
        let ids: HashSet<&str> = out.entries.iter().map(|e| e.item.id.as_str()).collect();
        assert_eq!(ids.len(), 64);
    }

    #[test]
    fn permille_boxes() {
        assert_eq!(
            to_permille_box([-250.0, -500.0, 250.0, 500.0], SIZE),
            [0, 0, 1000, 1000]
        );
        assert_eq!(
            to_permille_box(to_baseline_bbox([0.12, 0.3, 0.48, 0.91], SIZE), SIZE),
            [120, 300, 480, 910]
        );
    }
}
