//! 持久任务调度器：任务状态在 SQLite 中（经 app 的存储端口），这里只负责取任务、逐项执行与推送事件。
//!
//! - 资源类并发上限：M1 只有 cpu 类任务，上限为核数 − 1（至少 1）；
//! - 取消在两项之间生效（由 `App::run_job_step` 检查）；
//! - 启动时把 running 的任务改回 queued，续跑未完成项；
//! - 同一任务的进度事件至多每 250ms 推送一次；状态变化（开始、结束）立即推送。

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use descrit_app::{App, AppError, Event, EventSink, JobWaker, Step, StepReport};
use descrit_domain::{AssetId, JobId, MAX_EVENT_ASSET_IDS, ResourceClass};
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
    /// 同一任务两次进度事件的最小间隔
    pub progress_interval: Duration,
    /// 检查上传会话空闲超时的间隔
    pub upload_sweep_interval: Duration,
    /// 关闭时等待正在处理的项结束的最长时间；超时后不再等待，任务保持 running，下次启动时续跑
    pub shutdown_timeout: Duration,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        Self {
            cpu_slots: cores.saturating_sub(1).max(1),
            progress_interval: Duration::from_millis(250),
            upload_sweep_interval: Duration::from_secs(60),
            shutdown_timeout: Duration::from_secs(10),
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
/// 最多等待 `SchedulerConfig::shutdown_timeout`。
pub struct SchedulerHandle {
    stop: Arc<AtomicBool>,
    signal: JobSignal,
    task: tokio::task::JoinHandle<()>,
}

impl SchedulerHandle {
    pub async fn shutdown(self) {
        self.stop.store(true, Ordering::SeqCst);
        self.signal.wake();
        if let Err(e) = self.task.await {
            tracing::error!(error = %e, "scheduler task failed");
        }
    }
}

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
        let task = tokio::spawn(self.run(stop.clone()));
        SchedulerHandle { stop, signal, task }
    }

    async fn run(self, stop: Arc<AtomicBool>) {
        let app = self.app.clone();
        match tokio::task::spawn_blocking(move || app.recover_jobs()).await {
            Ok(Ok(n)) if n > 0 => tracing::info!(count = n, "requeued interrupted jobs"),
            Ok(Err(e)) => tracing::error!(error = %e, "job recovery failed"),
            _ => {}
        }
        let mut runners = JoinSet::new();
        let mut last_sweep: Option<Instant> = None;
        while !stop.load(Ordering::SeqCst) {
            if last_sweep.is_none_or(|t| t.elapsed() >= self.config.upload_sweep_interval) {
                last_sweep = Some(Instant::now());
                let app = self.app.clone();
                if let Ok(Err(e)) =
                    tokio::task::spawn_blocking(move || app.expire_upload_sessions()).await
                {
                    tracing::error!(error = %e, "upload session sweep failed");
                }
            }
            while runners.len() < self.config.cpu_slots && !stop.load(Ordering::SeqCst) {
                let app = self.app.clone();
                let claimed =
                    tokio::task::spawn_blocking(move || app.claim_next_job(&[ResourceClass::Cpu]))
                        .await;
                let id = match claimed {
                    Ok(Ok(Some(id))) => id,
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
                let (app, events, stop, interval) = (
                    self.app.clone(),
                    self.events.clone(),
                    stop.clone(),
                    self.config.progress_interval,
                );
                runners.spawn_blocking(move || {
                    // 执行器 panic 时把任务标记为失败：否则它在数据库中一直是 running，
                    // 互斥检查会让清空回收站等任务一直等下去
                    let ran = std::panic::catch_unwind(AssertUnwindSafe(|| {
                        run_job(&app, events.as_ref(), id, &stop, interval)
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
                });
            }
            tokio::select! {
                _ = self.signal.0.notified() => {}
                Some(_) = runners.join_next(), if !runners.is_empty() => {}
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
fn run_job(app: &App, events: &dyn EventSink, id: JobId, stop: &AtomicBool, interval: Duration) {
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
                if last_progress.elapsed() >= interval {
                    last_progress = Instant::now();
                    events.publish(Event::JobUpdated(id));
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
    changes.finish(events);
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

/// 任务执行期间变化的资源：进度事件时推送增量，结束时推送全部（超过上限时为空数组）。
#[derive(Default, Debug)]
struct Changes {
    all: Vec<AssetId>,
    overflow: bool,
    delta: Vec<AssetId>,
    collections: bool,
}

impl Changes {
    fn record(&mut self, report: StepReport) {
        self.collections |= report.collections_changed;
        let Some(asset) = report.asset else { return };
        self.delta.push(asset.clone());
        if !self.overflow {
            self.all.push(asset);
            if self.all.len() > MAX_EVENT_ASSET_IDS {
                self.overflow = true;
                self.all = Vec::new();
            }
        }
    }

    fn any(&self) -> bool {
        self.overflow || !self.all.is_empty()
    }

    fn flush_delta(&mut self, events: &dyn EventSink) {
        if self.delta.is_empty() {
            return;
        }
        events.publish(Event::assets_changed(std::mem::take(&mut self.delta)));
        events.publish(Event::LibraryChanged);
        if self.collections {
            events.publish(Event::CollectionsChanged);
        }
    }

    fn finish(self, events: &dyn EventSink) {
        if !self.any() {
            return;
        }
        events.publish(Event::assets_changed(if self.overflow {
            Vec::new()
        } else {
            self.all
        }));
        events.publish(Event::LibraryChanged);
        if self.collections {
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

    #[test]
    fn deltas_then_full_summary() {
        let rec = Rec::default();
        let mut c = Changes::default();
        c.record(StepReport {
            asset: Some(id(1)),
            collections_changed: true,
        });
        c.flush_delta(&rec);
        c.flush_delta(&rec); // 没有增量时不推送
        c.record(StepReport {
            asset: Some(id(2)),
            collections_changed: false,
        });
        c.record(StepReport::default());
        c.finish(&rec);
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
            c.record(StepReport {
                asset: Some(AssetId::parse(&format!("{i:064x}")).unwrap()),
                collections_changed: false,
            });
        }
        c.delta.clear();
        c.finish(&rec);
        assert_eq!(
            rec.0.into_inner().unwrap(),
            vec![Event::AssetsChanged(vec![]), Event::LibraryChanged]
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

    #[test]
    fn nothing_changed_sends_nothing() {
        let rec = Rec::default();
        Changes::default().finish(&rec);
        assert!(rec.0.into_inner().unwrap().is_empty());
    }
}
