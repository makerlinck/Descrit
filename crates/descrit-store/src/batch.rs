//! SQLite 仓储（M2b）：抽检批次与成员。由 `SqliteTx` 的同名方法调用。
//!
//! 批次的计数列由存储层维护：插入成员时由 [`insert_batch_members`] 按插入的行一次性加上，成员行的更新、基准的
//! `review_batch_id` 与资源状态的变化由 schema 中的触发器维护；调用方从不写入；
//! 资源所在的 open 批次由没有脱离的成员行与批次状态得出（[`OPEN_BATCH_OF`]）；「同一资源同时至多在一个 open 批次中」
//! 由 `batch_members_one_open` 触发器在加入时保证，成员行的组合由 CHECK 保证。资源被删除（清除）时它的成员行由
//! `assets_batch_members_delete` 触发器标记为脱离（`purged`），之后由 `batch_members_detached` 触发器保持不变。

use descrit_app::{
    BaselineState, BatchCounters, BatchMemberRecord, EntryCandidate, MemberSet, ReviewBatchRecord,
    StoreError, StoreResult,
};
use descrit_domain::{
    AssetId, AssetStatus, BatchId, BatchStatus, BatchVerdict, JobId, Promotion, ReviewState,
    Timestamp,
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

fn ts(s: String) -> rusqlite::Result<Timestamp> {
    Timestamp::parse(&s).map_err(conversion)
}

fn ts_opt(s: Option<String>) -> rusqlite::Result<Option<Timestamp>> {
    s.map(ts).transpose()
}

fn count(r: &Row<'_>, i: usize) -> rusqlite::Result<u64> {
    let n: i64 = r.get(i)?;
    u64::try_from(n).map_err(|_| conversion(format!("negative batch counter {n}")))
}

/// 资源（外层的 `b.asset_id`）作为成员所在的 open 批次：逐个 open 批次（通常只有几个，沿 `review_batches_status`）
/// 探查成员主键，代价与资源参加过多少批次无关。脱离的成员行（资源被清除过）不算。
pub const OPEN_BATCH_OF: &str =
    "(SELECT orb.batch_id FROM review_batches orb CROSS JOIN review_batch_members om
         ON om.batch_id = orb.batch_id AND om.asset_id = b.asset_id
      WHERE orb.status = 'open' AND om.purged = 0 LIMIT 1)";

const BATCH_COLUMNS: &str = "batch_id, title, sample_rate, sample_seed, pass_threshold, defect_threshold, status, \
     member_count, sampled_count, pending, pass, fixed, excluded, promoted, skipped, revoked_count, still_sampled, \
     defects, job_id, created_at, decided_at, closed_at, decided_excluded";

fn batch_from_row(r: &Row<'_>) -> rusqlite::Result<ReviewBatchRecord> {
    let id: String = r.get(0)?;
    let status: String = r.get(6)?;
    let job: Option<String> = r.get(18)?;
    Ok(ReviewBatchRecord {
        id: BatchId::parse(&id).map_err(conversion)?,
        title: r.get(1)?,
        sample_rate: r.get(2)?,
        sample_seed: r.get(3)?,
        pass_threshold: r.get(4)?,
        defect_threshold: r.get(5)?,
        status: BatchStatus::parse(&status)
            .ok_or_else(|| conversion(format!("batch status {status}")))?,
        counts: BatchCounters {
            members: count(r, 7)?,
            sampled: count(r, 8)?,
            pending: count(r, 9)?,
            pass: count(r, 10)?,
            fixed: count(r, 11)?,
            excluded: count(r, 12)?,
            promoted: count(r, 13)?,
            skipped: count(r, 14)?,
            revoked: count(r, 15)?,
            still_sampled: count(r, 16)?,
            defects: count(r, 17)?,
        },
        job_id: job
            .map(|j| JobId::parse(&j))
            .transpose()
            .map_err(conversion)?,
        created_at: ts(r.get(19)?)?,
        decided_at: ts_opt(r.get(20)?)?,
        closed_at: ts_opt(r.get(21)?)?,
        decided_excluded: r
            .get::<_, Option<i64>>(22)?
            .map(|n| u64::try_from(n).map_err(|_| conversion(format!("negative excluded {n}"))))
            .transpose()?,
    })
}

pub fn insert_review_batch(conn: &Connection, b: &ReviewBatchRecord) -> StoreResult<()> {
    conn.prepare_cached(
        "INSERT INTO review_batches (batch_id, title, sample_rate, sample_seed, pass_threshold, defect_threshold,
           status, job_id, created_at, decided_at, closed_at, decided_excluded)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
    )
    .and_then(|mut st| {
        st.execute(params![
            b.id.to_string(),
            b.title,
            b.sample_rate,
            b.sample_seed,
            b.pass_threshold,
            b.defect_threshold,
            b.status.as_str(),
            b.job_id.map(|j| j.to_string()),
            b.created_at.to_rfc3339(),
            b.decided_at.map(Timestamp::to_rfc3339),
            b.closed_at.map(Timestamp::to_rfc3339),
            b.decided_excluded.map(|n| n as i64),
        ])
    })
    .map_err(db)?;
    Ok(())
}

pub fn review_batch(conn: &Connection, id: BatchId) -> StoreResult<Option<ReviewBatchRecord>> {
    conn.prepare_cached(&format!(
        "SELECT {BATCH_COLUMNS} FROM review_batches WHERE batch_id = ?1"
    ))
    .and_then(|mut st| st.query_row([id.to_string()], batch_from_row).optional())
    .map_err(db)
}

pub fn update_review_batch(conn: &Connection, b: &ReviewBatchRecord) -> StoreResult<()> {
    let n = conn
        .prepare_cached(
            "UPDATE review_batches SET status = ?2, job_id = ?3, decided_at = ?4, closed_at = ?5,
               decided_excluded = ?6
             WHERE batch_id = ?1",
        )
        .and_then(|mut st| {
            st.execute(params![
                b.id.to_string(),
                b.status.as_str(),
                b.job_id.map(|j| j.to_string()),
                b.decided_at.map(Timestamp::to_rfc3339),
                b.closed_at.map(Timestamp::to_rfc3339),
                b.decided_excluded.map(|n| n as i64),
            ])
        })
        .map_err(db)?;
    if n != 1 {
        return Err(StoreError(format!("review batch {} does not exist", b.id)));
    }
    Ok(())
}

pub fn entry_candidates(conn: &Connection, ids: &[AssetId]) -> StoreResult<Vec<EntryCandidate>> {
    let mut st = conn
        .prepare_cached(
            &format!(
                "SELECT a.status, b.review_state, b.revision, b.content_hash, b.protected, {OPEN_BATCH_OF}
                 FROM assets a JOIN baselines b ON b.rid = a.rid WHERE a.asset_id = ?1"
            ),
        )
        .map_err(db)?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let row = st
            .query_row([id.as_str()], |r| {
                let status: String = r.get(0)?;
                let state: String = r.get(1)?;
                let open: Option<String> = r.get(5)?;
                Ok(EntryCandidate {
                    asset_id: id.clone(),
                    status: AssetStatus::parse(&status)
                        .ok_or_else(|| conversion(format!("asset status {status}")))?,
                    review_state: ReviewState::parse(&state)
                        .ok_or_else(|| conversion(format!("review state {state}")))?,
                    revision: r.get::<_, i64>(2)? as u64,
                    content_hash: r.get(3)?,
                    protected: r.get(4)?,
                    open_batch: open
                        .map(|b| BatchId::parse(&b))
                        .transpose()
                        .map_err(conversion)?,
                })
            })
            .optional()
            .map_err(db)?;
        out.extend(row);
    }
    Ok(out)
}

const MEMBER_COLUMNS: &str = "batch_id, asset_id, entry_revision, entry_hash, entry_protected, sampled, sample_rank, \
     verdict, verdict_revision, promotion, defect, purged";

fn member_from_row(r: &Row<'_>) -> rusqlite::Result<BatchMemberRecord> {
    let batch: String = r.get(0)?;
    let asset: String = r.get(1)?;
    let verdict: Option<String> = r.get(7)?;
    let promotion: Option<String> = r.get(9)?;
    Ok(BatchMemberRecord {
        batch: BatchId::parse(&batch).map_err(conversion)?,
        asset: AssetId::parse(&asset).map_err(conversion)?,
        entry_revision: r.get::<_, i64>(2)? as u64,
        entry_hash: r.get(3)?,
        entry_protected: r.get(4)?,
        sampled: r.get(5)?,
        sample_rank: r.get::<_, i64>(6)? as u64,
        verdict: verdict
            .map(|v| BatchVerdict::parse(&v).ok_or_else(|| conversion(format!("verdict {v}"))))
            .transpose()?,
        verdict_revision: r.get::<_, Option<i64>>(8)?.map(|v| v as u64),
        promotion: promotion
            .map(|p| Promotion::parse(&p).ok_or_else(|| conversion(format!("promotion {p}"))))
            .transpose()?,
        defect: r.get(10)?,
        detached: r.get(11)?,
    })
}

/// 一次调用要么全部写入、要么不写（保存点）：资源已在另一个 open 批次中、没有基准行、或成员是脱离的时，触发器中止
/// 插入。
pub fn insert_batch_members(conn: &Connection, members: &[BatchMemberRecord]) -> StoreResult<()> {
    conn.execute_batch("SAVEPOINT batch_members").map_err(db)?;
    match insert_members(conn, members) {
        Ok(()) => conn.execute_batch("RELEASE batch_members").map_err(db),
        Err(e) => {
            conn.execute_batch("ROLLBACK TO batch_members; RELEASE batch_members")
                .map_err(db)?;
            Err(e)
        }
    }
}

/// 一次插入的成员对一个批次计数的增量。
#[derive(Default)]
struct Delta {
    members: i64,
    sampled: i64,
    pending: i64,
    pass: i64,
    fixed: i64,
    excluded: i64,
    promoted: i64,
    skipped: i64,
    revoked: i64,
    defects: i64,
}

fn insert_members(conn: &Connection, members: &[BatchMemberRecord]) -> StoreResult<()> {
    let mut deltas: std::collections::BTreeMap<BatchId, Delta> = Default::default();
    let mut active = conn
        .prepare_cached("SELECT status = 'active' FROM assets WHERE asset_id = ?1")
        .map_err(db)?;
    for m in members {
        let d = deltas.entry(m.batch).or_default();
        d.members += 1;
        d.sampled += i64::from(m.sampled);
        match m.verdict {
            Some(BatchVerdict::Pending) => {
                d.pending += 1;
                let is_active: Option<bool> = active
                    .query_row([m.asset.as_str()], |r| r.get(0))
                    .optional()
                    .map_err(db)?;
                d.excluded += i64::from(is_active != Some(true));
            }
            Some(BatchVerdict::Pass) => d.pass += 1,
            Some(BatchVerdict::Fixed) => d.fixed += 1,
            None => {}
        }
        match m.promotion {
            Some(Promotion::Promoted) => d.promoted += 1,
            Some(Promotion::Revoked) => {
                d.promoted += 1;
                d.revoked += 1;
            }
            Some(Promotion::Skipped) => d.skipped += 1,
            None => {}
        }
        d.defects += i64::from(m.defect);
    }
    insert_rows(conn, members)?;
    let mut update = conn
        .prepare_cached(
            "UPDATE review_batches SET member_count = member_count + ?2, sampled_count = sampled_count + ?3,
               pending = pending + ?4, pass = pass + ?5, fixed = fixed + ?6, excluded = excluded + ?7,
               promoted = promoted + ?8, skipped = skipped + ?9, revoked_count = revoked_count + ?10,
               defects = defects + ?11
             WHERE batch_id = ?1",
        )
        .map_err(db)?;
    for (batch, d) in deltas {
        update
            .execute(params![
                batch.to_string(),
                d.members,
                d.sampled,
                d.pending,
                d.pass,
                d.fixed,
                d.excluded,
                d.promoted,
                d.skipped,
                d.revoked,
                d.defects,
            ])
            .map_err(db)?;
    }
    Ok(())
}

fn insert_rows(conn: &Connection, members: &[BatchMemberRecord]) -> StoreResult<()> {
    let mut insert = conn
        .prepare_cached(&format!(
            "INSERT INTO review_batch_members ({MEMBER_COLUMNS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"
        ))
        .map_err(db)?;
    for m in members {
        let batch = m.batch.to_string();
        insert
            .execute(params![
                batch,
                m.asset.as_str(),
                m.entry_revision as i64,
                m.entry_hash,
                m.entry_protected,
                m.sampled,
                m.sample_rank as i64,
                m.verdict.map(BatchVerdict::as_str),
                m.verdict_revision.map(|v| v as i64),
                m.promotion.map(Promotion::as_str),
                m.defect,
                m.detached,
            ])
            .map_err(db)?;
    }
    Ok(())
}

pub fn batch_member(
    conn: &Connection,
    batch: BatchId,
    asset: &AssetId,
) -> StoreResult<Option<BatchMemberRecord>> {
    conn.prepare_cached(&format!(
        "SELECT {MEMBER_COLUMNS} FROM review_batch_members WHERE batch_id = ?1 AND asset_id = ?2"
    ))
    .and_then(|mut st| {
        st.query_row(params![batch.to_string(), asset.as_str()], member_from_row)
            .optional()
    })
    .map_err(db)
}

pub fn update_batch_member(conn: &Connection, m: &BatchMemberRecord) -> StoreResult<()> {
    let n = conn
        .prepare_cached(
            "UPDATE review_batch_members SET entry_revision = ?3, entry_hash = ?4, verdict = ?5,
               verdict_revision = ?6, promotion = ?7, defect = ?8
             WHERE batch_id = ?1 AND asset_id = ?2",
        )
        .and_then(|mut st| {
            st.execute(params![
                m.batch.to_string(),
                m.asset.as_str(),
                m.entry_revision as i64,
                m.entry_hash,
                m.verdict.map(BatchVerdict::as_str),
                m.verdict_revision.map(|v| v as i64),
                m.promotion.map(Promotion::as_str),
                m.defect,
            ])
        })
        .map_err(db)?;
    if n != 1 {
        return Err(StoreError(format!(
            "batch member ({}, {}) does not exist",
            m.batch, m.asset
        )));
    }
    Ok(())
}

pub fn pending_memberships(conn: &Connection, asset: &AssetId) -> StoreResult<Vec<BatchId>> {
    conn.prepare_cached(
        "SELECT m.batch_id FROM review_batch_members m
           JOIN review_batches rb ON rb.batch_id = m.batch_id
          WHERE m.asset_id = ?1 AND m.verdict = 'pending' AND m.purged = 0 AND rb.decided_at IS NULL
          ORDER BY m.batch_id",
    )
    .and_then(|mut st| {
        st.query_map([asset.as_str()], |r| {
            let id: String = r.get(0)?;
            BatchId::parse(&id).map_err(conversion)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
    })
    .map_err(db)
}

pub fn batch_task_members(
    conn: &Connection,
    batch: BatchId,
    set: MemberSet,
) -> StoreResult<Vec<(AssetId, String)>> {
    // 未抽中的成员沿 (batch_id, sampled, verdict, asset_id) 索引按 asset_id 有序读出；升级过的成员按主键。脱离的
    // 成员同样是任务项（升级时记为 skipped），标题为空（与资源不存在时相同，不取再导入的资源的标题）
    let sql = match set {
        MemberSet::Unpromoted => {
            "SELECT m.asset_id, COALESCE(a.title, '') FROM review_batch_members m
               LEFT JOIN assets a ON a.asset_id = m.asset_id AND m.purged = 0
              WHERE m.batch_id = ?1 AND m.sampled = 0 AND m.verdict IS NULL AND m.promotion IS NULL
              ORDER BY m.asset_id"
        }
        MemberSet::Promoted => {
            "SELECT m.asset_id, COALESCE(a.title, '') FROM review_batch_members m
               LEFT JOIN assets a ON a.asset_id = m.asset_id AND m.purged = 0
              WHERE m.batch_id = ?1 AND m.promotion = 'promoted'
              ORDER BY m.asset_id"
        }
    };
    conn.prepare(sql)
        .and_then(|mut st| {
            st.query_map([batch.to_string()], |r| {
                let id: String = r.get(0)?;
                Ok((AssetId::parse(&id).map_err(conversion)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(db)
}

pub fn set_baseline_state(conn: &Connection, s: &BaselineState) -> StoreResult<()> {
    let n = conn
        .prepare_cached(
            "UPDATE baselines SET revision = ?2, review_state = ?3, protected = ?4, review_batch_id = ?5,
               updated_at = ?6
             WHERE asset_id = ?1",
        )
        .and_then(|mut st| {
            st.execute(params![
                s.asset_id.as_str(),
                s.revision as i64,
                s.review_state.as_str(),
                s.protected,
                s.review_batch.map(|b| b.to_string()),
                s.updated_at.to_rfc3339(),
            ])
        })
        .map_err(db)?;
    if n != 1 {
        return Err(StoreError(format!(
            "baseline of {} does not exist",
            s.asset_id
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use descrit_app::Store;

    use crate::SqliteStore;

    /// 端口一致性（与内存实现相同的一组操作）；之后重新打开，启动检查核对触发器维护的计数。
    #[test]
    fn batch_port_conformance_on_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(crate::DB_FILE);
        let store = SqliteStore::open(&path).unwrap();
        descrit_app::testing::batch_port_conformance(&store as &dyn Store);
        drop(store);
        SqliteStore::open(&path).expect("startup checks pass after the conformance run");
    }
}

#[cfg(test)]
mod scale {
    use std::time::{Duration, Instant};

    use descrit_app::{BatchMemberRecord, ReviewBatchRecord, Store};
    use descrit_domain::{AssetId, BatchId, BatchStatus, BatchVerdict, Timestamp};

    use crate::SqliteStore;

    /// 15 万资源、已有 30 万个历史成员行的库中，插入 1 万个成员（一个事务）的耗时。
    #[test]
    #[ignore = "性能测量：cargo test --release -p descrit-store batch_member_insert_at_scale -- --ignored --nocapture"]
    fn batch_member_insert_at_scale() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(crate::DB_FILE);
        let store = SqliteStore::open(&path).unwrap();
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "BEGIN;
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 150000)
                 INSERT INTO assets (asset_id, kind, mime, byte_size, width, height, origin, imported_at)
                   SELECT lower(hex(randomblob(32))), 'image', 'image/png', 1, 1, 1, 'imported',
                          '2026-01-01T00:00:00.000Z' FROM n;
                 INSERT INTO blobs VALUES ('h', '{}');
                 INSERT INTO baselines (rid, asset_id, revision, review_state, content_hash, tags_preview, nl)
                   SELECT rid, asset_id, 1, 'draft', 'h', '[\"a\",\"b\",\"c\",\"d\",\"e\",\"f\",\"g\",\"h\"]',
                          'A synthetic description of the image.' FROM assets;
                 COMMIT;",
            )
            .unwrap();
        }
        let ids: Vec<AssetId> = {
            let conn = rusqlite::Connection::open(&path).unwrap();
            let mut st = conn
                .prepare("SELECT asset_id FROM assets ORDER BY random() LIMIT 10000")
                .unwrap();
            st.query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .map(|s| AssetId::parse(&s.unwrap()).unwrap())
                .collect()
        };
        let t = Timestamp::from_unix_millis;
        let run = |n: u128| -> Duration {
            let mut members: Vec<BatchMemberRecord> = ids
                .iter()
                .enumerate()
                .map(|(rank, a)| BatchMemberRecord {
                    batch: BatchId(ulid::Ulid(n)),
                    asset: a.clone(),
                    entry_revision: 1,
                    entry_hash: "h".into(),
                    entry_protected: false,
                    sampled: rank < 200,
                    sample_rank: rank as u64,
                    verdict: (rank < 200).then_some(BatchVerdict::Pending),
                    verdict_revision: None,
                    promotion: None,
                    defect: false,
                    detached: false,
                })
                .collect();
            members.sort_by(|a, b| a.asset.cmp(&b.asset));
            let start = Instant::now();
            let mut tx = store.begin().unwrap();
            let mut b = ReviewBatchRecord {
                id: BatchId(ulid::Ulid(n)),
                title: "t".into(),
                sample_rate: 0.02,
                sample_seed: "s".into(),
                pass_threshold: 0.9,
                defect_threshold: 0.1,
                status: BatchStatus::Open,
                counts: Default::default(),
                decided_excluded: None,
                job_id: None,
                created_at: t(n as i64),
                decided_at: None,
                closed_at: None,
            };
            tx.insert_review_batch(&b).unwrap();
            tx.insert_batch_members(&members).unwrap();
            tx.commit().unwrap();
            let took = start.elapsed();
            let mut tx = store.begin().unwrap();
            b.status = BatchStatus::Cancelled;
            tx.update_review_batch(&b).unwrap();
            tx.commit().unwrap();
            took
        };
        let mut times: Vec<Duration> = (1..=40).map(run).collect();
        println!("first 5: {:?}", &times[..5]);
        times.sort();
        println!(
            "insert 10k members: min {:?} median {:?} p95 {:?} max {:?}",
            times[0], times[20], times[37], times[39]
        );
    }
}
