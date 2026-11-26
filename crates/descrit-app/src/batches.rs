//! 抽检批次（M2b 计划 §3.4.1；契约 `/api/review-batches*`）：发起（同步）、结论（在人工提交的事务中）、决定、
//! 取消、撤销，升级与撤销任务的步骤，事后缺陷与两种批次问题；统一词条记录的钩子（[`follow_unify`]）。
//!
//! - 批次的计数由存储层维护（`BatchCounters`），这里只写成员行与批次的状态；
//! - 结论按动作记录（契约 `BaselineCommit`）：抽中、尚无结论的成员上的 verify、revert、clear 记录，内容与入批
//!   修订相同为 pass，否则为 fixed；save_draft 不记录；
//! - 升级与撤销的每个成员都经 [`BaselineCommitter::restate`] 写入（修订 + 1、内容不变），每步至多
//!   [`STEP_MEMBERS`] 个成员一个事务，任务项与成员的结果在同一事务中写入，所以续跑与重试不会重复修订。

use std::collections::BTreeSet;

use descrit_domain::{
    AssetId, BatchId, BatchOutcome, BatchParams, BatchStatus, BatchVerdict, CommitKind, IssueKind,
    IssueSubject, ItemOutcome, ItemResult, Job, JobId, JobItem, JobParams, MAX_BATCH_MEMBERS,
    Promotion, ReviewState, RevisionAction, Timestamp, batch_actor, decision, defects_exceed,
    entry_skip, is_defect, promotion_eligible, sample_count, sample_order, verdict_for,
};

use crate::baseline::BaselineCommitter;
use crate::issues::{
    Applied, IssueChanges, IssueClock, IssueEffects, apply_condition, open_manual,
};
use crate::{
    App, AppError, AppResult, BaselineRecord, BatchMemberRecord, Event, MemberSet,
    ReviewBatchRecord, Step, StepReport, Tx,
};

/// 升级与撤销任务每步（一个写事务）处理的成员数上限。
pub const STEP_MEMBERS: usize = 500;

/// 发起批次的请求（契约 `ReviewBatchCreate`；selection 由调用方展开为资源列表）。
#[derive(Clone, Debug, PartialEq)]
pub struct BatchCreate {
    pub title: String,
    pub sample_rate: f64,
    pub pass_threshold: f64,
    /// 省略时为 `max(1 − pass_threshold, 0.01)`
    pub defect_threshold: Option<f64>,
    /// 省略时服务端生成 16 位十六进制随机串
    pub sample_seed: Option<String>,
}

/// `review_batches.changed` 的事件（每条至多 100 个批次，契约 `maxItems`）。
pub(crate) fn batches_changed(ids: &BTreeSet<BatchId>) -> Vec<Event> {
    ids.iter()
        .copied()
        .collect::<Vec<_>>()
        .chunks(100)
        .map(|c| Event::ReviewBatchesChanged(c.to_vec()))
        .collect()
}

/// batch_defects 的条件（批次为 passed ∧ defects ≥ 3 ∧ 缺陷率 > defect_threshold），经问题的通用生命周期
/// 打开或解决（撤销时 status 为 revoked，条件不成立，open 的问题自动解决）。
pub(crate) fn sync_batch_defects(
    tx: &mut dyn Tx,
    clock: &IssueClock<'_>,
    batch: &ReviewBatchRecord,
) -> AppResult<Applied> {
    let holds = defects_exceed(
        batch.status,
        batch.counts.defects,
        batch.counts.promoted,
        batch.defect_threshold,
    );
    apply_condition(
        tx,
        clock,
        IssueKind::BatchDefects,
        IssueSubject::Batch(batch.id),
        holds,
        || None,
    )
}

/// 一次人工提交对批次的影响。
#[derive(Debug, Default)]
pub(crate) struct CommitEffects {
    /// 本次记录的结论（契约 `BaselineCommitResult.batch_verdict`）
    pub verdict: Option<BatchVerdict>,
    /// 状态或计数变化了的批次（结论、事后缺陷、still_sampled）
    pub batches: BTreeSet<BatchId>,
    /// batch_defects 问题被打开或解决
    pub issues_changed: bool,
}

/// 人工提交（在它的事务中、写入之后）对批次的影响：
/// - 资源是 open 批次中抽中、尚无结论的成员时，按动作记录结论（`verdict_for`），`verdict_revision` 为提交之后的
///   修订（没有产生新修订时为当前修订）；
/// - 资源为 sampled、且内容改变时，是使它升级的批次的一次事后缺陷（每个成员至多一次），并重新判断 batch_defects；
/// - sampled 的资源被提交（状态离开 sampled）时，该批次的 still_sampled 变化。
pub(crate) fn on_human_commit(
    tx: &mut dyn Tx,
    clock: &IssueClock<'_>,
    current: &BaselineRecord,
    kind: CommitKind,
    new_hash: &str,
    revision_after: u64,
    changed: bool,
) -> AppResult<CommitEffects> {
    let mut out = CommitEffects::default();
    if let Some(batch) = current.open_batch
        && let Some(mut m) = tx.batch_member(batch, &current.asset_id)?
        && !m.detached
        && m.verdict == Some(BatchVerdict::Pending)
        && let Some(v) = verdict_for(kind, new_hash, &m.entry_hash)
    {
        m.verdict = Some(v);
        m.verdict_revision = Some(revision_after);
        tx.update_batch_member(&m)?;
        out.verdict = Some(v);
        out.batches.insert(batch);
    }
    if current.review_state == ReviewState::Sampled
        && changed
        && let Some(batch) = current.review_batch
    {
        out.batches.insert(batch);
        if is_defect(current.review_state, &current.content_hash, new_hash)
            && let Some(mut m) = tx.batch_member(batch, &current.asset_id)?
            && !m.detached
            && !m.defect
        {
            m.defect = true;
            tx.update_batch_member(&m)?;
            let record = tx
                .review_batch(batch)?
                .ok_or_else(|| AppError::Internal(format!("review batch {batch} is missing")))?;
            out.issues_changed = matches!(
                sync_batch_defects(tx, clock, &record)?,
                Applied::Opened | Applied::Resolved
            );
        }
    }
    Ok(out)
}

/// 统一词条记录的钩子（`unify::rewrite_asset` 在改写基准的同一事务中调用）：资源是某个 open 批次的成员、且改写之前仍在入批
/// 修订上（`before.revision == entry_revision`）时，把入批修订与哈希更新为统一产生的修订，拼写统一不影响升级资格
/// 与结论。已离开入批修订的成员不更新（它已不再有资格，统一不能让它重新获得资格）。返回更新了入批信息的批次。
pub(crate) fn follow_unify(
    tx: &mut dyn Tx,
    before: &BaselineRecord,
    new_revision: u64,
    new_hash: &str,
) -> AppResult<Option<BatchId>> {
    let Some(batch) = before.open_batch else {
        return Ok(None);
    };
    let Some(mut m) = tx.batch_member(batch, &before.asset_id)? else {
        return Ok(None);
    };
    if m.detached || m.entry_revision != before.revision {
        return Ok(None);
    }
    m.entry_revision = new_revision;
    m.entry_hash = new_hash.to_string();
    tx.update_batch_member(&m)?;
    Ok(Some(batch))
}

/// 一个批次任务成员的处理结果。
enum MemberStep {
    /// 产生了新修订
    Revised(u64),
    Skipped,
}

impl App {
    fn batch_clock(&self) -> IssueClock<'_> {
        IssueClock {
            now: self.ports.clock.now(),
            ids: self.ports.ids.as_ref(),
        }
    }

    fn publish_batches(&self, ids: &BTreeSet<BatchId>) {
        for e in batches_changed(ids) {
            self.publish(e);
        }
    }

    /// 发起抽检批次（同步，一个事务）。`assets` 为展开后的选择：其中 status=active、审核状态为 draft 或 derived、
    /// 不在其它 open 批次中的资源成为成员，其余跳过；没有可以入批的资源时 409，超过 10 万个时 400。成员按
    /// `sha256(sample_seed ‖ asset_id)` 排序，取前 `max(1, ceil(n × sample_rate))` 个为抽中。
    pub fn create_review_batch(&self, req: BatchCreate, assets: &[AssetId]) -> AppResult<BatchId> {
        let seed = match req.sample_seed {
            Some(s) => s,
            None => format!("{:016x}", self.ports.ids.ulid().0 as u64),
        };
        let params = BatchParams::new(
            &req.title,
            req.sample_rate,
            req.pass_threshold,
            req.defect_threshold,
            seed,
        )?;
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let eligible: Vec<_> = tx
            .entry_candidates(assets)?
            .into_iter()
            .filter(|c| entry_skip(c.status, c.review_state, c.open_batch.is_some()).is_none())
            .collect();
        if eligible.is_empty() {
            return Err(AppError::Conflict(
                "no asset in the selection can join a review batch".into(),
            ));
        }
        if eligible.len() > MAX_BATCH_MEMBERS {
            return Err(AppError::Invalid(format!(
                "a review batch can have at most {MAX_BATCH_MEMBERS} members ({} eligible)",
                eligible.len()
            )));
        }
        let ids: Vec<AssetId> = eligible.iter().map(|c| c.asset_id.clone()).collect();
        let order = sample_order(&params.sample_seed, &ids);
        let k = sample_count(ids.len(), params.sample_rate);
        let mut rank = vec![0u64; ids.len()];
        for (r, &i) in order.iter().enumerate() {
            rank[i] = r as u64;
        }
        let id = BatchId(self.ports.ids.ulid());
        tx.insert_review_batch(&ReviewBatchRecord {
            id,
            title: params.title,
            sample_rate: params.sample_rate,
            sample_seed: params.sample_seed,
            pass_threshold: params.pass_threshold,
            defect_threshold: params.defect_threshold,
            status: BatchStatus::Open,
            counts: Default::default(),
            decided_excluded: None,
            job_id: None,
            created_at: now,
            decided_at: None,
            closed_at: None,
        })?;
        let mut members: Vec<BatchMemberRecord> = eligible
            .into_iter()
            .zip(rank)
            .map(|(c, rank)| {
                let sampled = (rank as usize) < k;
                BatchMemberRecord {
                    batch: id,
                    asset: c.asset_id,
                    entry_revision: c.revision,
                    entry_hash: c.content_hash,
                    entry_protected: c.protected,
                    sampled,
                    sample_rank: rank,
                    verdict: sampled.then_some(BatchVerdict::Pending),
                    verdict_revision: None,
                    promotion: None,
                    defect: false,
                    detached: false,
                }
            })
            .collect();
        // 按主键顺序插入（成员表按 (batch_id, asset_id) 组织）
        members.sort_by(|a, b| a.asset.cmp(&b.asset));
        tx.insert_batch_members(&members)?;
        tx.commit()?;
        self.publish_batches(&BTreeSet::from([id]));
        Ok(id)
    }

    fn load_batch(tx: &mut dyn Tx, id: BatchId) -> AppResult<ReviewBatchRecord> {
        tx.review_batch(id)?
            .ok_or_else(|| AppError::NotFound(format!("review batch {id}")))
    }

    /// 决定（一个事务）：只有 decidable 时可以，否则 409。成员不再占用 open 批次的名额；通过时创建
    /// review_promote 任务，失败时开 batch_failed 问题（快照为决定时的合格率）。
    pub fn decide_review_batch(&self, id: BatchId) -> AppResult<()> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut batch = Self::load_batch(tx.as_mut(), id)?;
        let counts = batch.counts.verdicts();
        let Some(outcome) = decision(batch.status, &counts, batch.pass_threshold) else {
            return Err(AppError::Conflict(format!(
                "review batch {id} cannot be decided now (status {})",
                batch.status.as_str()
            )));
        };
        // 成员随批次离开 open 而不再占用名额（open 批次的成员关系由批次状态得出）；verdicts、excluded 与 pass_rate
        // 冻结为决定时的值（结论之后不再记录，excluded 另存一份）
        batch.status = outcome.status();
        batch.decided_at = Some(now);
        batch.decided_excluded = Some(batch.counts.excluded);
        let mut job = None;
        let mut issue_opened = false;
        match outcome {
            BatchOutcome::Passed => {
                let j = Job::new(
                    JobId(self.ports.ids.ulid()),
                    JobParams::ReviewPromote { batch_id: id },
                    Some(batch.title.clone()),
                    now,
                );
                tx.insert_job(&j)?;
                batch.job_id = Some(j.id);
                job = Some(j.id);
            }
            BatchOutcome::Failed => {
                // 提前失败时至少有一个 fixed，所以合格率总有值
                let rate = counts.pass_rate().unwrap_or(0.0);
                issue_opened = open_manual(
                    tx.as_mut(),
                    &self.batch_clock(),
                    IssueKind::BatchFailed,
                    IssueSubject::Batch(id),
                    Some(serde_json::json!({ "pass_rate": rate }).to_string()),
                )?;
            }
        }
        tx.update_review_batch(&batch)?;
        tx.commit()?;
        self.publish_batches(&BTreeSet::from([id]));
        if issue_opened {
            self.publish(Event::IssuesChanged);
        }
        if let Some(j) = job {
            self.publish(Event::JobUpdated(j));
            self.ports.waker.wake();
        }
        Ok(())
    }

    /// 取消 open 的批次：已记录的结论与因此 verified 的资源不变，成员不再占用 open 批次的名额。不是 open 时 409。
    pub fn cancel_review_batch(&self, id: BatchId) -> AppResult<()> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut batch = Self::load_batch(tx.as_mut(), id)?;
        if batch.status != BatchStatus::Open {
            return Err(AppError::Conflict(format!(
                "review batch {id} is {}; only open batches can be cancelled",
                batch.status.as_str()
            )));
        }
        batch.status = BatchStatus::Cancelled;
        batch.closed_at = Some(now);
        tx.update_review_batch(&batch)?;
        tx.commit()?;
        self.publish_batches(&BTreeSet::from([id]));
        Ok(())
    }

    /// 撤销已通过的批次：状态立即变为 revoked，创建 review_revoke 任务（仍因本批次处于 sampled 的成员回到 draft、
    /// protected 恢复为入批时的值），本批次的 batch_defects 问题随之自动解决。不是 passed、或升级任务仍在排队或
    /// 执行时 409。
    pub fn revoke_review_batch(&self, id: BatchId) -> AppResult<()> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut batch = Self::load_batch(tx.as_mut(), id)?;
        if batch.status != BatchStatus::Passed {
            return Err(AppError::Conflict(format!(
                "review batch {id} is {}; only passed batches can be revoked",
                batch.status.as_str()
            )));
        }
        if let Some(j) = batch.job_id
            && let Some(job) = tx.job(j)?
            && !job.status.is_finished()
        {
            return Err(AppError::Conflict(format!(
                "the promotion job {j} of review batch {id} is still {}",
                job.status.as_str()
            )));
        }
        batch.status = BatchStatus::Revoked;
        batch.closed_at = Some(now);
        let job = Job::new(
            JobId(self.ports.ids.ulid()),
            JobParams::ReviewRevoke { batch_id: id },
            Some(batch.title.clone()),
            now,
        );
        tx.insert_job(&job)?;
        batch.job_id = Some(job.id);
        let applied = sync_batch_defects(tx.as_mut(), &self.batch_clock(), &batch)?;
        tx.update_review_batch(&batch)?;
        tx.commit()?;
        self.publish_batches(&BTreeSet::from([id]));
        if matches!(applied, Applied::Opened | Applied::Resolved) {
            self.publish(Event::IssuesChanged);
        }
        self.publish(Event::JobUpdated(job.id));
        self.ports.waker.wake();
        Ok(())
    }

    /// 升级任务完成时（在结束任务的事务中）按最终的 promoted 重新判断 batch_defects：升级期间的事后缺陷按当时
    /// 较小的分母判断，打开的问题在分母增长之后不再成立时自动解决。返回问题是否被打开或解决。
    pub(crate) fn recheck_batch_defects(&self, tx: &mut dyn Tx, batch: BatchId) -> AppResult<bool> {
        let Some(record) = tx.review_batch(batch)? else {
            return Ok(false);
        };
        Ok(matches!(
            sync_batch_defects(tx, &self.batch_clock(), &record)?,
            Applied::Opened | Applied::Resolved
        ))
    }

    /// 批次任务的任务项：升级任务为未抽中、还没有升级结果的成员，撤销任务为升级过的成员（每个成员一项）。
    pub(crate) fn plan_review_items(&self, params: &JobParams) -> AppResult<Vec<JobItem>> {
        let (batch, set) = match params {
            JobParams::ReviewPromote { batch_id } => (*batch_id, MemberSet::Unpromoted),
            JobParams::ReviewRevoke { batch_id } => (*batch_id, MemberSet::Promoted),
            _ => return Ok(Vec::new()),
        };
        let mut tx = self.ports.store.begin()?;
        Ok(tx
            .batch_task_members(batch, set)?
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

    /// 批次任务的一步：至多 [`STEP_MEMBERS`] 个待处理的成员一个事务。升级任务只在批次仍为 passed 时升级，撤销任务
    /// 只在批次为 revoked 时撤销；否则（例如撤销之后重试升级任务）跳过。
    pub(crate) fn review_job_step(&self, job_id: JobId, batch_id: BatchId) -> AppResult<Step> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut job = tx
            .job(job_id)?
            .ok_or_else(|| AppError::NotFound(format!("job {job_id}")))?;
        let revoke = matches!(job.params, JobParams::ReviewRevoke { .. });
        let batch = Self::load_batch(tx.as_mut(), batch_id)?;
        let active = batch.status
            == if revoke {
                BatchStatus::Revoked
            } else {
                BatchStatus::Passed
            };
        let actor = batch_actor(batch_id);
        let items = tx.next_pending_items(job_id, STEP_MEMBERS)?;
        let mut revised = Vec::new();
        for item in &items {
            let asset = AssetId::parse(&item.key).map_err(|e| AppError::Internal(e.to_string()))?;
            let step = if !active {
                MemberStep::Skipped
            } else if revoke {
                revoke_member(tx.as_mut(), batch_id, &asset, &actor, now)?
            } else {
                promote_member(tx.as_mut(), batch_id, &asset, &actor, now)?
            };
            let result = match step {
                MemberStep::Revised(rev) => {
                    revised.push((asset.clone(), rev));
                    let r = ItemResult::Done {
                        outcome: ItemOutcome::ReviewChanged,
                        asset_id: Some(asset),
                    };
                    job.record(&r);
                    r
                }
                MemberStep::Skipped => {
                    job.record_review_skip();
                    ItemResult::Skipped
                }
            };
            tx.set_item_result(job_id, &item.key, &result)?;
        }
        // 状态变化（sampled ↔ draft）改变 pending_proposals 的条件
        let issues = self.sync_issues(
            tx.as_mut(),
            &IssueChanges::assets(revised.iter().map(|(a, _)| a.clone())),
        )?;
        tx.update_job(&job)?;
        tx.commit()?;
        let changed = !revised.is_empty();
        Ok(Step::Continue(StepReport {
            library_changed: changed,
            issues_changed: issues.changed,
            revised,
            batches: vec![batch_id],
            ..StepReport::default()
        }))
    }
}

/// 升级一个未抽中的成员：有资格（`promotion_eligible`，含「不是其它 open 批次的成员」）时修订 + 1、内容不变，
/// action batch_pass、actor `batch:<id>`、protected = 0、review_batch_id 为本批次，promotion = promoted；否则
/// promotion = skipped（计入 `promotion.skipped` 与 `ReviewBatchJobResult.skipped`）。脱离的成员（资源被清除过）
/// 一律 skipped：同一个文件再导入的资源从未加入本批次，即使它的修订与入批修订相同。
fn promote_member(
    tx: &mut dyn Tx,
    batch: BatchId,
    asset: &AssetId,
    actor: &str,
    now: Timestamp,
) -> AppResult<MemberStep> {
    let Some(mut m) = tx.batch_member(batch, asset)? else {
        return Ok(MemberStep::Skipped);
    };
    if m.sampled || m.promotion.is_some() {
        return Ok(MemberStep::Skipped);
    }
    let current = if m.detached {
        None
    } else {
        tx.baseline(asset)?.filter(|b| {
            // 本批次已不是 open，open_batch 有值即为其它 open 批次
            promotion_eligible(
                b.status,
                b.revision,
                m.entry_revision,
                b.review_state,
                b.open_batch.is_some(),
            )
        })
    };
    let Some(current) = current else {
        m.promotion = Some(Promotion::Skipped);
        tx.update_batch_member(&m)?;
        return Ok(MemberStep::Skipped);
    };
    let rev = BaselineCommitter::restate(
        tx,
        &current,
        ReviewState::Sampled,
        false,
        RevisionAction::BatchPass,
        actor,
        Some(batch),
        now,
    )?;
    m.promotion = Some(Promotion::Promoted);
    tx.update_batch_member(&m)?;
    Ok(MemberStep::Revised(rev))
}

/// 撤销一个升级过的成员：仍因本批次处于 sampled 时回到 draft，protected 恢复为入批时的值，修订 + 1、内容不变，
/// action batch_revoke，promotion = revoked；之后被修改或确认过的（不再因本批次处于 sampled）与脱离的跳过。
fn revoke_member(
    tx: &mut dyn Tx,
    batch: BatchId,
    asset: &AssetId,
    actor: &str,
    now: Timestamp,
) -> AppResult<MemberStep> {
    let Some(mut m) = tx.batch_member(batch, asset)? else {
        return Ok(MemberStep::Skipped);
    };
    if m.detached || m.promotion != Some(Promotion::Promoted) {
        return Ok(MemberStep::Skipped);
    }
    let Some(current) = tx
        .baseline(asset)?
        .filter(|b| b.review_batch == Some(batch))
    else {
        return Ok(MemberStep::Skipped);
    };
    let rev = BaselineCommitter::restate(
        tx,
        &current,
        ReviewState::Draft,
        m.entry_protected,
        RevisionAction::BatchRevoke,
        actor,
        None,
        now,
    )?;
    m.promotion = Some(Promotion::Revoked);
    tx.update_batch_member(&m)?;
    Ok(MemberStep::Revised(rev))
}

/// 问题效果的合并（提交时 sync 与 batch_defects 各自的变化）。
pub(crate) fn merge_issue_effects(mut effects: IssueEffects, batch_issues: bool) -> IssueEffects {
    effects.changed |= batch_issues;
    effects
}
