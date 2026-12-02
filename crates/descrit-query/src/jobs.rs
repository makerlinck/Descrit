//! 任务列表与任务项。

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use descrit_domain::{
    AnnotateCounts, AssetId, CompileCounts, ErrorCode, ExportCounts, FetchProgress, ItemStatus,
    JobError, JobId, JobKind, JobResult, JobStatus, ResourceClass, ReviewCounts, Timestamp,
    UnifyCounts, retryable_item_error_sql,
};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::{
    JobItemPage, JobItemView, JobPage, JobProgress, JobView, Queries, QueryError, QueryResult,
    cursor, data_err,
};

pub const JOB_PAGE_DEFAULT: u32 = 100;
pub const JOB_PAGE_MAX: u32 = 500;
pub const ITEM_PAGE_DEFAULT: u32 = 200;
pub const ITEM_PAGE_MAX: u32 = 1000;

/// `jobs.progress_json` 的内容（由存储层写入）。
#[derive(Deserialize)]
struct StoredProgress {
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
    #[serde(default)]
    fetch: Option<FetchProgress>,
}

const JOB_COLUMNS: &str = "job_id, kind, subject, status, resource_class, progress_json, error, held, \
     created_at, started_at, finished_at";

struct JobRow {
    view: JobView,
    held: bool,
    /// 获取任务最近的下载速率（字节 / 秒）与最近一次收到数据的时间
    rate: Option<f64>,
    received_at: Option<Timestamp>,
}

fn job_row(row: &Row<'_>) -> QueryResult<JobRow> {
    let text = |i: usize| -> rusqlite::Result<String> { row.get(i) };
    let opt_ts = |i: usize| -> QueryResult<Option<Timestamp>> {
        let s: Option<String> = row.get(i)?;
        s.map(|s| Timestamp::parse(&s))
            .transpose()
            .map_err(data_err)
    };
    let kind = JobKind::parse(&text(1)?).ok_or_else(|| data_err("job kind"))?;
    let status = JobStatus::parse(&text(3)?).ok_or_else(|| data_err("job status"))?;
    let p: StoredProgress = serde_json::from_str(&text(5)?).map_err(data_err)?;
    let error: Option<String> = row.get(6)?;
    // fetch 的结果描述一次完成的安装：失败与取消时没有结果（与 Job::result 一致）
    let has_result = status.is_finished() && (kind != JobKind::Fetch || status == JobStatus::Done);
    let result = has_result.then_some(match kind {
        JobKind::Import => JobResult::Import {
            added: p.added,
            duplicates: p.duplicates,
            failed: p.failed,
        },
        JobKind::TrashPurge => JobResult::TrashPurge { purged: p.purged },
        JobKind::Annotate => JobResult::Annotate {
            auto_filled: p.annotate.auto_filled,
            proposed: p.annotate.proposed,
            unchanged: p.annotate.unchanged,
            failed: p.failed,
            new_terms: p.annotate.new_terms,
        },
        JobKind::ReviewPromote => JobResult::ReviewPromote {
            changed: p.review.changed,
            skipped: p.review.skipped,
        },
        JobKind::ReviewRevoke => JobResult::ReviewRevoke {
            changed: p.review.changed,
            skipped: p.review.skipped,
        },
        JobKind::TermUnify => JobResult::TermUnify {
            rewritten: p.unify.rewritten,
            skipped: p.unify.skipped,
        },
        JobKind::Compile => JobResult::Compile {
            ok: p.compile.ok,
            patched: p.compile.patched,
            skipped: p.compile.skipped,
            cache_hits: p.compile.cache_hits,
            patch_stale: p.compile.patch_stale,
            failed: p.failed,
        },
        JobKind::Export => JobResult::Export {
            exported: p.export.exported,
            skipped: p.export.skipped,
            failed: p.failed,
        },
        JobKind::Fetch => {
            let f = p.fetch.clone().unwrap_or_default();
            JobResult::Fetch {
                item_id: f.item_id,
                version: f.version,
                source: f.source,
                downloaded: f.downloaded,
                path: f.path,
            }
        }
    });
    let (rate, received_at) = p
        .fetch
        .as_ref()
        .map_or((None, None), |f| (f.rate, f.received_at));
    Ok(JobRow {
        view: JobView {
            job_id: JobId::parse(&text(0)?).map_err(data_err)?,
            kind,
            subject: row.get(2)?,
            status,
            resource_class: ResourceClass::parse(&text(4)?)
                .ok_or_else(|| data_err("resource class"))?,
            progress: JobProgress {
                done: p.done,
                failed: p.failed,
                skipped: p.skipped,
                total: p.total,
            },
            queue_position: None,
            eta_seconds: None,
            error: error
                .map(|e| serde_json::from_str(&e))
                .transpose()
                .map_err(data_err)?,
            first_item_error: None,
            retryable: false,
            result,
            created_at: Timestamp::parse(&text(8)?).map_err(data_err)?,
            started_at: opt_ts(9)?,
            finished_at: opt_ts(10)?,
        },
        held: row.get(7)?,
        rate,
        received_at,
    })
}

/// 补全派生字段：排队位置、预计剩余时间、第一条失败项的错误。
fn complete(conn: &Connection, rows: Vec<JobRow>) -> QueryResult<Vec<JobView>> {
    // 各资源类有各自的槽位：按类分别排队，位置是在同类排队任务中的序号
    let positions: HashMap<String, u64> = conn
        .prepare_cached(
            "SELECT job_id, ROW_NUMBER() OVER (PARTITION BY resource_class ORDER BY created_at, job_id)
               FROM jobs WHERE status = 'queued' AND held = 0",
        )?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64)))?
        .collect::<rusqlite::Result<_>>()?;
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let mut first_error = conn.prepare_cached(
        "SELECT error FROM job_items WHERE job_id = ?1 AND status = 'failed' AND status <> 'done'
          ORDER BY seq LIMIT 1",
    )?;
    let mut has_retryable = conn.prepare_cached(&format!(
        "SELECT EXISTS (SELECT 1 FROM job_items WHERE job_id = ?1 AND status = 'failed' AND status <> 'done'
           AND {})",
        retryable_item_error_sql("(SELECT kind FROM jobs WHERE job_id = ?1)", "error")
    ))?;
    rows.into_iter()
        .map(
            |JobRow {
                 mut view,
                 held,
                 rate,
                 received_at,
             }| {
                let id = view.job_id.to_string();
                if view.status == JobStatus::Queued && !held {
                    view.queue_position = positions.get(&id).copied();
                }
                if view.status == JobStatus::Running {
                    view.eta_seconds = match view.kind {
                        JobKind::Fetch => fetch_eta(&view, rate, received_at, now_ms),
                        _ => eta(&view, now_ms),
                    };
                }
                if view.progress.failed > 0 {
                    let e: Option<Option<String>> =
                        first_error.query_row([&id], |r| r.get(0)).optional()?;
                    view.first_item_error = e
                        .flatten()
                        .map(|e| serde_json::from_str::<JobError>(&e))
                        .transpose()
                        .map_err(data_err)?;
                }
                // 与 App::retry_job 一致：整体失败的任务（因提示词预设已被删除而失败的除外）、被取消后可以续跑的
                // 任务（compile、export 与 annotate，继续处理剩余的项），或含有可重试失败项的已结束任务
                view.retryable = match view.status {
                    JobStatus::Failed => !view
                        .error
                        .as_ref()
                        .is_some_and(|e| e.code == ErrorCode::PromptNotFound),
                    JobStatus::Cancelled if view.kind.resumable_after_cancel() => true,
                    JobStatus::Done | JobStatus::Cancelled if view.progress.failed > 0 => {
                        has_retryable.query_row([&id], |r| r.get(0))?
                    }
                    _ => false,
                };
                Ok(view)
            },
        )
        .collect()
}

/// 按已处理项的平均速度估计剩余时间；总数未知或尚未处理任何项时为 None。
fn eta(view: &JobView, now_ms: i64) -> Option<f64> {
    let total = view.progress.total?;
    let processed = view.progress.done + view.progress.failed + view.progress.skipped;
    let started = view.started_at?.unix_millis();
    if processed == 0 || now_ms <= started {
        return None;
    }
    let per_item = (now_ms - started) as f64 / 1000.0 / processed as f64;
    Some((total.saturating_sub(processed) as f64 * per_item).max(0.0))
}

/// 获取任务的下载超过这么久没有新数据时（停滞）不估计剩余时间。
const FETCH_STALL_MS: i64 = 10_000;

/// 获取任务按最近的下载速率估计剩余时间（续传前已有的字节与排队、重启的停顿不影响估计）；没有速率或停滞时为
/// None。
fn fetch_eta(
    view: &JobView,
    rate: Option<f64>,
    received_at: Option<Timestamp>,
    now_ms: i64,
) -> Option<f64> {
    let total = view.progress.total?;
    let rate = rate.filter(|r| r.is_finite() && *r > 0.0)?;
    if now_ms.saturating_sub(received_at?.unix_millis()) > FETCH_STALL_MS {
        return None;
    }
    Some((total.saturating_sub(view.progress.done) as f64 / rate).max(0.0))
}

#[derive(Serialize, Deserialize)]
struct JobCursor {
    created_at: String,
    job_id: String,
}

fn check_limit(limit: Option<u32>, default: u32, max: u32) -> QueryResult<u32> {
    let limit = limit.unwrap_or(default);
    if !(1..=max).contains(&limit) {
        return Err(QueryError::Invalid(format!("limit must be 1..={max}")));
    }
    Ok(limit)
}

fn status_in<T>(
    column: &str,
    statuses: &[T],
    as_str: fn(&T) -> &'static str,
    params: &mut Vec<Value>,
) -> String {
    if statuses.is_empty() {
        return "1".into();
    }
    params.extend(statuses.iter().map(|s| Value::from(as_str(s).to_string())));
    format!("{column} IN ({})", vec!["?"; statuses.len()].join(", "))
}

impl Queries {
    /// 任务列表，按 created_at 倒序；`statuses` 为空时返回全部状态。
    /// `with_failed_items` 为 true 时只返回有失败项（progress.failed > 0）的任务；各条件取交集。
    pub fn jobs(
        &self,
        statuses: &[JobStatus],
        with_failed_items: bool,
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<JobPage> {
        let limit = check_limit(limit, JOB_PAGE_DEFAULT, JOB_PAGE_MAX)?;
        let after: Option<JobCursor> = cursor_str.map(cursor::decode).transpose()?;
        self.with(|conn| {
            let mut params = Vec::new();
            let mut sql = format!(
                "SELECT {JOB_COLUMNS} FROM jobs WHERE {}",
                status_in("status", statuses, |s| s.as_str(), &mut params)
            );
            if with_failed_items {
                sql.push_str(" AND json_extract(progress_json, '$.failed') > 0");
            }
            if let Some(c) = after {
                sql.push_str(" AND (created_at < ? OR (created_at = ? AND job_id < ?))");
                params.extend([
                    Value::from(c.created_at.clone()),
                    Value::from(c.created_at),
                    Value::from(c.job_id),
                ]);
            }
            sql.push_str(" ORDER BY created_at DESC, job_id DESC LIMIT ?");
            params.push(Value::Integer(i64::from(limit) + 1));
            let mut st = conn.prepare_cached(&sql)?;
            let mut rows = st.query(params_from_iter(params.iter()))?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                out.push(job_row(row)?);
            }
            drop(rows);
            let next_cursor = if out.len() > limit as usize {
                out.truncate(limit as usize);
                let last = &out.last().expect("non-empty").view;
                Some(cursor::encode(&JobCursor {
                    created_at: last.created_at.to_rfc3339(),
                    job_id: last.job_id.to_string(),
                }))
            } else {
                None
            };
            Ok(JobPage {
                items: complete(conn, out)?,
                next_cursor,
            })
        })
    }

    /// 排队中或进行中的获取任务：清单项（item_id，即任务的 subject）→ 任务。同一清单项至多一个。
    pub fn active_fetches(&self) -> QueryResult<HashMap<String, JobId>> {
        self.with(|conn| {
            let mut st = conn.prepare_cached(
                "SELECT subject, job_id FROM jobs
                  WHERE kind = 'fetch' AND status IN ('queued', 'running') AND subject IS NOT NULL",
            )?;
            let mut rows = st.query([])?;
            let mut out = HashMap::new();
            while let Some(r) = rows.next()? {
                let id: String = r.get(1)?;
                out.insert(r.get(0)?, JobId::parse(&id).map_err(data_err)?);
            }
            Ok(out)
        })
    }

    pub fn job(&self, id: JobId) -> QueryResult<Option<JobView>> {
        self.with(|conn| {
            let mut st =
                conn.prepare_cached(&format!("SELECT {JOB_COLUMNS} FROM jobs WHERE job_id = ?1"))?;
            let mut rows = st.query([id.to_string()])?;
            let Some(row) = rows.next()? else {
                return Ok(None);
            };
            let row = job_row(row)?;
            drop(rows);
            Ok(complete(conn, vec![row])?.pop())
        })
    }

    /// 任务逐项状态，按插入顺序；任务不存在时为 None。
    pub fn job_items(
        &self,
        id: JobId,
        statuses: &[ItemStatus],
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<Option<JobItemPage>> {
        let limit = check_limit(limit, ITEM_PAGE_DEFAULT, ITEM_PAGE_MAX)?;
        let after: Option<i64> = cursor_str.map(cursor::decode).transpose()?;
        self.with(|conn| {
            let kind: Option<String> = conn
                .prepare_cached("SELECT kind FROM jobs WHERE job_id = ?1")?
                .query_row([id.to_string()], |r| r.get(0))
                .optional()?;
            let Some(kind) = kind else {
                return Ok(None);
            };
            // 标注与导出任务的任务项就是资源（item_key 为 asset_id），编译任务的是快照条目（item_key 为快照内的
            // 位置）：没有完成的项同样给出对应的资源
            let kind = JobKind::parse(&kind);
            let keyed_by_asset = matches!(kind, Some(JobKind::Annotate | JobKind::Export));
            let snapshot: Option<i64> = if kind == Some(JobKind::Compile) {
                conn.prepare_cached("SELECT snapshot_id FROM compile_runs WHERE job_id = ?1")?
                    .query_row([id.to_string()], |r| r.get(0))
                    .optional()?
            } else {
                None
            };
            let mut params = vec![Value::from(id.to_string())];
            let mut sql = format!(
                "SELECT seq, item_key, label, status, error, asset_id FROM job_items WHERE job_id = ? AND {}",
                status_in("status", statuses, |s| s.as_str(), &mut params)
            );
            if !statuses.is_empty() && !statuses.contains(&ItemStatus::Done) {
                // 使 SQLite 能用只含未完成项的部分索引 job_items_status
                sql.push_str(" AND status <> 'done'");
            }
            if let Some(seq) = after {
                sql.push_str(" AND seq > ?");
                params.push(Value::Integer(seq));
            }
            sql.push_str(" ORDER BY seq LIMIT ?");
            params.push(Value::Integer(i64::from(limit) + 1));
            let mut st = conn.prepare_cached(&sql)?;
            let mut rows = st.query(params_from_iter(params.iter()))?;
            let mut items = Vec::new();
            while let Some(r) = rows.next()? {
                let status: String = r.get(3)?;
                let error: Option<String> = r.get(4)?;
                let asset: Option<String> = r.get(5)?;
                items.push((
                    r.get::<_, i64>(0)?,
                    JobItemView {
                        item_key: r.get(1)?,
                        label: r.get(2)?,
                        status: ItemStatus::parse(&status).ok_or_else(|| data_err("item status"))?,
                        error: error.map(|e| serde_json::from_str(&e)).transpose().map_err(data_err)?,
                        asset_id: match asset {
                            Some(a) => Some(AssetId::parse(&a).map_err(data_err)?),
                            None if keyed_by_asset => AssetId::parse(&r.get::<_, String>(1)?).ok(),
                            None => match (snapshot, r.get::<_, String>(1)?.parse::<i64>()) {
                                (Some(snapshot), Ok(seq)) => conn
                                    .prepare_cached(
                                        "SELECT asset_id FROM snapshot_entries WHERE snapshot_id = ?1 AND seq = ?2",
                                    )?
                                    .query_row(rusqlite::params![snapshot, seq], |r| r.get::<_, String>(0))
                                    .optional()?
                                    .map(|a| AssetId::parse(&a).map_err(data_err))
                                    .transpose()?,
                                _ => None,
                            },
                        },
                    },
                ));
            }
            let next_cursor = if items.len() > limit as usize {
                items.truncate(limit as usize);
                Some(cursor::encode(&items.last().expect("non-empty").0))
            } else {
                None
            };
            Ok(Some(JobItemPage { items: items.into_iter().map(|(_, v)| v).collect(), next_cursor }))
        })
    }
}
