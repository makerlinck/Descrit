//! SQLite 仓储（M3）：profile 与版本、数据集与成员、目标、快照与构建、运行与产物、输出缓存、修补、导出记录，以及
//! 编译读取的词表。实现 `descrit_app::DatasetTx`（`SqliteTx` 的一部分）。
//!
//! 内部整数键：`datasets.dsid`（成员表）、`snapshots.snapshot_id`、`compile_runs.rid`（产物）。删除数据集、目标与
//! 构建时一并删除下属的行，再回收不再被引用的 blob（[`crate::annotation::delete_unreferenced_blob`]）。

use std::collections::BTreeSet;

use descrit_app::{
    BuildRecord, CacheEntry, DatasetRecord, DatasetTx, ExportCandidate, ExportRecord, LatestOutput,
    OutputRecord, PatchRecord, PatchSubjects, ProfileRecord, ProfileVersionRecord, RunRecord,
    SnapshotEntry, SnapshotId, StoreError, StoreResult, TargetRecord,
};
use descrit_domain::compile::{SkipReason, TermRow, VocabularyRows};
use descrit_domain::{
    AssetId, BuildId, DatasetId, DatasetStatus, EntityId, EquivalenceGroupId, ExportId, JobId,
    MediaType, OutputStatus, PatchState, ProfileId, ReviewState, RunId, RunStatus, TargetId,
    TermCategory, TermId, Timestamp, VocabularyId,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::annotation::delete_unreferenced_blob;
use crate::sqlite::SqliteTx;

fn db(e: rusqlite::Error) -> StoreError {
    StoreError(e.to_string())
}

fn json_err(e: serde_json::Error) -> StoreError {
    StoreError(format!("invalid stored JSON: {e}"))
}

fn conversion(msg: impl std::fmt::Display) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        msg.to_string().into(),
    )
}

fn ts(r: &Row<'_>, i: usize) -> rusqlite::Result<Timestamp> {
    Timestamp::parse(&r.get::<_, String>(i)?).map_err(conversion)
}

fn ts_opt(r: &Row<'_>, i: usize) -> rusqlite::Result<Option<Timestamp>> {
    r.get::<_, Option<String>>(i)?
        .map(|s| Timestamp::parse(&s).map_err(conversion))
        .transpose()
}

fn ulid<T>(
    r: &Row<'_>,
    i: usize,
    parse: fn(&str) -> Result<T, descrit_domain::IdError>,
) -> rusqlite::Result<T> {
    parse(&r.get::<_, String>(i)?).map_err(conversion)
}

fn ulid_opt<T>(
    r: &Row<'_>,
    i: usize,
    parse: fn(&str) -> Result<T, descrit_domain::IdError>,
) -> rusqlite::Result<Option<T>> {
    r.get::<_, Option<String>>(i)?
        .map(|s| parse(&s).map_err(conversion))
        .transpose()
}

fn json<T: serde::de::DeserializeOwned>(r: &Row<'_>, i: usize) -> rusqlite::Result<T> {
    serde_json::from_str(&r.get::<_, String>(i)?).map_err(conversion)
}

fn to_json<T: serde::Serialize>(v: &T) -> StoreResult<String> {
    serde_json::to_string(v).map_err(json_err)
}

fn asset(r: &Row<'_>, i: usize) -> rusqlite::Result<AssetId> {
    AssetId::parse(&r.get::<_, String>(i)?).map_err(conversion)
}

fn opt<T>(r: rusqlite::Result<T>) -> StoreResult<Option<T>> {
    r.optional().map_err(db)
}

// ---------- 行 ----------

const PROFILE: &str = "profile_id, name, current_version, created_at, updated_at";

fn profile_row(r: &Row<'_>) -> rusqlite::Result<ProfileRecord> {
    Ok(ProfileRecord {
        id: ulid(r, 0, ProfileId::parse)?,
        name: r.get(1)?,
        current_version: r.get(2)?,
        created_at: ts(r, 3)?,
        updated_at: ts(r, 4)?,
    })
}

const DATASET: &str =
    "dataset_id, name, description, status, next_build_seq, created_at, updated_at";

fn dataset_row(r: &Row<'_>) -> rusqlite::Result<DatasetRecord> {
    Ok(DatasetRecord {
        id: ulid(r, 0, DatasetId::parse)?,
        name: r.get(1)?,
        description: r.get(2)?,
        status: DatasetStatus::parse(&r.get::<_, String>(3)?)
            .ok_or_else(|| conversion("dataset status"))?,
        next_build_seq: r.get::<_, i64>(4)? as u64,
        created_at: ts(r, 5)?,
        updated_at: ts(r, 6)?,
    })
}

const TARGET: &str = "target_id, dataset_id, name, profile_id, profile_version, bindings_json, \
     export_params_json, created_at, updated_at";

fn target_row(r: &Row<'_>) -> rusqlite::Result<TargetRecord> {
    Ok(TargetRecord {
        id: ulid(r, 0, TargetId::parse)?,
        dataset: ulid(r, 1, DatasetId::parse)?,
        name: r.get(2)?,
        profile: ulid(r, 3, ProfileId::parse)?,
        profile_version: r.get(4)?,
        bindings: json(r, 5)?,
        export: json(r, 6)?,
        created_at: ts(r, 7)?,
        updated_at: ts(r, 8)?,
    })
}

const BUILD: &str = "build_id, dataset_id, seq, label, note, snapshot_id, created_at";

fn build_row(r: &Row<'_>) -> rusqlite::Result<BuildRecord> {
    Ok(BuildRecord {
        id: ulid(r, 0, BuildId::parse)?,
        dataset: ulid(r, 1, DatasetId::parse)?,
        seq: r.get::<_, i64>(2)? as u64,
        label: r.get(3)?,
        note: r.get(4)?,
        snapshot: SnapshotId(r.get(5)?),
        created_at: ts(r, 6)?,
    })
}

const RUN: &str = "run_id, build_id, target_id, job_id, snapshot_id, profile_id, profile_version, \
     bindings_json, compiler_version, resolved_seed, force, status, stats_json, created_at, finished_at";

fn run_row(r: &Row<'_>) -> rusqlite::Result<RunRecord> {
    Ok(RunRecord {
        id: ulid(r, 0, RunId::parse)?,
        build: ulid(r, 1, BuildId::parse)?,
        target: ulid(r, 2, TargetId::parse)?,
        job: ulid_opt(r, 3, JobId::parse)?,
        snapshot: SnapshotId(r.get(4)?),
        profile: ulid(r, 5, ProfileId::parse)?,
        profile_version: r.get(6)?,
        bindings: json(r, 7)?,
        compiler_version: r.get(8)?,
        resolved_seed: r.get(9)?,
        force: r.get(10)?,
        status: RunStatus::parse(&r.get::<_, String>(11)?)
            .ok_or_else(|| conversion("run status"))?,
        stats: json(r, 12)?,
        created_at: ts(r, 13)?,
        finished_at: ts_opt(r, 14)?,
    })
}

const ENTRY: &str = "seq, asset_id, revision, content_hash, review_state, purged";

fn entry_row(r: &Row<'_>) -> rusqlite::Result<SnapshotEntry> {
    Ok(SnapshotEntry {
        seq: r.get::<_, i64>(0)? as u64,
        asset_id: asset(r, 1)?,
        revision: r.get::<_, i64>(2)? as u64,
        content_hash: r.get(3)?,
        review_state: ReviewState::parse(&r.get::<_, String>(4)?)
            .ok_or_else(|| conversion("review state"))?,
        purged: r.get(5)?,
    })
}

fn skip_reason(r: &Row<'_>, i: usize) -> rusqlite::Result<Option<SkipReason>> {
    r.get::<_, Option<String>>(i)?
        .map(|s| SkipReason::parse(&s).ok_or_else(|| conversion("skip reason")))
        .transpose()
}

const OUTPUT: &str = "o.seq, o.input_fingerprint, o.status, o.skip_reason, o.warnings, o.patch, o.patch_hash, o.cache_hit";

fn output_row(run: RunId, r: &Row<'_>) -> rusqlite::Result<OutputRecord> {
    Ok(OutputRecord {
        run,
        seq: r.get::<_, i64>(0)? as u64,
        fingerprint: r.get(1)?,
        status: OutputStatus::parse(&r.get::<_, String>(2)?)
            .ok_or_else(|| conversion("output status"))?,
        skip_reason: skip_reason(r, 3)?,
        warnings: r.get(4)?,
        patch: PatchState::parse(&r.get::<_, String>(5)?)
            .ok_or_else(|| conversion("patch state"))?,
        patch_hash: r.get(6)?,
        cache_hit: r.get(7)?,
    })
}

const PATCH: &str = "target_id, asset_id, run_id, base_build_seq, base_fingerprint, content_hash, note, stale, \
                     updated_at";

fn patch_row(r: &Row<'_>) -> rusqlite::Result<PatchRecord> {
    Ok(PatchRecord {
        target: ulid(r, 0, TargetId::parse)?,
        asset: asset(r, 1)?,
        run: ulid_opt(r, 2, RunId::parse)?,
        base_seq: r.get::<_, i64>(3)? as u64,
        base_fingerprint: r.get(4)?,
        content_hash: r.get(5)?,
        note: r.get(6)?,
        stale: r.get(7)?,
        updated_at: ts(r, 8)?,
    })
}

const EXPORT: &str = "export_id, run_id, target_id, dataset_id, job_id, params_json, path, status, \
     exported, skipped, created_at, finished_at";

fn export_row(r: &Row<'_>) -> rusqlite::Result<ExportRecord> {
    Ok(ExportRecord {
        id: ulid(r, 0, ExportId::parse)?,
        run: ulid(r, 1, RunId::parse)?,
        target: ulid(r, 2, TargetId::parse)?,
        dataset: ulid(r, 3, DatasetId::parse)?,
        job: ulid_opt(r, 4, JobId::parse)?,
        spec: json(r, 5)?,
        path: r.get(6)?,
        status: RunStatus::parse(&r.get::<_, String>(7)?)
            .ok_or_else(|| conversion("export status"))?,
        exported: r.get::<_, i64>(8)? as u64,
        skipped: r.get::<_, i64>(9)? as u64,
        created_at: ts(r, 10)?,
        finished_at: ts_opt(r, 11)?,
    })
}

// ---------- 内部键与删除 ----------

fn dsid(conn: &Connection, id: DatasetId) -> StoreResult<Option<i64>> {
    opt(conn
        .prepare_cached("SELECT dsid FROM datasets WHERE dataset_id = ?1")
        .and_then(|mut st| st.query_row([id.to_string()], |r| r.get(0))))
}

fn run_key(conn: &Connection, id: RunId) -> StoreResult<Option<i64>> {
    opt(conn
        .prepare_cached("SELECT rid FROM compile_runs WHERE run_id = ?1")
        .and_then(|mut st| st.query_row([id.to_string()], |r| r.get(0))))
}

fn strings(conn: &Connection, sql: &str, p: impl rusqlite::Params) -> StoreResult<Vec<String>> {
    conn.prepare_cached(sql)
        .and_then(|mut st| {
            st.query_map(p, |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()
        })
        .map_err(db)
}

fn exec(conn: &Connection, sql: &str, p: impl rusqlite::Params) -> StoreResult<usize> {
    conn.prepare_cached(sql)
        .and_then(|mut st| st.execute(p))
        .map_err(db)
}

fn collect_gc(hashes: impl IntoIterator<Item = String>, conn: &Connection) -> StoreResult<()> {
    let set: BTreeSet<String> = hashes.into_iter().collect();
    for h in set {
        delete_unreferenced_blob(conn, &h)?;
    }
    Ok(())
}

/// 删除一组运行的产物与导出记录（修补的 run 改为 NULL），返回修补过的产物引用的 blob。
fn delete_runs(conn: &Connection, rids: &[(i64, String)]) -> StoreResult<Vec<String>> {
    let mut blobs = Vec::new();
    for (rid, run_id) in rids {
        blobs.extend(strings(
            conn,
            "SELECT patch_hash FROM outputs WHERE run = ?1 AND patch_hash IS NOT NULL",
            [rid],
        )?);
        exec(conn, "DELETE FROM outputs WHERE run = ?1", [rid])?;
        exec(conn, "DELETE FROM exports WHERE run_id = ?1", [run_id])?;
        exec(
            conn,
            "UPDATE patches SET run_id = NULL WHERE run_id = ?1",
            [run_id],
        )?;
        exec(conn, "DELETE FROM compile_runs WHERE rid = ?1", [rid])?;
    }
    Ok(blobs)
}

fn runs_where(conn: &Connection, sql: &str, key: &str) -> StoreResult<Vec<(i64, String)>> {
    conn.prepare_cached(sql)
        .and_then(|mut st| {
            st.query_map([key], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(db)
}

/// 删除构建（运行、产物、导出记录、快照），返回要回收的 blob 与这些运行的目标。
fn delete_build_rows(conn: &Connection, id: &str) -> StoreResult<(Vec<String>, BTreeSet<String>)> {
    let targets: BTreeSet<String> = strings(
        conn,
        "SELECT DISTINCT target_id FROM compile_runs WHERE build_id = ?1",
        [id],
    )?
    .into_iter()
    .collect();
    let runs = runs_where(
        conn,
        "SELECT rid, run_id FROM compile_runs WHERE build_id = ?1",
        id,
    )?;
    let mut blobs = delete_runs(conn, &runs)?;
    let snapshot: Option<i64> = opt(conn
        .prepare_cached("SELECT snapshot_id FROM builds WHERE build_id = ?1")
        .and_then(|mut st| st.query_row([id], |r| r.get(0))))?;
    exec(conn, "DELETE FROM builds WHERE build_id = ?1", [id])?;
    if let Some(sid) = snapshot {
        blobs.extend(strings(
            conn,
            "SELECT DISTINCT content_hash FROM snapshot_entries WHERE snapshot_id = ?1",
            [sid],
        )?);
        exec(
            conn,
            "DELETE FROM snapshot_entries WHERE snapshot_id = ?1",
            [sid],
        )?;
        exec(conn, "DELETE FROM snapshots WHERE snapshot_id = ?1", [sid])?;
    }
    Ok((blobs, targets))
}

/// 删除目标（运行、产物、修补、导出记录），返回要回收的 blob 与被删除的修补的主题。
fn delete_target_rows(conn: &Connection, id: &str) -> StoreResult<(Vec<String>, PatchSubjects)> {
    let runs = runs_where(
        conn,
        "SELECT rid, run_id FROM compile_runs WHERE target_id = ?1",
        id,
    )?;
    let mut blobs = delete_runs(conn, &runs)?;
    let patches: Vec<PatchRecord> = conn
        .prepare_cached(&format!("SELECT {PATCH} FROM patches WHERE target_id = ?1"))
        .and_then(|mut st| {
            st.query_map([id], patch_row)?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(db)?;
    exec(conn, "DELETE FROM patches WHERE target_id = ?1", [id])?;
    exec(conn, "DELETE FROM exports WHERE target_id = ?1", [id])?;
    exec(
        conn,
        "DELETE FROM dataset_targets WHERE target_id = ?1",
        [id],
    )?;
    let subjects = patches
        .iter()
        .map(|p| (p.target, p.asset.clone()))
        .collect();
    blobs.extend(patches.into_iter().map(|p| p.content_hash));
    Ok((blobs, subjects))
}

fn patch_subjects_of(conn: &Connection, targets: &BTreeSet<String>) -> StoreResult<PatchSubjects> {
    let mut out = Vec::new();
    for t in targets {
        let tid = TargetId::parse(t).map_err(|e| StoreError(e.to_string()))?;
        for a in strings(
            conn,
            "SELECT asset_id FROM patches WHERE target_id = ?1",
            [t],
        )? {
            out.push((
                tid,
                AssetId::parse(&a).map_err(|e| StoreError(e.to_string()))?,
            ));
        }
    }
    Ok(out)
}

impl DatasetTx for SqliteTx<'_> {
    // ---------- profile ----------
    fn profile(&mut self, id: ProfileId) -> StoreResult<Option<ProfileRecord>> {
        opt(self
            .conn
            .prepare_cached(&format!(
                "SELECT {PROFILE} FROM profiles WHERE profile_id = ?1"
            ))
            .and_then(|mut st| st.query_row([id.to_string()], profile_row)))
    }

    fn profile_named(&mut self, name: &str) -> StoreResult<Option<ProfileRecord>> {
        opt(self
            .conn
            .prepare_cached(&format!("SELECT {PROFILE} FROM profiles WHERE name = ?1"))
            .and_then(|mut st| st.query_row([name], profile_row)))
    }

    fn insert_profile(&mut self, p: &ProfileRecord) -> StoreResult<()> {
        exec(
            &self.conn,
            &format!("INSERT INTO profiles ({PROFILE}) VALUES (?1, ?2, ?3, ?4, ?5)"),
            params![
                p.id.to_string(),
                p.name,
                p.current_version,
                p.created_at.to_rfc3339(),
                p.updated_at.to_rfc3339()
            ],
        )?;
        Ok(())
    }

    fn update_profile(&mut self, p: &ProfileRecord) -> StoreResult<()> {
        exec(
            &self.conn,
            "UPDATE profiles SET name = ?2, current_version = ?3, updated_at = ?4 WHERE profile_id = ?1",
            params![
                p.id.to_string(),
                p.name,
                p.current_version,
                p.updated_at.to_rfc3339()
            ],
        )?;
        Ok(())
    }

    fn delete_profile(&mut self, id: ProfileId) -> StoreResult<()> {
        let id = id.to_string();
        exec(
            &self.conn,
            "DELETE FROM profile_versions WHERE profile_id = ?1",
            [&id],
        )?;
        exec(
            &self.conn,
            "DELETE FROM profiles WHERE profile_id = ?1",
            [&id],
        )?;
        Ok(())
    }

    fn profile_version(
        &mut self,
        id: ProfileId,
        version: u32,
    ) -> StoreResult<Option<ProfileVersionRecord>> {
        opt(self
            .conn
            .prepare_cached(
                "SELECT config_json, config_hash, created_at FROM profile_versions
                  WHERE profile_id = ?1 AND version = ?2",
            )
            .and_then(|mut st| {
                st.query_row(params![id.to_string(), version], |r| {
                    Ok(ProfileVersionRecord {
                        profile: id,
                        version,
                        config_json: r.get(0)?,
                        config_hash: r.get(1)?,
                        created_at: ts(r, 2)?,
                    })
                })
            }))
    }

    fn insert_profile_version(&mut self, v: &ProfileVersionRecord) -> StoreResult<()> {
        exec(
            &self.conn,
            "INSERT INTO profile_versions (profile_id, version, config_json, config_hash, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                v.profile.to_string(),
                v.version,
                v.config_json,
                v.config_hash,
                v.created_at.to_rfc3339()
            ],
        )?;
        Ok(())
    }

    fn profile_users(&mut self, id: ProfileId) -> StoreResult<(Option<TargetId>, Option<RunId>)> {
        let id = id.to_string();
        let target = strings(
            &self.conn,
            "SELECT target_id FROM dataset_targets WHERE profile_id = ?1 ORDER BY target_id LIMIT 1",
            [&id],
        )?;
        let run = strings(
            &self.conn,
            "SELECT run_id FROM compile_runs WHERE profile_id = ?1 ORDER BY rid LIMIT 1",
            [&id],
        )?;
        let parse_err = |e: descrit_domain::IdError| StoreError(e.to_string());
        Ok((
            target
                .first()
                .map(|t| TargetId::parse(t))
                .transpose()
                .map_err(parse_err)?,
            run.first()
                .map(|r| RunId::parse(r))
                .transpose()
                .map_err(parse_err)?,
        ))
    }

    fn profile_datasets(&mut self, id: ProfileId) -> StoreResult<Vec<DatasetId>> {
        strings(
            &self.conn,
            "SELECT DISTINCT dataset_id FROM dataset_targets WHERE profile_id = ?1 ORDER BY dataset_id",
            [id.to_string()],
        )?
        .iter()
        .map(|s| DatasetId::parse(s).map_err(|e| StoreError(e.to_string())))
        .collect()
    }

    // ---------- 数据集与成员 ----------
    fn dataset(&mut self, id: DatasetId) -> StoreResult<Option<DatasetRecord>> {
        opt(self
            .conn
            .prepare_cached(&format!(
                "SELECT {DATASET} FROM datasets WHERE dataset_id = ?1"
            ))
            .and_then(|mut st| st.query_row([id.to_string()], dataset_row)))
    }

    fn dataset_named(&mut self, name: &str) -> StoreResult<Option<DatasetRecord>> {
        opt(self
            .conn
            .prepare_cached(&format!("SELECT {DATASET} FROM datasets WHERE name = ?1"))
            .and_then(|mut st| st.query_row([name], dataset_row)))
    }

    fn insert_dataset(&mut self, d: &DatasetRecord) -> StoreResult<()> {
        exec(
            &self.conn,
            &format!("INSERT INTO datasets ({DATASET}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"),
            params![
                d.id.to_string(),
                d.name,
                d.description,
                d.status.as_str(),
                d.next_build_seq as i64,
                d.created_at.to_rfc3339(),
                d.updated_at.to_rfc3339()
            ],
        )?;
        Ok(())
    }

    fn update_dataset(&mut self, d: &DatasetRecord) -> StoreResult<()> {
        exec(
            &self.conn,
            "UPDATE datasets SET name = ?2, description = ?3, status = ?4, next_build_seq = ?5, updated_at = ?6
              WHERE dataset_id = ?1",
            params![
                d.id.to_string(),
                d.name,
                d.description,
                d.status.as_str(),
                d.next_build_seq as i64,
                d.updated_at.to_rfc3339()
            ],
        )?;
        Ok(())
    }

    fn delete_dataset(&mut self, id: DatasetId) -> StoreResult<PatchSubjects> {
        let key = id.to_string();
        let mut blobs = Vec::new();
        for b in strings(
            &self.conn,
            "SELECT build_id FROM builds WHERE dataset_id = ?1",
            [&key],
        )? {
            blobs.extend(delete_build_rows(&self.conn, &b)?.0);
        }
        let mut subjects = Vec::new();
        for t in strings(
            &self.conn,
            "SELECT target_id FROM dataset_targets WHERE dataset_id = ?1",
            [&key],
        )? {
            let (b, s) = delete_target_rows(&self.conn, &t)?;
            blobs.extend(b);
            subjects.extend(s);
        }
        if let Some(ds) = dsid(&self.conn, id)? {
            exec(
                &self.conn,
                "DELETE FROM dataset_members WHERE dsid = ?1",
                [ds],
            )?;
        }
        exec(
            &self.conn,
            "DELETE FROM exports WHERE dataset_id = ?1",
            [&key],
        )?;
        exec(
            &self.conn,
            "DELETE FROM datasets WHERE dataset_id = ?1",
            [&key],
        )?;
        collect_gc(blobs, &self.conn)?;
        Ok(subjects)
    }

    fn dataset_member_count(&mut self, id: DatasetId) -> StoreResult<u64> {
        let Some(ds) = dsid(&self.conn, id)? else {
            return Ok(0);
        };
        self.conn
            .prepare_cached("SELECT COUNT(*) FROM dataset_members WHERE dsid = ?1")
            .and_then(|mut st| st.query_row([ds], |r| r.get::<_, i64>(0)))
            .map(|n| n as u64)
            .map_err(db)
    }

    fn add_dataset_members(
        &mut self,
        id: DatasetId,
        assets: &[AssetId],
        _at: Timestamp,
    ) -> StoreResult<u64> {
        let ds =
            dsid(&self.conn, id)?.ok_or_else(|| StoreError(format!("dataset {id} not found")))?;
        let mut st = self
            .conn
            .prepare_cached(
                "INSERT OR IGNORE INTO dataset_members (dsid, rid)
                 SELECT ?1, rid FROM assets WHERE asset_id = ?2",
            )
            .map_err(db)?;
        let mut added = 0;
        for a in assets {
            added += st.execute(params![ds, a.as_str()]).map_err(db)? as u64;
        }
        Ok(added)
    }

    fn remove_dataset_members(&mut self, id: DatasetId, assets: &[AssetId]) -> StoreResult<u64> {
        let Some(ds) = dsid(&self.conn, id)? else {
            return Ok(0);
        };
        let mut st = self
            .conn
            .prepare_cached(
                "DELETE FROM dataset_members WHERE dsid = ?1
                   AND rid = (SELECT rid FROM assets WHERE asset_id = ?2)",
            )
            .map_err(db)?;
        let mut removed = 0;
        for a in assets {
            removed += st.execute(params![ds, a.as_str()]).map_err(db)? as u64;
        }
        Ok(removed)
    }

    fn dataset_active_members(&mut self, id: DatasetId) -> StoreResult<Vec<AssetId>> {
        let Some(ds) = dsid(&self.conn, id)? else {
            return Ok(Vec::new());
        };
        self.conn
            .prepare_cached(
                "SELECT a.asset_id FROM dataset_members m CROSS JOIN assets a ON a.rid = m.rid
                  WHERE m.dsid = ?1 AND a.status = 'active' ORDER BY a.asset_id",
            )
            .and_then(|mut st| {
                st.query_map([ds], |r| asset(r, 0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db)
    }

    fn datasets_of(&mut self, assets: &[AssetId]) -> StoreResult<Vec<DatasetId>> {
        let mut st = self
            .conn
            .prepare_cached(
                "SELECT d.dataset_id FROM dataset_members m JOIN datasets d ON d.dsid = m.dsid
                  WHERE m.rid = (SELECT rid FROM assets WHERE asset_id = ?1)",
            )
            .map_err(db)?;
        let mut out = BTreeSet::new();
        for a in assets {
            let ids = st
                .query_map([a.as_str()], |r| ulid(r, 0, DatasetId::parse))
                .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
                .map_err(db)?;
            out.extend(ids);
        }
        Ok(out.into_iter().collect())
    }

    fn snapshot_datasets(&mut self, asset: &AssetId) -> StoreResult<Vec<DatasetId>> {
        // 每个快照按唯一索引 (snapshot_id, asset_id) 点查（快照数很少）
        self.conn
            .prepare_cached(
                "SELECT DISTINCT s.dataset_id FROM snapshots s
                  WHERE EXISTS (SELECT 1 FROM snapshot_entries e
                                 WHERE e.snapshot_id = s.snapshot_id AND e.asset_id = ?1)
                  ORDER BY s.dataset_id",
            )
            .and_then(|mut st| {
                st.query_map([asset.as_str()], |r| ulid(r, 0, DatasetId::parse))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db)
    }

    fn active_asset_ids(&mut self) -> StoreResult<Vec<AssetId>> {
        self.conn
            .prepare_cached("SELECT asset_id FROM assets WHERE status = 'active' ORDER BY asset_id")
            .and_then(|mut st| {
                st.query_map([], |r| asset(r, 0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db)
    }

    fn dataset_busy(
        &mut self,
        id: DatasetId,
        target: Option<TargetId>,
        build: Option<BuildId>,
    ) -> StoreResult<bool> {
        self.conn
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM compile_runs r JOIN builds b ON b.build_id = r.build_id
                                 WHERE b.dataset_id = ?1 AND r.status IN ('queued', 'running')
                                   AND (?2 IS NULL OR r.target_id = ?2) AND (?3 IS NULL OR r.build_id = ?3))
                     OR EXISTS (SELECT 1 FROM exports x JOIN compile_runs r ON r.run_id = x.run_id
                                 WHERE x.dataset_id = ?1 AND x.status IN ('queued', 'running')
                                   AND (?2 IS NULL OR x.target_id = ?2) AND (?3 IS NULL OR r.build_id = ?3))",
            )
            .and_then(|mut st| {
                st.query_row(
                    params![
                        id.to_string(),
                        target.map(|t| t.to_string()),
                        build.map(|b| b.to_string())
                    ],
                    |r| r.get(0),
                )
            })
            .map_err(db)
    }

    // ---------- 目标 ----------
    fn target(&mut self, id: TargetId) -> StoreResult<Option<TargetRecord>> {
        opt(self
            .conn
            .prepare_cached(&format!(
                "SELECT {TARGET} FROM dataset_targets WHERE target_id = ?1"
            ))
            .and_then(|mut st| st.query_row([id.to_string()], target_row)))
    }

    fn targets_of(&mut self, dataset: DatasetId) -> StoreResult<Vec<TargetRecord>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {TARGET} FROM dataset_targets WHERE dataset_id = ?1 ORDER BY name, target_id"
            ))
            .and_then(|mut st| {
                st.query_map([dataset.to_string()], target_row)?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db)
    }

    fn target_named(
        &mut self,
        dataset: DatasetId,
        name: &str,
    ) -> StoreResult<Option<TargetRecord>> {
        opt(self
            .conn
            .prepare_cached(&format!(
                "SELECT {TARGET} FROM dataset_targets WHERE dataset_id = ?1 AND name = ?2"
            ))
            .and_then(|mut st| st.query_row(params![dataset.to_string(), name], target_row)))
    }

    fn insert_target(&mut self, t: &TargetRecord) -> StoreResult<()> {
        exec(
            &self.conn,
            "INSERT INTO dataset_targets (target_id, dataset_id, name, profile_id, profile_version,
               bindings_json, exporter, export_params_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                t.id.to_string(),
                t.dataset.to_string(),
                t.name,
                t.profile.to_string(),
                t.profile_version,
                to_json(&t.bindings)?,
                t.export.exporter(),
                to_json(&t.export)?,
                t.created_at.to_rfc3339(),
                t.updated_at.to_rfc3339()
            ],
        )?;
        Ok(())
    }

    fn update_target(&mut self, t: &TargetRecord) -> StoreResult<()> {
        exec(
            &self.conn,
            "UPDATE dataset_targets SET name = ?2, profile_id = ?3, profile_version = ?4, bindings_json = ?5,
               exporter = ?6, export_params_json = ?7, updated_at = ?8 WHERE target_id = ?1",
            params![
                t.id.to_string(),
                t.name,
                t.profile.to_string(),
                t.profile_version,
                to_json(&t.bindings)?,
                t.export.exporter(),
                to_json(&t.export)?,
                t.updated_at.to_rfc3339()
            ],
        )?;
        Ok(())
    }

    fn delete_target(&mut self, id: TargetId) -> StoreResult<PatchSubjects> {
        let (blobs, subjects) = delete_target_rows(&self.conn, &id.to_string())?;
        collect_gc(blobs, &self.conn)?;
        Ok(subjects)
    }

    // ---------- 快照与构建 ----------
    fn freeze_snapshot(
        &mut self,
        dataset: DatasetId,
        at: Timestamp,
    ) -> StoreResult<(SnapshotId, u64)> {
        let ds = dsid(&self.conn, dataset)?
            .ok_or_else(|| StoreError(format!("dataset {dataset} not found")))?;
        exec(
            &self.conn,
            "INSERT INTO snapshots (dataset_id, member_count, created_at) VALUES (?1, 0, ?2)",
            params![dataset.to_string(), at.to_rfc3339()],
        )?;
        let sid = self.conn.last_insert_rowid();
        let n = exec(
            &self.conn,
            "INSERT INTO snapshot_entries (snapshot_id, seq, asset_id, revision, content_hash, review_state)
             SELECT ?1, ROW_NUMBER() OVER (ORDER BY a.asset_id) - 1, a.asset_id, b.revision, b.content_hash,
                    b.review_state
               FROM dataset_members m CROSS JOIN assets a ON a.rid = m.rid CROSS JOIN baselines b ON b.rid = m.rid
              WHERE m.dsid = ?2 AND a.status = 'active'
              ORDER BY a.asset_id",
            params![sid, ds],
        )?;
        exec(
            &self.conn,
            "UPDATE snapshots SET member_count = ?2 WHERE snapshot_id = ?1",
            params![sid, n as i64],
        )?;
        Ok((SnapshotId(sid), n as u64))
    }

    fn insert_build(&mut self, b: &BuildRecord) -> StoreResult<()> {
        exec(
            &self.conn,
            &format!("INSERT INTO builds ({BUILD}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"),
            params![
                b.id.to_string(),
                b.dataset.to_string(),
                b.seq as i64,
                b.label,
                b.note,
                b.snapshot.0,
                b.created_at.to_rfc3339()
            ],
        )?;
        Ok(())
    }

    fn build(&mut self, id: BuildId) -> StoreResult<Option<BuildRecord>> {
        opt(self
            .conn
            .prepare_cached(&format!("SELECT {BUILD} FROM builds WHERE build_id = ?1"))
            .and_then(|mut st| st.query_row([id.to_string()], build_row)))
    }

    fn update_build(&mut self, b: &BuildRecord) -> StoreResult<()> {
        exec(
            &self.conn,
            "UPDATE builds SET label = ?2, note = ?3 WHERE build_id = ?1",
            params![b.id.to_string(), b.label, b.note],
        )?;
        Ok(())
    }

    fn delete_build(&mut self, id: BuildId) -> StoreResult<PatchSubjects> {
        let (blobs, targets) = delete_build_rows(&self.conn, &id.to_string())?;
        collect_gc(blobs, &self.conn)?;
        patch_subjects_of(&self.conn, &targets)
    }

    fn snapshot_entry(
        &mut self,
        snapshot: SnapshotId,
        asset: &AssetId,
    ) -> StoreResult<Option<SnapshotEntry>> {
        opt(self
            .conn
            .prepare_cached(&format!(
                "SELECT {ENTRY} FROM snapshot_entries WHERE snapshot_id = ?1 AND asset_id = ?2"
            ))
            .and_then(|mut st| st.query_row(params![snapshot.0, asset.as_str()], entry_row)))
    }

    fn snapshot_entry_at(
        &mut self,
        snapshot: SnapshotId,
        seq: u64,
    ) -> StoreResult<Option<SnapshotEntry>> {
        opt(self
            .conn
            .prepare_cached(&format!(
                "SELECT {ENTRY} FROM snapshot_entries WHERE snapshot_id = ?1 AND seq = ?2"
            ))
            .and_then(|mut st| st.query_row(params![snapshot.0, seq as i64], entry_row)))
    }

    fn snapshot_titles(&mut self, snapshot: SnapshotId) -> StoreResult<Vec<(AssetId, String)>> {
        self.conn
            .prepare_cached(
                "SELECT e.asset_id, COALESCE(a.title, '') FROM snapshot_entries e
                   LEFT JOIN assets a ON e.purged = 0 AND a.asset_id = e.asset_id
                  WHERE e.snapshot_id = ?1 ORDER BY e.seq",
            )
            .and_then(|mut st| {
                st.query_map([snapshot.0], |r| Ok((asset(r, 0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db)
    }

    // ---------- 运行与产物 ----------
    fn insert_run(&mut self, r: &RunRecord) -> StoreResult<()> {
        exec(
            &self.conn,
            &format!(
                "INSERT INTO compile_runs ({RUN}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)"
            ),
            params![
                r.id.to_string(),
                r.build.to_string(),
                r.target.to_string(),
                r.job.map(|j| j.to_string()),
                r.snapshot.0,
                r.profile.to_string(),
                r.profile_version,
                to_json(&r.bindings)?,
                r.compiler_version,
                r.resolved_seed,
                r.force,
                r.status.as_str(),
                to_json(&r.stats)?,
                r.created_at.to_rfc3339(),
                r.finished_at.map(|t| t.to_rfc3339())
            ],
        )?;
        Ok(())
    }

    fn run(&mut self, id: RunId) -> StoreResult<Option<RunRecord>> {
        opt(self
            .conn
            .prepare_cached(&format!("SELECT {RUN} FROM compile_runs WHERE run_id = ?1"))
            .and_then(|mut st| st.query_row([id.to_string()], run_row)))
    }

    fn runs_of_build(&mut self, build: BuildId) -> StoreResult<Vec<RunRecord>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {RUN} FROM compile_runs WHERE build_id = ?1 ORDER BY rid"
            ))
            .and_then(|mut st| {
                st.query_map([build.to_string()], run_row)?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db)
    }

    fn update_run(&mut self, r: &RunRecord) -> StoreResult<()> {
        exec(
            &self.conn,
            "UPDATE compile_runs SET job_id = ?2, status = ?3, stats_json = ?4, finished_at = ?5,
                    revision = revision + 1 WHERE run_id = ?1",
            params![
                r.id.to_string(),
                r.job.map(|j| j.to_string()),
                r.status.as_str(),
                to_json(&r.stats)?,
                r.finished_at.map(|t| t.to_rfc3339())
            ],
        )?;
        Ok(())
    }

    fn cache_entry(&mut self, fingerprint: &str) -> StoreResult<Option<CacheEntry>> {
        opt(self
            .conn
            .prepare_cached(
                "SELECT skip_reason, text, trace_json, warnings, created_at FROM output_cache
                  WHERE input_fingerprint = ?1",
            )
            .and_then(|mut st| {
                st.query_row([fingerprint], |r| {
                    Ok(CacheEntry {
                        fingerprint: fingerprint.to_string(),
                        skip_reason: skip_reason(r, 0)?,
                        text: r.get(1)?,
                        trace_json: r.get(2)?,
                        warnings: r.get(3)?,
                        created_at: ts(r, 4)?,
                    })
                })
            }))
    }

    /// 不用 `INSERT OR REPLACE`：REPLACE 先删除旧行，`outputs.input_fingerprint` 引用这张表，删除时外键检查要扫描整张
    /// 产物表（没有、也不需要这一列的索引）；缓存已有的强制重编译因此每项要扫描 20 万行（联调发现，§10）。同一指纹的
    /// 结果相同，内容不变时什么也不写。
    fn put_cache_entry(&mut self, e: &CacheEntry) -> StoreResult<()> {
        exec(
            &self.conn,
            "INSERT INTO output_cache
               (input_fingerprint, status, skip_reason, text, warnings, trace_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (input_fingerprint) DO UPDATE SET
               status = excluded.status, skip_reason = excluded.skip_reason, text = excluded.text,
               warnings = excluded.warnings, trace_json = excluded.trace_json, created_at = excluded.created_at
             WHERE output_cache.status IS NOT excluded.status
                OR output_cache.skip_reason IS NOT excluded.skip_reason
                OR output_cache.text IS NOT excluded.text
                OR output_cache.warnings IS NOT excluded.warnings
                OR output_cache.trace_json IS NOT excluded.trace_json",
            params![
                e.fingerprint,
                if e.skip_reason.is_some() {
                    "skipped"
                } else {
                    "ok"
                },
                e.skip_reason.map(|s| s.as_str()),
                e.text,
                e.warnings,
                e.trace_json,
                e.created_at.to_rfc3339()
            ],
        )?;
        Ok(())
    }

    fn output(&mut self, run: RunId, asset: &AssetId) -> StoreResult<Option<OutputRecord>> {
        opt(self
            .conn
            .prepare_cached(&format!(
                "SELECT {OUTPUT} FROM compile_runs r
                   JOIN snapshot_entries e ON e.snapshot_id = r.snapshot_id AND e.asset_id = ?2
                   JOIN outputs o ON o.run = r.rid AND o.seq = e.seq
                  WHERE r.run_id = ?1"
            ))
            .and_then(|mut st| {
                st.query_row(params![run.to_string(), asset.as_str()], |r| {
                    output_row(run, r)
                })
            }))
    }

    fn put_output(&mut self, o: &OutputRecord) -> StoreResult<()> {
        let rid = run_key(&self.conn, o.run)?
            .ok_or_else(|| StoreError(format!("run {} not found", o.run)))?;
        // 更新已有的行而不是删除再插入（REPLACE）：只改变的索引项才变动
        exec(
            &self.conn,
            "INSERT INTO outputs
               (run, seq, input_fingerprint, status, skip_reason, warnings, patch, patch_hash, cache_hit)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (run, seq) DO UPDATE SET
               input_fingerprint = excluded.input_fingerprint, status = excluded.status,
               skip_reason = excluded.skip_reason, warnings = excluded.warnings, patch = excluded.patch,
               patch_hash = excluded.patch_hash, cache_hit = excluded.cache_hit",
            params![
                rid,
                o.seq as i64,
                o.fingerprint,
                o.status.as_str(),
                o.skip_reason.map(|s| s.as_str()),
                o.warnings,
                o.patch.as_str(),
                o.patch_hash,
                o.cache_hit
            ],
        )?;
        Ok(())
    }

    fn stale_outputs(
        &mut self,
        target: TargetId,
        asset: &AssetId,
    ) -> StoreResult<Vec<OutputRecord>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {OUTPUT}, r.run_id FROM compile_runs r
                   JOIN snapshot_entries e ON e.snapshot_id = r.snapshot_id AND e.asset_id = ?2
                   JOIN outputs o ON o.run = r.rid AND o.seq = e.seq
                  WHERE r.target_id = ?1 AND o.patch = 'stale'"
            ))
            .and_then(|mut st| {
                st.query_map(params![target.to_string(), asset.as_str()], |r| {
                    output_row(ulid(r, 8, RunId::parse)?, r)
                })?
                .collect()
            })
            .map_err(db)
    }

    fn latest_output(
        &mut self,
        target: TargetId,
        asset: &AssetId,
    ) -> StoreResult<Option<LatestOutput>> {
        opt(self
            .conn
            .prepare_cached(
                "SELECT r.run_id, o.input_fingerprint, b.seq FROM compile_runs r
                   JOIN builds b ON b.build_id = r.build_id
                   JOIN snapshot_entries e ON e.snapshot_id = r.snapshot_id AND e.asset_id = ?2
                   JOIN outputs o ON o.run = r.rid AND o.seq = e.seq
                  WHERE r.target_id = ?1 AND o.status <> 'skipped'
                  ORDER BY b.seq DESC LIMIT 1",
            )
            .and_then(|mut st| {
                st.query_row(params![target.to_string(), asset.as_str()], |r| {
                    Ok(LatestOutput {
                        run: ulid(r, 0, RunId::parse)?,
                        fingerprint: r.get(1)?,
                        build_seq: r.get::<_, i64>(2)? as u64,
                    })
                })
            }))
    }

    fn export_candidates(
        &mut self,
        run: RunId,
        after_seq: Option<u64>,
        limit: usize,
    ) -> StoreResult<Vec<ExportCandidate>> {
        let Some(rid) = run_key(&self.conn, run)? else {
            return Ok(Vec::new());
        };
        self.conn
            .prepare_cached(
                "SELECT o.seq, e.asset_id, e.purged, a.mime, COALESCE(pb.body, c.text), COALESCE(a.title, '')
                   FROM outputs o
                   CROSS JOIN compile_runs r ON r.rid = o.run
                   CROSS JOIN snapshot_entries e ON e.snapshot_id = r.snapshot_id AND e.seq = o.seq
                   LEFT JOIN assets a ON e.purged = 0 AND a.asset_id = e.asset_id
                   CROSS JOIN output_cache c ON c.input_fingerprint = o.input_fingerprint
                   LEFT JOIN blobs pb ON pb.hash = o.patch_hash
                  WHERE o.run = ?1 AND o.status IN ('ok', 'patched') AND o.seq > ?2
                  ORDER BY o.seq LIMIT ?3",
            )
            .and_then(|mut st| {
                st.query_map(
                    params![rid, after_seq.map_or(-1, |s| s as i64), limit as i64],
                    |r| {
                        let mime: Option<String> = r.get(3)?;
                        Ok(ExportCandidate {
                            seq: r.get::<_, i64>(0)? as u64,
                            asset_id: asset(r, 1)?,
                            purged: r.get(2)?,
                            media: mime.as_deref().and_then(MediaType::from_mime),
                            text: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                            title: r.get(5)?,
                        })
                    },
                )?
                .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db)
    }

    // ---------- 修补 ----------
    fn patch(&mut self, target: TargetId, asset: &AssetId) -> StoreResult<Option<PatchRecord>> {
        opt(self
            .conn
            .prepare_cached(&format!(
                "SELECT {PATCH} FROM patches WHERE target_id = ?1 AND asset_id = ?2"
            ))
            .and_then(|mut st| {
                st.query_row(params![target.to_string(), asset.as_str()], patch_row)
            }))
    }

    fn put_patch(&mut self, p: &PatchRecord) -> StoreResult<()> {
        let old = self.patch(p.target, &p.asset)?;
        exec(
            &self.conn,
            &format!(
                "INSERT INTO patches ({PATCH}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT (target_id, asset_id) DO UPDATE SET
                   run_id = excluded.run_id, base_build_seq = excluded.base_build_seq,
                   base_fingerprint = excluded.base_fingerprint, content_hash = excluded.content_hash,
                   note = excluded.note, stale = excluded.stale, updated_at = excluded.updated_at"
            ),
            params![
                p.target.to_string(),
                p.asset.as_str(),
                p.run.map(|r| r.to_string()),
                p.base_seq as i64,
                p.base_fingerprint,
                p.content_hash,
                p.note,
                p.stale,
                p.updated_at.to_rfc3339()
            ],
        )?;
        if let Some(old) = old
            && old.content_hash != p.content_hash
        {
            delete_unreferenced_blob(&self.conn, &old.content_hash)?;
        }
        Ok(())
    }

    fn delete_patch(&mut self, target: TargetId, asset: &AssetId) -> StoreResult<bool> {
        let Some(old) = self.patch(target, asset)? else {
            return Ok(false);
        };
        exec(
            &self.conn,
            "DELETE FROM patches WHERE target_id = ?1 AND asset_id = ?2",
            params![target.to_string(), asset.as_str()],
        )?;
        delete_unreferenced_blob(&self.conn, &old.content_hash)?;
        Ok(true)
    }

    fn delete_patches_of_asset(&mut self, asset: &AssetId) -> StoreResult<PatchSubjects> {
        let targets: Vec<TargetId> = self
            .conn
            .prepare_cached("SELECT target_id FROM patches WHERE asset_id = ?1 ORDER BY target_id")
            .and_then(|mut st| {
                st.query_map([asset.as_str()], |r| ulid(r, 0, TargetId::parse))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db)?;
        for t in &targets {
            self.delete_patch(*t, asset)?;
        }
        Ok(targets.into_iter().map(|t| (t, asset.clone())).collect())
    }

    fn patches_of(&mut self, target: TargetId) -> StoreResult<Vec<PatchRecord>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {PATCH} FROM patches WHERE target_id = ?1 ORDER BY asset_id"
            ))
            .and_then(|mut st| {
                st.query_map([target.to_string()], patch_row)?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db)
    }

    // ---------- 导出记录 ----------
    fn insert_export(&mut self, e: &ExportRecord) -> StoreResult<()> {
        exec(
            &self.conn,
            "INSERT INTO exports (export_id, run_id, target_id, dataset_id, job_id, exporter, params_json, path,
               status, exported, skipped, created_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                e.id.to_string(),
                e.run.to_string(),
                e.target.to_string(),
                e.dataset.to_string(),
                e.job.map(|j| j.to_string()),
                e.spec.exporter(),
                to_json(&e.spec)?,
                e.path,
                e.status.as_str(),
                e.exported as i64,
                e.skipped as i64,
                e.created_at.to_rfc3339(),
                e.finished_at.map(|t| t.to_rfc3339())
            ],
        )?;
        Ok(())
    }

    fn export(&mut self, id: ExportId) -> StoreResult<Option<ExportRecord>> {
        opt(self
            .conn
            .prepare_cached(&format!(
                "SELECT {EXPORT} FROM exports WHERE export_id = ?1"
            ))
            .and_then(|mut st| st.query_row([id.to_string()], export_row)))
    }

    fn active_exports(&mut self) -> StoreResult<Vec<(ExportId, String)>> {
        self.conn
            .prepare_cached(
                "SELECT export_id, path FROM exports WHERE status IN ('queued', 'running') ORDER BY export_id",
            )
            .and_then(|mut st| {
                st.query_map([], |r| Ok((ulid(r, 0, ExportId::parse)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db)
    }

    fn done_item_assets(&mut self, job: JobId) -> StoreResult<BTreeSet<AssetId>> {
        self.conn
            .prepare_cached(
                "SELECT asset_id FROM job_items WHERE job_id = ?1 AND status = 'done' AND asset_id IS NOT NULL",
            )
            .and_then(|mut st| {
                st.query_map([job.to_string()], |r| asset(r, 0))?
                    .collect::<rusqlite::Result<BTreeSet<_>>>()
            })
            .map_err(db)
    }

    fn update_export(&mut self, e: &ExportRecord) -> StoreResult<()> {
        exec(
            &self.conn,
            "UPDATE exports SET job_id = ?2, status = ?3, exported = ?4, skipped = ?5, finished_at = ?6
              WHERE export_id = ?1",
            params![
                e.id.to_string(),
                e.job.map(|j| j.to_string()),
                e.status.as_str(),
                e.exported as i64,
                e.skipped as i64,
                e.finished_at.map(|t| t.to_rfc3339())
            ],
        )?;
        Ok(())
    }

    // ---------- 编译读取的词表 ----------
    fn compile_vocabulary(
        &mut self,
        target_vocabulary: Option<VocabularyId>,
    ) -> StoreResult<VocabularyRows> {
        let conn = &self.conn;
        let id_err = |e: descrit_domain::IdError| conversion(e);
        let terms = conn
            .prepare_cached(
                "SELECT term_id, name, category, traits, deprecated, replaced_by, entity_id FROM terms",
            )
            .and_then(|mut st| {
                st.query_map([], |r| {
                    let traits: String = r.get(3)?;
                    Ok(TermRow {
                        id: TermId(r.get(0)?),
                        name: r.get(1)?,
                        category: TermCategory::parse(&r.get::<_, String>(2)?)
                            .ok_or_else(|| conversion("term category"))?,
                        verbatim: traits.split(',').any(|t| t == "verbatim"),
                        deprecated: r.get(4)?,
                        replaced_by: r.get::<_, Option<i64>>(5)?.map(TermId),
                        entity: r
                            .get::<_, Option<String>>(6)?
                            .map(|e| EntityId::parse(&e).map_err(id_err))
                            .transpose()?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db)?;
        let implications = conn
            .prepare_cached("SELECT term_id, implied_id FROM term_implications")
            .and_then(|mut st| {
                st.query_map([], |r| Ok((TermId(r.get(0)?), TermId(r.get(1)?))))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db)?;
        let groups = conn
            .prepare_cached(
                "SELECT group_id, term_id FROM equivalence_members WHERE term_id IS NOT NULL",
            )
            .and_then(|mut st| {
                st.query_map([], |r| {
                    Ok((ulid(r, 0, EquivalenceGroupId::parse)?, TermId(r.get(1)?)))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db)?;
        let vocabulary_names = match target_vocabulary {
            None => Vec::new(),
            Some(v) => conn
                .prepare_cached(
                    "SELECT m.group_id, rt.name FROM equivalence_members m
                       JOIN reference_terms rt ON rt.reference_term_id = m.reference_term_id
                      WHERE m.vrid = (SELECT vrid FROM reference_vocabularies WHERE vocabulary_id = ?1)",
                )
                .and_then(|mut st| {
                    st.query_map([v.to_string()], |r| {
                        Ok((ulid(r, 0, EquivalenceGroupId::parse)?, r.get(1)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()
                })
                .map_err(db)?,
        };
        let intrinsics = conn
            .prepare_cached("SELECT entity_id, term_id FROM entity_intrinsics")
            .and_then(|mut st| {
                st.query_map([], |r| {
                    Ok((ulid(r, 0, EntityId::parse)?, TermId(r.get(1)?)))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db)?;
        Ok(VocabularyRows {
            terms,
            implications,
            groups,
            vocabulary_names,
            intrinsics,
        })
    }
}
