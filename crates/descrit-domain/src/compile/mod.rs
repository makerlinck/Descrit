//! 编译管线的确定性部分（docs/03 §1 的 ①②③⑦⑧，⑤ 中只有 C1；plans/M3-datasets.md §3.4.4）。
//!
//! 每一步都是纯函数：输入是基准内容、本资源的词条事实（[`Facts`]）与运行级上下文（[`RunContext`]），输出是
//! 状态、文本与追踪（[`Compiled`]）。指纹、缓存与修补在 app 中。
//!
//! 1. 准入：审核状态在 `review_states` 中 → 分级 → 必需字段，第一个不满足的作为跳过原因；
//! 2. 删除集 D（启用的规则取并集；`with_grounded_terms` 按全部 item_labels 规则删除的条目的并集判断）；
//! 3. 结构删除：`tags' = tags − D.terms`，`items' = items − D.items`，C1 断言子集关系；剩下的内容词条为空时，
//!    `require` 含 tags 则跳过（`empty_output`），否则继续并带 `empty_content` 警告；
//! 4. 插入：`constant`（未绑定或为空串的可选参数不输出）、`map`（分级）；按写法原样输出；
//! 5. 渲染：改名（弃用替代，再按命名基准）→ 排序 → 字符转换（verbatim 与插入的 token 不转换）→ 去重（插入的
//!    token 也参与，开头的插入排在最前）→ 以 separator 连接。

mod config;
mod facts;
mod trace;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use config::*;
pub use facts::*;
pub use trace::*;

use crate::{AssetId, BaselineContent, EntityId, ReviewState, TermCategory};

/// 编译器版本（契约 `CompileRun.compiler_version`）：管线的语义改变时递增，进入每个产物的指纹。
pub const COMPILER_VERSION: &str = "1";

/// 跳过原因（契约 `SkipReason`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    ReviewState,
    Rating,
    MissingTags,
    MissingNl,
    MissingItems,
    EmptyOutput,
}

impl SkipReason {
    pub const ALL: [SkipReason; 6] = [
        Self::ReviewState,
        Self::Rating,
        Self::MissingTags,
        Self::MissingNl,
        Self::MissingItems,
        Self::EmptyOutput,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReviewState => "review_state",
            Self::Rating => "rating",
            Self::MissingTags => "missing_tags",
            Self::MissingNl => "missing_nl",
            Self::MissingItems => "missing_items",
            Self::EmptyOutput => "empty_output",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s)
    }
}

/// 产物的警告（契约 `OutputWarning`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputWarning {
    /// 审核状态为 empty
    Unannotated,
    /// 审核状态为 draft 或 derived
    Unreviewed,
    /// require 不含 tags，产物没有内容词条
    EmptyContent,
}

impl OutputWarning {
    pub const ALL: [OutputWarning; 3] = [Self::Unannotated, Self::Unreviewed, Self::EmptyContent];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unannotated => "unannotated",
            Self::Unreviewed => "unreviewed",
            Self::EmptyContent => "empty_content",
        }
    }

    /// 存储用的位（`outputs.warnings`）。
    pub fn bit(self) -> u8 {
        match self {
            Self::Unannotated => 1,
            Self::Unreviewed => 2,
            Self::EmptyContent => 4,
        }
    }

    pub fn from_bits(bits: u8) -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|w| bits & w.bit() != 0)
            .collect()
    }

    pub fn to_bits(warnings: &[Self]) -> u8 {
        warnings.iter().fold(0, |acc, w| acc | w.bit())
    }
}

/// 编译的实现错误（C1 断言失败）：该项记为失败（错误码 internal，不可重试）。
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CompileError {
    #[error("C1 subset check failed: {0}")]
    SubsetViolated(String),
}

/// C1：结构删除的结果是原内容的子集（`tags' ⊆ tags`、`items' ⊆ items`；构造上已保证，这里再断言一次）。
pub fn check_subset(
    tags: &[String],
    kept_tags: &[&str],
    items: &[String],
    kept_items: &[&str],
) -> Result<(), CompileError> {
    let all: HashSet<&str> = tags.iter().map(String::as_str).collect();
    if let Some(t) = kept_tags.iter().find(|t| !all.contains(**t)) {
        return Err(CompileError::SubsetViolated(format!(
            "tag {t} is not in the baseline"
        )));
    }
    let all: HashSet<&str> = items.iter().map(String::as_str).collect();
    if let Some(i) = kept_items.iter().find(|i| !all.contains(**i)) {
        return Err(CompileError::SubsetViolated(format!(
            "item {i} is not in the baseline"
        )));
    }
    Ok(())
}

/// 运行级上下文：配置、绑定、规则中名称的解析结果与打乱顺序的种子。
pub struct RunContext<'a> {
    pub config: &'a ProfileConfig,
    /// 只含配置声明的参数（[`effective_bindings`]）
    pub bindings: &'a Bindings,
    /// `terms` 规则中的名称 → 它解析到的等价类（无法解析时为 None）
    pub rule_classes: &'a BTreeMap<String, Option<String>>,
    /// `tag_order = shuffle` 时的种子（resolved_seed）
    pub seed: Option<&'a str>,
}

/// 被编译的资源（冻结的修订）。
pub struct Subject<'a> {
    pub asset_id: &'a AssetId,
    pub review_state: ReviewState,
    pub content: &'a BaselineContent,
}

/// 编译结果：文本（跳过时为 None）与追踪。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compiled {
    pub text: Option<String>,
    pub trace: Trace,
}

/// 文档中出现的名称（tags；条目上的词条都在 tags 中），去重：指纹的 `facts` 只含这些名称的事实。
pub fn content_names(content: &BaselineContent) -> BTreeSet<&str> {
    content.tags.iter().map(String::as_str).collect()
}

fn category_rank(c: TermCategory) -> u8 {
    match c {
        TermCategory::Character => 0,
        TermCategory::Copyright => 1,
        TermCategory::Artist => 2,
        TermCategory::General => 3,
        TermCategory::Meta => 4,
        TermCategory::Unknown => 5,
    }
}

/// shuffle 的排序键：`sha256(seed ‖ "\n" ‖ asset_id ‖ "\n" ‖ 改名后的名称)` 的十六进制（docs/03 §7）。
pub fn shuffle_key(seed: &str, asset_id: &AssetId, name: &str) -> String {
    let mut h = Sha256::new();
    h.update(seed.as_bytes());
    h.update(b"\n");
    h.update(asset_id.as_str().as_bytes());
    h.update(b"\n");
    h.update(name.as_bytes());
    let digest: [u8; 32] = h.finalize().into();
    crate::hex_lower(&digest)
}

/// 编译读到的审核状态：不在 `review_states` 中时为 `excluded`，否则为它决定的警告类别（`unannotated`、
/// `unreviewed`、`reviewed`）。进入输入指纹：状态改变而文档不变时，只有编译结果可能不同的改变才改变指纹
/// （例如 verified 与 sampled 之间不改变）。
pub fn review_input(admission: &Admission, state: ReviewState) -> &'static str {
    if !admission.review_states.contains(&state) {
        return "excluded";
    }
    match state {
        ReviewState::Empty => "unannotated",
        ReviewState::Draft | ReviewState::Derived => "unreviewed",
        ReviewState::Sampled | ReviewState::Verified => "reviewed",
    }
}

/// ① 准入。返回警告，或第一个不满足的条件。
pub fn admit(
    admission: &Admission,
    state: ReviewState,
    content: &BaselineContent,
) -> Result<Vec<OutputWarning>, SkipReason> {
    if !admission.review_states.contains(&state) {
        return Err(SkipReason::ReviewState);
    }
    if let Some(ratings) = &admission.ratings
        && !content.rating.is_some_and(|r| ratings.contains(&r))
    {
        return Err(SkipReason::Rating);
    }
    for field in &admission.require {
        let missing = match field {
            RequiredField::Tags => content.tags.is_empty(),
            RequiredField::Nl => content.nl.is_none(),
            RequiredField::Items => content.items.is_empty(),
        };
        if missing {
            return Err(match field {
                RequiredField::Tags => SkipReason::MissingTags,
                RequiredField::Nl => SkipReason::MissingNl,
                RequiredField::Items => SkipReason::MissingItems,
            });
        }
    }
    Ok(match state {
        ReviewState::Empty => vec![OutputWarning::Unannotated],
        ReviewState::Draft | ReviewState::Derived => vec![OutputWarning::Unreviewed],
        ReviewState::Sampled | ReviewState::Verified => Vec::new(),
    })
}

/// ② 删除集：每个词条、每个条目被哪些启用的规则删除（规则下标升序）。
pub struct DeleteSet {
    pub tags: Vec<Vec<u32>>,
    pub items: Vec<Vec<u32>>,
}

pub fn delete_set<F: Facts + ?Sized>(
    ctx: &RunContext<'_>,
    content: &BaselineContent,
    facts: &F,
) -> DeleteSet {
    let unknown: Vec<TermFacts> = content.tags.iter().map(|t| TermFacts::unknown(t)).collect();
    let fact = |i: usize| -> &TermFacts { facts.term(&content.tags[i]).unwrap_or(&unknown[i]) };
    let mut tags = vec![Vec::new(); content.tags.len()];
    // 条目先按全部启用的 item_labels 规则算出 D.items：with_grounded_terms 按这个并集判断（与规则顺序无关）
    let mut items: Vec<Vec<u32>> = vec![Vec::new(); content.items.len()];
    for (rule, (_, r)) in ctx.config.enabled_deletes().enumerate() {
        if let DeleteKind::ItemLabels { labels, .. } = &r.kind {
            for (j, item) in content.items.iter().enumerate() {
                if labels.contains(&item.label) {
                    items[j].push(rule as u32);
                }
            }
        }
    }
    // 每个词条关联到的条目（下标）
    let mut grounded: std::collections::HashMap<&str, Vec<usize>> =
        std::collections::HashMap::new();
    for (j, item) in content.items.iter().enumerate() {
        for t in &item.terms {
            grounded.entry(t.as_str()).or_default().push(j);
        }
    }
    for (rule, (_, r)) in ctx.config.enabled_deletes().enumerate() {
        let rule = rule as u32;
        match &r.kind {
            DeleteKind::Category { categories } => {
                for (i, del) in tags.iter_mut().enumerate() {
                    if categories.contains(&fact(i).category) {
                        del.push(rule);
                    }
                }
            }
            DeleteKind::EntityIntrinsics {
                entities,
                include_identity,
            } => {
                let set: BTreeSet<EntityId> = match entities {
                    EntitySelector::Present => (0..content.tags.len())
                        .filter_map(|i| fact(i).identity_of)
                        .collect(),
                    EntitySelector::List(list) => {
                        resolve_entities(list, ctx.bindings).into_iter().collect()
                    }
                };
                for (i, del) in tags.iter_mut().enumerate() {
                    let f = fact(i);
                    let intrinsic = f.intrinsic_of.iter().any(|e| set.contains(e));
                    let identity =
                        *include_identity && f.identity_of.is_some_and(|e| set.contains(&e));
                    if intrinsic || identity {
                        del.push(rule);
                    }
                }
            }
            DeleteKind::Terms {
                terms,
                expand_implied,
            } => {
                let classes: BTreeSet<&str> = terms
                    .iter()
                    .filter_map(|n| ctx.rule_classes.get(n).and_then(|c| c.as_deref()))
                    .collect();
                for (i, del) in tags.iter_mut().enumerate() {
                    let f = fact(i);
                    let hit = classes.contains(f.class.as_str())
                        || (*expand_implied
                            && f.implies.iter().any(|c| classes.contains(c.as_str())));
                    if hit {
                        del.push(rule);
                    }
                }
            }
            DeleteKind::ItemLabels {
                with_grounded_terms,
                ..
            } => {
                if *with_grounded_terms {
                    // 关联到的条目全部在 D.items 中、且至少一个由本规则删除的词条；没有关联到条目的不算
                    for (i, del) in tags.iter_mut().enumerate() {
                        let Some(on) = grounded.get(content.tags[i].as_str()) else {
                            continue;
                        };
                        let all_deleted = on.iter().all(|j| !items[*j].is_empty());
                        let by_this = on.iter().any(|j| items[*j].contains(&rule));
                        if all_deleted && by_this {
                            del.push(rule);
                        }
                    }
                }
            }
        }
    }
    DeleteSet { tags, items }
}

/// 一个候选的输出 token。
struct Token {
    /// 词条下标（>= 0）或 -(插入序号 + 1)
    source: i64,
    text: String,
}

/// 编译一个资源（①②③⑦⑧ 与 C1）。
pub fn compile<F: Facts + ?Sized>(
    ctx: &RunContext<'_>,
    subject: &Subject<'_>,
    facts: &F,
) -> Result<Compiled, CompileError> {
    let config = ctx.config;
    let content = subject.content;
    let mut trace = Trace::default();
    // ① 准入
    let mut warnings = match admit(&config.admission, subject.review_state, content) {
        Ok(w) => w,
        Err(reason) => {
            trace.skip = Some(reason);
            return Ok(Compiled { text: None, trace });
        }
    };
    let unknown: Vec<TermFacts> = content.tags.iter().map(|t| TermFacts::unknown(t)).collect();
    let fact = |i: usize| -> &TermFacts { facts.term(&content.tags[i]).unwrap_or(&unknown[i]) };
    // verbatim 只在有字符转换时读（没有时不影响输出，也不进入指纹：§8.1 第 19 条）
    if config.render.transforms_chars() {
        for i in 0..content.tags.len() {
            if fact(i).output_verbatim {
                trace.verbatim.push(i as u32);
            }
        }
    }
    // ② 删除集与 ③ 结构删除
    let d = delete_set(ctx, content, facts);
    let mut kept: Vec<usize> = Vec::new();
    for (i, rules) in d.tags.iter().enumerate() {
        if rules.is_empty() {
            kept.push(i);
        } else {
            trace.deleted.push((i as u32, rules.clone()));
        }
    }
    let mut kept_items: Vec<&str> = Vec::new();
    for (j, rules) in d.items.iter().enumerate() {
        if rules.is_empty() {
            kept_items.push(&content.items[j].id);
        } else {
            trace.deleted_items.push((j as u32, rules.clone()));
        }
    }
    // ⑤ C1
    let kept_names: Vec<&str> = kept.iter().map(|i| content.tags[*i].as_str()).collect();
    let item_ids: Vec<String> = content.items.iter().map(|it| it.id.clone()).collect();
    check_subset(&content.tags, &kept_names, &item_ids, &kept_items)?;
    if kept.is_empty() && config.admission.requires(RequiredField::Tags) {
        // 跳过的产物不带警告（警告只针对 ok 与 patched 的产物计数）
        trace.skip = Some(SkipReason::EmptyOutput);
        return Ok(Compiled { text: None, trace });
    }
    // ⑦ 插入
    let mut head: Vec<Token> = Vec::new();
    let mut tail: Vec<Token> = Vec::new();
    for (rule, (_, r)) in config.enabled_inserts().enumerate() {
        let tokens: Vec<String> = match &r.kind {
            InsertKind::Constant { tokens } => tokens
                .iter()
                .filter_map(|t| match t {
                    TokenRef::Text(s) => Some(s.clone()),
                    TokenRef::Param(p) => ctx.bindings.get(p).filter(|v| !v.is_empty()).cloned(),
                })
                .collect(),
            InsertKind::Map { map } => content
                .rating
                .and_then(|r| map.get(&r))
                .cloned()
                .into_iter()
                .collect(),
        };
        for token in tokens {
            let k = trace.inserted.len();
            trace.inserted.push(Inserted {
                rule: rule as u32,
                position: r.position,
                token: token.clone(),
                deduplicated: false,
            });
            let t = Token {
                source: -(k as i64) - 1,
                text: token,
            };
            match r.position {
                InsertPosition::Head => head.push(t),
                InsertPosition::Tail => tail.push(t),
            }
        }
    }
    // ⑧ 渲染：改名
    let mut body: Vec<(usize, String, TermCategory, bool)> = Vec::with_capacity(kept.len());
    for &i in &kept {
        let f = fact(i);
        let mut name = content.tags[i].clone();
        let mut renames = Vec::new();
        if let Some(r) = &f.replaced_by {
            renames.push(Rename {
                reason: RenameReason::Deprecated,
                to: r.clone(),
            });
            name = r.clone();
        }
        // 命名基准的输出名只在配置了命名基准时读（与指纹的事实投影一致）
        if config.render.target_vocabulary.is_some()
            && let Some(v) = &f.vocabulary_name
        {
            renames.push(Rename {
                reason: RenameReason::TargetVocabulary,
                to: v.clone(),
            });
            name = v.clone();
        }
        if !renames.is_empty() {
            trace.renamed.push((i as u32, renames));
        }
        body.push((i, name, f.output_category, f.output_verbatim));
    }
    // 排序（插入的 token 不参与）
    match config.render.tag_order {
        TagOrder::Baseline => {}
        TagOrder::Category => body.sort_by_key(|(i, _, c, _)| (category_rank(*c), *i)),
        TagOrder::Shuffle => {
            let seed = ctx.seed.unwrap_or("");
            let mut keyed: Vec<(String, (usize, String, TermCategory, bool))> = body
                .into_iter()
                .map(|t| (shuffle_key(seed, subject.asset_id, &t.1), t))
                .collect();
            keyed.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.0.cmp(&b.1.0)));
            body = keyed.into_iter().map(|(_, t)| t).collect();
        }
    }
    // 字符转换（verbatim 不转换）
    let body: Vec<Token> = body
        .into_iter()
        .map(|(i, name, _, verbatim)| Token {
            source: i as i64,
            text: if verbatim {
                name
            } else {
                transform(&name, config).0
            },
        })
        .collect();
    // 去重：开头的插入、内容词条、结尾的插入依次参与，保留第一个
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    let mut content_left = false;
    for t in head.into_iter().chain(body).chain(tail) {
        if seen.insert(t.text.clone()) {
            content_left |= t.source >= 0;
            trace.order.push(t.source);
            out.push(t.text);
        } else if t.source >= 0 {
            trace.deduplicated.push(t.source as u32);
        } else {
            trace.inserted[(-t.source - 1) as usize].deduplicated = true;
        }
    }
    trace.deduplicated.sort_unstable();
    if !content_left && !config.admission.requires(RequiredField::Tags) {
        warnings.push(OutputWarning::EmptyContent);
    }
    trace.warnings = warnings;
    Ok(Compiled {
        text: Some(out.join(&config.render.separator)),
        trace,
    })
}

#[cfg(test)]
mod tests;
