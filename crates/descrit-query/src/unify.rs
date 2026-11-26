//! 「统一资源库中的词条记录」的预览（契约 `previewUnify`；M2b 计划 §3.4.4 第 1 步）：只读。

use descrit_domain::{EquivalenceGroupId, ReviewState, TermId};
use rusqlite::Connection;
use rusqlite::types::Value;

use crate::references::equivalence_group;
use crate::{
    EquivalenceMemberView, Queries, QueryError, QueryResult, TermBrief, TermUnifyPreviewView,
    UnifyRewriteView, data_err,
};

/// 资源（外层的 `a.asset_id`）是某个 open 批次的成员：逐个 open 批次（通常只有几个）探查成员主键，脱离的成员行
/// 不算。
const IN_OPEN_BATCH: &str =
    "EXISTS (SELECT 1 FROM review_batches orb CROSS JOIN review_batch_members om
     ON om.batch_id = orb.batch_id AND om.asset_id = a.asset_id WHERE orb.status = 'open' AND om.purged = 0)";

/// 一个词条会被改写的基准：回收站中的单独计数，其余按当前审核状态拆分（五者之和为 total）。
fn rewrite_counts(conn: &Connection, term: TermBrief) -> QueryResult<UnifyRewriteView> {
    let mut view = UnifyRewriteView {
        term,
        total: 0,
        trashed: 0,
        draft: 0,
        derived: 0,
        sampled: 0,
        verified: 0,
    };
    let mut st = conn.prepare_cached(
        "SELECT a.status = 'active', b.review_state, COUNT(*)
           FROM baseline_terms bt
           JOIN baselines b ON b.rid = bt.rid
           JOIN assets a ON a.rid = bt.rid
          WHERE bt.term_id = ?1
          GROUP BY 1, 2",
    )?;
    let mut rows = st.query([view.term.term_id.0])?;
    while let Some(r) = rows.next()? {
        let active: bool = r.get(0)?;
        let state: String = r.get(1)?;
        let n = r.get::<_, i64>(2)? as u64;
        view.total += n;
        if !active {
            view.trashed += n;
            continue;
        }
        match ReviewState::parse(&state) {
            Some(ReviewState::Draft) => view.draft += n,
            Some(ReviewState::Derived) => view.derived += n,
            Some(ReviewState::Sampled) => view.sampled += n,
            Some(ReviewState::Verified) => view.verified += n,
            // 含有词条的基准不会是 empty
            _ => return Err(data_err(format!("baseline with terms in state {state}"))),
        }
    }
    Ok(view)
}

impl Queries {
    /// 预览：组中其它资源库词条各自会被改写的基准数（含回收站中的资源；回收站中的单独计数，其余按当前审核
    /// 状态拆分），去重后的总数，以及其中是 open 批次成员的资源数。组不存在 404；representative 不是组中的
    /// 资源库词条 400。
    pub fn unify_preview(
        &self,
        group: EquivalenceGroupId,
        representative: TermId,
    ) -> QueryResult<TermUnifyPreviewView> {
        self.with(|conn| {
            let view = equivalence_group(conn, group)?
                .ok_or_else(|| QueryError::NotFound(format!("equivalence group {group}")))?;
            let library: Vec<TermBrief> = view
                .members
                .iter()
                .filter_map(|m| match m {
                    EquivalenceMemberView::Library { term, .. } => Some(term.clone()),
                    EquivalenceMemberView::Reference { .. } => None,
                })
                .collect();
            let rep = library
                .iter()
                .find(|t| t.term_id == representative)
                .cloned()
                .ok_or_else(|| {
                    QueryError::Invalid(format!(
                        "representative: term {representative} is not a library member of \
                         equivalence group {group}"
                    ))
                })?;
            let others: Vec<TermBrief> = library
                .into_iter()
                .filter(|t| t.term_id != representative)
                .collect();
            let mut rewrites = Vec::with_capacity(others.len());
            for t in others {
                rewrites.push(rewrite_counts(conn, t)?);
            }
            let (total, open_batch_members) = if rewrites.is_empty() {
                (0, 0)
            } else {
                let ids: Vec<Value> = rewrites
                    .iter()
                    .map(|r| Value::Integer(r.term.term_id.0))
                    .collect();
                let marks = vec!["?"; ids.len()].join(", ");
                conn.prepare(&format!(
                    "SELECT COUNT(*), COALESCE(SUM({IN_OPEN_BATCH}), 0)
                       FROM (SELECT DISTINCT rid FROM baseline_terms WHERE term_id IN ({marks})) x
                       JOIN assets a ON a.rid = x.rid"
                ))?
                .query_row(rusqlite::params_from_iter(ids.iter()), |r| {
                    Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64))
                })?
            };
            Ok(TermUnifyPreviewView {
                group: view,
                representative: rep,
                rewrites,
                total,
                open_batch_members,
            })
        })
    }
}
