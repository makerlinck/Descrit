//! SQLite 仓储（M2b）：实体与固有属性。由 `SqliteTx` 的同名方法调用。
//!
//! 约束由 schema 保证：`UNIQUE (kind, name)`、`terms.entity_id` 与 `entity_intrinsics` 的外键（删除仍被引用的
//! 实体失败）。

use descrit_app::{EntityRecord, StoreError, StoreResult};
use descrit_domain::{EntityId, EntityKind, TermId, Timestamp};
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

const COLUMNS: &str = "entity_id, kind, name, note, created_at, updated_at";

fn entity_from_row(r: &Row<'_>) -> rusqlite::Result<EntityRecord> {
    let id: String = r.get(0)?;
    let kind: String = r.get(1)?;
    let ts = |i: usize| -> rusqlite::Result<Timestamp> {
        let s: String = r.get(i)?;
        Timestamp::parse(&s).map_err(conversion)
    };
    Ok(EntityRecord {
        id: EntityId::parse(&id).map_err(conversion)?,
        kind: EntityKind::parse(&kind).ok_or_else(|| conversion(format!("entity kind {kind}")))?,
        name: r.get(2)?,
        note: r.get(3)?,
        created_at: ts(4)?,
        updated_at: ts(5)?,
    })
}

pub fn entity(conn: &Connection, id: EntityId) -> StoreResult<Option<EntityRecord>> {
    conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM entities WHERE entity_id = ?1"
    ))
    .and_then(|mut st| st.query_row([id.to_string()], entity_from_row).optional())
    .map_err(db)
}

pub fn entity_named(
    conn: &Connection,
    kind: EntityKind,
    name: &str,
) -> StoreResult<Option<EntityRecord>> {
    conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM entities WHERE kind = ?1 AND name = ?2"
    ))
    .and_then(|mut st| {
        st.query_row(params![kind.as_str(), name], entity_from_row)
            .optional()
    })
    .map_err(db)
}

pub fn insert_entity(conn: &Connection, e: &EntityRecord) -> StoreResult<()> {
    conn.prepare_cached(&format!(
        "INSERT INTO entities ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
    ))
    .and_then(|mut st| {
        st.execute(params![
            e.id.to_string(),
            e.kind.as_str(),
            e.name,
            e.note,
            e.created_at.to_rfc3339(),
            e.updated_at.to_rfc3339()
        ])
    })
    .map_err(db)?;
    Ok(())
}

pub fn update_entity(conn: &Connection, e: &EntityRecord) -> StoreResult<()> {
    conn.prepare_cached(
        "UPDATE entities SET name = ?2, note = ?3, updated_at = ?4 WHERE entity_id = ?1",
    )
    .and_then(|mut st| {
        st.execute(params![
            e.id.to_string(),
            e.name,
            e.note,
            e.updated_at.to_rfc3339()
        ])
    })
    .map_err(db)?;
    Ok(())
}

pub fn delete_entity(conn: &Connection, id: EntityId) -> StoreResult<()> {
    conn.prepare_cached("DELETE FROM entities WHERE entity_id = ?1")
        .and_then(|mut st| st.execute([id.to_string()]))
        .map_err(db)?;
    Ok(())
}

fn term_ids(conn: &Connection, sql: &str, id: EntityId) -> StoreResult<Vec<TermId>> {
    conn.prepare_cached(sql)
        .and_then(|mut st| {
            st.query_map([id.to_string()], |r| r.get(0).map(TermId))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(db)
}

pub fn entity_terms(conn: &Connection, id: EntityId) -> StoreResult<Vec<TermId>> {
    term_ids(
        conn,
        "SELECT term_id FROM terms WHERE entity_id = ?1 ORDER BY term_id",
        id,
    )
}

pub fn set_term_entity(
    conn: &Connection,
    term: TermId,
    entity: Option<EntityId>,
) -> StoreResult<()> {
    conn.prepare_cached("UPDATE terms SET entity_id = ?2 WHERE term_id = ?1")
        .and_then(|mut st| st.execute(params![term.0, entity.map(|e| e.to_string())]))
        .map_err(db)?;
    Ok(())
}

pub fn entity_intrinsics(conn: &Connection, id: EntityId) -> StoreResult<Vec<TermId>> {
    term_ids(
        conn,
        "SELECT term_id FROM entity_intrinsics WHERE entity_id = ?1 ORDER BY term_id",
        id,
    )
}

pub fn set_entity_intrinsics(conn: &Connection, id: EntityId, terms: &[TermId]) -> StoreResult<()> {
    let key = id.to_string();
    conn.prepare_cached("DELETE FROM entity_intrinsics WHERE entity_id = ?1")
        .and_then(|mut st| st.execute([&key]))
        .map_err(db)?;
    let mut st = conn
        .prepare_cached("INSERT INTO entity_intrinsics (entity_id, term_id) VALUES (?1, ?2)")
        .map_err(db)?;
    for t in terms {
        st.execute(params![key, t.0]).map_err(db)?;
    }
    Ok(())
}
