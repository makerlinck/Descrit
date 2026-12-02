//! 调用记录：`annotation_calls`，每个资源每步一行；`summary` 为未压缩的摘要（JSON，列表接口只读它），`body` 为
//! deflate 压缩的完整记录（JSON）。压缩在写事务之外完成（[`encode`]）。
//!
//! 替换别的任务项的记录时，在 `annotation_call_replacements` 中记下被替换的（任务、任务项、步骤）与替换它的
//! 任务，之前指向被替换的记录所属任务的条目一并改为指向新的任务（不追链）；任务项再次写入这一步时它的条目
//! 删除（记录又是它的了）。

use std::io::{Read, Write};

use descrit_app::{EncodedCall, StoreError, StoreResult};
use descrit_domain::{CallId, CallRecord, MAX_STORED_CALL_BYTES};
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use rusqlite::{Connection, OptionalExtension, params};

fn db(e: rusqlite::Error) -> StoreError {
    StoreError(e.to_string())
}

/// 记录的 JSON，deflate 压缩。
pub(crate) fn compress(record: &CallRecord) -> StoreResult<Vec<u8>> {
    let json = serde_json::to_vec(record).map_err(|e| StoreError(e.to_string()))?;
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&json)
        .and_then(|()| enc.finish())
        .map_err(|e| StoreError(format!("cannot compress a call record: {e}")))
}

/// 解压并解析；解压后超过 [`MAX_STORED_CALL_BYTES`] 的视为损坏。
pub(crate) fn decompress(body: &[u8]) -> StoreResult<CallRecord> {
    let mut json = Vec::new();
    DeflateDecoder::new(body)
        .take(MAX_STORED_CALL_BYTES + 1)
        .read_to_end(&mut json)
        .map_err(|e| StoreError(format!("cannot decompress a call record: {e}")))?;
    if json.len() as u64 > MAX_STORED_CALL_BYTES {
        return Err(StoreError(format!(
            "a call record inflates to more than {MAX_STORED_CALL_BYTES} bytes"
        )));
    }
    serde_json::from_slice(&json).map_err(|e| StoreError(format!("invalid call record: {e}")))
}

/// 保存的形式：摘要与压缩的完整记录（不访问数据库）。
pub(crate) fn encode(record: &CallRecord) -> StoreResult<EncodedCall> {
    Ok(EncodedCall {
        summary: record.summary(),
        body: compress(record)?,
    })
}

pub(crate) fn put(conn: &Connection, call: &EncodedCall) -> StoreResult<()> {
    let s = &call.summary;
    let (asset, step, job) = (s.asset_id.as_str(), s.step.as_str(), s.job_id.to_string());
    // 资源行已不存在（被清除）时不写
    let exists: bool = conn
        .prepare_cached("SELECT EXISTS (SELECT 1 FROM assets WHERE asset_id = ?1)")
        .and_then(|mut st| st.query_row([asset], |r| r.get(0)))
        .map_err(db)?;
    if !exists {
        return Ok(());
    }
    let old: Option<(String, String)> = conn
        .prepare_cached(
            "SELECT job_id, item_key FROM annotation_calls WHERE asset_id = ?1 AND step = ?2",
        )
        .and_then(|mut st| {
            st.query_row([asset, step], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
        })
        .map_err(db)?;
    execute(
        conn,
        "DELETE FROM annotation_call_replacements WHERE job_id = ?1 AND item_key = ?2 AND step = ?3",
        params![job, s.item_key, step],
    )?;
    if let Some((old_job, old_item)) = old
        && (old_job != job || old_item != s.item_key)
    {
        execute(
            conn,
            "UPDATE annotation_call_replacements SET replaced_by = ?1
              WHERE asset_id = ?2 AND step = ?3 AND replaced_by = ?4",
            params![job, asset, step, old_job],
        )?;
        execute(
            conn,
            "INSERT OR REPLACE INTO annotation_call_replacements
               (job_id, item_key, step, asset_id, replaced_by) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![old_job, old_item, step, asset, job],
        )?;
    }
    let summary = serde_json::to_string(s).map_err(|e| StoreError(e.to_string()))?;
    execute(
        conn,
        "INSERT OR REPLACE INTO annotation_calls
           (asset_id, step, call_id, job_id, item_key, provider, started_at, status, summary, body)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            asset,
            step,
            s.call_id.to_string(),
            job,
            s.item_key,
            s.provider,
            s.started_at.to_rfc3339(),
            s.outcome.as_str(),
            summary,
            call.body,
        ],
    )?;
    Ok(())
}

fn execute(conn: &Connection, sql: &str, values: &[&dyn rusqlite::ToSql]) -> StoreResult<()> {
    conn.prepare_cached(sql)
        .and_then(|mut st| st.execute(values))
        .map_err(db)?;
    Ok(())
}

pub(crate) fn get(conn: &Connection, id: CallId) -> StoreResult<Option<CallRecord>> {
    let body: Option<Vec<u8>> = conn
        .prepare_cached("SELECT body FROM annotation_calls WHERE call_id = ?1")
        .and_then(|mut st| st.query_row([id.to_string()], |r| r.get(0)).optional())
        .map_err(db)?;
    body.map(|b| decompress(&b)).transpose()
}

#[cfg(test)]
mod tests {
    use descrit_app::{Store, Tx};
    use descrit_domain::{
        Asset, AssetId, AssetOrigin, CallStep, CallSummary, JobId, MediaType, Timestamp,
    };

    use super::*;
    use crate::SqliteStore;

    /// 与内存实现同一组操作、同样的结果（名称唯一、版本主键与外键、记录的替换与随资源删除）。
    #[test]
    fn prompt_and_call_ports_match_the_memory_implementation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let store = SqliteStore::open(&path).unwrap();
        descrit_app::testing::prompt_call_port_conformance(&store as &dyn Store);
        let conn = Connection::open(&path).unwrap();
        let rows: i64 = conn
            .query_row("SELECT count(*) FROM annotation_calls", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0);
    }

    /// 记录以 deflate 压缩保存，读回与写入的相同；重复的回复体压缩后远小于原文。
    #[test]
    fn records_are_stored_compressed() {
        let asset = AssetId::parse(&"a".repeat(64)).unwrap();
        let mut record = descrit_app::testing::sample_call(
            1,
            &asset,
            CallStep::Description,
            JobId(ulid::Ulid(9)),
        );
        let body = "{\"choices\":[]} ".repeat(4096);
        record.attempts[0].response.body = Some(body.clone());
        let json = serde_json::to_vec(&record).unwrap();
        let packed = compress(&record).unwrap();
        assert!(
            packed.len() * 10 < json.len(),
            "{} / {}",
            packed.len(),
            json.len()
        );
        assert_eq!(decompress(&packed).unwrap(), record);
        assert!(decompress(b"not deflate").is_err());
    }

    fn write_call(tx: &mut dyn Tx, n: u128, asset: &AssetId, step: CallStep, job: JobId) {
        let record = descrit_app::testing::sample_call(n, asset, step, job);
        tx.put_annotation_call(&encode(&record).unwrap()).unwrap();
    }

    /// (被替换的任务, 步骤, 替换它的任务)，按前两项排序。
    fn replacements(path: &std::path::Path) -> Vec<(String, String, String)> {
        let conn = Connection::open(path).unwrap();
        let mut st = conn
            .prepare(
                "SELECT job_id, step, replaced_by FROM annotation_call_replacements
                  ORDER BY job_id, step",
            )
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    /// 替换按写入的顺序追踪（与任务的创建时间无关）：之前指向被替换任务的条目改为最新的；任务项再次写入这一步时
    /// 它的条目删除；资源被清除时一并删除。摘要单独保存，与记录的摘要相同。
    #[test]
    fn replacements_follow_the_write_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let store = SqliteStore::open(&path).unwrap();
        let asset = Asset {
            id: AssetId::parse(&"d".repeat(64)).unwrap(),
            media: MediaType::Png,
            byte_size: 1,
            width: 1,
            height: 1,
            origin: AssetOrigin::Imported,
            title: "d".into(),
            imported_at: Timestamp::from_unix_millis(0),
        };
        let a = &asset.id;
        let (older, newer, third) = (
            JobId(ulid::Ulid(20)),
            JobId(ulid::Ulid(30)),
            JobId(ulid::Ulid(40)),
        );
        let row =
            |job: JobId, by: JobId| (job.to_string(), "description".to_string(), by.to_string());
        let step = |f: &dyn Fn(&mut dyn Tx)| {
            let mut tx = store.begin().unwrap();
            f(tx.as_mut());
            tx.commit().unwrap();
        };
        step(&|tx| {
            tx.insert_asset(&asset).unwrap();
            write_call(tx, 1, a, CallStep::Description, newer);
        });
        assert!(replacements(&path).is_empty());
        // 较早的任务重试之后覆盖较新的任务的记录
        step(&|tx| write_call(tx, 2, a, CallStep::Description, older));
        assert_eq!(replacements(&path), [row(newer, older)]);
        // 再被替换：指向 older 的条目改为最新的
        step(&|tx| {
            write_call(tx, 3, a, CallStep::Description, third);
            write_call(tx, 4, a, CallStep::Region, older);
        });
        assert_eq!(replacements(&path), [row(older, third), row(newer, third)]);
        // 较新的任务再次写入：它的条目删除，其余指向它
        step(&|tx| write_call(tx, 5, a, CallStep::Description, newer));
        assert_eq!(replacements(&path), [row(older, newer), row(third, newer)]);
        // 同一任务项再次写入：不算替换
        step(&|tx| write_call(tx, 6, a, CallStep::Description, newer));
        assert_eq!(replacements(&path).len(), 2);
        let conn = Connection::open(&path).unwrap();
        let summary: String = conn
            .query_row(
                "SELECT summary FROM annotation_calls WHERE step = 'description'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let expected = descrit_app::testing::sample_call(6, a, CallStep::Description, newer);
        assert_eq!(
            serde_json::from_str::<CallSummary>(&summary).unwrap(),
            expected.summary()
        );
        // 资源被清除：一并删除
        step(&|tx| tx.delete_asset(a).unwrap());
        assert!(replacements(&path).is_empty());
    }

    /// 解压后超过上限的视为损坏。
    #[test]
    fn oversized_bodies_are_rejected() {
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&vec![b' '; MAX_STORED_CALL_BYTES as usize + 1])
            .unwrap();
        let packed = enc.finish().unwrap();
        let e = decompress(&packed).unwrap_err();
        assert!(e.0.contains("more than"), "{e}");
    }
}
