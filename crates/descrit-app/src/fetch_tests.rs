//! 自动获取的用例：创建（404 / 400 / 409）、执行、失败与重试、取消、关闭与续跑、staging 的清理。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use descrit_domain::{ErrorCode, ItemStatus, JobId, JobResult, JobStatus, ResourceClass};

use crate::testing::{FAKE_CATALOG_MODEL, FakeFetch, Harness};
use crate::{AppError, CatalogState, ConflictDetails, Event, Step};

const NET: &[ResourceClass] = &[ResourceClass::Net];

fn state_of(h: &Harness, item: &str) -> CatalogState {
    h.app
        .model_registry()
        .catalog_entry(item)
        .expect("catalog item")
        .state
}

/// 执行一个已排队的获取任务直到结束（或返回的步数用完）。
fn run(h: &Harness, id: JobId) -> JobStatus {
    assert_eq!(h.app.claim_next_job(NET).unwrap(), Some(id));
    for _ in 0..10 {
        if let Step::Finished(status) = h.app.run_job_step(id).unwrap() {
            return status;
        }
    }
    panic!("fetch job did not finish");
}

#[test]
fn create_validates_and_rejects_duplicates() {
    let h = Harness::new();
    assert!(matches!(
        h.app.fetch_catalog_item("missing", None),
        Err(AppError::NotFound(_))
    ));
    assert!(matches!(
        h.app.fetch_catalog_item(FAKE_CATALOG_MODEL, Some("https://elsewhere.invalid")),
        Err(AppError::InvalidAt { path, .. }) if path == "source"
    ));
    // 已安装：409，details.state
    assert!(matches!(
        h.app.fetch_catalog_item("onnxruntime-cpu", None),
        Err(AppError::ConflictWith {
            details: ConflictDetails::CatalogState(CatalogState::Installed),
            ..
        })
    ));

    let id = h
        .app
        .fetch_catalog_item(FAKE_CATALOG_MODEL, Some("https://mirror.example.invalid"))
        .unwrap();
    let job = h.state().jobs[&id].clone();
    assert_eq!(job.resource_class, ResourceClass::Net);
    assert_eq!(job.subject.as_deref(), Some(FAKE_CATALOG_MODEL));
    assert_eq!(
        (job.status, job.total, job.done),
        (JobStatus::Queued, Some(4000), 0)
    );
    assert_eq!(job.fetch.path, format!("/models/{FAKE_CATALOG_MODEL}"));
    assert!(h.events().contains(&Event::JobUpdated(id)));
    assert!(h.wakes() > 0);

    // 同一清单项第二个请求：409，details.job_id
    assert!(matches!(
        h.app.fetch_catalog_item(FAKE_CATALOG_MODEL, None),
        Err(AppError::ConflictWith { details: ConflictDetails::Job(j), .. }) if j == id
    ));
    // 其它资源类的槽位不会取到它
    assert_eq!(
        h.app
            .claim_next_job(&[ResourceClass::Cpu, ResourceClass::Gpu])
            .unwrap(),
        None
    );
    // 进行中（running）的任务同样挡住第二个请求
    assert_eq!(h.app.claim_next_job(NET).unwrap(), Some(id));
    assert_eq!(h.state().jobs[&id].status, JobStatus::Running);
    assert!(matches!(
        h.app.fetch_catalog_item(FAKE_CATALOG_MODEL, Some("https://mirror.example.invalid")),
        Err(AppError::ConflictWith { details: ConflictDetails::Job(j), .. }) if j == id
    ));
}

/// 完成与重新扫描之间没有间隙：扫描时任务仍是活动的，这时的第二个请求（双击）得到 409（details.job_id），
/// 完成之后得到 409（details.state），都不会再创建获取任务。
#[test]
fn no_gap_between_completion_and_rescan() {
    let h = Harness::new();
    let id = h.app.fetch_catalog_item(FAKE_CATALOG_MODEL, None).unwrap();
    let app = h.app.clone();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    h.models.on_rescan(move || {
        record
            .lock()
            .unwrap()
            .push(app.fetch_catalog_item(FAKE_CATALOG_MODEL, None));
    });
    assert_eq!(run(&h, id), JobStatus::Done);
    {
        let seen = seen.lock().unwrap();
        assert!(
            matches!(
                seen.as_slice(),
                [Err(AppError::ConflictWith { details: ConflictDetails::Job(j), .. })] if *j == id
            ),
            "{seen:?}"
        );
    }
    assert!(matches!(
        h.app.fetch_catalog_item(FAKE_CATALOG_MODEL, None),
        Err(AppError::ConflictWith {
            details: ConflictDetails::CatalogState(CatalogState::Installed),
            ..
        })
    ));
    assert_eq!(h.models.snapshot().fetch_calls.len(), 1);
    // 任务事件在设置事件之前
    let events = h.events();
    let done = events
        .iter()
        .rposition(|e| *e == Event::JobUpdated(id))
        .unwrap();
    let settings = events
        .iter()
        .rposition(|e| *e == Event::SettingsChanged)
        .unwrap();
    assert!(done < settings, "{events:?}");
}

/// 端口报告下载被中止，但既没有取消请求也不在关闭中：按内部错误失败，不会一直 running、反复执行。
#[test]
fn interrupt_without_cancel_or_shutdown_fails() {
    let h = Harness::new();
    h.models
        .update(|s| s.fetch_outcome = FakeFetch::SpuriousInterrupt);
    let id = h.app.fetch_catalog_item(FAKE_CATALOG_MODEL, None).unwrap();
    assert_eq!(run(&h, id), JobStatus::Failed);
    let job = h.state().jobs[&id].clone();
    assert_eq!(job.error.as_ref().unwrap().code, ErrorCode::Internal);
    assert!(h.models.snapshot().staged.contains(&id), "失败保留 staging");
}

#[test]
fn successful_fetch_installs_and_rescans() {
    let h = Harness::new();
    let id = h
        .app
        .fetch_catalog_item(FAKE_CATALOG_MODEL, Some("https://mirror.example.invalid"))
        .unwrap();
    h.clear_events();
    assert_eq!(run(&h, id), JobStatus::Done);
    let state = h.state();
    let job = &state.jobs[&id];
    assert_eq!(
        (job.done, job.total, job.failed, job.skipped),
        (4000, Some(4000), 0, 0)
    );
    assert_eq!(
        job.result(),
        Some(JobResult::Fetch {
            item_id: FAKE_CATALOG_MODEL.into(),
            version: "0123456789abcdef0123456789abcdef01234567".into(),
            source: "https://mirror.example.invalid".into(),
            downloaded: 1500 + 4000,
            path: format!("/models/{FAKE_CATALOG_MODEL}"),
        })
    );
    let items = &state.items[&id];
    assert_eq!(
        items
            .iter()
            .map(|i| (i.item.key.as_str(), i.status))
            .collect::<Vec<_>>(),
        vec![
            ("model.onnx", ItemStatus::Done),
            ("selected_tags.csv", ItemStatus::Done)
        ]
    );
    // 请求的来源先试，再按清单的顺序
    assert_eq!(
        h.models.snapshot().fetch_calls,
        vec![(
            id,
            vec![
                "https://mirror.example.invalid".to_string(),
                "https://primary.example.invalid".to_string()
            ]
        )]
    );
    assert_eq!(state_of(&h, FAKE_CATALOG_MODEL), CatalogState::Installed);
    let events = h.events();
    assert!(events.contains(&Event::SettingsChanged), "完成后重新扫描");
    assert!(events.contains(&Event::JobUpdated(id)));
    // 已安装：不能再获取
    assert!(matches!(
        h.app.fetch_catalog_item(FAKE_CATALOG_MODEL, None),
        Err(AppError::ConflictWith {
            details: ConflictDetails::CatalogState(CatalogState::Installed),
            ..
        })
    ));
}

/// 失败：错误码按原因区分，保留下载的部分；重试从那里续传；清单项已是 installed / present 或已有另一个任务时
/// 重试 409。
#[test]
fn failures_keep_staging_and_can_be_retried() {
    let h = Harness::new();
    for (checksum, code) in [
        (false, ErrorCode::NetworkError),
        (true, ErrorCode::ChecksumMismatch),
    ] {
        h.models
            .update(|s| s.fetch_outcome = FakeFetch::Fail { checksum });
        let id = h.app.fetch_catalog_item(FAKE_CATALOG_MODEL, None).unwrap();
        assert_eq!(run(&h, id), JobStatus::Failed);
        let job = h.state().jobs[&id].clone();
        assert_eq!(job.error.as_ref().unwrap().code, code);
        assert_eq!((job.done, job.failed, job.skipped), (1500, 0, 0));
        assert_eq!(job.fetch.source, "https://primary.example.invalid");
        assert!(h.models.snapshot().staged.contains(&id), "失败保留 staging");
        h.app.delete_job(id).unwrap();
        assert!(
            !h.models.snapshot().staged.contains(&id),
            "移除任务时删除 staging"
        );
    }

    h.models
        .update(|s| s.fetch_outcome = FakeFetch::Fail { checksum: false });
    let failed = h.app.fetch_catalog_item(FAKE_CATALOG_MODEL, None).unwrap();
    assert_eq!(run(&h, failed), JobStatus::Failed);
    // 另一个任务在进行中：409（details.job_id）
    let other = h.app.fetch_catalog_item(FAKE_CATALOG_MODEL, None).unwrap();
    assert!(matches!(
        h.app.retry_job(failed),
        Err(AppError::ConflictWith { details: ConflictDetails::Job(j), .. }) if j == other
    ));
    h.app.cancel_job(other).unwrap();

    // 重试成功
    h.models.update(|s| s.fetch_outcome = FakeFetch::Succeed);
    h.app.retry_job(failed).unwrap();
    assert_eq!(h.state().jobs[&failed].status, JobStatus::Queued);
    assert_eq!(run(&h, failed), JobStatus::Done);
    assert!(!h.models.snapshot().staged.contains(&failed));
    assert_eq!(
        h.state().jobs[&failed].result(),
        Some(JobResult::Fetch {
            item_id: FAKE_CATALOG_MODEL.into(),
            version: "0123456789abcdef0123456789abcdef01234567".into(),
            source: "https://primary.example.invalid".into(),
            // 只计重试这次执行下载的字节（假端口：先报告第一个文件的一半，再报告两个文件）
            downloaded: 1500 + 4000,
            path: format!("/models/{FAKE_CATALOG_MODEL}"),
        }),
        "失败那次执行下载的 1500 字节不计入"
    );

    // 失败之后清单项已被安装（例如另一个任务完成）：重试 409（details.state）
    h.models.update(|s| {
        s.fetch_outcome = FakeFetch::Fail { checksum: false };
        s.catalog[1].state = CatalogState::Damaged;
    });
    let id = h.app.fetch_catalog_item(FAKE_CATALOG_MODEL, None).unwrap();
    assert_eq!(run(&h, id), JobStatus::Failed);
    h.models
        .update(|s| s.catalog[1].state = CatalogState::Present);
    assert!(matches!(
        h.app.retry_job(id),
        Err(AppError::ConflictWith {
            details: ConflictDetails::CatalogState(CatalogState::Present),
            ..
        })
    ));
}

/// 执行时安装位置已被占用：任务失败（conflict），重新扫描后清单项为 present。
#[test]
fn occupied_destination_fails_with_conflict() {
    let h = Harness::new();
    h.models.update(|s| s.fetch_outcome = FakeFetch::Occupied);
    let id = h.app.fetch_catalog_item(FAKE_CATALOG_MODEL, None).unwrap();
    assert_eq!(run(&h, id), JobStatus::Failed);
    let job = h.state().jobs[&id].clone();
    assert_eq!(job.error.unwrap().code, ErrorCode::Conflict);
    assert_eq!(state_of(&h, FAKE_CATALOG_MODEL), CatalogState::Present);
    assert!(h.events().contains(&Event::SettingsChanged));
}

/// 取消：排队中的立即结束并删除 staging；进行中的立即中止下载（不等文件下载完），由下一步结束任务并删除 staging；
/// 被取消的获取任务不可重试。
#[test]
fn cancel_aborts_the_download_and_discards_staging() {
    let h = Harness::new();
    // 排队中（例如失败后重试）：之前下载的部分一并删除
    h.models
        .update(|s| s.fetch_outcome = FakeFetch::Fail { checksum: false });
    let id = h.app.fetch_catalog_item(FAKE_CATALOG_MODEL, None).unwrap();
    assert_eq!(run(&h, id), JobStatus::Failed);
    h.app.retry_job(id).unwrap();
    assert!(h.models.snapshot().staged.contains(&id));
    h.app.cancel_job(id).unwrap();
    assert_eq!(h.state().jobs[&id].status, JobStatus::Cancelled);
    assert!(!h.models.snapshot().staged.contains(&id));
    assert!(matches!(h.app.retry_job(id), Err(AppError::Conflict(_))));

    // 进行中
    h.models.update(|s| s.fetch_outcome = FakeFetch::Block);
    let id = h.app.fetch_catalog_item(FAKE_CATALOG_MODEL, None).unwrap();
    assert_eq!(h.app.claim_next_job(NET).unwrap(), Some(id));
    assert!(
        matches!(h.app.run_job_step(id).unwrap(), Step::Continue(_)),
        "生成任务项"
    );
    let app = h.app.clone();
    let step = std::thread::spawn(move || app.run_job_step(id).unwrap());
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.state().jobs[&id].done == 0 {
        assert!(
            Instant::now() < deadline,
            "no progress: {:?} {:?}",
            h.state().jobs[&id],
            h.models.snapshot().fetch_calls
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let started = Instant::now();
    h.app.cancel_job(id).unwrap();
    assert!(matches!(step.join().unwrap(), Step::Continue(_)));
    assert!(started.elapsed() < Duration::from_secs(2), "下载立即中止");
    assert_eq!(
        h.app.run_job_step(id).unwrap(),
        Step::Finished(JobStatus::Cancelled)
    );
    let job = h.state().jobs[&id].clone();
    assert_eq!(
        (job.skipped, job.failed),
        (0, 0),
        "按字节计数，跳过的项不计入"
    );
    assert!(!h.models.snapshot().staged.contains(&id));
    assert_eq!(state_of(&h, FAKE_CATALOG_MODEL), CatalogState::NotInstalled);
}

/// 关闭服务：正在下载的块被中止（不等文件下载完），任务保持 running，重启时回到 queued；关闭开始之后开始的
/// 下载立即中止。
#[test]
fn shutdown_interrupts_the_download_and_keeps_the_job_running() {
    let h = Harness::new();
    h.models.update(|s| s.fetch_outcome = FakeFetch::Block);
    let id = h.app.fetch_catalog_item(FAKE_CATALOG_MODEL, None).unwrap();
    assert_eq!(h.app.claim_next_job(NET).unwrap(), Some(id));
    assert!(
        matches!(h.app.run_job_step(id).unwrap(), Step::Continue(_)),
        "生成任务项"
    );
    let app = h.app.clone();
    let step = std::thread::spawn(move || app.run_job_step(id).unwrap());
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.state().jobs[&id].done == 0 {
        assert!(
            Instant::now() < deadline,
            "no progress: {:?} {:?}",
            h.state().jobs[&id],
            h.models.snapshot().fetch_calls
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let started = Instant::now();
    h.app.interrupt_jobs();
    assert!(matches!(step.join().unwrap(), Step::Continue(_)));
    assert!(started.elapsed() < Duration::from_secs(2), "不等下载完成");
    assert_eq!(h.state().jobs[&id].status, JobStatus::Running);
    assert!(h.models.snapshot().staged.contains(&id), "下载的部分保留");

    assert_eq!(h.app.recover_jobs().unwrap(), 1);
    assert_eq!(h.state().jobs[&id].status, JobStatus::Queued);
    // 已经在关闭：之后开始的下载立即中止
    assert_eq!(h.app.claim_next_job(NET).unwrap(), Some(id));
    let started = Instant::now();
    assert!(matches!(h.app.run_job_step(id).unwrap(), Step::Continue(_)));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(h.state().jobs[&id].status, JobStatus::Running);
}

#[test]
fn startup_sweep_keeps_staging_of_queued_running_and_failed_jobs() {
    let h = Harness::new();
    h.models
        .update(|s| s.fetch_outcome = FakeFetch::Fail { checksum: false });
    let failed = h.app.fetch_catalog_item(FAKE_CATALOG_MODEL, None).unwrap();
    assert_eq!(run(&h, failed), JobStatus::Failed);
    let stale = JobId(ulid::Ulid(424242));
    h.models.update(|s| {
        s.staged.insert(stale);
    });
    assert_eq!(h.app.sweep_fetch_staging().unwrap(), 1);
    let staged = h.models.snapshot().staged;
    assert!(staged.contains(&failed) && !staged.contains(&stale));
}
