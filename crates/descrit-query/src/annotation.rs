//! 词表、基准、修订、提议与设置的只读查询（M2a）。

use std::collections::{HashMap, HashSet};

use descrit_domain::{
    AssetId, AutofillSettings, BaselineDocument, EntryOp, NlVerdict, ProposalEntry, ProposalId,
    ProposalKind, ProposalStatus, Rating, RatingScores, ReferenceSize, ReviewState, RevisionAction,
    TermCategory, TermId, Timestamp, near_key, traits_from_column,
};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::{
    BaselineView, ProposalList, ProposalView, Queries, QueryError, QueryResult, RatingEntryView,
    RevisionDetail, RevisionPage, RevisionSummary, SettingsView, TagEntryView, TermBrief,
    TermMatch, TermPage, TermResolutionItem, TermView, cursor, data_err,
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

/// `term_id, name, category, traits` 四列。
fn brief_from_row(r: &Row<'_>, at: usize) -> rusqlite::Result<TermBrief> {
    let cat: String = r.get(at + 2)?;
    let traits: String = r.get(at + 3)?;
    Ok(TermBrief {
        term_id: TermId(r.get(at)?),
        name: r.get(at + 1)?,
        category: category(&cat)?,
        traits: traits_from_column(&traits),
    })
}

fn term_brief_by_name(conn: &Connection, name: &str) -> QueryResult<Option<TermBrief>> {
    Ok(conn
        .prepare_cached("SELECT term_id, name, category, traits FROM terms WHERE name = ?1")?
        .query_row([name], |r| brief_from_row(r, 0))
        .optional()?)
}

fn term_brief_by_alias(conn: &Connection, alias: &str) -> QueryResult<Option<TermBrief>> {
    Ok(conn
        .prepare_cached(
            "SELECT t.term_id, t.name, t.category, t.traits FROM term_aliases a JOIN terms t ON t.term_id = a.term_id
             WHERE a.alias = ?1",
        )?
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

/// 自动补全的结果：同一词条只出现一次（取最先命中的那条），收集到 `limit` 项为止。
struct Matches {
    limit: usize,
    seen: HashSet<i64>,
    out: Vec<TermMatch>,
}

impl Matches {
    /// 一组匹配（词条名或别名命中），按 usage 降序、name 升序，同一词条通过名称命中排在通过别名命中之前。
    fn collect(
        &mut self,
        conn: &Connection,
        where_name: &str,
        where_alias: &str,
        key_params: &[Value],
        categories: &[TermCategory],
    ) -> QueryResult<()> {
        let mut params: Vec<Value> = key_params.to_vec();
        let cat_name = category_clause(categories, &mut params);
        params.extend(key_params.iter().cloned());
        let cat_alias = category_clause(categories, &mut params);
        let sql = format!(
            "SELECT t.term_id, t.name, t.category, t.traits, t.usage_count, NULL AS alias
               FROM terms t WHERE {where_name}{cat_name}
             UNION ALL
             SELECT t.term_id, t.name, t.category, t.traits, t.usage_count, a.alias
               FROM term_aliases a JOIN terms t ON t.term_id = a.term_id WHERE {where_alias}{cat_alias}
             ORDER BY 5 DESC, 2 ASC, (6 IS NOT NULL) ASC"
        );
        let mut st = conn.prepare_cached(&sql)?;
        let mut rows = st.query(params_from_iter(params.iter()))?;
        while self.out.len() < self.limit {
            let Some(r) = rows.next()? else { break };
            let id: i64 = r.get(0)?;
            if !self.seen.insert(id) {
                continue;
            }
            let brief = brief_from_row(r, 0)?;
            self.out.push(TermMatch {
                term_id: brief.term_id,
                name: brief.name,
                category: brief.category,
                traits: brief.traits,
                usage: r.get::<_, i64>(4)? as u64,
                matched_alias: r.get(5)?,
            });
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct NameCursor {
    name: String,
}

#[derive(Deserialize)]
struct RatingPayload {
    scores: RatingScores,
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

/// tags 提议中各条目词条的分类，按名称批量查询（每批 `NAME_BATCH` 个）；不在词表中的名称不出现在结果中。
fn tag_categories(
    conn: &Connection,
    rows: &[ProposalRow],
) -> QueryResult<HashMap<String, TermCategory>> {
    let names: Vec<&str> = rows
        .iter()
        .filter(|r| r.kind == ProposalKind::Tags.as_str())
        .flat_map(|r| r.entries.iter().filter_map(|e| e.tag.as_deref()))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut out = HashMap::with_capacity(names.len());
    for batch in names.chunks(NAME_BATCH) {
        let mut st = conn.prepare(&format!(
            "SELECT name, category FROM terms WHERE name IN ({})",
            vec!["?"; batch.len()].join(", ")
        ))?;
        let mut q = st.query(params_from_iter(batch.iter()))?;
        while let Some(r) = q.next()? {
            let cat: String = r.get(1)?;
            out.insert(r.get(0)?, category(&cat)?);
        }
    }
    Ok(out)
}

fn proposal_view(
    row: ProposalRow,
    categories: &HashMap<String, TermCategory>,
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
                let tag = e.tag.ok_or_else(|| data_err("tag entry without tag"))?;
                let category = categories
                    .get(&tag)
                    .copied()
                    .unwrap_or(TermCategory::Unknown);
                views.push(TagEntryView {
                    key: e.key,
                    op: e.op,
                    tag,
                    category,
                    confidence: e.confidence,
                    resolution: e.resolution,
                });
            }
            // add 在前（置信度降序），remove 在后（置信度升序）
            views.sort_by(|a, b| match (a.op, b.op) {
                (EntryOp::Add, EntryOp::Add) => b.confidence.total_cmp(&a.confidence),
                (EntryOp::Add, _) => std::cmp::Ordering::Less,
                (_, EntryOp::Add) => std::cmp::Ordering::Greater,
                _ => a.confidence.total_cmp(&b.confidence),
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
                    Ok(RatingEntryView {
                        key: e.key,
                        op: e.op,
                        rating: e
                            .rating
                            .ok_or_else(|| data_err("rating entry without rating"))?,
                        confidence: e.confidence,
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
        _ => Err(data_err(format!("proposal kind {kind} has no view"))),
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
    /// 自动补全（`q`）或按名称浏览（游标分页）。
    pub fn terms(
        &self,
        q: Option<&str>,
        categories: &[TermCategory],
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<TermPage> {
        if let Some(q) = q {
            let limit = check_limit(limit, TERM_PAGE_DEFAULT, TERM_SUGGEST_MAX)? as usize;
            let key = near_key(q.trim());
            if key.is_empty() {
                return Ok(TermPage {
                    items: Vec::new(),
                    next_cursor: None,
                });
            }
            let upper = format!("{key}\u{10FFFF}");
            return self.with(|conn| {
                let mut m = Matches {
                    limit,
                    seen: HashSet::new(),
                    out: Vec::new(),
                };
                // 前缀组：走 near_key 索引的范围扫描（不用 LIKE：`_` 是 LIKE 的通配符）
                m.collect(
                    conn,
                    "t.near_key >= ? AND t.near_key < ?",
                    "a.near_key >= ? AND a.near_key < ?",
                    &[Value::from(key.clone()), Value::from(upper.clone())],
                    categories,
                )?;
                if m.out.len() < limit {
                    // 包含组：不是前缀的包含匹配
                    m.collect(
                        conn,
                        "instr(t.near_key, ?) > 1",
                        "instr(a.near_key, ?) > 1",
                        &[Value::from(key)],
                        categories,
                    )?;
                }
                Ok(TermPage {
                    items: m.out,
                    next_cursor: None,
                })
            });
        }
        let limit = check_limit(limit, TERM_PAGE_DEFAULT, TERM_PAGE_MAX)?;
        let after: Option<NameCursor> = cursor_str.map(cursor::decode).transpose()?;
        self.with(|conn| {
            let mut params = Vec::new();
            let mut sql = "SELECT t.term_id, t.name, t.category, t.traits, t.usage_count FROM terms t WHERE 1".to_string();
            if let Some(c) = after {
                sql.push_str(" AND t.name > ?");
                params.push(Value::from(c.name));
            }
            sql.push_str(&category_clause(categories, &mut params));
            sql.push_str(" ORDER BY t.name LIMIT ?");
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
                        usage: r.get::<_, i64>(4)? as u64,
                        matched_alias: None,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let next_cursor = if items.len() > limit as usize {
                items.truncate(limit as usize);
                Some(cursor::encode(&NameCursor {
                    name: items.last().expect("non-empty").name.clone(),
                }))
            } else {
                None
            };
            Ok(TermPage { items, next_cursor })
        })
    }

    /// 词条详情：别名（按名称升序）、直接蕴含、usage。
    pub fn term(&self, id: TermId) -> QueryResult<Option<TermView>> {
        self.with(|conn| {
            let row = conn
                .prepare_cached(
                    "SELECT term_id, name, category, traits, usage_count FROM terms WHERE term_id = ?1",
                )?
                .query_row([id.0], |r| {
                    Ok((brief_from_row(r, 0)?, r.get::<_, i64>(4)? as u64))
                })
                .optional()?;
            let Some((brief, usage)) = row else {
                return Ok(None);
            };
            let aliases = conn
                .prepare_cached("SELECT alias FROM term_aliases WHERE term_id = ?1 ORDER BY alias")?
                .query_map([id.0], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            let implies = conn
                .prepare_cached(
                    "SELECT t.term_id, t.name, t.category, t.traits FROM term_implications i
                     JOIN terms t ON t.term_id = i.implied_id WHERE i.term_id = ?1 ORDER BY t.name",
                )?
                .query_map([id.0], |r| brief_from_row(r, 0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(Some(TermView {
                term_id: brief.term_id,
                name: brief.name,
                category: brief.category,
                traits: brief.traits,
                aliases,
                implies,
                usage,
            }))
        })
    }

    /// 批量解析名称（调用方已校验并去掉首尾空白）：完全匹配、别名、近似重复。
    pub fn resolve_terms(&self, names: &[String]) -> QueryResult<Vec<TermResolutionItem>> {
        self.with(|conn| {
            let mut out = Vec::with_capacity(names.len());
            for name in names {
                let exact = term_brief_by_name(conn, name)?;
                let alias_of = term_brief_by_alias(conn, name)?;
                let key = near_key(name);
                let mut near: Vec<TermBrief> = conn
                    .prepare_cached(
                        "SELECT t.term_id, t.name, t.category, t.traits FROM terms t
                           WHERE t.near_key = ?1 AND t.name <> ?2
                         UNION
                         SELECT t.term_id, t.name, t.category, t.traits FROM term_aliases a
                           JOIN terms t ON t.term_id = a.term_id WHERE a.near_key = ?1 AND a.alias <> ?2
                         ORDER BY 2",
                    )?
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
                .prepare_cached(
                    "SELECT t.term_id, t.name, t.category, t.traits FROM baselines b
                     JOIN baseline_terms bt ON bt.rid = b.rid
                     JOIN terms t ON t.term_id = bt.term_id WHERE b.asset_id = ?1 ORDER BY bt.position",
                )?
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
            // nl / items 提议（M4 起）还没有视图，跳过
            let sql = format!(
                "SELECT {PROPOSAL_VIEW_COLUMNS} FROM proposals WHERE asset_id = ? AND status IN ({}) AND kind IN ('tags', 'rating')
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
                .map(|r| proposal_view(r, &categories))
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
            proposal_view(row, &categories).map(Some)
        })
    }

    /// 服务端保存的设置；没有保存过时为默认值。
    pub fn settings(&self) -> QueryResult<SettingsView> {
        self.with(|conn| {
            let json: Option<String> = conn
                .prepare_cached("SELECT value_json FROM settings WHERE key = ?1")?
                .query_row([AUTOFILL_KEY], |r| r.get(0))
                .optional()?;
            let autofill = match json {
                Some(j) => serde_json::from_str::<AutofillSettings>(&j).map_err(data_err)?,
                None => AutofillSettings::default(),
            };
            Ok(SettingsView { autofill })
        })
    }

    /// 已导入词表的模型标签表（sha256）。
    pub fn imported_vocabularies(&self) -> QueryResult<HashSet<String>> {
        self.with(|conn| {
            Ok(conn
                .prepare_cached("SELECT tags_sha256 FROM vocabulary_imports")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<HashSet<String>>>()?)
        })
    }
}
