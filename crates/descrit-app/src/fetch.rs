//! 运行库与模型的自动获取（契约 `fetchCatalogItem`、docs/05 §6.2）。
//!
//! - 只有用户确认后经这个用例下载，服务端从不自动下载；下载、校验与安装由推理端口完成（`Models::fetch`），
//!   app 不认识 HTTP；
//! - 以 fetch 任务执行（resource_class 为 net）：任务项为要下载的文件，进度按字节计（`done` / `total`）；
//! - 同一清单项至多一个排队中或进行中的任务（创建与重试时在同一事务中检查）；
//! - 取消立即中止下载并删除该任务的 staging；失败保留 staging，重试从已下载的部分续传；关闭服务时中止正在下载的
//!   块，任务保持 running，下次启动续跑。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use descrit_domain::{
    ErrorCode, FetchProgress, ItemOutcome, ItemResult, Job, JobError, JobId, JobItem, JobParams,
    JobStatus, ResourceClass, Timestamp,
};

use crate::{
    App, AppError, AppResult, CatalogEntry, CatalogState, ConflictDetails, Event, FetchError,
    FetchObserver, FetchRequest, Step, StepReport,
};

/// 清单项与它当前的状态（契约 `CatalogItem`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogItem {
    pub entry: CatalogEntry,
    /// 扫描时的状态；有排队中或进行中的获取任务时为 `Fetching`
    pub state: CatalogState,
    /// state=fetching 时为进行中的任务
    pub job_id: Option<JobId>,
}

/// 把排队中或进行中的获取任务（item_id → 任务）叠加到扫描得到的清单状态上。
pub fn catalog_items(
    catalog: &[CatalogEntry],
    active: &HashMap<String, JobId>,
) -> Vec<CatalogItem> {
    catalog
        .iter()
        .map(|entry| {
            let job_id = active.get(&entry.item_id).copied();
            CatalogItem {
                state: if job_id.is_some() {
                    CatalogState::Fetching
                } else {
                    entry.state
                },
                job_id,
                entry: entry.clone(),
            }
        })
        .collect()
}

/// 估计速率用的时间窗口。
const RATE_WINDOW: Duration = Duration::from_secs(10);

/// 来源的尝试顺序：请求给出的先试，再按清单的顺序试其余来源。
fn source_order(entry: &CatalogEntry, first: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = first
        .filter(|s| entry.sources.iter().any(|x| x == s))
        .map(str::to_string)
        .into_iter()
        .collect();
    for s in &entry.sources {
        if !out.contains(s) {
            out.push(s.clone());
        }
    }
    out
}

/// 同一清单项排队中或进行中的获取任务（`except` 为要重试的任务自己）。
fn active_fetch(
    tx: &mut dyn crate::Tx,
    item_id: &str,
    except: Option<JobId>,
) -> AppResult<Option<JobId>> {
    for status in [JobStatus::Queued, JobStatus::Running] {
        for job in tx.jobs_with_status(status)? {
            if Some(job.id) != except
                && matches!(&job.params, JobParams::Fetch { item_id: i, .. } if i == item_id)
            {
                return Ok(Some(job.id));
            }
        }
    }
    Ok(None)
}

fn busy(item_id: &str, job: JobId) -> AppError {
    AppError::ConflictWith {
        message: format!("{item_id} is already being fetched by job {job}"),
        details: ConflictDetails::Job(job),
    }
}

/// installed / present 的项不能获取（409，details.state）。
fn check_fetchable(entry: &CatalogEntry) -> AppResult<()> {
    match entry.state {
        CatalogState::Installed | CatalogState::Present => Err(AppError::ConflictWith {
            message: format!(
                "{} is {}; it is not fetched again",
                entry.item_id,
                entry.state.as_str()
            ),
            details: ConflictDetails::CatalogState(entry.state),
        }),
        _ => Ok(()),
    }
}

impl App {
    /// 获取清单中的一项（契约 `fetchCatalogItem`）：创建 fetch 任务。清单项不存在 404；source 不在 sources 中 400；
    /// state 为 installed 或 present 409（details.state）；已有排队中或进行中的任务 409（details.job_id）。
    pub fn fetch_catalog_item(&self, item_id: &str, source: Option<&str>) -> AppResult<JobId> {
        let registry = self.ports.models.registry();
        let entry = registry
            .catalog_entry(item_id)
            .ok_or_else(|| AppError::NotFound(format!("catalog item {item_id}")))?;
        if let Some(s) = source
            && !entry.sources.iter().any(|x| x == s)
        {
            return Err(AppError::InvalidAt {
                path: "source".into(),
                message: format!("{s} is not one of the sources of {item_id}"),
            });
        }
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        // 先查进行中的任务（它的 state 在扫描结果中仍是 not_installed 或 damaged），再查扫描时的状态
        if let Some(job) = active_fetch(tx.as_mut(), item_id, None)? {
            return Err(busy(item_id, job));
        }
        check_fetchable(entry)?;
        let mut job = Job::new(
            JobId(self.ports.ids.ulid()),
            JobParams::Fetch {
                item_id: item_id.to_string(),
                source: source.map(str::to_string),
            },
            Some(item_id.to_string()),
            now,
        );
        job.resource_class = ResourceClass::Net;
        job.total = Some(entry.size);
        job.fetch = FetchProgress {
            item_id: item_id.to_string(),
            version: entry.version.clone(),
            path: entry.destination.clone(),
            ..FetchProgress::default()
        };
        tx.insert_job(&job)?;
        tx.commit()?;
        tracing::info!(job_id = %job.id, item_id, "fetch requested");
        self.publish(Event::JobUpdated(job.id));
        self.ports.waker.wake();
        Ok(job.id)
    }

    /// 重试失败的获取任务之前（契约 `retry`）：清单项已是 installed 或 present（409，details.state），或已有另一个
    /// 排队中或进行中的获取任务（409，details.job_id）。后者在重试的事务中再查一次（`check_fetch_retry_tx`）。
    pub(crate) fn check_fetch_retry(&self, item_id: &str) -> AppResult<()> {
        let registry = self.ports.models.registry();
        let entry = registry
            .catalog_entry(item_id)
            .ok_or_else(|| AppError::Conflict(format!("{item_id} is no longer in the catalog")))?;
        check_fetchable(entry)
    }

    pub(crate) fn check_fetch_retry_tx(
        &self,
        tx: &mut dyn crate::Tx,
        job: &Job,
        item_id: &str,
    ) -> AppResult<()> {
        match active_fetch(tx, item_id, Some(job.id))? {
            Some(other) => Err(busy(item_id, other)),
            None => Ok(()),
        }
    }

    /// 获取任务的任务项：每个要下载的文件一项；total 为字节数。
    pub(crate) fn plan_fetch_items(&self, item_id: &str) -> Result<(Vec<JobItem>, u64), JobError> {
        let registry = self.ports.models.registry();
        let entry = registry.catalog_entry(item_id).ok_or_else(|| {
            JobError::new(
                ErrorCode::NotFound,
                format!("{item_id} is not in the catalog"),
            )
        })?;
        Ok((
            entry
                .files
                .iter()
                .map(|f| JobItem {
                    key: f.name.clone(),
                    label: f.name.clone(),
                })
                .collect(),
            entry.size,
        ))
    }

    /// 本任务这一步的取消标记（取消任务或关闭服务时设置）。关闭服务开始之后登记的标记一开始就是设置的。
    pub(crate) fn job_cancel(&self, job: JobId) -> Arc<AtomicBool> {
        let mut cancels = self
            .job_cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // 持锁时读取 stopping（`interrupt_jobs` 也持锁设置它）：否则在读取与登记之间开始关闭时，登记的标记
        // 不会被中止，这次下载会一直进行到结束
        let flag = Arc::new(AtomicBool::new(self.stopping.load(Ordering::SeqCst)));
        cancels.insert(job, flag.clone());
        flag
    }

    pub(crate) fn forget_job_cancel(&self, job: JobId) {
        self.job_cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&job);
    }

    /// 中止正在进行的一步（取消请求）：获取任务的下载、标注任务在途的远程请求。
    pub(crate) fn abort_job(&self, job: JobId) {
        if let Some(flag) = self
            .job_cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&job)
        {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// 关闭服务：中止所有正在进行的下载与远程请求（不等它们完成）。任务保持 running，下次启动时续跑：下载从
    /// `.part` 续传，标注任务中被中止的项保持 pending。之后开始的下载与远程请求会立即中止。
    pub fn interrupt_jobs(&self) {
        let cancels = self
            .job_cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.stopping.store(true, Ordering::SeqCst);
        for flag in cancels.values() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// 同一任务两次进度事件的最小间隔（调度器按它的配置设置；默认 250ms）。
    pub fn set_progress_interval(&self, interval: Duration) {
        self.progress_interval_ms.store(
            interval.as_millis().min(u128::from(u64::MAX)) as u64,
            Ordering::SeqCst,
        );
    }

    fn progress_interval(&self) -> Duration {
        Duration::from_millis(self.progress_interval_ms.load(Ordering::SeqCst))
    }

    /// 删除一个获取任务的 staging（被取消或移除时）。
    pub(crate) fn discard_fetch(&self, job: &Job) {
        if matches!(job.params, JobParams::Fetch { .. }) {
            self.ports.models.discard_fetch(job.id);
        }
    }

    /// 启动时删除不再需要的 staging：排队中、进行中与失败（可以重试续传）的获取任务的保留，其余删除。
    pub fn sweep_fetch_staging(&self) -> AppResult<usize> {
        let mut keep = Vec::new();
        let mut tx = self.ports.store.begin()?;
        for status in [JobStatus::Queued, JobStatus::Running, JobStatus::Failed] {
            keep.extend(
                tx.jobs_with_status(status)?
                    .into_iter()
                    .filter(|j| matches!(j.params, JobParams::Fetch { .. }))
                    .map(|j| j.id),
            );
        }
        drop(tx);
        Ok(self.ports.models.sweep_fetch_staging(&keep))
    }

    /// 获取任务的一步：下载（续传）全部文件、校验并安装。完成或失败时结束任务；被中止（取消请求或关闭服务）时
    /// 返回 `Continue`：取消由下一步结束任务，关闭时任务保持 running。
    pub(crate) fn fetch_job_step(&self, job: Job) -> AppResult<Step> {
        let JobParams::Fetch { item_id, source } = &job.params else {
            return Err(AppError::Internal(format!(
                "job {} is not a fetch job",
                job.id
            )));
        };
        let cancel = self.job_cancel(job.id);
        // 登记之后再看一次：取消请求可能在取出任务与登记之间到达
        let fresh = {
            let mut tx = self.ports.store.begin()?;
            tx.job(job.id)?
                .ok_or_else(|| AppError::NotFound(format!("job {}", job.id)))?
        };
        if fresh.cancel_requested || fresh.status != JobStatus::Running {
            self.forget_job_cancel(job.id);
            return Ok(Step::Continue(StepReport::default()));
        }
        let registry = self.ports.models.registry();
        let Some(entry) = registry.catalog_entry(item_id).cloned() else {
            self.forget_job_cancel(job.id);
            return self.finish_fetch_failed(
                job.id,
                JobError::new(
                    ErrorCode::NotFound,
                    format!("{item_id} is not in the catalog"),
                ),
                false,
            );
        };
        let sources = source_order(&entry, source.as_deref());
        let mut observer = Progress::new(self, job.id, fresh.done);
        let result = self.ports.models.fetch(
            &FetchRequest {
                job_id: job.id,
                item_id,
                sources: &sources,
            },
            &mut observer,
            &cancel,
        );
        self.forget_job_cancel(job.id);
        let flushed = observer.flush();
        if let Err(e) = flushed {
            tracing::warn!(job_id = %job.id, error = %e, "cannot record fetch progress");
        }
        match result {
            Ok(done) => self.finish_fetch_done(job.id, &entry, done.path),
            Err(FetchError::Interrupted) => {
                // 只有取消请求与关闭服务会中止下载：两者都不是时（端口在没有中止时报告了中止）按内部错误失败，
                // 否则任务会一直 running、反复执行
                let cancel_requested = {
                    let mut tx = self.ports.store.begin()?;
                    tx.job(job.id)?.is_some_and(|j| j.cancel_requested)
                };
                if cancel_requested || self.stopping.load(Ordering::SeqCst) {
                    tracing::info!(job_id = %job.id, item_id, "fetch interrupted");
                    return Ok(Step::Continue(StepReport::default()));
                }
                tracing::error!(job_id = %job.id, item_id, "fetch interrupted without a cancel request or shutdown");
                self.finish_fetch_failed(
                    job.id,
                    JobError::new(
                        ErrorCode::Internal,
                        "the download was interrupted without a cancel request",
                    ),
                    false,
                )
            }
            Err(e) => {
                let (code, rescan) = match &e {
                    FetchError::Sources { checksum: true, .. } => {
                        (ErrorCode::ChecksumMismatch, false)
                    }
                    FetchError::Sources {
                        checksum: false, ..
                    } => (ErrorCode::NetworkError, false),
                    // 安装位置已被占用：重新扫描，使清单状态变为 present
                    FetchError::Occupied(_) => (ErrorCode::Conflict, true),
                    FetchError::UnknownItem(_) => (ErrorCode::NotFound, false),
                    FetchError::Io(_) | FetchError::Interrupted => (ErrorCode::Internal, false),
                };
                tracing::warn!(job_id = %job.id, item_id, code = code.as_str(), error = %e, "fetch failed");
                self.finish_fetch_failed(job.id, JobError::new(code, e.to_string()), rescan)
            }
        }
    }

    /// 安装完成：重新扫描，再把全部任务项记为完成、任务完成（之前收到的取消请求不再生效：内容已经安装）。
    ///
    /// 先扫描再提交：任务不再是活动的时候，清单已经是 installed，紧接着的第二个请求（例如双击）得到 409
    /// （`details.state`），不会在「任务已完成、清单还没更新」的间隙里再创建一个获取任务。
    fn finish_fetch_done(&self, id: JobId, entry: &CatalogEntry, path: String) -> AppResult<Step> {
        self.ports.models.rescan();
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut job = tx
            .job(id)?
            .ok_or_else(|| AppError::NotFound(format!("job {id}")))?;
        if job.status != JobStatus::Running {
            // 内容已经安装（扫描已经反映）：仍然通知设置变化
            self.publish(Event::SettingsChanged);
            return Ok(Step::Finished(job.status));
        }
        while let Some(item) = tx.next_pending_item(id)? {
            tx.set_item_result(
                id,
                &item.key,
                &ItemResult::Done {
                    outcome: ItemOutcome::Fetched,
                    asset_id: None,
                },
            )?;
        }
        job.done = entry.size;
        job.total = Some(entry.size);
        job.fetch.path = path;
        job.fetch.clear_rate();
        job.cancel_requested = false;
        job.finish(now);
        tx.update_job(&job)?;
        tx.commit()?;
        tracing::info!(job_id = %id, item_id = %entry.item_id, "fetch done");
        self.publish(Event::JobUpdated(id));
        self.publish(Event::SettingsChanged);
        if let Err(e) = self.register_model_references() {
            tracing::warn!(error = %e, "cannot register model references after fetch");
        }
        Ok(Step::Finished(JobStatus::Done))
    }

    fn finish_fetch_failed(&self, id: JobId, error: JobError, rescan: bool) -> AppResult<Step> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut job = tx
            .job(id)?
            .ok_or_else(|| AppError::NotFound(format!("job {id}")))?;
        if job.status != JobStatus::Running {
            return Ok(Step::Finished(job.status));
        }
        job.fetch.clear_rate();
        job.fail(error, now);
        tx.update_job(&job)?;
        tx.commit()?;
        self.publish(Event::JobUpdated(id));
        if rescan && let Err(e) = self.rescan_models() {
            tracing::warn!(error = %e, "rescan after fetch failed");
        }
        Ok(Step::Finished(JobStatus::Failed))
    }
}

/// 获取过程中的进度：至多每 `progress_interval` 写一次任务并推送 job.updated；文件完成时立即记录。
struct Progress<'a> {
    app: &'a App,
    job: JobId,
    interval: Duration,
    local: u64,
    /// 本次执行经网络收到的字节数：结果中的 `downloaded`（不含续传前已有的部分，重试与重启后的续跑重新计数）
    /// 与估计速率都用它
    total_received: u64,
    samples: VecDeque<(Instant, u64)>,
    rate: Option<f64>,
    /// 最近一次收到数据的时间
    received_at: Option<Timestamp>,
    source: Option<String>,
    done_files: Vec<String>,
    /// 最近一次写入的时间（第一次进度立即写入）
    last_write: Option<Instant>,
    dirty: bool,
}

impl<'a> Progress<'a> {
    fn new(app: &'a App, job: JobId, local: u64) -> Self {
        let now = Instant::now();
        Self {
            app,
            job,
            interval: app.progress_interval(),
            local,
            total_received: 0,
            samples: VecDeque::from([(now, 0)]),
            rate: None,
            received_at: None,
            source: None,
            done_files: Vec::new(),
            last_write: None,
            // 即使本次执行没有下载任何东西（文件都已在 staging 中核对过），结束时也写一次 downloaded
            dirty: true,
        }
    }

    /// 最近 `RATE_WINDOW` 内的平均速率（至少有 1 秒的数据才估计）。
    fn update_rate(&mut self, now: Instant) {
        self.samples.push_back((now, self.total_received));
        while self.samples.len() > 2 && now.duration_since(self.samples[1].0) >= RATE_WINDOW {
            self.samples.pop_front();
        }
        let (t0, b0) = self.samples[0];
        let dt = now.duration_since(t0).as_secs_f64();
        if dt >= 1.0 {
            self.rate = Some((self.total_received - b0) as f64 / dt);
        }
    }

    fn write(&mut self) -> AppResult<()> {
        let mut tx = self.app.ports.store.begin()?;
        let Some(mut job) = tx.job(self.job)? else {
            return Ok(());
        };
        if job.status != JobStatus::Running {
            return Ok(());
        }
        for file in std::mem::take(&mut self.done_files) {
            tx.set_item_result(
                self.job,
                &file,
                &ItemResult::Done {
                    outcome: ItemOutcome::Fetched,
                    asset_id: None,
                },
            )?;
        }
        job.done = self.local;
        job.fetch.downloaded = self.total_received;
        job.fetch.rate = self.rate;
        job.fetch.received_at = self.received_at;
        if let Some(s) = &self.source {
            job.fetch.source = s.clone();
        }
        tx.update_job(&job)?;
        tx.commit()?;
        self.dirty = false;
        self.last_write = Some(Instant::now());
        self.app.publish(Event::JobUpdated(self.job));
        Ok(())
    }

    fn maybe_write(&mut self) {
        if self.dirty
            && self.last_write.is_none_or(|t| t.elapsed() >= self.interval)
            && let Err(e) = self.write()
        {
            tracing::warn!(job_id = %self.job, error = %e, "cannot record fetch progress");
        }
    }

    fn flush(&mut self) -> AppResult<()> {
        if self.dirty { self.write() } else { Ok(()) }
    }
}

impl FetchObserver for Progress<'_> {
    fn progress(&mut self, local: u64, received: u64) {
        self.local = local;
        self.total_received += received;
        if received > 0 {
            self.received_at = Some(self.app.ports.clock.now());
        }
        self.update_rate(Instant::now());
        self.dirty = true;
        self.maybe_write();
    }

    /// 只记下来源，随下一次进度一起写入（开始下载时总会先报告一次进度；第一次进度立即写入）。
    fn source(&mut self, file: &str, source: &str) {
        tracing::info!(job_id = %self.job, file, source, "downloading");
        if self.source.as_deref() != Some(source) {
            self.source = Some(source.to_string());
            self.dirty = true;
        }
    }

    fn file_done(&mut self, file: &str) {
        self.done_files.push(file.to_string());
        self.dirty = true;
        if let Err(e) = self.write() {
            tracing::warn!(job_id = %self.job, error = %e, "cannot record fetch progress");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CatalogFile, CatalogKind};

    fn entry(sources: &[&str]) -> CatalogEntry {
        CatalogEntry {
            item_id: "x".into(),
            kind: CatalogKind::Model,
            name: "X".into(),
            version: "1".into(),
            size: 1,
            license: None,
            homepage: None,
            sources: sources.iter().map(|s| s.to_string()).collect(),
            destination: "/m/x".into(),
            recommended: false,
            state: CatalogState::NotInstalled,
            files: vec![CatalogFile {
                name: "a".into(),
                size: 1,
            }],
        }
    }

    #[test]
    fn requested_source_is_tried_first() {
        let e = entry(&["https://a", "https://b", "https://c"]);
        assert_eq!(
            source_order(&e, None),
            vec!["https://a", "https://b", "https://c"]
        );
        assert_eq!(
            source_order(&e, Some("https://b")),
            vec!["https://b", "https://a", "https://c"]
        );
        assert_eq!(
            source_order(&e, Some("https://other")),
            vec!["https://a", "https://b", "https://c"],
            "不在清单中的来源被忽略（创建时已经校验）"
        );
    }

    #[test]
    fn fetching_overlays_the_scanned_state() {
        let e = entry(&["https://a"]);
        let job = JobId(ulid::Ulid(9));
        let items = catalog_items(
            std::slice::from_ref(&e),
            &HashMap::from([("x".to_string(), job)]),
        );
        assert_eq!(
            (items[0].state, items[0].job_id),
            (CatalogState::Fetching, Some(job))
        );
        let items = catalog_items(&[e], &HashMap::new());
        assert_eq!(
            (items[0].state, items[0].job_id),
            (CatalogState::NotInstalled, None)
        );
    }
}
