//! 集合列表与计数。

use std::collections::HashMap;

use descrit_domain::{AssetFilter, AssetStatus, CollectionId, CollectionKind, Timestamp};
use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};

use crate::filter::{Where, push_collection};
use crate::{CollectionView, Queries, QueryResult, data_err};

struct Row {
    id: CollectionId,
    name: String,
    kind: CollectionKind,
    parent_id: Option<CollectionId>,
    filter: Option<AssetFilter>,
    created_at: Timestamp,
}

fn load(conn: &Connection, only: Option<CollectionId>) -> QueryResult<Vec<Row>> {
    let mut sql =
        "SELECT collection_id, name, kind, parent_id, query_json, created_at FROM collections"
            .to_string();
    let mut params = Vec::new();
    if let Some(id) = only {
        sql.push_str(" WHERE collection_id = ?");
        params.push(Value::from(id.to_string()));
    }
    sql.push_str(" ORDER BY created_at, collection_id");
    let mut st = conn.prepare_cached(&sql)?;
    let mut rows = st.query(params_from_iter(params.iter()))?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        let kind: String = r.get(2)?;
        let parent: Option<String> = r.get(3)?;
        let filter: Option<String> = r.get(4)?;
        let created: String = r.get(5)?;
        out.push(Row {
            id: CollectionId::parse(&id).map_err(data_err)?,
            name: r.get(1)?,
            kind: CollectionKind::parse(&kind).ok_or_else(|| data_err(format!("kind {kind}")))?,
            parent_id: parent
                .map(|p| CollectionId::parse(&p))
                .transpose()
                .map_err(data_err)?,
            filter: filter
                .map(|f| serde_json::from_str(&f))
                .transpose()
                .map_err(data_err)?,
            created_at: Timestamp::parse(&created).map_err(data_err)?,
        });
    }
    Ok(out)
}

/// 智能集合：满足其筛选条件的 active 资源数。
fn smart_count(conn: &Connection, id: CollectionId) -> QueryResult<u64> {
    let mut w = Where::default();
    w.push_status(AssetStatus::Active);
    push_collection(conn, id, &mut Vec::new(), &mut w)?;
    let n: i64 = conn
        .prepare_cached(&format!(
            "SELECT COUNT(*) FROM assets a WHERE {}",
            w.scan_sql()
        ))?
        .query_row(params_from_iter(w.params.iter()), |r| r.get(0))?;
    Ok(n as u64)
}

/// 手动集合的 active 成员数。
fn manual_counts(conn: &Connection) -> QueryResult<HashMap<String, u64>> {
    let mut st = conn.prepare_cached(
        "SELECT m.collection_id, COUNT(*) FROM collection_members m
         JOIN assets a ON a.asset_id = m.asset_id
         WHERE a.status = 'active' GROUP BY m.collection_id",
    )?;
    let rows = st.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
    })?;
    Ok(rows.collect::<rusqlite::Result<HashMap<_, _>>>()?)
}

fn views(conn: &Connection, rows: Vec<Row>) -> QueryResult<Vec<CollectionView>> {
    let manual = manual_counts(conn)?;
    rows.into_iter()
        .map(|r| {
            let asset_count = match r.kind {
                CollectionKind::Manual => manual.get(&r.id.to_string()).copied().unwrap_or(0),
                CollectionKind::Smart => smart_count(conn, r.id)?,
            };
            Ok(CollectionView {
                collection_id: r.id,
                name: r.name,
                kind: r.kind,
                parent_id: r.parent_id,
                filter: r.filter,
                asset_count,
                created_at: r.created_at,
            })
        })
        .collect()
}

impl Queries {
    /// 全部集合（扁平列表，按创建时间排序）。
    pub fn collections(&self) -> QueryResult<Vec<CollectionView>> {
        self.with(|conn| {
            let rows = load(conn, None)?;
            views(conn, rows)
        })
    }

    pub fn collection(&self, id: CollectionId) -> QueryResult<Option<CollectionView>> {
        self.with(|conn| {
            let rows = load(conn, Some(id))?;
            Ok(views(conn, rows)?.into_iter().next())
        })
    }
}
