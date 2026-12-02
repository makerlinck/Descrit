//! 提示词预设：`prompt_presets`（只有用户预设）与 `prompt_versions`（不可变的版本）。

use descrit_app::{StoreError, StoreResult};
use descrit_domain::prompt::{PromptPreset, PromptPurpose, PromptVersion};
use descrit_domain::{Timestamp, UserPresetId};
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

fn preset_row(r: &Row<'_>) -> rusqlite::Result<PromptPreset> {
    let id: String = r.get(0)?;
    let purpose: String = r.get(1)?;
    Ok(PromptPreset {
        id: UserPresetId::parse(&id).map_err(conversion)?,
        purpose: PromptPurpose::parse(&purpose)
            .ok_or_else(|| conversion(format!("unknown prompt purpose {purpose}")))?,
        name: r.get(2)?,
        created_at: parse_ts(&r.get::<_, String>(3)?)?,
        updated_at: parse_ts(&r.get::<_, String>(4)?)?,
    })
}

fn version_row(r: &Row<'_>) -> rusqlite::Result<PromptVersion> {
    let n: i64 = r.get(0)?;
    Ok(PromptVersion {
        version: u32::try_from(n).map_err(|_| conversion(format!("version out of range: {n}")))?,
        body: r.get(1)?,
        sha256: r.get(2)?,
        created_at: Some(parse_ts(&r.get::<_, String>(3)?)?),
    })
}

const PRESET_COLUMNS: &str = "id, purpose, name, created_at, updated_at";

pub(crate) fn presets(
    conn: &Connection,
    purpose: Option<PromptPurpose>,
) -> StoreResult<Vec<PromptPreset>> {
    let mut st = conn
        .prepare_cached(&format!(
            "SELECT {PRESET_COLUMNS} FROM prompt_presets
              WHERE ?1 IS NULL OR purpose = ?1 ORDER BY purpose, name"
        ))
        .map_err(db)?;
    let rows = st
        .query_map([purpose.map(PromptPurpose::as_str)], preset_row)
        .map_err(db)?;
    let mut out = rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db)?;
    // 用途按固定的顺序（不是字母序）
    out.sort_by_key(|p| PromptPurpose::ALL.iter().position(|x| *x == p.purpose));
    Ok(out)
}

pub(crate) fn preset(conn: &Connection, id: UserPresetId) -> StoreResult<Option<PromptPreset>> {
    conn.prepare_cached(&format!(
        "SELECT {PRESET_COLUMNS} FROM prompt_presets WHERE id = ?1"
    ))
    .and_then(|mut st| st.query_row([id.to_string()], preset_row).optional())
    .map_err(db)
}

pub(crate) fn put_preset(conn: &Connection, p: &PromptPreset) -> StoreResult<()> {
    conn.prepare_cached(
        "INSERT INTO prompt_presets (id, purpose, name, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (id) DO UPDATE SET name = excluded.name, updated_at = excluded.updated_at",
    )
    .and_then(|mut st| {
        st.execute(params![
            p.id.to_string(),
            p.purpose.as_str(),
            p.name,
            p.created_at.to_rfc3339(),
            p.updated_at.to_rfc3339(),
        ])
    })
    .map_err(db)?;
    Ok(())
}

pub(crate) fn delete_preset(conn: &Connection, id: UserPresetId) -> StoreResult<bool> {
    let id = id.to_string();
    conn.prepare_cached("DELETE FROM prompt_versions WHERE preset_id = ?1")
        .and_then(|mut st| st.execute([&id]))
        .map_err(db)?;
    let n = conn
        .prepare_cached("DELETE FROM prompt_presets WHERE id = ?1")
        .and_then(|mut st| st.execute([&id]))
        .map_err(db)?;
    Ok(n > 0)
}

/// 版本按版本号降序；`limit` 为至多的数量。
pub(crate) fn versions(
    conn: &Connection,
    id: UserPresetId,
    limit: Option<u32>,
) -> StoreResult<Vec<PromptVersion>> {
    let mut st = conn
        .prepare_cached(
            "SELECT n, body, body_sha256, created_at FROM prompt_versions
              WHERE preset_id = ?1 ORDER BY n DESC LIMIT ?2",
        )
        .map_err(db)?;
    let limit = limit.map_or(-1, i64::from);
    let rows = st
        .query_map(params![id.to_string(), limit], version_row)
        .map_err(db)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db)
}

pub(crate) fn version(
    conn: &Connection,
    id: UserPresetId,
    n: u32,
) -> StoreResult<Option<PromptVersion>> {
    conn.prepare_cached(
        "SELECT n, body, body_sha256, created_at FROM prompt_versions
          WHERE preset_id = ?1 AND n = ?2",
    )
    .and_then(|mut st| {
        st.query_row(params![id.to_string(), n], version_row)
            .optional()
    })
    .map_err(db)
}

pub(crate) fn insert_version(
    conn: &Connection,
    id: UserPresetId,
    v: &PromptVersion,
) -> StoreResult<()> {
    let created_at = v
        .created_at
        .ok_or_else(|| StoreError("a stored prompt version needs created_at".into()))?;
    conn.prepare_cached(
        "INSERT INTO prompt_versions (preset_id, n, body, body_sha256, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .and_then(|mut st| {
        st.execute(params![
            id.to_string(),
            v.version,
            v.body,
            v.sha256,
            created_at.to_rfc3339(),
        ])
    })
    .map_err(db)?;
    Ok(())
}
