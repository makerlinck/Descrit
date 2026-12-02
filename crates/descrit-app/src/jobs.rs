//! 任务：创建、取消、重试、清除，以及调度器逐项执行时调用的步骤。

use descrit_domain::{
    AssetId, AssetStatus, BatchId, BuildId, CancelEffect, DatasetId, ImportSource, IssueKind,
    IssueSubject, ItemOutcome, ItemResult, Job, JobError, JobId, JobItem, JobParams, JobStatus,
    ResourceClass, RunStatus, UploadState,
};

use crate::issues::IssueChanges;
use crate::{App, AppError, AppResult, Event};

/// 执行一步后的结果。
#[derive(Debug, Clone, PartialEq)]
// 每步返回一次、不成批存放，变化的列表不必装箱
#[allow(clippy::large_enum_variant)]
pub enum Step {
    /// 处理了一项（或完成了扫描），任务继续
    Continue(StepReport),
    /// 任务已结束（或已不在 running 状态）
    Finished(JobStatus),
}

/// 一步中发生的、需要通知前端的变化。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StepReport {
    /// 新增、修改、合并来源或清除的资源
    pub asset: Option<AssetId>,
    /// 集合成员或计数发生了变化
    pub collections_changed: bool,
    /// 基准产生了新修订：(资源, 新的当前修订)
    pub baseline: Option<(AssetId, u64)>,
    /// 提议发生了变化的资源
    pub proposals: Option<AssetId>,
    /// 词表发生了变化（自动新建了 unknown 词条）
    pub terms_changed: bool,
    /// 资源库计数可能变化
    pub library_changed: bool,
    /// 有问题被打开、解决或删除（open 问题数变化了的资源放在 `asset` 或 `revised` 中）
    pub issues_changed: bool,
    /// 批次任务一步中产生了新修订的资源：(资源, 新的当前修订)（每步至多 500 个）
    pub revised: Vec<(AssetId, u64)>,
    /// 状态或计数变化了的抽检批次
    pub batches: Vec<BatchId>,
    /// 运行状态与统计、产物或修补变化了的构建（编译任务）
    pub builds: Vec<(DatasetId, BuildId)>,
    /// 变化了的数据集（导出记录的计数）
    pub datasets: Vec<DatasetId>,
    /// 一步处理了多项时各项的变化（含远程 run 的标注任务一步处理一批资源）
    pub items: Vec<StepReport>,
}

impl App {
    /// 清空回收站（以任务执行）。
    pub fn empty_trash(&self) -> AppResult<JobId> {
        let job = Job::new(
            JobId(self.ports.ids.ulid()),
            JobParams::TrashPurge,
            None,
            self.ports.clock.now(),
        );
        let mut tx = self.ports.store.begin()?;
        tx.insert_job(&job)?;
        tx.commit()?;
        self.publish(Event::JobUpdated(job.id));
        self.ports.waker.wake();
        Ok(job.id)
    }

    /// queued 的任务立即取消；running 的任务在当前项处理完后取消。剩余 pending 项记为 skipped。
    pub fn cancel_job(&self, id: JobId) -> AppResult<()> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut job = tx
            .job(id)?
            .ok_or_else(|| AppError::NotFound(format!("job {id}")))?;
        let effect = job.request_cancel(now)?;
        let mut closed_upload = None;
        let mut subject_events = Vec::new();
        if effect == CancelEffect::Immediate {
            let skipped = tx.skip_pending_items(id)?;
            job.skip_pending(skipped);
            subject_events = sync_job_subject(tx.as_mut(), &job, now)?;
            if let JobParams::Import {
                source: ImportSource::Upload { session_id },
                ..
            } = &job.params
                && let Some(mut session) = tx.upload(*session_id)?
                && session.state == UploadState::Open
            {
                session.state = UploadState::Cancelled;
                tx.update_upload(&session)?;
                closed_upload = Some(session.id);
            }
        }
        tx.update_job(&job)?;
        tx.commit()?;
        if let Some(session) = closed_upload {
            self.remove_staged_session(session);
        }
        // queued 时取消的导出（例如重启后回到 queued 的）也可能留有之前写到一半的临时文件（N3）
        if effect == CancelEffect::Immediate
            && let JobParams::Export { export_id } = job.params
        {
            self.remove_export_temps(export_id);
        }
        // 获取任务：queued 时（例如失败后重试、重启后回到 queued）删除已下载的部分；running 时立即中止下载，
        // 由下一步结束任务并删除
        if matches!(job.params, JobParams::Fetch { .. }) {
            match effect {
                CancelEffect::Immediate => self.discard_fetch(&job),
                CancelEffect::Deferred => self.abort_job(id),
            }
        }
        // 标注任务：running 时中止在途的远程请求（这些项保持 pending，随后被跳过）
        if matches!(job.params, JobParams::Annotate { .. }) && effect == CancelEffect::Deferred {
            self.abort_job(id);
        }
        self.publish(Event::JobUpdated(id));
        for e in subject_events {
            self.publish(e);
        }
        Ok(())
    }

    /// 重试（契约 `retry`）：整体失败的任务重新执行；可重试的失败项重新置为 pending，
    /// 只取决于内容的失败项保持 failed。没有可重试的内容（`Job.retryable = false`）时返回冲突。
    pub fn retry_job(&self, id: JobId) -> AppResult<()> {
        // 导出任务：先检查目录与并发的导出（读文件系统，在事务之外；并发导出在下面的事务中再查一次，N1）
        let pre = {
            let mut tx = self.ports.store.begin()?;
            tx.job(id)?
                .ok_or_else(|| AppError::NotFound(format!("job {id}")))?
        };
        if let JobParams::Export { export_id } = pre.params
            && matches!(pre.status, JobStatus::Cancelled | JobStatus::Failed)
        {
            self.check_export_retry(export_id)?;
        }
        // 获取任务：清单项已是 installed 或 present 时 409（details.state）
        if let JobParams::Fetch { item_id, .. } = &pre.params
            && pre.status == JobStatus::Failed
        {
            self.check_fetch_retry(item_id)?;
        }
        let mut tx = self.ports.store.begin()?;
        let mut job = tx
            .job(id)?
            .ok_or_else(|| AppError::NotFound(format!("job {id}")))?;
        // compile / export 任务的编译运行或导出记录已被删除（删除了构建、目标或数据集）：409（契约 0e865cf）
        let subject_exists = match &job.params {
            JobParams::Compile { run_id } => tx.run(*run_id)?.is_some(),
            JobParams::Export { export_id } => tx.export(*export_id)?.is_some(),
            _ => true,
        };
        if !subject_exists {
            return Err(AppError::Conflict(format!(
                "the compile run or export record of job {id} has been deleted"
            )));
        }
        // 获取任务：同一清单项已有另一个排队中或进行中的获取任务时 409（details.job_id）
        if let JobParams::Fetch { item_id, .. } = &job.params
            && job.status == JobStatus::Failed
        {
            self.check_fetch_retry_tx(tx.as_mut(), &job, item_id)?;
            job.fetch.clear_rate();
        }
        let (was_failed, failed_before) = (job.status == JobStatus::Failed, job.failed);
        // 被取消的 compile 与 export 任务：跳过的项重新置为 pending，继续处理剩余的项
        let resume = job.status == JobStatus::Cancelled && job.kind().resumable_after_cancel();
        job.retry()?;
        let reset = tx.reset_failed_items(id)?;
        job.failed = failed_before - reset;
        let mut reopened = reset;
        if resume {
            let pending = tx.reset_skipped_items(id)?;
            job.skipped = job.skipped.saturating_sub(pending);
            reopened += pending;
        } else if reset == 0 && !was_failed {
            return Err(AppError::Conflict(format!(
                "job {id} has no retryable failed items (their content is unsupported)"
            )));
        }
        if let JobParams::Export { export_id } = &job.params
            && let Some(record) = tx.export(*export_id)?
        {
            crate::exports::overlapping_export(tx.as_mut(), &record.path, Some(record.id))?;
            // jsonl：重新执行的项成功后 metadata.jsonl 要重写（N2）
            if reopened > 0
                && matches!(record.spec, descrit_domain::ExportSpec::Jsonl { .. })
                && tx.reset_done_item(id, descrit_domain::JSONL_FILE)?
            {
                job.done = job.done.saturating_sub(1);
            }
        }
        let events = sync_job_subject(tx.as_mut(), &job, self.ports.clock.now())?;
        tx.update_job(&job)?;
        tx.commit()?;
        self.publish(Event::JobUpdated(id));
        for e in events {
            self.publish(e);
        }
        self.ports.waker.wake();
        Ok(())
    }

    /// 移除一个已结束的任务（done / failed / cancelled，含有失败项的也可以），并清理它残留的暂存数据。
    pub fn delete_job(&self, id: JobId) -> AppResult<()> {
        let mut tx = self.ports.store.begin()?;
        let job = tx
            .job(id)?
            .ok_or_else(|| AppError::NotFound(format!("job {id}")))?;
        if !job.status.is_finished() {
            return Err(AppError::Conflict(format!(
                "job {id} is {}; only finished jobs can be removed",
                job.status.as_str()
            )));
        }
        tx.delete_job(id)?;
        tx.commit()?;
        if let JobParams::Import {
            source: ImportSource::Upload { session_id },
            ..
        } = &job.params
        {
            self.remove_staged_session(*session_id);
        }
        // 失败的获取任务保留的下载部分随任务一起删除
        self.discard_fetch(&job);
        Ok(())
    }

    /// 清除「已处理」的任务：done 或 cancelled、且没有失败项。返回删除数量。
    pub fn clear_finished_jobs(&self) -> AppResult<u64> {
        let mut tx = self.ports.store.begin()?;
        let mut removed = Vec::new();
        for status in [JobStatus::Done, JobStatus::Cancelled] {
            for job in tx.jobs_with_status(status)? {
                if job.failed == 0 {
                    tx.delete_job(job.id)?;
                    removed.push(job);
                }
            }
        }
        tx.commit()?;
        for job in &removed {
            if let JobParams::Import {
                source: ImportSource::Upload { session_id },
                ..
            } = &job.params
            {
                self.remove_staged_session(*session_id);
            }
            self.discard_fetch(job);
        }
        // 顺带清理其它不再需要的暂存文件（例如被取消的上传中跳过的项）
        if let Err(e) = self.sweep_upload_staging(false) {
            tracing::warn!(error = %e, "upload staging sweep failed");
        }
        Ok(removed.len() as u64)
    }

    /// 进程启动时调用：把 running 的任务改回 queued，续跑未完成项。
    pub fn recover_jobs(&self) -> AppResult<u64> {
        let mut tx = self.ports.store.begin()?;
        let running = tx.jobs_with_status(JobStatus::Running)?;
        let now = self.ports.clock.now();
        let mut events = Vec::new();
        for mut job in running.iter().cloned() {
            job.requeue();
            // 编译运行与导出记录的状态随任务回到 queued
            events.extend(sync_job_subject(tx.as_mut(), &job, now)?);
            tx.update_job(&job)?;
        }
        tx.commit()?;
        for e in events {
            self.publish(e);
        }
        Ok(running.len() as u64)
    }

    /// 取出可以开始的最早任务并标记为 running。
    ///
    /// 互斥（`JobKind::exclusive_with`）：清空回收站与一切任务互斥（清除会删除 CAS 文件与资源行，导入会按内容
    /// 复用已有的文件与资源，两者同时执行可能留下文件缺失的 active 资源）；标注任务之间互斥。按创建顺序检查
    /// 排队的任务：一个任务可以开始，当且仅当它与正在执行的任务、以及排在它前面仍在等待的任务都不互斥。
    /// 这样互斥的任务之间保持先后顺序（不会饿死清空回收站），不互斥的任务（例如排在一个等待中的标注任务后面的
    /// 导入）不必等待。`classes` 为还有空闲槽位的资源类。
    pub fn claim_next_job(&self, classes: &[ResourceClass]) -> AppResult<Option<JobId>> {
        Ok(self.claim_next(classes)?.map(|(id, _)| id))
    }

    /// 同 [`App::claim_next_job`]，另外返回任务的资源类（调度器按资源类计数槽位）。
    pub fn claim_next(
        &self,
        classes: &[ResourceClass],
    ) -> AppResult<Option<(JobId, ResourceClass)>> {
        let mut tx = self.ports.store.begin()?;
        let queued = tx.runnable_jobs()?;
        let running = tx.jobs_with_status(JobStatus::Running)?;
        let mut ahead: Vec<&Job> = Vec::new();
        let mut chosen = None;
        for job in &queued {
            let blocked = running
                .iter()
                .chain(ahead.iter().copied())
                .any(|other| other.kind().exclusive_with(job.kind()));
            if !blocked && classes.contains(&job.resource_class) {
                chosen = Some(job.clone());
                break;
            }
            ahead.push(job);
        }
        let Some(mut job) = chosen else {
            return Ok(None);
        };
        let now = self.ports.clock.now();
        job.start(now)?;
        // 编译运行与导出记录的状态随任务变为 running（导出记录的状态改变推送 datasets.changed）
        let events = sync_job_subject(tx.as_mut(), &job, now)?;
        tx.update_job(&job)?;
        tx.commit()?;
        for e in events {
            self.publish(e);
        }
        // 编译任务与含远程 run 的标注任务每次开始执行（首次与续跑）时重新读取词表、提供方的配置与凭据
        self.forget_run_state(job.id);
        Ok(Some((job.id, job.resource_class)))
    }

    /// 执行任务的下一步：生成任务项、处理一项，或者结束任务。取消在两项之间生效。
    pub fn run_job_step(&self, id: JobId) -> AppResult<Step> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut job = tx
            .job(id)?
            .ok_or_else(|| AppError::NotFound(format!("job {id}")))?;
        if job.status != JobStatus::Running {
            return Ok(Step::Finished(job.status));
        }
        if job.cancel_requested {
            let skipped = tx.skip_pending_items(id)?;
            job.skip_pending(skipped);
            job.finish(now);
            let events = sync_job_subject(tx.as_mut(), &job, now)?;
            tx.update_job(&job)?;
            tx.commit()?;
            self.tidy_finished_upload(&job);
            self.finished_job(&job, events);
            return Ok(Step::Finished(job.status));
        }
        if !job.planned {
            drop(tx);
            if let JobParams::Annotate { runs, .. } = &job.params {
                return self.plan_annotate(&job, runs);
            }
            return self.plan_job(job);
        }
        // 获取任务一步下载全部文件并安装（文件在下载过程中逐个记为完成，安装在最后）
        if matches!(job.params, JobParams::Fetch { .. }) {
            drop(tx);
            return self.fetch_job_step(job);
        }
        let Some(item) = tx.next_pending_item(id)? else {
            job.finish(now);
            let subject_events = sync_job_subject(tx.as_mut(), &job, now)?;
            // 升级任务完成：promoted 不再增长，按最终的分母重新判断 batch_defects（升级期间按较小的分母打开的
            // 问题随之自动解决）
            let defects = match job.params {
                JobParams::ReviewPromote { batch_id } => self
                    .recheck_batch_defects(tx.as_mut(), batch_id)?
                    .then_some(batch_id),
                _ => None,
            };
            tx.update_job(&job)?;
            tx.commit()?;
            self.tidy_finished_upload(&job);
            self.finished_job(&job, subject_events);
            if let Some(batch) = defects {
                self.publish(Event::IssuesChanged);
                for e in crate::batches::batches_changed(&std::collections::BTreeSet::from([batch]))
                {
                    self.publish(e);
                }
            }
            return Ok(Step::Finished(job.status));
        };
        drop(tx);

        match &job.params {
            JobParams::Import {
                source,
                collection_id,
            } => {
                let (result, collections_changed) =
                    self.import_item(id, source, *collection_id, &item)?;
                let asset = match result {
                    ItemResult::Done { asset_id, .. } => asset_id,
                    _ => None,
                };
                Ok(Step::Continue(StepReport {
                    library_changed: asset.is_some(),
                    asset,
                    collections_changed,
                    ..StepReport::default()
                }))
            }
            JobParams::TrashPurge => self.purge_item(id, &item),
            JobParams::Annotate {
                runs,
                region,
                description,
            } => {
                if region.is_some() || description.is_some() {
                    self.annotate_remote_step(&job, runs, region.as_ref(), description.as_ref())
                } else {
                    self.annotate_item(&job, runs, &item)
                }
            }
            JobParams::ReviewPromote { batch_id } | JobParams::ReviewRevoke { batch_id } => {
                self.review_job_step(id, *batch_id)
            }
            JobParams::TermUnify {
                representative,
                others,
                ..
            } => self.unify_job_step(id, *representative, others),
            JobParams::Compile { run_id } => self.compile_job_step(id, *run_id),
            JobParams::Export { export_id } => self.export_job_step(id, *export_id),
            JobParams::Fetch { .. } => self.fetch_job_step(job.clone()),
        }
    }

    /// 任务结束：推送编译运行与导出记录的变化，清掉编译的运行上下文。
    fn finished_job(&self, job: &Job, events: Vec<Event>) {
        if matches!(
            job.params,
            JobParams::Compile { .. } | JobParams::Annotate { .. }
        ) {
            self.forget_run_state(job.id);
        }
        // 导出结束（完成、失败或取消）：删除本次导出留下的临时文件（完成时也可能有：失败或跳过的项写到一半的，N3）
        if let JobParams::Export { export_id } = job.params {
            self.remove_export_temps(export_id);
        }
        // 被取消的获取任务：删除已下载的部分（失败的保留，重试时续传）
        if job.status == JobStatus::Cancelled {
            self.discard_fetch(job);
        }
        for e in events {
            self.publish(e);
        }
    }

    /// 任务执行中出现意外错误时，把任务整体标记为失败。
    pub fn fail_job(&self, id: JobId, error: &AppError) -> AppResult<()> {
        let mut tx = self.ports.store.begin()?;
        let Some(mut job) = tx.job(id)? else {
            return Ok(());
        };
        if job.status.is_finished() {
            return Ok(());
        }
        let now = self.ports.clock.now();
        job.fail(JobError::new(error.code(), error.to_string()), now);
        let events = sync_job_subject(tx.as_mut(), &job, now)?;
        tx.update_job(&job)?;
        tx.commit()?;
        self.finished_job(&job, events);
        Ok(())
    }

    fn plan_job(&self, job: Job) -> AppResult<Step> {
        // 获取任务按字节计数：total 为清单中的总字节数
        let mut bytes = None;
        let planned: Result<Vec<JobItem>, JobError> = match &job.params {
            JobParams::Import {
                source: ImportSource::Paths { paths, recursive },
                ..
            } => self.scan_import_paths(paths, *recursive),
            // 上传任务的项在上传时生成
            JobParams::Import {
                source: ImportSource::Upload { .. },
                ..
            } => Ok(Vec::new()),
            JobParams::TrashPurge => {
                let mut tx = self.ports.store.begin()?;
                Ok(tx
                    .trashed_assets()?
                    .into_iter()
                    .map(|(id, title)| JobItem {
                        key: id.to_string(),
                        label: title,
                    })
                    .collect())
            }
            // 标注任务的项在提交时生成，开始前的准备见 plan_annotate
            JobParams::Annotate { .. } => Ok(Vec::new()),
            // 批次任务：每个要处理的成员一项（决定或撤销时不生成，使那两个请求与成员数无关）
            JobParams::ReviewPromote { .. } | JobParams::ReviewRevoke { .. } => {
                Ok(self.plan_review_items(&job.params)?)
            }
            // 统一任务：每个含有其它成员的资源一项（开始时生成，提交请求与资源数无关）
            JobParams::TermUnify { others, .. } => Ok(self.plan_unify_items(others)?),
            // 编译任务：每个快照条目一项；导出任务：每个要导出的产物一项（新建构建与导出的请求与成员数无关）
            JobParams::Compile { run_id } => Ok(self.plan_compile_items(*run_id)?),
            JobParams::Export { export_id } => Ok(self.plan_export_items(*export_id)?),
            JobParams::Fetch { item_id, .. } => {
                self.plan_fetch_items(item_id).map(|(items, total)| {
                    bytes = Some(total);
                    items
                })
            }
        };
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        // 重新读取：扫描期间可能收到了取消请求
        let mut fresh = tx
            .job(job.id)?
            .ok_or_else(|| AppError::NotFound(format!("job {}", job.id)))?;
        match planned {
            Ok(items) => {
                tx.insert_items(job.id, &items)?;
                let total = tx.item_count(job.id)?;
                fresh.plan(bytes.unwrap_or(total));
                tx.update_job(&fresh)?;
                tx.commit()?;
                Ok(Step::Continue(StepReport::default()))
            }
            Err(error) => {
                fresh.fail(error, now);
                tx.update_job(&fresh)?;
                tx.commit()?;
                Ok(Step::Finished(JobStatus::Failed))
            }
        }
    }

    /// 清除回收站中的一个资源：先在事务里删除元数据行，提交后删除 CAS 文件与缩略图。数据集的成员关系随资源行一起
    /// 删除；被快照引用的资源，快照条目由存储层标为已清除（冻结的文档、产物与修补保留）。
    fn purge_item(&self, job_id: JobId, item: &JobItem) -> AppResult<Step> {
        let asset_id = AssetId::parse(&item.key).map_err(|e| AppError::Internal(e.to_string()))?;
        let mut tx = self.ports.store.begin()?;
        let mut job = tx
            .job(job_id)?
            .ok_or_else(|| AppError::NotFound(format!("job {job_id}")))?;
        // 计划之后被恢复或已被别的任务清除的资源跳过
        let mut issues_changed = false;
        let mut batches = Vec::new();
        let mut datasets = Vec::new();
        let result = if tx.asset_status(&asset_id)? == Some(AssetStatus::Trashed) {
            // 基准行、投影、修订与提议随资源一起删除（词条 usage 随之减少）；revision 0 的空文档不在修订中，
            // 单独回收。批次成员行保留并脱离资源（存储层，`BatchMemberRecord::detached`：同一个文件再导入时
            // 不接到新资源上）；使它升级的批次的 still_sampled 随基准行的删除减少
            let baseline = tx.baseline(&asset_id)?;
            batches.extend(baseline.as_ref().and_then(|b| b.review_batch));
            let empty = baseline.map(|b| {
                crate::sha256_hex(crate::empty_document_json(b.reference_size).as_bytes())
            });
            let terms = tx.baseline_term_ids(&asset_id)?;
            // 成员行随资源一起删除：这些数据集的成员数变化；快照中含有它的构建的 purged_count 与产物的 purged
            // 随之变化（契约 datasets.changed）
            datasets = tx.datasets_of(std::slice::from_ref(&asset_id))?;
            datasets.extend(tx.snapshot_datasets(&asset_id)?);
            // 修补记录删除（已应用的修补文本仍在产物中），同一文件再导入不继承旧修补；
            // patch_stale 问题随之由系统解决
            let patch_subjects = crate::patches::delete_patches_of_purged(tx.as_mut(), &asset_id)?;
            // 资源的问题一并删除（回收站中的资源没有 open 的 pending_proposals 问题）
            let deleted = tx.delete_issues_of(
                IssueKind::PendingProposals,
                &IssueSubject::Asset(asset_id.clone()),
            )?;
            tx.delete_asset(&asset_id)?;
            if let Some(hash) = empty {
                tx.delete_unreferenced_blob(&hash)?;
            }
            // usage 降为 0 的 unknown 词条：unknown_terms 问题自动解决
            let mut changes = IssueChanges::terms(terms);
            changes.patches.extend(patch_subjects);
            let issues = self.sync_issues(tx.as_mut(), &changes)?;
            issues_changed = deleted > 0 || issues.changed;
            ItemResult::Done {
                outcome: ItemOutcome::Purged,
                asset_id: Some(asset_id.clone()),
            }
        } else {
            ItemResult::Skipped
        };
        tx.set_item_result(job_id, &item.key, &result)?;
        job.record(&result);
        tx.update_job(&job)?;
        tx.commit()?;

        if !matches!(result, ItemResult::Done { .. }) {
            return Ok(Step::Continue(StepReport::default()));
        }
        if let Err(e) = self.ports.cas.remove(&asset_id) {
            tracing::warn!(error = %e, %asset_id, "failed to remove CAS file");
        }
        if let Err(e) = self.ports.thumbs.remove_all(&asset_id) {
            tracing::warn!(error = %e, %asset_id, "failed to remove thumbnails");
        }
        Ok(Step::Continue(StepReport {
            asset: Some(asset_id),
            collections_changed: true,
            library_changed: true,
            issues_changed,
            batches,
            datasets,
            ..StepReport::default()
        }))
    }
}

/// 编译运行与导出记录的状态随执行它的任务变化（queued / running / done / failed / cancelled）。返回要推送的事件。
pub(crate) fn sync_job_subject(
    tx: &mut dyn crate::Tx,
    job: &Job,
    now: descrit_domain::Timestamp,
) -> AppResult<Vec<Event>> {
    let status = RunStatus::from_job(job.status);
    let finished = job.status.is_finished().then_some(now);
    match &job.params {
        JobParams::Compile { run_id } => {
            let Some(mut run) = tx.run(*run_id)? else {
                return Ok(Vec::new());
            };
            if run.status == status {
                return Ok(Vec::new());
            }
            run.status = status;
            run.finished_at = finished;
            tx.update_run(&run)?;
            let Some(build) = tx.build(run.build)? else {
                return Ok(Vec::new());
            };
            let mut events = Event::builds_changed(build.dataset, [build.id]);
            events.extend(Event::datasets_changed([build.dataset]));
            Ok(events)
        }
        JobParams::Export { export_id } => {
            let Some(mut record) = tx.export(*export_id)? else {
                return Ok(Vec::new());
            };
            if record.status == status {
                return Ok(Vec::new());
            }
            record.status = status;
            record.finished_at = finished;
            tx.update_export(&record)?;
            Ok(Event::datasets_changed([record.dataset]))
        }
        _ => Ok(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Harness, png_bytes};
    use descrit_domain::{ErrorCode, ItemStatus, JobResult};

    const CPU: &[ResourceClass] = &[ResourceClass::Cpu];

    fn import_dir(h: &Harness, n: u8) -> JobId {
        for i in 0..n {
            h.add_file(&format!("/roots/a/{i:02}.png"), png_bytes(i));
        }
        h.app
            .import_paths(&["/roots/a".into()], true, None)
            .unwrap()
    }

    #[test]
    fn cancel_queued_and_running() {
        let h = Harness::new();
        let id = import_dir(&h, 5);
        h.app.cancel_job(id).unwrap();
        assert_eq!(h.state().jobs[&id].status, JobStatus::Cancelled);
        assert!(matches!(h.app.cancel_job(id), Err(AppError::Conflict(_))));

        let id = h
            .app
            .import_paths(&["/roots/a".into()], true, None)
            .unwrap();
        assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(id));
        assert!(
            matches!(h.app.run_job_step(id).unwrap(), Step::Continue(_)),
            "扫描"
        );
        assert!(
            matches!(h.app.run_job_step(id).unwrap(), Step::Continue(_)),
            "第 1 项"
        );
        h.app.cancel_job(id).unwrap();
        assert_eq!(
            h.state().jobs[&id].status,
            JobStatus::Running,
            "当前项处理完后才取消"
        );
        assert_eq!(
            h.app.run_job_step(id).unwrap(),
            Step::Finished(JobStatus::Cancelled)
        );
        let job = h.state().jobs[&id].clone();
        assert_eq!((job.done, job.skipped, job.total), (1, 4, Some(5)));
        let skipped = h.state().items[&id]
            .iter()
            .filter(|i| i.status == ItemStatus::Skipped)
            .count();
        assert_eq!(skipped, 4);
    }

    /// 可重试的失败项（例如文件在扫描后消失）重新执行；只取决于内容的失败项保持 failed。
    #[test]
    fn retry_failed_items() {
        let h = Harness::new();
        h.add_file("/roots/a/good.png", png_bytes(1));
        h.add_file("/roots/a/flaky.png", png_bytes(2));
        h.add_file(
            "/roots/a/broken.png",
            [png_bytes(3), b"BAD".to_vec()].concat(),
        );
        let id = h
            .app
            .import_paths(&["/roots/a".into()], true, None)
            .unwrap();
        assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(id));
        assert!(matches!(h.app.run_job_step(id).unwrap(), Step::Continue(_))); // 扫描
        h.remove_file("/roots/a/flaky.png");
        while let Step::Continue(_) = h.app.run_job_step(id).unwrap() {}
        assert_eq!(h.state().jobs[&id].failed, 2);

        assert!(matches!(h.app.retry_job(id), Ok(())));
        let job = h.state().jobs[&id].clone();
        assert_eq!(
            (job.status, job.failed),
            (JobStatus::Queued, 1),
            "只重置可重试的一项"
        );
        assert!(
            matches!(h.app.retry_job(id), Err(AppError::Conflict(_))),
            "queued 不能重试"
        );

        // 文件恢复后重试成功；无法解码的一项仍然失败
        h.add_file("/roots/a/flaky.png", png_bytes(2));
        h.run_all();
        let job = h.state().jobs[&id].clone();
        assert_eq!(job.status, JobStatus::Done);
        assert_eq!(
            job.result(),
            Some(JobResult::Import {
                added: 2,
                duplicates: 0,
                failed: 1
            })
        );
        assert!(
            matches!(h.app.retry_job(id), Err(AppError::Conflict(_))),
            "只剩只取决于内容的失败项"
        );
    }

    /// 只能移除已结束的任务（含有失败项的也可以）。
    #[test]
    fn delete_finished_jobs_only() {
        let h = Harness::new();
        h.add_file("/roots/a/notes.txt", b"plain text".to_vec());
        let id = h
            .app
            .import_paths(&["/roots/a".into()], true, None)
            .unwrap();
        assert!(
            matches!(h.app.delete_job(id), Err(AppError::Conflict(_))),
            "queued"
        );
        h.run_all();
        assert_eq!(h.state().jobs[&id].failed, 1);
        h.app.delete_job(id).unwrap();
        assert!(!h.state().jobs.contains_key(&id));
        assert!(matches!(h.app.delete_job(id), Err(AppError::NotFound(_))));

        // 上传任务：同时清理暂存数据
        let (session, job) = h.app.create_upload_session(None, None).unwrap();
        let mut batch = h.app.begin_upload_batch(session).unwrap();
        h.app
            .stage_upload_file(&mut batch, "a.png", &mut png_bytes(1).as_slice())
            .unwrap();
        h.app.commit_upload_batch(batch).unwrap();
        h.app.cancel_job(job).unwrap();
        h.stage_raw(session, "LEFTOVER", b"x");
        h.app.delete_job(job).unwrap();
        assert!(h.state().staged.is_empty());
        assert!(h.state().uploads.is_empty());
    }

    #[test]
    fn whole_job_failure_can_be_retried() {
        let h = Harness::new();
        h.add_file("/roots/a/x.png", png_bytes(1));
        let id = h
            .app
            .import_paths(&["/roots/a".into()], true, None)
            .unwrap();
        h.remove_file("/roots/a/x.png");
        h.run_all();
        let job = h.state().jobs[&id].clone();
        assert_eq!(job.status, JobStatus::Failed);
        assert_eq!(job.error.unwrap().code, ErrorCode::NotFound);
        h.add_file("/roots/a/x.png", png_bytes(1));
        h.app.retry_job(id).unwrap();
        h.run_all();
        assert_eq!(h.state().jobs[&id].status, JobStatus::Done);
        assert_eq!(h.state().jobs[&id].added, 1);
    }

    #[test]
    fn restart_resumes_pending_items() {
        let h = Harness::new();
        let id = import_dir(&h, 4);
        h.app.claim_next_job(CPU).unwrap();
        h.app.run_job_step(id).unwrap();
        h.app.run_job_step(id).unwrap();
        h.app.run_job_step(id).unwrap();
        // 进程在这里退出：任务仍为 running
        assert_eq!(h.app.recover_jobs().unwrap(), 1);
        assert_eq!(h.state().jobs[&id].status, JobStatus::Queued);
        h.run_all();
        let job = h.state().jobs[&id].clone();
        assert_eq!(job.status, JobStatus::Done);
        assert_eq!(
            job.result(),
            Some(JobResult::Import {
                added: 4,
                duplicates: 0,
                failed: 0
            })
        );
    }

    /// 清空回收站与导入互斥，并保持先后顺序：排在前面的清空回收站不会被后来的导入越过。
    #[test]
    fn trash_purge_and_imports_never_run_together() {
        let h = Harness::new();
        let first = import_dir(&h, 3);
        assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(first));
        let purge = h.app.empty_trash().unwrap();
        h.add_file("/roots/b/x.png", png_bytes(50));
        let second = h
            .app
            .import_paths(&["/roots/b".into()], true, None)
            .unwrap();
        assert_eq!(
            h.app.claim_next_job(CPU).unwrap(),
            None,
            "导入执行中，清空回收站等待"
        );
        while let Step::Continue(_) = h.app.run_job_step(first).unwrap() {}
        assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(purge));
        assert_eq!(
            h.app.claim_next_job(CPU).unwrap(),
            None,
            "清空回收站执行中，导入等待"
        );
        while let Step::Continue(_) = h.app.run_job_step(purge).unwrap() {}
        assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(second));
        // 导入之间不互斥
        let third = import_dir(&h, 1);
        assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(third));
    }

    #[test]
    fn purge_removes_files_and_rows() {
        let h = Harness::new();
        let a = h.seed_asset(1);
        let b = h.seed_asset(2);
        let c = h.seed_asset(3);
        let coll = h
            .app
            .create_collection(
                "m".into(),
                descrit_domain::CollectionKind::Manual,
                None,
                None,
            )
            .unwrap();
        h.app
            .add_collection_members(coll, &[a.clone(), b.clone()])
            .unwrap();
        h.app.trash_assets(&[a.clone(), b.clone()]).unwrap();
        let id = h.app.empty_trash().unwrap();
        h.app.claim_next_job(CPU).unwrap();
        h.app.run_job_step(id).unwrap(); // 生成清单
        h.app.restore_assets(std::slice::from_ref(&b)).unwrap(); // 计划之后恢复
        while let Step::Continue(_) = h.app.run_job_step(id).unwrap() {}
        let state = h.state();
        let job = &state.jobs[&id];
        assert_eq!(job.result(), Some(JobResult::TrashPurge { purged: 1 }));
        assert_eq!(job.skipped, 1);
        assert!(!state.assets.contains_key(&a));
        assert!(state.assets.contains_key(&b) && state.assets.contains_key(&c));
        assert!(!state.cas.contains_key(&a) && !state.thumbs.iter().any(|(id, _)| id == &a));
        assert!(state.sources.iter().all(|s| s.asset_id != a));
        assert!(state.members.iter().all(|(_, id)| id != &a));
    }

    #[test]
    fn clear_finished_keeps_jobs_with_failures() {
        let h = Harness::new();
        h.add_file("/roots/a/ok.png", png_bytes(1));
        let ok = h
            .app
            .import_paths(&["/roots/a".into()], true, None)
            .unwrap();
        h.run_all();
        h.add_file("/roots/b/bad.txt", b"not an image at all".to_vec());
        let bad = h
            .app
            .import_paths(&["/roots/b".into()], true, None)
            .unwrap();
        h.run_all();
        let purge = h.app.empty_trash().unwrap();
        h.run_all();
        let queued = h.app.empty_trash().unwrap();
        assert_eq!(
            h.app.clear_finished_jobs().unwrap(),
            2,
            "ok 与已完成的清空任务"
        );
        let state = h.state();
        assert!(!state.jobs.contains_key(&ok) && !state.items.contains_key(&ok));
        assert!(!state.jobs.contains_key(&purge));
        assert!(state.jobs.contains_key(&bad), "有失败项的任务保留");
        assert!(state.jobs.contains_key(&queued), "未结束的任务保留");
    }
}
