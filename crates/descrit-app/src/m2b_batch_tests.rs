//! M2b 用例测试（端口的内存实现、假模型）：抽检批次。真实 SQLite 上的同类场景在 descrit-server 的
//! `contract_batches` 中。内存端口在每次提交时核对批次的不变量（open_batch 指向 open 批次等），计数按与 SQLite
//! 触发器相同的定义计算。

use std::collections::BTreeSet;

use descrit_domain::{
    AssetId, AssetStatus, BaselineContent, BaselineDocument, BatchId, BatchStatus, BatchVerdict,
    IssueKind, IssueStatus, IssueSubject, JobResult, JobStatus, MAX_BATCH_MEMBERS, Promotion,
    ResolvedBy, ResourceClass, ReviewState, RevisionAction, sample_order,
};

use crate::testing::{self, Harness, MemBaseline, TEST_MODEL};
use crate::{
    AnnotateRequest, AppError, AutofillPatch, BaselineCommitRequest, BatchCreate,
    BatchMemberRecord, CommitResult, Event, ReviewBatchRecord, RunRequest, Step,
};

const CPU: &[ResourceClass] = &[ResourceClass::Cpu];

#[test]
fn batch_port_conformance_on_memory() {
    testing::batch_port_conformance(testing::mem_store().as_ref());
}

// ---------- 辅助 ----------

/// 新资源经标注任务自动填充为（未保护的）草稿。`threshold` 不同时内容不同。
pub(crate) fn drafts(h: &Harness, from: u8, n: u8) -> Vec<AssetId> {
    let ids: Vec<AssetId> = (from..from + n).map(|i| h.seed_asset(i)).collect();
    annotate(h, &ids, 0.35);
    for id in &ids {
        assert_eq!(h.state().baselines[id].review_state, ReviewState::Draft);
    }
    ids
}

pub(crate) fn annotate(h: &Harness, ids: &[AssetId], threshold: f64) {
    h.app
        .annotate(AnnotateRequest {
            assets: ids.to_vec(),
            runs: vec![
                RunRequest {
                    provider: descrit_domain::PROVIDER_WD14.into(),
                    model_id: TEST_MODEL.into(),
                    kinds: None,
                    general_threshold: Some(threshold),
                    character_threshold: None,
                }
                .into(),
            ],
        })
        .unwrap();
    h.run_all();
}

pub(crate) fn create(h: &Harness, ids: &[AssetId], rate: f64, threshold: f64) -> BatchId {
    create_with(h, ids, rate, threshold, None)
}

fn create_with(
    h: &Harness,
    ids: &[AssetId],
    rate: f64,
    threshold: f64,
    defect_threshold: Option<f64>,
) -> BatchId {
    h.app
        .create_review_batch(
            BatchCreate {
                title: "第一批".into(),
                sample_rate: rate,
                pass_threshold: threshold,
                defect_threshold,
                sample_seed: Some("seed".into()),
            },
            ids,
        )
        .unwrap()
}

pub(crate) fn record(h: &Harness, id: BatchId) -> ReviewBatchRecord {
    let mut tx = h.app.ports.store.begin().unwrap();
    tx.review_batch(id).unwrap().unwrap()
}

pub(crate) fn member(h: &Harness, id: BatchId, asset: &AssetId) -> BatchMemberRecord {
    h.state().batch_members[&(id, asset.clone())].clone()
}

/// 批次的成员，抽中的在前。
pub(crate) fn split(h: &Harness, id: BatchId) -> (Vec<AssetId>, Vec<AssetId>) {
    let s = h.state();
    let (sampled, rest): (Vec<_>, Vec<_>) = s
        .batch_members
        .values()
        .filter(|m| m.batch == id)
        .partition(|m| m.sampled);
    (
        sampled.into_iter().map(|m| m.asset.clone()).collect(),
        rest.into_iter().map(|m| m.asset.clone()).collect(),
    )
}

/// 资源作为成员所在的 open 批次（由成员行与批次状态得出，经端口读取）。
pub(crate) fn open_batch(h: &Harness, a: &AssetId) -> Option<BatchId> {
    let mut tx = h.app.ports.store.begin().unwrap();
    tx.baseline(a).unwrap().unwrap().open_batch
}

pub(crate) fn baseline(h: &Harness, a: &AssetId) -> MemBaseline {
    h.state().baselines[a].clone()
}

/// 资源当前基准的完整内容。
pub(crate) fn content_of(h: &Harness, a: &AssetId) -> BaselineContent {
    let s = h.state();
    let doc: BaselineDocument =
        serde_json::from_str(&s.blobs[&s.baselines[a].content_hash]).unwrap();
    doc.content()
}

pub(crate) fn commit(
    h: &Harness,
    a: &AssetId,
    req: impl FnOnce(u64) -> BaselineCommitRequest,
) -> CommitResult {
    let rev = baseline(h, a).revision;
    h.app.commit_baseline(a, req(rev)).unwrap()
}

pub(crate) fn verify(h: &Harness, a: &AssetId, content: &BaselineContent) -> CommitResult {
    commit(h, a, |rev| BaselineCommitRequest::Verify {
        expected_revision: rev,
        content: content.clone(),
        reject: vec![],
        accept: vec![],
    })
}

/// 只确认、不修改内容。
pub(crate) fn confirm(h: &Harness, a: &AssetId) -> CommitResult {
    verify(h, a, &content_of(h, a))
}

pub(crate) fn save_draft(h: &Harness, a: &AssetId, content: &BaselineContent) -> CommitResult {
    commit(h, a, |rev| BaselineCommitRequest::SaveDraft {
        expected_revision: rev,
        content: content.clone(),
        reject: vec![],
        accept: vec![],
    })
}

/// 当前内容加一个词条。
pub(crate) fn with_extra(h: &Harness, a: &AssetId, extra: &str) -> BaselineContent {
    let mut c = content_of(h, a);
    c.tags.push(extra.to_string());
    c
}

pub(crate) fn revisions(
    h: &Harness,
    a: &AssetId,
) -> Vec<(RevisionAction, String, ReviewState, bool)> {
    h.state()
        .revisions
        .range((a.clone(), 0)..=(a.clone(), u64::MAX))
        .map(|(_, r)| (r.action, r.actor.clone(), r.review_state, r.protected))
        .collect()
}

pub(crate) fn batch_events(h: &Harness) -> Vec<BTreeSet<BatchId>> {
    h.events()
        .into_iter()
        .filter_map(|e| match e {
            Event::ReviewBatchesChanged(ids) => Some(ids.into_iter().collect()),
            _ => None,
        })
        .collect()
}

fn issues(h: &Harness, kind: IssueKind, batch: BatchId) -> Vec<(IssueStatus, Option<ResolvedBy>)> {
    let mut v: Vec<_> = h
        .state()
        .issues
        .into_values()
        .filter(|i| i.kind == kind && i.subject == IssueSubject::Batch(batch))
        .collect();
    v.sort_by_key(|i| (i.created_at, i.id));
    v.into_iter().map(|i| (i.status, i.resolved_by)).collect()
}

pub(crate) fn run_job(h: &Harness, id: BatchId) -> JobResult {
    let job = record(h, id).job_id.expect("job");
    h.run_all();
    let state = h.state();
    let job = &state.jobs[&job];
    assert_eq!(job.status, JobStatus::Done);
    assert_eq!(
        job.subject.as_deref(),
        Some("第一批"),
        "Job.subject 为批次标题"
    );
    job.result().unwrap()
}

// ---------- 入批与抽样 ----------

/// 入批条件与三类跳过、确定性抽样（名次与 domain 的 sample_order 一致）、入批时的修订 / 哈希 / protected、
/// 同一资源同时至多在一个 open 批次中、没有可以入批的资源 409、超过 10 万个 400。
#[test]
fn creation_eligibility_sampling_and_one_open_batch() {
    let h = Harness::new();
    let d = drafts(&h, 1, 6);
    // 一个人工保存的（protected）草稿、一个 verified、一个 empty、一个在回收站的草稿
    save_draft(&h, &d[5], &with_extra(&h, &d[5], "kept"));
    let v = drafts(&h, 20, 1).remove(0);
    confirm(&h, &v);
    let empty = h.seed_asset(30);
    let trashed = drafts(&h, 31, 1).remove(0);
    h.app.trash_assets(std::slice::from_ref(&trashed)).unwrap();
    h.clear_events();

    let mut selection = d.clone();
    selection.extend([v.clone(), empty.clone(), trashed.clone()]);
    let id = create(&h, &selection, 0.5, 0.9);
    assert_eq!(batch_events(&h), [BTreeSet::from([id])]);
    let r = record(&h, id);
    assert_eq!(r.status, BatchStatus::Open);
    assert_eq!(
        (r.counts.members, r.counts.sampled, r.counts.pending),
        (6, 3, 3)
    );
    assert_eq!(r.defect_threshold, 0.1, "省略时为 1 − pass_threshold");
    // 名次：sha256(seed ‖ asset_id) 升序
    let order = sample_order("seed", &d);
    for (rank, &i) in order.iter().enumerate() {
        let m = member(&h, id, &d[i]);
        assert_eq!(m.sample_rank, rank as u64);
        assert_eq!(m.sampled, rank < 3);
        assert_eq!(
            m.verdict,
            (rank < 3).then_some(BatchVerdict::Pending),
            "抽中的成员结论为 pending"
        );
        let b = baseline(&h, &d[i]);
        assert_eq!(
            (m.entry_revision, &m.entry_hash, m.entry_protected),
            (b.revision, &b.content_hash, b.protected)
        );
        assert_eq!(open_batch(&h, &d[i]), Some(id));
    }
    assert!(member(&h, id, &d[5]).entry_protected);
    for skipped in [&v, &empty, &trashed] {
        assert!(!h.state().batch_members.contains_key(&(id, skipped.clone())));
        assert_eq!(open_batch(&h, skipped), None);
    }

    // 已在 open 批次中的资源跳过；没有可以入批的资源时 409
    let more = drafts(&h, 40, 1).remove(0);
    let second = create(&h, &[d[0].clone(), more.clone()], 1.0, 0.9);
    assert_eq!(record(&h, second).counts.members, 1);
    assert_eq!(open_batch(&h, &d[0]), Some(id), "仍在第一个批次中");
    let none = h.app.create_review_batch(
        BatchCreate {
            title: "x".into(),
            sample_rate: 0.1,
            pass_threshold: 0.9,
            defect_threshold: None,
            sample_seed: None,
        },
        &[v.clone(), empty.clone(), d[1].clone()],
    );
    assert!(matches!(none, Err(AppError::Conflict(_))), "{none:?}");
    // 参数不合法：400（details.path）
    let bad = h.app.create_review_batch(
        BatchCreate {
            title: " ".into(),
            sample_rate: 0.1,
            pass_threshold: 0.9,
            defect_threshold: None,
            sample_seed: None,
        },
        std::slice::from_ref(&more),
    );
    assert!(matches!(bad, Err(AppError::InvalidAt { path, .. }) if path == "title"));
    // 省略种子时生成 16 位十六进制
    let third = drafts(&h, 41, 1);
    let generated = h
        .app
        .create_review_batch(
            BatchCreate {
                title: "auto".into(),
                sample_rate: 0.1,
                pass_threshold: 0.9,
                defect_threshold: Some(0.3),
                sample_seed: None,
            },
            &third,
        )
        .unwrap();
    let r = record(&h, generated);
    assert_eq!(r.sample_seed.len(), 16);
    assert!(r.sample_seed.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(
        (r.defect_threshold, r.counts.sampled),
        (0.3, 1),
        "至少抽中 1 个"
    );
}

/// 超过 10 万个可以入批的资源：400，不写入任何东西。
#[test]
fn more_than_100k_members_is_rejected() {
    let h = Harness::new();
    let template = drafts(&h, 1, 1).remove(0);
    let b = baseline(&h, &template);
    let mut ids = Vec::with_capacity(MAX_BATCH_MEMBERS + 1);
    h.edit(|s| {
        let (asset, _) = s.assets[&template].clone();
        for i in 0..MAX_BATCH_MEMBERS as u64 {
            let mut digest = [0xee; 32];
            digest[..8].copy_from_slice(&i.to_be_bytes());
            let id = AssetId::from_digest(&digest);
            s.assets.insert(
                id.clone(),
                (
                    descrit_domain::Asset {
                        id: id.clone(),
                        ..asset.clone()
                    },
                    AssetStatus::Active,
                ),
            );
            s.baselines.insert(id.clone(), b.clone());
            ids.push(id);
        }
    });
    ids.push(template);
    let r = h.app.create_review_batch(
        BatchCreate {
            title: "big".into(),
            sample_rate: 0.01,
            pass_threshold: 0.9,
            defect_threshold: None,
            sample_seed: None,
        },
        &ids,
    );
    assert!(matches!(r, Err(AppError::Invalid(_))), "{r:?}");
    assert!(h.state().batches.is_empty());
    // 正好 10 万个可以
    ids.pop();
    let id = create(&h, &ids, 0.01, 0.9);
    assert_eq!(record(&h, id).counts.members, MAX_BATCH_MEMBERS as u64);
}

// ---------- 结论 ----------

/// 结论按动作记录：verify / revert / clear 记录（内容与入批修订相同为 pass，否则 fixed），save_draft 不记录；
/// 内容为空的 verify（结果为 empty，甚至没有产生新修订）同样记录，且为 fixed。只记录一次；未抽中的成员不记录。
#[test]
fn verdicts_are_recorded_by_action() {
    let h = Harness::new();
    let d = drafts(&h, 1, 8);
    let id = create(&h, &d[..7], 1.0, 0.5);
    let (verify_same, verify_edit, verify_empty, revert_entry, revert_other, clear, drafted) =
        (&d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6]);
    let entry = content_of(&h, verify_same);
    h.clear_events();

    let r = verify(&h, verify_same, &entry);
    assert_eq!(r.batch_verdict, Some(BatchVerdict::Pass));
    assert_eq!(
        member(&h, id, verify_same).verdict_revision,
        Some(r.revision)
    );
    assert_eq!(batch_events(&h), [BTreeSet::from([id])]);
    let r = verify(&h, verify_edit, &with_extra(&h, verify_edit, "fix"));
    assert_eq!(r.batch_verdict, Some(BatchVerdict::Fixed));
    // 内容为空的 verify：结果为 empty，内容与入批修订不同 → fixed
    let r = verify(&h, verify_empty, &BaselineContent::default());
    assert_eq!(baseline(&h, verify_empty).review_state, ReviewState::Empty);
    assert_eq!(r.batch_verdict, Some(BatchVerdict::Fixed));
    // revert：先存草稿（不记录），再回退到入批修订（pass）或另一个修订（fixed）
    let entry_rev = member(&h, id, revert_entry).entry_revision;
    assert_eq!(
        save_draft(&h, revert_entry, &with_extra(&h, revert_entry, "x")).batch_verdict,
        None
    );
    let r = commit(&h, revert_entry, |rev| BaselineCommitRequest::Revert {
        expected_revision: rev,
        to_revision: entry_rev,
    });
    assert_eq!(r.batch_verdict, Some(BatchVerdict::Pass));
    save_draft(&h, revert_other, &with_extra(&h, revert_other, "y"));
    let other_rev = baseline(&h, revert_other).revision;
    save_draft(&h, revert_other, &with_extra(&h, revert_other, "z"));
    let r = commit(&h, revert_other, |rev| BaselineCommitRequest::Revert {
        expected_revision: rev,
        to_revision: other_rev,
    });
    assert_eq!(r.batch_verdict, Some(BatchVerdict::Fixed));
    let r = commit(&h, clear, |rev| BaselineCommitRequest::Clear {
        expected_revision: rev,
    });
    assert_eq!(r.batch_verdict, Some(BatchVerdict::Fixed));
    // save_draft 不记录；之后清空内容再确认（没有产生新修订）仍按动作记录 fixed
    assert_eq!(
        save_draft(&h, drafted, &BaselineContent::default()).batch_verdict,
        None
    );
    assert_eq!(member(&h, id, drafted).verdict, Some(BatchVerdict::Pending));
    let before = baseline(&h, drafted).revision;
    let r = verify(&h, drafted, &BaselineContent::default());
    assert!(!r.changed, "已是 empty：没有新修订");
    assert_eq!(r.batch_verdict, Some(BatchVerdict::Fixed));
    assert_eq!(member(&h, id, drafted).verdict_revision, Some(before));

    // 只记录一次
    let r = verify(&h, verify_same, &with_extra(&h, verify_same, "later"));
    assert_eq!(r.batch_verdict, None);
    assert_eq!(
        member(&h, id, verify_same).verdict,
        Some(BatchVerdict::Pass)
    );
    let c = record(&h, id).counts;
    assert_eq!((c.pending, c.pass, c.fixed), (0, 2, 5));
    // 不是成员的资源
    assert_eq!(confirm(&h, &d[7]).batch_verdict, None);

    // 未抽中的成员被人工确认：只是普通的 verified，入批修订不再相等
    let h = Harness::new();
    let d = drafts(&h, 1, 3);
    let id = create(&h, &d, 0.01, 0.5);
    let (_, unsampled) = split(&h, id);
    let r = confirm(&h, &unsampled[0]);
    assert_eq!(r.batch_verdict, None);
    assert_eq!(member(&h, id, &unsampled[0]).verdict, None);
}

// ---------- 可否决定与决定 ----------

/// decidable：S = 抽中数 − excluded ≥ 1 且（没有 pending，或全部通过也达不到阈值）；excluded 随回收站变化；
/// 提前判定失败时开 batch_failed（快照为决定时的合格率），仍为 pending 的成员保持原样；决定后名额释放。
#[test]
fn decidable_early_failure_and_excluded() {
    let h = Harness::new();
    let d = drafts(&h, 1, 10);
    let id = create(&h, &d, 1.0, 0.8);
    let fix = |a: &AssetId| {
        verify(&h, a, &with_extra(&h, a, "fixed"));
    };
    let decidable = |h: &Harness| {
        let r = record(h, id);
        descrit_domain::decision(r.status, &r.counts.verdicts(), r.pass_threshold)
    };
    assert_eq!(decidable(&h), None, "没有结论");
    assert!(matches!(
        h.app.decide_review_batch(id),
        Err(AppError::Conflict(_))
    ));
    fix(&d[0]);
    fix(&d[1]);
    assert_eq!(decidable(&h), None, "(0 + 8) / 10 = 0.8，不小于阈值");
    // 一个抽中、pending 的成员进回收站：excluded，S = 9，(0 + 7) / 9 < 0.8 → 可以提前判定失败
    h.clear_events();
    h.app.trash_assets(std::slice::from_ref(&d[9])).unwrap();
    assert_eq!(batch_events(&h), [BTreeSet::from([id])], "excluded 变化");
    assert_eq!(record(&h, id).counts.excluded, 1);
    assert_eq!(decidable(&h), Some(descrit_domain::BatchOutcome::Failed));
    h.clear_events();
    h.app.restore_assets(std::slice::from_ref(&d[9])).unwrap();
    assert_eq!(batch_events(&h), [BTreeSet::from([id])]);
    assert_eq!(decidable(&h), None);
    // 不是成员的资源进出回收站不推送批次事件
    let other = drafts(&h, 30, 1);
    h.clear_events();
    h.app.trash_assets(&other).unwrap();
    assert!(batch_events(&h).is_empty());
    // 第三个 fixed：(0 + 7) / 10 < 0.8 → failed
    fix(&d[2]);
    for a in &d[3..6] {
        confirm(&h, a);
    }
    h.clear_events();
    h.app.decide_review_batch(id).unwrap();
    let r = record(&h, id);
    assert_eq!(r.status, BatchStatus::Failed);
    assert!(r.decided_at.is_some() && r.job_id.is_none());
    assert!(h.events().contains(&Event::IssuesChanged));
    assert_eq!(batch_events(&h), [BTreeSet::from([id])]);
    let s = h.state();
    let issue = s
        .issues
        .values()
        .find(|i| i.kind == IssueKind::BatchFailed)
        .unwrap();
    assert_eq!(issue.subject, IssueSubject::Batch(id));
    assert_eq!(issue.status, IssueStatus::Open);
    let snapshot: serde_json::Value =
        serde_json::from_str(issue.ref_json.as_deref().unwrap()).unwrap();
    assert_eq!(snapshot, serde_json::json!({"pass_rate": 0.3}), "3 / 10");
    assert_eq!(
        member(&h, id, &d[8]).verdict,
        Some(BatchVerdict::Pending),
        "保持原样"
    );
    for a in &d {
        assert_eq!(open_batch(&h, a), None, "决定后不再占用名额");
    }
    assert!(matches!(
        h.app.decide_review_batch(id),
        Err(AppError::Conflict(_))
    ));
    // 决定之后不再记录结论
    assert_eq!(confirm(&h, &d[8]).batch_verdict, None);
    // 决定之后成员进出回收站：计数列照常维护，展示的 excluded 与合格率冻结为决定时的值，不再推送批次事件
    h.clear_events();
    h.app.trash_assets(std::slice::from_ref(&d[7])).unwrap();
    let r = record(&h, id);
    assert_eq!((r.counts.excluded, r.decided_excluded), (1, Some(0)));
    assert_eq!(r.shown_verdicts().excluded, 0);
    assert_eq!(r.shown_verdicts().pass_rate(), Some(0.3));
    assert!(batch_events(&h).is_empty());
    // 名额释放后可以加入新的批次
    let again = create(&h, &d[6..7], 1.0, 0.8);
    assert_eq!(open_batch(&h, &d[6]), Some(again));
}

/// 决定时冻结（契约 `decideReviewBatch`）：verdicts、excluded 与 pass_rate 为决定时的值，之后成员进出回收站不再
/// 改变它们（也不再推送批次事件）；promotion、still_sampled 与 defects 照常变化。
#[test]
fn decided_batches_freeze_verdicts_excluded_and_pass_rate() {
    let h = Harness::new();
    let d = drafts(&h, 1, 10);
    let id = create(&h, &d, 0.3, 0.5);
    let (sampled, unsampled) = split(&h, id);
    assert_eq!(sampled.len(), 3);
    confirm(&h, &sampled[0]);
    confirm(&h, &sampled[1]);
    // 第三个抽中的成员进回收站：excluded = 1，S = 2，2 / 2 ≥ 0.5 → 通过
    h.app
        .trash_assets(std::slice::from_ref(&sampled[2]))
        .unwrap();
    h.app.decide_review_batch(id).unwrap();
    let frozen = record(&h, id).shown_verdicts();
    assert_eq!(
        (frozen.pending, frozen.pass, frozen.fixed, frozen.excluded),
        (1, 2, 0, 1)
    );
    assert_eq!(frozen.pass_rate(), Some(1.0));
    // 恢复之后：计数列的 excluded 为 0，展示的仍是决定时的 1（按当前计数的合格率会是 2 / 3）
    h.clear_events();
    h.app
        .restore_assets(std::slice::from_ref(&sampled[2]))
        .unwrap();
    assert!(batch_events(&h).is_empty(), "展示的计数没有变化");
    let r = record(&h, id);
    assert_eq!(r.counts.excluded, 0);
    assert_eq!(r.shown_verdicts(), frozen);
    assert_eq!(
        confirm(&h, &sampled[2]).batch_verdict,
        None,
        "决定之后不再记录结论"
    );
    assert_eq!(record(&h, id).shown_verdicts(), frozen);
    // 升级、事后缺陷与 still_sampled 照常变化
    run_job(&h, id);
    let n = unsampled.len() as u64;
    let c = record(&h, id).counts;
    assert_eq!((c.promoted, c.still_sampled, c.defects), (n, n, 0));
    h.clear_events();
    verify(&h, &unsampled[0], &with_extra(&h, &unsampled[0], "defect"));
    let r = record(&h, id);
    assert_eq!(
        (r.counts.promoted, r.counts.still_sampled, r.counts.defects),
        (n, n - 1, 1)
    );
    assert_eq!(batch_events(&h), [BTreeSet::from([id])]);
    h.app
        .trash_assets(std::slice::from_ref(&sampled[1]))
        .unwrap();
    assert_eq!(record(&h, id).shown_verdicts(), frozen);
}

/// 取消：open → cancelled，已记录的结论与 verified 不变，名额释放；不是 open 时 409。
#[test]
fn cancel_keeps_verdicts_and_releases_members() {
    let h = Harness::new();
    let d = drafts(&h, 1, 3);
    let id = create(&h, &d, 1.0, 0.9);
    confirm(&h, &d[0]);
    h.clear_events();
    h.app.cancel_review_batch(id).unwrap();
    let r = record(&h, id);
    assert_eq!(r.status, BatchStatus::Cancelled);
    assert!(r.closed_at.is_some());
    assert_eq!(batch_events(&h), [BTreeSet::from([id])]);
    assert_eq!(member(&h, id, &d[0]).verdict, Some(BatchVerdict::Pass));
    assert_eq!(baseline(&h, &d[0]).review_state, ReviewState::Verified);
    assert!(d.iter().all(|a| open_batch(&h, a).is_none()));
    for r in [
        h.app.cancel_review_batch(id),
        h.app.decide_review_batch(id),
        h.app.revoke_review_batch(id),
    ] {
        assert!(matches!(r, Err(AppError::Conflict(_))), "{r:?}");
    }
    assert!(matches!(
        h.app.cancel_review_batch(BatchId(ulid::Ulid(999))),
        Err(AppError::NotFound(_))
    ));
}

// ---------- 升级 ----------

/// 通过：创建 review_promote 任务；有资格的未抽中成员升为 sampled（修订 + 1、内容不变、batch_pass、
/// `batch:<id>`、protected = 0、review_batch_id）。修订变化（人工保存）、状态变化（已确认）、回收站与被自动填充
/// 覆盖的成员跳过。升级后有待审提议的资源开 pending_proposals 问题。
#[test]
fn promotion_eligibility_and_batch_pass_revisions() {
    let h = Harness::new();
    // rating 进入提议（待审），用于检查 pending_proposals 问题
    h.app
        .patch_settings(AutofillPatch {
            rating: Some(None),
            ..Default::default()
        })
        .unwrap();
    let d = drafts(&h, 1, 9);
    save_draft(&h, &d[8], &with_extra(&h, &d[8], "manual")); // 入批时为 protected 的草稿
    let id = create(&h, &d, 0.1, 0.5);
    let (sampled, unsampled) = split(&h, id);
    assert_eq!(sampled.len(), 1);
    confirm(&h, &sampled[0]);
    let [edited, confirmed, trashed, overwritten, ..] = &unsampled[..] else {
        panic!("{unsampled:?}");
    };
    save_draft(&h, edited, &with_extra(&h, edited, "edited")); // 修订变化
    confirm(&h, confirmed); // 状态变化
    h.app.trash_assets(std::slice::from_ref(trashed)).unwrap();
    annotate(&h, std::slice::from_ref(overwritten), 0.8); // 自动填充覆盖未保护的草稿（long_hair 低于 0.8）
    assert_ne!(
        baseline(&h, overwritten).revision,
        member(&h, id, overwritten).entry_revision
    );
    let eligible: Vec<AssetId> = unsampled[4..].to_vec();
    let before: Vec<MemBaseline> = eligible.iter().map(|a| baseline(&h, a)).collect();
    let wakes = h.wakes();
    h.clear_events();

    h.app.decide_review_batch(id).unwrap();
    let r = record(&h, id);
    assert_eq!(r.status, BatchStatus::Passed);
    let job = r.job_id.unwrap();
    assert!(h.events().contains(&Event::JobUpdated(job)));
    assert_eq!(h.wakes(), wakes + 1);
    assert!(
        matches!(h.app.revoke_review_batch(id), Err(AppError::Conflict(_))),
        "升级任务仍在排队"
    );
    let result = run_job(&h, id);
    assert_eq!(
        result,
        JobResult::ReviewPromote {
            changed: eligible.len() as u64,
            skipped: 4
        }
    );
    let batch = id.to_string();
    for (a, b) in eligible.iter().zip(&before) {
        let now = baseline(&h, a);
        assert_eq!(now.revision, b.revision + 1);
        assert_eq!(now.content_hash, b.content_hash, "内容不变");
        assert_eq!(
            (now.review_state, now.protected, now.review_batch),
            (ReviewState::Sampled, false, Some(id))
        );
        assert_eq!(
            revisions(&h, a).last().unwrap(),
            &(
                RevisionAction::BatchPass,
                format!("batch:{batch}"),
                ReviewState::Sampled,
                false
            )
        );
        assert_eq!(member(&h, id, a).promotion, Some(Promotion::Promoted));
        // 草稿有待审的 rating 提议：升为 sampled 后开 pending_proposals 问题
        assert!(h.state().issues.values().any(|i| {
            i.kind == IssueKind::PendingProposals
                && i.subject == IssueSubject::Asset(a.clone())
                && i.status == IssueStatus::Open
        }));
    }
    for a in [edited, confirmed, trashed, overwritten] {
        assert_eq!(member(&h, id, a).promotion, Some(Promotion::Skipped));
    }
    assert_eq!(
        member(&h, id, &sampled[0]).promotion,
        None,
        "抽中的成员不升级"
    );
    let c = record(&h, id).counts;
    assert_eq!(
        (c.promoted, c.skipped, c.still_sampled, c.revoked),
        (eligible.len() as u64, 4, eligible.len() as u64, 0)
    );
}

/// 升级资格的「不是其它 open 批次的成员」（契约 `decideReviewBatch`，升级任务处理到该成员时判断）：决定之后名额
/// 释放，未抽中的成员在升级任务运行之前加入新的 open 批次，升级时跳过（promotion.skipped、结果的 skipped），
/// 保持 draft；它在新批次中的抽检照常进行。
#[test]
fn promotion_skips_members_of_another_open_batch() {
    let h = Harness::new();
    let d = drafts(&h, 1, 6);
    let id = create(&h, &d, 0.1, 0.5);
    let (sampled, unsampled) = split(&h, id);
    confirm(&h, &sampled[0]);
    h.app.decide_review_batch(id).unwrap();
    // 任务还没有运行：一个未抽中的成员加入新的 open 批次
    let joined = unsampled[0].clone();
    let other = create(&h, std::slice::from_ref(&joined), 1.0, 0.5);
    assert_eq!(open_batch(&h, &joined), Some(other));
    let result = run_job(&h, id);
    let n = unsampled.len() as u64;
    assert_eq!(
        result,
        JobResult::ReviewPromote {
            changed: n - 1,
            skipped: 1
        }
    );
    assert_eq!(member(&h, id, &joined).promotion, Some(Promotion::Skipped));
    let b = baseline(&h, &joined);
    assert_eq!((b.review_state, b.review_batch), (ReviewState::Draft, None));
    let c = record(&h, id).counts;
    assert_eq!((c.promoted, c.skipped, c.still_sampled), (n - 1, 1, n - 1));
    for a in &unsampled[1..] {
        assert_eq!(baseline(&h, a).review_state, ReviewState::Sampled);
    }
    // 新批次中照常记录结论
    assert_eq!(confirm(&h, &joined).batch_verdict, Some(BatchVerdict::Pass));
}

/// 撤销：只对 passed，状态立即变为 revoked；任务把仍因本批次处于 sampled 的成员回到 draft，protected 恢复为
/// 入批时的值，修订 + 1、batch_revoke；之后被确认过的成员跳过；pending_proposals 问题随之解决。
#[test]
fn revoke_restores_entry_protection() {
    let h = Harness::new();
    h.app
        .patch_settings(AutofillPatch {
            rating: Some(None),
            ..Default::default()
        })
        .unwrap();
    let d = drafts(&h, 1, 6);
    for a in &d[..3] {
        save_draft(&h, a, &with_extra(&h, a, "p")); // protected 的草稿
    }
    let id = create(&h, &d, 0.1, 0.5);
    let (sampled, unsampled) = split(&h, id);
    confirm(&h, &sampled[0]);
    h.app.decide_review_batch(id).unwrap();
    run_job(&h, id);
    let promoted: Vec<AssetId> = unsampled.clone();
    assert!(promoted.iter().all(|a| !baseline(&h, a).protected));
    // 一个升级后被确认（只确认不修改，不算缺陷）的成员：撤销时跳过
    let confirmed = &promoted[0];
    confirm(&h, confirmed);
    assert_eq!(record(&h, id).counts.defects, 0);
    h.clear_events();

    h.app.revoke_review_batch(id).unwrap();
    let r = record(&h, id);
    assert_eq!(r.status, BatchStatus::Revoked, "状态立即变为 revoked");
    assert!(r.closed_at.is_some());
    assert_eq!(batch_events(&h), [BTreeSet::from([id])]);
    assert!(matches!(
        h.app.revoke_review_batch(id),
        Err(AppError::Conflict(_))
    ));
    let result = run_job(&h, id);
    assert_eq!(
        result,
        JobResult::ReviewRevoke {
            changed: promoted.len() as u64 - 1,
            skipped: 1
        }
    );
    for a in &promoted[1..] {
        let b = baseline(&h, a);
        let m = member(&h, id, a);
        assert_eq!(
            (b.review_state, b.protected, b.review_batch),
            (ReviewState::Draft, m.entry_protected, None),
            "protected 恢复为入批时的值"
        );
        assert_eq!(m.promotion, Some(Promotion::Revoked));
        let revs = revisions(&h, a);
        assert_eq!(
            revs[revs.len() - 2..]
                .iter()
                .map(|r| r.0)
                .collect::<Vec<_>>(),
            [RevisionAction::BatchPass, RevisionAction::BatchRevoke]
        );
        assert_eq!(revs.last().unwrap().1, format!("batch:{id}"));
        // 回到 draft：pending_proposals 的条件不再成立
        assert!(!h.state().issues.values().any(|i| {
            i.kind == IssueKind::PendingProposals
                && i.subject == IssueSubject::Asset(a.clone())
                && i.status == IssueStatus::Open
        }));
    }
    assert!(
        promoted[1..]
            .iter()
            .any(|a| member(&h, id, a).entry_protected),
        "测试数据中有入批时为 protected 的成员"
    );
    assert_eq!(
        member(&h, id, confirmed).promotion,
        Some(Promotion::Promoted)
    );
    assert_eq!(baseline(&h, confirmed).review_state, ReviewState::Verified);
    let c = record(&h, id).counts;
    assert_eq!(
        (c.promoted, c.revoked, c.still_sampled),
        (promoted.len() as u64, promoted.len() as u64 - 1, 0)
    );
}

/// 事后缺陷：升级后的成员被人工修改内容计一次（每个资源至多一次，只确认不修改不算）；defects ≥ 3 且缺陷率超过
/// 阈值时开 batch_defects；撤销时自动解决。
#[test]
fn post_hoc_defects_threshold_and_resolution_on_revoke() {
    let h = Harness::new();
    let d = drafts(&h, 1, 21);
    let id = create(&h, &d, 0.01, 0.9); // 缺陷阈值默认 0.1；抽中 1 个
    let (sampled, promoted) = split(&h, id);
    confirm(&h, &sampled[0]);
    h.app.decide_review_batch(id).unwrap();
    run_job(&h, id);
    assert_eq!(record(&h, id).counts.promoted, 20);
    h.clear_events();
    // 只确认不修改：不算缺陷，但不再因本批次处于 sampled
    confirm(&h, &promoted[0]);
    let c = record(&h, id).counts;
    assert_eq!((c.defects, c.still_sampled), (0, 19));
    assert_eq!(batch_events(&h), [BTreeSet::from([id])]);
    // 第一个缺陷；同一个资源再次修改不再计
    verify(&h, &promoted[1], &with_extra(&h, &promoted[1], "d1"));
    verify(&h, &promoted[1], &with_extra(&h, &promoted[1], "d1b"));
    assert!(member(&h, id, &promoted[1]).defect);
    assert_eq!(record(&h, id).counts.defects, 1);
    // save_draft 改变内容同样算缺陷
    save_draft(&h, &promoted[2], &with_extra(&h, &promoted[2], "d2"));
    assert_eq!(record(&h, id).counts.defects, 2);
    assert!(
        issues(&h, IssueKind::BatchDefects, id).is_empty(),
        "不足 3 个"
    );
    h.clear_events();
    // 第三个：3 / 20 = 0.15 > 0.1 → 开问题
    commit(&h, &promoted[3], |rev| BaselineCommitRequest::Clear {
        expected_revision: rev,
    });
    assert_eq!(
        issues(&h, IssueKind::BatchDefects, id),
        [(IssueStatus::Open, None)]
    );
    assert!(h.events().contains(&Event::IssuesChanged));
    assert_eq!(batch_events(&h), [BTreeSet::from([id])]);
    // 撤销：问题自动解决（system）
    h.clear_events();
    h.app.revoke_review_batch(id).unwrap();
    assert_eq!(
        issues(&h, IssueKind::BatchDefects, id),
        [(IssueStatus::Resolved, Some(ResolvedBy::System))]
    );
    assert!(h.events().contains(&Event::IssuesChanged));

    // 阈值：显式的 0.2 时 3 / 20 不够、5 / 20 才开；只有 2 个升级的成员时 2 个缺陷（100%）也不开
    let h = Harness::new();
    let d = drafts(&h, 1, 21);
    let id = create_with(&h, &d, 0.01, 0.9, Some(0.2));
    let (sampled, promoted) = split(&h, id);
    confirm(&h, &sampled[0]);
    h.app.decide_review_batch(id).unwrap();
    run_job(&h, id);
    for (i, a) in promoted[..4].iter().enumerate() {
        verify(&h, a, &with_extra(&h, a, &format!("e{i}")));
    }
    assert!(
        issues(&h, IssueKind::BatchDefects, id).is_empty(),
        "4 / 20 = 0.2，不超过"
    );
    verify(&h, &promoted[4], &with_extra(&h, &promoted[4], "e5"));
    assert_eq!(issues(&h, IssueKind::BatchDefects, id).len(), 1);

    let h = Harness::new();
    let d = drafts(&h, 1, 3);
    let id = create(&h, &d, 0.01, 0.9);
    let (sampled, promoted) = split(&h, id);
    confirm(&h, &sampled[0]);
    h.app.decide_review_batch(id).unwrap();
    run_job(&h, id);
    for a in &promoted {
        verify(&h, a, &with_extra(&h, a, "bad"));
    }
    assert_eq!(record(&h, id).counts.defects, 2);
    assert!(
        issues(&h, IssueKind::BatchDefects, id).is_empty(),
        "至少 3 个"
    );
}

/// 升级任务中途「重启」（running 改回 queued 后续跑）与整体失败后重试：每个成员只有一条 batch_pass 修订。
/// 每步至多 500 个成员一个事务。
#[test]
fn promotion_resumes_and_retries_without_duplicate_revisions() {
    let h = Harness::new();
    h.app.dev_seed(3_000, true).unwrap();
    let all: Vec<AssetId> = h.state().assets.keys().cloned().collect();
    let id = create(&h, &all, 0.001, 0.5);
    let (sampled, unsampled) = split(&h, id);
    assert!(
        unsampled.len() > 2 * crate::STEP_MEMBERS,
        "{}",
        unsampled.len()
    );
    for a in &sampled {
        confirm(&h, a);
    }
    h.app.decide_review_batch(id).unwrap();
    let job = record(&h, id).job_id.unwrap();
    assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(job));
    assert!(
        matches!(h.app.run_job_step(job).unwrap(), Step::Continue(_)),
        "生成任务项"
    );
    assert_eq!(h.state().jobs[&job].total, Some(unsampled.len() as u64));
    let Step::Continue(report) = h.app.run_job_step(job).unwrap() else {
        panic!("first step");
    };
    assert_eq!(report.revised.len(), crate::STEP_MEMBERS);
    assert_eq!(report.batches, [id]);
    assert!(report.library_changed);
    assert_eq!(h.state().jobs[&job].done, crate::STEP_MEMBERS as u64);
    // 进程在这里退出：任务仍为 running，重启时改回 queued
    assert_eq!(h.app.recover_jobs().unwrap(), 1);
    assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(job));
    h.app.run_job_step(job).unwrap();
    // 执行中出现意外错误：任务整体失败，重试后续跑
    h.app
        .fail_job(job, &AppError::Internal("injected".into()))
        .unwrap();
    assert_eq!(h.state().jobs[&job].status, JobStatus::Failed);
    h.app.retry_job(job).unwrap();
    h.run_all();
    let state = h.state();
    let j = &state.jobs[&job];
    assert_eq!(j.status, JobStatus::Done);
    let JobResult::ReviewPromote { changed, skipped } = j.result().unwrap() else {
        panic!();
    };
    assert_eq!(changed + skipped, unsampled.len() as u64);
    let mut promoted = 0;
    for a in &unsampled {
        let passes = state
            .revisions
            .range((a.clone(), 0)..=(a.clone(), u64::MAX))
            .filter(|(_, r)| r.action == RevisionAction::BatchPass)
            .count();
        let m = &state.batch_members[&(id, a.clone())];
        match m.promotion {
            Some(Promotion::Promoted) => {
                assert_eq!(passes, 1, "{a}");
                assert_eq!(state.baselines[a].revision, m.entry_revision + 1);
                promoted += 1;
            }
            Some(Promotion::Skipped) => assert_eq!(passes, 0),
            other => panic!("{a}: {other:?}"),
        }
    }
    assert_eq!(promoted, changed);
    assert_eq!(record(&h, id).counts.promoted, changed);
}

/// 升级期间的事后缺陷按当时的 promoted 判断；升级任务完成时按最终的 promoted 重新判断 batch_defects：
/// 第一步之后 3 / 500 > 0.005 打开的问题，在全部成员升级之后（3 / 1 000+ < 0.005）自动解决（system）。
#[test]
fn batch_defects_are_rechecked_when_the_promotion_completes() {
    let h = Harness::new();
    h.app.dev_seed(3_000, true).unwrap();
    let all: Vec<AssetId> = h.state().assets.keys().cloned().collect();
    let id = create_with(&h, &all, 0.001, 0.5, Some(0.005));
    let (sampled, unsampled) = split(&h, id);
    assert!(unsampled.len() > 2 * crate::STEP_MEMBERS);
    for a in &sampled {
        confirm(&h, a);
    }
    h.app.decide_review_batch(id).unwrap();
    let job = record(&h, id).job_id.unwrap();
    assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(job));
    h.app.run_job_step(job).unwrap(); // 生成任务项
    let Step::Continue(report) = h.app.run_job_step(job).unwrap() else {
        panic!("first step");
    };
    assert_eq!(report.revised.len(), crate::STEP_MEMBERS);
    for (a, _) in &report.revised[..3] {
        verify(&h, a, &with_extra(&h, a, "defect"));
    }
    let c = record(&h, id).counts;
    assert_eq!((c.defects, c.promoted), (3, crate::STEP_MEMBERS as u64));
    assert_eq!(
        issues(&h, IssueKind::BatchDefects, id),
        [(IssueStatus::Open, None)],
        "3 / 500 > 0.005"
    );
    h.clear_events();
    while let Step::Continue(_) = h.app.run_job_step(job).unwrap() {}
    assert_eq!(h.state().jobs[&job].status, JobStatus::Done);
    let c = record(&h, id).counts;
    assert!(c.promoted > 2 * crate::STEP_MEMBERS as u64, "{c:?}");
    assert_eq!(
        issues(&h, IssueKind::BatchDefects, id),
        [(IssueStatus::Resolved, Some(ResolvedBy::System))],
        "3 / {} ≤ 0.005",
        c.promoted
    );
    assert!(h.events().contains(&Event::IssuesChanged));
    assert!(batch_events(&h).iter().any(|b| b.contains(&id)));
}

/// 升级任务整体失败后批次被撤销，再重试升级任务（批次已不是 passed）：剩余的成员跳过，不升级。
#[test]
fn promotion_after_revoke_does_nothing() {
    let h = Harness::new();
    let d = drafts(&h, 1, 5);
    let id = create(&h, &d, 0.1, 0.5);
    let (sampled, unsampled) = split(&h, id);
    confirm(&h, &sampled[0]);
    h.app.decide_review_batch(id).unwrap();
    let promote = record(&h, id).job_id.unwrap();
    h.app.claim_next_job(CPU).unwrap();
    h.app.run_job_step(promote).unwrap(); // 生成任务项
    h.app
        .fail_job(promote, &AppError::Internal("injected".into()))
        .unwrap();
    h.app.revoke_review_batch(id).unwrap(); // 升级任务已结束：可以撤销
    h.run_all();
    h.app.retry_job(promote).unwrap();
    h.run_all();
    let state = h.state();
    assert_eq!(state.jobs[&promote].status, JobStatus::Done);
    assert_eq!(
        state.jobs[&promote].result(),
        Some(JobResult::ReviewPromote {
            changed: 0,
            skipped: unsampled.len() as u64
        })
    );
    for a in &unsampled {
        assert_eq!(baseline(&h, a).review_state, ReviewState::Draft);
        assert_eq!(member(&h, id, a).promotion, None, "没有处理");
    }
}

// ---------- 统一的钩子 ----------

/// 统一词条记录（真实的 term_unify 任务）更新 open 批次成员的入批修订与哈希：抽中的成员确认统一后的内容仍记 pass；
/// 未抽中的成员统一后仍能升级；已离开入批修订（先被人工修改）的成员不更新入批信息，升级时跳过；任务的步骤报告该
/// 批次（调度器据此推送 review_batches.changed）。
#[test]
fn unify_keeps_members_at_their_entry() {
    let h = Harness::new();
    let d = drafts(&h, 1, 6);
    let id = create(&h, &d, 0.2, 0.5);
    let (sampled, unsampled) = split(&h, id);
    assert_eq!(sampled.len(), 2);
    let left = unsampled[1].clone();
    save_draft(&h, &left, &with_extra(&h, &left, "manual"));
    let entry_left = member(&h, id, &left).entry_revision;
    let outside = drafts(&h, 40, 1).remove(0);
    let long_hair = h.term_id("long_hair").unwrap();
    let rep = crate::m2b_tests::term(&h, "hair_long", descrit_domain::TermCategory::General);
    let g = h
        .app
        .add_equivalence(
            crate::MemberRef::Library(rep),
            crate::MemberRef::Library(long_hair),
        )
        .unwrap();
    let job = h.app.unify_terms(g, rep, false).unwrap();
    assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(job));
    h.app.run_job_step(job).unwrap();
    let Step::Continue(report) = h.app.run_job_step(job).unwrap() else {
        panic!("step");
    };
    assert_eq!(
        report.revised.len(),
        7,
        "批次的 6 个成员与 1 个不在批次中的资源"
    );
    assert_eq!(report.batches, [id], "入批修订更新了的批次");
    assert!(matches!(
        h.app.run_job_step(job).unwrap(),
        Step::Finished(JobStatus::Done)
    ));
    for a in sampled.iter().chain(&unsampled).filter(|a| **a != left) {
        let (m, b) = (member(&h, id, a), baseline(&h, a));
        assert_eq!(
            (m.entry_revision, &m.entry_hash),
            (b.revision, &b.content_hash),
            "{a}"
        );
        assert!(content_of(&h, a).tags.contains(&"hair_long".to_string()));
    }
    assert_eq!(
        member(&h, id, &left).entry_revision,
        entry_left,
        "已离开入批修订的成员不更新"
    );
    assert!(
        !h.state().batch_members.contains_key(&(id, outside.clone())),
        "不在批次中"
    );
    assert_eq!(baseline(&h, &outside).review_state, ReviewState::Draft);
    // 抽中的成员确认统一后的内容：仍是入批时的内容（拼写统一不算修改），记 pass
    for a in &sampled {
        assert_eq!(
            confirm(&h, a).batch_verdict,
            Some(BatchVerdict::Pass),
            "{a}"
        );
    }
    h.app.decide_review_batch(id).unwrap();
    run_job(&h, id);
    for a in &unsampled {
        let want = if *a == left {
            Promotion::Skipped
        } else {
            Promotion::Promoted
        };
        assert_eq!(member(&h, id, a).promotion, Some(want), "{a}");
    }
}

/// 契约 `63e3fe3`：只有 open 批次成员的入批修订随统一更新。统一在批次决定之后、升级任务处理之前改写基准时，
/// 入批修订不更新，升级时按修订变化跳过（实现原本如此）。
#[test]
fn unify_after_decide_skips_members_awaiting_promotion() {
    let h = Harness::new();
    let d = drafts(&h, 1, 6);
    let id = create(&h, &d, 0.2, 0.5);
    let (sampled, unsampled) = split(&h, id);
    for a in &sampled {
        confirm(&h, a);
    }
    let long_hair = h.term_id("long_hair").unwrap();
    let rep = crate::m2b_tests::term(&h, "hair_long", descrit_domain::TermCategory::General);
    let g = h
        .app
        .add_equivalence(
            crate::MemberRef::Library(rep),
            crate::MemberRef::Library(long_hair),
        )
        .unwrap();
    // 统一任务先排队（批次仍为 open），升级任务排在它之后；统一任务开始执行时批次已经决定
    let unify = h.app.unify_terms(g, rep, false).unwrap();
    h.app.decide_review_batch(id).unwrap();
    let promote = record(&h, id).job_id.unwrap();
    assert!(unify < promote);
    let entries: Vec<u64> = unsampled
        .iter()
        .map(|a| member(&h, id, a).entry_revision)
        .collect();
    h.run_all();
    assert_eq!(h.state().jobs[&unify].status, JobStatus::Done);
    for (a, entry) in unsampled.iter().zip(entries) {
        let (m, b) = (member(&h, id, a), baseline(&h, a));
        assert!(content_of(&h, a).tags.contains(&"hair_long".to_string()));
        assert_eq!(m.entry_revision, entry, "{a}：已决定的批次不随统一更新");
        assert_eq!(b.revision, entry + 1, "{a}：只有统一的修订");
        assert_eq!(
            (m.promotion, b.review_state),
            (Some(Promotion::Skipped), ReviewState::Draft),
            "{a}：修订变了，升级时跳过"
        );
    }
    let c = record(&h, id).counts;
    assert_eq!((c.promoted, c.skipped), (0, unsampled.len() as u64));
}

// ---------- 清空回收站 ----------

/// 清空回收站：成员行保留（批次的历史计数不变）；被清除的 sampled 资源不再计入 still_sampled。
#[test]
fn purge_keeps_member_rows() {
    let h = Harness::new();
    let d = drafts(&h, 1, 4);
    let id = create(&h, &d, 0.25, 0.5);
    let (sampled, unsampled) = split(&h, id);
    confirm(&h, &sampled[0]);
    h.app.decide_review_batch(id).unwrap();
    run_job(&h, id);
    h.app.trash_assets(&unsampled[..1]).unwrap();
    h.app.empty_trash().unwrap();
    h.run_all();
    assert!(!h.state().assets.contains_key(&unsampled[0]));
    let c = record(&h, id).counts;
    assert_eq!((c.members, c.promoted, c.still_sampled), (4, 3, 2));
    assert!(
        h.state()
            .batch_members
            .contains_key(&(id, unsampled[0].clone()))
    );
}

/// 清空回收站后再导入同一个文件（同一个 asset_id）、自动填充回入批修订：脱离的成员行不是新资源的
/// 成员关系——不在 open 批次中、verify 不在旧批次上记录结论、excluded 不变、批次通过时不升级它。
#[test]
fn purged_members_stay_detached_after_reimport() {
    let h = Harness::new();
    let purge_and_reimport = |n: u8, a: &AssetId| {
        h.app.trash_assets(std::slice::from_ref(a)).unwrap();
        h.app.empty_trash().unwrap();
        h.run_all();
        assert!(!h.state().assets.contains_key(a));
        assert_eq!(&h.seed_asset(n), a, "同一个文件");
        annotate(&h, std::slice::from_ref(a), 0.35);
    };
    // 抽中、pending 的成员
    let d = drafts(&h, 1, 2);
    let id = create(&h, &d, 1.0, 0.5);
    purge_and_reimport(1, &d[0]);
    let m = member(&h, id, &d[0]);
    assert!(m.detached);
    assert_eq!(baseline(&h, &d[0]).revision, m.entry_revision);
    assert_eq!(open_batch(&h, &d[0]), None);
    assert_eq!(confirm(&h, &d[0]).batch_verdict, None);
    let c = record(&h, id).counts;
    assert_eq!((c.pending, c.pass, c.excluded), (2, 0, 1));
    assert_eq!(member(&h, id, &d[0]), m, "没有改变");

    // 未抽中的成员
    let u = drafts(&h, 10, 4);
    let ub = create(&h, &u, 0.25, 0.5);
    let (sampled, unsampled) = split(&h, ub);
    let gone = unsampled[0].clone();
    let n = 10 + u.iter().position(|a| a == &gone).unwrap() as u8;
    purge_and_reimport(n, &gone);
    assert_eq!(
        baseline(&h, &gone).revision,
        member(&h, ub, &gone).entry_revision
    );
    confirm(&h, &sampled[0]);
    h.app.decide_review_batch(ub).unwrap();
    assert_eq!(
        run_job(&h, ub),
        JobResult::ReviewPromote {
            changed: 2,
            skipped: 1
        }
    );
    let c = record(&h, ub).counts;
    assert_eq!((c.promoted, c.skipped, c.still_sampled), (2, 1, 2));
    assert_eq!(member(&h, ub, &gone).promotion, Some(Promotion::Skipped));
    let b = baseline(&h, &gone);
    assert_eq!(
        (b.review_state, b.review_batch),
        (ReviewState::Draft, None),
        "没有被它从未加入的批次升级"
    );
}
