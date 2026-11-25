//! 资源：分页查询、计数、详情、选择展开。

use std::collections::HashSet;

use descrit_domain::{
    AssetFilter, AssetId, AssetOrigin, AssetSort, AssetStatus, CollectionId, MediaType,
    ReviewState, SourceId, Timestamp,
};
use rusqlite::types::Value;
use rusqlite::{OptionalExtension, Row, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::filter::request_filter;
use crate::{
    ASSET_PAGE_DEFAULT, ASSET_PAGE_MAX, AssetDetail, AssetPage, AssetQuery, AssetSummary,
    ByReviewState, CollectionRef, LibraryStats, Queries, QueryError, QueryResult, SourceView,
    cursor, data_err,
};

const SUMMARY_COLUMNS: &str = "a.asset_id, a.mime, a.width, a.height, a.byte_size, a.title, a.origin, a.status, a.imported_at, a.trashed_at";

/// 排序键的 SQL 表达式与方向；表达式与 schema 中的索引一致。
fn sort_key(sort: AssetSort) -> (&'static str, bool) {
    match sort {
        AssetSort::ImportedDesc => ("a.imported_at", true),
        AssetSort::ImportedAsc => ("a.imported_at", false),
        AssetSort::TitleAsc => ("a.title COLLATE NOCASE", false),
        AssetSort::TitleDesc => ("a.title COLLATE NOCASE", true),
        AssetSort::SizeDesc => ("a.byte_size", true),
        AssetSort::SizeAsc => ("a.byte_size", false),
        AssetSort::PixelsDesc => ("(a.width * a.height)", true),
        AssetSort::PixelsAsc => ("(a.width * a.height)", false),
    }
}

/// 游标：排序 + 最后一行的排序键 + asset_id。
#[derive(Serialize, Deserialize)]
struct AssetCursor {
    s: AssetSort,
    k: KeyValue,
    id: String,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(untagged)]
enum KeyValue {
    Int(i64),
    Text(String),
}

impl From<KeyValue> for Value {
    fn from(k: KeyValue) -> Self {
        match k {
            KeyValue::Int(i) => Value::Integer(i),
            KeyValue::Text(s) => Value::Text(s),
        }
    }
}

fn key_of(sort: AssetSort, a: &AssetSummary) -> KeyValue {
    match sort {
        AssetSort::ImportedDesc | AssetSort::ImportedAsc => {
            KeyValue::Text(a.imported_at.to_rfc3339())
        }
        AssetSort::TitleAsc | AssetSort::TitleDesc => KeyValue::Text(a.title.clone()),
        AssetSort::SizeDesc | AssetSort::SizeAsc => KeyValue::Int(a.byte_size as i64),
        AssetSort::PixelsDesc | AssetSort::PixelsAsc => {
            KeyValue::Int(i64::from(a.width) * i64::from(a.height))
        }
    }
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

fn summary_from_row(row: &Row<'_>) -> rusqlite::Result<AssetSummary> {
    let id: String = row.get(0)?;
    let mime: String = row.get(1)?;
    let origin: String = row.get(6)?;
    let status: String = row.get(7)?;
    let imported: String = row.get(8)?;
    let trashed: Option<String> = row.get(9)?;
    Ok(AssetSummary {
        asset_id: AssetId::parse(&id).map_err(conversion)?,
        kind: "image",
        mime: MediaType::from_mime(&mime).ok_or_else(|| conversion(format!("mime {mime}")))?,
        width: row.get(2)?,
        height: row.get(3)?,
        byte_size: row.get::<_, i64>(4)? as u64,
        title: row.get(5)?,
        origin: AssetOrigin::parse(&origin)
            .ok_or_else(|| conversion(format!("origin {origin}")))?,
        status: AssetStatus::parse(&status)
            .ok_or_else(|| conversion(format!("status {status}")))?,
        imported_at: parse_ts(&imported)?,
        trashed_at: trashed.as_deref().map(parse_ts).transpose()?,
        review_state: ReviewState::Empty,
        revision: 0,
        issue_count: 0,
    })
}

impl Queries {
    pub fn library_stats(&self) -> QueryResult<LibraryStats> {
        self.with(|conn| {
            let mut st =
                conn.prepare_cached("SELECT status, COUNT(*) FROM assets GROUP BY status")?;
            let mut rows = st.query([])?;
            let (mut active, mut trashed) = (0u64, 0u64);
            while let Some(row) = rows.next()? {
                let status: String = row.get(0)?;
                let n = row.get::<_, i64>(1)? as u64;
                match status.as_str() {
                    "active" => active = n,
                    "trashed" => trashed = n,
                    _ => {}
                }
            }
            Ok(LibraryStats {
                active,
                trashed,
                // M1 尚无基准：全部 active 资源都是 empty
                by_review_state: ByReviewState {
                    empty: active,
                    draft: 0,
                    derived: 0,
                    sampled: 0,
                    verified: 0,
                },
                with_issues: 0,
                with_pending_proposals: 0,
            })
        })
    }

    /// 按筛选条件分页查询。游标分页按排序键 + asset_id 编码；total 为满足条件的总数。
    pub fn query_assets(&self, q: &AssetQuery) -> QueryResult<AssetPage> {
        q.filter
            .validate()
            .map_err(|e| QueryError::Invalid(e.to_string()))?;
        let limit = q.limit.unwrap_or(ASSET_PAGE_DEFAULT);
        if !(1..=ASSET_PAGE_MAX).contains(&limit) {
            return Err(QueryError::Invalid(format!(
                "limit must be 1..={ASSET_PAGE_MAX}"
            )));
        }
        let after = match q.cursor.as_deref() {
            Some(c) => {
                let c: AssetCursor = cursor::decode(c)?;
                if c.s != q.sort {
                    return Err(QueryError::Invalid("cursor does not match sort".into()));
                }
                Some(c)
            }
            None => None,
        };
        let (expr, desc) = sort_key(q.sort);
        self.with(|conn| {
            let filter = request_filter(conn, &q.filter)?;
            let total: i64 = conn
                .prepare_cached(&format!(
                    "SELECT COUNT(*) FROM assets a WHERE {}",
                    filter.scan_sql()
                ))?
                .query_row(params_from_iter(filter.params.iter()), |r| r.get(0))?;

            let mut sql = format!(
                "SELECT {SUMMARY_COLUMNS} FROM assets a WHERE {}",
                filter.sql()
            );
            let mut params = filter.params.clone();
            if let Some(c) = after {
                let (cmp, range) = if desc { ("<", "<=") } else { (">", ">=") };
                // 前一个条件给出索引范围，后一个精确定位到上一页最后一行之后
                sql.push_str(&format!(
                    " AND {expr} {range} ? AND ({expr} {cmp} ? OR ({expr} = ? AND a.asset_id > ?))"
                ));
                let key = Value::from(c.k);
                params.extend([key.clone(), key.clone(), key, Value::Text(c.id)]);
            }
            let dir = if desc { "DESC" } else { "ASC" };
            sql.push_str(&format!(" ORDER BY {expr} {dir}, a.asset_id ASC LIMIT ?"));
            params.push(Value::Integer(i64::from(limit) + 1));

            let mut st = conn.prepare_cached(&sql)?;
            let mut items = st
                .query_map(params_from_iter(params.iter()), summary_from_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let next_cursor = if items.len() > limit as usize {
                items.truncate(limit as usize);
                let last = items.last().expect("non-empty page");
                Some(cursor::encode(&AssetCursor {
                    s: q.sort,
                    k: key_of(q.sort, last),
                    id: last.asset_id.to_string(),
                }))
            } else {
                None
            };
            Ok(AssetPage {
                items,
                next_cursor,
                total: total as u64,
            })
        })
    }

    /// 展开 `Selection.filter`：满足筛选条件的全部资源，排除 `except`。
    pub fn select_asset_ids(
        &self,
        filter: &AssetFilter,
        except: &[AssetId],
    ) -> QueryResult<Vec<AssetId>> {
        filter
            .validate()
            .map_err(|e| QueryError::Invalid(e.to_string()))?;
        let except: HashSet<&str> = except.iter().map(AssetId::as_str).collect();
        self.with(|conn| {
            let w = request_filter(conn, filter)?;
            let mut st = conn.prepare_cached(&format!(
                "SELECT a.asset_id FROM assets a WHERE {}",
                w.scan_sql()
            ))?;
            let mut rows = st.query(params_from_iter(w.params.iter()))?;
            let mut ids = Vec::new();
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                if !except.contains(id.as_str()) {
                    ids.push(AssetId::parse(&id).map_err(data_err)?);
                }
            }
            Ok(ids)
        })
    }

    /// 资源详情（含 trashed 的资源）。
    pub fn asset(&self, id: &AssetId) -> QueryResult<Option<AssetDetail>> {
        self.with(|conn| {
            let summary = conn
                .prepare_cached(&format!("SELECT {SUMMARY_COLUMNS} FROM assets a WHERE a.asset_id = ?1"))?
                .query_row([id.as_str()], summary_from_row)
                .optional()?;
            let Some(summary) = summary else { return Ok(None) };
            let sources = conn
                .prepare_cached(
                    "SELECT source_id, importer, original_name, original_path, site, url, author, fetched_at
                     FROM sources WHERE asset_id = ?1 ORDER BY fetched_at, source_id",
                )?
                .query_map([id.as_str()], |r| {
                    let sid: String = r.get(0)?;
                    let fetched: String = r.get(7)?;
                    Ok(SourceView {
                        source_id: SourceId::parse(&sid).map_err(conversion)?,
                        importer: r.get(1)?,
                        original_name: r.get(2)?,
                        original_path: r.get(3)?,
                        site: r.get(4)?,
                        url: r.get(5)?,
                        author: r.get(6)?,
                        fetched_at: parse_ts(&fetched)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let collections = conn
                .prepare_cached(
                    "SELECT c.collection_id, c.name FROM collection_members m
                     JOIN collections c ON c.collection_id = m.collection_id
                     WHERE m.asset_id = ?1 ORDER BY c.name, c.collection_id",
                )?
                .query_map([id.as_str()], |r| {
                    let cid: String = r.get(0)?;
                    Ok(CollectionRef { collection_id: CollectionId::parse(&cid).map_err(conversion)?, name: r.get(1)? })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(Some(AssetDetail { summary, sources, collections }))
        })
    }

    /// 资源的媒体格式（不存在时为 None），供媒体接口使用。
    pub fn asset_media(&self, id: &AssetId) -> QueryResult<Option<MediaType>> {
        self.with(|conn| {
            let mime: Option<String> = conn
                .prepare_cached("SELECT mime FROM assets WHERE asset_id = ?1")?
                .query_row([id.as_str()], |r| r.get(0))
                .optional()?;
            mime.map(|m| MediaType::from_mime(&m).ok_or_else(|| data_err(format!("mime {m}"))))
                .transpose()
        })
    }
}
