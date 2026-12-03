//! 词表、基准、修订、提议与设置的只读查询（M2a）。

use std::collections::{HashMap, HashSet};

use descrit_domain::{
    AssetId, AutofillSettings, BaselineDocument, EntryOp, EntryValue, EquivalenceGroupId,
    ItemsSignals, NlGateSettings, NlSignals, NlVerdict, ProposalEntry, ProposalId, ProposalKind,
    ProposalStatus, Rating, RatingScores, ReferenceCategory, ReferenceSize, ReviewState,
    RevisionAction, TermCategory, TermId, Timestamp, VocabularyId, near_key, traits_from_column,
};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::{
    BaselineView, EntityRef, ItemEntryView, NlEntryView, PromptUseView, ProposalList, ProposalView,
    Queries, QueryError, QueryResult, RatingEntryView, RevisionDetail, RevisionPage,
    RevisionSummary, SettingsView, TagEntryView, TermBrief, TermMatch, TermPage,
    TermResolutionItem, TermView, cursor, data_err, references,
};

pub const TERM_PAGE_DEFAULT: u32 = 20;
pub const TERM_PAGE_MAX: u32 = 500;
/// 提供 q 时（自动补全）的上限。
pub const TERM_SUGGEST_MAX: u32 = 50;
pub const REVISION_PAGE_DEFAULT: u32 = 50;
pub const REVISION_PAGE_MAX: u32 = 200;
/// 资源的提议列表最多返回的条数。
pub const PROPOSAL_LIST_MAX: usize = 100;
/// `settings` 表中自动填充来源的键（与 app 一致）。
const AUTOFILL_KEY: &str = "autofill";
/// `settings` 表中 NL 门槛的键（与 descrit-app 的 `NL_GATE_KEY` 相同）。
const NL_GATE_KEY: &str = "nl_gate";

fn conversion(msg: impl std::fmt::Display) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        msg.to_string().into(),
    )
}

fn parse_ts(s: &str) -> QueryResult<Timestamp> {
    Timestamp::parse(s).map_err(data_err)
}

fn category(s: &str) -> rusqlite::Result<TermCategory> {
    TermCategory::parse(s).ok_or_else(|| conversion(format!("term category {s}")))
}

/// `TermBrief` 的列（词条表别名为 `t`）。
pub(crate) const BRIEF: &str =
    "t.term_id, t.name, t.category, t.traits, t.deprecated, t.localizable";
/// `BRIEF` 的列数。
pub(crate) const BRIEF_LEN: usize = 6;

/// `BRIEF` 的六列。
pub(crate) fn brief_from_row(r: &Row<'_>, at: usize) -> rusqlite::Result<TermBrief> {
    let cat: String = r.get(at + 2)?;
    let traits: String = r.get(at + 3)?;
    Ok(TermBrief {
        term_id: TermId(r.get(at)?),
        name: r.get(at + 1)?,
        category: category(&cat)?,
        traits: traits_from_column(&traits),
        deprecated: r.get(at + 4)?,
        localizable: r.get(at + 5)?,
    })
}

/// 三列 `entity_id, kind, name`（LEFT JOIN entities，没有实体时为 NULL）。
fn entity_ref(r: &Row<'_>, at: usize) -> rusqlite::Result<Option<EntityRef>> {
    let id: Option<String> = r.get(at)?;
    let Some(id) = id else {
        return Ok(None);
    };
    let kind: String = r.get(at + 1)?;
    let bad = |what: String| {
        rusqlite::Error::FromSqlConversionFailure(at, rusqlite::types::Type::Text, what.into())
    };
    Ok(Some(EntityRef {
        entity_id: descrit_domain::EntityId::parse(&id).map_err(|e| bad(e.to_string()))?,
        kind: descrit_domain::EntityKind::parse(&kind)
            .ok_or_else(|| bad(format!("entity kind {kind}")))?,
        name: r.get(at + 2)?,
    }))
}

/// 可以为 NULL 的等价组 ID 列。
fn group_id(r: &Row<'_>, at: usize) -> rusqlite::Result<Option<EquivalenceGroupId>> {
    r.get::<_, Option<String>>(at)?
        .map(|s| EquivalenceGroupId::parse(&s).map_err(conversion))
        .transpose()
}

fn term_brief_by_id(conn: &Connection, id: Option<i64>) -> QueryResult<Option<TermBrief>> {
    let Some(id) = id else { return Ok(None) };
    Ok(conn
        .prepare_cached(&format!("SELECT {BRIEF} FROM terms t WHERE t.term_id = ?1"))?
        .query_row([id], |r| brief_from_row(r, 0))
        .optional()?)
}

fn term_brief_by_name(conn: &Connection, name: &str) -> QueryResult<Option<TermBrief>> {
    Ok(conn
        .prepare_cached(&format!("SELECT {BRIEF} FROM terms t WHERE t.name = ?1"))?
        .query_row([name], |r| brief_from_row(r, 0))
        .optional()?)
}

fn term_brief_by_alias(conn: &Connection, alias: &str) -> QueryResult<Option<TermBrief>> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT {BRIEF} FROM term_aliases a JOIN terms t ON t.term_id = a.term_id WHERE a.alias = ?1"
        ))?
        .query_row([alias], |r| brief_from_row(r, 0))
        .optional()?)
}

fn check_limit(limit: Option<u32>, default: u32, max: u32) -> QueryResult<u32> {
    let limit = limit.unwrap_or(default);
    if !(1..=max).contains(&limit) {
        return Err(QueryError::Invalid(format!("limit must be 1..={max}")));
    }
    Ok(limit)
}

fn category_clause(categories: &[TermCategory], params: &mut Vec<Value>) -> String {
    if categories.is_empty() {
        return String::new();
    }
    params.extend(
        categories
            .iter()
            .map(|c| Value::from(c.as_str().to_string())),
    );
    format!(
        " AND t.category IN ({})",
        vec!["?"; categories.len()].join(", ")
    )
}

/// 自动补全与浏览共用的词条条件（`listTerms` 的 in_use、include_deprecated、category）。
struct TermConditions<'a> {
    in_use: bool,
    include_deprecated: bool,
    categories: &'a [TermCategory],
    localizable: Option<bool>,
}

impl TermConditions<'_> {
    /// `AND ...` 子句（词条表别名为 `t`）。
    fn clause(&self, params: &mut Vec<Value>) -> String {
        let mut sql = category_clause(self.categories, params);
        if self.in_use {
            // `+`：不让它驱动 terms_usage 的范围扫描（那样每个索引项都要回表检查近似键或别名）
            sql.push_str(" AND +t.usage_count > 0");
        }
        if !self.include_deprecated {
            sql.push_str(" AND t.deprecated = 0");
        }
        if let Some(l) = self.localizable {
            sql.push_str(if l {
                " AND t.localizable = 1"
            } else {
                " AND t.localizable = 0"
            });
        }
        sql
    }
}

/// 自动补全的匹配方式（同一词条通过词条名命中排在通过别名、再排在通过等价的参考词条命中之前）。
const VIA_NAME: i64 = 0;
const VIA_ALIAS: i64 = 1;
const VIA_EQUIVALENT: i64 = 2;

/// 补全的等价分支（`UNION ALL …`）：从已启用参考词库（`enabled` 个 vrid 参数）的参考成员出发，近似键的条件
/// `cond`（列为 `m.near_key`）在成员行上判断——前缀为 `equivalence_members_vrid (vrid, near_key, …)` 覆盖索引上的
/// 范围，包含只扫描这个索引——命中的才取参考词条与同组的资源库词条。行数以已启用参考词库的成员数为界，不随参考
/// 词库的规模增长，也不为每个成员回表读参考词条（`--review` 的 1 万个成员时每次约 13 ms）。
pub(crate) fn equivalent_branch(enabled: usize, cond: &str, filter: &str) -> String {
    let marks = vec!["?"; enabled].join(", ");
    format!(
        " UNION ALL
         SELECT {BRIEF}, t.usage_count, NULL, rt.name, rt.vrid, rt.source_category, {VIA_EQUIVALENT},
                e.entity_id, e.kind, e.name, m.group_id
           FROM equivalence_members m
           CROSS JOIN reference_terms rt ON rt.reference_term_id = m.reference_term_id
           CROSS JOIN equivalence_members l ON l.group_id = m.group_id AND l.term_id IS NOT NULL
           CROSS JOIN terms t ON t.term_id = l.term_id
           LEFT JOIN entities e ON e.entity_id = t.entity_id
           WHERE m.vrid IN ({marks}) AND {cond}{filter}"
    )
}

/// 自动补全的结果：同一词条只出现一次（取最先命中的那条），收集到 `limit` 项为止。
struct Matches<'a> {
    limit: usize,
    seen: HashSet<i64>,
    out: Vec<TermMatch>,
    conditions: TermConditions<'a>,
    /// 已启用的参考词库（等价的参考词条只看它们，映射为 exclude 的不算）
    enabled: Vec<&'a references::Vocabulary>,
}

impl Matches<'_> {
    /// 一组匹配（词条名、别名，或与之等价的参考词条名命中），按 usage 降序、name 升序。`cond` 是近似键上的
    /// 条件，`{col}` 换成近似键的列；`key_params` 是它的参数。
    fn collect(&mut self, conn: &Connection, cond: &str, key_params: &[Value]) -> QueryResult<()> {
        let mut params: Vec<Value> = key_params.to_vec();
        let filter_name = self.conditions.clause(&mut params);
        params.extend(key_params.iter().cloned());
        let filter_alias = self.conditions.clause(&mut params);
        let on = |col: &str| cond.replace("{col}", col);
        let mut sql = format!(
            "SELECT {BRIEF}, t.usage_count, NULL, NULL, NULL, NULL, {VIA_NAME}, e.entity_id, e.kind, e.name,
                    g.group_id
               FROM terms t LEFT JOIN entities e ON e.entity_id = t.entity_id
               LEFT JOIN equivalence_members g ON g.term_id = t.term_id
               WHERE {}{filter_name}
             UNION ALL
             SELECT {BRIEF}, t.usage_count, a.alias, NULL, NULL, NULL, {VIA_ALIAS}, e.entity_id, e.kind, e.name,
                    g.group_id
               FROM term_aliases a JOIN terms t ON t.term_id = a.term_id
               LEFT JOIN entities e ON e.entity_id = t.entity_id
               LEFT JOIN equivalence_members g ON g.term_id = t.term_id WHERE {}{filter_alias}",
            on("t.near_key"),
            on("a.near_key"),
        );
        if !self.enabled.is_empty() {
            params.extend(self.enabled.iter().map(|v| Value::Integer(v.vrid)));
            params.extend(key_params.iter().cloned());
            let filter_equivalent = self.conditions.clause(&mut params);
            sql.push_str(&equivalent_branch(
                self.enabled.len(),
                &on("m.near_key"),
                &filter_equivalent,
            ));
        }
        sql.push_str(" ORDER BY 7 DESC, 2 ASC, 12 ASC, 8 ASC, 9 ASC");
        let mut st = conn.prepare_cached(&sql)?;
        let mut rows = st.query(params_from_iter(params.iter()))?;
        while self.out.len() < self.limit {
            let Some(r) = rows.next()? else { break };
            let id: i64 = r.get(0)?;
            if self.seen.contains(&id) {
                continue;
            }
            let equivalent: Option<String> = r.get(BRIEF_LEN + 2)?;
            if equivalent.is_some() {
                let vrid: i64 = r.get(BRIEF_LEN + 3)?;
                let source: String = r.get(BRIEF_LEN + 4)?;
                let excluded = self
                    .enabled
                    .iter()
                    .find(|v| v.vrid == vrid)
                    .is_none_or(|v| v.map.get(&source) == ReferenceCategory::Exclude);
                if excluded {
                    continue;
                }
            }
            self.seen.insert(id);
            let brief = brief_from_row(r, 0)?;
            self.out.push(TermMatch {
                term_id: brief.term_id,
                name: brief.name,
                category: brief.category,
                traits: brief.traits,
                deprecated: brief.deprecated,
                localizable: brief.localizable,
                entity: entity_ref(r, BRIEF_LEN + 6)?,
                usage: r.get::<_, i64>(BRIEF_LEN)? as u64,
                matched_alias: r.get(BRIEF_LEN + 1)?,
                matched_equivalent: equivalent,
                equivalence_group_id: group_id(r, BRIEF_LEN + 9)?,
            });
        }
        Ok(())
    }
}

/// `listTerms` 的浏览排序。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TermSort {
    /// 按名称升序
    #[default]
    Name,
    /// 按 usage 降序、名称升序
    Usage,
}

impl TermSort {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "name" => Some(Self::Name),
            "usage" => Some(Self::Usage),
            _ => None,
        }
    }
}

/// `GET /api/terms` 的参数（契约 `listTerms`）。
#[derive(Clone, Debug, Default)]
pub struct TermListQuery<'a> {
    /// 自动补全的输入；None 时为浏览
    pub q: Option<&'a str>,
    /// 只返回 usage > 0 的词条
    pub in_use: bool,
    /// 只用于浏览：近似键包含此文本的词条名或别名
    pub contains: Option<&'a str>,
    /// 只用于浏览
    pub sort: TermSort,
    pub include_deprecated: bool,
    pub categories: &'a [TermCategory],
    /// 只返回 localizable 等于该值的词条
    pub localizable: Option<bool>,
    pub limit: Option<u32>,
    pub cursor: Option<&'a str>,
}

/// 浏览的游标：排序、排序键（名称；sort=usage 时另有 usage）与 term_id。
#[derive(Serialize, Deserialize)]
struct TermCursor {
    s: TermSort,
    n: String,
    #[serde(default)]
    u: i64,
    id: i64,
}

#[derive(Deserialize)]
struct RatingPayload {
    scores: RatingScores,
}

/// nl 与 items 提议的 payload 中的信号（payload 中另有调用的记录，这里不读）。
#[derive(Deserialize)]
struct SignalsPayload<T> {
    signals: T,
}

/// nl 提议的 payload：信号与运行记录中的提示词。
#[derive(Deserialize)]
struct NlPayload {
    signals: NlSignals,
    #[serde(default)]
    run: Option<NlRunPayload>,
}

#[derive(Deserialize)]
struct NlRunPayload {
    prompt_version: String,
    #[serde(default)]
    prompt: Option<NlPromptPayload>,
}

#[derive(Deserialize)]
struct NlPromptPayload {
    preset: descrit_domain::prompt::PresetId,
    version: u32,
    sha256: String,
}

/// proposals 表的一行（`PROPOSAL_VIEW_COLUMNS`），条目已解析。
struct ProposalRow {
    proposal_id: ProposalId,
    asset_id: AssetId,
    provider: String,
    provider_version: String,
    kind: String,
    payload: String,
    entries: Vec<ProposalEntry>,
    base_revision: u64,
    status: ProposalStatus,
    created_at: Timestamp,
}

fn proposal_row(r: &Row<'_>) -> QueryResult<ProposalRow> {
    let id: String = r.get(0)?;
    let asset: String = r.get(1)?;
    let entries: String = r.get(6)?;
    let status: String = r.get(8)?;
    let created: String = r.get(9)?;
    Ok(ProposalRow {
        proposal_id: ProposalId::parse(&id).map_err(data_err)?,
        asset_id: AssetId::parse(&asset).map_err(data_err)?,
        provider: r.get(2)?,
        provider_version: r.get(3)?,
        kind: r.get(4)?,
        payload: r.get(5)?,
        entries: serde_json::from_str(&entries).map_err(data_err)?,
        base_revision: r.get::<_, i64>(7)? as u64,
        status: ProposalStatus::parse(&status).ok_or_else(|| data_err("proposal status"))?,
        created_at: parse_ts(&created)?,
    })
}

/// 每条 IN 查询的名称数（SQLite 的参数上限远大于此）。
const NAME_BATCH: usize = 500;

/// tags 提议条目读取时的分类：资源库词条的分类（按名称批量查询，每批 `NAME_BATCH` 个），以及不是资源库
/// 词条的名称在提供方（模型）参考词库中映射后的分类。
struct TagCategories {
    library: HashMap<String, TermCategory>,
    /// model_id → 名称 → 映射后的分类
    provider: HashMap<String, HashMap<String, TermCategory>>,
}

impl TagCategories {
    /// (分类, 是否为资源库词条)；都没有时为 unknown。
    fn get(&self, provider_version: &str, tag: &str) -> (TermCategory, bool) {
        if let Some(c) = self.library.get(tag) {
            return (*c, true);
        }
        let c = descrit_domain::provider_version_model(provider_version)
            .and_then(|m| self.provider.get(m))
            .and_then(|names| names.get(tag))
            .copied()
            .unwrap_or(TermCategory::Unknown);
        (c, false)
    }
}

fn tag_categories(conn: &Connection, rows: &[ProposalRow]) -> QueryResult<TagCategories> {
    let tag_rows: Vec<&ProposalRow> = rows
        .iter()
        .filter(|r| r.kind == ProposalKind::Tags.as_str())
        .collect();
    let names: Vec<&str> = tag_rows
        .iter()
        .flat_map(|r| r.entries.iter().filter_map(|e| e.tag()))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut library = HashMap::with_capacity(names.len());
    for batch in names.chunks(NAME_BATCH) {
        let mut st = conn.prepare(&format!(
            "SELECT name, category FROM terms WHERE name IN ({})",
            vec!["?"; batch.len()].join(", ")
        ))?;
        let mut q = st.query(params_from_iter(batch.iter()))?;
        while let Some(r) = q.next()? {
            let cat: String = r.get(1)?;
            library.insert(r.get(0)?, category(&cat)?);
        }
    }
    let mut by_model: std::collections::BTreeMap<&str, std::collections::BTreeSet<&str>> =
        std::collections::BTreeMap::new();
    for r in &tag_rows {
        let Some(model) = descrit_domain::provider_version_model(&r.provider_version) else {
            continue;
        };
        let missing = by_model.entry(model).or_default();
        for tag in r.entries.iter().filter_map(|e| e.tag()) {
            if !library.contains_key(tag) {
                missing.insert(tag);
            }
        }
    }
    let mut provider = HashMap::new();
    if by_model.values().any(|m| !m.is_empty()) {
        let vocabularies = references::vocabularies(conn)?;
        for (model, missing) in by_model {
            let names: Vec<&str> = missing.into_iter().collect();
            provider.insert(
                model.to_string(),
                references::provider_categories(conn, &vocabularies, model, &names)?,
            );
        }
    }
    Ok(TagCategories { library, provider })
}

fn proposal_view(
    conn: &Connection,
    row: ProposalRow,
    categories: &TagCategories,
) -> QueryResult<ProposalView> {
    let ProposalRow {
        proposal_id,
        asset_id,
        provider,
        provider_version,
        kind,
        payload,
        entries,
        base_revision,
        status,
        created_at,
    } = row;
    match ProposalKind::parse(&kind) {
        Some(ProposalKind::Tags) => {
            let mut views = Vec::with_capacity(entries.len());
            for e in entries {
                let EntryValue::Tag {
                    tag,
                    confidence,
                    reason,
                } = e.value
                else {
                    return Err(data_err("tags proposal entry is not a tag"));
                };
                let (category, in_library) = categories.get(&provider_version, &tag);
                views.push(TagEntryView {
                    key: e.key,
                    op: e.op,
                    tag,
                    category,
                    in_library,
                    confidence,
                    reason,
                    resolution: e.resolution,
                });
            }
            // add 在前（置信度降序），remove 在后（置信度升序）；没有置信度的保持存储的顺序、排在有置信度的之后
            views.sort_by(|a, b| {
                use std::cmp::Ordering;
                // 有置信度的在前；都有时 add 降序、remove 升序
                let by_conf = |descending: bool| match (a.confidence, b.confidence) {
                    (Some(x), Some(y)) if descending => y.total_cmp(&x),
                    (Some(x), Some(y)) => x.total_cmp(&y),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => Ordering::Equal,
                };
                match (a.op, b.op) {
                    (EntryOp::Add, EntryOp::Add) => by_conf(true),
                    (EntryOp::Add, _) => Ordering::Less,
                    (_, EntryOp::Add) => Ordering::Greater,
                    _ => by_conf(false),
                }
            });
            Ok(ProposalView::Tags {
                proposal_id,
                asset_id,
                provider,
                provider_version,
                status,
                base_revision,
                entries: views,
                created_at,
            })
        }
        Some(ProposalKind::Rating) => {
            let scores = serde_json::from_str::<RatingPayload>(&payload)
                .map_err(data_err)?
                .scores;
            let entries = entries
                .into_iter()
                .map(|e| {
                    let EntryValue::Rating { rating, confidence } = e.value else {
                        return Err(data_err("rating proposal entry is not a rating"));
                    };
                    Ok(RatingEntryView {
                        key: e.key,
                        op: e.op,
                        rating,
                        confidence,
                        resolution: e.resolution,
                    })
                })
                .collect::<QueryResult<Vec<_>>>()?;
            Ok(ProposalView::Rating {
                proposal_id,
                asset_id,
                provider,
                provider_version,
                status,
                base_revision,
                entries,
                scores,
                created_at,
            })
        }
        Some(ProposalKind::Nl) => {
            let NlPayload { signals, run } =
                serde_json::from_str::<NlPayload>(&payload).map_err(data_err)?;
            let prompt = match run.and_then(|r| Some((r.prompt?, r.prompt_version))) {
                Some((p, prompt_version)) => Some(PromptUseView {
                    preset: p.preset,
                    name: crate::calls::preset_name(conn, p.preset)?,
                    version: p.version,
                    sha256: p.sha256,
                    prompt_version,
                }),
                None => None,
            };
            let entries = entries
                .into_iter()
                .map(|e| {
                    let EntryValue::Nl { nl, nl_links } = e.value else {
                        return Err(data_err("nl proposal entry is not an nl"));
                    };
                    Ok(NlEntryView {
                        key: e.key,
                        op: e.op,
                        nl,
                        nl_links,
                        resolution: e.resolution,
                    })
                })
                .collect::<QueryResult<Vec<_>>>()?;
            Ok(ProposalView::Nl {
                proposal_id,
                asset_id,
                provider,
                provider_version,
                status,
                base_revision,
                entries,
                signals,
                prompt,
                created_at,
            })
        }
        Some(ProposalKind::Items) => {
            let signals = serde_json::from_str::<SignalsPayload<ItemsSignals>>(&payload)
                .map_err(data_err)?
                .signals;
            let entries = entries
                .into_iter()
                .map(|e| {
                    let EntryValue::Item {
                        item,
                        query,
                        score,
                        also_matched,
                        overlaps,
                    } = e.value
                    else {
                        return Err(data_err("items proposal entry is not an item"));
                    };
                    Ok(ItemEntryView {
                        key: e.key,
                        op: e.op,
                        item,
                        query,
                        score,
                        also_matched,
                        overlaps,
                        resolution: e.resolution,
                    })
                })
                .collect::<QueryResult<Vec<_>>>()?;
            Ok(ProposalView::Items {
                proposal_id,
                asset_id,
                provider,
                provider_version,
                status,
                base_revision,
                entries,
                signals,
                created_at,
            })
        }
        None => Err(data_err(format!("unknown proposal kind {kind}"))),
    }
}

const PROPOSAL_VIEW_COLUMNS: &str = "proposal_id, asset_id, provider, provider_version, kind, payload_json, entries_json, \
     base_revision, status, created_at";

fn asset_exists(conn: &Connection, asset: &AssetId) -> QueryResult<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM assets WHERE asset_id = ?1")?
        .query_row([asset.as_str()], |_| Ok(()))
        .optional()?
        .is_some())
}

fn parse_document(body: &str) -> QueryResult<BaselineDocument> {
    serde_json::from_str(body).map_err(data_err)
}

impl Queries {
    /// 自动补全（`q`）或浏览（按 sort 排序、游标分页，可以用 contains 筛选）。两种方式默认都不返回已弃用的词条。
    pub fn terms(&self, p: &TermListQuery<'_>) -> QueryResult<TermPage> {
        let conditions = TermConditions {
            in_use: p.in_use,
            include_deprecated: p.include_deprecated,
            categories: p.categories,
            localizable: p.localizable,
        };
        if let Some(q) = p.q {
            if p.contains.is_some() {
                return Err(QueryError::Invalid(
                    "contains is only for browsing (not with q)".into(),
                ));
            }
            let limit = check_limit(p.limit, TERM_PAGE_DEFAULT, TERM_SUGGEST_MAX)? as usize;
            let key = near_key(q.trim());
            if key.is_empty() {
                return Ok(TermPage {
                    items: Vec::new(),
                    next_cursor: None,
                });
            }
            let upper = format!("{key}\u{10FFFF}");
            return self.with(|conn| {
                let vocabularies = references::vocabularies(conn)?;
                let mut m = Matches {
                    limit,
                    seen: HashSet::new(),
                    out: Vec::new(),
                    conditions,
                    enabled: vocabularies.iter().filter(|v| v.enabled).collect(),
                };
                // 前缀组：走近似键索引的范围扫描（不用 LIKE：`_` 是 LIKE 的通配符）
                m.collect(
                    conn,
                    "{col} >= ? AND {col} < ?",
                    &[Value::from(key.clone()), Value::from(upper.clone())],
                )?;
                if m.out.len() < limit {
                    // 包含组：不是前缀的包含匹配。词条名沿 terms_usage (usage_count DESC, name, near_key) 走，
                    // 近似键在索引中、不必回表；命中多时凑够 limit 即停
                    m.collect(conn, "instr({col}, ?) > 1", &[Value::from(key)])?;
                }
                Ok(TermPage {
                    items: m.out,
                    next_cursor: None,
                })
            });
        }
        let limit = check_limit(p.limit, TERM_PAGE_DEFAULT, TERM_PAGE_MAX)?;
        let after: Option<TermCursor> = p.cursor.map(cursor::decode).transpose()?;
        if after.as_ref().is_some_and(|c| c.s != p.sort) {
            return Err(QueryError::Invalid("cursor does not match sort".into()));
        }
        let contains = p.contains.map(|c| near_key(c.trim()));
        if contains.as_deref() == Some("") {
            return Ok(TermPage {
                items: Vec::new(),
                next_cursor: None,
            });
        }
        self.with(|conn| {
            let mut params = Vec::new();
            // contains 经别名命中（词条名不含它）时报告命中的别名（只对输出的行求值）
            let alias = match &contains {
                Some(key) => {
                    params.extend([Value::from(key.clone()), Value::from(key.clone())]);
                    "CASE WHEN instr(t.near_key, ?) > 0 THEN NULL ELSE
                       (SELECT a.alias FROM term_aliases a WHERE a.term_id = t.term_id
                          AND instr(a.near_key, ?) > 0 ORDER BY a.alias LIMIT 1) END"
                }
                None => "NULL",
            };
            let mut sql = format!(
                "SELECT {BRIEF}, t.usage_count, {alias}, e.entity_id, e.kind, e.name, g.group_id
                 FROM terms t LEFT JOIN entities e ON e.entity_id = t.entity_id
                 LEFT JOIN equivalence_members g ON g.term_id = t.term_id WHERE 1"
            );
            if let Some(key) = &contains {
                // 先在近似键的覆盖索引与别名表上找出命中的词条（非关联子查询，只执行一次），沿排序索引走时只查
                // 是否在其中（`+` 让它不被当作驱动的条件）：不必为每个索引项回表读近似键（5 万词条、没有命中时
                // 约 16 → 7 ms），命中多时也只是一次索引扫描
                sql.push_str(
                    " AND +t.term_id IN (SELECT term_id FROM terms WHERE instr(near_key, ?) > 0
                       UNION ALL SELECT term_id FROM term_aliases WHERE instr(near_key, ?) > 0)",
                );
                params.extend([Value::from(key.clone()), Value::from(key.clone())]);
            }
            sql.push_str(&conditions.clause(&mut params));
            if let Some(c) = &after {
                // 前一个条件给出索引范围，后一个精确定位到上一页最后一行之后
                match p.sort {
                    TermSort::Name => {
                        sql.push_str(" AND t.name >= ? AND (t.name > ? OR t.term_id > ?)");
                        params.extend([
                            Value::from(c.n.clone()),
                            Value::from(c.n.clone()),
                            Value::Integer(c.id),
                        ]);
                    }
                    TermSort::Usage => {
                        sql.push_str(
                            " AND t.usage_count <= ? AND (t.usage_count < ? OR t.name > ?
                               OR (t.name = ? AND t.term_id > ?))",
                        );
                        params.extend([
                            Value::Integer(c.u),
                            Value::Integer(c.u),
                            Value::from(c.n.clone()),
                            Value::from(c.n.clone()),
                            Value::Integer(c.id),
                        ]);
                    }
                }
            }
            sql.push_str(match p.sort {
                TermSort::Name => " ORDER BY t.name, t.term_id LIMIT ?",
                TermSort::Usage => " ORDER BY t.usage_count DESC, t.name, t.term_id LIMIT ?",
            });
            params.push(Value::Integer(i64::from(limit) + 1));
            let mut st = conn.prepare_cached(&sql)?;
            let mut items = st
                .query_map(params_from_iter(params.iter()), |r| {
                    let b = brief_from_row(r, 0)?;
                    Ok(TermMatch {
                        term_id: b.term_id,
                        name: b.name,
                        category: b.category,
                        traits: b.traits,
                        deprecated: b.deprecated,
                        localizable: b.localizable,
                        entity: entity_ref(r, BRIEF_LEN + 2)?,
                        usage: r.get::<_, i64>(BRIEF_LEN)? as u64,
                        matched_alias: r.get(BRIEF_LEN + 1)?,
                        matched_equivalent: None,
                        equivalence_group_id: group_id(r, BRIEF_LEN + 5)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let next_cursor = if items.len() > limit as usize {
                items.truncate(limit as usize);
                let last = items.last().expect("non-empty");
                Some(cursor::encode(&TermCursor {
                    s: p.sort,
                    n: last.name.clone(),
                    u: last.usage as i64,
                    id: last.term_id.0,
                }))
            } else {
                None
            };
            Ok(TermPage { items, next_cursor })
        })
    }

    /// 词条详情：别名（按名称升序）、直接蕴含与被蕴含、弃用与替代、镜像、实体、等价组、usage。
    pub fn term(&self, id: TermId) -> QueryResult<Option<TermView>> {
        self.with(|conn| {
            let row = conn
                .prepare_cached(&format!(
                    "SELECT {BRIEF}, t.usage_count, t.replaced_by, t.mirror_of, e.entity_id, e.kind, e.name,
                            t.localizable_manual
                     FROM terms t LEFT JOIN entities e ON e.entity_id = t.entity_id WHERE t.term_id = ?1"
                ))?
                .query_row([id.0], |r| {
                    Ok((
                        brief_from_row(r, 0)?,
                        r.get::<_, i64>(BRIEF_LEN)? as u64,
                        r.get::<_, Option<i64>>(BRIEF_LEN + 1)?,
                        r.get::<_, Option<i64>>(BRIEF_LEN + 2)?,
                        entity_ref(r, BRIEF_LEN + 3)?,
                        r.get::<_, bool>(BRIEF_LEN + 6)?,
                    ))
                })
                .optional()?;
            let Some((brief, usage, replaced_by, mirror_of, entity, localizable_manual)) = row else {
                return Ok(None);
            };
            let aliases = conn
                .prepare_cached("SELECT alias FROM term_aliases WHERE term_id = ?1 ORDER BY alias")?
                .query_map([id.0], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            let implies = conn
                .prepare_cached(&format!(
                    "SELECT {BRIEF} FROM term_implications i
                     JOIN terms t ON t.term_id = i.implied_id WHERE i.term_id = ?1 ORDER BY t.name"
                ))?
                .query_map([id.0], |r| brief_from_row(r, 0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let implied_by = conn
                .prepare_cached(&format!(
                    "SELECT {BRIEF} FROM term_implications i
                     JOIN terms t ON t.term_id = i.term_id WHERE i.implied_id = ?1 ORDER BY t.name"
                ))?
                .query_map([id.0], |r| brief_from_row(r, 0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let equivalence = match references::group_of_term(conn, id)? {
                Some(g) => references::equivalence_group(conn, g)?,
                None => None,
            };
            Ok(Some(TermView {
                term_id: brief.term_id,
                name: brief.name,
                category: brief.category,
                traits: brief.traits,
                deprecated: brief.deprecated,
                replaced_by: term_brief_by_id(conn, replaced_by)?,
                aliases,
                implies,
                implied_by,
                mirror_of: term_brief_by_id(conn, mirror_of)?,
                entity,
                equivalence,
                usage,
                localizable: brief.localizable,
                localizable_manual,
            }))
        })
    }

    /// 批量解析名称（调用方已校验并去掉首尾空白）：完全匹配、别名、已启用参考词库中等价的参考词条与同名的
    /// 参考词条（名称解析的第 1–3 步与新词条分类的依据）、近似重复。
    pub fn resolve_terms(&self, names: &[String]) -> QueryResult<Vec<TermResolutionItem>> {
        self.with(|conn| {
            let vocabularies = references::vocabularies(conn)?;
            let mut out = Vec::with_capacity(names.len());
            for name in names {
                let exact = term_brief_by_name(conn, name)?;
                let alias_of = term_brief_by_alias(conn, name)?;
                let refs = references::enabled_references(conn, &vocabularies, name)?;
                let mut equivalent_of = None;
                for r in &refs {
                    if let Some(t) = references::library_equivalent(conn, r.reference_term_id)? {
                        equivalent_of = Some(t);
                        break;
                    }
                }
                let key = near_key(name);
                let mut near: Vec<TermBrief> = conn
                    .prepare_cached(&format!(
                        "SELECT {BRIEF} FROM terms t
                           WHERE t.near_key = ?1 AND t.name <> ?2
                         UNION
                         SELECT {BRIEF} FROM term_aliases a
                           JOIN terms t ON t.term_id = a.term_id WHERE a.near_key = ?1 AND a.alias <> ?2
                         ORDER BY 2"
                    ))?
                    .query_map(params![key, name], |r| brief_from_row(r, 0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let skip: HashSet<TermId> = exact
                    .iter()
                    .chain(alias_of.iter())
                    .map(|t| t.term_id)
                    .collect();
                near.retain(|t| !skip.contains(&t.term_id));
                near.dedup_by_key(|t| t.term_id);
                out.push(TermResolutionItem {
                    name: name.clone(),
                    exact,
                    alias_of,
                    equivalent_of,
                    references: refs,
                    near,
                });
            }
            Ok(out)
        })
    }

    /// 资源的当前基准（回收站中的资源同样可读）；资源不存在时为 None。`nl_language` 由调用方补全。
    pub fn baseline(&self, asset: &AssetId) -> QueryResult<Option<BaselineView>> {
        self.with(|conn| {
            let row = conn
                .prepare_cached(
                    "SELECT b.revision, b.review_state, b.protected, a.width, a.height, bl.body, b.updated_at
                     FROM baselines b JOIN assets a ON a.asset_id = b.asset_id
                     JOIN blobs bl ON bl.hash = b.content_hash WHERE b.asset_id = ?1",
                )?
                .query_row([asset.as_str()], |r| {
                    Ok((
                        r.get::<_, i64>(0)? as u64,
                        r.get::<_, String>(1)?,
                        r.get::<_, bool>(2)?,
                        r.get::<_, u32>(3)?,
                        r.get::<_, u32>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, Option<String>>(6)?,
                    ))
                })
                .optional()?;
            let Some((revision, state, protected, width, height, body, updated)) = row else {
                return Ok(None);
            };
            let doc = parse_document(&body)?;
            let terms = conn
                .prepare_cached(&format!(
                    "SELECT {BRIEF} FROM baselines b
                     JOIN baseline_terms bt ON bt.rid = b.rid
                     JOIN terms t ON t.term_id = bt.term_id WHERE b.asset_id = ?1 ORDER BY bt.position"
                ))?
                .query_map([asset.as_str()], |r| brief_from_row(r, 0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(Some(BaselineView {
                asset_id: asset.clone(),
                revision,
                review_state: ReviewState::parse(&state)
                    .ok_or_else(|| data_err(format!("review state {state}")))?,
                protected,
                reference_size: ReferenceSize { width, height },
                content: doc.content(),
                terms,
                nl_language: None::<NlVerdict>,
                updated_at: updated.as_deref().map(parse_ts).transpose()?,
                review_batch: crate::batches::baseline_review_batch(conn, asset)?,
            }))
        })
    }

    /// 修订历史（按 revision 倒序，游标分页）；资源不存在时为 None。
    pub fn revisions(
        &self,
        asset: &AssetId,
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<Option<RevisionPage>> {
        let limit = check_limit(limit, REVISION_PAGE_DEFAULT, REVISION_PAGE_MAX)?;
        let before: Option<u64> = cursor_str.map(cursor::decode).transpose()?;
        self.with(|conn| {
            if !asset_exists(conn, asset)? {
                return Ok(None);
            }
            let mut st = conn.prepare_cached(
                "SELECT revision, action, actor, review_state, protected, proposal_ids, tag_count, item_count,
                        has_nl, rating, created_at
                 FROM baseline_revisions WHERE asset_id = ?1 AND revision < ?2
                 ORDER BY revision DESC LIMIT ?3",
            )?;
            let mut rows = st.query(params![
                asset.as_str(),
                before.map_or(i64::MAX, |b| b as i64),
                i64::from(limit) + 1
            ])?;
            let mut items = Vec::new();
            while let Some(r) = rows.next()? {
                let action: String = r.get(1)?;
                let state: String = r.get(3)?;
                let ids: String = r.get(5)?;
                let rating: Option<String> = r.get(9)?;
                let created: String = r.get(10)?;
                items.push(RevisionSummary {
                    revision: r.get::<_, i64>(0)? as u64,
                    action: RevisionAction::parse(&action)
                        .ok_or_else(|| data_err(format!("revision action {action}")))?,
                    actor: r.get(2)?,
                    review_state: ReviewState::parse(&state)
                        .ok_or_else(|| data_err(format!("review state {state}")))?,
                    protected: r.get(4)?,
                    proposal_ids: serde_json::from_str(&ids).map_err(data_err)?,
                    tag_count: r.get::<_, i64>(6)? as u64,
                    item_count: r.get::<_, i64>(7)? as u64,
                    has_nl: r.get(8)?,
                    rating: rating
                        .map(|s| Rating::parse(&s).ok_or_else(|| data_err(format!("rating {s}"))))
                        .transpose()?,
                    created_at: parse_ts(&created)?,
                });
            }
            let next_cursor = if items.len() > limit as usize {
                items.truncate(limit as usize);
                Some(cursor::encode(&items.last().expect("non-empty").revision))
            } else {
                None
            };
            Ok(Some(RevisionPage { items, next_cursor }))
        })
    }

    /// 某个修订的完整内容；资源或修订不存在时为 None。
    pub fn revision(&self, asset: &AssetId, revision: u64) -> QueryResult<Option<RevisionDetail>> {
        self.with(|conn| {
            let row = conn
                .prepare_cached(
                    "SELECT r.action, r.actor, r.review_state, r.protected, r.proposal_ids, r.created_at, bl.body
                     FROM baseline_revisions r JOIN blobs bl ON bl.hash = r.content_hash
                     WHERE r.asset_id = ?1 AND r.revision = ?2",
                )?
                .query_row(params![asset.as_str(), revision as i64], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, bool>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                })
                .optional()?;
            let Some((action, actor, state, protected, ids, created, body)) = row else {
                return Ok(None);
            };
            let content = parse_document(&body)?.content();
            let mut terms = Vec::with_capacity(content.tags.len());
            for tag in &content.tags {
                if let Some(t) = term_brief_by_name(conn, tag)? {
                    terms.push(t);
                }
            }
            Ok(Some(RevisionDetail {
                revision,
                action: RevisionAction::parse(&action)
                    .ok_or_else(|| data_err(format!("revision action {action}")))?,
                actor,
                review_state: ReviewState::parse(&state)
                    .ok_or_else(|| data_err(format!("review state {state}")))?,
                protected,
                proposal_ids: serde_json::from_str(&ids).map_err(data_err)?,
                created_at: parse_ts(&created)?,
                content,
                terms,
            }))
        })
    }

    /// 资源的提议（按 created_at 倒序，最多 100 条）；`statuses` 为空时只返回 pending。资源不存在时为 None。
    pub fn proposals(
        &self,
        asset: &AssetId,
        statuses: &[ProposalStatus],
    ) -> QueryResult<Option<ProposalList>> {
        let statuses: Vec<ProposalStatus> = if statuses.is_empty() {
            vec![ProposalStatus::Pending]
        } else {
            statuses.to_vec()
        };
        self.with(|conn| {
            if !asset_exists(conn, asset)? {
                return Ok(None);
            }
            let mut params = vec![Value::from(asset.as_str().to_string())];
            params.extend(statuses.iter().map(|s| Value::from(s.as_str().to_string())));
            let sql = format!(
                "SELECT {PROPOSAL_VIEW_COLUMNS} FROM proposals WHERE asset_id = ? AND status IN ({})
                 ORDER BY created_at DESC, proposal_id DESC LIMIT {PROPOSAL_LIST_MAX}",
                vec!["?"; statuses.len()].join(", ")
            );
            let mut st = conn.prepare_cached(&sql)?;
            let mut rows = st.query(params_from_iter(params.iter()))?;
            let mut found = Vec::new();
            while let Some(r) = rows.next()? {
                found.push(proposal_row(r)?);
            }
            drop(rows);
            let categories = tag_categories(conn, &found)?;
            let items = found
                .into_iter()
                .map(|r| proposal_view(conn, r, &categories))
                .collect::<QueryResult<Vec<_>>>()?;
            Ok(Some(ProposalList { items }))
        })
    }

    /// 一条提议的视图。
    pub fn proposal(&self, id: ProposalId) -> QueryResult<Option<ProposalView>> {
        self.with(|conn| {
            let mut st = conn.prepare_cached(&format!(
                "SELECT {PROPOSAL_VIEW_COLUMNS} FROM proposals WHERE proposal_id = ?1"
            ))?;
            let row = match st.query([id.to_string()])?.next()? {
                Some(r) => proposal_row(r)?,
                None => return Ok(None),
            };
            let categories = tag_categories(conn, std::slice::from_ref(&row))?;
            proposal_view(conn, row, &categories).map(Some)
        })
    }

    /// 服务端保存的设置；没有保存过时为默认值。
    pub fn settings(&self) -> QueryResult<SettingsView> {
        self.with(|conn| {
            let read = |key: &str| -> QueryResult<Option<String>> {
                Ok(conn
                    .prepare_cached("SELECT value_json FROM settings WHERE key = ?1")?
                    .query_row([key], |r| r.get(0))
                    .optional()?)
            };
            let autofill = match read(AUTOFILL_KEY)? {
                Some(j) => serde_json::from_str::<AutofillSettings>(&j).map_err(data_err)?,
                None => AutofillSettings::default(),
            };
            let nl_gate = match read(NL_GATE_KEY)? {
                Some(j) => serde_json::from_str::<NlGateSettings>(&j).map_err(data_err)?,
                None => NlGateSettings::default(),
            };
            Ok(SettingsView { autofill, nl_gate })
        })
    }

    /// 模型标签表登记成的参考词库：model_id → vocabulary_id（模型目录被移走后仍保留）。
    pub fn model_vocabularies(&self) -> QueryResult<HashMap<String, VocabularyId>> {
        self.with(|conn| {
            let mut out = HashMap::new();
            let mut st = conn.prepare_cached(
                "SELECT model_id, vocabulary_id FROM reference_vocabularies WHERE origin_kind = 'model'",
            )?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let id: String = r.get(1)?;
                out.insert(r.get(0)?, VocabularyId::parse(&id).map_err(data_err)?);
            }
            Ok(out)
        })
    }
}
