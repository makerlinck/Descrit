//! 抽检批次（契约 `/api/review-batches*`）：列表、详情、成员与入批预览；`Baseline.review_batch`。
//!
//! 批次的计数列由存储层的触发器维护，读取批次只读一行（加一次问题的索引查找），不扫描成员。成员列表按「抽中的在前，
//! 各自按 asset_id 升序」：沿 `review_batch_members_filter (batch_id, sampled, verdict, asset_id)` 的每个
//! (sampled, verdict) 段从游标处读至多 limit + 1 个键，合并后取前 limit + 1 个，代价与页深无关。

use descrit_domain::{
    AssetId, AssetStatus, BatchId, BatchStatus, BatchVerdict, IssueId, JobId, Promotion,
    ReviewState, Timestamp, VerdictCounts, decision, entry_skip, sample_count,
};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::{
    BaselineReviewBatch, BatchPromotionCounts, BatchVerdictCounts, PreviewSkipped, Queries,
    QueryError, QueryResult, ReviewBatchMemberPage, ReviewBatchMemberView, ReviewBatchPage,
    ReviewBatchPreview, ReviewBatchView, cursor, data_err,
};

pub const BATCH_PAGE_DEFAULT: u32 = 50;
pub const BATCH_PAGE_MAX: u32 = 200;
pub const MEMBER_PAGE_DEFAULT: u32 = 200;
pub const MEMBER_PAGE_MAX: u32 = 1000;

fn check_limit(limit: Option<u32>, default: u32, max: u32) -> QueryResult<u32> {
    let limit = limit.unwrap_or(default);
    if !(1..=max).contains(&limit) {
        return Err(QueryError::Invalid(format!("limit must be 1..={max}")));
    }
    Ok(limit)
}

/// 批次视图的列。open 的批次问题按 `issues_subject (kind, subject)` 查找：`+i.status` 不让查询计划改走
/// `issues_status`（它按 created_at 有序、省掉排序，却要扫描全部 open 问题——`--review` 的约 1.1 万个时每个批次约
/// 5 ms，列表的每一行都要付）。
pub(crate) const COLUMNS: &str = "rb.batch_id, rb.title, rb.status, rb.sample_rate, rb.sample_seed, rb.pass_threshold, \
     rb.defect_threshold, rb.member_count, rb.sampled_count, rb.pending, rb.pass, rb.fixed, \
     COALESCE(rb.decided_excluded, rb.excluded), \
     rb.promoted, rb.skipped, rb.revoked_count, rb.still_sampled, rb.defects, rb.job_id, rb.created_at, \
     rb.decided_at, rb.closed_at, \
     (SELECT i.issue_id FROM issues i WHERE i.kind IN ('batch_failed', 'batch_defects') \
        AND i.subject = rb.batch_id AND +i.status = 'open' ORDER BY i.created_at DESC LIMIT 1)";

fn count(r: &Row<'_>, i: usize) -> QueryResult<u64> {
    let n: i64 = r.get(i)?;
    u64::try_from(n).map_err(|_| data_err(format!("negative batch counter {n}")))
}

fn ts(s: String) -> QueryResult<Timestamp> {
    Timestamp::parse(&s).map_err(data_err)
}

fn ts_opt(s: Option<String>) -> QueryResult<Option<Timestamp>> {
    s.map(ts).transpose()
}

fn status_of(s: &str) -> QueryResult<BatchStatus> {
    BatchStatus::parse(s).ok_or_else(|| data_err(format!("batch status {s}")))
}

fn view_from_row(r: &Row<'_>) -> QueryResult<ReviewBatchView> {
    let status = status_of(&r.get::<_, String>(2)?)?;
    let pass_threshold: f64 = r.get(5)?;
    let counts = VerdictCounts {
        sampled: count(r, 8)?,
        pending: count(r, 9)?,
        pass: count(r, 10)?,
        fixed: count(r, 11)?,
        excluded: count(r, 12)?,
    };
    let outcome = decision(status, &counts, pass_threshold);
    let (promoted, defects) = (count(r, 13)?, count(r, 17)?);
    Ok(ReviewBatchView {
        batch_id: BatchId::parse(&r.get::<_, String>(0)?).map_err(data_err)?,
        title: r.get(1)?,
        status,
        sample_rate: r.get(3)?,
        sample_seed: r.get(4)?,
        pass_threshold,
        defect_threshold: r.get(6)?,
        member_count: count(r, 7)?,
        sampled_count: counts.sampled,
        verdicts: BatchVerdictCounts {
            pending: counts.pending,
            pass: counts.pass,
            fixed: counts.fixed,
        },
        excluded: counts.excluded,
        pass_rate: counts.pass_rate(),
        decidable: outcome.is_some(),
        outcome_if_decided: outcome,
        promotion: BatchPromotionCounts {
            promoted,
            skipped: count(r, 14)?,
            revoked: count(r, 15)?,
            still_sampled: count(r, 16)?,
        },
        defects,
        defect_rate: (promoted > 0).then(|| defects as f64 / promoted as f64),
        job_id: r
            .get::<_, Option<String>>(18)?
            .map(|j| JobId::parse(&j))
            .transpose()
            .map_err(data_err)?,
        issue_id: r
            .get::<_, Option<String>>(22)?
            .map(|i| IssueId::parse(&i))
            .transpose()
            .map_err(data_err)?,
        created_at: ts(r.get(19)?)?,
        decided_at: ts_opt(r.get(20)?)?,
        closed_at: ts_opt(r.get(21)?)?,
    })
}

/// 批次列表的游标：最后一项的 (created_at, batch_id)。
#[derive(Serialize, Deserialize)]
struct BatchCursor {
    created_at: String,
    batch_id: String,
}

/// 成员列表的游标：最后一项的 (sampled, asset_id)。
#[derive(Serialize, Deserialize)]
struct MemberCursor {
    sampled: bool,
    asset_id: String,
}

const MEMBER_COLUMNS: &str = "m.asset_id, COALESCE(a.title, ''), m.sampled, m.entry_revision, m.entry_protected, \
     m.verdict, m.verdict_revision, m.promotion, m.purged";

fn member_from_row(r: &Row<'_>) -> QueryResult<ReviewBatchMemberView> {
    let verdict: Option<String> = r.get(5)?;
    let promotion: Option<String> = r.get(7)?;
    Ok(ReviewBatchMemberView {
        asset_id: AssetId::parse(&r.get::<_, String>(0)?).map_err(data_err)?,
        title: r.get(1)?,
        purged: r.get(8)?,
        sampled: r.get(2)?,
        entry_revision: count(r, 3)?,
        entry_protected: r.get(4)?,
        verdict: verdict
            .map(|v| BatchVerdict::parse(&v).ok_or_else(|| data_err(format!("verdict {v}"))))
            .transpose()?,
        verdict_revision: r.get::<_, Option<i64>>(6)?.map(|v| v as u64),
        promotion: promotion
            .map(|p| Promotion::parse(&p).ok_or_else(|| data_err(format!("promotion {p}"))))
            .transpose()?,
    })
}

/// 一组 (sampled, verdict) 段中 asset_id 大于 `after` 的前 `n` 个成员（按 asset_id）：每段沿筛选索引读至多 n 个键，
/// 合并后再取前 n 个。
fn member_segments(
    conn: &Connection,
    batch: &str,
    segments: &[Option<BatchVerdict>],
    after: &str,
    n: usize,
) -> QueryResult<Vec<ReviewBatchMemberView>> {
    if segments.is_empty() || n == 0 {
        return Ok(Vec::new());
    }
    let parts: Vec<String> = segments
        .iter()
        .map(|v| {
            let cond = match v {
                Some(v) => format!("sampled = 1 AND verdict = '{}'", v.as_str()),
                None => "sampled = 0 AND verdict IS NULL".to_string(),
            };
            format!(
                "SELECT * FROM (SELECT asset_id FROM review_batch_members
                   WHERE batch_id = ?1 AND {cond} AND asset_id > ?2 ORDER BY asset_id LIMIT ?3)"
            )
        })
        .collect();
    let sql = format!(
        "SELECT {MEMBER_COLUMNS} FROM ({}) k
           JOIN review_batch_members m ON m.batch_id = ?1 AND m.asset_id = k.asset_id
           LEFT JOIN assets a ON a.asset_id = m.asset_id AND m.purged = 0
          ORDER BY k.asset_id LIMIT ?3",
        parts.join(" UNION ALL ")
    );
    let mut st = conn.prepare_cached(&sql)?;
    let mut rows = st.query(params![batch, after, n as i64])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(member_from_row(r)?);
    }
    Ok(out)
}

/// 资源（外层的 `b.asset_id`）作为成员所在的 open 批次：逐个 open 批次（通常只有几个）探查成员主键，脱离的成员行
/// （资源被清除过）不算。与存储层的 `OPEN_BATCH_OF` 相同。
pub(crate) const OPEN_BATCH_OF: &str =
    "(SELECT orb.batch_id FROM review_batches orb CROSS JOIN review_batch_members om
         ON om.batch_id = orb.batch_id AND om.asset_id = b.asset_id
      WHERE orb.status = 'open' AND om.purged = 0 LIMIT 1)";

/// 与资源当前相关的抽检批次（契约 `Baseline.review_batch`）：资源是某个 open 批次的成员时为该批次；否则状态为
/// sampled 时为使它升级的批次（`review_batch_id` 只在 sampled 时有值）；其余为 None。
pub(crate) fn baseline_review_batch(
    conn: &Connection,
    asset: &AssetId,
) -> QueryResult<Option<BaselineReviewBatch>> {
    let row = conn
        .prepare_cached(&format!(
            "SELECT rb.batch_id, rb.title, rb.status, m.sampled, m.verdict, m.entry_revision
               FROM baselines b
               JOIN review_batches rb ON rb.batch_id = COALESCE({OPEN_BATCH_OF}, b.review_batch_id)
               JOIN review_batch_members m ON m.batch_id = rb.batch_id AND m.asset_id = b.asset_id
                AND m.purged = 0
              WHERE b.asset_id = ?1"
        ))?
        .query_row([asset.as_str()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, bool>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })
        .optional()?;
    let Some((id, title, status, sampled, verdict, entry)) = row else {
        return Ok(None);
    };
    Ok(Some(BaselineReviewBatch {
        batch_id: BatchId::parse(&id).map_err(data_err)?,
        title,
        status: status_of(&status)?,
        sampled,
        verdict: verdict
            .map(|v| BatchVerdict::parse(&v).ok_or_else(|| data_err(format!("verdict {v}"))))
            .transpose()?,
        entry_revision: entry as u64,
    }))
}

impl Queries {
    /// 批次列表（按 created_at 倒序，游标分页）；`statuses` 为空时不限制。
    pub fn review_batches(
        &self,
        statuses: &[BatchStatus],
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<ReviewBatchPage> {
        let limit = check_limit(limit, BATCH_PAGE_DEFAULT, BATCH_PAGE_MAX)?;
        let after: Option<BatchCursor> = cursor_str.map(cursor::decode).transpose()?;
        self.with(|conn| {
            let mut clauses = Vec::new();
            let mut params: Vec<Value> = Vec::new();
            if !statuses.is_empty() {
                clauses.push(format!(
                    "rb.status IN ({})",
                    vec!["?"; statuses.len()].join(", ")
                ));
                params.extend(statuses.iter().map(|s| Value::from(s.as_str().to_string())));
            }
            if let Some(c) = &after {
                clauses.push("(rb.created_at, rb.batch_id) < (?, ?)".into());
                params.push(Value::from(c.created_at.clone()));
                params.push(Value::from(c.batch_id.clone()));
            }
            let filter = if clauses.is_empty() {
                String::new()
            } else {
                format!("WHERE {}", clauses.join(" AND "))
            };
            params.push(Value::Integer(i64::from(limit) + 1));
            let mut st = conn.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM review_batches rb {filter}
                 ORDER BY rb.created_at DESC, rb.batch_id DESC LIMIT ?"
            ))?;
            let mut rows = st.query(params_from_iter(params.iter()))?;
            let mut items = Vec::new();
            while let Some(r) = rows.next()? {
                items.push(view_from_row(r)?);
            }
            let next_cursor = if items.len() > limit as usize {
                items.truncate(limit as usize);
                items.last().map(|b| {
                    cursor::encode(&BatchCursor {
                        created_at: b.created_at.to_rfc3339(),
                        batch_id: b.batch_id.to_string(),
                    })
                })
            } else {
                None
            };
            Ok(ReviewBatchPage { items, next_cursor })
        })
    }

    pub fn review_batch(&self, id: BatchId) -> QueryResult<Option<ReviewBatchView>> {
        self.with(|conn| {
            let mut st = conn.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM review_batches rb WHERE rb.batch_id = ?1"
            ))?;
            let mut rows = st.query([id.to_string()])?;
            rows.next()?.map(view_from_row).transpose()
        })
    }

    /// 批次成员（抽中的在前，各自按 asset_id 升序，游标分页）；批次不存在时为 None。`sampled` 只取抽中或未抽中的；
    /// `verdicts` 非空时只取结论在其中的抽中成员。
    pub fn review_batch_members(
        &self,
        id: BatchId,
        sampled: Option<bool>,
        verdicts: &[BatchVerdict],
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<Option<ReviewBatchMemberPage>> {
        let limit = check_limit(limit, MEMBER_PAGE_DEFAULT, MEMBER_PAGE_MAX)? as usize;
        let after: Option<MemberCursor> = cursor_str.map(cursor::decode).transpose()?;
        self.with(|conn| {
            let batch = id.to_string();
            let exists = conn
                .prepare_cached("SELECT 1 FROM review_batches WHERE batch_id = ?1")?
                .query_row([&batch], |_| Ok(()))
                .optional()?;
            if exists.is_none() {
                return Ok(None);
            }
            let mut sampled_segments: Vec<Option<BatchVerdict>> = Vec::new();
            if sampled != Some(false) {
                for v in BatchVerdict::ALL {
                    if verdicts.is_empty() || verdicts.contains(&v) {
                        sampled_segments.push(Some(v));
                    }
                }
            }
            let unsampled = sampled != Some(true) && verdicts.is_empty();
            // 游标在未抽中的一段时，抽中的一段已经取完
            let (sampled_after, unsampled_after) = match &after {
                Some(c) if c.sampled => (Some(c.asset_id.as_str()), ""),
                Some(c) => (None, c.asset_id.as_str()),
                None => (Some(""), ""),
            };
            let mut items = match sampled_after {
                Some(from) => member_segments(conn, &batch, &sampled_segments, from, limit + 1)?,
                None => Vec::new(),
            };
            if unsampled && items.len() <= limit {
                let rest = limit + 1 - items.len();
                items.extend(member_segments(
                    conn,
                    &batch,
                    &[None],
                    unsampled_after,
                    rest,
                )?);
            }
            let next_cursor = if items.len() > limit {
                items.truncate(limit);
                items.last().map(|m| {
                    cursor::encode(&MemberCursor {
                        sampled: m.sampled,
                        asset_id: m.asset_id.to_string(),
                    })
                })
            } else {
                None
            };
            Ok(Some(ReviewBatchMemberPage { items, next_cursor }))
        })
    }

    /// 入批预览（只读，与发起时的判断相同：`descrit_domain::entry_skip`）。`assets` 为展开后的选择；不存在的资源
    /// 计入 inactive。
    pub fn preview_review_batch(
        &self,
        assets: &[AssetId],
        sample_rate: f64,
    ) -> QueryResult<ReviewBatchPreview> {
        self.with(|conn| {
            let mut st = conn.prepare_cached(&format!(
                "SELECT a.status, b.review_state, {OPEN_BATCH_OF} IS NOT NULL
                   FROM assets a JOIN baselines b ON b.rid = a.rid WHERE a.asset_id = ?1"
            ))?;
            let mut eligible = 0u64;
            let mut skipped = PreviewSkipped::default();
            for id in assets {
                let row = st
                    .query_row([id.as_str()], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, bool>(2)?,
                        ))
                    })
                    .optional()?;
                let skip = match row {
                    None => Some(descrit_domain::EntrySkip::Inactive),
                    Some((status, state, open)) => entry_skip(
                        AssetStatus::parse(&status)
                            .ok_or_else(|| data_err(format!("asset status {status}")))?,
                        ReviewState::parse(&state)
                            .ok_or_else(|| data_err(format!("review state {state}")))?,
                        open,
                    ),
                };
                match skip {
                    None => eligible += 1,
                    Some(descrit_domain::EntrySkip::Inactive) => skipped.inactive += 1,
                    Some(descrit_domain::EntrySkip::InOpenBatch) => skipped.in_open_batch += 1,
                    Some(descrit_domain::EntrySkip::State) => skipped.state += 1,
                }
            }
            Ok(ReviewBatchPreview {
                eligible,
                skipped,
                sample_count: sample_count(eligible as usize, sample_rate) as u64,
            })
        })
    }
}
