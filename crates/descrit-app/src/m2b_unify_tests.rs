//! M2b 用例测试（端口的内存实现、假模型）：统一资源库中的词条记录。真实 SQLite 上的同类
//! 场景在 descrit-server 的 `contract_unify` 中。

use std::collections::BTreeMap;

use descrit_domain::{
    AssetId, BaselineContent, BaselineDocument, BaselineItem, EquivalenceGroupId, IssueKind,
    IssueStatus, IssueSubject, ItemLabel, ItemStatus, JobId, JobParams, JobResult, JobStatus,
    ResolvedBy, ResourceClass, ReviewState, RevisionAction, TermCategory, TermId,
};

use crate::m2b_batch_tests::{
    baseline, confirm, content_of, create, drafts, record, revisions, run_job, save_draft, split,
    verify,
};
use crate::m2b_tests::term;
use crate::testing::Harness;
use crate::{AppError, Event, MemberRef, Step, TermPatch};

const CPU: &[ResourceClass] = &[ResourceClass::Cpu];

fn lib(t: TermId) -> MemberRef {
    MemberRef::Library(t)
}

fn tags(names: &[&str]) -> BaselineContent {
    BaselineContent {
        tags: names.iter().map(|s| s.to_string()).collect(),
        nl: None,
        nl_links: Vec::new(),
        rating: None,
        items: vec![],
    }
}

/// seed_asset 的参考尺寸为 10 × 20：bbox 在 [-10, 10] × [-5, 5] 之内。
fn item(id: &str, terms: &[&str]) -> BaselineItem {
    BaselineItem {
        id: id.into(),
        label: ItemLabel::Object,
        text: "region".into(),
        content: None,
        bbox: [-4.0, -2.0, 4.0, 2.0],
        terms: terms.iter().map(|s| s.to_string()).collect(),
    }
}

/// 把 `members` 记录为同一个等价组，返回组。
fn group(h: &Harness, members: &[TermId]) -> EquivalenceGroupId {
    let mut g = None;
    for m in &members[1..] {
        g = Some(h.app.add_equivalence(lib(members[0]), lib(*m)).unwrap());
    }
    g.unwrap()
}

fn run_unify(h: &Harness, job: JobId) -> JobResult {
    h.run_all();
    let state = h.state();
    let j = &state.jobs[&job];
    assert_eq!(j.status, JobStatus::Done, "{j:?}");
    j.result().unwrap()
}

/// 执行一个已经 running 的任务直到结束（`Harness::run_all` 只取排队的任务）。
fn finish_running(h: &Harness, job: JobId) {
    while let Step::Continue(_) = h.app.run_job_step(job).unwrap() {}
}

fn unify_revisions(h: &Harness, a: &AssetId) -> usize {
    revisions(h, a)
        .iter()
        .filter(|(action, ..)| *action == RevisionAction::TermUnify)
        .count()
}

/// 每种状态（未保护的草稿、protected 的草稿、verified、sampled、回收站中的）改写后状态与 protected 不变、
/// action term_unify、actor human；重复时保留靠前的位置、条目的 terms 同样处理；被改写掉的词条留在词表与组中
/// （usage 为 0）；不处理提议，不算事后缺陷；unknown 词条 usage 降为 0 时 unknown_terms 自动解决。
#[test]
fn unify_rewrites_each_state_keeping_state_and_protected() {
    let h = Harness::new();
    // 三个自动填充的草稿（含 long_hair）：一个留作未保护的草稿，另外两个经批次升为 sampled / verified
    let d = drafts(&h, 1, 3);
    let id = create(&h, &d[1..], 0.5, 0.5);
    let (sampled, unsampled) = split(&h, id);
    confirm(&h, &sampled[0]);
    h.app.decide_review_batch(id).unwrap();
    run_job(&h, id);
    let promoted = unsampled[0].clone();
    assert_eq!(baseline(&h, &promoted).review_state, ReviewState::Sampled);
    let rep = term(&h, "hair_long", TermCategory::General);
    // protected 的草稿：lh 为提交时新建的 unknown 词条（不在任何参考词库中）
    let p = h.seed_asset(10);
    let mut c = tags(&["lh", "x", "hair_long"]);
    c.items = vec![item("it_1", &["x", "lh"]), item("it_2", &["hair_long"])];
    save_draft(&h, &p, &c);
    let v = h.seed_asset(11);
    verify(&h, &v, &tags(&["hair_long", "y", "long_hair", "lh"]));
    let t = h.seed_asset(12);
    verify(&h, &t, &tags(&["z", "lh"]));
    h.app.trash_assets(std::slice::from_ref(&t)).unwrap();
    let untouched = h.seed_asset(13);
    verify(&h, &untouched, &tags(&["hair_long", "other"]));
    let lh = h.term_id("lh").unwrap();
    let long_hair = h.term_id("long_hair").unwrap();
    assert_eq!(h.state().terms[&lh].category, TermCategory::Unknown);
    let unknown_issue = |h: &Harness| {
        let s = h.state();
        let mut v: Vec<_> = s
            .issues
            .values()
            .filter(|i| i.kind == IssueKind::UnknownTerms && i.subject == IssueSubject::Term(lh))
            .collect();
        v.sort_by_key(|i| (i.created_at, i.id));
        v.into_iter()
            .map(|i| (i.status, i.resolved_by))
            .collect::<Vec<_>>()
    };
    assert_eq!(unknown_issue(&h), [(IssueStatus::Open, None)]);
    let g = group(&h, &[rep, long_hair, lh]);
    let assets = [&d[0], &sampled[0], &promoted, &p, &v, &t];
    let before: BTreeMap<AssetId, _> = assets
        .iter()
        .map(|a| ((*a).clone(), baseline(&h, a)))
        .collect();
    let proposals_before = h.state().proposals;
    let batch_before = record(&h, id).counts;
    h.clear_events();

    let job = h.app.unify_terms(g, rep, false).unwrap();
    assert!(h.events().contains(&Event::JobUpdated(job)));
    assert!(
        !h.events().contains(&Event::TermsChanged),
        "没有 deprecate_others"
    );
    assert_eq!(
        h.state().jobs[&job].params,
        JobParams::TermUnify {
            group_id: g,
            representative: rep,
            others: {
                let mut o = vec![long_hair, lh];
                o.sort();
                o
            },
        }
    );
    assert_eq!(
        run_unify(&h, job),
        JobResult::TermUnify {
            rewritten: 6,
            skipped: 0
        }
    );
    let state = h.state();
    assert_eq!(state.jobs[&job].subject.as_deref(), Some("hair_long"));
    for (a, old) in &before {
        let now = baseline(&h, a);
        assert_eq!(now.revision, old.revision + 1, "{a}");
        assert_eq!(
            (now.review_state, now.protected, now.review_batch),
            (old.review_state, old.protected, old.review_batch),
            "{a}：状态、protected 与 review_batch 不变"
        );
        let last = revisions(&h, a).pop().unwrap();
        assert_eq!(
            last,
            (
                RevisionAction::TermUnify,
                "human".into(),
                old.review_state,
                old.protected
            )
        );
        let c = content_of(&h, a);
        assert!(!c.tags.iter().any(|t| t == "lh" || t == "long_hair"), "{a}");
        assert!(c.tags.iter().any(|t| t == "hair_long"), "{a}");
    }
    // 自动填充的草稿：位置不变
    let old = {
        let s = &state.blobs[&before[&d[0]].content_hash];
        serde_json::from_str::<BaselineDocument>(s)
            .unwrap()
            .content()
    };
    let pos = old.tags.iter().position(|t| t == "long_hair").unwrap();
    assert_eq!(content_of(&h, &d[0]).tags[pos], "hair_long");
    // 重复时保留靠前的位置；条目的 terms 同样处理
    let c = content_of(&h, &p);
    assert_eq!(c.tags, ["hair_long", "x"]);
    assert_eq!(c.items[0].terms, ["x", "hair_long"]);
    assert_eq!(c.items[1].terms, ["hair_long"]);
    assert_eq!(content_of(&h, &v).tags, ["hair_long", "y"]);
    assert_eq!(
        content_of(&h, &t).tags,
        ["z", "hair_long"],
        "回收站中的同样改写"
    );
    assert_eq!(baseline(&h, &untouched).revision, 1, "不含其它成员的不改写");
    // 被改写掉的词条留在词表与组中，usage 为 0；代表词条的 usage 为全部
    assert_eq!((h.usage(lh), h.usage(long_hair)), (0, 0));
    assert_eq!(h.usage(rep), 7);
    assert_eq!(state.equivalence_members.get(&lib(lh)), Some(&g));
    assert_eq!(state.equivalence_members.get(&lib(long_hair)), Some(&g));
    assert!(!state.terms[&lh].deprecated);
    // 不处理提议；不算事后缺陷（still_sampled 与 defects 不变）
    assert_eq!(state.proposals, proposals_before);
    assert_eq!(record(&h, id).counts, batch_before);
    // unknown 的 lh 不再被使用：unknown_terms 自动解决
    assert_eq!(
        unknown_issue(&h),
        [(IssueStatus::Resolved, Some(ResolvedBy::System))]
    );
}

/// 提交的校验：组不存在 404；representative 不是组中的资源库词条 400（path）；组中没有其它资源库词条 409；同一组
/// 已有排队或执行中的统一任务 409（别的组不受影响；任务结束后可以再次统一）。
#[test]
fn unify_request_validation_and_one_job_per_group() {
    let h = Harness::new();
    let a = term(&h, "a", TermCategory::General);
    let b = term(&h, "b", TermCategory::General);
    let c = term(&h, "c", TermCategory::General);
    let x = term(&h, "x", TermCategory::General);
    let y = term(&h, "y", TermCategory::General);
    let g = group(&h, &[a, b, c]);
    let g2 = group(&h, &[x, y]);
    assert!(matches!(
        h.app
            .unify_terms(EquivalenceGroupId(ulid::Ulid(77)), a, false),
        Err(AppError::NotFound(_))
    ));
    for bad in [x, TermId(999)] {
        assert!(
            matches!(
                h.app.unify_terms(g, bad, false),
                Err(AppError::InvalidAt { ref path, .. }) if path == "representative"
            ),
            "{bad}"
        );
    }
    // 只有一个资源库词条（另一个成员是参考词条）的组
    let lone = term(&h, "lone", TermCategory::General);
    let vocabulary = h
        .app
        .import_reference_vocabulary(crate::m2b_tests::csv_import("ref", "lone_ref,0\n"))
        .unwrap();
    let r = {
        let mut tx = h.app.ports.store.begin().unwrap();
        tx.reference_terms_named("lone_ref", &[vocabulary]).unwrap()[0].id
    };
    let g3 = h
        .app
        .add_equivalence(lib(lone), MemberRef::Reference(r))
        .unwrap();
    assert!(matches!(
        h.app.unify_terms(g3, lone, false),
        Err(AppError::Conflict(_))
    ));
    // 同一组同时只有一个统一任务
    let first = h.app.unify_terms(g, a, false).unwrap();
    assert!(matches!(
        h.app.unify_terms(g, b, false),
        Err(AppError::Conflict(_))
    ));
    assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(first));
    assert_eq!(h.state().jobs[&first].status, JobStatus::Running);
    assert!(
        matches!(h.app.unify_terms(g, a, true), Err(AppError::Conflict(_))),
        "执行中同样 409"
    );
    assert!(!h.state().terms[&b].deprecated, "409 时没有任何修改");
    let other = h.app.unify_terms(g2, x, false).unwrap();
    assert_ne!(other, first, "别的组不受影响");
    finish_running(&h, first);
    h.run_all();
    assert_eq!(
        h.state().jobs[&first].result(),
        Some(JobResult::TermUnify {
            rewritten: 0,
            skipped: 0
        }),
        "没有基准含有其它成员"
    );
    h.app.unify_terms(g, a, false).unwrap();
}

/// deprecate_others：在提交的事务中把其它资源库成员设为已弃用、替代为 representative，推送 terms.changed。保持
/// 「替代词条从不是已弃用的」：仍以某个其它成员为替代的词条改为以 representative 为替代；representative 已弃用时
/// 409（不做任何修改）；没有变化时不推送。
#[test]
fn deprecate_others_keeps_replacements_undeprecated() {
    let h = Harness::new();
    let r = term(&h, "r", TermCategory::General);
    let x = term(&h, "x", TermCategory::General);
    let y = term(&h, "y", TermCategory::General);
    let z = term(&h, "z", TermCategory::General);
    let w = term(&h, "w", TermCategory::General);
    let deprecate = |t: TermId, by: Option<TermId>| {
        h.app
            .patch_term(
                t,
                TermPatch {
                    deprecated: Some(true),
                    replaced_by: Some(by),
                    ..Default::default()
                },
            )
            .unwrap();
    };
    deprecate(z, Some(x)); // z 以组中的 x 为替代（z 不在组中）
    deprecate(y, Some(w)); // 组中的 y 已弃用，替代为组外的 w
    let g = group(&h, &[r, x, y]);
    h.clear_events();
    let job = h.app.unify_terms(g, r, true).unwrap();
    assert!(h.events().contains(&Event::TermsChanged));
    let s = h.state();
    for t in [x, y, z] {
        assert_eq!(
            (s.terms[&t].deprecated, s.terms[&t].replaced_by),
            (true, Some(r)),
            "{t}"
        );
    }
    assert!(!s.terms[&r].deprecated);
    assert_eq!(
        (s.terms[&w].deprecated, s.terms[&w].replaced_by),
        (false, None)
    );
    // 不变量：替代词条都不是已弃用的
    for t in s.terms.values() {
        if let Some(by) = t.replaced_by {
            assert!(!s.terms[&by].deprecated, "{} → {by}", t.id);
        }
    }
    run_unify(&h, job);
    // 再统一一次：已经全部弃用、替代为 r，没有变化，不推送 terms.changed
    h.clear_events();
    h.app.unify_terms(g, r, true).unwrap();
    assert!(!h.events().contains(&Event::TermsChanged));
    h.run_all();

    // representative 已弃用：deprecate_others 时 409，不做任何修改；不带 deprecate_others 时可以统一
    let a = term(&h, "a", TermCategory::General);
    let b = term(&h, "b", TermCategory::General);
    let c = term(&h, "c", TermCategory::General);
    deprecate(a, Some(c));
    let g2 = group(&h, &[a, b]);
    let jobs = h.state().jobs.len();
    assert!(matches!(
        h.app.unify_terms(g2, a, true),
        Err(AppError::Conflict(_))
    ));
    assert_eq!(h.state().jobs.len(), jobs, "没有创建任务");
    assert!(!h.state().terms[&b].deprecated);
    h.app.unify_terms(g2, a, false).unwrap();
}

/// 不带 deprecate_others 时，提交与任务都不改动任何词条的弃用与替代：组外以被改写成员为替代的词条照旧指向它
/// （契约 `unifyTerms`：只有 deprecate_others 为 true 时才改为 representative），组中已弃用的成员保持原样。
#[test]
fn without_deprecate_others_no_replacement_changes() {
    let h = Harness::new();
    let r = term(&h, "r", TermCategory::General);
    let x = term(&h, "x", TermCategory::General);
    let y = term(&h, "y", TermCategory::General);
    let z = term(&h, "z", TermCategory::General);
    let w = term(&h, "w", TermCategory::General);
    let deprecate = |t: TermId, by: Option<TermId>| {
        h.app
            .patch_term(
                t,
                TermPatch {
                    deprecated: Some(true),
                    replaced_by: Some(by),
                    ..Default::default()
                },
            )
            .unwrap();
    };
    deprecate(z, Some(x)); // 组外的 z 以组中的 x 为替代
    deprecate(y, Some(w)); // 组中的 y 已弃用，替代为组外的 w
    let a = h.seed_asset(1);
    verify(&h, &a, &tags(&["x", "y", "other"]));
    let g = group(&h, &[r, x, y]);
    let snapshot = |h: &Harness| -> BTreeMap<TermId, (bool, Option<TermId>)> {
        h.state()
            .terms
            .values()
            .map(|t| (t.id, (t.deprecated, t.replaced_by)))
            .collect()
    };
    let before = snapshot(&h);
    h.clear_events();
    let job = h.app.unify_terms(g, r, false).unwrap();
    assert!(!h.events().contains(&Event::TermsChanged));
    assert_eq!(snapshot(&h), before, "提交时");
    assert_eq!(
        run_unify(&h, job),
        JobResult::TermUnify {
            rewritten: 1,
            skipped: 0
        }
    );
    assert_eq!(content_of(&h, &a).tags, ["r", "other"]);
    assert_eq!(snapshot(&h), before, "任务结束后");
}

/// 处理时已不含需要改写的词条的基准计入 skipped；内容按当前规则不再合法时为不可重试的失败项（invalid_request），
/// 不影响其它资源。
#[test]
fn unify_skips_changed_assets_and_fails_invalid_content() {
    let h = Harness::new();
    let rep = term(&h, "rep", TermCategory::General);
    let o = term(&h, "o", TermCategory::General);
    let g = group(&h, &[rep, o]);
    let ok = h.seed_asset(1);
    verify(&h, &ok, &tags(&["o", "k"]));
    let changed = h.seed_asset(2);
    verify(&h, &changed, &tags(&["o"]));
    let invalid = h.seed_asset(3);
    verify(&h, &invalid, &tags(&["o"]));
    // 现有内容在当前规则下不合法（例如规则收紧之后）：直接改写存储中的文档，条目 ID 不合法
    h.edit(|s| {
        let mut doc: BaselineDocument =
            serde_json::from_str(&s.blobs[&s.baselines[&invalid].content_hash]).unwrap();
        let mut c = doc.content();
        c.items = vec![item("BAD ID", &["o"])];
        doc = BaselineDocument::new(
            descrit_domain::ReferenceSize {
                width: 10,
                height: 20,
            },
            c,
        );
        let body = serde_json::to_string(&doc).unwrap();
        let hash = crate::sha256_hex(body.as_bytes());
        s.blobs.insert(hash.clone(), body);
        s.baselines.get_mut(&invalid).unwrap().content_hash = hash;
    });
    let job = h.app.unify_terms(g, rep, false).unwrap();
    assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(job));
    assert!(
        matches!(h.app.run_job_step(job), Ok(Step::Continue(_))),
        "生成任务项"
    );
    assert_eq!(h.state().jobs[&job].total, Some(3));
    // 生成任务项之后、处理之前被人工改掉
    verify(&h, &changed, &tags(&["k"]));
    finish_running(&h, job);
    let s = h.state();
    let j = &s.jobs[&job];
    assert_eq!(j.status, JobStatus::Done);
    assert_eq!(
        j.result(),
        Some(JobResult::TermUnify {
            rewritten: 1,
            skipped: 1
        })
    );
    assert_eq!((j.done, j.skipped, j.failed), (1, 1, 1));
    let items: BTreeMap<String, _> = s.items[&job]
        .iter()
        .map(|i| (i.item.key.clone(), (i.status, i.error.clone())))
        .collect();
    assert_eq!(items[ok.as_str()].0, ItemStatus::Done);
    assert_eq!(items[changed.as_str()].0, ItemStatus::Skipped);
    let (status, error) = &items[invalid.as_str()];
    assert_eq!(*status, ItemStatus::Failed);
    assert_eq!(
        error.as_ref().unwrap().code,
        descrit_domain::ErrorCode::InvalidRequest
    );
    assert_eq!(content_of(&h, &ok).tags, ["rep", "k"]);
    assert_eq!(unify_revisions(&h, &invalid), 0);
    assert!(
        matches!(h.app.retry_job(job), Err(AppError::Conflict(_))),
        "内容校验失败的项不可重试"
    );
}

/// 中途重启（任务仍为 running、已处理一步 200 个资源）与整体失败后重试：每个资源只有一条 term_unify 修订；提议
/// 不变；被改写掉的词条 usage 为 0。
#[test]
fn unify_resumes_after_restart_without_duplicate_revisions() {
    let h = Harness::new();
    h.app.dev_seed(1_500, true).unwrap();
    let common = h.term_id("seed_t00000").unwrap();
    let rep = term(&h, "common_rep", TermCategory::General);
    let g = group(&h, &[rep, common]);
    let users = h.usage(common);
    assert!(users > 3 * crate::UNIFY_STEP_ASSETS, "{users}");
    let proposals = h.state().proposals;
    let job = h.app.unify_terms(g, rep, false).unwrap();
    assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(job));
    assert!(matches!(
        h.app.run_job_step(job).unwrap(),
        Step::Continue(_)
    ));
    assert_eq!(h.state().jobs[&job].total, Some(users as u64));
    let Step::Continue(report) = h.app.run_job_step(job).unwrap() else {
        panic!("first step");
    };
    assert_eq!(report.revised.len(), crate::UNIFY_STEP_ASSETS);
    assert!(report.library_changed);
    assert!(report.batches.is_empty(), "没有 open 批次");
    // 进程在这里退出：任务仍为 running，重启时改回 queued 续跑
    assert_eq!(h.app.recover_jobs().unwrap(), 1);
    assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(job));
    h.app.run_job_step(job).unwrap();
    // 执行中出现意外错误：任务整体失败，重试后续跑
    h.app
        .fail_job(job, &AppError::Internal("injected".into()))
        .unwrap();
    h.app.retry_job(job).unwrap();
    assert_eq!(
        run_unify(&h, job),
        JobResult::TermUnify {
            rewritten: users as u64,
            skipped: 0
        }
    );
    let s = h.state();
    for (a, b) in &s.baselines {
        let n = unify_revisions(&h, a);
        let has = b.term_ids.contains(&rep);
        assert_eq!(n, usize::from(has), "{a}");
        assert!(!b.term_ids.contains(&common));
    }
    assert_eq!((h.usage(common), h.usage(rep)), (0, users));
    assert_eq!(s.proposals, proposals, "不处理提议");
}
