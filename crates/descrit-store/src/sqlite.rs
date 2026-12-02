//! SQLite 仓储：单写连接，实现 `descrit_app::Store`。

use std::collections::HashMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use descrit_app::{
    BaselineRecord, BaselineState, BaselineWrite, BatchMemberRecord, EntityRecord, EntryCandidate,
    ItemState, MemberRef, MemberSet, ReferenceTermInput, ReferenceTermRecord,
    ReferenceVocabularyRecord, ReviewBatchRecord, RevisionRecord, Store, StoreError, StoreResult,
    TermRecord, Tx,
};
use descrit_domain::{
    AnnotateCounts, Asset, AssetFilter, AssetId, AssetStatus, Collection, CollectionId,
    CollectionKind, Deprecation, EntityId, EntityKind, EquivalenceGroupId, Issue, IssueId,
    IssueKind, IssueStatus, IssueSubject, ItemResult, ItemStatus, Job, JobError, JobId, JobItem,
    JobParams, JobStatus, MediaType, Proposal, ProposalId, ProposalKind, ReferenceTermId,
    ResourceClass, Source, TermCategory, TermId, TermTrait, Timestamp, UploadSession,
    UploadSessionId, UploadState, VocabularyId, retryable_item_error_sql, search_fold,
};
use descrit_domain::{
    BatchId, CompileCounts, ExportCounts, FetchProgress, ReviewCounts, UnifyCounts,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::annotation as an;
use crate::batch as bt;
use crate::checkpoint::{Checkpointer, FALLBACK_PAGES};
use crate::entity as en;
use crate::issue as is;
use crate::reference as rf;
use crate::schema::{LOCK_FILE, OpenError, open_writer};

pub struct SqliteStore {
    conn: Mutex<Connection>,
    /// WAL 检查点在后台进行（[`crate::checkpoint`]），写连接的提交不再同步执行检查点
    _checkpointer: Checkpointer,
    /// 数据目录锁：存储（唯一的写入者）存在期间一直持有，进程退出时由系统释放
    _lock: File,
}

impl SqliteStore {
    /// 先锁定数据目录，再打开写连接。另一个进程已打开同一数据目录时返回 `OpenError::InUse`
    /// （在清理临时文件等任何修改之前）。
    pub fn open(path: &Path) -> Result<Self, OpenError> {
        let lock = lock_data_dir(path.parent().unwrap_or(Path::new(".")))?;
        let conn = open_writer(path)?;
        conn.pragma_update(None, "wal_autocheckpoint", FALLBACK_PAGES)?;
        Ok(Self {
            conn: Mutex::new(conn),
            _checkpointer: Checkpointer::start(path).map_err(OpenError::Checkpointer)?,
            _lock: lock,
        })
    }
}

/// 独占锁（Unix 为 flock，Windows 为 LockFileEx），跨平台由标准库实现。
fn lock_data_dir(dir: &Path) -> Result<File, OpenError> {
    let path = dir.join(LOCK_FILE);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|source| OpenError::Lock {
            path: path.clone(),
            source,
        })?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(OpenError::InUse { path }),
        Err(TryLockError::Error(source)) => Err(OpenError::Lock { path, source }),
    }
}

impl Store for SqliteStore {
    fn begin(&self) -> StoreResult<Box<dyn Tx + '_>> {
        // 某个用例在事务中 panic 时锁会被标记为 poisoned；事务已在 SqliteTx 的 Drop 中回滚，
        // 连接本身可以继续使用
        let conn = self.conn.lock().unwrap_or_else(|poisoned| {
            tracing::warn!("writer connection recovered after a panic");
            self.conn.clear_poison();
            let conn = poisoned.into_inner();
            if !conn.is_autocommit() {
                let _ = conn.execute_batch("ROLLBACK");
            }
            conn
        });
        conn.execute_batch("BEGIN IMMEDIATE").map_err(db)?;
        Ok(Box::new(SqliteTx { conn, open: true }))
    }

    fn encode_call(
        &self,
        record: &descrit_domain::CallRecord,
    ) -> StoreResult<descrit_app::EncodedCall> {
        crate::calls::encode(record)
    }
}

pub(crate) struct SqliteTx<'a> {
    pub(crate) conn: MutexGuard<'a, Connection>,
    open: bool,
}

impl Drop for SqliteTx<'_> {
    fn drop(&mut self) {
        if self.open
            && let Err(e) = self.conn.execute_batch("ROLLBACK")
        {
            tracing::error!(error = %e, "rollback failed");
        }
    }
}

fn db(e: rusqlite::Error) -> StoreError {
    StoreError(e.to_string())
}

fn json_err(e: serde_json::Error) -> StoreError {
    StoreError(format!("invalid stored JSON: {e}"))
}

fn ts(t: Timestamp) -> String {
    t.to_rfc3339()
}

fn parse_ts(s: &str) -> rusqlite::Result<Timestamp> {
    Timestamp::parse(s).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn parse_ts_opt(s: Option<String>) -> rusqlite::Result<Option<Timestamp>> {
    s.as_deref().map(parse_ts).transpose()
}

fn conversion(msg: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, msg.into())
}

/// `jobs.progress_json` 的内容。
#[derive(Serialize, Deserialize)]
struct Progress {
    total: Option<u64>,
    done: u64,
    failed: u64,
    skipped: u64,
    added: u64,
    duplicates: u64,
    purged: u64,
    annotate: AnnotateCounts,
    review: ReviewCounts,
    unify: UnifyCounts,
    compile: CompileCounts,
    export: ExportCounts,
    /// 获取任务的状态（其它任务没有这一项）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fetch: Option<FetchProgress>,
}

const JOB_COLUMNS: &str = "job_id, params_json, resource_class, status, subject, progress_json, error, \
     cancel_requested, held, planned, created_at, started_at, finished_at";

fn job_from_row(row: &Row<'_>) -> rusqlite::Result<Job> {
    let text = |i: usize| -> rusqlite::Result<String> { row.get(i) };
    let id = JobId::parse(&text(0)?).map_err(|e| conversion(e.to_string()))?;
    let params: JobParams =
        serde_json::from_str(&text(1)?).map_err(|e| conversion(e.to_string()))?;
    let resource_class =
        ResourceClass::parse(&text(2)?).ok_or_else(|| conversion("resource_class".into()))?;
    let status = JobStatus::parse(&text(3)?).ok_or_else(|| conversion("status".into()))?;
    let progress: Progress =
        serde_json::from_str(&text(5)?).map_err(|e| conversion(e.to_string()))?;
    let error: Option<String> = row.get(6)?;
    let error: Option<JobError> = error
        .map(|e| serde_json::from_str(&e))
        .transpose()
        .map_err(|e| conversion(e.to_string()))?;
    Ok(Job {
        id,
        params,
        resource_class,
        status,
        subject: row.get(4)?,
        total: progress.total,
        done: progress.done,
        failed: progress.failed,
        skipped: progress.skipped,
        added: progress.added,
        duplicates: progress.duplicates,
        purged: progress.purged,
        annotate: progress.annotate,
        review: progress.review,
        unify: progress.unify,
        compile: progress.compile,
        export: progress.export,
        fetch: progress.fetch.unwrap_or_default(),
        error,
        cancel_requested: row.get(7)?,
        held: row.get(8)?,
        planned: row.get(9)?,
        created_at: parse_ts(&text(10)?)?,
        started_at: parse_ts_opt(row.get(11)?)?,
        finished_at: parse_ts_opt(row.get(12)?)?,
    })
}

fn job_values(job: &Job) -> StoreResult<(String, String, Option<String>)> {
    let params = serde_json::to_string(&job.params).map_err(json_err)?;
    let progress = serde_json::to_string(&Progress {
        total: job.total,
        done: job.done,
        failed: job.failed,
        skipped: job.skipped,
        added: job.added,
        duplicates: job.duplicates,
        purged: job.purged,
        annotate: job.annotate,
        review: job.review,
        unify: job.unify,
        compile: job.compile,
        export: job.export,
        fetch: (job.kind() == descrit_domain::JobKind::Fetch).then(|| job.fetch.clone()),
    })
    .map_err(json_err)?;
    let error = job
        .error
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(json_err)?;
    Ok((params, progress, error))
}

fn collection_from_row(row: &Row<'_>) -> rusqlite::Result<Collection> {
    let id: String = row.get(0)?;
    let kind: String = row.get(2)?;
    let parent: Option<String> = row.get(3)?;
    let filter: Option<String> = row.get(4)?;
    let created: String = row.get(5)?;
    Ok(Collection {
        id: CollectionId::parse(&id).map_err(|e| conversion(e.to_string()))?,
        name: row.get(1)?,
        kind: CollectionKind::parse(&kind).ok_or_else(|| conversion("kind".into()))?,
        parent_id: parent
            .map(|p| CollectionId::parse(&p))
            .transpose()
            .map_err(|e| conversion(e.to_string()))?,
        filter: filter
            .map(|f| serde_json::from_str::<AssetFilter>(&f))
            .transpose()
            .map_err(|e| conversion(e.to_string()))?,
        created_at: parse_ts(&created)?,
    })
}

fn upload_from_row(row: &Row<'_>) -> rusqlite::Result<UploadSession> {
    let id: String = row.get(0)?;
    let job: String = row.get(1)?;
    let state: String = row.get(2)?;
    let created: String = row.get(3)?;
    let last: String = row.get(4)?;
    Ok(UploadSession {
        id: UploadSessionId::parse(&id).map_err(|e| conversion(e.to_string()))?,
        job_id: JobId::parse(&job).map_err(|e| conversion(e.to_string()))?,
        state: UploadState::parse(&state).ok_or_else(|| conversion("state".into()))?,
        created_at: parse_ts(&created)?,
        last_activity_at: parse_ts(&last)?,
    })
}

fn parse_asset_id(s: String) -> rusqlite::Result<AssetId> {
    AssetId::parse(&s).map_err(|e| conversion(e.to_string()))
}

impl Tx for SqliteTx<'_> {
    fn commit(mut self: Box<Self>) -> StoreResult<()> {
        self.conn.execute_batch("COMMIT").map_err(db)?;
        self.open = false;
        Ok(())
    }

    fn asset_status(&mut self, id: &AssetId) -> StoreResult<Option<AssetStatus>> {
        let status: Option<String> = self
            .conn
            .prepare_cached("SELECT status FROM assets WHERE asset_id = ?1")
            .and_then(|mut st| st.query_row([id.as_str()], |r| r.get(0)).optional())
            .map_err(db)?;
        Ok(status.and_then(|s| AssetStatus::parse(&s)))
    }

    fn insert_asset(&mut self, a: &Asset) -> StoreResult<bool> {
        let n = self
            .conn
            .prepare_cached(
                "INSERT OR IGNORE INTO assets (asset_id, kind, mime, byte_size, width, height, origin, status, title, title_fold, imported_at)
                 VALUES (?1, 'image', ?2, ?3, ?4, ?5, ?6, 'active', ?7, ?8, ?9)",
            )
            .and_then(|mut st| {
                st.execute(params![
                    a.id.as_str(),
                    a.media.mime(),
                    a.byte_size as i64,
                    a.width,
                    a.height,
                    a.origin.as_str(),
                    a.title,
                    search_fold(&a.title),
                    ts(a.imported_at)
                ])
            })
            .map_err(db)?;
        Ok(n == 1)
    }

    fn insert_source(&mut self, s: &Source) -> StoreResult<()> {
        self.conn
            .prepare_cached(
                "INSERT INTO sources (source_id, asset_id, importer, original_name, name_fold, original_path, fetched_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )
            .and_then(|mut st| {
                st.execute(params![
                    s.id.to_string(),
                    s.asset_id.as_str(),
                    s.importer,
                    s.original_name,
                    search_fold(&s.original_name),
                    s.original_path,
                    ts(s.fetched_at)
                ])
            })
            .map_err(db)?;
        Ok(())
    }

    fn set_asset_title(&mut self, id: &AssetId, title: &str) -> StoreResult<bool> {
        let n = self
            .conn
            .execute(
                "UPDATE assets SET title = ?2, title_fold = ?3 WHERE asset_id = ?1",
                params![id.as_str(), title, search_fold(title)],
            )
            .map_err(db)?;
        Ok(n == 1)
    }

    fn set_asset_status(
        &mut self,
        ids: &[AssetId],
        from: AssetStatus,
        to: AssetStatus,
        at: Timestamp,
    ) -> StoreResult<Vec<AssetId>> {
        let trashed_at = (to == AssetStatus::Trashed).then(|| ts(at));
        let mut st = self
            .conn
            .prepare_cached("UPDATE assets SET status = ?2, trashed_at = ?3 WHERE asset_id = ?1 AND status = ?4")
            .map_err(db)?;
        let mut changed = Vec::new();
        for id in ids {
            if st
                .execute(params![id.as_str(), to.as_str(), trashed_at, from.as_str()])
                .map_err(db)?
                == 1
            {
                changed.push(id.clone());
            }
        }
        Ok(changed)
    }

    fn trashed_assets(&mut self) -> StoreResult<Vec<(AssetId, String)>> {
        let mut st = self
            .conn
            .prepare("SELECT asset_id, title FROM assets WHERE status = 'trashed' ORDER BY trashed_at, asset_id")
            .map_err(db)?;
        let rows = st
            .query_map([], |r| Ok((parse_asset_id(r.get(0)?)?, r.get(1)?)))
            .map_err(db)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db)?;
        Ok(rows)
    }

    fn delete_asset(&mut self, id: &AssetId) -> StoreResult<()> {
        an::delete_baseline_data(&self.conn, id)?;
        // 快照条目由触发器 assets_snapshot_purge 标为 purged（冻结的文档仍被它们引用，上面的回收跳过它们）
        for sql in [
            "DELETE FROM dataset_members WHERE rid = (SELECT rid FROM assets WHERE asset_id = ?1)",
            "DELETE FROM collection_members WHERE asset_id = ?1",
            "DELETE FROM sources WHERE asset_id = ?1",
            "DELETE FROM annotation_calls WHERE asset_id = ?1",
            "DELETE FROM annotation_call_replacements WHERE asset_id = ?1",
            "DELETE FROM assets WHERE asset_id = ?1",
        ] {
            self.conn
                .prepare_cached(sql)
                .and_then(|mut st| st.execute([id.as_str()]))
                .map_err(db)?;
        }
        Ok(())
    }

    fn asset_media(&mut self, id: &AssetId) -> StoreResult<Option<(MediaType, AssetStatus)>> {
        let row: Option<(String, String)> = self
            .conn
            .prepare_cached("SELECT mime, status FROM assets WHERE asset_id = ?1")
            .and_then(|mut st| {
                st.query_row([id.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()
            })
            .map_err(db)?;
        row.map(|(mime, status)| {
            Ok((
                MediaType::from_mime(&mime).ok_or_else(|| StoreError(format!("mime {mime}")))?,
                AssetStatus::parse(&status)
                    .ok_or_else(|| StoreError(format!("status {status}")))?,
            ))
        })
        .transpose()
    }

    fn active_asset_titles(&mut self, ids: &[AssetId]) -> StoreResult<Vec<(AssetId, String)>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT title FROM assets WHERE asset_id = ?1 AND status = 'active'")
            .map_err(db)?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(title) = st
                .query_row([id.as_str()], |r| r.get::<_, String>(0))
                .optional()
                .map_err(db)?
            {
                out.push((id.clone(), title));
            }
        }
        Ok(out)
    }

    fn has_smart_collections(&mut self) -> StoreResult<bool> {
        self.conn
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM collections WHERE kind = 'smart')")
            .and_then(|mut st| st.query_row([], |r| r.get(0)))
            .map_err(db)
    }

    fn collection(&mut self, id: CollectionId) -> StoreResult<Option<Collection>> {
        self.conn
            .prepare_cached(
                "SELECT collection_id, name, kind, parent_id, query_json, created_at FROM collections WHERE collection_id = ?1",
            )
            .and_then(|mut st| st.query_row([id.to_string()], collection_from_row).optional())
            .map_err(db)
    }

    fn collection_parents(&mut self) -> StoreResult<HashMap<CollectionId, Option<CollectionId>>> {
        let mut st = self
            .conn
            .prepare("SELECT collection_id, parent_id FROM collections")
            .map_err(db)?;
        let rows = st
            .query_map([], |r| {
                let id: String = r.get(0)?;
                let parent: Option<String> = r.get(1)?;
                Ok((id, parent))
            })
            .map_err(db)?;
        let mut out = HashMap::new();
        for row in rows {
            let (id, parent) = row.map_err(db)?;
            let id = CollectionId::parse(&id).map_err(|e| StoreError(e.to_string()))?;
            let parent = parent
                .map(|p| CollectionId::parse(&p))
                .transpose()
                .map_err(|e| StoreError(e.to_string()))?;
            out.insert(id, parent);
        }
        Ok(out)
    }

    fn insert_collection(&mut self, c: &Collection) -> StoreResult<()> {
        let filter = c
            .filter
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(json_err)?;
        self.conn
            .execute(
                "INSERT INTO collections (collection_id, name, kind, parent_id, query_json, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    c.id.to_string(),
                    c.name,
                    c.kind.as_str(),
                    c.parent_id.map(|p| p.to_string()),
                    filter,
                    ts(c.created_at)
                ],
            )
            .map_err(db)?;
        Ok(())
    }

    fn update_collection(&mut self, c: &Collection) -> StoreResult<()> {
        let filter = c
            .filter
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(json_err)?;
        self.conn
            .execute(
                "UPDATE collections SET name = ?2, parent_id = ?3, query_json = ?4 WHERE collection_id = ?1",
                params![c.id.to_string(), c.name, c.parent_id.map(|p| p.to_string()), filter],
            )
            .map_err(db)?;
        Ok(())
    }

    fn delete_collection(&mut self, id: CollectionId) -> StoreResult<()> {
        // 子集合与成员关系由外键 ON DELETE CASCADE 一并删除
        self.conn
            .execute(
                "DELETE FROM collections WHERE collection_id = ?1",
                [id.to_string()],
            )
            .map_err(db)?;
        Ok(())
    }

    fn add_members(
        &mut self,
        id: CollectionId,
        assets: &[AssetId],
        at: Timestamp,
    ) -> StoreResult<Vec<AssetId>> {
        let mut st = self
            .conn
            .prepare_cached(
                "INSERT OR IGNORE INTO collection_members (collection_id, asset_id, added_at)
                 SELECT ?1, asset_id, ?3 FROM assets WHERE asset_id = ?2",
            )
            .map_err(db)?;
        let (cid, at) = (id.to_string(), ts(at));
        let mut added = Vec::new();
        for a in assets {
            if st.execute(params![cid, a.as_str(), at]).map_err(db)? == 1 {
                added.push(a.clone());
            }
        }
        Ok(added)
    }

    fn remove_members(
        &mut self,
        id: CollectionId,
        assets: &[AssetId],
    ) -> StoreResult<Vec<AssetId>> {
        let mut st = self
            .conn
            .prepare_cached(
                "DELETE FROM collection_members WHERE collection_id = ?1 AND asset_id = ?2",
            )
            .map_err(db)?;
        let cid = id.to_string();
        let mut removed = Vec::new();
        for a in assets {
            if st.execute(params![cid, a.as_str()]).map_err(db)? == 1 {
                removed.push(a.clone());
            }
        }
        Ok(removed)
    }

    fn insert_job(&mut self, job: &Job) -> StoreResult<()> {
        let (params_json, progress, error) = job_values(job)?;
        self.conn
            .execute(
                &format!("INSERT INTO jobs (kind, {JOB_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)"),
                params![
                    job.kind().as_str(),
                    job.id.to_string(),
                    params_json,
                    job.resource_class.as_str(),
                    job.status.as_str(),
                    job.subject,
                    progress,
                    error,
                    job.cancel_requested,
                    job.held,
                    job.planned,
                    ts(job.created_at),
                    job.started_at.map(ts),
                    job.finished_at.map(ts)
                ],
            )
            .map_err(db)?;
        Ok(())
    }

    fn job(&mut self, id: JobId) -> StoreResult<Option<Job>> {
        self.conn
            .prepare_cached(&format!("SELECT {JOB_COLUMNS} FROM jobs WHERE job_id = ?1"))
            .and_then(|mut st| st.query_row([id.to_string()], job_from_row).optional())
            .map_err(db)
    }

    fn update_job(&mut self, job: &Job) -> StoreResult<()> {
        let (params_json, progress, error) = job_values(job)?;
        self.conn
            .prepare_cached(
                "UPDATE jobs SET params_json = ?2, status = ?3, subject = ?4, progress_json = ?5, error = ?6,
                   cancel_requested = ?7, held = ?8, planned = ?9, started_at = ?10, finished_at = ?11
                 WHERE job_id = ?1",
            )
            .and_then(|mut st| {
                st.execute(params![
                    job.id.to_string(),
                    params_json,
                    job.status.as_str(),
                    job.subject,
                    progress,
                    error,
                    job.cancel_requested,
                    job.held,
                    job.planned,
                    job.started_at.map(ts),
                    job.finished_at.map(ts)
                ])
            })
            .map_err(db)?;
        Ok(())
    }

    fn jobs_with_status(&mut self, status: JobStatus) -> StoreResult<Vec<Job>> {
        let mut st = self
            .conn
            .prepare(&format!(
                "SELECT {JOB_COLUMNS} FROM jobs WHERE status = ?1 ORDER BY created_at, job_id"
            ))
            .map_err(db)?;
        let jobs = st
            .query_map([status.as_str()], job_from_row)
            .map_err(db)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db)?;
        Ok(jobs)
    }

    fn runnable_jobs(&mut self) -> StoreResult<Vec<Job>> {
        let mut st = self
            .conn
            .prepare_cached(&format!(
                "SELECT {JOB_COLUMNS} FROM jobs WHERE status = 'queued' AND held = 0 ORDER BY created_at, job_id"
            ))
            .map_err(db)?;
        let jobs = st
            .query_map([], job_from_row)
            .map_err(db)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db)?;
        Ok(jobs)
    }

    fn delete_job(&mut self, id: JobId) -> StoreResult<()> {
        // 任务项与上传会话由外键 ON DELETE CASCADE 一并删除；编译运行与导出记录的 job_id 改为 NULL
        for sql in [
            "UPDATE compile_runs SET job_id = NULL WHERE job_id = ?1",
            "UPDATE exports SET job_id = NULL WHERE job_id = ?1",
            "DELETE FROM jobs WHERE job_id = ?1",
        ] {
            self.conn.execute(sql, [id.to_string()]).map_err(db)?;
        }
        Ok(())
    }

    fn insert_items(&mut self, job: JobId, items: &[JobItem]) -> StoreResult<u64> {
        let jid = job.to_string();
        let mut seq: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM job_items WHERE job_id = ?1",
                [&jid],
                |r| r.get(0),
            )
            .map_err(db)?;
        let mut st = self
            .conn
            .prepare_cached(
                "INSERT OR IGNORE INTO job_items (job_id, item_key, seq, label, status) VALUES (?1, ?2, ?3, ?4, 'pending')",
            )
            .map_err(db)?;
        let mut inserted = 0;
        for item in items {
            seq += 1;
            inserted += st
                .execute(params![jid, item.key, seq, item.label])
                .map_err(db)? as u64;
        }
        Ok(inserted)
    }

    fn next_pending_item(&mut self, job: JobId) -> StoreResult<Option<JobItem>> {
        self.conn
            .prepare_cached(
                "SELECT item_key, label FROM job_items WHERE job_id = ?1 AND status = 'pending' AND status <> 'done' ORDER BY seq LIMIT 1",
            )
            .and_then(|mut st| {
                st.query_row([job.to_string()], |r| Ok(JobItem { key: r.get(0)?, label: r.get(1)? })).optional()
            })
            .map_err(db)
    }

    fn set_item_result(&mut self, job: JobId, key: &str, result: &ItemResult) -> StoreResult<()> {
        let (error, asset_id) = match result {
            ItemResult::Done { asset_id, .. } => {
                (None, asset_id.as_ref().map(|a| a.as_str().to_string()))
            }
            ItemResult::Failed(e) => (Some(serde_json::to_string(e).map_err(json_err)?), None),
            ItemResult::Skipped => (None, None),
        };
        self.conn
            .prepare_cached("UPDATE job_items SET status = ?3, error = ?4, asset_id = ?5 WHERE job_id = ?1 AND item_key = ?2")
            .and_then(|mut st| st.execute(params![job.to_string(), key, result.status().as_str(), error, asset_id]))
            .map_err(db)?;
        Ok(())
    }

    fn reset_failed_items(&mut self, job: JobId) -> StoreResult<u64> {
        let n = self
            .conn
            .execute(
                &format!(
                    "UPDATE job_items SET status = 'pending', error = NULL
                     WHERE job_id = ?1 AND status = 'failed' AND status <> 'done' AND {}",
                    retryable_item_error_sql("(SELECT kind FROM jobs WHERE job_id = ?1)", "error")
                ),
                [job.to_string()],
            )
            .map_err(db)?;
        Ok(n as u64)
    }

    fn item_states(&mut self, job: JobId) -> StoreResult<Vec<ItemState>> {
        let mut st = self
            .conn
            .prepare_cached(
                "SELECT item_key, status, error FROM job_items WHERE job_id = ?1 ORDER BY seq",
            )
            .map_err(db)?;
        let mut rows = st.query([job.to_string()]).map_err(db)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(db)? {
            let status: String = row.get(1).map_err(db)?;
            let error: Option<String> = row.get(2).map_err(db)?;
            let error = error
                .map(|e| serde_json::from_str::<JobError>(&e).map(|e| e.code))
                .transpose()
                .map_err(json_err)?;
            out.push(ItemState {
                key: row.get(0).map_err(db)?,
                status: ItemStatus::parse(&status)
                    .ok_or_else(|| StoreError(format!("item status {status}")))?,
                error,
            });
        }
        Ok(out)
    }

    fn reset_skipped_items(&mut self, job: JobId) -> StoreResult<u64> {
        let n = self
            .conn
            .execute(
                "UPDATE job_items SET status = 'pending' WHERE job_id = ?1 AND status = 'skipped' AND status <> 'done'",
                [job.to_string()],
            )
            .map_err(db)?;
        Ok(n as u64)
    }

    fn reset_done_item(&mut self, job: JobId, key: &str) -> StoreResult<bool> {
        let n = self
            .conn
            .execute(
                "UPDATE job_items SET status = 'pending', error = NULL, asset_id = NULL
                  WHERE job_id = ?1 AND item_key = ?2 AND status = 'done'",
                params![job.to_string(), key],
            )
            .map_err(db)?;
        Ok(n > 0)
    }

    fn skip_pending_items(&mut self, job: JobId) -> StoreResult<u64> {
        let n = self
            .conn
            .execute(
                "UPDATE job_items SET status = 'skipped' WHERE job_id = ?1 AND status = 'pending' AND status <> 'done'",
                [job.to_string()],
            )
            .map_err(db)?;
        Ok(n as u64)
    }

    fn next_pending_items(&mut self, job: JobId, limit: usize) -> StoreResult<Vec<JobItem>> {
        let mut st = self
            .conn
            .prepare_cached(
                "SELECT item_key, label FROM job_items WHERE job_id = ?1 AND status = 'pending' AND status <> 'done' ORDER BY seq LIMIT ?2",
            )
            .map_err(db)?;
        let items = st
            .query_map(params![job.to_string(), limit as i64], |r| {
                Ok(JobItem {
                    key: r.get(0)?,
                    label: r.get(1)?,
                })
            })
            .map_err(db)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db)?;
        Ok(items)
    }

    fn item_count(&mut self, job: JobId) -> StoreResult<u64> {
        let n: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM job_items WHERE job_id = ?1",
                [job.to_string()],
                |r| r.get(0),
            )
            .map_err(db)?;
        Ok(n as u64)
    }

    fn insert_upload(&mut self, s: &UploadSession) -> StoreResult<()> {
        self.conn
            .execute(
                "INSERT INTO upload_sessions (session_id, job_id, state, created_at, last_activity_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![s.id.to_string(), s.job_id.to_string(), s.state.as_str(), ts(s.created_at), ts(s.last_activity_at)],
            )
            .map_err(db)?;
        Ok(())
    }

    fn upload(&mut self, id: UploadSessionId) -> StoreResult<Option<UploadSession>> {
        self.conn
            .prepare_cached(
                "SELECT session_id, job_id, state, created_at, last_activity_at FROM upload_sessions WHERE session_id = ?1",
            )
            .and_then(|mut st| st.query_row([id.to_string()], upload_from_row).optional())
            .map_err(db)
    }

    fn update_upload(&mut self, s: &UploadSession) -> StoreResult<()> {
        self.conn
            .execute(
                "UPDATE upload_sessions SET state = ?2, last_activity_at = ?3 WHERE session_id = ?1",
                params![s.id.to_string(), s.state.as_str(), ts(s.last_activity_at)],
            )
            .map_err(db)?;
        Ok(())
    }

    fn open_uploads(&mut self) -> StoreResult<Vec<UploadSession>> {
        let mut st = self
            .conn
            .prepare(
                "SELECT session_id, job_id, state, created_at, last_activity_at FROM upload_sessions WHERE state = 'open'",
            )
            .map_err(db)?;
        let rows = st
            .query_map([], upload_from_row)
            .map_err(db)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db)?;
        Ok(rows)
    }

    fn term(&mut self, id: TermId) -> StoreResult<Option<TermRecord>> {
        an::term(&self.conn, id)
    }

    fn term_by_name(&mut self, name: &str) -> StoreResult<Option<TermRecord>> {
        an::term_by_name(&self.conn, name)
    }

    fn term_by_alias(&mut self, alias: &str) -> StoreResult<Option<TermRecord>> {
        an::term_by_alias(&self.conn, alias)
    }

    fn terms_by_near_key(&mut self, key: &str) -> StoreResult<Vec<(TermRecord, Option<String>)>> {
        an::terms_by_near_key(&self.conn, key)
    }

    fn insert_term(
        &mut self,
        name: &str,
        category: TermCategory,
        traits: &[TermTrait],
    ) -> StoreResult<TermId> {
        an::insert_term(&self.conn, name, category, traits)
    }

    fn update_term(
        &mut self,
        id: TermId,
        category: TermCategory,
        traits: &[TermTrait],
    ) -> StoreResult<()> {
        an::update_term(&self.conn, id, category, traits)
    }

    fn set_term_localizable(&mut self, id: TermId, value: Option<bool>) -> StoreResult<()> {
        an::set_term_localizable(&self.conn, id, value)
    }

    fn term_aliases(&mut self, id: TermId) -> StoreResult<Vec<String>> {
        an::term_aliases(&self.conn, id)
    }

    fn insert_alias(&mut self, alias: &str, term: TermId) -> StoreResult<()> {
        an::insert_alias(&self.conn, alias, term)
    }

    fn delete_alias(&mut self, alias: &str, term: TermId) -> StoreResult<bool> {
        an::delete_alias(&self.conn, alias, term)
    }

    fn set_implications(&mut self, term: TermId, implied: &[TermId]) -> StoreResult<()> {
        an::set_implications(&self.conn, term, implied)
    }

    fn implied_terms(&mut self, term: TermId) -> StoreResult<Vec<TermId>> {
        an::implied_terms(&self.conn, term)
    }

    fn set_term_deprecation(&mut self, id: TermId, deprecation: Deprecation) -> StoreResult<()> {
        an::set_term_deprecation(&self.conn, id, deprecation)
    }

    fn terms_replaced_by(&mut self, id: TermId) -> StoreResult<Vec<TermId>> {
        an::terms_replaced_by(&self.conn, id)
    }

    fn set_term_mirror(&mut self, id: TermId, mirror_of: Option<TermId>) -> StoreResult<()> {
        an::set_term_mirror(&self.conn, id, mirror_of)
    }

    fn unknown_terms(&mut self) -> StoreResult<Vec<TermRecord>> {
        an::unknown_terms(&self.conn)
    }

    fn term_usage(&mut self, id: TermId) -> StoreResult<u64> {
        an::term_usage(&self.conn, id)
    }

    fn reference_vocabularies(&mut self) -> StoreResult<Vec<ReferenceVocabularyRecord>> {
        rf::reference_vocabularies(&self.conn)
    }

    fn reference_vocabulary(
        &mut self,
        id: VocabularyId,
    ) -> StoreResult<Option<ReferenceVocabularyRecord>> {
        rf::reference_vocabulary(&self.conn, id)
    }

    fn insert_reference_vocabulary(&mut self, v: &ReferenceVocabularyRecord) -> StoreResult<()> {
        rf::insert_reference_vocabulary(&self.conn, v)
    }

    fn update_reference_vocabulary(&mut self, v: &ReferenceVocabularyRecord) -> StoreResult<()> {
        rf::update_reference_vocabulary(&self.conn, v)
    }

    fn delete_reference_vocabulary(&mut self, id: VocabularyId) -> StoreResult<()> {
        rf::delete_reference_vocabulary(&self.conn, id)
    }

    fn insert_reference_terms(
        &mut self,
        vocabulary: VocabularyId,
        terms: &[ReferenceTermInput],
    ) -> StoreResult<()> {
        rf::insert_reference_terms(&self.conn, vocabulary, terms)
    }

    fn reference_terms_of(
        &mut self,
        vocabulary: VocabularyId,
    ) -> StoreResult<Vec<ReferenceTermRecord>> {
        rf::reference_terms_of(&self.conn, vocabulary)
    }

    fn reference_term(&mut self, id: ReferenceTermId) -> StoreResult<Option<ReferenceTermRecord>> {
        rf::reference_term(&self.conn, id)
    }

    fn update_reference_term(
        &mut self,
        id: ReferenceTermId,
        source_category: &str,
        count: Option<u64>,
    ) -> StoreResult<()> {
        rf::update_reference_term(&self.conn, id, source_category, count)
    }

    fn delete_reference_terms(&mut self, ids: &[ReferenceTermId]) -> StoreResult<()> {
        rf::delete_reference_terms(&self.conn, ids)
    }

    fn reference_terms_named(
        &mut self,
        name: &str,
        vocabularies: &[VocabularyId],
    ) -> StoreResult<Vec<ReferenceTermRecord>> {
        rf::reference_terms_named(&self.conn, name, vocabularies)
    }

    fn unknown_term_references(
        &mut self,
        vocabularies: &[VocabularyId],
    ) -> StoreResult<Vec<(TermId, ReferenceTermRecord)>> {
        rf::unknown_term_references(&self.conn, vocabularies)
    }

    fn equivalence_group_of(
        &mut self,
        member: MemberRef,
    ) -> StoreResult<Option<EquivalenceGroupId>> {
        rf::equivalence_group_of(&self.conn, member)
    }

    fn equivalence_members(&mut self, group: EquivalenceGroupId) -> StoreResult<Vec<MemberRef>> {
        rf::equivalence_members(&self.conn, group)
    }

    fn insert_equivalence_group(
        &mut self,
        group: EquivalenceGroupId,
        at: Timestamp,
    ) -> StoreResult<()> {
        rf::insert_equivalence_group(&self.conn, group, at)
    }

    fn insert_equivalence_member(
        &mut self,
        group: EquivalenceGroupId,
        member: MemberRef,
    ) -> StoreResult<()> {
        rf::insert_equivalence_member(&self.conn, group, member)
    }

    fn delete_equivalence_member(&mut self, member: MemberRef) -> StoreResult<bool> {
        rf::delete_equivalence_member(&self.conn, member)
    }

    fn delete_equivalence_group(&mut self, group: EquivalenceGroupId) -> StoreResult<()> {
        rf::delete_equivalence_group(&self.conn, group)
    }

    fn touch_equivalence_group(
        &mut self,
        group: EquivalenceGroupId,
        at: Timestamp,
    ) -> StoreResult<()> {
        rf::touch_equivalence_group(&self.conn, group, at)
    }

    fn library_equivalents(&mut self, reference: ReferenceTermId) -> StoreResult<Vec<TermRecord>> {
        rf::library_equivalents(&self.conn, reference)
    }

    fn equivalence_members_in(
        &mut self,
        vocabulary: VocabularyId,
    ) -> StoreResult<Vec<ReferenceTermId>> {
        rf::equivalence_members_in(&self.conn, vocabulary)
    }

    fn entity(&mut self, id: EntityId) -> StoreResult<Option<EntityRecord>> {
        en::entity(&self.conn, id)
    }

    fn entity_named(&mut self, kind: EntityKind, name: &str) -> StoreResult<Option<EntityRecord>> {
        en::entity_named(&self.conn, kind, name)
    }

    fn insert_entity(&mut self, entity: &EntityRecord) -> StoreResult<()> {
        en::insert_entity(&self.conn, entity)
    }

    fn update_entity(&mut self, entity: &EntityRecord) -> StoreResult<()> {
        en::update_entity(&self.conn, entity)
    }

    fn delete_entity(&mut self, id: EntityId) -> StoreResult<()> {
        en::delete_entity(&self.conn, id)
    }

    fn entity_terms(&mut self, id: EntityId) -> StoreResult<Vec<TermId>> {
        en::entity_terms(&self.conn, id)
    }

    fn set_term_entity(&mut self, term: TermId, entity: Option<EntityId>) -> StoreResult<()> {
        en::set_term_entity(&self.conn, term, entity)
    }

    fn entity_intrinsics(&mut self, id: EntityId) -> StoreResult<Vec<TermId>> {
        en::entity_intrinsics(&self.conn, id)
    }

    fn set_entity_intrinsics(&mut self, id: EntityId, terms: &[TermId]) -> StoreResult<()> {
        en::set_entity_intrinsics(&self.conn, id, terms)
    }

    fn issue(&mut self, id: IssueId) -> StoreResult<Option<Issue>> {
        is::issue(&self.conn, id)
    }

    fn current_issue(
        &mut self,
        kind: IssueKind,
        subject: &IssueSubject,
    ) -> StoreResult<Option<Issue>> {
        is::current_issue(&self.conn, kind, subject)
    }

    fn insert_issue(&mut self, issue: &Issue) -> StoreResult<()> {
        is::insert_issue(&self.conn, issue)
    }

    fn update_issue(&mut self, issue: &Issue) -> StoreResult<()> {
        is::update_issue(&self.conn, issue)
    }

    fn issues_with_status(
        &mut self,
        kinds: &[IssueKind],
        status: IssueStatus,
    ) -> StoreResult<Vec<Issue>> {
        is::issues_with_status(&self.conn, kinds, status)
    }

    fn delete_issues_of(&mut self, kind: IssueKind, subject: &IssueSubject) -> StoreResult<u64> {
        is::delete_issues_of(&self.conn, kind, subject)
    }

    fn entry_candidates(&mut self, ids: &[AssetId]) -> StoreResult<Vec<EntryCandidate>> {
        bt::entry_candidates(&self.conn, ids)
    }

    fn insert_review_batch(&mut self, batch: &ReviewBatchRecord) -> StoreResult<()> {
        bt::insert_review_batch(&self.conn, batch)
    }

    fn review_batch(&mut self, id: BatchId) -> StoreResult<Option<ReviewBatchRecord>> {
        bt::review_batch(&self.conn, id)
    }

    fn update_review_batch(&mut self, batch: &ReviewBatchRecord) -> StoreResult<()> {
        bt::update_review_batch(&self.conn, batch)
    }

    fn insert_batch_members(&mut self, members: &[BatchMemberRecord]) -> StoreResult<()> {
        bt::insert_batch_members(&self.conn, members)
    }

    fn batch_member(
        &mut self,
        batch: BatchId,
        asset: &AssetId,
    ) -> StoreResult<Option<BatchMemberRecord>> {
        bt::batch_member(&self.conn, batch, asset)
    }

    fn update_batch_member(&mut self, member: &BatchMemberRecord) -> StoreResult<()> {
        bt::update_batch_member(&self.conn, member)
    }

    fn pending_memberships(&mut self, asset: &AssetId) -> StoreResult<Vec<BatchId>> {
        bt::pending_memberships(&self.conn, asset)
    }

    fn batch_task_members(
        &mut self,
        batch: BatchId,
        set: MemberSet,
    ) -> StoreResult<Vec<(AssetId, String)>> {
        bt::batch_task_members(&self.conn, batch, set)
    }

    fn set_baseline_state(&mut self, state: &BaselineState) -> StoreResult<()> {
        bt::set_baseline_state(&self.conn, state)
    }

    fn insert_baseline(&mut self, asset: &AssetId, content_hash: &str) -> StoreResult<()> {
        an::insert_baseline(&self.conn, asset, content_hash)
    }

    fn baseline(&mut self, asset: &AssetId) -> StoreResult<Option<BaselineRecord>> {
        an::baseline(&self.conn, asset)
    }

    fn insert_blob(&mut self, hash: &str, body: &str) -> StoreResult<()> {
        an::insert_blob(&self.conn, hash, body)
    }

    fn blob(&mut self, hash: &str) -> StoreResult<Option<String>> {
        an::blob(&self.conn, hash)
    }

    fn delete_unreferenced_blob(&mut self, hash: &str) -> StoreResult<bool> {
        an::delete_unreferenced_blob(&self.conn, hash)
    }

    fn revision(&mut self, asset: &AssetId, revision: u64) -> StoreResult<Option<RevisionRecord>> {
        an::revision(&self.conn, asset, revision)
    }

    fn insert_revision(&mut self, revision: &RevisionRecord) -> StoreResult<()> {
        an::insert_revision(&self.conn, revision)
    }

    fn write_baseline(&mut self, write: &BaselineWrite) -> StoreResult<()> {
        an::write_baseline(&self.conn, write)
    }

    fn baseline_term_ids(&mut self, asset: &AssetId) -> StoreResult<Vec<TermId>> {
        an::baseline_term_ids(&self.conn, asset)
    }

    fn assets_with_terms(&mut self, terms: &[TermId]) -> StoreResult<Vec<(AssetId, String)>> {
        an::assets_with_terms(&self.conn, terms)
    }

    fn proposal(&mut self, id: ProposalId) -> StoreResult<Option<Proposal>> {
        an::proposal(&self.conn, id)
    }

    fn pending_proposals(&mut self, asset: &AssetId) -> StoreResult<Vec<Proposal>> {
        an::pending_proposals(&self.conn, asset)
    }

    fn pending_proposal_count(&mut self, asset: &AssetId) -> StoreResult<u64> {
        an::pending_proposal_count(&self.conn, asset)
    }

    fn latest_proposal(
        &mut self,
        asset: &AssetId,
        provider: &str,
        kind: ProposalKind,
    ) -> StoreResult<Option<Proposal>> {
        an::latest_proposal(&self.conn, asset, provider, kind)
    }

    fn insert_proposal(&mut self, proposal: &Proposal) -> StoreResult<()> {
        an::insert_proposal(&self.conn, proposal)
    }

    fn update_proposal(&mut self, proposal: &Proposal) -> StoreResult<()> {
        an::update_proposal(&self.conn, proposal)
    }

    fn setting(&mut self, key: &str) -> StoreResult<Option<String>> {
        an::setting(&self.conn, key)
    }

    fn set_setting(&mut self, key: &str, value_json: &str) -> StoreResult<()> {
        an::set_setting(&self.conn, key, value_json)
    }

    fn llm_providers(&mut self) -> StoreResult<Vec<descrit_app::LlmProviderRecord>> {
        crate::remote::llm_providers(&self.conn)
    }

    fn llm_provider(&mut self, name: &str) -> StoreResult<Option<descrit_app::LlmProviderRecord>> {
        crate::remote::llm_provider(&self.conn, name)
    }

    fn put_llm_provider(&mut self, provider: &descrit_app::LlmProviderRecord) -> StoreResult<()> {
        crate::remote::put_llm_provider(&self.conn, provider)
    }

    fn delete_llm_provider(&mut self, name: &str) -> StoreResult<bool> {
        crate::remote::delete_llm_provider(&self.conn, name)
    }

    fn region_providers(&mut self) -> StoreResult<Vec<descrit_app::RegionProviderRecord>> {
        crate::remote::region_providers(&self.conn)
    }

    fn region_provider(
        &mut self,
        name: &str,
    ) -> StoreResult<Option<descrit_app::RegionProviderRecord>> {
        crate::remote::region_provider(&self.conn, name)
    }

    fn put_region_provider(
        &mut self,
        provider: &descrit_app::RegionProviderRecord,
    ) -> StoreResult<()> {
        crate::remote::put_region_provider(&self.conn, provider)
    }

    fn delete_region_provider(&mut self, name: &str) -> StoreResult<bool> {
        crate::remote::delete_region_provider(&self.conn, name)
    }

    fn prompt_presets(
        &mut self,
        purpose: Option<descrit_domain::prompt::PromptPurpose>,
    ) -> StoreResult<Vec<descrit_domain::prompt::PromptPreset>> {
        crate::prompts::presets(&self.conn, purpose)
    }

    fn prompt_preset(
        &mut self,
        id: descrit_domain::UserPresetId,
    ) -> StoreResult<Option<descrit_domain::prompt::PromptPreset>> {
        crate::prompts::preset(&self.conn, id)
    }

    fn put_prompt_preset(
        &mut self,
        preset: &descrit_domain::prompt::PromptPreset,
    ) -> StoreResult<()> {
        crate::prompts::put_preset(&self.conn, preset)
    }

    fn delete_prompt_preset(&mut self, id: descrit_domain::UserPresetId) -> StoreResult<bool> {
        crate::prompts::delete_preset(&self.conn, id)
    }

    fn prompt_versions(
        &mut self,
        id: descrit_domain::UserPresetId,
    ) -> StoreResult<Vec<descrit_domain::prompt::PromptVersion>> {
        crate::prompts::versions(&self.conn, id, None)
    }

    fn latest_prompt_version(
        &mut self,
        id: descrit_domain::UserPresetId,
    ) -> StoreResult<Option<descrit_domain::prompt::PromptVersion>> {
        Ok(crate::prompts::versions(&self.conn, id, Some(1))?
            .into_iter()
            .next())
    }

    fn prompt_version(
        &mut self,
        id: descrit_domain::UserPresetId,
        version: u32,
    ) -> StoreResult<Option<descrit_domain::prompt::PromptVersion>> {
        crate::prompts::version(&self.conn, id, version)
    }

    fn insert_prompt_version(
        &mut self,
        id: descrit_domain::UserPresetId,
        version: &descrit_domain::prompt::PromptVersion,
    ) -> StoreResult<()> {
        crate::prompts::insert_version(&self.conn, id, version)
    }

    fn put_annotation_call(&mut self, call: &descrit_app::EncodedCall) -> StoreResult<()> {
        crate::calls::put(&self.conn, call)
    }

    fn annotation_call(
        &mut self,
        id: descrit_domain::CallId,
    ) -> StoreResult<Option<descrit_domain::CallRecord>> {
        crate::calls::get(&self.conn, id)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use descrit_domain::{AssetOrigin, ImportSource, ItemOutcome, MediaType, SourceId};

    fn store() -> (tempfile::TempDir, SqliteStore) {
        let dir = tempfile::tempdir().unwrap();
        let s = SqliteStore::open(&dir.path().join("t.sqlite")).unwrap();
        (dir, s)
    }

    fn t(ms: i64) -> Timestamp {
        Timestamp::from_unix_millis(1_795_581_060_000 + ms)
    }

    /// 写连接的自动检查点阈值提高到 FALLBACK_PAGES，WAL 中的页由后台线程写回数据库文件（写连接的提交不做检查点）；
    /// 存储 drop 时线程随之结束。
    #[test]
    fn wal_checkpoints_run_in_the_background() {
        let (dir, s) = store();
        let path = dir.path().join("t.sqlite");
        let size = || std::fs::metadata(&path).unwrap().len();
        {
            let conn = s.conn.lock().unwrap();
            let pages: i64 = conn
                .query_row("PRAGMA wal_autocheckpoint", [], |r| r.get(0))
                .unwrap();
            assert_eq!(pages, FALLBACK_PAGES);
            // 约 2 000 页（低于写连接的阈值）：只能由后台的检查点写回
            conn.execute_batch(
                "CREATE TABLE ckpt (x BLOB);
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000)
                 INSERT INTO ckpt SELECT randomblob(4000) FROM n;",
            )
            .unwrap();
        }
        let before = size();
        assert!(before < 4_000_000, "提交只追加 WAL：{before}");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while size() < 8_000_000 {
            assert!(
                std::time::Instant::now() < deadline,
                "后台检查点没有写回：{}",
                size()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        let t = std::time::Instant::now();
        drop(s);
        assert!(t.elapsed() < Duration::from_secs(2), "drop 时线程结束");
    }

    /// 写入与后台检查点交错（跨过多个检查点间隔、每次提交一行）之后关闭并重新打开：每次提交的数据都在，启动检查通过；
    /// 同一进程中重新打开时数据目录锁已随存储释放。进程被强制终止的情形由服务端的
    /// `sigkill_mid_item_then_restart_processes_each_item_once`（真实进程，SIGKILL / TerminateProcess）覆盖。
    #[test]
    fn writes_interleaved_with_background_checkpoints_survive_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.sqlite");
        let s = SqliteStore::open(&path).unwrap();
        s.conn
            .lock()
            .unwrap()
            .execute_batch("CREATE TABLE ckpt (i INTEGER PRIMARY KEY, x BLOB)")
            .unwrap();
        let until = std::time::Instant::now() + Duration::from_millis(1_600);
        let mut n = 0i64;
        while std::time::Instant::now() < until {
            let conn = s.conn.lock().unwrap();
            conn.execute("INSERT INTO ckpt VALUES (?1, randomblob(8000))", [n])
                .unwrap();
            n += 1;
        }
        drop(s);
        let s = SqliteStore::open(&path).unwrap();
        let conn = s.conn.lock().unwrap();
        let (count, max): (i64, i64) = conn
            .query_row("SELECT COUNT(*), MAX(i) FROM ckpt", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((count, max), (n, n - 1));
        let ok: String = conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ok, "ok");
    }

    fn asset(n: u8) -> Asset {
        Asset {
            id: AssetId::from_digest(&[n; 32]),
            media: MediaType::Png,
            byte_size: 100,
            width: 4,
            height: 3,
            origin: AssetOrigin::Imported,
            title: format!("a{n}"),
            imported_at: t(i64::from(n)),
        }
    }

    #[test]
    fn second_open_of_the_same_data_dir_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("descrit.sqlite");
        let first = SqliteStore::open(&path).unwrap();
        assert!(matches!(
            SqliteStore::open(&path),
            Err(OpenError::InUse { .. })
        ));
        drop(first);
        SqliteStore::open(&path).unwrap();
    }

    #[test]
    fn rollback_when_not_committed() {
        let (_d, s) = store();
        {
            let mut tx = s.begin().unwrap();
            assert!(tx.insert_asset(&asset(1)).unwrap());
        }
        let mut tx = s.begin().unwrap();
        assert_eq!(tx.asset_status(&asset(1).id).unwrap(), None);
        assert!(tx.insert_asset(&asset(1)).unwrap());
        assert!(!tx.insert_asset(&asset(1)).unwrap(), "重复插入返回 false");
        tx.commit().unwrap();
        let mut tx = s.begin().unwrap();
        assert_eq!(
            tx.asset_status(&asset(1).id).unwrap(),
            Some(AssetStatus::Active)
        );
    }

    #[test]
    fn asset_status_members_and_delete() {
        let (_d, s) = store();
        let mut tx = s.begin().unwrap();
        let (a, b) = (asset(1), asset(2));
        tx.insert_asset(&a).unwrap();
        tx.insert_asset(&b).unwrap();
        tx.insert_source(&Source {
            id: SourceId(ulid::Ulid(1)),
            asset_id: a.id.clone(),
            importer: "builtin:local".into(),
            original_name: "x.png".into(),
            original_path: Some("/x.png".into()),
            fetched_at: t(0),
        })
        .unwrap();
        let parent = Collection::new(
            CollectionId(ulid::Ulid(10)),
            "p".into(),
            CollectionKind::Manual,
            None,
            None,
            t(0),
        )
        .unwrap();
        let child = Collection::new(
            CollectionId(ulid::Ulid(11)),
            "c".into(),
            CollectionKind::Manual,
            Some(parent.id),
            None,
            t(0),
        )
        .unwrap();
        tx.insert_collection(&parent).unwrap();
        tx.insert_collection(&child).unwrap();
        let missing = AssetId::from_digest(&[9; 32]);
        let added = tx
            .add_members(child.id, &[a.id.clone(), b.id.clone(), missing], t(1))
            .unwrap();
        assert_eq!(added.len(), 2, "不存在的资源不计");
        assert!(
            tx.add_members(child.id, std::slice::from_ref(&a.id), t(1))
                .unwrap()
                .is_empty()
        );

        let changed = tx
            .set_asset_status(
                &[a.id.clone(), b.id.clone()],
                AssetStatus::Active,
                AssetStatus::Trashed,
                t(2),
            )
            .unwrap();
        assert_eq!(changed.len(), 2);
        assert_eq!(tx.trashed_assets().unwrap().len(), 2);
        tx.delete_asset(&a.id).unwrap();
        assert_eq!(tx.asset_status(&a.id).unwrap(), None);
        assert_eq!(
            tx.remove_members(child.id, std::slice::from_ref(&b.id))
                .unwrap()
                .len(),
            1
        );

        tx.delete_collection(parent.id).unwrap();
        assert!(tx.collection(child.id).unwrap().is_none(), "子集合一并删除");
        tx.commit().unwrap();
    }

    #[test]
    fn jobs_round_trip_and_items() {
        let (_d, s) = store();
        let mut tx = s.begin().unwrap();
        let mut job = Job::new(
            JobId(ulid::Ulid(5)),
            JobParams::Import {
                source: ImportSource::Paths {
                    paths: vec!["/a".into()],
                    recursive: true,
                },
                collection_id: Some(CollectionId(ulid::Ulid(6))),
            },
            Some("/a".into()),
            t(0),
        );
        tx.insert_job(&job).unwrap();
        assert_eq!(tx.job(job.id).unwrap().unwrap(), job);
        let items: Vec<JobItem> = (0..3)
            .map(|i| JobItem {
                key: format!("/a/{i}"),
                label: format!("a/{i}"),
            })
            .collect();
        assert_eq!(tx.insert_items(job.id, &items).unwrap(), 3);
        assert_eq!(
            tx.insert_items(job.id, &items[..1]).unwrap(),
            0,
            "重复 key 忽略"
        );
        job.plan(3);
        job.start(t(1)).unwrap();
        tx.update_job(&job).unwrap();
        assert!(tx.runnable_jobs().unwrap().is_empty());

        let first = tx.next_pending_item(job.id).unwrap().unwrap();
        assert_eq!(first.key, "/a/0");
        let r = ItemResult::Done {
            outcome: ItemOutcome::Added,
            asset_id: Some(asset(1).id),
        };
        tx.set_item_result(job.id, &first.key, &r).unwrap();
        job.record(&r);
        let second = tx.next_pending_item(job.id).unwrap().unwrap();
        tx.set_item_result(
            job.id,
            &second.key,
            &ItemResult::Failed(JobError::new(
                descrit_domain::ErrorCode::UnsupportedMedia,
                "x",
            )),
        )
        .unwrap();
        assert_eq!(tx.skip_pending_items(job.id).unwrap(), 1);
        assert_eq!(
            tx.reset_failed_items(job.id).unwrap(),
            0,
            "只取决于内容的失败不重置"
        );
        tx.set_item_result(
            job.id,
            &second.key,
            &ItemResult::Failed(JobError::new(descrit_domain::ErrorCode::NotFound, "gone")),
        )
        .unwrap();
        assert_eq!(tx.reset_failed_items(job.id).unwrap(), 1);
        assert_eq!(tx.next_pending_item(job.id).unwrap().unwrap().key, "/a/1");
        tx.update_job(&job).unwrap();
        assert_eq!(tx.job(job.id).unwrap().unwrap(), job);
        assert_eq!(tx.jobs_with_status(JobStatus::Running).unwrap().len(), 1);

        let session = UploadSession {
            id: UploadSessionId(ulid::Ulid(7)),
            job_id: job.id,
            state: UploadState::Open,
            created_at: t(0),
            last_activity_at: t(0),
        };
        tx.insert_upload(&session).unwrap();
        assert_eq!(tx.open_uploads().unwrap(), vec![session.clone()]);
        tx.delete_job(job.id).unwrap();
        assert!(tx.upload(session.id).unwrap().is_none());
        assert_eq!(tx.item_count(job.id).unwrap(), 0);
        tx.commit().unwrap();
    }
}
