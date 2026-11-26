//! 统一资源库中的词条记录（M2b 计划 §3.4.4；契约 `unifyTerms`）：可选的整理工具，由用户发起，把基准中等价组内
//! 其它资源库词条改写为代表词条。提交（一个事务）创建 `term_unify` 任务；任务项为含有其它成员的资源（开始时
//! 生成），每步至多 [`STEP_ASSETS`] 个资源一个事务，任务项结果与改写在同一事务中写入，所以续跑与重试不会重复修订。
//!
//! 每个资源经唯一的写入口 [`BaselineCommitter`] 写入一个修订：action `term_unify`、actor `human`，审核状态与
//! protected 不变（`CommitKind::Unify`）；不处理提议，不记录批次结论，不算事后缺陷（不经过人工提交的用例）；
//! 资源是 open 批次的成员时同时更新入批修订（[`follow_unify`]）。预览是只读查询（descrit-query）。

use std::collections::BTreeSet;

use descrit_domain::{
    ACTOR_HUMAN, AssetId, BatchId, CommitKind, Deprecation, EquivalenceGroupId, ItemOutcome,
    ItemResult, Job, JobError, JobId, JobItem, JobParams, JobStatus, TermId, Timestamp,
    unify_content,
};

use crate::baseline::{BaselineCommitter, PreferredVocabularies, load_content};
use crate::batches::follow_unify;
use crate::issues::IssueChanges;
use crate::vocabulary::Resolver;
use crate::{App, AppError, AppResult, Event, MemberRef, Step, StepReport, TermRecord, Tx};

/// 统一任务每步（一个写事务）处理的资源数上限。
pub const STEP_ASSETS: usize = 200;

/// 一个资源的改写结果。
enum Rewrite {
    /// 产生了 term_unify 修订
    Revised {
        revision: u64,
        usage_changed: Vec<TermId>,
        batch: Option<BatchId>,
    },
    /// 已不含需要改写的词条（或资源已被清除）
    Skipped,
    /// 内容按当前规则不再合法（不可重试的失败项）
    Invalid(AppError),
}

/// `deprecate_others`：组中其它资源库成员设为已弃用、替代为 representative。保持「替代词条从不是已弃用的」：
/// 仍以某个其它成员为替代的词条先改为以 representative 为替代；representative 本身已弃用时不能作为替代（409）。
/// 返回是否改动了词表。
fn deprecate_other_members(
    tx: &mut dyn Tx,
    representative: &TermRecord,
    others: &[TermId],
) -> AppResult<bool> {
    if representative.deprecated {
        return Err(AppError::Conflict(format!(
            "representative term {} is deprecated and cannot replace the other terms; \
             undeprecate it first or unify without deprecate_others",
            representative.id
        )));
    }
    let next = Deprecation {
        deprecated: true,
        replaced_by: Some(representative.id),
    };
    let mut changed = false;
    for other in others {
        for dependent in tx.terms_replaced_by(*other)? {
            tx.set_term_deprecation(dependent, next)?;
            changed = true;
        }
    }
    for other in others {
        let term = tx
            .term(*other)?
            .ok_or_else(|| AppError::Internal(format!("term {other} is missing")))?;
        if term.deprecation() != next {
            tx.set_term_deprecation(*other, next)?;
            changed = true;
        }
    }
    Ok(changed)
}

/// 改写一个资源的基准（在调用方的事务中）。
fn rewrite_asset(
    tx: &mut dyn Tx,
    asset: &AssetId,
    representative: &str,
    others: &[&str],
    resolver: &Resolver,
    now: Timestamp,
) -> AppResult<Rewrite> {
    let Some(current) = tx.baseline(asset)? else {
        return Ok(Rewrite::Skipped);
    };
    let content = load_content(tx, &current.content_hash)?;
    let Some(rewritten) = unify_content(&content, others, representative) else {
        return Ok(Rewrite::Skipped);
    };
    let prepared =
        match BaselineCommitter::prepare(tx, &current, CommitKind::Unify, &rewritten, resolver) {
            Ok(p) => p,
            Err(e @ (AppError::Invalid(_) | AppError::InvalidAt { .. })) => {
                return Ok(Rewrite::Invalid(e));
            }
            Err(e) => return Err(e),
        };
    if !prepared.changed {
        return Ok(Rewrite::Skipped);
    }
    let written = BaselineCommitter::write(
        tx,
        &current,
        &prepared,
        ACTOR_HUMAN,
        Vec::new(),
        now,
        resolver,
        &PreferredVocabularies::new(),
    )?;
    // open 批次的成员：仍在入批修订上时入批修订随之更新（拼写统一不影响升级资格与结论）
    let batch = follow_unify(tx, &current, written.record.revision, &prepared.hash)?;
    Ok(Rewrite::Revised {
        revision: written.record.revision,
        usage_changed: written.usage_changed,
        batch,
    })
}

impl App {
    /// 提交「统一资源库中的词条记录」（一个事务）：representative 必须是组中的资源库词条（400）；组不存在 404；组中
    /// 没有其它资源库词条、同一组已有排队或执行中的统一任务、或 deprecate_others 而 representative 已弃用时 409。
    /// `deprecate_others` 在这个事务中完成（[`deprecate_other_members`]）。返回 `term_unify` 任务，其它成员在此时确定。
    pub fn unify_terms(
        &self,
        group: EquivalenceGroupId,
        representative: TermId,
        deprecate_others: bool,
    ) -> AppResult<JobId> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let members = tx.equivalence_members(group)?;
        if members.is_empty() {
            return Err(AppError::NotFound(format!("equivalence group {group}")));
        }
        let library: Vec<TermId> = members
            .iter()
            .filter_map(|m| match m {
                MemberRef::Library(t) => Some(*t),
                MemberRef::Reference(_) => None,
            })
            .collect();
        if !library.contains(&representative) {
            return Err(AppError::InvalidAt {
                path: "representative".into(),
                message: format!(
                    "term {representative} is not a library member of equivalence group {group}"
                ),
            });
        }
        let others: Vec<TermId> = library
            .into_iter()
            .filter(|t| *t != representative)
            .collect();
        if others.is_empty() {
            return Err(AppError::Conflict(format!(
                "equivalence group {group} has no other library terms to unify"
            )));
        }
        for status in [JobStatus::Queued, JobStatus::Running] {
            if let Some(j) = tx.jobs_with_status(status)?.into_iter().find(|j| {
                matches!(&j.params, JobParams::TermUnify { group_id, .. } if *group_id == group)
            }) {
                return Err(AppError::Conflict(format!(
                    "equivalence group {group} is already being unified by job {} ({})",
                    j.id,
                    status.as_str()
                )));
            }
        }
        let rep = tx
            .term(representative)?
            .ok_or_else(|| AppError::Internal(format!("term {representative} is missing")))?;
        let terms_changed =
            deprecate_others && deprecate_other_members(tx.as_mut(), &rep, &others)?;
        let job = Job::new(
            JobId(self.ports.ids.ulid()),
            JobParams::TermUnify {
                group_id: group,
                representative,
                others,
            },
            Some(rep.name),
            now,
        );
        tx.insert_job(&job)?;
        tx.commit()?;
        if terms_changed {
            self.publish(Event::TermsChanged);
        }
        self.publish(Event::JobUpdated(job.id));
        self.ports.waker.wake();
        Ok(job.id)
    }

    /// 统一任务的任务项：当前基准含有其它成员的资源（含回收站中的），每个资源一项。
    pub(crate) fn plan_unify_items(&self, others: &[TermId]) -> AppResult<Vec<JobItem>> {
        let mut tx = self.ports.store.begin()?;
        Ok(tx
            .assets_with_terms(others)?
            .into_iter()
            .map(|(id, title)| JobItem {
                label: if title.is_empty() {
                    id.to_string()
                } else {
                    title
                },
                key: id.to_string(),
            })
            .collect())
    }

    /// 统一任务的一步：至多 [`STEP_ASSETS`] 个待处理的资源一个事务。usage 变化了的词条（被改写掉的降为 0、代表
    /// 词条增加）交给问题的条件维护（unknown_terms）；状态与提议不变，pending_proposals 不受影响。
    pub(crate) fn unify_job_step(
        &self,
        job_id: JobId,
        representative: TermId,
        others: &[TermId],
    ) -> AppResult<Step> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut job = tx
            .job(job_id)?
            .ok_or_else(|| AppError::NotFound(format!("job {job_id}")))?;
        let name = |tx: &mut dyn Tx, t: TermId| -> AppResult<String> {
            Ok(tx
                .term(t)?
                .ok_or_else(|| AppError::Internal(format!("term {t} is missing")))?
                .name)
        };
        let rep = name(tx.as_mut(), representative)?;
        let mut names = Vec::with_capacity(others.len());
        for t in others {
            names.push(name(tx.as_mut(), *t)?);
        }
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let resolver = Resolver::human(tx.as_mut())?;
        let items = tx.next_pending_items(job_id, STEP_ASSETS)?;
        let mut revised = Vec::new();
        let mut usage = BTreeSet::new();
        let mut batches = BTreeSet::new();
        for item in &items {
            let asset = AssetId::parse(&item.key).map_err(|e| AppError::Internal(e.to_string()))?;
            let result = match rewrite_asset(tx.as_mut(), &asset, &rep, &names, &resolver, now)? {
                Rewrite::Revised {
                    revision,
                    usage_changed,
                    batch,
                } => {
                    revised.push((asset.clone(), revision));
                    usage.extend(usage_changed);
                    batches.extend(batch);
                    let r = ItemResult::Done {
                        outcome: ItemOutcome::Unified,
                        asset_id: Some(asset),
                    };
                    job.record(&r);
                    r
                }
                Rewrite::Skipped => {
                    job.record_unify_skip();
                    ItemResult::Skipped
                }
                Rewrite::Invalid(e) => {
                    let r = ItemResult::Failed(JobError::new(e.code(), e.to_string()));
                    job.record(&r);
                    r
                }
            };
            tx.set_item_result(job_id, &item.key, &result)?;
        }
        // 被改写掉的 unknown 词条 usage 可能降为 0（unknown_terms 自动解决），代表词条可能从 0 变为被使用
        let issues = self.sync_issues(tx.as_mut(), &IssueChanges::terms(usage))?;
        tx.update_job(&job)?;
        tx.commit()?;
        Ok(Step::Continue(StepReport {
            library_changed: !revised.is_empty(),
            issues_changed: issues.changed,
            revised,
            batches: batches.into_iter().collect(),
            ..StepReport::default()
        }))
    }
}
