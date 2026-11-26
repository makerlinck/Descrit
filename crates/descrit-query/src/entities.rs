//! 实体列表与详情（契约 `listEntities`、`getEntity`）。
//!
//! 列表按 name 升序（同名时按 entity_id），游标分页，沿索引 `entities_name (name, entity_id)` 读。`contains` 为
//! 不区分大小写的包含（Unicode 小写），在读出后判断：实体是人工建立的，数量在几百到几千之间。`asset_count`
//! 为当前基准中含有任一身份词条的 active 资源数：沿 `terms_entity` 找到身份词条，再沿
//! `baseline_terms (term_id, rid)` 读出资源并去重。

use descrit_domain::{EntityId, EntityKind, Timestamp};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::annotation::{BRIEF, brief_from_row};
use crate::{
    EntityListItem, EntityPage, EntityView, Queries, QueryError, QueryResult, TermBrief, cursor,
    data_err,
};

pub const ENTITY_PAGE_DEFAULT: u32 = 100;
pub const ENTITY_PAGE_MAX: u32 = 500;

#[derive(Serialize, Deserialize)]
struct EntityCursor {
    name: String,
    entity_id: String,
}

fn terms(conn: &Connection, sql: &str, id: &str) -> QueryResult<Vec<TermBrief>> {
    Ok(conn
        .prepare_cached(sql)?
        .query_map([id], |r| brief_from_row(r, 0))?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

fn identity_terms(conn: &Connection, id: &str) -> QueryResult<Vec<TermBrief>> {
    terms(
        conn,
        &format!("SELECT {BRIEF} FROM terms t WHERE t.entity_id = ?1 ORDER BY t.name"),
        id,
    )
}

fn asset_count(conn: &Connection, id: &str) -> QueryResult<u64> {
    let n: i64 = conn
        .prepare_cached(
            "SELECT COUNT(*) FROM (
               SELECT DISTINCT bt.rid FROM terms t JOIN baseline_terms bt ON bt.term_id = t.term_id
                WHERE t.entity_id = ?1) x
             JOIN assets a ON a.rid = x.rid WHERE a.status = 'active'",
        )?
        .query_row([id], |r| r.get(0))?;
    Ok(n as u64)
}

fn kind_of(s: &str) -> QueryResult<EntityKind> {
    EntityKind::parse(s).ok_or_else(|| data_err(format!("entity kind {s}")))
}

impl Queries {
    /// 实体列表：`kinds` 为空时全部类型；`contains` 为名称包含（不区分大小写）。
    pub fn entities(
        &self,
        kinds: &[EntityKind],
        contains: Option<&str>,
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<EntityPage> {
        let limit = limit.unwrap_or(ENTITY_PAGE_DEFAULT);
        if !(1..=ENTITY_PAGE_MAX).contains(&limit) {
            return Err(QueryError::Invalid(format!(
                "limit must be 1..={ENTITY_PAGE_MAX}"
            )));
        }
        let after: Option<EntityCursor> = cursor_str.map(cursor::decode).transpose()?;
        let needle = contains.map(str::to_lowercase);
        self.with(|conn| {
            let mut sql = String::from("SELECT entity_id, kind, name FROM entities WHERE 1");
            let mut params: Vec<Value> = Vec::new();
            if !kinds.is_empty() {
                sql.push_str(&format!(
                    " AND kind IN ({})",
                    vec!["?"; kinds.len()].join(", ")
                ));
                params.extend(kinds.iter().map(|k| Value::from(k.as_str().to_string())));
            }
            if let Some(c) = &after {
                sql.push_str(" AND (name, entity_id) > (?, ?)");
                params.push(Value::from(c.name.clone()));
                params.push(Value::from(c.entity_id.clone()));
            }
            sql.push_str(" ORDER BY name, entity_id");
            let mut st = conn.prepare_cached(&sql)?;
            let mut rows = st.query(params_from_iter(params.iter()))?;
            let mut found: Vec<(String, String, String)> = Vec::new();
            let mut more = false;
            while let Some(r) = rows.next()? {
                let name: String = r.get(2)?;
                if needle
                    .as_deref()
                    .is_some_and(|n| !name.to_lowercase().contains(n))
                {
                    continue;
                }
                if found.len() == limit as usize {
                    more = true;
                    break;
                }
                found.push((r.get(0)?, r.get(1)?, name));
            }
            drop(rows);
            let next_cursor = match found.last() {
                Some((id, _, name)) if more => Some(cursor::encode(&EntityCursor {
                    name: name.clone(),
                    entity_id: id.clone(),
                })),
                _ => None,
            };
            let mut items = Vec::with_capacity(found.len());
            for (id, kind, name) in found {
                let intrinsic_count: i64 = conn
                    .prepare_cached("SELECT COUNT(*) FROM entity_intrinsics WHERE entity_id = ?1")?
                    .query_row([&id], |r| r.get(0))?;
                items.push(EntityListItem {
                    entity_id: EntityId::parse(&id).map_err(data_err)?,
                    kind: kind_of(&kind)?,
                    name,
                    terms: identity_terms(conn, &id)?,
                    intrinsic_count: intrinsic_count as u64,
                    asset_count: asset_count(conn, &id)?,
                });
            }
            Ok(EntityPage { items, next_cursor })
        })
    }

    /// 实体详情；不存在时为 None。
    pub fn entity(&self, id: EntityId) -> QueryResult<Option<EntityView>> {
        let key = id.to_string();
        self.with(|conn| {
            let row: Option<(String, String, Option<String>, String, String)> = conn
                .prepare_cached(
                    "SELECT kind, name, note, created_at, updated_at FROM entities WHERE entity_id = ?1",
                )?
                .query_row([&key], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .optional()?;
            let Some((kind, name, note, created, updated)) = row else {
                return Ok(None);
            };
            Ok(Some(EntityView {
                entity_id: id,
                kind: kind_of(&kind)?,
                name,
                note,
                terms: identity_terms(conn, &key)?,
                intrinsics: terms(
                    conn,
                    &format!(
                        "SELECT {BRIEF} FROM entity_intrinsics e JOIN terms t ON t.term_id = e.term_id
                         WHERE e.entity_id = ?1 ORDER BY t.name"
                    ),
                    &key,
                )?,
                asset_count: asset_count(conn, &key)?,
                created_at: Timestamp::parse(&created).map_err(data_err)?,
                updated_at: Timestamp::parse(&updated).map_err(data_err)?,
            }))
        })
    }
}
