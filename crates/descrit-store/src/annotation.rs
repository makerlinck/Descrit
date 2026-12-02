//! SQLite 仓储（M2a）：词表、基准与投影、修订、提议、设置。由 `SqliteTx` 的同名方法调用。
//!
//! 计数（`terms.usage_count`、`baselines.pending_proposals`）由 schema 中的触发器增量维护。

use descrit_app::{
    BaselineRecord, BaselineWrite, RevisionRecord, StoreError, StoreResult, TermRecord,
};
use descrit_domain::{
    AssetId, AssetStatus, BatchId, Deprecation, EntityId, LOCALIZABLE_RULES_VERSION, Proposal,
    ProposalEntry, ProposalId, ProposalKind, ProposalStatus, Rating, ReferenceSize, ReviewState,
    RevisionAction, TAGS_PREVIEW, TermCategory, TermId, TermTrait, Timestamp, default_localizable,
    near_key, traits_from_column, traits_to_column,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

fn db(e: rusqlite::Error) -> StoreError {
    StoreError(e.to_string())
}

fn conversion(msg: impl std::fmt::Display) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        msg.to_string().into(),
    )
}

fn parse_ts(s: &str) -> rusqlite::Result<Timestamp> {
    Timestamp::parse(s).map_err(conversion)
}

fn ts(t: Timestamp) -> String {
    t.to_rfc3339()
}

// ---------- 词表 ----------

/// `TermRecord` 的列（词条表别名为 `t`）。
pub(crate) const TERM_COLUMNS: &str = "t.term_id, t.name, t.category, t.traits, t.deprecated, t.replaced_by, t.mirror_of, t.entity_id, t.localizable, t.localizable_manual";
/// `TERM_COLUMNS` 的列数。
const TERM_COLUMNS_LEN: usize = 10;

pub(crate) fn term_from_row(row: &Row<'_>) -> rusqlite::Result<TermRecord> {
    let category: String = row.get(2)?;
    let traits: String = row.get(3)?;
    Ok(TermRecord {
        id: TermId(row.get(0)?),
        name: row.get(1)?,
        category: TermCategory::parse(&category)
            .ok_or_else(|| conversion(format!("term category {category}")))?,
        traits: traits_from_column(&traits),
        deprecated: row.get(4)?,
        replaced_by: row.get::<_, Option<i64>>(5)?.map(TermId),
        mirror_of: row.get::<_, Option<i64>>(6)?.map(TermId),
        entity: row
            .get::<_, Option<String>>(7)?
            .map(|e| EntityId::parse(&e).map_err(conversion))
            .transpose()?,
        localizable: row.get(8)?,
        localizable_manual: row.get(9)?,
    })
}

/// 词条的 usage（触发器维护的 `usage_count`）；不存在时为 0。
pub fn term_usage(conn: &Connection, id: TermId) -> StoreResult<u64> {
    conn.prepare_cached("SELECT usage_count FROM terms WHERE term_id = ?1")
        .and_then(|mut st| st.query_row([id.0], |r| r.get(0)).optional())
        .map(|n: Option<i64>| n.unwrap_or(0) as u64)
        .map_err(db)
}

/// 资源当前基准中的词条，按 term_id 升序。
pub fn baseline_term_ids(conn: &Connection, asset: &AssetId) -> StoreResult<Vec<TermId>> {
    conn.prepare_cached(
        "SELECT bt.term_id FROM baselines b JOIN baseline_terms bt ON bt.rid = b.rid
         WHERE b.asset_id = ?1 ORDER BY bt.term_id",
    )
    .and_then(|mut st| {
        st.query_map([asset.as_str()], |r| r.get(0).map(TermId))?
            .collect::<rusqlite::Result<Vec<_>>>()
    })
    .map_err(db)
}

/// 当前基准含有 `terms` 中任一词条的资源（含回收站中的），按 asset_id 升序：每个词条沿
/// `baseline_terms_term (term_id, rid)` 读出，再按资源去重。
pub fn assets_with_terms(
    conn: &Connection,
    terms: &[TermId],
) -> StoreResult<Vec<(AssetId, String)>> {
    let mut st = conn
        .prepare_cached(
            "SELECT a.asset_id, a.title FROM baseline_terms bt JOIN assets a ON a.rid = bt.rid
             WHERE bt.term_id = ?1",
        )
        .map_err(db)?;
    let mut out = std::collections::BTreeMap::new();
    for t in terms {
        let rows = st
            .query_map([t.0], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(db)?;
        for (id, title) in rows {
            out.entry(id).or_insert(title);
        }
    }
    out.into_iter()
        .map(|(id, title)| {
            AssetId::parse(&id)
                .map(|a| (a, title))
                .map_err(|e| StoreError(e.to_string()))
        })
        .collect()
}

/// 资源 status=pending 的提议数（触发器维护的 `baselines.pending_proposals`）。
pub fn pending_proposal_count(conn: &Connection, asset: &AssetId) -> StoreResult<u64> {
    conn.prepare_cached("SELECT pending_proposals FROM baselines WHERE asset_id = ?1")
        .and_then(|mut st| st.query_row([asset.as_str()], |r| r.get(0)).optional())
        .map(|n: Option<i64>| n.unwrap_or(0) as u64)
        .map_err(db)
}

pub fn term(conn: &Connection, id: TermId) -> StoreResult<Option<TermRecord>> {
    conn.prepare_cached(&format!(
        "SELECT {TERM_COLUMNS} FROM terms t WHERE t.term_id = ?1"
    ))
    .and_then(|mut st| st.query_row([id.0], term_from_row).optional())
    .map_err(db)
}

pub fn term_by_name(conn: &Connection, name: &str) -> StoreResult<Option<TermRecord>> {
    conn.prepare_cached(&format!(
        "SELECT {TERM_COLUMNS} FROM terms t WHERE t.name = ?1"
    ))
    .and_then(|mut st| st.query_row([name], term_from_row).optional())
    .map_err(db)
}

pub fn term_by_alias(conn: &Connection, alias: &str) -> StoreResult<Option<TermRecord>> {
    conn.prepare_cached(&format!(
        "SELECT {TERM_COLUMNS} FROM term_aliases a JOIN terms t ON t.term_id = a.term_id WHERE a.alias = ?1"
    ))
    .and_then(|mut st| st.query_row([alias], term_from_row).optional())
    .map_err(db)
}

pub fn terms_by_near_key(
    conn: &Connection,
    key: &str,
) -> StoreResult<Vec<(TermRecord, Option<String>)>> {
    let mut st = conn
        .prepare_cached(&format!(
            "SELECT {TERM_COLUMNS}, NULL FROM terms t WHERE t.near_key = ?1
             UNION ALL
             SELECT {TERM_COLUMNS}, a.alias FROM term_aliases a JOIN terms t ON t.term_id = a.term_id
             WHERE a.near_key = ?1"
        ))
        .map_err(db)?;
    let rows = st
        .query_map([key], |r| {
            Ok((
                term_from_row(r)?,
                r.get::<_, Option<String>>(TERM_COLUMNS_LEN)?,
            ))
        })
        .map_err(db)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db)?;
    Ok(rows)
}

pub fn insert_term(
    conn: &Connection,
    name: &str,
    category: TermCategory,
    traits: &[TermTrait],
) -> StoreResult<TermId> {
    conn.prepare_cached(
        "INSERT INTO terms (name, near_key, category, traits, localizable) VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .and_then(|mut st| {
        st.execute(params![
            name,
            near_key(name),
            category.as_str(),
            traits_to_column(traits),
            default_localizable(name, category, traits)
        ])
    })
    .map_err(db)?;
    Ok(TermId(conn.last_insert_rowid()))
}

pub fn update_term(
    conn: &Connection,
    id: TermId,
    category: TermCategory,
    traits: &[TermTrait],
) -> StoreResult<()> {
    let name: Option<String> = conn
        .prepare_cached("SELECT name FROM terms WHERE term_id = ?1")
        .and_then(|mut st| st.query_row([id.0], |r| r.get(0)).optional())
        .map_err(db)?;
    let Some(name) = name else { return Ok(()) };
    // 不是人工设置的可定位随分类与特征按默认规则重算
    conn.prepare_cached(
        "UPDATE terms SET category = ?2, traits = ?3,
           localizable = CASE WHEN localizable_manual = 1 THEN localizable ELSE ?4 END
         WHERE term_id = ?1",
    )
    .and_then(|mut st| {
        st.execute(params![
            id.0,
            category.as_str(),
            traits_to_column(traits),
            default_localizable(&name, category, traits)
        ])
    })
    .map_err(db)?;
    Ok(())
}

/// 设置可定位：`Some(v)` 为人工设置；None 回到默认规则（立即按当前分类与特征重算）。
pub fn set_term_localizable(conn: &Connection, id: TermId, value: Option<bool>) -> StoreResult<()> {
    let Some(t) = term(conn, id)? else {
        return Ok(());
    };
    let (localizable, manual) = match value {
        Some(v) => (v, true),
        None => (default_localizable(&t.name, t.category, &t.traits), false),
    };
    conn.prepare_cached(
        "UPDATE terms SET localizable = ?2, localizable_manual = ?3 WHERE term_id = ?1",
    )
    .and_then(|mut st| st.execute(params![id.0, localizable, manual]))
    .map_err(db)?;
    Ok(())
}

/// `settings` 中记录默认规则版本的键。
pub const LOCALIZABLE_RULES_KEY: &str = "localizable_rules_version";

/// 默认规则的版本与记录的不同时（含第一次打开），按当前规则重算全部非人工设置的词条，并记下版本。
/// 返回重算的词条数（版本相同时为 0）。
pub fn refresh_localizable(conn: &Connection) -> rusqlite::Result<u64> {
    let stored: Option<String> = conn
        .query_row(
            "SELECT value_json FROM settings WHERE key = ?1",
            [LOCALIZABLE_RULES_KEY],
            |r| r.get(0),
        )
        .optional()?;
    let current = LOCALIZABLE_RULES_VERSION.to_string();
    if stored.as_deref() == Some(current.as_str()) {
        return Ok(0);
    }
    let tx = conn.unchecked_transaction()?;
    let rows: Vec<(i64, String, String, String)> = tx
        .prepare("SELECT term_id, name, category, traits FROM terms WHERE localizable_manual = 0")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut changed = 0u64;
    {
        let mut update = tx.prepare(
            "UPDATE terms SET localizable = ?2 WHERE term_id = ?1 AND localizable <> ?2",
        )?;
        for (id, name, category, traits) in &rows {
            let category = TermCategory::parse(category)
                .ok_or_else(|| conversion(format!("term category {category}")))?;
            let value = default_localizable(name, category, &traits_from_column(traits));
            changed += update.execute(params![id, value])? as u64;
        }
    }
    tx.execute(
        "INSERT INTO settings (key, value_json) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
        params![LOCALIZABLE_RULES_KEY, current],
    )?;
    tx.commit()?;
    Ok(changed)
}

pub fn term_aliases(conn: &Connection, id: TermId) -> StoreResult<Vec<String>> {
    let mut st = conn
        .prepare_cached("SELECT alias FROM term_aliases WHERE term_id = ?1 ORDER BY alias")
        .map_err(db)?;
    let rows = st
        .query_map([id.0], |r| r.get(0))
        .map_err(db)?
        .collect::<rusqlite::Result<Vec<String>>>()
        .map_err(db)?;
    Ok(rows)
}

pub fn insert_alias(conn: &Connection, alias: &str, term: TermId) -> StoreResult<()> {
    conn.prepare_cached("INSERT INTO term_aliases (alias, term_id, near_key) VALUES (?1, ?2, ?3)")
        .and_then(|mut st| st.execute(params![alias, term.0, near_key(alias)]))
        .map_err(db)?;
    Ok(())
}

pub fn delete_alias(conn: &Connection, alias: &str, term: TermId) -> StoreResult<bool> {
    let n = conn
        .prepare_cached("DELETE FROM term_aliases WHERE alias = ?1 AND term_id = ?2")
        .and_then(|mut st| st.execute(params![alias, term.0]))
        .map_err(db)?;
    Ok(n == 1)
}

pub fn set_implications(conn: &Connection, term: TermId, implied: &[TermId]) -> StoreResult<()> {
    conn.prepare_cached("DELETE FROM term_implications WHERE term_id = ?1")
        .and_then(|mut st| st.execute([term.0]))
        .map_err(db)?;
    let mut st = conn
        .prepare_cached(
            "INSERT OR IGNORE INTO term_implications (term_id, implied_id) VALUES (?1, ?2)",
        )
        .map_err(db)?;
    for i in implied {
        st.execute(params![term.0, i.0]).map_err(db)?;
    }
    Ok(())
}

pub fn unknown_terms(conn: &Connection) -> StoreResult<Vec<TermRecord>> {
    let mut st = conn
        .prepare_cached(&format!(
            "SELECT {TERM_COLUMNS} FROM terms t WHERE t.category = 'unknown' ORDER BY t.term_id"
        ))
        .map_err(db)?;
    let rows = st
        .query_map([], term_from_row)
        .map_err(db)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db)?;
    Ok(rows)
}

pub fn implied_terms(conn: &Connection, term: TermId) -> StoreResult<Vec<TermId>> {
    let mut st = conn
        .prepare_cached(
            "SELECT implied_id FROM term_implications WHERE term_id = ?1 ORDER BY implied_id",
        )
        .map_err(db)?;
    let rows = st
        .query_map([term.0], |r| Ok(TermId(r.get(0)?)))
        .map_err(db)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db)?;
    Ok(rows)
}

pub fn set_term_deprecation(
    conn: &Connection,
    id: TermId,
    deprecation: Deprecation,
) -> StoreResult<()> {
    conn.prepare_cached("UPDATE terms SET deprecated = ?2, replaced_by = ?3 WHERE term_id = ?1")
        .and_then(|mut st| {
            st.execute(params![
                id.0,
                deprecation.deprecated,
                deprecation.replaced_by.map(|t| t.0)
            ])
        })
        .map_err(db)?;
    Ok(())
}

pub fn terms_replaced_by(conn: &Connection, id: TermId) -> StoreResult<Vec<TermId>> {
    let mut st = conn
        .prepare_cached("SELECT term_id FROM terms WHERE replaced_by = ?1 ORDER BY term_id")
        .map_err(db)?;
    let rows = st
        .query_map([id.0], |r| Ok(TermId(r.get(0)?)))
        .map_err(db)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db)?;
    Ok(rows)
}

pub fn set_term_mirror(
    conn: &Connection,
    id: TermId,
    mirror_of: Option<TermId>,
) -> StoreResult<()> {
    conn.prepare_cached("UPDATE terms SET mirror_of = ?2 WHERE term_id = ?1")
        .and_then(|mut st| st.execute(params![id.0, mirror_of.map(|t| t.0)]))
        .map_err(db)?;
    Ok(())
}

// ---------- 基准 ----------

pub fn insert_baseline(conn: &Connection, asset: &AssetId, hash: &str) -> StoreResult<()> {
    let n = conn
        .prepare_cached(
            "INSERT INTO baselines (rid, asset_id, revision, review_state, protected, content_hash)
             SELECT rid, asset_id, 0, 'empty', 0, ?2 FROM assets WHERE asset_id = ?1",
        )
        .and_then(|mut st| st.execute(params![asset.as_str(), hash]))
        .map_err(db)?;
    // 资源不存在时 INSERT … SELECT 不插入任何行，不能悄悄成功（每个资源恰好一行基准）
    if n != 1 {
        return Err(StoreError(format!(
            "baseline for asset {asset}: {n} rows inserted (the asset does not exist)"
        )));
    }
    Ok(())
}

pub fn baseline(conn: &Connection, asset: &AssetId) -> StoreResult<Option<BaselineRecord>> {
    conn.prepare_cached(
        &format!(
            "SELECT a.status, a.width, a.height, b.revision, b.review_state, b.protected, b.content_hash,
                    b.updated_at, {}, b.review_batch_id
             FROM baselines b JOIN assets a ON a.asset_id = b.asset_id WHERE b.asset_id = ?1",
            crate::batch::OPEN_BATCH_OF
        ),
    )
    .and_then(|mut st| {
        st.query_row([asset.as_str()], |r| {
            let status: String = r.get(0)?;
            let state: String = r.get(4)?;
            let updated: Option<String> = r.get(7)?;
            let batch = |i: usize| -> rusqlite::Result<Option<BatchId>> {
                r.get::<_, Option<String>>(i)?
                    .map(|b| BatchId::parse(&b))
                    .transpose()
                    .map_err(conversion)
            };
            Ok(BaselineRecord {
                asset_id: asset.clone(),
                status: AssetStatus::parse(&status)
                    .ok_or_else(|| conversion(format!("asset status {status}")))?,
                reference_size: ReferenceSize {
                    width: r.get(1)?,
                    height: r.get(2)?,
                },
                revision: r.get::<_, i64>(3)? as u64,
                review_state: ReviewState::parse(&state)
                    .ok_or_else(|| conversion(format!("review state {state}")))?,
                protected: r.get(5)?,
                content_hash: r.get(6)?,
                updated_at: updated.as_deref().map(parse_ts).transpose()?,
                open_batch: batch(8)?,
                review_batch: batch(9)?,
            })
        })
        .optional()
    })
    .map_err(db)
}

pub fn insert_blob(conn: &Connection, hash: &str, body: &str) -> StoreResult<()> {
    conn.prepare_cached("INSERT OR IGNORE INTO blobs (hash, body) VALUES (?1, ?2)")
        .and_then(|mut st| st.execute(params![hash, body]))
        .map_err(db)?;
    Ok(())
}

pub fn blob(conn: &Connection, hash: &str) -> StoreResult<Option<String>> {
    conn.prepare_cached("SELECT body FROM blobs WHERE hash = ?1")
        .and_then(|mut st| st.query_row([hash], |r| r.get(0)).optional())
        .map_err(db)
}

const REVISION_COLUMNS: &str = "asset_id, revision, content_hash, review_state, protected, action, actor, proposal_ids, \
     tag_count, item_count, has_nl, rating, created_at";

fn revision_from_row(r: &Row<'_>) -> rusqlite::Result<RevisionRecord> {
    let asset: String = r.get(0)?;
    let state: String = r.get(3)?;
    let action: String = r.get(5)?;
    let ids: String = r.get(7)?;
    let rating: Option<String> = r.get(11)?;
    let created: String = r.get(12)?;
    Ok(RevisionRecord {
        asset_id: AssetId::parse(&asset).map_err(conversion)?,
        revision: r.get::<_, i64>(1)? as u64,
        content_hash: r.get(2)?,
        review_state: ReviewState::parse(&state)
            .ok_or_else(|| conversion(format!("review state {state}")))?,
        protected: r.get(4)?,
        action: RevisionAction::parse(&action)
            .ok_or_else(|| conversion(format!("revision action {action}")))?,
        actor: r.get(6)?,
        proposal_ids: serde_json::from_str::<Vec<ProposalId>>(&ids).map_err(conversion)?,
        tag_count: r.get::<_, i64>(8)? as u64,
        item_count: r.get::<_, i64>(9)? as u64,
        has_nl: r.get(10)?,
        rating: rating
            .map(|s| Rating::parse(&s).ok_or_else(|| conversion(format!("rating {s}"))))
            .transpose()?,
        created_at: parse_ts(&created)?,
    })
}

pub fn revision(
    conn: &Connection,
    asset: &AssetId,
    rev: u64,
) -> StoreResult<Option<RevisionRecord>> {
    conn.prepare_cached(&format!(
        "SELECT {REVISION_COLUMNS} FROM baseline_revisions WHERE asset_id = ?1 AND revision = ?2"
    ))
    .and_then(|mut st| {
        st.query_row(params![asset.as_str(), rev as i64], revision_from_row)
            .optional()
    })
    .map_err(db)
}

pub fn insert_revision(conn: &Connection, r: &RevisionRecord) -> StoreResult<()> {
    let ids = serde_json::to_string(&r.proposal_ids).map_err(|e| StoreError(e.to_string()))?;
    conn.prepare_cached(&format!(
        "INSERT INTO baseline_revisions ({REVISION_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)"
    ))
    .and_then(|mut st| {
        st.execute(params![
            r.asset_id.as_str(),
            r.revision as i64,
            r.content_hash,
            r.review_state.as_str(),
            r.protected,
            r.action.as_str(),
            r.actor,
            ids,
            r.tag_count as i64,
            r.item_count as i64,
            r.has_nl,
            r.rating.map(Rating::as_str),
            ts(r.created_at)
        ])
    })
    .map_err(db)?;
    Ok(())
}

pub fn write_baseline(conn: &Connection, w: &BaselineWrite) -> StoreResult<()> {
    let asset = w.asset_id.as_str();
    let preview: Vec<&String> = w.content.tags.iter().take(TAGS_PREVIEW).collect();
    let preview = serde_json::to_string(&preview).map_err(|e| StoreError(e.to_string()))?;
    let n = conn
        .prepare_cached(
            "UPDATE baselines SET revision = ?2, review_state = ?3, protected = ?4, nl = ?5, rating = ?6,
               content_hash = ?7, tag_count = ?8, item_count = ?9, updated_at = ?10, tags_preview = ?11,
               review_batch_id = CASE WHEN ?3 = 'sampled' THEN review_batch_id END
             WHERE asset_id = ?1",
        )
        .and_then(|mut st| {
            st.execute(params![
                asset,
                w.revision as i64,
                w.review_state.as_str(),
                w.protected,
                w.content.nl,
                w.content.rating.map(Rating::as_str),
                w.content_hash,
                w.content.tags.len() as i64,
                w.content.items.len() as i64,
                ts(w.updated_at),
                preview
            ])
        })
        .map_err(db)?;
    if n != 1 {
        return Err(StoreError(format!("baseline of {asset} does not exist")));
    }
    let rid = baseline_rid(conn, &w.asset_id)?;
    // 词条投影按差异改写：只删除离开的、插入新加入的、改动位置变了的。整体删除再插入会让每个词条的 usage 触发器
    // 先减后加（各改写一次 terms_usage 索引），统一词条记录等只改一两个词条的写入因此慢一个数量级
    let old: std::collections::HashMap<i64, i64> = conn
        .prepare_cached("SELECT term_id, position FROM baseline_terms WHERE rid = ?1")
        .and_then(|mut st| {
            st.query_map([rid], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()
        })
        .map_err(db)?;
    let new: std::collections::HashSet<i64> = w.term_ids.iter().map(|t| t.0).collect();
    let mut delete = conn
        .prepare_cached("DELETE FROM baseline_terms WHERE rid = ?1 AND term_id = ?2")
        .map_err(db)?;
    for t in old.keys().filter(|t| !new.contains(t)) {
        delete.execute(params![rid, t]).map_err(db)?;
    }
    let mut insert = conn
        .prepare_cached("INSERT INTO baseline_terms (rid, term_id, position) VALUES (?1, ?2, ?3)")
        .map_err(db)?;
    let mut moved = conn
        .prepare_cached("UPDATE baseline_terms SET position = ?3 WHERE rid = ?1 AND term_id = ?2")
        .map_err(db)?;
    for (i, t) in w.term_ids.iter().enumerate() {
        match old.get(&t.0) {
            Some(&p) if p == i as i64 => {}
            Some(_) => {
                moved.execute(params![rid, t.0, i as i64]).map_err(db)?;
            }
            None => {
                insert.execute(params![rid, t.0, i as i64]).map_err(db)?;
            }
        }
    }
    for sql in [
        "DELETE FROM item_terms WHERE asset_id = ?1",
        "DELETE FROM baseline_items WHERE asset_id = ?1",
    ] {
        conn.prepare_cached(sql)
            .and_then(|mut st| st.execute([asset]))
            .map_err(db)?;
    }
    let mut items = conn
        .prepare_cached(
            "INSERT INTO baseline_items (asset_id, item_id, position, label, text, content, bbox)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )
        .map_err(db)?;
    let mut terms = conn
        .prepare_cached("INSERT INTO item_terms (asset_id, item_id, term_id) VALUES (?1, ?2, ?3)")
        .map_err(db)?;
    for (i, item) in w.content.items.iter().enumerate() {
        let bbox = serde_json::to_string(&item.bbox).map_err(|e| StoreError(e.to_string()))?;
        items
            .execute(params![
                asset,
                item.id,
                i as i64,
                item.label.as_str(),
                item.text,
                item.content,
                bbox
            ])
            .map_err(db)?;
        for t in w.item_terms.get(i).into_iter().flatten() {
            terms.execute(params![asset, item.id, t.0]).map_err(db)?;
        }
    }
    Ok(())
}

/// 清除资源的基准数据：提议、投影、修订与基准行，然后删除不再被引用的 blob。
/// 词条 usage 由 baseline_terms 的删除触发器减少。
pub fn delete_baseline_data(conn: &Connection, asset: &AssetId) -> StoreResult<()> {
    let id = asset.as_str();
    let mut hashes: Vec<String> = conn
        .prepare_cached("SELECT content_hash FROM baseline_revisions WHERE asset_id = ?1")
        .and_then(|mut st| {
            st.query_map([id], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()
        })
        .map_err(db)?;
    if let Some(h) = blob_of(conn, asset)? {
        hashes.push(h);
    }
    if let Ok(rid) = baseline_rid(conn, asset) {
        conn.prepare_cached("DELETE FROM baseline_terms WHERE rid = ?1")
            .and_then(|mut st| st.execute([rid]))
            .map_err(db)?;
    }
    for sql in [
        "DELETE FROM proposals WHERE asset_id = ?1",
        "DELETE FROM item_terms WHERE asset_id = ?1",
        "DELETE FROM baseline_items WHERE asset_id = ?1",
        "DELETE FROM baseline_revisions WHERE asset_id = ?1",
        "DELETE FROM baselines WHERE asset_id = ?1",
    ] {
        conn.prepare_cached(sql)
            .and_then(|mut st| st.execute([id]))
            .map_err(db)?;
    }
    hashes.sort();
    hashes.dedup();
    for h in hashes {
        delete_unreferenced_blob(conn, &h)?;
    }
    Ok(())
}

/// 删除不再被引用的 blob：基准、修订、快照条目（冻结的文档）、修补与修补过的产物（修补的文本）。编译产物的
/// 文本存在输出缓存的行里，不在 blobs 中。每个引用方都有 content_hash 的索引。
pub fn delete_unreferenced_blob(conn: &Connection, hash: &str) -> StoreResult<bool> {
    let n = conn
        .prepare_cached(
            "DELETE FROM blobs WHERE hash = ?1
               AND NOT EXISTS (SELECT 1 FROM baselines WHERE content_hash = ?1)
               AND NOT EXISTS (SELECT 1 FROM baseline_revisions WHERE content_hash = ?1)
               AND NOT EXISTS (SELECT 1 FROM snapshot_entries WHERE content_hash = ?1)
               AND NOT EXISTS (SELECT 1 FROM patches WHERE content_hash = ?1)
               AND NOT EXISTS (SELECT 1 FROM outputs WHERE patch_hash = ?1)",
        )
        .and_then(|mut st| st.execute([hash]))
        .map_err(db)?;
    Ok(n == 1)
}

/// 基准行的整数键（与 assets.rid 相同）。
fn baseline_rid(conn: &Connection, asset: &AssetId) -> StoreResult<i64> {
    conn.prepare_cached("SELECT rid FROM baselines WHERE asset_id = ?1")
        .and_then(|mut st| st.query_row([asset.as_str()], |r| r.get(0)))
        .map_err(db)
}

fn blob_of(conn: &Connection, asset: &AssetId) -> StoreResult<Option<String>> {
    conn.prepare_cached("SELECT content_hash FROM baselines WHERE asset_id = ?1")
        .and_then(|mut st| st.query_row([asset.as_str()], |r| r.get(0)).optional())
        .map_err(db)
}

// ---------- 提议 ----------

const PROPOSAL_COLUMNS: &str = "proposal_id, asset_id, provider, provider_version, params_hash, kind, payload_json, \
     entries_json, base_revision, status, created_at, closed_at";

fn proposal_from_row(r: &Row<'_>) -> rusqlite::Result<Proposal> {
    let id: String = r.get(0)?;
    let asset: String = r.get(1)?;
    let kind: String = r.get(5)?;
    let entries: String = r.get(7)?;
    let status: String = r.get(9)?;
    let created: String = r.get(10)?;
    let closed: Option<String> = r.get(11)?;
    Ok(Proposal {
        id: ProposalId::parse(&id).map_err(conversion)?,
        asset_id: AssetId::parse(&asset).map_err(conversion)?,
        provider: r.get(2)?,
        provider_version: r.get(3)?,
        params_hash: r.get(4)?,
        kind: ProposalKind::parse(&kind).ok_or_else(|| conversion(format!("kind {kind}")))?,
        payload_json: r.get(6)?,
        entries: serde_json::from_str::<Vec<ProposalEntry>>(&entries).map_err(conversion)?,
        base_revision: r.get::<_, i64>(8)? as u64,
        status: ProposalStatus::parse(&status)
            .ok_or_else(|| conversion(format!("status {status}")))?,
        created_at: parse_ts(&created)?,
        closed_at: closed.as_deref().map(parse_ts).transpose()?,
    })
}

pub fn proposal(conn: &Connection, id: ProposalId) -> StoreResult<Option<Proposal>> {
    conn.prepare_cached(&format!(
        "SELECT {PROPOSAL_COLUMNS} FROM proposals WHERE proposal_id = ?1"
    ))
    .and_then(|mut st| st.query_row([id.to_string()], proposal_from_row).optional())
    .map_err(db)
}

pub fn pending_proposals(conn: &Connection, asset: &AssetId) -> StoreResult<Vec<Proposal>> {
    let mut st = conn
        .prepare_cached(&format!(
            "SELECT {PROPOSAL_COLUMNS} FROM proposals WHERE asset_id = ?1 AND status = 'pending'
             ORDER BY created_at, proposal_id"
        ))
        .map_err(db)?;
    let rows = st
        .query_map([asset.as_str()], proposal_from_row)
        .map_err(db)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db)?;
    Ok(rows)
}

pub fn latest_proposal(
    conn: &Connection,
    asset: &AssetId,
    provider: &str,
    kind: ProposalKind,
) -> StoreResult<Option<Proposal>> {
    conn.prepare_cached(&format!(
        "SELECT {PROPOSAL_COLUMNS} FROM proposals WHERE asset_id = ?1 AND provider = ?2 AND kind = ?3
         ORDER BY created_at DESC, proposal_id DESC LIMIT 1"
    ))
    .and_then(|mut st| {
        st.query_row(params![asset.as_str(), provider, kind.as_str()], proposal_from_row)
            .optional()
    })
    .map_err(db)
}

fn entries_json(p: &Proposal) -> StoreResult<String> {
    serde_json::to_string(&p.entries).map_err(|e| StoreError(e.to_string()))
}

pub fn insert_proposal(conn: &Connection, p: &Proposal) -> StoreResult<()> {
    conn.prepare_cached(
        "INSERT INTO proposals (proposal_id, asset_id, provider, provider_version, params_hash, kind, payload_json,
           entries_json, open_entries, base_revision, status, created_at, closed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
    )
    .and_then(|mut st| {
        st.execute(params![
            p.id.to_string(),
            p.asset_id.as_str(),
            p.provider,
            p.provider_version,
            p.params_hash,
            p.kind.as_str(),
            p.payload_json,
            entries_json(p).map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.0.into()))?,
            p.pending_entries() as i64,
            p.base_revision as i64,
            p.status.as_str(),
            ts(p.created_at),
            p.closed_at.map(ts)
        ])
    })
    .map_err(db)?;
    Ok(())
}

pub fn update_proposal(conn: &Connection, p: &Proposal) -> StoreResult<()> {
    conn.prepare_cached(
        "UPDATE proposals SET entries_json = ?2, open_entries = ?3, status = ?4, closed_at = ?5 WHERE proposal_id = ?1",
    )
    .and_then(|mut st| {
        st.execute(params![
            p.id.to_string(),
            entries_json(p).map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.0.into()))?,
            p.pending_entries() as i64,
            p.status.as_str(),
            p.closed_at.map(ts)
        ])
    })
    .map_err(db)?;
    Ok(())
}

// ---------- 设置 ----------

pub fn setting(conn: &Connection, key: &str) -> StoreResult<Option<String>> {
    conn.prepare_cached("SELECT value_json FROM settings WHERE key = ?1")
        .and_then(|mut st| st.query_row([key], |r| r.get(0)).optional())
        .map_err(db)
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> StoreResult<()> {
    conn.prepare_cached(
        "INSERT INTO settings (key, value_json) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
    )
    .and_then(|mut st| st.execute(params![key, value]))
    .map_err(db)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use descrit_app::Store;
    use descrit_domain::{
        Asset, AssetOrigin, AssetStatus, BaselineContent, EntryResolution, MediaType, ProposalEntry,
    };

    use super::*;
    use crate::SqliteStore;

    fn t(ms: i64) -> Timestamp {
        Timestamp::from_unix_millis(1_795_581_060_000 + ms)
    }

    fn asset(n: u8) -> Asset {
        Asset {
            id: AssetId::from_digest(&[n; 32]),
            media: MediaType::Png,
            byte_size: 10,
            width: 8,
            height: 6,
            origin: AssetOrigin::Imported,
            title: format!("a{n}"),
            imported_at: t(0),
        }
    }

    /// 另开一个连接读取已提交的数据（例如由触发器维护的计数）。
    fn count(db: &Path, sql: &str, param: &str) -> i64 {
        Connection::open(db)
            .unwrap()
            .query_row(sql, [param], |r| r.get(0))
            .unwrap()
    }

    fn usage(db: &Path, id: TermId) -> i64 {
        count(
            db,
            "SELECT usage_count FROM terms WHERE term_id = ?1",
            &id.0.to_string(),
        )
    }

    /// `library_counts`（触发器维护）与按资源逐行连接基准分组的结果一致，返回非零的分组。
    fn library_counts(db: &Path) -> Vec<(String, String, bool, bool, i64)> {
        let conn = Connection::open(db).unwrap();
        let rows = |sql: &str| -> Vec<(String, String, bool, bool, i64)> {
            let mut st = conn.prepare(sql).unwrap();
            st.query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
        };
        let counted = rows(
            "SELECT status, review_state, protected, pending, SUM(n) FROM library_counts
             GROUP BY 1, 2, 3, 4 HAVING SUM(n) <> 0 ORDER BY 1, 2, 3, 4",
        );
        let scanned = rows(
            "SELECT a.status, b.review_state, b.protected, b.pending_proposals > 0, COUNT(*)
             FROM assets a JOIN baselines b ON b.rid = a.rid GROUP BY 1, 2, 3, 4 ORDER BY 1, 2, 3, 4",
        );
        assert_eq!(counted, scanned);
        counted
    }

    fn group(
        status: &str,
        state: &str,
        protected: bool,
        pending: bool,
        n: i64,
    ) -> (String, String, bool, bool, i64) {
        (status.into(), state.into(), protected, pending, n)
    }

    fn pending(db: &Path, a: &AssetId) -> i64 {
        count(
            db,
            "SELECT pending_proposals FROM baselines WHERE asset_id = ?1",
            a.as_str(),
        )
    }

    fn write(a: &AssetId, rev: u64, hash: &str, terms: &[TermId], names: &[&str]) -> BaselineWrite {
        BaselineWrite {
            asset_id: a.clone(),
            revision: rev,
            review_state: ReviewState::Verified,
            protected: false,
            content_hash: hash.into(),
            content: BaselineContent {
                tags: names.iter().map(|s| s.to_string()).collect(),
                nl: Some("x".into()),
                nl_links: Vec::new(),
                rating: Some(Rating::General),
                items: vec![],
            },
            term_ids: terms.to_vec(),
            item_terms: vec![],
            updated_at: t(5),
        }
    }

    fn revision_record(a: &AssetId, rev: u64, hash: &str) -> RevisionRecord {
        RevisionRecord {
            asset_id: a.clone(),
            revision: rev,
            content_hash: hash.into(),
            review_state: ReviewState::Verified,
            protected: false,
            action: RevisionAction::Verify,
            actor: "human".into(),
            proposal_ids: vec![ProposalId(ulid::Ulid(9))],
            tag_count: 1,
            item_count: 0,
            has_nl: true,
            rating: Some(Rating::General),
            created_at: t(5),
        }
    }

    /// 资源不存在时不能悄悄地不插入基准行；同一资源也不能有第二行。
    #[test]
    fn insert_baseline_requires_exactly_one_new_row() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.sqlite");
        let store = SqliteStore::open(&path).unwrap();
        let mut tx = store.begin().unwrap();
        tx.insert_blob("empty", "{}").unwrap();
        let err = tx.insert_baseline(&asset(9).id, "empty").unwrap_err();
        assert!(err.0.contains("0 rows inserted"), "{err:?}");
        let a = asset(1);
        tx.insert_asset(&a).unwrap();
        tx.insert_baseline(&a.id, "empty").unwrap();
        assert!(tx.insert_baseline(&a.id, "empty").is_err());
    }

    /// 被替代的提议保留 open 条目，存储的 open_entries 为 0，满足表上的 CHECK（评审：替代 pending 提议时 500）；
    /// pending 却没有 open 条目的提议被拒绝。
    #[test]
    fn superseded_proposals_satisfy_the_check() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.sqlite");
        let store = SqliteStore::open(&path).unwrap();
        let a = asset(1);
        let mut tx = store.begin().unwrap();
        tx.insert_asset(&a).unwrap();
        tx.insert_blob("empty", "{}").unwrap();
        tx.insert_baseline(&a.id, "empty").unwrap();
        let mut p = Proposal {
            id: ProposalId(ulid::Ulid(1)),
            asset_id: a.id.clone(),
            provider: "builtin:wd14".into(),
            provider_version: "m@1".into(),
            params_hash: "p".into(),
            kind: ProposalKind::Tags,
            payload_json: "{}".into(),
            entries: vec![
                ProposalEntry::add("smile", 0.5),
                ProposalEntry::add("solo", 0.6),
            ],
            base_revision: 0,
            status: ProposalStatus::Pending,
            created_at: t(1),
            closed_at: None,
        };
        tx.insert_proposal(&p).unwrap();
        tx.commit().unwrap();
        assert_eq!(pending(&path, &a.id), 1);

        let mut tx = store.begin().unwrap();
        p.supersede(t(2));
        tx.update_proposal(&p).unwrap();
        let read = tx.proposal(p.id).unwrap().unwrap();
        assert_eq!(read.status, ProposalStatus::Superseded);
        assert!(read.entries.iter().all(|e| e.is_open()), "条目照原样保留");
        tx.commit().unwrap();
        assert_eq!(pending(&path, &a.id), 0);
        assert_eq!(
            count(
                &path,
                "SELECT open_entries FROM proposals WHERE proposal_id = ?1",
                &p.id.to_string()
            ),
            0
        );
        assert_eq!(library_counts(&path).len(), 1);

        // 被替代的提议也可以直接插入（例如以后的导入）；pending 却没有 open 条目时 CHECK 拒绝
        let mut tx = store.begin().unwrap();
        let mut q = p.clone();
        q.id = ProposalId(ulid::Ulid(2));
        tx.insert_proposal(&q).unwrap();
        q.id = ProposalId(ulid::Ulid(3));
        q.status = ProposalStatus::Pending;
        q.closed_at = None;
        q.entries
            .iter_mut()
            .for_each(|e| e.resolution = EntryResolution::Rejected);
        let err = tx.insert_proposal(&q).unwrap_err();
        assert!(err.0.contains("CHECK"), "{err:?}");
    }

    /// 词表、基准、修订、提议的读写，以及由触发器维护的计数；清除资源时删除基准数据与不再被引用的 blob。
    #[test]
    fn baseline_projection_counts_and_purge() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.sqlite");
        let store = SqliteStore::open(&path).unwrap();
        let (a, b) = (asset(1), asset(2));
        let mut tx = store.begin().unwrap();
        for x in [&a, &b] {
            tx.insert_asset(x).unwrap();
            tx.insert_blob(&format!("empty{}", x.title), "{}").unwrap();
            tx.insert_baseline(&x.id, &format!("empty{}", x.title))
                .unwrap();
        }
        let hair = tx
            .insert_term("long_hair", TermCategory::General, &[])
            .unwrap();
        let girl = tx
            .insert_term("1girl", TermCategory::General, &[TermTrait::Verbatim])
            .unwrap();
        tx.insert_alias("Long Hair", hair).unwrap();
        assert_eq!(tx.term_by_alias("Long Hair").unwrap().unwrap().id, hair);
        let near = tx.terms_by_near_key("long_hair").unwrap();
        assert_eq!(near.len(), 2, "词条名与别名都命中: {near:?}");
        assert_eq!(
            tx.term(girl).unwrap().unwrap().traits,
            vec![TermTrait::Verbatim]
        );
        tx.set_implications(girl, &[hair]).unwrap();
        assert_eq!(tx.implied_terms(girl).unwrap(), [hair]);
        assert!(tx.implied_terms(hair).unwrap().is_empty());

        let rec = tx.baseline(&a.id).unwrap().unwrap();
        assert_eq!(
            (rec.revision, rec.review_state, rec.reference_size.width),
            (0, ReviewState::Empty, 8)
        );
        tx.insert_blob("h1", "{\"v\":1}").unwrap();
        tx.insert_revision(&revision_record(&a.id, 1, "h1"))
            .unwrap();
        tx.write_baseline(&write(
            &a.id,
            1,
            "h1",
            &[hair, girl],
            &["long_hair", "1girl"],
        ))
        .unwrap();
        tx.insert_revision(&revision_record(&b.id, 1, "h1"))
            .unwrap();
        tx.write_baseline(&write(&b.id, 1, "h1", &[hair], &["long_hair"]))
            .unwrap();
        assert_eq!(
            tx.revision(&a.id, 1).unwrap().unwrap(),
            revision_record(&a.id, 1, "h1")
        );
        tx.commit().unwrap();
        assert_eq!(usage(&path, hair), 2);
        assert_eq!(
            library_counts(&path),
            vec![group("active", "verified", false, false, 2)]
        );

        // 重写投影：usage 随之变化
        let mut tx = store.begin().unwrap();
        tx.insert_blob("h2", "{\"v\":2}").unwrap();
        tx.insert_revision(&revision_record(&a.id, 2, "h2"))
            .unwrap();
        tx.write_baseline(&write(&a.id, 2, "h2", &[girl], &["1girl"]))
            .unwrap();
        let mut p = Proposal {
            id: ProposalId(ulid::Ulid(1)),
            asset_id: a.id.clone(),
            provider: "builtin:wd14".into(),
            provider_version: "m@1".into(),
            params_hash: "p".into(),
            kind: ProposalKind::Tags,
            payload_json: "{}".into(),
            entries: vec![ProposalEntry::add("smile", 0.5)],
            base_revision: 2,
            status: ProposalStatus::Pending,
            created_at: t(6),
            closed_at: None,
        };
        tx.insert_proposal(&p).unwrap();
        assert_eq!(tx.pending_proposals(&a.id).unwrap(), vec![p.clone()]);
        assert_eq!(
            tx.latest_proposal(&a.id, "builtin:wd14", ProposalKind::Tags)
                .unwrap()
                .unwrap()
                .id,
            p.id
        );
        tx.commit().unwrap();
        assert_eq!((usage(&path, hair), usage(&path, girl)), (1, 1));
        assert_eq!(pending(&path, &a.id), 1);
        assert_eq!(
            library_counts(&path),
            vec![
                group("active", "verified", false, false, 1),
                group("active", "verified", false, true, 1),
            ]
        );

        // 资源进回收站再恢复：计数随资源状态移动
        let mut tx = store.begin().unwrap();
        tx.set_asset_status(
            std::slice::from_ref(&a.id),
            AssetStatus::Active,
            AssetStatus::Trashed,
            t(6),
        )
        .unwrap();
        tx.commit().unwrap();
        assert_eq!(
            library_counts(&path),
            vec![
                group("active", "verified", false, false, 1),
                group("trashed", "verified", false, true, 1),
            ]
        );
        let mut tx = store.begin().unwrap();
        tx.set_asset_status(
            std::slice::from_ref(&a.id),
            AssetStatus::Trashed,
            AssetStatus::Active,
            t(6),
        )
        .unwrap();
        tx.commit().unwrap();
        assert_eq!(library_counts(&path).len(), 2);

        let mut tx = store.begin().unwrap();
        p.entries[0].resolution = EntryResolution::Rejected;
        p.settle(t(7));
        tx.update_proposal(&p).unwrap();
        assert_eq!(
            tx.proposal(p.id).unwrap().unwrap().status,
            ProposalStatus::Rejected
        );
        tx.set_setting("autofill", "{\"a\":1}").unwrap();
        tx.set_setting("autofill", "{\"a\":2}").unwrap();
        assert_eq!(
            tx.setting("autofill").unwrap().as_deref(),
            Some("{\"a\":2}")
        );
        tx.commit().unwrap();
        assert_eq!(pending(&path, &a.id), 0);
        assert_eq!(
            library_counts(&path),
            vec![group("active", "verified", false, false, 2)]
        );

        // 清除 a（在回收站中、仍有一条待审提议）：h2 与 a 的空文档只被 a 引用，删除；h1 仍被 b 的修订引用，保留
        let mut tx = store.begin().unwrap();
        let mut q = p.clone();
        q.id = ProposalId(ulid::Ulid(2));
        q.entries[0].resolution = EntryResolution::Open;
        q.status = ProposalStatus::Pending;
        q.closed_at = None;
        tx.insert_proposal(&q).unwrap();
        tx.set_asset_status(
            std::slice::from_ref(&a.id),
            AssetStatus::Active,
            AssetStatus::Trashed,
            t(8),
        )
        .unwrap();
        tx.commit().unwrap();
        assert_eq!(
            library_counts(&path),
            vec![
                group("active", "verified", false, false, 1),
                group("trashed", "verified", false, true, 1),
            ]
        );
        let mut tx = store.begin().unwrap();
        tx.delete_asset(&a.id).unwrap();
        assert!(tx.baseline(&a.id).unwrap().is_none());
        assert!(tx.proposal(p.id).unwrap().is_none());
        assert!(tx.revision(&a.id, 1).unwrap().is_none());
        assert!(tx.blob("h2").unwrap().is_none());
        assert!(tx.blob("h1").unwrap().is_some());
        assert!(tx.blob("emptya2").unwrap().is_some());
        tx.commit().unwrap();
        assert_eq!(
            library_counts(&path),
            vec![group("active", "verified", false, false, 1)]
        );
        assert_eq!((usage(&path, hair), usage(&path, girl)), (1, 0));
    }

    /// 可定位：新建时取默认规则；分类变化时重算非人工设置的；人工设置之后不变；null 回到默认规则。
    /// 默认规则的版本变化时（打开数据库时）重算全部非人工设置的词条。
    #[test]
    fn localizable_default_manual_and_rules_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.sqlite");
        let saber;
        let other;
        {
            let store = SqliteStore::open(&path).unwrap();
            let mut tx = store.begin().unwrap();
            saber = tx
                .insert_term("saber", TermCategory::Character, &[])
                .unwrap();
            other = tx.insert_term("night", TermCategory::Meta, &[]).unwrap();
            fn get(tx: &mut dyn descrit_app::Tx, id: TermId) -> (bool, bool) {
                let t = tx.term(id).unwrap().unwrap();
                (t.localizable, t.localizable_manual)
            }
            assert_eq!(get(tx.as_mut(), saber), (true, false));
            assert_eq!(get(tx.as_mut(), other), (false, false));
            tx.update_term(saber, TermCategory::Copyright, &[]).unwrap();
            assert_eq!(get(tx.as_mut(), saber), (false, false));
            tx.set_term_localizable(saber, Some(true)).unwrap();
            assert_eq!(get(tx.as_mut(), saber), (true, true));
            tx.update_term(saber, TermCategory::Meta, &[]).unwrap();
            assert_eq!(
                get(tx.as_mut(), saber),
                (true, true),
                "人工设置的不随分类变化"
            );
            tx.set_term_localizable(saber, None).unwrap();
            assert_eq!(get(tx.as_mut(), saber), (false, false));
            tx.set_term_localizable(saber, Some(false)).unwrap();
            tx.update_term(saber, TermCategory::Character, &[]).unwrap();
            assert_eq!(get(tx.as_mut(), saber), (false, true));
            tx.commit().unwrap();
        }
        // 模拟旧版本的规则留下的值：记录的版本不同时，重新打开数据库会重算非人工设置的词条
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute(
                "UPDATE terms SET localizable = 1 WHERE term_id = ?1",
                [other.0],
            )
            .unwrap();
            conn.execute(
                "UPDATE settings SET value_json = '0' WHERE key = ?1",
                [LOCALIZABLE_RULES_KEY],
            )
            .unwrap();
        }
        let store = SqliteStore::open(&path).unwrap();
        let mut tx = store.begin().unwrap();
        let other_term = tx.term(other).unwrap().unwrap();
        assert!(!other_term.localizable, "按当前规则重算");
        let saber_term = tx.term(saber).unwrap().unwrap();
        assert_eq!(
            (saber_term.localizable, saber_term.localizable_manual),
            (false, true)
        );
        drop(tx);
        drop(store);
        let conn = Connection::open(&path).unwrap();
        assert_eq!(refresh_localizable(&conn).unwrap(), 0, "版本相同时不重算");
        let version: String = conn
            .query_row(
                "SELECT value_json FROM settings WHERE key = ?1",
                [LOCALIZABLE_RULES_KEY],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(version, LOCALIZABLE_RULES_VERSION.to_string());
    }
}
