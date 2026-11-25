//! M2a 用例测试（端口的内存实现、假模型）：词表（B3）、基准提交（B4）、提议（B5）、标注任务（B6）。

use descrit_domain::{
    AssetId, BaselineContent, BaselineDocument, BaselineItem, ErrorCode, ItemLabel, ItemStatus,
    JobId, JobResult, JobStatus, ModelProblem, PROVIDER_WD14, ProposalKind, ProposalStatus, Rating,
    ResourceClass, ReviewState, RevisionAction, TermCategory, TermId, TermTrait,
};

use crate::testing::{FakeModels, Harness, MemBaseline, TEST_MODEL, fake_model, png_bytes};
use crate::{
    AnnotateRequest, AppError, AutofillPatch, BaselineCommitRequest, Event, ProposalRejection,
    RunRequest, Step, TagCategory, TermCreate, TermPatch,
};

fn tags(names: &[&str]) -> BaselineContent {
    BaselineContent {
        tags: names.iter().map(|s| s.to_string()).collect(),
        nl: None,
        rating: None,
        items: vec![],
    }
}

fn verify(rev: u64, content: BaselineContent) -> BaselineCommitRequest {
    BaselineCommitRequest::Verify {
        expected_revision: rev,
        content,
        reject: vec![],
    }
}

fn save_draft(rev: u64, content: BaselineContent) -> BaselineCommitRequest {
    BaselineCommitRequest::SaveDraft {
        expected_revision: rev,
        content,
        reject: vec![],
    }
}

fn baseline(h: &Harness, a: &AssetId) -> (MemBaseline, BaselineContent) {
    let s = h.state();
    let b = s.baselines[a].clone();
    let doc: BaselineDocument = serde_json::from_str(&s.blobs[&b.content_hash]).unwrap();
    (b, doc.content())
}

fn revision_actions(h: &Harness, a: &AssetId) -> Vec<RevisionAction> {
    h.state()
        .revisions
        .iter()
        .filter(|((x, _), _)| x == a)
        .map(|(_, r)| r.action)
        .collect()
}

fn proposals(h: &Harness, a: &AssetId) -> Vec<descrit_domain::Proposal> {
    let mut v: Vec<_> = h
        .state()
        .proposals
        .values()
        .filter(|p| &p.asset_id == a)
        .cloned()
        .collect();
    v.sort_by_key(|p| (p.created_at, p.id));
    v
}

fn run(kinds: Option<Vec<ProposalKind>>, general: Option<f64>) -> RunRequest {
    RunRequest {
        provider: PROVIDER_WD14.into(),
        model_id: TEST_MODEL.into(),
        kinds,
        general_threshold: general,
        character_threshold: None,
    }
}

fn annotate(h: &Harness, assets: &[AssetId], r: RunRequest) -> JobId {
    h.app
        .annotate(AnnotateRequest {
            assets: assets.to_vec(),
            runs: vec![r],
        })
        .unwrap()
}

fn result(h: &Harness, job: JobId) -> JobResult {
    h.state().jobs[&job].result().unwrap()
}

fn no_autofill(h: &Harness) {
    h.app
        .patch_settings(AutofillPatch {
            tags: Some(None),
            rating: Some(None),
            ..Default::default()
        })
        .unwrap();
}

fn create(h: &Harness, name: &str) -> TermId {
    h.app
        .create_term(TermCreate {
            name: name.into(),
            category: TermCategory::General,
            traits: vec![],
            aliases: vec![],
            allow_near_duplicate: false,
        })
        .unwrap()
}

// ---------- B3 词表 ----------

#[test]
fn terms_are_verbatim_and_near_duplicates_need_confirmation() {
    let h = Harness::new();
    let hair = create(&h, "long_hair");
    let req = |name: &str, allow: bool, aliases: &[&str]| TermCreate {
        name: name.into(),
        category: TermCategory::General,
        traits: vec![],
        aliases: aliases.iter().map(|s| s.to_string()).collect(),
        allow_near_duplicate: allow,
    };
    for near in ["Long_Hair", "long hair", "LONG HAIR"] {
        match h.app.create_term(req(near, false, &[])) {
            Err(AppError::NearDuplicate { term_ids, .. }) => assert_eq!(term_ids, vec![hair]),
            other => panic!("{near}: {other:?}"),
        }
    }
    // 确认新建：大小写不同的名称是不同的词条
    let upper = h.app.create_term(req("Long_Hair", true, &[])).unwrap();
    assert_ne!(upper, hair);
    assert!(matches!(
        h.app.create_term(req("long_hair", false, &[])),
        Err(AppError::TermExists { term_id, .. }) if term_id == hair
    ));
    // 别名：与已有名称相同 → term_exists；与别名同名的新词条 → term_exists；近似也命中别名
    let girl = h
        .app
        .create_term(req("1girl", false, &["one girl"]))
        .unwrap();
    assert!(matches!(
        h.app.create_term(req("one girl", false, &[])),
        Err(AppError::TermExists { term_id, .. }) if term_id == girl
    ));
    assert!(matches!(
        h.app.create_term(req("x", false, &["1girl"])),
        Err(AppError::TermExists { term_id, .. }) if term_id == girl
    ));
    assert!(matches!(
        h.app.create_term(req("One_Girl", false, &[])),
        Err(AppError::NearDuplicate { term_ids, .. }) if term_ids == vec![girl]
    ));
    for bad in ["a,b", "", "tab\there"] {
        assert!(
            matches!(h.app.create_term(req(bad, false, &[])), Err(AppError::InvalidAt { path, .. }) if path == "name"),
            "{bad:?}"
        );
    }
    assert!(matches!(
        h.app.create_term(req("ok", false, &["x,y"])),
        Err(AppError::InvalidAt { path, .. }) if path == "aliases[0]"
    ));
    assert!(h.events().contains(&Event::TermsChanged));
}

#[test]
fn patch_aliases_traits_and_implications() {
    let h = Harness::new();
    let very = create(&h, "very_long_hair");
    let long = create(&h, "long_hair");
    let other = create(&h, "short_hair");
    let patch = |add: &[&str], remove: &[&str], implies: Option<Vec<TermId>>| TermPatch {
        category: Some(TermCategory::General),
        traits: Some(vec![TermTrait::Framing]),
        add_aliases: add.iter().map(|s| s.to_string()).collect(),
        remove_aliases: remove.iter().map(|s| s.to_string()).collect(),
        implies,
    };
    h.app
        .patch_term(long, patch(&["longhair"], &["missing"], None))
        .unwrap();
    h.app
        .patch_term(long, patch(&["longhair"], &[], None))
        .unwrap(); // 已有的别名
    assert!(matches!(
        h.app.patch_term(other, patch(&["longhair"], &[], None)),
        Err(AppError::TermExists { term_id, .. }) if term_id == long
    ));
    assert!(matches!(
        h.app.patch_term(other, patch(&["long_hair"], &[], None)),
        Err(AppError::TermExists { term_id, .. }) if term_id == long
    ));
    h.app
        .patch_term(very, patch(&[], &[], Some(vec![long])))
        .unwrap();
    assert!(
        matches!(
            h.app.patch_term(long, patch(&[], &[], Some(vec![very]))),
            Err(AppError::Conflict(_))
        ),
        "成环"
    );
    assert!(matches!(
        h.app.patch_term(long, patch(&[], &[], Some(vec![long]))),
        Err(AppError::InvalidAt { path, .. }) if path == "implies[0]"
    ));
    assert!(matches!(
        h.app
            .patch_term(long, patch(&[], &[], Some(vec![TermId(999)]))),
        Err(AppError::InvalidAt { .. })
    ));
    assert!(matches!(
        h.app.patch_term(TermId(999), TermPatch::default()),
        Err(AppError::NotFound(_))
    ));
    let s = h.state();
    assert_eq!(s.terms[&long].traits, vec![TermTrait::Framing]);
    assert_eq!(s.aliases.get("longhair"), Some(&long));
    assert!(s.implications.contains(&(very, long)));
    // remove_aliases 生效
    h.app
        .patch_term(long, patch(&[], &["longhair"], None))
        .unwrap();
    assert!(!h.state().aliases.contains_key("longhair"));
}

/// 模型标签表只在首个标注任务开始时自动导入；同一标签表只导入一次；标签表变化后再次导入。
#[test]
fn tag_table_is_imported_once_when_the_first_annotate_job_starts() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    // 导入之前，提交中的词表外名称建为 unknown
    h.app
        .commit_baseline(&a, verify(0, tags(&["alice"])))
        .unwrap();
    assert_eq!(
        h.state().terms[&h.term_id("alice").unwrap()].category,
        TermCategory::Unknown
    );
    // 修改设置不触发导入
    no_autofill(&h);
    assert_eq!(h.state().terms.len(), 1);
    let first = annotate(&h, std::slice::from_ref(&a), run(None, None));
    assert_eq!(h.state().terms.len(), 1, "提交任务时不导入");
    h.run_all();
    let JobResult::Annotate { imported_terms, .. } = result(&h, first) else {
        panic!()
    };
    // 7 个标签：6 个新建 + alice 由 unknown 改为 character
    assert_eq!(imported_terms, 7);
    let s = h.state();
    let alice = &s.terms[&h.term_id("alice").unwrap()];
    assert_eq!(alice.category, TermCategory::Character);
    let kaomoji = &s.terms[&h.term_id("^_^").unwrap()];
    assert_eq!(kaomoji.traits, vec![TermTrait::Verbatim]);
    assert_eq!(s.vocabulary_imports.len(), 1);

    let second = annotate(&h, std::slice::from_ref(&a), run(None, None));
    h.run_all();
    let JobResult::Annotate { imported_terms, .. } = result(&h, second) else {
        panic!()
    };
    assert_eq!(imported_terms, 0, "同一标签表只导入一次");

    // 标签表变化（sha256 不同）后再次导入：已有的名称不改动
    h.models.update(|m| {
        let model = m.models.get_mut(TEST_MODEL).unwrap();
        model.table.sha256 = "f".repeat(64);
        model.table.tags.push(crate::TableTag {
            name: "new_tag".into(),
            category: TagCategory::General,
            verbatim: false,
        });
        model.scores.push(0.0);
    });
    let third = annotate(&h, std::slice::from_ref(&a), run(None, None));
    h.run_all();
    let JobResult::Annotate { imported_terms, .. } = result(&h, third) else {
        panic!()
    };
    assert_eq!(imported_terms, 1);
}

// ---------- B4 基准提交 ----------

#[test]
fn state_table_revisions_and_blobs() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    let r = h
        .app
        .commit_baseline(&a, verify(0, tags(&["1girl"])))
        .unwrap();
    assert_eq!((r.changed, r.revision), (true, 1));
    let (b, _) = baseline(&h, &a);
    assert_eq!(
        (b.review_state, b.protected),
        (ReviewState::Verified, false)
    );
    // verified 上的修改记为 edit
    h.app
        .commit_baseline(&a, verify(1, tags(&["1girl", "solo"])))
        .unwrap();
    // 存草稿：verified 人工降级为 protected 的 draft
    h.app
        .commit_baseline(&a, save_draft(2, tags(&["1girl", "solo"])))
        .unwrap();
    let (b, _) = baseline(&h, &a);
    assert_eq!(
        (b.review_state, b.protected, b.revision),
        (ReviewState::Draft, true, 3)
    );
    // 回退到 1：内容为旧修订，状态 verified，revision 递增
    let r = h
        .app
        .commit_baseline(
            &a,
            BaselineCommitRequest::Revert {
                expected_revision: 3,
                to_revision: 1,
            },
        )
        .unwrap();
    assert_eq!(r.revision, 4);
    let (b, c) = baseline(&h, &a);
    assert_eq!(
        (b.review_state, c.tags.clone()),
        (ReviewState::Verified, vec!["1girl".to_string()])
    );
    // 清空：revision 也递增
    let r = h
        .app
        .commit_baseline(
            &a,
            BaselineCommitRequest::Clear {
                expected_revision: 4,
            },
        )
        .unwrap();
    assert_eq!(r.revision, 5);
    assert_eq!(baseline(&h, &a).0.review_state, ReviewState::Empty);
    assert_eq!(
        revision_actions(&h, &a),
        vec![
            RevisionAction::Verify,
            RevisionAction::Edit,
            RevisionAction::SaveDraft,
            RevisionAction::Revert,
            RevisionAction::Clear
        ]
    );
    // 相同内容的修订共用一个 blob（修订 1 与 4）
    let s = h.state();
    assert_eq!(
        s.revisions[&(a.clone(), 1)].content_hash,
        s.revisions[&(a.clone(), 4)].content_hash
    );
    // 空内容的确认结果为 empty（记为 clear）；空操作不产生修订
    let r = h.app.commit_baseline(&a, verify(5, tags(&[]))).unwrap();
    assert_eq!((r.changed, r.revision), (false, 5), "已是 empty，空操作");
    let r = h.app.commit_baseline(&a, verify(5, tags(&["x"]))).unwrap();
    let r2 = h
        .app
        .commit_baseline(&a, verify(r.revision, tags(&[" x "])))
        .unwrap();
    assert!(!r2.changed, "规范化后相同：空操作");
    let r3 = h
        .app
        .commit_baseline(&a, verify(r.revision, tags(&[])))
        .unwrap();
    assert_eq!(r3.revision, r.revision + 1);
    assert_eq!(
        h.state().revisions[&(a.clone(), r3.revision)].action,
        RevisionAction::Clear
    );
    // revert 的目标必须存在且小于当前修订
    for to in [0, r3.revision, r3.revision + 5] {
        assert!(matches!(
            h.app.commit_baseline(
                &a,
                BaselineCommitRequest::Revert {
                    expected_revision: r3.revision,
                    to_revision: to
                }
            ),
            Err(AppError::InvalidAt { path, .. }) if path == "to_revision"
        ));
    }
}

#[test]
fn normalization_conflicts_and_unknown_terms() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    let hair = create(&h, "long_hair");
    h.app
        .patch_term(
            hair,
            TermPatch {
                add_aliases: vec!["longhair".into()],
                ..Default::default()
            },
        )
        .unwrap();
    h.clear_events();
    let mut c = tags(&["  longhair ", "long_hair", "smile", "smile"]);
    c.nl = Some("   ".into());
    c.items = vec![BaselineItem {
        id: "it_1".into(),
        label: ItemLabel::Object,
        text: "x".into(),
        bbox: [-5.0, -2.0, 5.0, 2.004],
        terms: vec!["longhair".into()],
    }];
    h.app.commit_baseline(&a, verify(0, c)).unwrap();
    let (b, content) = baseline(&h, &a);
    assert_eq!(content.tags, vec!["long_hair", "smile"]);
    assert_eq!(content.nl, None);
    assert_eq!(content.items[0].terms, vec!["long_hair"]);
    assert_eq!(content.items[0].bbox[3], 2.0);
    let smile = h.term_id("smile").unwrap();
    assert_eq!(
        h.state().terms[&smile].category,
        TermCategory::Unknown,
        "词表外名称建为 unknown"
    );
    assert_eq!(b.term_ids, vec![hair, smile]);
    assert_eq!((h.usage(hair), h.usage(smile)), (1, 1));
    assert!(h.events().contains(&Event::TermsChanged));
    assert!(
        h.events()
            .contains(&Event::baseline_changed(vec![(a.clone(), 1)]))
    );

    // revision_conflict：不做任何修改
    let before = h.state();
    match h.app.commit_baseline(&a, verify(0, tags(&["other"]))) {
        Err(AppError::RevisionConflict { current }) => assert_eq!(current, 1),
        other => panic!("{other:?}"),
    }
    let after = h.state();
    assert_eq!(before.baselines, after.baselines);
    assert_eq!(before.terms.len(), after.terms.len(), "冲突时不新建词条");
    // 校验错误：同样不留下修改
    let mut bad = tags(&["a"]);
    bad.items = vec![BaselineItem {
        id: "it_1".into(),
        label: ItemLabel::Object,
        text: String::new(),
        bbox: [0.0, 0.0, 11.0, 1.0],
        terms: vec![],
    }];
    assert!(matches!(
        h.app.commit_baseline(&a, verify(1, bad)),
        Err(AppError::InvalidAt { path, .. }) if path == "content.items[0].bbox"
    ));
    assert_eq!(h.state().terms.len(), after.terms.len());
    // 回收站中的资源 → 409
    h.app.trash_assets(std::slice::from_ref(&a)).unwrap();
    assert!(matches!(
        h.app.commit_baseline(&a, verify(1, tags(&["x"]))),
        Err(AppError::Conflict(_))
    ));
    let missing = AssetId::parse(&"e".repeat(64)).unwrap();
    assert!(matches!(
        h.app.commit_baseline(&missing, verify(0, tags(&["x"]))),
        Err(AppError::NotFound(_))
    ));
}

/// 清空回收站：基准、修订、提议一并删除，词条 usage 减少，不再被引用的 blob 删除。
#[test]
fn purge_removes_baseline_data_and_unreferenced_blobs() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    let b = h.seed_asset(2);
    h.app
        .commit_baseline(&a, verify(0, tags(&["only_a", "shared"])))
        .unwrap();
    h.app
        .commit_baseline(&b, verify(0, tags(&["shared"])))
        .unwrap();
    no_autofill(&h);
    annotate(&h, std::slice::from_ref(&a), run(None, None));
    h.run_all();
    assert!(!proposals(&h, &a).is_empty());
    let only_a = h.term_id("only_a").unwrap();
    let shared = h.term_id("shared").unwrap();
    // 第一次提交后 revision 0 的空文档已回收：每个 blob 都被基准或修订引用
    let s = h.state();
    assert!(s.blobs.keys().all(|hash| {
        s.baselines.values().any(|b| &b.content_hash == hash)
            || s.revisions.values().any(|r| &r.content_hash == hash)
    }));
    let blobs_before = s.blobs.len();
    h.app.trash_assets(std::slice::from_ref(&a)).unwrap();
    assert_eq!(h.usage(only_a), 1, "回收站中的资源仍计入 usage");
    h.app.empty_trash().unwrap();
    h.run_all();
    let s = h.state();
    assert!(!s.baselines.contains_key(&a));
    assert!(s.revisions.keys().all(|(x, _)| x != &a));
    assert!(s.proposals.values().all(|p| p.asset_id != a));
    assert_eq!((h.usage(only_a), h.usage(shared)), (0, 1));
    assert_eq!(s.blobs.len(), blobs_before - 1, "a 的修订文档");
}

// ---------- B5 提议 ----------

/// verified 的基准只产生待审提议；提交时被内容满足的条目接受、reject 的条目拒绝，状态由条目推出。
#[test]
fn review_accepts_and_rejects_entries() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    h.app
        .commit_baseline(&a, verify(0, tags(&["1girl"])))
        .unwrap();
    annotate(&h, std::slice::from_ref(&a), run(None, None));
    h.run_all();
    let ps = proposals(&h, &a);
    let tag_p = ps
        .iter()
        .find(|p| p.kind == ProposalKind::Tags)
        .unwrap()
        .clone();
    let rating_p = ps
        .iter()
        .find(|p| p.kind == ProposalKind::Rating)
        .unwrap()
        .clone();
    let keys: Vec<&str> = tag_p.entries.iter().map(|e| e.key.as_str()).collect();
    assert_eq!(
        keys,
        vec!["add:alice", "add:solo", "add:long_hair"],
        "基准中已有的 1girl 不提"
    );
    assert_eq!(tag_p.status, ProposalStatus::Pending);
    assert_eq!(rating_p.entries[0].rating, Some(Rating::General));
    assert_eq!(baseline(&h, &a).0.revision, 1, "verified 不被自动填充");

    let reject = |p: &descrit_domain::Proposal, keys: &[&str]| ProposalRejection {
        proposal_id: p.id,
        keys: keys.iter().map(|s| s.to_string()).collect(),
    };
    let commit = |content: BaselineContent, rejects: Vec<ProposalRejection>| {
        h.app.commit_baseline(
            &a,
            BaselineCommitRequest::Verify {
                expected_revision: 1,
                content,
                reject: rejects,
            },
        )
    };
    // 三种 400：提议不属于该资源、key 不存在、拒绝的条目被内容满足
    let other = h.seed_asset(2);
    annotate(&h, std::slice::from_ref(&other), run(None, None));
    h.run_all();
    let foreign = proposals(&h, &other)[0].clone();
    assert!(matches!(
        commit(tags(&["1girl"]), vec![reject(&foreign, &["add:solo"])]),
        Err(AppError::InvalidAt { path, .. }) if path == "reject[0].proposal_id"
    ));
    assert!(matches!(
        commit(tags(&["1girl"]), vec![reject(&tag_p, &["add:nope"])]),
        Err(AppError::InvalidAt { path, .. }) if path == "reject[0].keys[0]"
    ));
    assert!(matches!(
        commit(tags(&["1girl", "solo"]), vec![reject(&tag_p, &["add:solo"])]),
        Err(AppError::InvalidAt { path, .. }) if path == "reject[0].keys[0]"
    ));
    assert_eq!(
        proposals(&h, &a)[0].status,
        ProposalStatus::Pending,
        "400 不留下修改"
    );

    // 接受 alice（写进内容）、拒绝 solo，long_hair 保持 open
    let r = commit(
        tags(&["1girl", "alice"]),
        vec![reject(&tag_p, &["add:solo"])],
    )
    .unwrap();
    let p = h.state().proposals[&tag_p.id].clone();
    let res: Vec<_> = p
        .entries
        .iter()
        .map(|e| (e.key.as_str(), e.resolution))
        .collect();
    use descrit_domain::EntryResolution::*;
    assert_eq!(
        res,
        vec![
            ("add:alice", Accepted),
            ("add:solo", Rejected),
            ("add:long_hair", Open)
        ]
    );
    assert_eq!(p.status, ProposalStatus::Pending);
    assert_eq!(
        h.state().revisions[&(a.clone(), r.revision)].proposal_ids,
        vec![tag_p.id],
        "修订记录有条目被接受的提议"
    );
    // 相同 provider_version 与参数再跑：已拒绝的 solo 不再提出，剩下的 long_hair 与待审提议相同 → unchanged
    let n = proposals(&h, &a).len();
    let same = annotate(
        &h,
        std::slice::from_ref(&a),
        run(Some(vec![ProposalKind::Tags]), None),
    );
    h.run_all();
    assert!(matches!(
        result(&h, same),
        JobResult::Annotate {
            unchanged: 1,
            proposed: 0,
            ..
        }
    ));
    assert_eq!(proposals(&h, &a).len(), n);
    assert_eq!(
        h.state().proposals[&tag_p.id].status,
        ProposalStatus::Pending
    );
    // 阈值改变：旧提议被替代；参数不同，不沿用拒绝
    let lower = annotate(
        &h,
        std::slice::from_ref(&a),
        run(Some(vec![ProposalKind::Tags]), Some(0.1)),
    );
    h.run_all();
    assert!(matches!(
        result(&h, lower),
        JobResult::Annotate { proposed: 1, .. }
    ));
    assert_eq!(
        h.state().proposals[&tag_p.id].status,
        ProposalStatus::Superseded
    );
    let p2 = proposals(&h, &a).into_iter().next_back().unwrap();
    let keys: Vec<&str> = p2.entries.iter().map(|e| e.key.as_str()).collect();
    assert_eq!(
        keys,
        vec!["add:solo", "add:long_hair", "add:smile", "add:^_^"]
    );
    // 直接拒绝：不存在的 key 400；部分拒绝后仍是 pending；全部拒绝后为 rejected；再拒绝 409
    assert!(matches!(
        h.app.reject_proposal(p2.id, Some(vec!["add:zzz".into()])),
        Err(AppError::InvalidAt { path, .. }) if path == "keys[0]"
    ));
    h.app
        .reject_proposal(p2.id, Some(vec!["add:smile".into()]))
        .unwrap();
    assert_eq!(h.state().proposals[&p2.id].status, ProposalStatus::Pending);
    h.app.reject_proposal(p2.id, None).unwrap();
    assert_eq!(h.state().proposals[&p2.id].status, ProposalStatus::Rejected);
    assert!(matches!(
        h.app.reject_proposal(p2.id, None),
        Err(AppError::Conflict(_))
    ));
    assert!(
        h.events()
            .contains(&Event::proposals_changed(vec![a.clone()]))
    );
    h.app.reject_proposal(rating_p.id, None).unwrap();
    assert_eq!(
        h.state().proposals[&rating_p.id].status,
        ProposalStatus::Rejected
    );
    // 同样的参数再跑：全部条目已被拒绝 → unchanged
    let again = annotate(
        &h,
        std::slice::from_ref(&a),
        run(Some(vec![ProposalKind::Tags]), Some(0.1)),
    );
    h.run_all();
    assert!(matches!(
        result(&h, again),
        JobResult::Annotate {
            unchanged: 1,
            proposed: 0,
            ..
        }
    ));
    // 回退与清空：全部待审提议 superseded
    annotate(
        &h,
        std::slice::from_ref(&a),
        run(Some(vec![ProposalKind::Tags]), None),
    );
    h.run_all();
    let p3 = proposals(&h, &a).into_iter().next_back().unwrap();
    assert_eq!(p3.status, ProposalStatus::Pending);
    let rev = baseline(&h, &a).0.revision;
    h.app
        .commit_baseline(
            &a,
            BaselineCommitRequest::Clear {
                expected_revision: rev,
            },
        )
        .unwrap();
    assert_eq!(
        h.state().proposals[&p3.id].status,
        ProposalStatus::Superseded
    );
    assert!(
        proposals(&h, &a)
            .iter()
            .all(|p| p.status != ProposalStatus::Pending)
    );
}

// ---------- B6 标注任务 ----------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Prepared {
    Empty,
    Draft,
    Protected,
    Verified,
}

/// 基准状态 × 自动填充设置 × 类型的完整矩阵。
#[test]
fn annotate_matrix() {
    for state in [
        Prepared::Empty,
        Prepared::Draft,
        Prepared::Protected,
        Prepared::Verified,
    ] {
        for autofill in [true, false] {
            for kind in [ProposalKind::Tags, ProposalKind::Rating] {
                let case = format!("{state:?} autofill={autofill} {kind:?}");
                let h = Harness::new();
                let a = h.seed_asset(1);
                match state {
                    Prepared::Empty => {}
                    // 未保护的 draft：先用高阈值自动填充一次 tags
                    Prepared::Draft => {
                        annotate(
                            &h,
                            std::slice::from_ref(&a),
                            run(Some(vec![ProposalKind::Tags]), Some(0.95)),
                        );
                        h.run_all();
                        assert_eq!(baseline(&h, &a).0.review_state, ReviewState::Draft);
                    }
                    Prepared::Protected => {
                        h.app
                            .commit_baseline(&a, save_draft(0, tags(&["1girl"])))
                            .unwrap();
                    }
                    Prepared::Verified => {
                        h.app
                            .commit_baseline(&a, verify(0, tags(&["1girl"])))
                            .unwrap();
                    }
                }
                if !autofill {
                    no_autofill(&h);
                }
                let (before, _) = baseline(&h, &a);
                let job = annotate(&h, std::slice::from_ref(&a), run(Some(vec![kind]), None));
                h.run_all();
                let (after, content) = baseline(&h, &a);
                let latest = proposals(&h, &a).into_iter().next_back().unwrap();
                assert_eq!(latest.kind, kind, "{case}");
                let expect_fill = autofill && matches!(state, Prepared::Empty | Prepared::Draft);
                if expect_fill {
                    assert_eq!(after.revision, before.revision + 1, "{case}");
                    assert_eq!(
                        (after.review_state, after.protected),
                        (ReviewState::Draft, false),
                        "{case}"
                    );
                    let rev = &h.state().revisions[&(a.clone(), after.revision)];
                    assert_eq!(
                        (rev.action, rev.actor.as_str()),
                        (RevisionAction::AutoFill, PROVIDER_WD14),
                        "{case}"
                    );
                    assert_eq!(rev.proposal_ids, vec![latest.id], "{case}");
                    assert_eq!(latest.status, ProposalStatus::Applied, "{case}");
                    match kind {
                        ProposalKind::Tags => assert_eq!(
                            content.tags,
                            vec!["alice", "1girl", "solo", "long_hair"],
                            "{case}"
                        ),
                        _ => assert_eq!(content.rating, Some(Rating::General), "{case}"),
                    }
                    assert!(
                        matches!(
                            result(&h, job),
                            JobResult::Annotate {
                                auto_filled: 1,
                                proposed: 0,
                                ..
                            }
                        ),
                        "{case}"
                    );
                } else {
                    assert_eq!(after.revision, before.revision, "{case}");
                    assert_eq!(
                        (after.review_state, after.protected),
                        (before.review_state, before.protected),
                        "{case}"
                    );
                    assert_eq!(latest.status, ProposalStatus::Pending, "{case}");
                    assert_eq!(latest.base_revision, before.revision, "{case}");
                    assert!(
                        matches!(
                            result(&h, job),
                            JobResult::Annotate {
                                auto_filled: 0,
                                proposed: 1,
                                ..
                            }
                        ),
                        "{case}"
                    );
                }
            }
        }
    }
}

/// 两种类型都自动填充时合并为一个 auto_fill 修订；结果计数；替换后不变时不写修订。
#[test]
fn one_auto_fill_revision_per_asset_and_counts() {
    let h = Harness::new();
    let assets: Vec<AssetId> = (1..=3).map(|n| h.seed_asset(n)).collect();
    let job = annotate(&h, &assets, run(None, None));
    h.run_all();
    for a in &assets {
        assert_eq!(revision_actions(&h, a), vec![RevisionAction::AutoFill]);
        let (_, c) = baseline(&h, a);
        assert_eq!((c.tags.len(), c.rating), (4, Some(Rating::General)));
    }
    assert_eq!(
        result(&h, job),
        JobResult::Annotate {
            auto_filled: 6,
            proposed: 0,
            unchanged: 0,
            failed: 0,
            new_terms: 0,
            imported_terms: 7
        }
    );
    // 再跑一次：替换后内容不变，不写修订、不建提议
    let n = h.state().proposals.len();
    let again = annotate(&h, &assets, run(None, None));
    h.run_all();
    assert!(matches!(
        result(&h, again),
        JobResult::Annotate {
            auto_filled: 0,
            unchanged: 6,
            ..
        }
    ));
    assert_eq!(h.state().proposals.len(), n);
    assert!(assets.iter().all(|a| revision_actions(&h, a).len() == 1));
    let job = &h.state().jobs[&again];
    assert_eq!(
        (job.subject.as_deref(), job.resource_class),
        (Some(TEST_MODEL), ResourceClass::Cpu)
    );
}

/// 取消、续跑与重试都不产生重复的修订或提议；回收站中的资源为不可重试的失败项。
#[test]
fn cancel_resume_retry_and_trashed_assets() {
    let h = Harness::new();
    let assets: Vec<AssetId> = (1..=4).map(|n| h.seed_asset(n)).collect();
    // 续跑：处理两项后「重启」
    let job = annotate(&h, &assets, run(None, None));
    assert_eq!(
        h.app.claim_next_job(&[ResourceClass::Cpu]).unwrap(),
        Some(job)
    );
    for _ in 0..3 {
        assert!(matches!(
            h.app.run_job_step(job).unwrap(),
            Step::Continue(_)
        ));
    }
    h.app.recover_jobs().unwrap();
    h.run_all();
    assert_eq!(h.state().jobs[&job].status, JobStatus::Done);
    for a in &assets {
        assert_eq!(revision_actions(&h, a).len(), 1, "每个资源恰好一个修订");
        assert_eq!(proposals(&h, a).len(), 2, "tags 与 rating 各一条 applied");
    }
    assert!(matches!(
        result(&h, job),
        JobResult::Annotate {
            auto_filled: 8,
            imported_terms: 7,
            ..
        }
    ));

    // 取消：当前项处理完后取消，其余为 skipped
    let more: Vec<AssetId> = (10..=13).map(|n| h.seed_asset(n)).collect();
    let job = annotate(&h, &more, run(None, None));
    h.app.claim_next_job(&[ResourceClass::Cpu]).unwrap();
    h.app.run_job_step(job).unwrap(); // 准备
    h.app.run_job_step(job).unwrap(); // 第 1 项
    h.app.cancel_job(job).unwrap();
    assert_eq!(
        h.app.run_job_step(job).unwrap(),
        Step::Finished(JobStatus::Cancelled)
    );
    let j = h.state().jobs[&job].clone();
    assert_eq!((j.done, j.skipped), (1, 3));

    // 回收站中的资源：不可重试的失败项 not_found；推理失败：可重试，重试后不重复
    let x = h.seed_asset(20);
    let y = h.seed_asset(21);
    let job = annotate(&h, &[x.clone(), y.clone()], run(None, None));
    h.app.trash_assets(std::slice::from_ref(&x)).unwrap();
    h.models.update(|m| m.fail_infer = true);
    h.run_all();
    let items = h.state().items[&job].clone();
    let codes: Vec<_> = items
        .iter()
        .map(|i| i.error.as_ref().map(|e| e.code))
        .collect();
    assert_eq!(
        codes,
        vec![Some(ErrorCode::NotFound), Some(ErrorCode::Internal)]
    );
    h.models.update(|m| m.fail_infer = false);
    h.app.retry_job(job).unwrap();
    h.run_all();
    let items = h.state().items[&job].clone();
    assert_eq!(items[0].status, ItemStatus::Failed, "not_found 不可重试");
    assert_eq!(items[1].status, ItemStatus::Done);
    assert_eq!(revision_actions(&h, &y).len(), 1);
    assert!(
        matches!(h.app.retry_job(job), Err(AppError::Conflict(_))),
        "只剩不可重试的失败项"
    );
}

/// 提交时模型不可用 → 409；执行时才变为不可用 → 任务整体 failed（model_unavailable）；标签表无法读取同样。
#[test]
fn model_unavailable_at_submit_or_run_time() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    h.models
        .update(|m| m.runtime.problem = Some(ModelProblem::RuntimeMissing));
    match h.app.annotate(AnnotateRequest {
        assets: vec![a.clone()],
        runs: vec![run(None, None)],
    }) {
        Err(AppError::ModelUnavailable { problem, .. }) => {
            assert_eq!(problem, ModelProblem::RuntimeMissing)
        }
        other => panic!("{other:?}"),
    }
    h.models.update(|m| m.runtime.problem = None);
    assert!(matches!(
        h.app.annotate(AnnotateRequest {
            assets: vec![a.clone()],
            runs: vec![RunRequest {
                model_id: "missing".into(),
                ..run(None, None)
            }],
        }),
        Err(AppError::NotFound(_))
    ));
    for (bad, path) in [
        (
            RunRequest {
                general_threshold: Some(1.0),
                ..run(None, None)
            },
            "runs[0].general_threshold",
        ),
        (run(Some(vec![]), None), "runs[0].kinds"),
        (
            run(Some(vec![ProposalKind::Tags, ProposalKind::Tags]), None),
            "runs[0].kinds",
        ),
        (run(Some(vec![ProposalKind::Nl]), None), "runs[0].kinds"),
    ] {
        assert!(
            matches!(
                h.app.annotate(AnnotateRequest { assets: vec![a.clone()], runs: vec![bad] }),
                Err(AppError::InvalidAt { path: p, .. }) if p == path
            ),
            "{path}"
        );
    }
    assert!(matches!(
        h.app.annotate(AnnotateRequest { assets: vec![a.clone()], runs: vec![run(None, None), run(None, None)] }),
        Err(AppError::InvalidAt { path, .. }) if path == "runs[1].provider"
    ));
    // 没有资源：任务立即 done
    let empty = h
        .app
        .annotate(AnnotateRequest {
            assets: vec![],
            runs: vec![run(None, None)],
        })
        .unwrap();
    assert_eq!(h.state().jobs[&empty].status, JobStatus::Done);
    assert_eq!(h.state().jobs[&empty].total, Some(0));

    let job = annotate(&h, std::slice::from_ref(&a), run(None, None));
    h.models
        .update(|m| m.fail_session = Some(ModelProblem::LoadFailed));
    h.run_all();
    let j = h.state().jobs[&job].clone();
    assert_eq!(j.status, JobStatus::Failed);
    assert_eq!(j.error.unwrap().code, ErrorCode::ModelUnavailable);
    // 整体失败的任务可以重试
    h.models.update(|m| m.fail_session = None);
    h.app.retry_job(job).unwrap();
    h.run_all();
    assert_eq!(h.state().jobs[&job].status, JobStatus::Done);

    let job = annotate(&h, std::slice::from_ref(&a), run(None, None));
    h.models.update(|m| m.fail_tag_table = true);
    h.run_all();
    assert_eq!(
        h.state().jobs[&job].error.as_ref().unwrap().code,
        ErrorCode::ModelUnavailable
    );
}

/// annotate 之间互斥，与导入不互斥；清空回收站与一切任务互斥。
#[test]
fn annotate_jobs_are_mutually_exclusive() {
    let h = Harness::with_models(FakeModels::with_models(vec![fake_model(
        TEST_MODEL,
        &[("1girl", TagCategory::General, 0.9)],
        descrit_domain::RatingScores {
            general: 0.9,
            sensitive: 0.0,
            questionable: 0.0,
            explicit: 0.0,
        },
    )]));
    let a = h.seed_asset(1);
    const CPU: &[ResourceClass] = &[ResourceClass::Cpu];
    let first = annotate(&h, std::slice::from_ref(&a), run(None, None));
    let second = annotate(&h, std::slice::from_ref(&a), run(None, None));
    h.add_file("/roots/a/x.png", png_bytes(99));
    let import = h
        .app
        .import_paths(&["/roots/a".into()], true, None)
        .unwrap();
    assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(first));
    assert_eq!(
        h.app.claim_next_job(CPU).unwrap(),
        Some(import),
        "导入越过等待中的标注任务"
    );
    assert_eq!(h.app.claim_next_job(CPU).unwrap(), None, "标注任务之间互斥");
    while let Step::Continue(_) = h.app.run_job_step(first).unwrap() {}
    assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(second));
    let purge = h.app.empty_trash().unwrap();
    let later = annotate(&h, std::slice::from_ref(&a), run(None, None));
    while let Step::Continue(_) = h.app.run_job_step(second).unwrap() {}
    while let Step::Continue(_) = h.app.run_job_step(import).unwrap() {}
    assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(purge));
    assert_eq!(
        h.app.claim_next_job(CPU).unwrap(),
        None,
        "排在清空回收站之后的任务等待"
    );
    while let Step::Continue(_) = h.app.run_job_step(purge).unwrap() {}
    assert_eq!(h.app.claim_next_job(CPU).unwrap(), Some(later));
}

/// GPU 执行提供方：任务的资源类为 gpu。
#[test]
fn resource_class_follows_the_execution_provider() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    h.models
        .update(|m| m.runtime.active = Some(descrit_domain::ExecutionProvider::Cuda));
    let job = annotate(&h, std::slice::from_ref(&a), run(None, None));
    assert_eq!(h.state().jobs[&job].resource_class, ResourceClass::Gpu);
    assert_eq!(h.app.claim_next_job(&[ResourceClass::Cpu]).unwrap(), None);
    assert_eq!(
        h.app.claim_next_job(&[ResourceClass::Gpu]).unwrap(),
        Some(job)
    );
}

/// 测试推理：不写入任何提议或基准；高于默认阈值的标签按置信度降序。
#[test]
fn test_model_returns_tags_above_default_thresholds() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    let t = h.app.test_model(TEST_MODEL, Some(&a)).unwrap();
    let names: Vec<&str> = t.tags.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["1girl", "alice", "solo", "long_hair"]);
    assert_eq!((t.rating, t.load_ms), (Rating::General, 12.5));
    let again = h.app.test_model(TEST_MODEL, None).unwrap();
    assert_eq!(again.load_ms, 0.0, "已常驻");
    assert!(h.state().proposals.is_empty() && h.state().revisions.is_empty());
    assert!(matches!(
        h.app.test_model("nope", None),
        Err(AppError::NotFound(_))
    ));
    let missing = AssetId::parse(&"e".repeat(64)).unwrap();
    assert!(matches!(
        h.app.test_model(TEST_MODEL, Some(&missing)),
        Err(AppError::NotFound(_))
    ));
    h.models
        .update(|m| m.runtime.problem = Some(ModelProblem::RuntimeIncompatible));
    assert!(matches!(
        h.app.test_model(TEST_MODEL, None),
        Err(AppError::ModelUnavailable { .. })
    ));
}

#[test]
fn settings_accept_only_supported_providers() {
    let h = Harness::new();
    let s = h
        .app
        .patch_settings(AutofillPatch {
            tags: Some(None),
            ..Default::default()
        })
        .unwrap();
    assert_eq!((s.tags, s.rating.as_deref()), (None, Some(PROVIDER_WD14)));
    for (patch, path) in [
        (
            AutofillPatch {
                nl: Some(Some(PROVIDER_WD14.into())),
                ..Default::default()
            },
            "autofill.nl",
        ),
        (
            AutofillPatch {
                tags: Some(Some("plugin:x".into())),
                ..Default::default()
            },
            "autofill.tags",
        ),
    ] {
        assert!(
            matches!(h.app.patch_settings(patch), Err(AppError::InvalidAt { path: p, .. }) if p == path)
        );
    }
    assert!(h.events().contains(&Event::SettingsChanged));
}

/// 带 ID 列表的事件超过 1000 项时发送空数组（客户端整体刷新）。
#[test]
fn id_list_events_overflow_to_empty_arrays() {
    let ids: Vec<AssetId> = (0..=1000u32)
        .map(|i| AssetId::parse(&format!("{i:064x}")).unwrap())
        .collect();
    assert_eq!(
        Event::assets_changed(ids.clone()),
        Event::AssetsChanged(vec![])
    );
    assert_eq!(
        Event::proposals_changed(ids.clone()),
        Event::ProposalsChanged(vec![])
    );
    assert_eq!(
        Event::baseline_changed(ids.iter().map(|i| (i.clone(), 1)).collect()),
        Event::BaselineChanged(vec![])
    );
    let Event::ProposalsChanged(kept) = Event::proposals_changed(ids[..1000].to_vec()) else {
        panic!()
    };
    assert_eq!(kept.len(), 1000, "恰好 1000 项时照常发送");
}
