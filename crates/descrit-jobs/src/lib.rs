//! 持久任务调度器：任务状态在 SQLite 中（经 app 的存储端口），这里只负责取任务、逐项执行与推送事件。
//!
//! - 资源类并发上限：cpu 为核数 − 1（至少 1），gpu 为 1，net（自动获取）为 2；
//! - 互斥（清空回收站与一切任务、标注任务之间）由 `App::claim_next` 判断；
//! - 取消在两项之间生效（由 `App::run_job_step` 检查）；获取任务的下载在取消时立即中止；
//! - 启动时把 running 的任务改回 queued，续跑未完成项；关闭时中止正在进行的下载（不等下载完成），任务保持 running；
//! - 同一任务的进度事件至多每 250ms 推送一次；状态变化（开始、结束）立即推送；
//! - 任务中产生的带 ID 列表的事件（assets / baseline / proposals / review_batches / builds / datasets.changed）
//!   按批合并，同一任务至多每秒一条；
//! - 定期取消空闲的上传会话、卸载空闲的模型会话。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use descrit_app::{App, AppError, Event, EventSink, JobWaker, Step, StepReport};
use descrit_domain::{
    AssetId, BatchId, BuildId, DatasetId, JobId, MAX_EVENT_ASSET_IDS, ResourceClass,
};
use tokio::sync::Notify;
use tokio::task::JoinSet;

/// 唤醒调度器（实现 app 的 `JobWaker` 端口）。
#[derive(Clone, Default)]
pub struct JobSignal(Arc<Notify>);

impl JobSignal {
    pub fn new() -> Self {
        Self::default()
    }
}

impl JobWaker for JobSignal {
    fn wake(&self) {
        self.0.notify_one();
    }
}

#[derive(Clone, Debug)]
pub struct SchedulerConfig {
    /// cpu 类任务的并发上限
    pub cpu_slots: usize,
    /// gpu 类任务的并发上限
    pub gpu_slots: usize,
    /// net 类任务（自动获取、只有区域定位的标注）的并发上限
    pub net_slots: usize,
    /// llm 类任务（含画面描述的标注）同时执行的任务数；每个提供方同时的请求数另由提供方的 concurrency 限制
    pub llm_slots: usize,
    /// 同一任务两次进度事件的最小间隔
    pub progress_interval: Duration,
    /// 同一任务两次带 ID 列表的事件（assets / baseline / proposals.changed）的最小间隔
    pub batch_interval: Duration,
    /// 检查上传会话与模型会话空闲超时的间隔
    pub upload_sweep_interval: Duration,
    /// 关闭时等待正在处理的项结束的最长时间；超时后不再等待，任务保持 running，下次启动时续跑
    pub shutdown_timeout: Duration,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        Self {
            cpu_slots: cores.saturating_sub(1).max(1),
            gpu_slots: 1,
            net_slots: 2,
            llm_slots: 2,
            progress_interval: Duration::from_millis(250),
            batch_interval: Duration::from_secs(1),
            upload_sweep_interval: Duration::from_secs(60),
            shutdown_timeout: Duration::from_secs(10),
        }
    }
}

impl SchedulerConfig {
    fn slots(&self, class: ResourceClass) -> usize {
        match class {
            ResourceClass::Cpu => self.cpu_slots,
            ResourceClass::Gpu => self.gpu_slots,
            ResourceClass::Net => self.net_slots,
            ResourceClass::Llm => self.llm_slots,
        }
    }
}

pub struct Scheduler {
    app: Arc<App>,
    events: Arc<dyn EventSink>,
    signal: JobSignal,
    config: SchedulerConfig,
}

/// 运行中的调度器。`shutdown` 在两项之间停下正在执行的任务（它们保持 running，下次启动时续跑），
/// 中止正在进行的下载，最多等待 `SchedulerConfig::shutdown_timeout`。
pub struct SchedulerHandle {
    app: Arc<App>,
    stop: Arc<AtomicBool>,
    signal: JobSignal,
    task: tokio::task::JoinHandle<()>,
}

impl SchedulerHandle {
    pub async fn shutdown(self) {
        self.stop.store(true, Ordering::SeqCst);
        // 正在下载的获取任务不等下载完成：中止当前的块，任务保持 running，下次启动时从 .part 续传
        self.app.interrupt_jobs();
        self.signal.wake();
        if let Err(e) = self.task.await {
            tracing::error!(error = %e, "scheduler task failed");
        }
    }
}

const CLASSES: [ResourceClass; 4] = [
    ResourceClass::Cpu,
    ResourceClass::Gpu,
    ResourceClass::Net,
    ResourceClass::Llm,
];

impl Scheduler {
    pub fn new(
        app: Arc<App>,
        events: Arc<dyn EventSink>,
        signal: JobSignal,
        config: SchedulerConfig,
    ) -> Self {
        Self {
            app,
            events,
            signal,
            config,
        }
    }

    /// 在当前 tokio 运行时上启动调度循环。
    pub fn spawn(self) -> SchedulerHandle {
        let stop = Arc::new(AtomicBool::new(false));
        let signal = self.signal.clone();
        let app = self.app.clone();
        // 获取任务在一步（下载）之中推送进度，间隔与这里相同
        app.set_progress_interval(self.config.progress_interval);
        let task = tokio::spawn(self.run(stop.clone()));
        SchedulerHandle {
            app,
            stop,
            signal,
            task,
        }
    }

    async fn sweep(&self) {
        let app = self.app.clone();
        let swept = tokio::task::spawn_blocking(move || {
            let expired = app.expire_upload_sessions();
            app.unload_idle_models();
            expired
        })
        .await;
        if let Ok(Err(e)) = swept {
            tracing::error!(error = %e, "upload session sweep failed");
        }
    }

    async fn run(self, stop: Arc<AtomicBool>) {
        let app = self.app.clone();
        match tokio::task::spawn_blocking(move || app.recover_jobs()).await {
            Ok(Ok(n)) if n > 0 => tracing::info!(count = n, "requeued interrupted jobs"),
            Ok(Err(e)) => tracing::error!(error = %e, "job recovery failed"),
            _ => {}
        }
        let mut runners: JoinSet<ResourceClass> = JoinSet::new();
        let mut busy: HashMap<ResourceClass, usize> = HashMap::new();
        let mut last_sweep: Option<Instant> = None;
        while !stop.load(Ordering::SeqCst) {
            if last_sweep.is_none_or(|t| t.elapsed() >= self.config.upload_sweep_interval) {
                last_sweep = Some(Instant::now());
                self.sweep().await;
            }
            while !stop.load(Ordering::SeqCst) {
                let free: Vec<ResourceClass> = CLASSES
                    .into_iter()
                    .filter(|c| busy.get(c).copied().unwrap_or(0) < self.config.slots(*c))
                    .collect();
                if free.is_empty() {
                    break;
                }
                let app = self.app.clone();
                let claimed = tokio::task::spawn_blocking(move || app.claim_next(&free)).await;
                let (id, class) = match claimed {
                    Ok(Ok(Some(claimed))) => claimed,
                    Ok(Ok(None)) => break,
                    Ok(Err(e)) => {
                        tracing::error!(error = %e, "failed to claim job");
                        break;
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "claim task panicked");
                        break;
                    }
                };
                *busy.entry(class).or_default() += 1;
                let (app, events, stop, config) = (
                    self.app.clone(),
                    self.events.clone(),
                    stop.clone(),
                    self.config.clone(),
                );
                runners.spawn_blocking(move || {
                    // 执行器 panic 时把任务标记为失败：否则它在数据库中一直是 running，
                    // 互斥检查会让清空回收站等任务一直等下去
                    let ran = std::panic::catch_unwind(AssertUnwindSafe(|| {
                        run_job(&app, events.as_ref(), id, &stop, &config)
                    }));
                    if let Err(payload) = ran {
                        let message = panic_message(payload.as_ref());
                        tracing::error!(%id, panic = %message, "job executor panicked");
                        fail(
                            &app,
                            id,
                            &AppError::Internal(format!("job executor panicked: {message}")),
                        );
                        events.publish(Event::JobUpdated(id));
                    }
                    class
                });
            }
            tokio::select! {
                _ = self.signal.0.notified() => {}
                Some(done) = runners.join_next(), if !runners.is_empty() => {
                    if let Ok(class) = done
                        && let Some(n) = busy.get_mut(&class)
                    {
                        *n = n.saturating_sub(1);
                    } else if done.is_err() {
                        // 执行线程本身失败（已在内部捕获 panic，正常情况下不会发生）：重新统计
                        busy.clear();
                        busy.insert(ResourceClass::Cpu, runners.len());
                    }
                }
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
        // 正在处理的项在两项之间停下；某一项迟迟不结束（例如读取卡住的文件）时不无限等待
        let drain = async { while runners.join_next().await.is_some() {} };
        if tokio::time::timeout(self.config.shutdown_timeout, drain)
            .await
            .is_err()
        {
            tracing::warn!(
                timeout = ?self.config.shutdown_timeout,
                "jobs did not stop in time; they stay running and resume on next start"
            );
        }
    }
}

/// 逐项执行一个任务，直到结束或调度器停止。
fn run_job(
    app: &App,
    events: &dyn EventSink,
    id: JobId,
    stop: &AtomicBool,
    config: &SchedulerConfig,
) {
    tracing::debug!(%id, "job started");
    events.publish(Event::JobUpdated(id));
    let mut changes = Changes::default();
    let mut last_progress = Instant::now();
    loop {
        if stop.load(Ordering::SeqCst) {
            // 保持 running：下次启动时改回 queued 续跑
            return;
        }
        match app.run_job_step(id) {
            Ok(Step::Continue(report)) => {
                changes.record(report);
                if last_progress.elapsed() >= config.progress_interval {
                    last_progress = Instant::now();
                    events.publish(Event::JobUpdated(id));
                }
                if changes.due(config.batch_interval) {
                    changes.flush_delta(events);
                }
            }
            Ok(Step::Finished(status)) => {
                tracing::debug!(%id, ?status, "job finished");
                break;
            }
            Err(e) => {
                tracing::error!(%id, error = %e, "job failed");
                fail(app, id, &e);
                break;
            }
        }
    }
    events.publish(Event::JobUpdated(id));
    changes.finish(events, config.batch_interval);
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_string())
}

fn fail(app: &App, id: JobId, error: &AppError) {
    if let Err(e) = app.fail_job(id, error) {
        tracing::error!(%id, error = %e, "failed to mark job as failed");
    }
}

/// 任务执行期间的变化：按批推送增量（同一任务至多每 `batch_interval` 一次），结束时推送剩余的部分。
/// 导入与清空回收站结束时另外推送一次汇总本次全部资源的 `assets.changed`（超过上限时为空数组）。
#[derive(Default, Debug)]
struct Changes {
    /// 全部变化的资源（结束时的汇总）
    all: Vec<AssetId>,
    overflow: bool,
    delta_assets: Vec<AssetId>,
    delta_baselines: Vec<(AssetId, u64)>,
    delta_proposals: Vec<AssetId>,
    /// 状态或计数变化了的抽检批次（批次任务的进度、清空回收站时 still_sampled 的变化）
    delta_batches: BTreeSet<BatchId>,
    /// 运行统计或产物变化了的构建（编译任务的进度），按数据集
    delta_builds: BTreeMap<DatasetId, BTreeSet<BuildId>>,
    /// 变化了的数据集（导出记录的计数）
    delta_datasets: BTreeSet<DatasetId>,
    library: bool,
    terms: bool,
    issues: bool,
    /// 集合成员或计数发生了变化（导入、清空回收站）
    collections: bool,
    /// 基准或提议发生了变化（智能集合的计数可能变化，结束时推送一次 collections.changed）
    annotated: bool,
    last_flush: Option<Instant>,
}

impl Changes {
    fn record(&mut self, mut report: StepReport) {
        for item in std::mem::take(&mut report.items) {
            self.record(item);
        }
        self.collections |= report.collections_changed;
        self.terms |= report.terms_changed;
        self.issues |= report.issues_changed;
        self.library |= report.library_changed;
        let annotation =
            report.baseline.is_some() || report.proposals.is_some() || !report.revised.is_empty();
        self.annotated |= annotation;
        self.delta_batches.extend(report.batches);
        for (dataset, build) in report.builds {
            self.delta_builds.entry(dataset).or_default().insert(build);
        }
        self.delta_datasets.extend(report.datasets);
        if let Some(b) = report.baseline {
            self.delta_baselines.push(b);
        }
        // 批次任务一步至多 500 个资源：基准与资源的变化按批合并
        for (asset, revision) in report.revised {
            self.delta_assets.push(asset.clone());
            self.delta_baselines.push((asset, revision));
        }
        if let Some(p) = report.proposals {
            self.delta_proposals.push(p);
        }
        let Some(asset) = report.asset else { return };
        self.delta_assets.push(asset.clone());
        if !annotation && !self.overflow {
            self.all.push(asset);
            if self.all.len() > MAX_EVENT_ASSET_IDS {
                self.overflow = true;
                self.all = Vec::new();
            }
        }
    }

    fn pending(&self) -> bool {
        !self.delta_assets.is_empty()
            || !self.delta_baselines.is_empty()
            || !self.delta_proposals.is_empty()
            || !self.delta_batches.is_empty()
            || !self.delta_builds.is_empty()
            || !self.delta_datasets.is_empty()
            || self.terms
            || self.issues
    }

    /// 有待推送的增量，且距上次推送已过 `interval`。
    fn due(&self, interval: Duration) -> bool {
        self.pending() && self.last_flush.is_none_or(|t| t.elapsed() >= interval)
    }

    fn flush_delta(&mut self, events: &dyn EventSink) {
        if !self.pending() {
            return;
        }
        self.last_flush = Some(Instant::now());
        self.publish_deltas(events);
        if self.collections {
            events.publish(Event::CollectionsChanged);
        }
    }

    fn publish_deltas(&mut self, events: &dyn EventSink) {
        if !self.delta_baselines.is_empty() {
            events.publish(Event::baseline_changed(std::mem::take(
                &mut self.delta_baselines,
            )));
        }
        if !self.delta_proposals.is_empty() {
            events.publish(Event::proposals_changed(std::mem::take(
                &mut self.delta_proposals,
            )));
        }
        if !self.delta_assets.is_empty() {
            events.publish(Event::assets_changed(std::mem::take(
                &mut self.delta_assets,
            )));
        }
        if std::mem::take(&mut self.library) {
            events.publish(Event::LibraryChanged);
        }
        if std::mem::take(&mut self.terms) {
            events.publish(Event::TermsChanged);
        }
        if std::mem::take(&mut self.issues) {
            events.publish(Event::IssuesChanged);
        }
        for e in Event::review_batches_changed(std::mem::take(&mut self.delta_batches)) {
            events.publish(e);
        }
        for (dataset, builds) in std::mem::take(&mut self.delta_builds) {
            for e in Event::builds_changed(dataset, builds) {
                events.publish(e);
            }
        }
        for e in Event::datasets_changed(std::mem::take(&mut self.delta_datasets)) {
            events.publish(e);
        }
    }

    /// 结束：先等到距上次推送满 `interval`（保持同一任务每秒至多一条），再推送剩余的部分。
    fn finish(mut self, events: &dyn EventSink, interval: Duration) {
        let summary = self.overflow || !self.all.is_empty();
        if !self.pending() && !summary && !self.annotated {
            return;
        }
        if let Some(last) = self.last_flush {
            let wait = interval.saturating_sub(last.elapsed());
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
        }
        if summary {
            // 导入与清空回收站：汇总本次全部资源（超过上限时为空数组），代替最后一批增量
            self.delta_assets.clear();
            let all = std::mem::take(&mut self.all);
            events.publish(Event::assets_changed(if self.overflow {
                Vec::new()
            } else {
                all
            }));
            self.library = true;
        }
        self.publish_deltas(events);
        if self.collections || self.annotated {
            events.publish(Event::CollectionsChanged);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Rec(Mutex<Vec<Event>>);

    impl EventSink for Rec {
        fn publish(&self, e: Event) {
            self.0.lock().unwrap().push(e);
        }
    }

    fn id(n: u8) -> AssetId {
        AssetId::from_digest(&[n; 32])
    }

    fn imported(asset: AssetId, collections: bool) -> StepReport {
        StepReport {
            library_changed: true,
            asset: Some(asset),
            collections_changed: collections,
            ..StepReport::default()
        }
    }

    #[test]
    fn deltas_then_full_summary() {
        let rec = Rec::default();
        let mut c = Changes::default();
        c.record(imported(id(1), true));
        c.flush_delta(&rec);
        c.flush_delta(&rec); // 没有增量时不推送
        c.record(imported(id(2), false));
        c.record(StepReport::default());
        c.finish(&rec, Duration::from_millis(20));
        let events = rec.0.into_inner().unwrap();
        assert_eq!(
            events,
            vec![
                Event::AssetsChanged(vec![id(1)]),
                Event::LibraryChanged,
                Event::CollectionsChanged,
                Event::AssetsChanged(vec![id(1), id(2)]),
                Event::LibraryChanged,
                Event::CollectionsChanged,
            ]
        );
    }

    #[test]
    fn overflow_sends_empty_list() {
        let rec = Rec::default();
        let mut c = Changes::default();
        for i in 0..=MAX_EVENT_ASSET_IDS {
            c.record(imported(
                AssetId::parse(&format!("{i:064x}")).unwrap(),
                false,
            ));
        }
        c.delta_assets.clear();
        c.finish(&rec, Duration::ZERO);
        assert_eq!(
            rec.0.into_inner().unwrap(),
            vec![Event::AssetsChanged(vec![]), Event::LibraryChanged]
        );
    }

    /// 标注：增量按批推送，结束时推送剩余的部分与一次 collections.changed，且与上一批至少间隔 interval。
    #[test]
    fn annotation_batches_respect_the_interval() {
        let rec = Rec::default();
        let mut c = Changes::default();
        let interval = Duration::from_millis(150);
        c.record(StepReport {
            asset: Some(id(1)),
            baseline: Some((id(1), 1)),
            proposals: Some(id(1)),
            library_changed: true,
            terms_changed: true,
            ..StepReport::default()
        });
        assert!(c.due(interval));
        c.flush_delta(&rec);
        c.record(StepReport {
            asset: Some(id(2)),
            proposals: Some(id(2)),
            library_changed: true,
            ..StepReport::default()
        });
        assert!(!c.due(interval), "距上次推送不足 interval");
        let started = Instant::now();
        c.finish(&rec, interval);
        assert!(
            started.elapsed() >= Duration::from_millis(100),
            "结束时等到间隔满"
        );
        assert_eq!(
            rec.0.into_inner().unwrap(),
            vec![
                Event::BaselineChanged(vec![(id(1), 1)]),
                Event::ProposalsChanged(vec![id(1)]),
                Event::AssetsChanged(vec![id(1)]),
                Event::LibraryChanged,
                Event::TermsChanged,
                Event::ProposalsChanged(vec![id(2)]),
                Event::AssetsChanged(vec![id(2)]),
                Event::LibraryChanged,
                Event::CollectionsChanged,
            ]
        );
    }

    /// 执行器 panic：任务被标记为失败（internal），排在后面、与它互斥的清空回收站照常执行。
    #[tokio::test]
    async fn panicking_job_is_failed_and_does_not_block_the_queue() {
        use descrit_app::testing::{Harness, png_bytes};
        use descrit_domain::{ErrorCode, JobStatus};

        let h = Harness::new();
        h.add_file("/roots/a/ok.png", png_bytes(1));
        h.add_file(
            "/roots/a/boom.png",
            [png_bytes(2), b"PANIC".to_vec()].concat(),
        );
        let import = h
            .app
            .import_paths(&["/roots/a".into()], true, None)
            .unwrap();
        let purge = h.app.empty_trash().unwrap();
        let config = SchedulerConfig {
            cpu_slots: 2,
            ..SchedulerConfig::default()
        };
        let handle = Scheduler::new(
            h.app.clone(),
            Arc::new(Rec::default()),
            JobSignal::new(),
            config,
        )
        .spawn();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !h.state().jobs[&purge].status.is_finished() {
            let import_status = h.state().jobs[&import].status;
            assert!(
                Instant::now() < deadline,
                "queue blocked; import is {import_status:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        handle.shutdown().await;
        let state = h.state();
        let job = &state.jobs[&import];
        assert_eq!(job.status, JobStatus::Failed);
        let error = job.error.as_ref().unwrap();
        assert_eq!(error.code, ErrorCode::Internal);
        assert!(
            error.message.contains("injected panic"),
            "{}",
            error.message
        );
        assert_eq!(state.jobs[&purge].status, JobStatus::Done);
    }

    /// 批次任务：每步至多 500 个资源的修订与批次按批合并推送（baseline / assets / library / review_batches），
    /// 结束时另推送一次 collections.changed（智能集合的计数可能随审核状态变化）。
    #[test]
    fn review_batch_steps_are_merged() {
        let rec = Rec::default();
        let mut c = Changes::default();
        let batch = BatchId::parse("01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap();
        let interval = Duration::from_millis(100);
        let step = |assets: &[u8]| StepReport {
            revised: assets.iter().map(|&n| (id(n), 2)).collect(),
            batches: vec![batch],
            library_changed: true,
            issues_changed: assets.contains(&2),
            ..StepReport::default()
        };
        c.record(step(&[1, 2]));
        assert!(c.due(interval));
        c.flush_delta(&rec);
        c.record(step(&[3]));
        c.record(StepReport {
            batches: vec![batch],
            ..StepReport::default()
        });
        assert!(!c.due(interval), "同一任务至多每 interval 一条");
        c.finish(&rec, interval);
        assert_eq!(
            rec.0.into_inner().unwrap(),
            vec![
                Event::BaselineChanged(vec![(id(1), 2), (id(2), 2)]),
                Event::AssetsChanged(vec![id(1), id(2)]),
                Event::LibraryChanged,
                Event::IssuesChanged,
                Event::ReviewBatchesChanged(vec![batch]),
                Event::BaselineChanged(vec![(id(3), 2)]),
                Event::AssetsChanged(vec![id(3)]),
                Event::LibraryChanged,
                Event::ReviewBatchesChanged(vec![batch]),
                Event::CollectionsChanged,
            ]
        );
    }

    #[test]
    fn nothing_changed_sends_nothing() {
        let rec = Rec::default();
        Changes::default().finish(&rec, Duration::from_secs(1));
        assert!(rec.0.into_inner().unwrap().is_empty());
    }
}
