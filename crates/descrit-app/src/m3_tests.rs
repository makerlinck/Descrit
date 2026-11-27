//! M3 用例测试（端口的内存实现）：编译任务的续跑与词表的读取时机、取消与重试、C1 失败为失败项、构建的约束。

use descrit_domain::compile::{CompileError, profile_presets};
use descrit_domain::{
    Asset, AssetId, AssetOrigin, AssetStatus, BaselineContent, BaselineDocument, DatasetId,
    ErrorCode, ExportSpec, ItemResult, JobParams, JobStatus, MediaType, OutputStatus,
    ReferenceSize, ResourceClass, ReviewState, RunStatus, TermCategory, Timestamp,
};
use serde_json::{Value, json};

use crate::testing::{Harness, MemBaseline};
use crate::{
    AppError, BuildCreate, ConflictDetails, Step, TargetCreate, TermCreate, TermPatch,
    canonical_json, sha256_hex,
};

const CPU: &[ResourceClass] = &[ResourceClass::Cpu];

/// 直接写入 `n` 个 verified 的资源，基准都是 `tags`（同一份文档）。
fn seed_verified(h: &Harness, n: usize, tags: &[&str]) -> Vec<AssetId> {
    for t in tags {
        if h.term_id(t).is_none() {
            h.app
                .create_term(TermCreate {
                    name: t.to_string(),
                    category: TermCategory::General,
                    traits: vec![],
                    aliases: vec![],
                    allow_near_duplicate: true,
                })
                .unwrap();
        }
    }
    let size = ReferenceSize {
        width: 10,
        height: 20,
    };
    let doc = BaselineDocument::new(
        size,
        BaselineContent {
            tags: tags.iter().map(|s| s.to_string()).collect(),
            nl: None,
            rating: None,
            items: vec![],
        },
    );
    let body = canonical_json(&serde_json::to_value(&doc).unwrap());
    let hash = sha256_hex(body.as_bytes());
    let ids: Vec<AssetId> = (0..n)
        .map(|i| AssetId::parse(&format!("{:064x}", 0x1000_0000 + i)).unwrap())
        .collect();
    h.edit(|s| {
        s.blobs.insert(hash.clone(), body.clone());
        for (i, id) in ids.iter().enumerate() {
            s.assets.insert(
                id.clone(),
                (
                    Asset {
                        id: id.clone(),
                        media: MediaType::Png,
                        byte_size: 1,
                        width: size.width,
                        height: size.height,
                        origin: AssetOrigin::Imported,
                        title: format!("seed-{i}"),
                        imported_at: Timestamp::from_unix_millis(0),
                    },
                    AssetStatus::Active,
                ),
            );
            s.cas.insert(id.clone(), vec![1, 2, 3]);
            s.baselines.insert(
                id.clone(),
                MemBaseline {
                    revision: 1,
                    review_state: ReviewState::Verified,
                    protected: false,
                    content_hash: hash.clone(),
                    updated_at: None,
                    term_ids: vec![],
                    item_terms: vec![],
                    open_issues: 0,
                    review_batch: None,
                },
            );
        }
    });
    ids
}

/// 数据集、booru 预设的 profile 与一个目标（删除 meta 分类的规则加在预设之上）。
fn dataset_with_target(h: &Harness, assets: &[AssetId]) -> (DatasetId, descrit_domain::TargetId) {
    let mut config = profile_presets()[0].config.to_value();
    config["delete"] = json!([{"type": "category", "categories": ["meta"]}]);
    config["admission"]["require"] = json!([]);
    let profile = h.app.create_profile("booru", &config).unwrap();
    let ds = h.app.create_dataset("ds", None, assets).unwrap();
    let t = h
        .app
        .create_target(
            ds,
            TargetCreate {
                name: "booru".into(),
                profile_id: profile,
                profile_version: None,
                bindings: Default::default(),
                export: ExportSpec::default(),
            },
        )
        .unwrap();
    (ds, t)
}

fn run_of(h: &Harness, build: descrit_domain::BuildId) -> crate::RunRecord {
    h.state()
        .m3
        .runs
        .iter()
        .find(|r| r.build == build)
        .cloned()
        .unwrap()
}

/// 中途重启后续跑（B6）：每步 1 000 个快照条目；第一步之后改了词表（tag 的分类改为 meta）再「重启」——续跑时重新读取
/// 词表，剩余的项按新的事实编译，已处理的项不重复；运行的统计与产物一致。
#[test]
fn compile_resumes_with_the_vocabulary_read_at_each_execution() {
    let h = Harness::new();
    let assets = seed_verified(&h, 1100, &["x", "y"]);
    let (ds, _) = dataset_with_target(&h, &assets);
    let build = h.app.create_build(ds, BuildCreate::default()).unwrap();
    let job = run_of(&h, build).job.unwrap();
    assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(job));
    assert!(
        matches!(h.app.run_job_step(job).unwrap(), Step::Continue(_)),
        "生成任务项"
    );
    assert!(
        matches!(h.app.run_job_step(job).unwrap(), Step::Continue(_)),
        "第一步"
    );
    let run = run_of(&h, build);
    assert_eq!(
        (run.status, run.stats.processed, run.stats.ok),
        (RunStatus::Running, 1000, 1000)
    );
    // 词表在两次执行之间变化：x 改为 meta（被删除规则命中）
    let x = h.term_id("x").unwrap();
    h.app
        .patch_term(
            x,
            TermPatch {
                category: Some(TermCategory::Meta),
                ..Default::default()
            },
        )
        .unwrap();
    // 进程重启：running 改回 queued，取到任务时重新读取词表
    assert_eq!(h.app.recover_jobs().unwrap(), 1);
    h.run_all();
    let s = h.state();
    let run = run_of(&h, build);
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(
        (run.stats.processed, run.stats.ok, run.stats.failed),
        (1100, 1100, 0)
    );
    assert_eq!(s.m3.outputs.len(), 1100, "没有重复的产物");
    let mut texts: Vec<String> =
        s.m3.outputs
            .values()
            .map(|o| s.m3.cache[&o.fingerprint].text.clone().unwrap())
            .collect();
    texts.sort();
    texts.dedup();
    assert_eq!(
        texts,
        ["x, y", "y"],
        "前 1 000 个按旧的事实，其余按新的事实"
    );
    let fps: std::collections::BTreeSet<&String> =
        s.m3.outputs.values().map(|o| &o.fingerprint).collect();
    assert_eq!(fps.len(), 2, "两次执行读到的事实各有一个指纹");
    assert_eq!(s.jobs[&job].status, JobStatus::Done);
}

/// 取消（B6）：运行随之为 cancelled、已处理的项保留；重试时跳过的项重新置为 pending，继续处理剩余的项。
#[test]
fn cancelled_compile_jobs_resume_on_retry() {
    let h = Harness::new();
    let assets = seed_verified(&h, 1200, &["x"]);
    let (ds, _) = dataset_with_target(&h, &assets);
    let build = h.app.create_build(ds, BuildCreate::default()).unwrap();
    let job = run_of(&h, build).job.unwrap();
    h.app.claim_next_job(CPU).unwrap();
    h.app.run_job_step(job).unwrap();
    h.app.run_job_step(job).unwrap();
    h.app.cancel_job(job).unwrap();
    assert_eq!(
        h.app.run_job_step(job).unwrap(),
        Step::Finished(JobStatus::Cancelled)
    );
    let run = run_of(&h, build);
    assert_eq!(
        (run.status, run.stats.processed),
        (RunStatus::Cancelled, 1000)
    );
    assert!(run.finished_at.is_some());
    assert_eq!(h.state().jobs[&job].skipped, 200);
    // 被取消的 compile 任务可以重试：继续处理剩余的项
    h.app.retry_job(job).unwrap();
    assert_eq!(run_of(&h, build).status, RunStatus::Queued);
    let j = h.state().jobs[&job].clone();
    assert_eq!((j.status, j.skipped, j.done), (JobStatus::Queued, 0, 1000));
    h.run_all();
    let run = run_of(&h, build);
    assert_eq!(
        (run.status, run.stats.processed, run.stats.ok),
        (RunStatus::Done, 1200, 1200)
    );
    assert_eq!(h.state().m3.outputs.len(), 1200);
    let j = h.state().jobs[&job].clone();
    assert_eq!((j.done, j.skipped, j.compile.ok), (1200, 0, 1200));
    assert!(
        matches!(h.app.retry_job(job), Err(AppError::Conflict(_))),
        "完成且没有失败项"
    );
}

/// C1 断言失败是实现错误：该项记为失败（internal，不可重试），不写产物（B3）。
///
/// 不经 `compile_item` 的真实失败路径：管线在构造上满足 C1（保留的词条与条目都取自基准，`check_subset` 不可能
/// 失败），要触发它只能给 domain 加只为测试存在的注入点，所以这里核对失败如何分类；`compile_item` 中对
/// `Err(CompileError)` 的处理只有「计入 failed、返回 Failed(Internal)、不写产物」三行（评审的建议，记在实现记录中）。
#[test]
fn c1_failures_are_failed_items() {
    let e = CompileError::SubsetViolated("tag z is not in the baseline".into());
    let item = ItemResult::Failed(descrit_domain::JobError::new(
        ErrorCode::Internal,
        e.to_string(),
    ));
    assert_eq!(item.status(), descrit_domain::ItemStatus::Failed);
    assert!(!descrit_domain::item_error_retryable(
        descrit_domain::JobKind::Compile,
        ErrorCode::Internal
    ));
    assert!(descrit_domain::item_error_retryable(
        descrit_domain::JobKind::Export,
        ErrorCode::Internal
    ));
}

/// 构建（B5）：没有目标、归档、没有 active 成员、目标有问题时 409（问题带 target_id 与 problems），不创建任何东西；
/// seq 递增不复用；补编译每个目标一次。
#[test]
fn build_rules() {
    let h = Harness::new();
    let assets = seed_verified(&h, 3, &["x"]);
    let empty = h.app.create_dataset("empty", None, &[]).unwrap();
    assert!(matches!(
        h.app.create_build(empty, BuildCreate::default()),
        Err(AppError::Conflict(_))
    ));
    let (ds, t) = dataset_with_target(&h, &assets);
    // 目标的问题：绑定一个不存在的实体
    let lora = profile_presets()[1].config.to_value();
    let lp = h.app.create_profile("lora", &lora).unwrap();
    let bad = h
        .app
        .create_target(
            ds,
            TargetCreate {
                name: "lora".into(),
                profile_id: lp,
                profile_version: None,
                bindings: [(
                    "entity".to_string(),
                    "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_string(),
                )]
                .into(),
                export: ExportSpec::default(),
            },
        )
        .unwrap();
    match h.app.create_build(ds, BuildCreate::default()) {
        Err(AppError::ConflictWith {
            details: ConflictDetails::Problems { target, problems },
            ..
        }) => {
            assert_eq!(target, Some(bad));
            assert_eq!(problems.len(), 1);
        }
        other => panic!("{other:?}"),
    }
    assert!(h.state().m3.builds.is_empty(), "不创建任何东西");
    assert!(h.state().m3.snapshots.is_empty());
    let b1 = h
        .app
        .create_build(
            ds,
            BuildCreate {
                target_ids: Some(vec![t]),
                ..Default::default()
            },
        )
        .unwrap();
    h.app.delete_target(bad).unwrap();
    h.run_all();
    let b2 = h.app.create_build(ds, BuildCreate::default()).unwrap();
    h.run_all();
    h.app.delete_build(b2).unwrap();
    let b3 = h.app.create_build(ds, BuildCreate::default()).unwrap();
    let seqs: Vec<u64> = [b1, b3]
        .iter()
        .map(|b| h.state().m3.builds[b].seq)
        .collect();
    assert_eq!(seqs, [1, 3], "seq 不复用");
    assert!(matches!(
        h.app.create_compile_run(b1, t, false),
        Err(AppError::Conflict(_))
    ));
    // 归档后不能新建构建与补编译
    h.app
        .patch_dataset(
            ds,
            crate::DatasetPatch {
                status: Some(descrit_domain::DatasetStatus::Archived),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(matches!(
        h.app.create_build(ds, BuildCreate::default()),
        Err(AppError::Conflict(_))
    ));
    let _ = JobParams::Compile {
        run_id: run_of(&h, b1).id,
    };
    // 回收站中的成员不进入构建
    h.app
        .patch_dataset(
            ds,
            crate::DatasetPatch {
                status: Some(descrit_domain::DatasetStatus::Active),
                ..Default::default()
            },
        )
        .unwrap();
    h.app.trash_assets(&assets[..1]).unwrap();
    let b4 = h.app.create_build(ds, BuildCreate::default()).unwrap();
    let snapshot = h.state().m3.builds[&b4].snapshot;
    assert_eq!(h.state().m3.snapshots[&snapshot].1.len(), 2);
    h.run_all();
    assert!(
        h.state()
            .m3
            .outputs
            .values()
            .all(|o| o.status == OutputStatus::Ok)
    );
}

/// 导出任务中途重启后续跑（B9）：每步 100 项；第一步之后「重启」，续跑时已写过的文件被覆盖，计数不重复；
/// jsonl 的 metadata.jsonl 在最后一项写出，含全部产物。
#[test]
fn export_jobs_resume_without_double_counting() {
    let h = Harness::new();
    let assets = seed_verified(&h, 150, &["x"]);
    let (ds, _) = dataset_with_target(&h, &assets);
    let build = h.app.create_build(ds, BuildCreate::default()).unwrap();
    h.run_all();
    let run = run_of(&h, build).id;
    let export = h
        .app
        .create_export(
            run,
            Some(ExportSpec::Jsonl {
                include_images: true,
            }),
            "/exports/hf",
        )
        .unwrap();
    let job = h.state().m3.exports[&export].job.unwrap();
    h.app.claim_next_job(CPU).unwrap();
    h.app.run_job_step(job).unwrap();
    h.app.run_job_step(job).unwrap();
    let rec = h.state().m3.exports[&export].clone();
    assert_eq!((rec.status, rec.exported), (RunStatus::Running, 100));
    assert_eq!(
        h.exports.0.lock().unwrap().len(),
        100,
        "100 张图，metadata.jsonl 还没有写"
    );
    // 「文件写了、结果没有提交」：下一步写完文件后进程退出（这里直接写入那些文件，内容不同）
    {
        let mut files = h.exports.0.lock().unwrap();
        for a in &assets[100..] {
            files.insert(
                std::path::PathBuf::from(format!("/exports/hf/{a}.png")),
                b"stale".to_vec(),
            );
        }
    }
    assert_eq!(h.app.recover_jobs().unwrap(), 1);
    assert_eq!(
        h.state().m3.exports[&export].status,
        RunStatus::Queued,
        "重启时导出记录随任务回到 queued"
    );
    h.run_all();
    let rec = h.state().m3.exports[&export].clone();
    assert_eq!(
        (rec.status, rec.exported, rec.skipped),
        (RunStatus::Done, 150, 0)
    );
    let files = h.exports.0.lock().unwrap().clone();
    assert_eq!(files.len(), 151);
    assert!(
        assets[100..]
            .iter()
            .all(|a| files[&std::path::PathBuf::from(format!("/exports/hf/{a}.png"))] == [1, 2, 3]),
        "续跑时重新写出（覆盖），计数不重复"
    );
    let meta =
        String::from_utf8(files[&std::path::PathBuf::from("/exports/hf/metadata.jsonl")].clone())
            .unwrap();
    assert_eq!(meta.lines().count(), 150);
    assert!(
        meta.lines().all(|l| l.ends_with(r#""text":"x"}"#)),
        "{meta}"
    );
    let j = h.state().jobs[&job].clone();
    assert_eq!(
        j.result(),
        Some(descrit_domain::JobResult::Export {
            exported: 150,
            skipped: 0,
            failed: 0
        })
    );
    // 目录非空、根目录之外
    assert!(matches!(
        h.app.create_export(run, None, "/exports/hf"),
        Err(AppError::Conflict(_))
    ));
    assert!(matches!(
        h.app.create_export(run, None, "/elsewhere/x"),
        Err(AppError::PathNotAllowed(_))
    ));
}

/// 指纹含编译读到的审核状态与 shuffle 时的 asset_id（回归）：shuffle 下内容相同的资源不共享缓存；审核状态在
/// verified 与 sampled 之间改变时沿用缓存，改为不被准入的状态时不沿用（跳过 review_state）。
#[test]
fn fingerprints_include_review_class_and_shuffled_asset() {
    let h = Harness::new();
    let assets = seed_verified(&h, 2, &["a", "b", "c", "d", "e", "f", "g", "h"]);
    let mut config = profile_presets()[0].config.to_value();
    config["render"]["tag_order"] = json!("shuffle");
    config["render"]["shuffle_seed"] = json!("s1");
    config["admission"]["require"] = json!([]);
    let profile = h.app.create_profile("shuffle", &config).unwrap();
    let ds = h.app.create_dataset("ds", None, &assets).unwrap();
    h.app
        .create_target(
            ds,
            TargetCreate {
                name: "s".into(),
                profile_id: profile,
                profile_version: None,
                bindings: Default::default(),
                export: ExportSpec::default(),
            },
        )
        .unwrap();
    let outputs = |build| {
        let run = run_of(&h, build);
        let s = h.state();
        let v: Vec<(String, OutputStatus, Option<String>)> =
            s.m3.outputs
                .values()
                .filter(|o| o.run == run.id)
                .map(|o| {
                    (
                        o.fingerprint.clone(),
                        o.status,
                        s.m3.cache[&o.fingerprint].text.clone(),
                    )
                })
                .collect();
        (run.stats, v)
    };
    let b1 = h.app.create_build(ds, BuildCreate::default()).unwrap();
    h.run_all();
    let (stats, v1) = outputs(b1);
    assert_eq!((stats.ok, stats.cache_hits), (2, 0));
    assert_ne!(v1[0].0, v1[1].0, "shuffle 的排序键含 asset_id");
    assert_ne!(v1[0].2, v1[1].2, "{v1:?}");
    // verified → sampled：编译结果不变，沿用缓存
    h.edit(|s| s.baselines.get_mut(&assets[0]).unwrap().review_state = ReviewState::Sampled);
    let b2 = h.app.create_build(ds, BuildCreate::default()).unwrap();
    h.run_all();
    let (stats, v2) = outputs(b2);
    assert_eq!((stats.ok, stats.cache_hits), (2, 2));
    assert_eq!(v2, v1);
    // → draft（不在 review_states 中）：不沿用缓存的 ok
    h.edit(|s| s.baselines.get_mut(&assets[0]).unwrap().review_state = ReviewState::Draft);
    let b3 = h.app.create_build(ds, BuildCreate::default()).unwrap();
    h.run_all();
    let (stats, v3) = outputs(b3);
    assert_eq!(
        (stats.ok, stats.skipped.review_state, stats.cache_hits),
        (1, 1, 1)
    );
    assert_eq!(v3[0].1, OutputStatus::Skipped, "{v3:?}");
}

/// 导出的进度只经任务事件推送（契约 764ac14）：每一步不推送 datasets.changed；导出记录新建与状态改变时推送。
/// 目标新建、删除、改为其它 profile 时推送涉及的 profiles.changed。
#[test]
fn export_progress_only_pushes_job_events() {
    use crate::Event;
    let h = Harness::new();
    let assets = seed_verified(&h, 250, &["x"]);
    let (ds, target) = dataset_with_target(&h, &assets);
    let profile = h.state().m3.targets[&target].profile;
    assert!(
        h.events().contains(&Event::ProfilesChanged(vec![profile])),
        "新建目标"
    );
    let build = h.app.create_build(ds, BuildCreate::default()).unwrap();
    h.run_all();
    let run = run_of(&h, build).id;
    let export = h.app.create_export(run, None, "/exports/progress").unwrap();
    let job = h.state().m3.exports[&export].job.unwrap();
    let datasets_events = |from: usize| {
        h.events()[from..]
            .iter()
            .filter(|e| matches!(e, Event::DatasetsChanged(_)))
            .count()
    };
    // 任务被取到：导出记录 queued → running，推送 datasets.changed（评审第 8 条）
    let before = h.events().len();
    h.app.claim_next_job(CPU).unwrap();
    assert_eq!(h.state().m3.exports[&export].status, RunStatus::Running);
    assert!(h.events()[before..].contains(&Event::DatasetsChanged(vec![ds])));
    // 进度：每一步不推送
    let before = h.events().len();
    h.app.run_job_step(job).unwrap(); // 生成任务项
    let finished = loop {
        match h.app.run_job_step(job).unwrap() {
            Step::Continue(report) => {
                assert!(report.datasets.is_empty(), "导出的一步不推送数据集事件");
                assert_eq!(datasets_events(before), 0);
            }
            Step::Finished(status) => break status,
        }
    };
    assert_eq!(finished, JobStatus::Done);
    // 结束：running → done，推送一次
    assert_eq!(h.state().m3.exports[&export].status, RunStatus::Done);
    assert_eq!(datasets_events(before), 1);
    // 改为其它 profile、删除目标
    let other = h
        .app
        .create_profile("other", &profile_presets()[0].config.to_value())
        .unwrap();
    let before = h.events().len();
    h.app
        .patch_target(
            target,
            crate::TargetPatch {
                profile_id: Some(other),
                ..Default::default()
            },
        )
        .unwrap();
    let mut changed: Vec<_> = h.events()[before..]
        .iter()
        .filter_map(|e| match e {
            Event::ProfilesChanged(ids) => Some(ids.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    changed.sort();
    let mut want = vec![profile, other];
    want.sort();
    assert_eq!(changed, want);
    let before = h.events().len();
    h.app.delete_target(target).unwrap();
    assert!(h.events()[before..].contains(&Event::ProfilesChanged(vec![other])));
}

/// 事件中的 ID 列表（B10）：`datasets.changed` 去重、没有时不推送、超过 100 个时为空数组（整体刷新）；`builds.changed`
/// 与 `profiles.changed` 每条至多 100 个。
#[test]
fn event_id_lists() {
    use crate::Event;
    use descrit_domain::{BuildId, ProfileId};
    let ds = |n: u128| DatasetId(ulid::Ulid(n));
    assert!(Event::datasets_changed([]).is_empty());
    assert_eq!(
        Event::datasets_changed([ds(2), ds(1), ds(2)]),
        [Event::DatasetsChanged(vec![ds(1), ds(2)])]
    );
    assert_eq!(
        Event::datasets_changed((0..100).map(ds)).len(),
        1,
        "100 个仍逐个列出"
    );
    assert_eq!(
        Event::datasets_changed((0..101).map(ds)),
        [Event::DatasetsChanged(Vec::new())]
    );
    let builds = Event::builds_changed(ds(1), (0..250).map(|n| BuildId(ulid::Ulid(n))));
    assert_eq!(builds.len(), 3);
    assert!(
        builds
            .iter()
            .all(|e| matches!(e, Event::BuildsChanged(d, ids) if *d == ds(1) && ids.len() <= 100))
    );
    assert!(Event::builds_changed(ds(1), []).is_empty());
    let profiles = Event::profiles_changed((0..101).map(|n| ProfileId(ulid::Ulid(n))));
    assert_eq!(profiles.len(), 2);
}

/// 指纹取语义投影（§8.1 第 19 条，回归）：改规则名、参数说明、加一条未启用的规则只产生新版本，下一次构建全部命中
/// 缓存；改一个配置不读的词条字段（没有分类规则、也不按分类排序时的分类）同样命中；改为按分类排序后不再命中。
#[test]
fn fingerprints_use_the_semantic_projection() {
    let h = Harness::new();
    let assets = seed_verified(&h, 3, &["x", "y"]);
    let mut config = profile_presets()[0].config.to_value();
    config["delete"] = json!([{"type": "terms", "terms": ["zzz"], "label": "a"}]);
    config["admission"]["require"] = json!([]);
    let profile = h.app.create_profile("projection", &config).unwrap();
    let ds = h.app.create_dataset("ds", None, &assets).unwrap();
    h.app
        .create_target(
            ds,
            TargetCreate {
                name: "t".into(),
                profile_id: profile,
                profile_version: None,
                bindings: Default::default(),
                export: ExportSpec::default(),
            },
        )
        .unwrap();
    let build = |h: &Harness| {
        let b = h.app.create_build(ds, BuildCreate::default()).unwrap();
        h.run_all();
        run_of(h, b).stats
    };
    // 三个资源的文档相同：第一个编译，其余两个命中
    assert_eq!(build(&h).cache_hits, 2);
    // 规则名、未启用的规则：新版本，缓存仍命中
    config["delete"] = json!([
        {"type": "category", "categories": ["meta"], "enabled": false, "label": "off"},
        {"type": "terms", "terms": ["zzz"], "label": "renamed"},
    ]);
    assert!(h.app.save_profile_version(profile, &config, 1).unwrap());
    let stats = build(&h);
    assert_eq!((stats.ok, stats.cache_hits), (3, 3));
    // 分类不被读到：改了也命中
    let x = h.term_id("x").unwrap();
    h.app
        .patch_term(
            x,
            TermPatch {
                category: Some(TermCategory::Meta),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(build(&h).cache_hits, 3);
    // 按分类排序：分类进入指纹
    config["render"]["tag_order"] = json!("category");
    assert!(h.app.save_profile_version(profile, &config, 2).unwrap());
    assert_eq!(build(&h).cache_hits, 2, "新的指纹");
}

/// 「最近一次的运行」按构建顺序（§8.1 第 20 条，评审第 6 条的回归）：补编译到较早构建上的运行即使创建得更晚也不是
/// 最近一次；修补只应用于所属构建不早于基线运行所属构建的运行（较早的构建之后补编译或重试时不应用）。
#[test]
fn latest_run_and_patches_follow_build_order() {
    use crate::{ConflictDetails, RunRecord};
    let h = Harness::new();
    let assets = seed_verified(&h, 2, &["x", "y"]);
    let (ds, t) = dataset_with_target(&h, &assets);
    let profile = h.state().m3.targets[&t].profile;
    let t2 = h
        .app
        .create_target(
            ds,
            TargetCreate {
                name: "other".into(),
                profile_id: profile,
                profile_version: None,
                bindings: Default::default(),
                export: ExportSpec::default(),
            },
        )
        .unwrap();
    let only = |target| BuildCreate {
        target_ids: Some(vec![target]),
        ..Default::default()
    };
    let run_in = |build, target| -> RunRecord {
        h.state()
            .m3
            .runs
            .iter()
            .find(|r| r.build == build && r.target == target)
            .cloned()
            .unwrap()
    };
    let output_of = |run: &RunRecord, asset: &AssetId| {
        let s = h.state();
        let seq = s.m3.snapshots[&run.snapshot]
            .1
            .iter()
            .find(|e| &e.asset_id == asset)
            .unwrap()
            .seq;
        s.m3.outputs[&(run.id, seq)].clone()
    };
    let b1 = h.app.create_build(ds, only(t2)).unwrap();
    h.run_all();
    let b2 = h.app.create_build(ds, only(t)).unwrap();
    h.run_all();
    let r2 = run_in(b2, t);
    h.app
        .put_patch(t, &assets[0], r2.id, "patched", None)
        .unwrap();
    // 补编译到较早的构建：创建得更晚，但不是最近一次；修补不应用
    h.app.create_compile_run(b1, t, false).unwrap();
    h.run_all();
    let r1 = run_in(b1, t);
    assert_eq!(output_of(&r1, &assets[0]).status, OutputStatus::Ok);
    assert_eq!(
        output_of(&r1, &assets[0]).patch,
        descrit_domain::PatchState::None
    );
    match h.app.put_patch(t, &assets[0], r1.id, "x", None) {
        Err(AppError::ConflictWith {
            details: ConflictDetails::Run(latest),
            ..
        }) => assert_eq!(latest, r2.id),
        other => panic!("{other:?}"),
    }
    assert!(!h.state().m3.patches[&(t, assets[0].clone())].stale);
    // 取消后重试的较早构建：之后的修补不应用；更晚的构建按指纹应用
    let b3 = h.app.create_build(ds, only(t)).unwrap();
    let job3 = run_in(b3, t).job.unwrap();
    h.app.cancel_job(job3).unwrap();
    let b4 = h.app.create_build(ds, only(t)).unwrap();
    h.run_all();
    let r4 = run_in(b4, t);
    assert_eq!(output_of(&r4, &assets[0]).status, OutputStatus::Patched);
    h.app.put_patch(t, &assets[0], r4.id, "v2", None).unwrap();
    h.app.retry_job(job3).unwrap();
    h.run_all();
    let r3 = run_in(b3, t);
    assert_eq!(
        output_of(&r3, &assets[0]).status,
        OutputStatus::Ok,
        "基线在构建 4，构建 3 不应用"
    );
    assert_eq!(output_of(&r4, &assets[0]).status, OutputStatus::Patched);
}

/// 丢弃修补（§8.1 第 21 条）：最近一次的运行中的产物回到编译结果，更早的运行中应用过它的产物保持历史；同一运行上
/// 再次写入修补时旧的修补文本被回收（评审第 1 条），历史中仍引用的文本保留。
#[test]
fn delete_patch_reverts_the_latest_run_and_texts_are_collected() {
    let h = Harness::new();
    let assets = seed_verified(&h, 1, &["x", "y"]);
    let (ds, t) = dataset_with_target(&h, &assets);
    let a = &assets[0];
    let output = |build| {
        let run = run_of(&h, build);
        let s = h.state();
        s.m3.outputs
            .values()
            .find(|o| o.run == run.id)
            .cloned()
            .unwrap()
    };
    let b1 = h.app.create_build(ds, BuildCreate::default()).unwrap();
    h.run_all();
    let r1 = run_of(&h, b1).id;
    h.app.put_patch(t, a, r1, "first", None).unwrap();
    h.app.put_patch(t, a, r1, "second", None).unwrap();
    let blobs = |h: &Harness| h.state().blobs;
    assert!(
        !blobs(&h).contains_key(&sha256_hex(b"first")),
        "改写后旧的修补文本被回收"
    );
    assert!(blobs(&h).contains_key(&sha256_hex(b"second")));
    let b2 = h.app.create_build(ds, BuildCreate::default()).unwrap();
    h.run_all();
    assert_eq!(output(b2).status, OutputStatus::Patched);
    h.app.delete_patch(t, a).unwrap();
    let latest = output(b2);
    assert_eq!(
        (latest.status, latest.patch, latest.patch_hash.clone()),
        (OutputStatus::Ok, descrit_domain::PatchState::None, None),
        "最近一次的运行回到编译结果"
    );
    let r2 = run_of(&h, b2);
    assert_eq!((r2.stats.ok, r2.stats.patched), (1, 0));
    let history = output(b1);
    assert_eq!(
        (history.status, history.patch),
        (OutputStatus::Patched, descrit_domain::PatchState::Applied),
        "更早的运行保持历史"
    );
    assert!(
        blobs(&h).contains_key(&sha256_hex(b"second")),
        "历史仍引用它"
    );
    assert!(h.state().m3.patches.is_empty());
}

/// shuffle 而 shuffle_seed 为 null 时种子取 target_id（§8.1 第 23 条）：各次构建的顺序相同，第二次构建全部命中缓存。
#[test]
fn shuffle_without_a_seed_uses_the_target_id() {
    let h = Harness::new();
    let assets = seed_verified(&h, 2, &["a", "b", "c", "d"]);
    let mut config = profile_presets()[0].config.to_value();
    config["render"]["tag_order"] = json!("shuffle");
    config["render"]["shuffle_seed"] = Value::Null;
    config["admission"]["require"] = json!([]);
    let profile = h.app.create_profile("shuffle", &config).unwrap();
    let ds = h.app.create_dataset("ds", None, &assets).unwrap();
    let t = h
        .app
        .create_target(
            ds,
            TargetCreate {
                name: "s".into(),
                profile_id: profile,
                profile_version: None,
                bindings: Default::default(),
                export: ExportSpec::default(),
            },
        )
        .unwrap();
    let b1 = h.app.create_build(ds, BuildCreate::default()).unwrap();
    h.run_all();
    let b2 = h.app.create_build(ds, BuildCreate::default()).unwrap();
    h.run_all();
    let (r1, r2) = (run_of(&h, b1), run_of(&h, b2));
    assert_eq!(r1.resolved_seed.as_deref(), Some(t.to_string().as_str()));
    assert_eq!(r2.resolved_seed, r1.resolved_seed);
    assert_eq!(r2.stats.cache_hits, 2, "同样的顺序，全部命中");
}

/// 编译运行或导出记录被删除后重试任务：409（契约 0e865cf，评审第 7 条）。
#[test]
fn retrying_jobs_of_deleted_subjects_conflicts() {
    let h = Harness::new();
    let assets = seed_verified(&h, 1, &["x"]);
    let (ds, _) = dataset_with_target(&h, &assets);
    let build = h.app.create_build(ds, BuildCreate::default()).unwrap();
    let job = run_of(&h, build).job.unwrap();
    h.app.cancel_job(job).unwrap();
    h.app.delete_build(build).unwrap();
    assert!(matches!(h.app.retry_job(job), Err(AppError::Conflict(_))));
    let b2 = h.app.create_build(ds, BuildCreate::default()).unwrap();
    h.run_all();
    let export = h
        .app
        .create_export(run_of(&h, b2).id, None, "/exports/gone")
        .unwrap();
    let ejob = h.state().m3.exports[&export].job.unwrap();
    h.app.cancel_job(ejob).unwrap();
    h.app.delete_build(b2).unwrap();
    assert!(matches!(h.app.retry_job(ejob), Err(AppError::Conflict(_))));
}

/// 一个完成编译的运行（`n` 个资源）。
fn compiled_run(h: &Harness, n: usize) -> (Vec<AssetId>, descrit_domain::RunId) {
    let assets = seed_verified(h, n, &["x"]);
    let (ds, _) = dataset_with_target(h, &assets);
    let build = h.app.create_build(ds, BuildCreate::default()).unwrap();
    h.run_all();
    (assets, run_of(h, build).id)
}

/// 同一目录的并发导出（§8.1 第 25 条，评审第 1 条）：与 queued / running 的导出路径相同、互为上下级时 409
/// （details.export_id）；无关的路径与已完成的导出目录之内的新子目录可以。
#[test]
fn concurrent_exports_into_overlapping_directories_conflict() {
    let h = Harness::new();
    let (_, run) = compiled_run(&h, 2);
    let first = h.app.create_export(run, None, "/exports/p/q").unwrap();
    for path in ["/exports/p/q", "/exports/p", "/exports/p/q/r"] {
        match h.app.create_export(run, None, path) {
            Err(AppError::ConflictWith {
                details: ConflictDetails::Export(id),
                ..
            }) => assert_eq!(id, first, "{path}"),
            other => panic!("{path}: {other:?}"),
        }
    }
    h.app.create_export(run, None, "/exports/pq").unwrap();
    h.run_all();
    assert_eq!(h.state().m3.exports[&first].status, RunStatus::Done);
    h.app
        .create_export(run, None, "/exports/p/q/later")
        .expect("已完成的导出目录之内另建子目录");
}

/// 任务开始执行时再检查目录（§8.1 第 25 条）：期间出现了别的文件时任务失败；失败与取消时删除本次导出的临时文件。
#[test]
fn export_jobs_recheck_the_directory_and_clean_up_temps() {
    let h = Harness::new();
    let (_, run) = compiled_run(&h, 2);
    let export = h.app.create_export(run, None, "/exports/late").unwrap();
    let tag = export.to_string();
    let temp = std::path::PathBuf::from(format!(
        "/exports/late/{}",
        descrit_domain::temp_file_name("a.png", &tag)
    ));
    {
        let mut files = h.exports.0.lock().unwrap();
        files.insert(
            std::path::PathBuf::from("/exports/late/foreign.txt"),
            b"x".to_vec(),
        );
        files.insert(temp.clone(), b"partial".to_vec());
    }
    h.run_all();
    let job = h.state().m3.exports[&export].job.unwrap();
    assert_eq!(h.state().jobs[&job].status, JobStatus::Failed);
    assert_eq!(h.state().m3.exports[&export].status, RunStatus::Failed);
    let files = h.exports.0.lock().unwrap().clone();
    assert!(!files.contains_key(&temp), "失败时删除本次导出的临时文件");
    assert!(files.contains_key(&std::path::PathBuf::from("/exports/late/foreign.txt")));
}

/// 不给出不完整的结果（§8.1 第 24 条）：未清除的资源的文件读不到时导出任务中为失败项（metadata.jsonl 不列出它，
/// 评审第 10 条），zip 流中止；生成途中运行被删除时 zip 中止（评审第 2 条）；已清除的资源照常跳过。
#[test]
fn exports_and_zips_are_never_silently_incomplete() {
    let h = Harness::new();
    let (assets, run) = compiled_run(&h, 3);
    h.edit(|s| {
        s.cas.remove(&assets[1]);
    });
    let export = h
        .app
        .create_export(
            run,
            Some(ExportSpec::Jsonl {
                include_images: true,
            }),
            "/exports/broken",
        )
        .unwrap();
    h.run_all();
    let job = h.state().m3.exports[&export].job.unwrap();
    let j = h.state().jobs[&job].clone();
    assert_eq!((j.status, j.failed), (JobStatus::Done, 1));
    assert_eq!(h.state().m3.exports[&export].exported, 2);
    let meta = h.exports.0.lock().unwrap()
        [&std::path::PathBuf::from("/exports/broken/metadata.jsonl")]
        .clone();
    let meta = String::from_utf8(meta).unwrap();
    assert_eq!(meta.lines().count(), 2, "只列出导出了的产物：{meta}");
    assert!(!meta.contains(assets[1].as_str()));
    // zip：未清除的资源读不到时中止
    let plan = h
        .app
        .prepare_export_zip(run, crate::ZipParams::default())
        .unwrap();
    assert!(
        h.app
            .write_export_zip(&plan, Box::new(std::io::sink()))
            .is_err()
    );
    // 清除之后照常跳过
    h.app.trash_assets(&assets[1..2]).unwrap();
    h.run_all();
    let job = h.app.empty_trash().unwrap();
    let _ = job;
    h.run_all();
    h.app
        .write_export_zip(&plan, Box::new(std::io::sink()))
        .unwrap();
    // 运行被删除：中止
    let build = h
        .state()
        .m3
        .runs
        .iter()
        .find(|r| r.id == run)
        .unwrap()
        .build;
    h.app.delete_build(build).unwrap();
    assert!(matches!(
        h.app.write_export_zip(&plan, Box::new(std::io::sink())),
        Err(AppError::Conflict(_))
    ));
}

/// 修补的基线构建被删除、最近一次的运行所属构建早于它时修补过期（契约 8ceaadc）：开 patch_stale 问题，rebase 或丢弃后
/// 解决。
#[test]
fn patches_whose_base_build_was_deleted_are_stale() {
    use descrit_domain::{IssueKind, IssueStatus};
    let h = Harness::new();
    let assets = seed_verified(&h, 2, &["x"]);
    let (ds, t) = dataset_with_target(&h, &assets);
    let b1 = h.app.create_build(ds, BuildCreate::default()).unwrap();
    h.run_all();
    let b2 = h.app.create_build(ds, BuildCreate::default()).unwrap();
    h.run_all();
    let (r1, r2) = (run_of(&h, b1).id, run_of(&h, b2).id);
    for a in &assets {
        h.app.put_patch(t, a, r2, "patched", None).unwrap();
    }
    let open = |h: &Harness| {
        h.state()
            .issues
            .values()
            .filter(|i| i.kind == IssueKind::PatchStale && i.status == IssueStatus::Open)
            .count()
    };
    assert_eq!(open(&h), 0);
    // 删除基线构建：最近一次的运行变为构建 1（早于基线），指纹相同也过期
    h.app.delete_build(b2).unwrap();
    let s = h.state();
    assert!(assets.iter().all(|a| s.m3.patches[&(t, a.clone())].stale));
    assert_eq!(open(&h), 2);
    // rebase 到现在最近一次的运行：不再过期
    h.app.rebase_patch(t, &assets[0], r1).unwrap();
    assert!(!h.state().m3.patches[&(t, assets[0].clone())].stale);
    // 丢弃
    h.app.delete_patch(t, &assets[1]).unwrap();
    assert_eq!(open(&h), 0, "rebase 与丢弃后问题解决");
}

/// 重试导出任务时再检查（N1）：取消的 E1 之后在它的子目录新建的 E2 进行中时重试 E1 为 409（details.export_id）；目录中
/// 出现了别的文件时重试为 409。
#[test]
fn retrying_an_export_rechecks_overlaps_and_the_directory() {
    let h = Harness::new();
    let (_, run) = compiled_run(&h, 2);
    let e1 = h.app.create_export(run, None, "/exports/x").unwrap();
    let j1 = h.state().m3.exports[&e1].job.unwrap();
    h.app.cancel_job(j1).unwrap();
    let e2 = h.app.create_export(run, None, "/exports/x/sub").unwrap();
    match h.app.retry_job(j1) {
        Err(AppError::ConflictWith {
            details: ConflictDetails::Export(id),
            ..
        }) => assert_eq!(id, e2),
        other => panic!("{other:?}"),
    }
    h.run_all();
    // E2 完成之后，E1 的目录里有了 E2 写的文件：不是 E1 自己的，仍然 409
    assert!(matches!(h.app.retry_job(j1), Err(AppError::Conflict(_))));
    // 只有自己写的文件与临时文件时可以重试
    let e3 = h.app.create_export(run, None, "/exports/y").unwrap();
    let j3 = h.state().m3.exports[&e3].job.unwrap();
    h.app.cancel_job(j3).unwrap();
    h.exports.0.lock().unwrap().insert(
        std::path::PathBuf::from(format!(
            "/exports/y/{}",
            descrit_domain::temp_file_name("a.png", &e3.to_string())
        )),
        b"partial".to_vec(),
    );
    h.app.retry_job(j3).unwrap();
    h.run_all();
    assert_eq!(h.state().m3.exports[&e3].status, RunStatus::Done);
}

/// jsonl 导出中失败的项重试成功后 metadata.jsonl 重写（N2）；任务完成时也删除临时文件（N3）。
#[test]
fn retried_jsonl_exports_rewrite_the_metadata() {
    let h = Harness::new();
    let (assets, run) = compiled_run(&h, 3);
    let saved = h.state().cas[&assets[1]].clone();
    h.edit(|s| {
        s.cas.remove(&assets[1]);
    });
    let export = h
        .app
        .create_export(
            run,
            Some(ExportSpec::Jsonl {
                include_images: true,
            }),
            "/exports/j",
        )
        .unwrap();
    let job = h.state().m3.exports[&export].job.unwrap();
    let temp = std::path::PathBuf::from(format!(
        "/exports/j/{}",
        descrit_domain::temp_file_name("left.png", &export.to_string())
    ));
    h.exports
        .0
        .lock()
        .unwrap()
        .insert(temp.clone(), b"partial".to_vec());
    h.run_all();
    assert_eq!(h.state().jobs[&job].failed, 1);
    assert!(
        !h.exports.0.lock().unwrap().contains_key(&temp),
        "完成（有失败项）时也删除临时文件"
    );
    let meta = |h: &Harness| {
        String::from_utf8(
            h.exports.0.lock().unwrap()[&std::path::PathBuf::from("/exports/j/metadata.jsonl")]
                .clone(),
        )
        .unwrap()
    };
    assert_eq!(meta(&h).lines().count(), 2);
    h.edit(|s| {
        s.cas.insert(assets[1].clone(), saved.clone());
    });
    h.app.retry_job(job).unwrap();
    h.run_all();
    let j = h.state().jobs[&job].clone();
    assert_eq!((j.status, j.failed), (JobStatus::Done, 0));
    assert_eq!(
        meta(&h).lines().count(),
        3,
        "重试成功的项也列在 metadata.jsonl 中"
    );
    assert_eq!(h.state().m3.exports[&export].exported, 3);
}

/// 重启后回到 queued 的导出在 queued 时被取消：删除之前写到一半的临时文件（N3）。
#[test]
fn cancelling_a_recovered_export_removes_its_temps() {
    let h = Harness::new();
    let (_, run) = compiled_run(&h, 150);
    let export = h.app.create_export(run, None, "/exports/r").unwrap();
    let job = h.state().m3.exports[&export].job.unwrap();
    h.app.claim_next_job(CPU).unwrap();
    h.app.run_job_step(job).unwrap();
    h.app.run_job_step(job).unwrap();
    let temp = std::path::PathBuf::from(format!(
        "/exports/r/{}",
        descrit_domain::temp_file_name("half.png", &export.to_string())
    ));
    h.exports
        .0
        .lock()
        .unwrap()
        .insert(temp.clone(), b"partial".to_vec());
    assert_eq!(h.app.recover_jobs().unwrap(), 1);
    h.app.cancel_job(job).unwrap();
    assert_eq!(h.state().jobs[&job].status, JobStatus::Cancelled);
    assert!(!h.exports.0.lock().unwrap().contains_key(&temp));
}

/// 准入未通过的产物的指纹不含词条事实（联调后的修复，§10）：词条的分类改变后，被跳过的草稿的指纹不变、命中缓存；
/// 通过准入的资源的指纹随之改变。
#[test]
fn admission_skipped_fingerprints_ignore_term_facts() {
    let h = Harness::new();
    let assets = seed_verified(&h, 2, &["x"]);
    h.edit(|s| s.baselines.get_mut(&assets[1]).unwrap().review_state = ReviewState::Draft);
    // 配置有分类规则（删除 meta）：分类在指纹的事实中
    let (ds, _) = dataset_with_target(&h, &assets);
    let fingerprints = |build| {
        let run = run_of(&h, build);
        let s = h.state();
        let entries = &s.m3.snapshots[&run.snapshot].1;
        let fp = |a: &AssetId| {
            let seq = entries.iter().find(|e| &e.asset_id == a).unwrap().seq;
            let o = &s.m3.outputs[&(run.id, seq)];
            (o.fingerprint.clone(), o.status, o.cache_hit)
        };
        (fp(&assets[0]), fp(&assets[1]))
    };
    let b1 = h.app.create_build(ds, BuildCreate::default()).unwrap();
    h.run_all();
    let (ok1, skipped1) = fingerprints(b1);
    assert_eq!(skipped1.1, OutputStatus::Skipped);
    let x = h.term_id("x").unwrap();
    h.app
        .patch_term(
            x,
            TermPatch {
                category: Some(TermCategory::Meta),
                ..Default::default()
            },
        )
        .unwrap();
    let b2 = h.app.create_build(ds, BuildCreate::default()).unwrap();
    h.run_all();
    let (ok2, skipped2) = fingerprints(b2);
    assert_ne!(ok2.0, ok1.0, "通过准入的资源读分类");
    assert_eq!(skipped2.0, skipped1.0, "被跳过的资源不读词条事实");
    assert!(skipped2.2, "命中缓存");
}
