//! 问题列表与计数（契约 `listIssues`、`getIssueStats`）。
//!
//! 列表按 `created_at DESC, issue_id DESC`、游标分页。每个（状态，类型）组合各自沿索引
//! `issues_status (status, created_at DESC, issue_id DESC)` 或 `issues_kind_status (kind, status, …)` 从游标处
//! 读出至多 limit + 1 个键，再合并排序取前 limit + 1 个：代价只与 limit 和组合数有关，与历史问题的总数、页的深度
//! 无关（10 万个已解决的问题中翻到最后一页同样只读这些行）。计数只读 `issue_counts`。

use descrit_domain::{
    AssetId, BatchId, BatchStatus, IssueId, IssueKind, IssueStatus, ResolvedBy, ReviewState,
    Timestamp,
};
use rusqlite::types::Value;
use rusqlite::{Row, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::annotation::{BRIEF, BRIEF_LEN, brief_from_row};
use crate::{
    IssueAsset, IssueCommon, IssuePage, IssueStats, IssueView, Queries, QueryError, QueryResult,
    ReviewBatchRef, cursor, data_err,
};

pub const ISSUE_PAGE_DEFAULT: u32 = 100;
pub const ISSUE_PAGE_MAX: u32 = 500;

#[derive(Serialize, Deserialize)]
struct IssueCursor {
    created_at: String,
    issue_id: String,
}

/// 契约 `BatchFailedIssue.pass_rate`：批次工作包打开 batch_failed 问题时写入 `ref_json` 的快照。
#[derive(Deserialize)]
struct FailedSnapshot {
    pass_rate: f64,
}

const COLUMNS: &str = "i.issue_id, i.kind, i.subject, i.status, i.resolved_by, i.ref_json, \
     i.created_at, i.updated_at, i.closed_at";
/// `COLUMNS` 的列数。
const COLUMNS_LEN: usize = 9;

/// 非负的整数列。
fn count(r: &Row<'_>, i: usize) -> rusqlite::Result<u64> {
    r.get::<_, i64>(i).map(|n| n.max(0) as u64)
}

fn ts(s: String) -> QueryResult<Timestamp> {
    Timestamp::parse(&s).map_err(data_err)
}

/// 一行 → 契约形状。主题已不存在时（资源被清除后问题随之删除，正常情况下不会出现）为 None。
fn issue_from_row(conn: &rusqlite::Connection, r: &Row<'_>) -> QueryResult<Option<IssueView>> {
    let text = |i: usize| -> rusqlite::Result<String> { r.get(i) };
    let kind = IssueKind::parse(&text(1)?).ok_or_else(|| data_err("issue kind"))?;
    let status = IssueStatus::parse(&text(3)?).ok_or_else(|| data_err("issue status"))?;
    let resolved_by = r
        .get::<_, Option<String>>(4)?
        .map(|s| ResolvedBy::parse(&s).ok_or_else(|| data_err("resolved_by")))
        .transpose()?;
    let ref_json: Option<String> = r.get(5)?;
    let common = IssueCommon {
        issue_id: IssueId::parse(&text(0)?).map_err(data_err)?,
        status,
        resolved_by,
        created_at: ts(text(6)?)?,
        updated_at: ts(text(7)?)?,
        closed_at: r.get::<_, Option<String>>(8)?.map(ts).transpose()?,
    };
    let at = COLUMNS_LEN;
    Ok(Some(match kind {
        IssueKind::PatchStale => {
            let (dataset, target, asset, run) =
                crate::datasets::patch_stale_refs(conn, &text(2)?, ref_json.as_deref())?;
            IssueView::PatchStale {
                common,
                dataset,
                target,
                asset,
                run,
            }
        }
        IssueKind::PendingProposals => {
            let Some(title) = r.get::<_, Option<String>>(at)? else {
                return Ok(None);
            };
            let state: String = r.get(at + 1)?;
            IssueView::PendingProposals {
                common,
                asset: IssueAsset {
                    asset_id: AssetId::parse(&text(2)?).map_err(data_err)?,
                    title,
                    review_state: ReviewState::parse(&state)
                        .ok_or_else(|| data_err("review state"))?,
                    revision: count(r, at + 2)?,
                    pending_proposals: count(r, at + 3)?,
                },
            }
        }
        IssueKind::UnknownTerms => {
            if r.get::<_, Option<i64>>(at + 4)?.is_none() {
                return Ok(None);
            }
            IssueView::UnknownTerms {
                common,
                term: brief_from_row(r, at + 4)?,
                usage: count(r, at + 4 + BRIEF_LEN)?,
            }
        }
        IssueKind::BatchFailed | IssueKind::BatchDefects => {
            let b = at + 5 + BRIEF_LEN;
            let Some(title) = r.get::<_, Option<String>>(b)? else {
                return Ok(None);
            };
            let status: String = r.get(b + 1)?;
            let batch = ReviewBatchRef {
                batch_id: BatchId::parse(&text(2)?).map_err(data_err)?,
                title,
                status: BatchStatus::parse(&status)
                    .ok_or_else(|| data_err(format!("batch status {status}")))?,
            };
            if kind == IssueKind::BatchFailed {
                let snapshot: FailedSnapshot =
                    serde_json::from_str(ref_json.as_deref().unwrap_or("null"))
                        .map_err(data_err)?;
                IssueView::BatchFailed {
                    common,
                    batch,
                    pass_rate: snapshot.pass_rate,
                    pass_threshold: r.get(b + 2)?,
                }
            } else {
                let defects = count(r, b + 4)?;
                let promoted = count(r, b + 5)?;
                IssueView::BatchDefects {
                    common,
                    batch,
                    defects,
                    promoted,
                    defect_rate: if promoted == 0 {
                        0.0
                    } else {
                        defects as f64 / promoted as f64
                    },
                    defect_threshold: r.get(b + 3)?,
                }
            }
        }
    }))
}

impl Queries {
    /// 问题列表：`kinds` 为空时全部类型，`statuses` 为空时只有 open；按 created_at 倒序、游标分页。
    pub fn issues(
        &self,
        kinds: &[IssueKind],
        statuses: &[IssueStatus],
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<IssuePage> {
        let limit = limit.unwrap_or(ISSUE_PAGE_DEFAULT);
        if !(1..=ISSUE_PAGE_MAX).contains(&limit) {
            return Err(QueryError::Invalid(format!(
                "limit must be 1..={ISSUE_PAGE_MAX}"
            )));
        }
        let after: Option<IssueCursor> = cursor_str.map(cursor::decode).transpose()?;
        let mut statuses: Vec<IssueStatus> = if statuses.is_empty() {
            vec![IssueStatus::Open]
        } else {
            statuses.to_vec()
        };
        statuses.sort();
        statuses.dedup();
        let mut kinds = kinds.to_vec();
        kinds.sort();
        kinds.dedup();
        let kinds: Vec<Option<IssueKind>> = if kinds.is_empty() {
            vec![None]
        } else {
            kinds.into_iter().map(Some).collect()
        };
        self.with(|conn| {
            // 每个组合一个子查询：沿索引从游标处读至多 limit + 1 个键
            let mut params: Vec<Value> = Vec::new();
            let mut parts = Vec::new();
            for status in &statuses {
                for kind in &kinds {
                    let mut sql =
                        String::from("SELECT issue_id, created_at FROM issues WHERE status = ?");
                    params.push(Value::from(status.as_str().to_string()));
                    if let Some(k) = kind {
                        sql.push_str(" AND kind = ?");
                        params.push(Value::from(k.as_str().to_string()));
                    }
                    if let Some(c) = &after {
                        sql.push_str(" AND (created_at, issue_id) < (?, ?)");
                        params.push(Value::from(c.created_at.clone()));
                        params.push(Value::from(c.issue_id.clone()));
                    }
                    sql.push_str(" ORDER BY created_at DESC, issue_id DESC LIMIT ?");
                    params.push(Value::Integer(i64::from(limit) + 1));
                    parts.push(format!("SELECT * FROM ({sql})"));
                }
            }
            let sql = format!(
                "SELECT {COLUMNS},
                        a.title, b.review_state, b.revision, b.pending_proposals,
                        {BRIEF}, t.usage_count,
                        rb.title, rb.status, rb.pass_threshold, rb.defect_threshold, rb.defects, rb.promoted
                   FROM ({}) k
                   JOIN issues i ON i.issue_id = k.issue_id
                   LEFT JOIN assets a ON i.kind = 'pending_proposals' AND a.asset_id = i.subject
                   LEFT JOIN baselines b ON b.rid = a.rid
                   LEFT JOIN terms t ON i.kind = 'unknown_terms' AND t.term_id = CAST(i.subject AS INTEGER)
                   LEFT JOIN review_batches rb
                     ON i.kind IN ('batch_failed', 'batch_defects') AND rb.batch_id = i.subject
                  ORDER BY k.created_at DESC, k.issue_id DESC LIMIT ?",
                parts.join(" UNION ALL ")
            );
            params.push(Value::Integer(i64::from(limit) + 1));
            let mut st = conn.prepare_cached(&sql)?;
            let mut rows = st.query(params_from_iter(params.iter()))?;
            let mut items = Vec::new();
            let mut more = false;
            while let Some(row) = rows.next()? {
                if items.len() == limit as usize {
                    more = true;
                    break;
                }
                if let Some(item) = issue_from_row(conn, row)? {
                    items.push(item);
                }
            }
            let next_cursor = match items.last() {
                Some(last) if more => {
                    let c = last.common();
                    Some(cursor::encode(&IssueCursor {
                        created_at: c.created_at.to_rfc3339(),
                        issue_id: c.issue_id.to_string(),
                    }))
                }
                _ => None,
            };
            Ok(IssuePage { items, next_cursor })
        })
    }

    /// 问题计数：只读 `issue_counts`（由触发器维护）。
    pub fn issue_stats(&self) -> QueryResult<IssueStats> {
        self.with(|conn| {
            let mut stats = IssueStats::default();
            let mut st =
                conn.prepare_cached("SELECT kind, status, n FROM issue_counts WHERE n > 0")?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let kind: String = r.get(0)?;
                let status: String = r.get(1)?;
                let n: i64 = r.get(2)?;
                let kind = IssueKind::parse(&kind).ok_or_else(|| data_err("issue kind"))?;
                let n = n as u64;
                match IssueStatus::parse(&status).ok_or_else(|| data_err("issue status"))? {
                    IssueStatus::Open => {
                        stats.open += n;
                        *stats.open_by_kind.slot(kind) += n;
                    }
                    IssueStatus::Dismissed => *stats.dismissed_by_kind.slot(kind) += n,
                    IssueStatus::Resolved => {}
                }
            }
            Ok(stats)
        })
    }
}
