//! 远程提供方（LLM 与区域）的配置：`llm_providers`（启用的模型存为 JSON 数组）与 `region_providers`。

use descrit_app::{
    LlmModelRecord, LlmProviderRecord, RegionProviderRecord, StoreError, StoreResult,
};
use descrit_domain::{JsonMode, LlmProtocol, Timestamp};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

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

fn u32_of(r: &Row<'_>, i: usize) -> rusqlite::Result<u32> {
    let v: i64 = r.get(i)?;
    u32::try_from(v).map_err(|_| conversion(format!("out of range: {v}")))
}

/// `models_json` 的一项（存储格式，与 app 的记录分开，字段改名不影响已有数据）。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredModel {
    key: String,
    model: String,
    json_mode: JsonMode,
    max_output_tokens: u32,
    max_image_edge: u32,
    revision: Option<String>,
}

fn models_json(models: &[LlmModelRecord]) -> String {
    let stored: Vec<StoredModel> = models
        .iter()
        .map(|m| StoredModel {
            key: m.key.clone(),
            model: m.model.clone(),
            json_mode: m.json_mode,
            max_output_tokens: m.max_output_tokens,
            max_image_edge: m.max_image_edge,
            revision: m.revision.clone(),
        })
        .collect();
    serde_json::to_string(&stored).expect("models serialize")
}

fn parse_models(json: &str) -> rusqlite::Result<Vec<LlmModelRecord>> {
    let stored: Vec<StoredModel> = serde_json::from_str(json).map_err(conversion)?;
    let mut models: Vec<LlmModelRecord> = stored
        .into_iter()
        .map(|m| LlmModelRecord {
            key: m.key,
            model: m.model,
            json_mode: m.json_mode,
            max_output_tokens: m.max_output_tokens,
            max_image_edge: m.max_image_edge,
            revision: m.revision,
        })
        .collect();
    models.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(models)
}

const LLM_COLUMNS: &str = "name, protocol, base_url, credential, concurrency, timeout_seconds, \
                           models_json, created_at, updated_at";

fn llm_from_row(r: &Row<'_>) -> rusqlite::Result<LlmProviderRecord> {
    let protocol: String = r.get(1)?;
    Ok(LlmProviderRecord {
        name: r.get(0)?,
        protocol: LlmProtocol::parse(&protocol)
            .ok_or_else(|| conversion(format!("unknown protocol {protocol}")))?,
        base_url: r.get(2)?,
        credential: r.get(3)?,
        concurrency: u32_of(r, 4)?,
        timeout_seconds: u32_of(r, 5)?,
        models: parse_models(&r.get::<_, String>(6)?)?,
        created_at: parse_ts(&r.get::<_, String>(7)?)?,
        updated_at: parse_ts(&r.get::<_, String>(8)?)?,
    })
}

pub fn llm_providers(conn: &Connection) -> StoreResult<Vec<LlmProviderRecord>> {
    let mut stmt = conn
        .prepare_cached(&format!(
            "SELECT {LLM_COLUMNS} FROM llm_providers ORDER BY name"
        ))
        .map_err(db)?;
    let rows = stmt
        .query_map([], llm_from_row)
        .map_err(db)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db)?;
    Ok(rows)
}

pub fn llm_provider(conn: &Connection, name: &str) -> StoreResult<Option<LlmProviderRecord>> {
    conn.query_row(
        &format!("SELECT {LLM_COLUMNS} FROM llm_providers WHERE name = ?1"),
        [name],
        llm_from_row,
    )
    .optional()
    .map_err(db)
}

pub fn put_llm_provider(conn: &Connection, p: &LlmProviderRecord) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO llm_providers (name, protocol, base_url, credential, concurrency, timeout_seconds,
                                    models_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(name) DO UPDATE SET
           protocol = excluded.protocol, base_url = excluded.base_url,
           credential = excluded.credential, concurrency = excluded.concurrency,
           timeout_seconds = excluded.timeout_seconds, models_json = excluded.models_json,
           created_at = excluded.created_at, updated_at = excluded.updated_at",
        params![
            p.name,
            p.protocol.as_str(),
            p.base_url,
            p.credential,
            p.concurrency,
            p.timeout_seconds,
            models_json(&p.models),
            p.created_at.to_rfc3339(),
            p.updated_at.to_rfc3339(),
        ],
    )
    .map_err(db)?;
    Ok(())
}

pub fn delete_llm_provider(conn: &Connection, name: &str) -> StoreResult<bool> {
    let n = conn
        .execute("DELETE FROM llm_providers WHERE name = ?1", [name])
        .map_err(db)?;
    Ok(n > 0)
}

const REGION_COLUMNS: &str = "name, base_url, credential, concurrency, timeout_seconds, max_image_edge, created_at, updated_at";

fn region_from_row(r: &Row<'_>) -> rusqlite::Result<RegionProviderRecord> {
    Ok(RegionProviderRecord {
        name: r.get(0)?,
        base_url: r.get(1)?,
        credential: r.get(2)?,
        concurrency: u32_of(r, 3)?,
        timeout_seconds: u32_of(r, 4)?,
        max_image_edge: u32_of(r, 5)?,
        created_at: parse_ts(&r.get::<_, String>(6)?)?,
        updated_at: parse_ts(&r.get::<_, String>(7)?)?,
    })
}

pub fn region_providers(conn: &Connection) -> StoreResult<Vec<RegionProviderRecord>> {
    let mut stmt = conn
        .prepare_cached(&format!(
            "SELECT {REGION_COLUMNS} FROM region_providers ORDER BY name"
        ))
        .map_err(db)?;
    let rows = stmt
        .query_map([], region_from_row)
        .map_err(db)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db)?;
    Ok(rows)
}

pub fn region_provider(conn: &Connection, name: &str) -> StoreResult<Option<RegionProviderRecord>> {
    conn.query_row(
        &format!("SELECT {REGION_COLUMNS} FROM region_providers WHERE name = ?1"),
        [name],
        region_from_row,
    )
    .optional()
    .map_err(db)
}

pub fn put_region_provider(conn: &Connection, p: &RegionProviderRecord) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO region_providers (name, base_url, credential, concurrency, timeout_seconds,
                                       max_image_edge, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(name) DO UPDATE SET
           base_url = excluded.base_url, credential = excluded.credential,
           concurrency = excluded.concurrency, timeout_seconds = excluded.timeout_seconds,
           max_image_edge = excluded.max_image_edge, created_at = excluded.created_at,
           updated_at = excluded.updated_at",
        params![
            p.name,
            p.base_url,
            p.credential,
            p.concurrency,
            p.timeout_seconds,
            p.max_image_edge,
            p.created_at.to_rfc3339(),
            p.updated_at.to_rfc3339(),
        ],
    )
    .map_err(db)?;
    Ok(())
}

pub fn delete_region_provider(conn: &Connection, name: &str) -> StoreResult<bool> {
    let n = conn
        .execute("DELETE FROM region_providers WHERE name = ?1", [name])
        .map_err(db)?;
    Ok(n > 0)
}

#[cfg(test)]
mod tests {
    use descrit_app::Store;

    use super::*;
    use crate::SqliteStore;

    fn t(ms: i64) -> Timestamp {
        Timestamp::from_unix_millis(1_795_581_060_000 + ms)
    }

    fn llm(name: &str) -> LlmProviderRecord {
        LlmProviderRecord {
            name: name.into(),
            protocol: LlmProtocol::OpenAi,
            base_url: "http://127.0.0.1:8000/v1".into(),
            credential: Some("openai".into()),
            concurrency: 4,
            timeout_seconds: 90,
            models: vec![
                LlmModelRecord {
                    key: "a".into(),
                    model: "Qwen/Qwen2.5-VL-7B-Instruct".into(),
                    json_mode: JsonMode::JsonObject,
                    max_output_tokens: 2048,
                    max_image_edge: 1024,
                    revision: Some("2025-01".into()),
                },
                LlmModelRecord {
                    key: "b".into(),
                    model: "gpt-4o".into(),
                    json_mode: JsonMode::None,
                    max_output_tokens: 4096,
                    max_image_edge: 1568,
                    revision: None,
                },
            ],
            created_at: t(0),
            updated_at: t(5),
        }
    }

    #[test]
    fn providers_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let s = SqliteStore::open(&dir.path().join("t.sqlite")).unwrap();
        let region = RegionProviderRecord {
            name: "la".into(),
            base_url: "https://region.example/api".into(),
            credential: None,
            concurrency: 2,
            timeout_seconds: 60,
            max_image_edge: 1280,
            created_at: t(1),
            updated_at: t(1),
        };
        let mut tx = s.begin().unwrap();
        tx.put_llm_provider(&llm("z")).unwrap();
        tx.put_llm_provider(&llm("a")).unwrap();
        tx.put_region_provider(&region).unwrap();
        tx.commit().unwrap();

        let mut tx = s.begin().unwrap();
        let all = tx.llm_providers().unwrap();
        assert_eq!(
            all.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["a", "z"]
        );
        assert_eq!(tx.llm_provider("a").unwrap(), Some(llm("a")));
        assert_eq!(tx.llm_provider("missing").unwrap(), None);
        assert_eq!(tx.region_provider("la").unwrap(), Some(region.clone()));

        // 整体替换
        let mut changed = llm("a");
        changed.protocol = LlmProtocol::Anthropic;
        changed.credential = None;
        changed.models.truncate(1);
        changed.models[0].json_mode = JsonMode::JsonSchema;
        changed.updated_at = t(10);
        tx.put_llm_provider(&changed).unwrap();
        let mut r2 = region.clone();
        r2.max_image_edge = 2048;
        r2.credential = Some("k".into());
        tx.put_region_provider(&r2).unwrap();
        tx.commit().unwrap();

        let mut tx = s.begin().unwrap();
        assert_eq!(tx.llm_provider("a").unwrap(), Some(changed));
        assert_eq!(tx.region_providers().unwrap(), vec![r2]);
        assert!(tx.delete_llm_provider("z").unwrap());
        assert!(!tx.delete_llm_provider("z").unwrap());
        assert!(tx.delete_region_provider("la").unwrap());
        assert!(!tx.delete_region_provider("la").unwrap());
        tx.commit().unwrap();
        let mut tx = s.begin().unwrap();
        assert_eq!(tx.llm_providers().unwrap().len(), 1);
        assert!(tx.region_providers().unwrap().is_empty());
    }
}
