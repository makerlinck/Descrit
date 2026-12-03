//! 区域提供方：查询的组成，以及把 `locate` 的结果变成区域条目（docs/05 §6、`contracts/region-provider.yaml`）。纯函数。
//!
//! - 查询依次为固定查询、自定义查询、可定位词条，超过 `max_queries` 时从末尾截去；词条的查询文字为表面形式，
//!   同一等价类或表面形式相同的词条（传递地）合并为一个查询（条目的 terms 为这几个词条）；
//! - 坐标相对于发送的图像归一化到 [0, 1]（`[x_min, y_min, x_max, y_max]`）：落在 [-0.01, 1.01] 内的值夹到 [0, 1]；
//!   超出、退化（`x_max ≤ x_min` 或 `y_max ≤ y_min`）或面积小于整图 0.05% 的框丢弃并计数；
//! - 同一查询内 IoU ≥ 0.9 的框只保留第一个；watermark 与 text 的框 IoU ≥ 0.9 时合并为一个 watermark 条目，
//!   content 取 text 的原文；border 找到任何框都只产生一个整图条目；
//! - 相关查询的合并（[`MergeOptions`]）：一个词条查询比另一个泛（经由蕴含或颜色修饰词的后缀，[`query_relation`]）、
//!   IoU 达到下限的框按连通分量并入分量中唯一最具体的框；没有唯一最具体者的分量与重叠的兄弟查询只标记；
//!   合并之前的跨查询重叠对另外记录（评估用）；
//! - 条目按候选的顺序排列（合并的条目取分量中最先出现的框的位置），至多 64 个，多出的条目连同并入它的框
//!   丢弃并计数；
//! - 转成基准坐标（abs_centralized，yxyx，两位小数）：`[y_min·H − H/2, x_min·W − W/2, y_max·H − H/2, x_max·W − W/2]`；
//! - 条目 id 由内容确定性地生成（[`region_item_id`]），重跑时同一个框得到同一个 id（与是否合并无关），
//!   被拒绝过的框不再提出。

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    BaselineItem, DomainError, ItemLabel, ItemQuery, MAX_ITEM_CONTENT_CHARS, ProposalEntry,
    ReferenceSize, RegionQuery, RegionQueryKind, RegionReply, RegionStatus, round_confidence,
    surface_form,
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

/// 相关查询合并的 IoU 下限的范围与默认值（契约 `RegionRun.overlap_iou`）。
pub const MIN_OVERLAP_IOU: f64 = 0.5;
pub const MAX_OVERLAP_IOU: f64 = 0.95;
pub const DEFAULT_OVERLAP_IOU: f64 = 0.8;
/// 记录的重叠对的门槛：IoU 或 IoS（交集除以较小框的面积）达到其一即记录。
const PAIR_MIN_IOU: f64 = 0.3;
const PAIR_MIN_IOS: f64 = 0.5;
/// 一次结果至多记录的重叠对数。
pub const MAX_OVERLAP_PAIRS: usize = 256;

/// 修饰词：查询文字只多出开头的这些词时，较短的查询比较长的泛（blue bow → bow）；去掉开头的修饰词之后
/// 相同的两个查询为兄弟（blue hair、yellow hair）。首批只有颜色与深浅。
const MODIFIERS: &[&str] = &[
    "red",
    "orange",
    "yellow",
    "green",
    "blue",
    "aqua",
    "purple",
    "pink",
    "brown",
    "black",
    "white",
    "grey",
    "gray",
    "silver",
    "gold",
    "blonde",
    "light",
    "dark",
    "pale",
    "multicolored",
    "two-tone",
];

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

/// 一个可定位词条，以及它在词表中的等价类与蕴含（规划与相关查询的合并用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryTerm {
    pub name: String,
    /// 等价类的键（`g:<等价组>` 或 `t:<词条>`）；资源库中没有的名称为 `n:<名称>`
    pub class: String,
    /// 本类（直接或间接）蕴含的其它类
    pub implies: Vec<String>,
}

impl QueryTerm {
    /// 资源库中没有的名称：自成一类，没有蕴含。
    pub fn unknown(name: &str) -> Self {
        Self {
            name: name.to_string(),
            class: format!("n:{name}"),
            implies: Vec::new(),
        }
    }
}

/// 计划中的一个查询。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedQuery {
    pub query: RegionQuery,
    /// term 查询对应的词条（同一等价类或表面形式相同的合并在一起）；其余为空
    pub terms: Vec<String>,
    /// term 查询的词条所在的等价类；其余为空
    pub classes: Vec<String>,
    /// term 查询的各类的蕴含闭包之并；其余为空
    pub implies: Vec<String>,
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

fn push_unique(v: &mut Vec<String>, s: &str) {
    if !v.iter().any(|x| x == s) {
        v.push(s.to_string());
    }
}

/// 组成查询：固定查询（按给出的顺序，重复的忽略）、自定义查询（已规范化）、可定位词条（已排序），
/// 截断到 `max_queries`。同一等价类或表面形式相同的词条（传递地）合并为一个查询；词条查询按其中最先出现的词条
/// 排序，查询文字取它的表面形式。查询 id 为 `q1`、`q2`……
pub fn plan_region_queries(
    fixed: &[RegionQueryKind],
    custom: &[String],
    terms: &[QueryTerm],
    max_queries: u32,
) -> QueryPlan {
    let planned = |kind: RegionQueryKind, text: String| PlannedQuery {
        query: RegionQuery {
            id: String::new(),
            text,
            kind,
        },
        terms: Vec::new(),
        classes: Vec::new(),
        implies: Vec::new(),
    };
    let mut all: Vec<PlannedQuery> = Vec::new();
    for &kind in fixed {
        if kind.is_fixed() && !all.iter().any(|p| p.query.kind == kind) {
            all.push(planned(kind, fixed_text(kind).to_string()));
        }
    }
    for q in custom {
        all.push(planned(RegionQueryKind::Custom, q.clone()));
    }

    // 词条的分组：同一等价类或表面形式相同的相连（并查集，组的根为其中最先出现的词条）
    let terms: Vec<(&QueryTerm, String)> = terms
        .iter()
        .map(|t| (t, surface_form(&t.name)))
        .filter(|(_, text)| !text.is_empty())
        .collect();
    let mut parent: Vec<usize> = (0..terms.len()).collect();
    let mut first_of_class: HashMap<&str, usize> = HashMap::new();
    let mut first_of_text: HashMap<&str, usize> = HashMap::new();
    for (i, (t, text)) in terms.iter().enumerate() {
        for first in [
            *first_of_class.entry(t.class.as_str()).or_insert(i),
            *first_of_text.entry(text.as_str()).or_insert(i),
        ] {
            let (a, b) = (find_root(&mut parent, i), find_root(&mut parent, first));
            parent[a.max(b)] = a.min(b);
        }
    }
    let mut query_of_root: HashMap<usize, usize> = HashMap::new();
    for i in 0..terms.len() {
        let root = find_root(&mut parent, i);
        // 按下标顺序第一次遇到一个组时 i 就是它的根
        let k = *query_of_root.entry(root).or_insert_with(|| {
            all.push(planned(RegionQueryKind::Term, terms[root].1.clone()));
            all.len() - 1
        });
        let t = terms[i].0;
        let p = &mut all[k];
        push_unique(&mut p.terms, &t.name);
        push_unique(&mut p.classes, &t.class);
        for c in &t.implies {
            push_unique(&mut p.implies, c);
        }
    }

    let keep = all.len().min(max_queries as usize);
    let truncated = (all.len() - keep) as u32;
    all.truncate(keep);
    for (i, p) in all.iter_mut().enumerate() {
        p.query.id = format!("q{}", i + 1);
    }
    QueryPlan {
        queries: all,
        truncated,
    }
}

/// 两个查询的关系（契约 `RegionOverlapPair.relation`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryRelation {
    /// 一个比另一个泛
    Generic,
    Equivalent,
    Sibling,
    Unrelated,
}

/// 泛化关系的判定依据（契约 `RegionOverlapPair.via`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationVia {
    /// 词表的蕴含（按等价类的闭包）
    Implication,
    /// 查询文字只多出开头的修饰词
    Suffix,
}

/// 有方向的查询关系（[`query_relation`] 的结果）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Equivalent,
    /// 前者比后者泛
    Broader(RelationVia),
    /// 前者比后者具体
    Narrower(RelationVia),
    Sibling,
    Unrelated,
}

impl Relation {
    /// 合并的边：泛化（任一方向）或等价。
    fn links(self) -> bool {
        matches!(
            self,
            Self::Equivalent | Self::Broader(_) | Self::Narrower(_)
        )
    }

    /// 交换两方之后的关系。
    fn reversed(self) -> Self {
        match self {
            Self::Broader(v) => Self::Narrower(v),
            Self::Narrower(v) => Self::Broader(v),
            r => r,
        }
    }
}

fn is_modifier(word: &str) -> bool {
    MODIFIERS.contains(&word)
}

/// 查询文字的词：小写，按空白切分。
fn query_words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_lowercase).collect()
}

/// `short` 是 `long` 的真后缀，并且 `long` 多出的前缀词都是修饰词。
fn modifier_suffix(short: &[String], long: &[String]) -> bool {
    !short.is_empty()
        && short.len() < long.len()
        && long.ends_with(short)
        && long[..long.len() - short.len()]
            .iter()
            .all(|w| is_modifier(w))
}

/// 去掉开头的修饰词。
fn strip_modifiers(words: &[String]) -> &[String] {
    let n = words.iter().take_while(|w| is_modifier(w)).count();
    &words[n..]
}

fn meets(a: &[String], b: &[String]) -> bool {
    a.iter().any(|x| b.contains(x))
}

/// 两个查询的关系，按顺序判定（只对词条查询；自定义查询与任何查询都无关，固定查询不参与）：
/// 1. 共享一个等价类：等价（规划之后跨查询不会出现）；
/// 2. 一方的某个词条（直接或间接）蕴含另一方的某个类：被蕴含的一方泛（经由 implication；互相蕴含视为等价）；
/// 3. 一方的查询文字按词是另一方的真后缀，且另一方多出的前缀词都是修饰词：较短的一方泛（经由 suffix）；
/// 4. 蕴含同一个类，或者去掉开头的修饰词之后剩下的词相同且非空：兄弟；
/// 5. 其余无关。
pub fn query_relation(p: &PlannedQuery, q: &PlannedQuery) -> Relation {
    relation_of(
        p,
        &query_words(&p.query.text),
        q,
        &query_words(&q.query.text),
    )
}

/// [`query_relation`]，查询文字的词已切分。
fn relation_of(p: &PlannedQuery, wp: &[String], q: &PlannedQuery, wq: &[String]) -> Relation {
    if p.query.kind != RegionQueryKind::Term || q.query.kind != RegionQueryKind::Term {
        return Relation::Unrelated;
    }
    if meets(&p.classes, &q.classes) {
        return Relation::Equivalent;
    }
    match (meets(&p.classes, &q.implies), meets(&q.classes, &p.implies)) {
        (true, true) => return Relation::Equivalent,
        (true, false) => return Relation::Broader(RelationVia::Implication),
        (false, true) => return Relation::Narrower(RelationVia::Implication),
        (false, false) => {}
    }
    if modifier_suffix(wp, wq) {
        return Relation::Broader(RelationVia::Suffix);
    }
    if modifier_suffix(wq, wp) {
        return Relation::Narrower(RelationVia::Suffix);
    }
    if meets(&p.implies, &q.implies) {
        return Relation::Sibling;
    }
    let (sp, sq) = (strip_modifiers(wp), strip_modifiers(wq));
    if !sp.is_empty() && sp == sq {
        return Relation::Sibling;
    }
    Relation::Unrelated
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

/// 相关查询的合并（契约 `RegionRun.merge_related` 与 `overlap_iou`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MergeOptions {
    /// 合并相关查询的重复框并标记重叠；关闭时只记录重叠对
    pub merge_related: bool,
    /// 合并与重叠标记的 IoU 下限
    pub overlap_iou: f64,
}

impl Default for MergeOptions {
    fn default() -> Self {
        Self {
            merge_related: true,
            overlap_iou: DEFAULT_OVERLAP_IOU,
        }
    }
}

/// 一个查询命中的文字与分数（契约 `RegionQueryHit`）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegionQueryHit {
    pub text: String,
    pub score: Option<f64>,
}

/// 重叠对最终的结果（契约 `RegionOverlapPair.outcome`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlapOutcome {
    Merged,
    Flagged,
    None,
}

/// 合并之前、来自不同查询的两个重叠的框（契约 `RegionOverlapPair`，评估用）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegionOverlapPair {
    /// 泛化时为泛的一方，其余按候选的顺序
    pub a: RegionQueryHit,
    pub b: RegionQueryHit,
    pub relation: QueryRelation,
    /// relation 为 generic 时的依据，其余为 None
    pub via: Option<RelationVia>,
    /// 三位小数
    pub iou: f64,
    /// 交集除以较小框的面积，三位小数
    pub ios: f64,
    pub outcome: OverlapOutcome,
}

/// 一个查询的结果（契约 `RegionQueryResult`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryOutcome {
    pub kind: RegionQueryKind,
    pub text: String,
    pub status: RegionStatus,
    /// 最终成为条目的框数
    pub boxes: u32,
    /// 并入其它查询的条目的框数
    pub merged: u32,
    /// 提供方给出的点（只存进 payload）
    pub points: Vec<[u64; 2]>,
}

/// 一个区域条目提议。
#[derive(Clone, Debug, PartialEq)]
pub struct RegionEntry {
    pub item: BaselineItem,
    pub query: ItemQuery,
    pub score: Option<f64>,
    /// 并入这个条目的其它查询，按候选的顺序；同一文字只列一次，分数取较大的非 null 值
    pub also_matched: Vec<RegionQueryHit>,
    /// 与这个条目高度重叠、但没有合并的查询的文字
    pub overlaps: Vec<String>,
}

impl RegionEntry {
    pub fn into_proposal_entry(self) -> ProposalEntry {
        ProposalEntry::item(
            self.item,
            self.query,
            self.score,
            self.also_matched,
            self.overlaps,
        )
    }
}

/// 处理后的结果。
#[derive(Clone, Debug, PartialEq)]
pub struct RegionOutcome {
    /// 按查询的顺序，同一查询内按提供方给出的顺序；至多 64 个
    pub entries: Vec<RegionEntry>,
    /// 与计划中的查询一一对应
    pub queries: Vec<QueryOutcome>,
    /// 查询过但没有得到任何条目的可定位词条（出错的查询与有框并入其它条目的查询不在其中）
    pub not_located: Vec<String>,
    pub dropped_boxes: u32,
    pub dropped_results: u32,
    /// 并入其它条目的框数（各查询的 merged 之和）
    pub merged_boxes: u32,
    /// 合并之前的跨查询重叠对，按 IoU 降序，至多 256 个
    pub overlap_pairs: Vec<RegionOverlapPair>,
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

fn area(b: &[f64; 4]) -> f64 {
    (b[2] - b[0]) * (b[3] - b[1])
}

fn intersection(a: &[f64; 4], b: &[f64; 4]) -> f64 {
    let iw = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let ih = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    iw * ih
}

fn iou(a: &[f64; 4], b: &[f64; 4]) -> f64 {
    let inter = intersection(a, b);
    let union = area(a) + area(b) - inter;
    if union <= 0.0 { 0.0 } else { inter / union }
}

/// 交集除以较小框的面积。
fn ios(a: &[f64; 4], b: &[f64; 4]) -> f64 {
    let smaller = area(a).min(area(b));
    if smaller <= 0.0 {
        0.0
    } else {
        intersection(a, b) / smaller
    }
}

/// 保留三位小数。
fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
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

/// 转换了坐标、分配了 id 的候选（合并的输入），按候选的顺序。
struct Located {
    c: Candidate,
    bbox: [f64; 4],
    id: String,
}

/// 无序对的键。
fn pair_key(a: usize, b: usize) -> (usize, usize) {
    (a.min(b), a.max(b))
}

fn find_root(parent: &mut [usize], x: usize) -> usize {
    let mut root = x;
    while parent[root] != root {
        root = parent[root];
    }
    let mut y = x;
    while parent[y] != root {
        let next = parent[y];
        parent[y] = root;
        y = next;
    }
    root
}

/// 计划中各查询两两之间的关系（每个查询的文字只切分一次）。
struct RelationTable {
    n: usize,
    rel: Vec<Relation>,
}

impl RelationTable {
    fn new(plan: &QueryPlan) -> Self {
        let n = plan.queries.len();
        let words: Vec<Vec<String>> = plan
            .queries
            .iter()
            .map(|p| query_words(&p.query.text))
            .collect();
        let mut rel = vec![Relation::Unrelated; n * n];
        for i in 0..n {
            for j in i + 1..n {
                let r = relation_of(&plan.queries[i], &words[i], &plan.queries[j], &words[j]);
                rel[i * n + j] = r;
                rel[j * n + i] = r.reversed();
            }
        }
        Self { n, rel }
    }

    /// 查询 `a` 对查询 `b` 的关系。
    fn get(&self, a: usize, b: usize) -> Relation {
        self.rel[a * self.n + b]
    }
}

/// 合并的结果：每个框所在的条目（以条目的框表示），以及互相标记重叠的条目对。
struct Merging {
    rep: Vec<usize>,
    flagged: HashSet<(usize, usize)>,
}

impl Merging {
    /// 不合并、不标记。
    fn identity(n: usize) -> Self {
        Self {
            rep: (0..n).collect(),
            flagged: HashSet::new(),
        }
    }
}

/// 相关查询的合并：来自不同词条查询、关系为泛化或等价、IoU ≥ `tau` 的两个框相连；每个多于一个框的连通分量中，
/// 恰好一个框的查询比其余每个框的查询都具体（或与之等价）时整个分量并入它（分量中互为兄弟的框也一起并入），
/// 否则分量中的框互相标记。之后来自不同查询、关系为兄弟、IoU ≥ `tau` 的两个条目互相标记。
fn merge_related(
    plan: &QueryPlan,
    relations: &RelationTable,
    located: &[Located],
    tau: f64,
) -> Merging {
    let n = located.len();
    let is_term = |i: &usize| plan.queries[located[*i].c.query].query.kind == RegionQueryKind::Term;
    let same_query = |i: usize, j: usize| located[i].c.query == located[j].c.query;
    let relation = |i: usize, j: usize| relations.get(located[i].c.query, located[j].c.query);
    let overlap = |i: usize, j: usize| iou(&located[i].c.normalized, &located[j].c.normalized);

    let mut parent: Vec<usize> = (0..n).collect();
    for i in (0..n).filter(is_term) {
        for j in (i + 1..n).filter(is_term) {
            if !same_query(i, j) && overlap(i, j) >= tau && relation(i, j).links() {
                let (ri, rj) = (find_root(&mut parent, i), find_root(&mut parent, j));
                parent[ri.max(rj)] = ri.min(rj);
            }
        }
    }
    // 分量（成员按候选的顺序）
    let mut components: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in (0..n).filter(is_term) {
        components
            .entry(find_root(&mut parent, i))
            .or_default()
            .push(i);
    }

    let mut merging = Merging::identity(n);
    // s 比 m 具体或与 m 等价；同一查询的两个框视为等价（于是两者都不是唯一最具体的）
    let covers = |s: usize, m: usize| {
        same_query(s, m) || matches!(relation(s, m), Relation::Narrower(_) | Relation::Equivalent)
    };
    for members in components.values().filter(|m| m.len() > 1) {
        let specific: Vec<usize> = members
            .iter()
            .copied()
            .filter(|&s| members.iter().all(|&m| m == s || covers(s, m)))
            .collect();
        if let [s] = specific[..] {
            for &m in members {
                merging.rep[m] = s;
            }
        } else {
            for (k, &x) in members.iter().enumerate() {
                for &y in &members[k + 1..] {
                    merging.flagged.insert(pair_key(x, y));
                }
            }
        }
    }

    // 合并之后：兄弟查询的条目互相标记（兄弟不会互相合并）
    let entries: Vec<usize> = (0..n)
        .filter(|i| is_term(i) && merging.rep[*i] == *i)
        .collect();
    for (k, &i) in entries.iter().enumerate() {
        for &j in &entries[k + 1..] {
            if !same_query(i, j) && overlap(i, j) >= tau && relation(i, j) == Relation::Sibling {
                merging.flagged.insert(pair_key(i, j));
            }
        }
    }
    merging
}

/// 合并之前、来自不同查询（词条与自定义查询）的两个框中 IoU ≥ 0.3 或 IoS ≥ 0.5 的，按 IoU 降序（相同时按
/// 候选的顺序），至多 256 对。
fn overlap_pairs(
    plan: &QueryPlan,
    relations: &RelationTable,
    located: &[Located],
    merging: &Merging,
) -> Vec<RegionOverlapPair> {
    let n = located.len();
    let query = |i: usize| &plan.queries[located[i].c.query];
    let paired = |i: &usize| {
        matches!(
            query(*i).query.kind,
            RegionQueryKind::Term | RegionQueryKind::Custom
        )
    };
    let mut found: Vec<(f64, f64, usize, usize)> = Vec::new();
    for i in (0..n).filter(paired) {
        for j in (i + 1..n).filter(paired) {
            if located[i].c.query == located[j].c.query {
                continue;
            }
            let (a, b) = (&located[i].c.normalized, &located[j].c.normalized);
            let (u, s) = (iou(a, b), ios(a, b));
            if u >= PAIR_MIN_IOU || s >= PAIR_MIN_IOS {
                found.push((u, s, i, j));
            }
        }
    }
    // 稳定排序：IoU 相同时保持候选的顺序
    found.sort_by(|x, y| y.0.total_cmp(&x.0));
    found.truncate(MAX_OVERLAP_PAIRS);
    let hit = |i: usize| RegionQueryHit {
        text: query(i).query.text.clone(),
        score: located[i].c.score.map(round_confidence),
    };
    found
        .into_iter()
        .map(|(u, s, i, j)| {
            let relation = relations.get(located[i].c.query, located[j].c.query);
            let (a, b, relation, via) = match relation {
                Relation::Broader(v) => (i, j, QueryRelation::Generic, Some(v)),
                Relation::Narrower(v) => (j, i, QueryRelation::Generic, Some(v)),
                Relation::Equivalent => (i, j, QueryRelation::Equivalent, None),
                Relation::Sibling => (i, j, QueryRelation::Sibling, None),
                Relation::Unrelated => (i, j, QueryRelation::Unrelated, None),
            };
            let (ri, rj) = (merging.rep[i], merging.rep[j]);
            let outcome = if ri == rj {
                OverlapOutcome::Merged
            } else if merging.flagged.contains(&pair_key(ri, rj)) {
                OverlapOutcome::Flagged
            } else {
                OverlapOutcome::None
            };
            RegionOverlapPair {
                a: hit(a),
                b: hit(b),
                relation,
                via,
                iou: round3(u.clamp(0.0, 1.0)),
                ios: round3(s.clamp(0.0, 1.0)),
                outcome,
            }
        })
        .collect()
}

/// 并入的查询：同一文字只列一次，分数取较大的非 null 值。
fn push_hit(hits: &mut Vec<RegionQueryHit>, text: &str, score: Option<f64>) {
    match hits.iter_mut().find(|h| h.text == text) {
        Some(h) => {
            h.score = match (h.score, score) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            }
        }
        None => hits.push(RegionQueryHit {
            text: text.to_string(),
            score,
        }),
    }
}

/// 处理 `locate` 的结果。`base_items` 为写入时基准的条目：确定性 id 与其中 label 不同的条目同名时，
/// 在哈希输入后追加序号重新生成（同一结果内的 id 也不重复）。每个查询只取返回顺序中的前
/// `max_boxes_per_query` 个框，多出的丢弃并计入 dropped_boxes。相关查询的合并见 [`MergeOptions`]。
pub fn process_region_reply(
    plan: &QueryPlan,
    reply: &RegionReply,
    size: ReferenceSize,
    provider_version: &str,
    base_items: &[BaselineItem],
    max_boxes_per_query: u32,
    merge: MergeOptions,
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
            merged: 0,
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

    // 转成基准坐标并分配 id：按候选的顺序，在合并与 64 个的上限之前（同一个框得到的 id 与是否合并无关）
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut located: Vec<Located> = Vec::new();
    for (ci, c) in candidates.into_iter().enumerate() {
        if merged_away.contains(&ci) {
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
        located.push(Located { c, bbox, id });
    }

    let relations = RelationTable::new(plan);
    let merging = if merge.merge_related {
        merge_related(plan, &relations, &located, merge.overlap_iou)
    } else {
        Merging::identity(located.len())
    };
    let overlap_pairs = overlap_pairs(plan, &relations, &located, &merging);

    // 每个条目并入的框（按候选的顺序）；条目按分量中最先出现的框的位置排列（id 仍是条目自己的框的）
    let n = located.len();
    let mut absorbed: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, &r) in merging.rep.iter().enumerate() {
        if r != i {
            absorbed[r].push(i);
        }
    }
    let mut order: Vec<usize> = (0..n).filter(|&i| merging.rep[i] == i).collect();
    order.sort_by_key(|&r| absorbed[r].first().map_or(r, |&m| m.min(r)));
    // 至多 64 个条目：超出的条目连同并入它的框一起丢弃
    let mut kept = vec![false; n];
    let mut merged_boxes = 0;
    for (k, &r) in order.iter().enumerate() {
        if k < MAX_REGION_ITEMS {
            kept[r] = true;
            for &m in &absorbed[r] {
                queries[located[m].c.query].merged += 1;
                merged_boxes += 1;
            }
        } else {
            dropped_boxes += 1 + absorbed[r].len() as u32;
        }
    }
    order.truncate(MAX_REGION_ITEMS);
    let mut flagged_with: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &(x, y) in &merging.flagged {
        if kept[x] && kept[y] {
            flagged_with[x].push(y);
            flagged_with[y].push(x);
        }
    }

    let mut entries: Vec<RegionEntry> = Vec::new();
    for i in order {
        let l = &located[i];
        let planned = &plan.queries[l.c.query];
        let mut terms = planned.terms.clone();
        let mut also_matched: Vec<RegionQueryHit> = Vec::new();
        for &m in &absorbed[i] {
            let other = &plan.queries[located[m].c.query];
            for t in &other.terms {
                push_unique(&mut terms, t);
            }
            push_hit(&mut also_matched, &other.query.text, located[m].c.score);
        }
        let mut others = flagged_with[i].clone();
        others.sort_unstable();
        let mut overlaps: Vec<String> = Vec::new();
        for o in others {
            let text = &plan.queries[located[o].c.query].query.text;
            if *text != planned.query.text {
                push_unique(&mut overlaps, text);
            }
        }
        let text = match planned.query.kind {
            RegionQueryKind::Term | RegionQueryKind::Custom => planned.query.text.clone(),
            RegionQueryKind::Text => String::new(),
            k => fixed_text(k).to_string(),
        };
        queries[l.c.query].boxes += 1;
        entries.push(RegionEntry {
            item: BaselineItem {
                id: l.id.clone(),
                label: l.c.label,
                text,
                content: l.c.content.clone(),
                bbox: l.bbox,
                terms,
            },
            query: ItemQuery {
                kind: planned.query.kind,
                text: planned.query.text.clone(),
            },
            score: l.c.score,
            also_matched,
            overlaps,
        });
    }

    let not_located = plan
        .queries
        .iter()
        .zip(&queries)
        .filter(|(p, q)| {
            p.query.kind == RegionQueryKind::Term
                && q.status != RegionStatus::Error
                && q.boxes == 0
                && q.merged == 0
        })
        .flat_map(|(p, _)| p.terms.iter().cloned())
        .collect();

    RegionOutcome {
        entries,
        queries,
        not_located,
        dropped_boxes,
        dropped_results,
        merged_boxes,
        overlap_pairs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RegionBox, RegionResult};

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// 资源库中没有的名称（各自成一类）。
    fn unknown(v: &[&str]) -> Vec<QueryTerm> {
        v.iter().map(|s| QueryTerm::unknown(s)).collect()
    }

    #[test]
    fn query_plan_order_merge_and_truncation() {
        use RegionQueryKind::*;
        let plan = plan_region_queries(
            &[Text, Watermark, Text],
            &names(&["signboard"]),
            &unknown(&["red_umbrella", "hat_(object)", "hat", "^_^"]),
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
        let cut = plan_region_queries(&[Border], &[], &unknown(&["a", "b", "c"]), 2);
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
            &unknown(&["red_umbrella", "hat"]),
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
        let out = process_region_reply(&plan, &r, SIZE, "m@-", &[], 16, MergeOptions::default());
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
        let none = process_region_reply(
            &plan,
            &reply(vec![]),
            SIZE,
            "m@-",
            &[],
            16,
            MergeOptions::default(),
        );
        assert!(none.all_failed());
        assert!(none.entries.is_empty());
    }

    #[test]
    fn watermark_text_merge_and_not_located() {
        let plan = plan_region_queries(
            &[RegionQueryKind::Watermark, RegionQueryKind::Text],
            &[],
            &unknown(&["red_umbrella"]),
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
            MergeOptions::default(),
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
        let first = process_region_reply(&plan, &rr, SIZE, "m@-", &[], 16, MergeOptions::default());
        let again = process_region_reply(&plan, &rr, SIZE, "m@-", &[], 16, MergeOptions::default());
        assert_eq!(first, again, "确定性");
        let cup_id = first.entries[0].item.id.clone();
        // 基准中同名、label 相同（接受后改过 bbox）：沿用 id
        let mut adjusted = first.entries[0].item.clone();
        adjusted.bbox = [0.0, 0.0, 10.0, 10.0];
        let same = process_region_reply(
            &plan,
            &rr,
            SIZE,
            "m@-",
            &[adjusted],
            16,
            MergeOptions::default(),
        );
        assert_eq!(same.entries[0].item.id, cup_id);
        // 基准中同名、label 不同：改用追加序号的 id
        let mut other = first.entries[0].item.clone();
        other.label = ItemLabel::Censor;
        let moved = process_region_reply(
            &plan,
            &rr,
            SIZE,
            "m@-",
            &[other],
            16,
            MergeOptions::default(),
        );
        assert_ne!(moved.entries[0].item.id, cup_id);
        assert_eq!(
            moved.entries[0].item.id,
            region_item_id("m@-", ItemLabel::Object, "cup", [0.1, 0.1, 0.5, 0.5], 1)
        );
    }

    #[test]
    fn boxes_beyond_the_per_query_limit_are_dropped_in_order() {
        let plan = plan_region_queries(&[], &[], &unknown(&["cat", "dog"]), 32);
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
            MergeOptions::default(),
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
            MergeOptions::default(),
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
        let terms: Vec<QueryTerm> = (0..20)
            .map(|i| QueryTerm::unknown(&format!("thing_{i}")))
            .collect();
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
        let out = process_region_reply(
            &plan,
            &reply(results),
            SIZE,
            "m@-",
            &[],
            16,
            MergeOptions::default(),
        );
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

    fn term(name: &str, class: &str, implies: &[&str]) -> QueryTerm {
        QueryTerm {
            name: name.into(),
            class: class.into(),
            implies: names(implies),
        }
    }

    fn scored(b: [f64; 4], score: Option<f64>) -> RegionBox {
        RegionBox {
            bbox: b,
            score,
            text: None,
        }
    }

    fn ok(id: &str, boxes: Vec<RegionBox>) -> RegionResult {
        result(id, RegionStatus::Ok, boxes)
    }

    fn run(plan: &QueryPlan, results: Vec<RegionResult>, merge: MergeOptions) -> RegionOutcome {
        process_region_reply(plan, &reply(results), SIZE, "m@-", &[], 16, merge)
    }

    const OFF: MergeOptions = MergeOptions {
        merge_related: false,
        overlap_iou: DEFAULT_OVERLAP_IOU,
    };

    fn hit(text: &str, score: Option<f64>) -> RegionQueryHit {
        RegionQueryHit {
            text: text.into(),
            score,
        }
    }

    #[test]
    fn queries_are_planned_by_equivalence_class() {
        let plan = plan_region_queries(
            &[],
            &names(&["hat"]),
            &[
                term("hair_bow", "g:1", &["t:9"]),
                term("hat_(object)", "t:5", &[]),
                // 同一等价类、表面形式不同：并入 hair bow
                term("hairbow", "g:1", &["t:9", "t:8"]),
                // 表面形式相同：并入 hat（自定义查询不参与）
                term("hat", "t:6", &[]),
                // 与 hat_(object) 同一等价类
                term("cap", "t:5", &[]),
                term("bow", "n:bow", &[]),
            ],
            32,
        );
        let shown = plan
            .queries
            .iter()
            .map(|p| {
                (
                    p.query.text.as_str(),
                    p.terms.clone(),
                    p.classes.clone(),
                    p.implies.clone(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            shown,
            vec![
                ("hat", vec![], vec![], vec![]),
                (
                    "hair bow",
                    names(&["hair_bow", "hairbow"]),
                    names(&["g:1"]),
                    names(&["t:9", "t:8"])
                ),
                (
                    "hat",
                    names(&["hat_(object)", "hat", "cap"]),
                    names(&["t:5", "t:6"]),
                    vec![]
                ),
                ("bow", names(&["bow"]), names(&["n:bow"]), vec![]),
            ]
        );
        assert_eq!(plan.queries[1].query.kind, RegionQueryKind::Term);
        assert_eq!(plan.queries[3].query.id, "q4");
        let cut = plan_region_queries(
            &[],
            &[],
            &[
                term("a", "t:1", &[]),
                term("b", "t:1", &[]),
                term("c", "t:2", &[]),
            ],
            1,
        );
        assert_eq!(cut.queries.len(), 1);
        assert_eq!(cut.queries[0].terms, names(&["a", "b"]));
        assert_eq!(cut.truncated, 1, "合并之后再截断");
    }

    #[test]
    fn queries_join_transitively_whatever_the_order() {
        let shown = |terms: &[QueryTerm]| {
            plan_region_queries(&[], &[], terms, 32)
                .queries
                .into_iter()
                .map(|p| (p.query.text, p.terms))
                .collect::<Vec<_>>()
        };
        // hat 与 hat_(object) 表面形式相同，与 headwear 同一等价类：三者是一个查询
        assert_eq!(
            shown(&[
                term("hat_(object)", "t:5", &[]),
                term("headwear", "g:2", &[]),
                term("hat", "g:2", &[]),
            ]),
            vec![(
                "hat".to_string(),
                names(&["hat_(object)", "headwear", "hat"])
            )]
        );
        // 查询按组中最先出现的词条排列，文字取它的表面形式
        assert_eq!(
            shown(&[
                term("headwear", "g:2", &[]),
                term("bow", "n:bow", &[]),
                term("hat_(object)", "t:5", &[]),
                term("hat", "g:2", &[]),
            ]),
            vec![
                (
                    "headwear".to_string(),
                    names(&["headwear", "hat_(object)", "hat"])
                ),
                ("bow".to_string(), names(&["bow"])),
            ]
        );
    }

    #[test]
    fn relations_between_queries() {
        use Relation::*;
        use RelationVia::*;
        let q = plan_region_queries(
            &[],
            &[],
            &[
                term("hair_ornament", "t:1", &[]),
                term("hair_bow", "t:2", &["t:1"]),
                term("bow", "t:3", &[]),
                term("blue_bow", "t:4", &[]),
                term("light_blue_bow", "t:5", &[]),
                term("blue_hair", "t:6", &[]),
                term("yellow_hair", "t:7", &[]),
                term("blonde_hair", "t:8", &[]),
                term("hair_ribbon", "t:9", &["t:1", "t:20"]),
                term("hat", "t:10", &[]),
                term("bag", "t:11", &[]),
                // 蕴含 bow：经由蕴含，而不是后缀
                term("red_bow", "t:12", &["t:3"]),
                term("hair", "t:13", &[]),
                term("blue", "t:14", &[]),
                term("red", "t:15", &[]),
                term("Two-Tone_Bow", "t:16", &[]),
            ],
            64,
        )
        .queries;
        let rel = |a: usize, b: usize| query_relation(&q[a], &q[b]);
        // 蕴含
        assert_eq!(rel(0, 1), Broader(Implication));
        assert_eq!(rel(1, 0), Narrower(Implication));
        assert_eq!(rel(2, 11), Broader(Implication), "蕴含优先于后缀");
        assert_eq!(rel(11, 2), Narrower(Implication));
        // 颜色修饰词的后缀（按词，小写）
        assert_eq!(rel(2, 3), Broader(Suffix));
        assert_eq!(rel(3, 2), Narrower(Suffix));
        assert_eq!(rel(2, 4), Broader(Suffix));
        assert_eq!(rel(3, 4), Broader(Suffix), "light blue bow 只多出 light");
        assert_eq!(rel(12, 5), Broader(Suffix));
        assert_eq!(rel(2, 15), Broader(Suffix), "two-tone 是修饰词，大小写不计");
        // 非修饰词的前缀不算：hair bow 与 bow 无关
        assert_eq!(rel(1, 2), Unrelated);
        assert_eq!(rel(2, 1), Unrelated);
        // 兄弟：去掉开头的修饰词之后相同，或蕴含同一个类
        for (a, b) in [(5, 6), (5, 7), (6, 7), (3, 11), (3, 15)] {
            assert_eq!(
                rel(a, b),
                Sibling,
                "{} / {}",
                q[a].query.text,
                q[b].query.text
            );
            assert_eq!(rel(b, a), Sibling);
        }
        assert_eq!(rel(1, 8), Sibling, "都蕴含 hair ornament");
        // 无关；只有修饰词的两个查询不是兄弟
        assert_eq!(rel(9, 10), Unrelated);
        assert_eq!(rel(13, 14), Unrelated);
        assert_eq!(rel(13, 5), Unrelated, "blue 不是 blue hair 的后缀");
        // 等价：共享一个类，或互相蕴含
        let mut same = q[3].clone();
        same.classes = q[2].classes.clone();
        assert_eq!(query_relation(&q[2], &same), Equivalent);
        let mut cyclic = q[3].clone();
        cyclic.implies = q[2].classes.clone();
        let mut back = q[2].clone();
        back.implies = cyclic.classes.clone();
        assert_eq!(query_relation(&back, &cyclic), Equivalent);
        // 自定义查询与任何查询都无关
        let p = plan_region_queries(
            &[RegionQueryKind::Watermark],
            &names(&["bow", "blue bow"]),
            &[term("blue_bow", "t:4", &[]), term("bow", "t:3", &[])],
            64,
        )
        .queries;
        for (a, b) in [(1, 2), (1, 3), (2, 4), (4, 1), (0, 3)] {
            assert_eq!(query_relation(&p[a], &p[b]), Unrelated, "{a} {b}");
        }
        assert_eq!(query_relation(&p[4], &p[3]), Broader(Suffix));
    }

    #[test]
    fn generic_boxes_merge_into_the_specific_one() {
        let plan = plan_region_queries(&[], &[], &unknown(&["bow", "blue_bow", "cup", "hat"]), 32);
        let b1 = [0.1, 0.1, 0.5, 0.5];
        // 与 b1 的 IoU 0.875（不去重）
        let b2 = [0.1, 0.1, 0.5, 0.45];
        // 与 b1、b2 的 IoU 0.95、0.92
        let blue = [0.1, 0.1, 0.5, 0.48];
        let cup = [0.6, 0.6, 0.9, 0.9];
        let results = vec![
            ok("q1", vec![scored(b1, None), scored(b2, Some(0.7))]),
            ok("q2", vec![scored(blue, Some(0.9))]),
            ok("q3", vec![scored(cup, Some(0.5))]),
            result("q4", RegionStatus::Empty, vec![]),
        ];
        let out = run(&plan, results.clone(), MergeOptions::default());
        assert_eq!(out.entries.len(), 2);
        let e = &out.entries[0];
        assert_eq!(e.item.text, "blue bow");
        assert_eq!(e.query.text, "blue bow");
        assert_eq!(e.item.bbox, to_baseline_bbox(blue, SIZE));
        assert_eq!(e.score, Some(0.9));
        assert_eq!(e.item.terms, names(&["blue_bow", "bow"]), "具体的词条在前");
        assert_eq!(
            e.also_matched,
            vec![hit("bow", Some(0.7))],
            "同一文字只列一次，分数取较大的非 null 值"
        );
        assert!(e.overlaps.is_empty());
        assert_eq!(out.entries[1].item.text, "cup");
        let counts: Vec<(u32, u32)> = out.queries.iter().map(|q| (q.boxes, q.merged)).collect();
        assert_eq!(counts, vec![(0, 2), (1, 0), (1, 0), (0, 0)]);
        assert_eq!(out.merged_boxes, 2);
        assert_eq!(out.dropped_boxes, 0);
        assert_eq!(
            out.not_located,
            names(&["hat"]),
            "有框并入其它条目的查询不算未定位"
        );
        // 合并之前的重叠对：泛的一方为 a
        let pairs = out
            .overlap_pairs
            .iter()
            .map(|p| {
                (
                    p.a.text.as_str(),
                    p.b.text.as_str(),
                    p.relation,
                    p.via,
                    p.iou,
                    p.ios,
                    p.outcome,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            pairs,
            vec![
                (
                    "bow",
                    "blue bow",
                    QueryRelation::Generic,
                    Some(RelationVia::Suffix),
                    0.95,
                    1.0,
                    OverlapOutcome::Merged
                ),
                (
                    "bow",
                    "blue bow",
                    QueryRelation::Generic,
                    Some(RelationVia::Suffix),
                    0.921,
                    1.0,
                    OverlapOutcome::Merged
                ),
            ]
        );
        assert_eq!(out.overlap_pairs[1].a.score, Some(0.7));
        assert_eq!(out.overlap_pairs[1].b.score, Some(0.9));

        // 关闭：不合并、不标记，重叠对照样记录；同一个框的 id 与合并时相同
        let off = run(&plan, results, OFF);
        assert_eq!(off.entries.len(), 4);
        assert!(
            off.entries
                .iter()
                .all(|e| e.also_matched.is_empty() && e.overlaps.is_empty())
        );
        assert_eq!(off.merged_boxes, 0);
        assert!(off.queries.iter().all(|q| q.merged == 0));
        assert_eq!(off.overlap_pairs.len(), 2);
        assert!(
            off.overlap_pairs
                .iter()
                .all(|p| p.outcome == OverlapOutcome::None)
        );
        assert_eq!(off.entries[2].item.id, out.entries[0].item.id);
        assert_eq!(off.entries[3].item.id, out.entries[1].item.id);
        assert_eq!(
            out.entries[0].item.id,
            region_item_id("m@-", ItemLabel::Object, "blue bow", blue, 0)
        );
        assert_eq!(off.entries[2].item.terms, names(&["blue_bow"]));
    }

    #[test]
    fn components_without_a_unique_specific_box_are_flagged() {
        let plan = plan_region_queries(&[], &[], &unknown(&["bow", "blue_bow", "red_bow"]), 32);
        let b = [0.2, 0.2, 0.6, 0.6];
        let out = run(
            &plan,
            vec![
                ok("q1", vec![scored(b, Some(0.4))]),
                ok("q2", vec![scored(b, Some(0.8))]),
                ok("q3", vec![scored(b, None)]),
            ],
            MergeOptions::default(),
        );
        let shown: Vec<(&str, Vec<String>)> = out
            .entries
            .iter()
            .map(|e| (e.item.text.as_str(), e.overlaps.clone()))
            .collect();
        assert_eq!(
            shown,
            vec![
                ("bow", names(&["blue bow", "red bow"])),
                ("blue bow", names(&["bow", "red bow"])),
                ("red bow", names(&["bow", "blue bow"])),
            ]
        );
        assert!(out.entries.iter().all(|e| e.also_matched.is_empty()));
        assert_eq!(out.merged_boxes, 0);
        let pairs: Vec<(&str, &str, QueryRelation, OverlapOutcome)> = out
            .overlap_pairs
            .iter()
            .map(|p| (p.a.text.as_str(), p.b.text.as_str(), p.relation, p.outcome))
            .collect();
        assert_eq!(
            pairs,
            vec![
                (
                    "bow",
                    "blue bow",
                    QueryRelation::Generic,
                    OverlapOutcome::Flagged
                ),
                (
                    "bow",
                    "red bow",
                    QueryRelation::Generic,
                    OverlapOutcome::Flagged
                ),
                (
                    "blue bow",
                    "red bow",
                    QueryRelation::Sibling,
                    OverlapOutcome::Flagged
                ),
            ]
        );
    }

    #[test]
    fn only_the_overlapping_generic_box_merges() {
        let plan = plan_region_queries(
            &[],
            &[],
            &[
                term("hair_ornament", "t:1", &[]),
                term("hair_bow", "t:2", &["t:1"]),
            ],
            32,
        );
        let out = run(
            &plan,
            vec![
                ok(
                    "q1",
                    vec![
                        scored([0.1, 0.1, 0.3, 0.3], Some(0.6)),
                        scored([0.6, 0.6, 0.9, 0.9], Some(0.5)),
                    ],
                ),
                ok("q2", vec![scored([0.1, 0.1, 0.3, 0.31], Some(0.7))]),
            ],
            MergeOptions::default(),
        );
        let shown: Vec<(&str, Vec<String>, Vec<RegionQueryHit>)> = out
            .entries
            .iter()
            .map(|e| {
                (
                    e.item.text.as_str(),
                    e.item.terms.clone(),
                    e.also_matched.clone(),
                )
            })
            .collect();
        // 合并的条目位于 hair ornament 第一个框的位置
        assert_eq!(
            shown,
            vec![
                (
                    "hair bow",
                    names(&["hair_bow", "hair_ornament"]),
                    vec![hit("hair ornament", Some(0.6))]
                ),
                ("hair ornament", names(&["hair_ornament"]), vec![]),
            ]
        );
        assert_eq!((out.queries[0].boxes, out.queries[0].merged), (1, 1));
        assert_eq!((out.queries[1].boxes, out.queries[1].merged), (1, 0));
        assert_eq!(out.overlap_pairs.len(), 1);
        let p = &out.overlap_pairs[0];
        assert_eq!(
            (p.a.text.as_str(), p.relation, p.via, p.outcome),
            (
                "hair ornament",
                QueryRelation::Generic,
                Some(RelationVia::Implication),
                OverlapOutcome::Merged
            )
        );
    }

    #[test]
    fn siblings_are_flagged_and_the_threshold_applies() {
        let plan = plan_region_queries(
            &[],
            &[],
            &unknown(&["blue_hair", "yellow_hair", "blonde_hair"]),
            32,
        );
        let results = vec![
            ok("q1", vec![scored([0.1, 0.1, 0.5, 0.5], None)]),
            // 与 blue hair 的 IoU 0.93
            ok("q2", vec![scored([0.1, 0.1, 0.5, 0.47], None)]),
            // 与前两个的 IoU 0.6、0.65
            ok("q3", vec![scored([0.1, 0.1, 0.5, 0.34], None)]),
        ];
        let overlaps = |out: &RegionOutcome| -> Vec<Vec<String>> {
            out.entries.iter().map(|e| e.overlaps.clone()).collect()
        };
        let strict = run(&plan, results.clone(), MergeOptions::default());
        assert_eq!(strict.entries.len(), 3, "兄弟不会互相合并");
        assert_eq!(
            overlaps(&strict),
            vec![names(&["yellow hair"]), names(&["blue hair"]), vec![]]
        );
        let outcomes = |out: &RegionOutcome| -> Vec<OverlapOutcome> {
            out.overlap_pairs.iter().map(|p| p.outcome).collect()
        };
        assert_eq!(
            outcomes(&strict),
            vec![
                OverlapOutcome::Flagged,
                OverlapOutcome::None,
                OverlapOutcome::None
            ]
        );
        assert!(
            strict
                .overlap_pairs
                .iter()
                .all(|p| p.relation == QueryRelation::Sibling && p.via.is_none())
        );
        let loose = run(
            &plan,
            results.clone(),
            MergeOptions {
                merge_related: true,
                overlap_iou: 0.55,
            },
        );
        assert_eq!(
            overlaps(&loose),
            vec![
                names(&["yellow hair", "blonde hair"]),
                names(&["blue hair", "blonde hair"]),
                names(&["blue hair", "yellow hair"]),
            ]
        );
        assert!(
            overlaps(&run(&plan, results, OFF))
                .iter()
                .all(Vec::is_empty)
        );

        // 泛化的框也按下限合并：IoU 0.75
        let plan = plan_region_queries(&[], &[], &unknown(&["bow", "blue_bow"]), 32);
        let results = vec![
            ok("q1", vec![scored([0.1, 0.1, 0.5, 0.5], None)]),
            ok("q2", vec![scored([0.1, 0.1, 0.5, 0.4], None)]),
        ];
        assert_eq!(
            run(&plan, results.clone(), MergeOptions::default())
                .entries
                .len(),
            2
        );
        let merged = run(
            &plan,
            results,
            MergeOptions {
                merge_related: true,
                overlap_iou: 0.7,
            },
        );
        assert_eq!(merged.entries.len(), 1);
        assert_eq!(merged.overlap_pairs[0].outcome, OverlapOutcome::Merged);
    }

    #[test]
    fn siblings_merge_together_into_a_more_specific_query() {
        // bow 与 hair ornament 都蕴含 accessory（兄弟）；hair bow 蕴含两者
        let plan = plan_region_queries(
            &[],
            &[],
            &[
                term("bow", "t:1", &["t:9"]),
                term("hair_ornament", "t:2", &["t:9"]),
                term("hair_bow", "t:3", &["t:1", "t:2", "t:9"]),
            ],
            32,
        );
        let at = [0.1, 0.1, 0.5, 0.5];
        let results = vec![
            ok("q1", vec![scored(at, Some(0.5))]),
            ok("q2", vec![scored(at, Some(0.6))]),
            ok("q3", vec![scored(at, Some(0.7))]),
        ];
        let out = run(&plan, results.clone(), MergeOptions::default());
        let [entry] = &out.entries[..] else {
            panic!("一个条目：{:?}", out.entries);
        };
        assert_eq!(entry.item.text, "hair bow");
        assert_eq!(
            entry.also_matched,
            vec![hit("bow", Some(0.5)), hit("hair ornament", Some(0.6))]
        );
        assert!(entry.overlaps.is_empty());
        let shown = out
            .overlap_pairs
            .iter()
            .map(|p| (p.a.text.as_str(), p.b.text.as_str(), p.relation, p.outcome))
            .collect::<Vec<_>>();
        assert_eq!(
            shown,
            vec![
                (
                    "bow",
                    "hair ornament",
                    QueryRelation::Sibling,
                    OverlapOutcome::Merged
                ),
                (
                    "bow",
                    "hair bow",
                    QueryRelation::Generic,
                    OverlapOutcome::Merged
                ),
                (
                    "hair ornament",
                    "hair bow",
                    QueryRelation::Generic,
                    OverlapOutcome::Merged
                ),
            ]
        );
        // 没有 hair bow 时两者只互相标记
        let out = run(&plan, results[..2].to_vec(), MergeOptions::default());
        assert_eq!(out.entries.len(), 2);
        assert_eq!(out.entries[0].overlaps, names(&["hair ornament"]));
    }

    #[test]
    fn the_item_limit_applies_after_merging() {
        // obj i 与 blue obj i 各 4 个框，位置相同
        let terms: Vec<QueryTerm> = (0..18)
            .flat_map(|i| {
                [
                    QueryTerm::unknown(&format!("obj_{i}")),
                    QueryTerm::unknown(&format!("blue_obj_{i}")),
                ]
            })
            .collect();
        let plan = plan_region_queries(&[], &[], &terms, 64);
        assert_eq!(plan.queries.len(), 36);
        let results: Vec<RegionResult> = (0..36)
            .map(|i| {
                ok(
                    &format!("q{}", i + 1),
                    (0..4)
                        .map(|j| {
                            let x = f64::from(j) * 0.25;
                            scored([x, 0.0, x + 0.2, 0.5], None)
                        })
                        .collect(),
                )
            })
            .collect();
        let on = run(&plan, results.clone(), MergeOptions::default());
        // 72 个合并的条目，各在 obj i 的框的位置；超出上限的 8 个条目连同并入它们的 8 个框一起丢弃
        assert_eq!(on.entries.len(), MAX_REGION_ITEMS);
        assert_eq!(on.merged_boxes, 64);
        assert_eq!(on.dropped_boxes, 16, "合并之后再按上限丢弃");
        assert_eq!(boxes_accounted(&on), 144);
        assert!(
            on.entries
                .iter()
                .all(|e| e.item.text.starts_with("blue obj"))
        );
        assert_eq!(
            on.not_located,
            names(&["obj_16", "blue_obj_16", "obj_17", "blue_obj_17"]),
            "条目全部超出上限的查询仍算未定位"
        );
        assert_eq!(on.overlap_pairs.len(), MAX_OVERLAP_PAIRS);
        let off = run(&plan, results, OFF);
        assert_eq!(off.entries.len(), MAX_REGION_ITEMS);
        assert_eq!(off.dropped_boxes, 144 - 64);
        assert_eq!(boxes_accounted(&off), 144);
        // 合并之后才进入上限的条目，id 与不合并时（不计上限）同一个框的 id 相同
        let last = on.entries.last().unwrap();
        assert_eq!(last.item.text, "blue obj 15");
        assert_eq!(
            last.item.id,
            region_item_id(
                "m@-",
                ItemLabel::Object,
                "blue obj 15",
                [0.75, 0.0, 0.95, 0.5],
                0
            )
        );
    }

    /// 成为条目、并入条目与丢弃的框数之和。
    fn boxes_accounted(out: &RegionOutcome) -> u32 {
        out.queries.iter().map(|q| q.boxes + q.merged).sum::<u32>() + out.dropped_boxes
    }

    #[test]
    fn a_merged_entry_takes_the_place_of_its_first_box() {
        // bow 最先，之后 64 个无关的框，最后是与 bow 同一处的 blue bow
        let mut terms = unknown(&["bow"]);
        terms.extend((0..16).map(|i| QueryTerm::unknown(&format!("obj_{i}"))));
        terms.push(QueryTerm::unknown("blue_bow"));
        let plan = plan_region_queries(&[], &[], &terms, 64);
        assert_eq!(plan.queries.len(), 18);
        let bow = [0.0, 0.6, 0.3, 0.9];
        let mut results = vec![ok("q1", vec![scored(bow, Some(0.6))])];
        results.extend((0..16).map(|i| {
            ok(
                &format!("q{}", i + 2),
                (0..4)
                    .map(|j| {
                        let x = f64::from(j) * 0.25;
                        scored([x, 0.0, x + 0.2, 0.5], None)
                    })
                    .collect(),
            )
        }));
        results.push(ok("q18", vec![scored(bow, Some(0.9))]));

        let on = run(&plan, results.clone(), MergeOptions::default());
        assert_eq!(on.entries.len(), MAX_REGION_ITEMS);
        let first = &on.entries[0];
        assert_eq!(first.item.text, "blue bow");
        assert_eq!(first.also_matched, vec![hit("bow", Some(0.6))]);
        assert_eq!(
            first.item.id,
            region_item_id("m@-", ItemLabel::Object, "blue bow", bow, 0),
            "id 仍是条目自己的框的"
        );
        assert_eq!(on.entries.last().unwrap().item.text, "obj 15");
        assert_eq!((on.queries[0].boxes, on.queries[0].merged), (0, 1));
        assert_eq!(on.queries[17].boxes, 1);
        assert_eq!(on.queries[16].boxes, 3);
        assert_eq!((on.merged_boxes, on.dropped_boxes), (1, 1));
        assert_eq!(boxes_accounted(&on), 66);
        assert!(on.not_located.is_empty());

        let off = run(&plan, results, OFF);
        assert_eq!(off.entries[0].item.text, "bow");
        assert_eq!((off.merged_boxes, off.dropped_boxes), (0, 2));
        assert_eq!(off.not_located, names(&["blue_bow"]));
        assert_eq!(boxes_accounted(&off), 66);
    }

    #[test]
    fn overlap_pairs_thresholds_orientation_order_and_cap() {
        let plan = plan_region_queries(
            &[RegionQueryKind::Watermark],
            &names(&["sign"]),
            &unknown(&["blue_bow", "bow"]),
            32,
        );
        let out = run(
            &plan,
            vec![
                // 固定查询不参与
                ok("q1", vec![scored([0.0, 0.0, 0.2, 0.2], Some(0.5))]),
                ok("q2", vec![scored([0.0, 0.0, 0.2, 0.2], Some(0.3))]),
                ok("q3", vec![scored([0.5, 0.5, 0.9, 0.9], Some(0.9))]),
                ok(
                    "q4",
                    vec![
                        // 在 blue bow 之内：IoU 0.094，IoS 1
                        scored([0.6, 0.6, 0.7, 0.75], Some(0.123_456)),
                        // 与 sign 的 IoU 0.7
                        scored([0.0, 0.0, 0.2, 0.14], None),
                        // 与 blue bow 的 IoU 0.05、IoS 0.25：不记录
                        scored([0.8, 0.8, 1.0, 1.0], None),
                    ],
                ),
            ],
            MergeOptions::default(),
        );
        assert_eq!(
            out.overlap_pairs,
            vec![
                RegionOverlapPair {
                    a: hit("sign", Some(0.3)),
                    b: hit("bow", None),
                    relation: QueryRelation::Unrelated,
                    via: None,
                    iou: 0.7,
                    ios: 1.0,
                    outcome: OverlapOutcome::None,
                },
                RegionOverlapPair {
                    a: hit("bow", Some(0.1235)),
                    b: hit("blue bow", Some(0.9)),
                    relation: QueryRelation::Generic,
                    via: Some(RelationVia::Suffix),
                    iou: 0.094,
                    ios: 1.0,
                    outcome: OverlapOutcome::None,
                },
            ]
        );
        assert_eq!(out.entries.len(), 6, "IoU 低于下限：不合并");

        // 至多 256 对；IoU 相同时按候选的顺序
        let terms: Vec<QueryTerm> = (0..24)
            .map(|i| QueryTerm::unknown(&format!("t_{i}")))
            .collect();
        let plan = plan_region_queries(&[], &[], &terms, 64);
        let results = (0..24)
            .map(|i| {
                ok(
                    &format!("q{}", i + 1),
                    vec![scored([0.1, 0.1, 0.4, 0.4], None)],
                )
            })
            .collect();
        let out = run(&plan, results, MergeOptions::default());
        assert_eq!(out.overlap_pairs.len(), MAX_OVERLAP_PAIRS, "276 对截到 256");
        let first = &out.overlap_pairs[0];
        let last = &out.overlap_pairs[MAX_OVERLAP_PAIRS - 1];
        assert_eq!(
            (first.a.text.as_str(), first.b.text.as_str()),
            ("t 0", "t 1")
        );
        assert_eq!(
            (last.a.text.as_str(), last.b.text.as_str()),
            ("t 17", "t 18")
        );
        assert!(out.overlap_pairs.iter().all(|p| p.iou == 1.0));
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
