//! M2b 用例测试（端口的内存实现、假模型）：问题队列的条件维护与动作、实体。真实 SQLite 上的同类场景
//! 在 descrit-server 的 `contract_issues` 与 `contract_entities` 中。

use std::collections::BTreeMap;

use descrit_domain::{
    AssetId, EntityId, EntityKind, Issue, IssueKind, IssueStatus, IssueSubject, ProposalKind,
    ReferenceCategory, ResolvedBy, ReviewState, TermCategory, TermId,
};

use crate::m2b_tests::{csv_import, term, vocabularies};
use crate::testing::{Harness, TEST_MODEL};
use crate::{
    AnnotateRequest, AppError, BaselineCommitRequest, EntityCreate, EntityPatch, Event,
    IssueSelection, MemberRef, ReferencePatch, RunRequest, TermPatch,
};

fn commit(h: &Harness, asset: &AssetId, req: impl FnOnce(u64) -> BaselineCommitRequest) {
    let rev = h.state().baselines[asset].revision;
    h.app.commit_baseline(asset, req(rev)).unwrap();
}

fn verify(h: &Harness, asset: &AssetId, tags: &[&str]) {
    commit(h, asset, |rev| BaselineCommitRequest::Verify {
        expected_revision: rev,
        content: content(tags),
        reject: vec![],
        accept: vec![],
    });
}

fn save_draft(h: &Harness, asset: &AssetId, tags: &[&str]) {
    commit(h, asset, |rev| BaselineCommitRequest::SaveDraft {
        expected_revision: rev,
        content: content(tags),
        reject: vec![],
        accept: vec![],
    });
}

fn content(tags: &[&str]) -> descrit_domain::BaselineContent {
    descrit_domain::BaselineContent {
        tags: tags.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

/// 只提议 tags（verified 的资源不自动填充）；阈值不同时是新的一次运行（不沿用上次拒绝的条目）。
fn annotate(h: &Harness, asset: &AssetId, threshold: f64) {
    h.app
        .annotate(AnnotateRequest {
            assets: vec![asset.clone()],
            runs: vec![
                RunRequest {
                    provider: descrit_domain::PROVIDER_WD14.into(),
                    model_id: TEST_MODEL.into(),
                    kinds: Some(vec![ProposalKind::Tags]),
                    general_threshold: Some(threshold),
                    character_threshold: None,
                }
                .into(),
            ],
        })
        .unwrap();
    h.run_all();
}

/// 该主题的全部问题，按创建顺序。
fn issues_of(h: &Harness, kind: IssueKind, subject: &IssueSubject) -> Vec<Issue> {
    let mut v: Vec<Issue> = h
        .state()
        .issues
        .into_values()
        .filter(|i| i.kind == kind && &i.subject == subject)
        .collect();
    v.sort_by_key(|i| (i.created_at, i.id));
    v
}

/// 该主题各问题的 (status, current, resolved_by)。
fn states(
    h: &Harness,
    kind: IssueKind,
    subject: &IssueSubject,
) -> Vec<(IssueStatus, bool, Option<ResolvedBy>)> {
    issues_of(h, kind, subject)
        .iter()
        .map(|i| (i.status, i.current, i.resolved_by))
        .collect()
}

const OPEN: (IssueStatus, bool, Option<ResolvedBy>) = (IssueStatus::Open, true, None);
const SYSTEM: (IssueStatus, bool, Option<ResolvedBy>) =
    (IssueStatus::Resolved, false, Some(ResolvedBy::System));
const DISMISSED: (IssueStatus, bool, Option<ResolvedBy>) = (IssueStatus::Dismissed, true, None);
const DISMISSED_GONE: (IssueStatus, bool, Option<ResolvedBy>) =
    (IssueStatus::Dismissed, false, None);

fn pending_ids(h: &Harness, asset: &AssetId) -> Vec<descrit_domain::ProposalId> {
    h.state()
        .proposals
        .values()
        .filter(|p| &p.asset_id == asset && p.status == descrit_domain::ProposalStatus::Pending)
        .map(|p| p.id)
        .collect()
}

/// pending_proposals 的每个触发点（内存端口）：标注任务的一项、直接拒绝、人工提交（接受 / 改为草稿）、
/// 移入与移出回收站、清空回收站。open_issues 随 open 问题增减。
#[test]
fn pending_proposals_follow_every_trigger() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    let s = IssueSubject::Asset(a.clone());
    let kind = IssueKind::PendingProposals;
    verify(&h, &a, &["1girl"]);
    assert!(issues_of(&h, kind, &s).is_empty(), "没有待审提议");

    // 标注任务：verified 的资源只产生提议 → 打开（任务中的事件由调度器合并推送，见服务端的场景）
    annotate(&h, &a, 0.5);
    assert_eq!(states(&h, kind, &s), [OPEN]);
    assert_eq!(h.state().baselines[&a].open_issues, 1);
    // 再次标注、提议不变：问题不变
    annotate(&h, &a, 0.5);
    assert_eq!(states(&h, kind, &s), [OPEN]);

    // 直接拒绝最后一条待审提议 → 解决
    for p in pending_ids(&h, &a) {
        h.app.reject_proposal(p, None).unwrap();
    }
    assert_eq!(states(&h, kind, &s), [SYSTEM]);
    assert_eq!(h.state().baselines[&a].open_issues, 0);

    // 条件再次出现：开一个新问题；人工提交接受全部条目 → 解决
    annotate(&h, &a, 0.6);
    assert_eq!(states(&h, kind, &s), [SYSTEM, OPEN]);
    verify(&h, &a, &["1girl", "solo", "long_hair", "alice"]);
    assert!(pending_ids(&h, &a).is_empty());
    assert_eq!(states(&h, kind, &s), [SYSTEM, SYSTEM]);

    // 移入回收站 → 解决；移出 → 新问题
    annotate(&h, &a, 0.1);
    assert_eq!(states(&h, kind, &s).last(), Some(&OPEN));
    h.app.trash_assets(std::slice::from_ref(&a)).unwrap();
    assert_eq!(states(&h, kind, &s).last(), Some(&SYSTEM));
    h.app.restore_assets(std::slice::from_ref(&a)).unwrap();
    assert_eq!(states(&h, kind, &s).len(), 4);
    assert_eq!(states(&h, kind, &s).last(), Some(&OPEN));

    // 存草稿（状态不再是 verified）→ 解决；草稿上的待审提议不开问题
    save_draft(&h, &a, &["1girl"]);
    assert_eq!(h.state().baselines[&a].review_state, ReviewState::Draft);
    assert_eq!(states(&h, kind, &s).last(), Some(&SYSTEM));
    annotate(&h, &a, 0.05);
    assert_eq!(states(&h, kind, &s).len(), 4, "draft 的资源不开问题");

    // 清空回收站：删除该资源的问题
    h.app.trash_assets(std::slice::from_ref(&a)).unwrap();
    h.app.empty_trash().unwrap();
    h.run_all();
    assert!(issues_of(&h, kind, &s).is_empty());
}

/// 忽略之后条件消失：保持 dismissed（不再是 current）；条件再次出现时开一个新问题。reopen 只对条件仍成立
/// 的 dismissed 问题；resolve 对自动问题不做任何事。
#[test]
fn dismissed_issues_and_action_scope() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    let s = IssueSubject::Asset(a.clone());
    let kind = IssueKind::PendingProposals;
    verify(&h, &a, &["1girl"]);
    annotate(&h, &a, 0.5);
    let first = issues_of(&h, kind, &s)[0].id;
    let ids = IssueSelection::Ids(vec![first]);

    assert_eq!(
        h.app.resolve_issues(&ids).unwrap(),
        0,
        "自动问题不能手动解决"
    );
    assert_eq!(h.app.reopen_issues(&ids).unwrap(), 0, "不是 dismissed");
    h.clear_events();
    assert_eq!(h.app.dismiss_issues(&ids).unwrap(), 1);
    assert_eq!(states(&h, kind, &s), [DISMISSED]);
    assert_eq!(h.state().baselines[&a].open_issues, 0, "dismissed 不计入");
    assert!(h.events().contains(&Event::IssuesChanged));
    assert!(h.events().contains(&Event::assets_changed(vec![a.clone()])));
    assert!(h.events().contains(&Event::LibraryChanged));
    assert_eq!(h.app.dismiss_issues(&ids).unwrap(), 0, "已是 dismissed");
    // 条件仍成立：可以重新打开
    assert_eq!(h.app.reopen_issues(&ids).unwrap(), 1);
    assert_eq!(states(&h, kind, &s), [OPEN]);
    assert_eq!(h.app.dismiss_issues(&ids).unwrap(), 1);

    // 条件消失：保持 dismissed，不再是 current（updated_at 不变：界面上看不到变化）；不能重新打开
    let before = h.state().issues[&first].clone();
    h.advance(1_000);
    for p in pending_ids(&h, &a) {
        h.app.reject_proposal(p, None).unwrap();
    }
    assert_eq!(states(&h, kind, &s), [DISMISSED_GONE]);
    let after = h.state().issues[&first].clone();
    assert_eq!(
        after,
        descrit_domain::Issue {
            current: false,
            ..before
        },
        "只有 current 改变"
    );
    assert_eq!(h.app.reopen_issues(&ids).unwrap(), 0);
    // 条件再次出现：新问题；旧的仍是 dismissed
    annotate(&h, &a, 0.6);
    assert_eq!(states(&h, kind, &s), [DISMISSED_GONE, OPEN]);
    assert_eq!(
        h.app.reopen_issues(&ids).unwrap(),
        0,
        "已有新的 current 问题"
    );

    // 筛选选择：一个事务内处理全部；不可能转换的状态不读
    let b = h.seed_asset(2);
    verify(&h, &b, &["1girl"]);
    annotate(&h, &b, 0.5);
    let open = IssueSelection::Filter {
        kinds: vec![],
        status: IssueStatus::Open,
    };
    assert_eq!(h.app.dismiss_issues(&open).unwrap(), 2);
    let dismissed = |kinds: Vec<IssueKind>| IssueSelection::Filter {
        kinds,
        status: IssueStatus::Dismissed,
    };
    assert_eq!(
        h.app
            .reopen_issues(&dismissed(vec![IssueKind::UnknownTerms]))
            .unwrap(),
        0,
        "类型不符"
    );
    assert_eq!(h.app.resolve_issues(&dismissed(vec![])).unwrap(), 0);
    assert_eq!(
        h.app.reopen_issues(&dismissed(vec![])).unwrap(),
        2,
        "条件不再成立的那个不重新打开"
    );
    assert_eq!(
        h.app
            .dismiss_issues(&IssueSelection::Filter {
                kinds: vec![],
                status: IssueStatus::Resolved,
            })
            .unwrap(),
        0
    );
    // 不存在的 ID 忽略
    assert_eq!(
        h.app
            .dismiss_issues(&IssueSelection::Ids(vec![descrit_domain::IssueId(
                ulid::Ulid(1)
            )]))
            .unwrap(),
        0
    );
}

/// unknown_terms 的每个触发点（内存端口）：提交新建 unknown 词条、`PATCH /api/terms` 改分类、提交去掉词条
/// （usage 降为 0）、自动填充新建 unknown 词条、参考词库的导入 / 启用 / 映射 / 排序 / 模型登记（unknown
/// 的补全）、清空回收站。
#[test]
fn unknown_terms_follow_every_trigger() {
    let h = Harness::new();
    let kind = IssueKind::UnknownTerms;
    let on = |t: TermId| IssueSubject::Term(t);
    let a = h.seed_asset(1);

    // 提交：不在任何参考词库中的名称新建为 unknown（usage 1）→ 打开
    verify(&h, &a, &["mystery", "1girl"]);
    let mystery = h.term_id("mystery").unwrap();
    assert_eq!(states(&h, kind, &on(mystery)), [OPEN]);
    assert!(issues_of(&h, kind, &on(h.term_id("1girl").unwrap())).is_empty());
    // 新建但没有使用的 unknown 词条不开问题
    let idle = term(&h, "idle", TermCategory::Unknown);
    assert!(issues_of(&h, kind, &on(idle)).is_empty());

    // PATCH 改分类 → 解决；改回 unknown → 新问题
    let set = |t: TermId, c: TermCategory| {
        h.app
            .patch_term(
                t,
                TermPatch {
                    category: Some(c),
                    ..Default::default()
                },
            )
            .unwrap()
    };
    set(mystery, TermCategory::General);
    assert_eq!(states(&h, kind, &on(mystery)), [SYSTEM]);
    set(mystery, TermCategory::Unknown);
    assert_eq!(states(&h, kind, &on(mystery)), [SYSTEM, OPEN]);

    // 提交去掉它（usage 降为 0）→ 解决
    verify(&h, &a, &["1girl"]);
    assert_eq!(states(&h, kind, &on(mystery)), [SYSTEM, SYSTEM]);
    verify(&h, &a, &["1girl", "mystery"]);
    assert_eq!(states(&h, kind, &on(mystery)).len(), 3);

    // 导入参考词库（含 mystery，分类 0 → general）→ 补全 → 解决
    h.clear_events();
    h.app
        .import_reference_vocabulary(csv_import("tags", "mystery,0\n"))
        .unwrap();
    assert_eq!(h.state().terms[&mystery].category, TermCategory::General);
    assert_eq!(states(&h, kind, &on(mystery)).last(), Some(&SYSTEM));
    assert!(h.events().contains(&Event::IssuesChanged));

    // 启用：先停用的参考词库中有 riddle，启用后补全 → 解决
    let mut req = csv_import("off", "riddle,4\n");
    req.enabled = false;
    let off = h.app.import_reference_vocabulary(req).unwrap();
    verify(&h, &a, &["1girl", "mystery", "riddle"]);
    let riddle = h.term_id("riddle").unwrap();
    assert_eq!(states(&h, kind, &on(riddle)), [OPEN]);
    h.app
        .patch_reference_vocabulary(
            off,
            ReferencePatch {
                enabled: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(states(&h, kind, &on(riddle)), [SYSTEM]);

    // 映射：来源分类 7 原本没有映射（unknown），映射为 meta 后补全 → 解决
    let nine = h
        .app
        .import_reference_vocabulary(csv_import("nine", "puzzle,7\n"))
        .unwrap();
    verify(&h, &a, &["1girl", "mystery", "riddle", "puzzle"]);
    let puzzle = h.term_id("puzzle").unwrap();
    assert_eq!(states(&h, kind, &on(puzzle)), [OPEN]);
    h.app
        .patch_reference_vocabulary(
            nine,
            ReferencePatch {
                category_map: Some(BTreeMap::from([("7".into(), ReferenceCategory::Meta)])),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(states(&h, kind, &on(puzzle)), [SYSTEM]);

    // 排序：unknown 词条在已启用的参考词库中有具体分类、但还没有补全（直接写库）时，排序之后补全 → 解决
    let enigma = term(&h, "enigma", TermCategory::Unknown);
    verify(&h, &a, &["1girl", "enigma"]);
    assert_eq!(states(&h, kind, &on(enigma)), [OPEN]);
    let tags = vocabularies(&h)
        .into_iter()
        .find(|v| v.name == "tags")
        .unwrap();
    h.edit(|s| {
        let id = s.last_reference_term + 1;
        s.last_reference_term = id;
        let r = crate::ReferenceTermRecord {
            id: descrit_domain::ReferenceTermId(id),
            vocabulary: tags.id,
            name: "enigma".into(),
            source_category: "0".into(),
            count: None,
        };
        s.reference_terms.insert(r.id, r);
    });
    let order: Vec<_> = vocabularies(&h).iter().rev().map(|v| v.id).collect();
    h.app.order_reference_vocabularies(&order).unwrap();
    assert_eq!(states(&h, kind, &on(enigma)), [SYSTEM]);

    // 模型登记：标签表更新、新增的名称有分类 → 补全 → 解决
    let novel = term(&h, "novel_tag", TermCategory::Unknown);
    verify(&h, &a, &["1girl", "novel_tag"]);
    assert_eq!(states(&h, kind, &on(novel)), [OPEN]);
    h.models.update(|m| {
        let rating = m.models[TEST_MODEL].rating;
        let mut model = crate::testing::fake_model(
            TEST_MODEL,
            &[
                ("1girl", crate::TagCategory::General, 0.98),
                ("novel_tag", crate::TagCategory::General, 0.1),
            ],
            rating,
        );
        model.table.sha256 = "f".repeat(64);
        model.info.tags_sha256 = Some("f".repeat(64));
        m.models.insert(TEST_MODEL.into(), model);
    });
    h.app.rescan_models().unwrap();
    assert_eq!(h.state().terms[&novel].category, TermCategory::General);
    assert_eq!(states(&h, kind, &on(novel)), [SYSTEM]);

    // 清空回收站：只被回收站中的资源使用的 unknown 词条 → usage 降为 0 → 解决
    let lonely = term(&h, "lonely", TermCategory::Unknown);
    let b = h.seed_asset(3);
    verify(&h, &b, &["lonely"]);
    assert_eq!(states(&h, kind, &on(lonely)), [OPEN]);
    h.app.trash_assets(std::slice::from_ref(&b)).unwrap();
    assert_eq!(states(&h, kind, &on(lonely)), [OPEN], "usage 含回收站");
    h.app.empty_trash().unwrap();
    h.run_all();
    assert_eq!(states(&h, kind, &on(lonely)), [SYSTEM]);
    // 没有用到的 idle 始终没有问题
    assert!(issues_of(&h, kind, &on(idle)).is_empty());
}

/// 自动填充新建的 unknown 词条开问题（提交路径之外的另一条写入路径）。
#[test]
fn auto_fill_opens_unknown_terms() {
    let h = Harness::new();
    let model = vocabularies(&h)
        .into_iter()
        .find(|v| v.origin.model_id() == Some(TEST_MODEL))
        .unwrap()
        .id;
    // 映射中只有 4（整体替换，0 随之为 unknown）：自动填充新建的 general 标签都是 unknown
    h.app
        .patch_reference_vocabulary(
            model,
            ReferencePatch {
                category_map: Some(BTreeMap::from([("4".into(), ReferenceCategory::Character)])),
                ..Default::default()
            },
        )
        .unwrap();
    let a = h.seed_asset(1);
    h.app
        .annotate(AnnotateRequest {
            assets: vec![a.clone()],
            runs: vec![
                RunRequest {
                    provider: descrit_domain::PROVIDER_WD14.into(),
                    model_id: TEST_MODEL.into(),
                    kinds: Some(vec![ProposalKind::Tags]),
                    general_threshold: Some(0.5),
                    character_threshold: None,
                }
                .into(),
            ],
        })
        .unwrap();
    h.run_all();
    let s = h.state();
    let girl = h.term_id("1girl").unwrap();
    let alice = h.term_id("alice").unwrap();
    assert_eq!(s.terms[&girl].category, TermCategory::Unknown);
    assert_eq!(s.terms[&alice].category, TermCategory::Character);
    assert_eq!(
        states(&h, IssueKind::UnknownTerms, &IssueSubject::Term(girl)),
        [OPEN]
    );
    assert!(issues_of(&h, IssueKind::UnknownTerms, &IssueSubject::Term(alice)).is_empty());
}

// ---------- 实体 ----------

fn create(
    h: &Harness,
    kind: EntityKind,
    name: &str,
    terms: &[TermId],
    intrinsics: &[TermId],
) -> Result<EntityId, AppError> {
    h.app.create_entity(EntityCreate {
        kind,
        name: name.into(),
        note: None,
        terms: terms.to_vec(),
        intrinsics: intrinsics.to_vec(),
    })
}

fn path(r: Result<impl std::fmt::Debug, AppError>) -> String {
    match r {
        Err(AppError::InvalidAt { path, .. }) => path,
        other => panic!("expected 400 with a path, got {other:?}"),
    }
}

fn linked(r: Result<impl std::fmt::Debug, AppError>) -> EntityId {
    match r {
        Err(AppError::EntityConflict { entity, .. }) => entity,
        other => panic!("expected 409 with details.entity_id, got {other:?}"),
    }
}

/// 实体（内存端口）：kind 与分类的对应（400）、已关联到其它实体（409，details.entity_id）、固有属性不得
/// 含身份词条、名称唯一、整体替换、PATCH /api/terms 改已关联词条的分类（409）、等价与实体的双向检查、删除后
/// 词条与基准不变。
#[test]
fn entity_rules() {
    let h = Harness::new();
    let alice = term(&h, "alice", TermCategory::Character);
    let alice2 = term(&h, "alice_(alt)", TermCategory::Character);
    let bob = term(&h, "bob", TermCategory::Character);
    let hat = term(&h, "hat", TermCategory::General);
    let dress = term(&h, "dress", TermCategory::General);
    let old = term(&h, "old_hat", TermCategory::General);
    h.app
        .patch_term(
            old,
            TermPatch {
                deprecated: Some(true),
                ..Default::default()
            },
        )
        .unwrap();

    // kind 与分类不对应：400（details.path）
    assert_eq!(
        path(create(&h, EntityKind::Object, "x", &[alice], &[])),
        "terms[0]"
    );
    assert_eq!(
        path(create(&h, EntityKind::Artist, "x", &[hat], &[])),
        "terms[0]"
    );
    assert_eq!(
        path(create(&h, EntityKind::Character, "x", &[TermId(999)], &[])),
        "terms[0]"
    );
    assert_eq!(
        path(create(&h, EntityKind::Character, "x", &[alice], &[alice])),
        "intrinsics[0]"
    );
    assert_eq!(
        path(create(
            &h,
            EntityKind::Character,
            "x",
            &[alice],
            &[TermId(999)]
        )),
        "intrinsics[0]"
    );
    assert_eq!(
        path(create(&h, EntityKind::Character, " ", &[], &[])),
        "name"
    );
    assert!(h.state().entities.is_empty());

    // 新建：固有属性可以是任意分类、可以已弃用（含别的实体的身份词条）
    h.clear_events();
    let e = create(
        &h,
        EntityKind::Character,
        " Alice ",
        &[alice, alice2],
        &[hat, old, bob],
    )
    .unwrap();
    let s = h.state();
    assert_eq!(s.entities[&e].name, "Alice");
    assert_eq!(s.terms[&alice].entity, Some(e));
    assert_eq!(s.terms[&alice2].entity, Some(e));
    assert_eq!(s.intrinsics.iter().filter(|(x, _)| *x == e).count(), 3);
    assert_eq!(
        h.events(),
        [Event::EntitiesChanged, Event::TermsChanged],
        "Term.entity 随之变化"
    );

    // 已关联到其它实体：409，details.entity_id
    assert_eq!(
        linked(create(&h, EntityKind::Character, "Other", &[alice], &[])),
        e
    );
    // 同一 kind 同名 409；不同 kind 可以同名
    assert!(matches!(
        create(&h, EntityKind::Character, "Alice", &[], &[]),
        Err(AppError::Conflict(_))
    ));
    let obj = create(&h, EntityKind::Object, "Alice", &[hat], &[]).unwrap();

    // PATCH /api/terms：改已关联词条的分类、使它不再对应 → 409；改为同一分类可以
    let recategorize = |t: TermId, c: TermCategory| {
        h.app.patch_term(
            t,
            TermPatch {
                category: Some(c),
                ..Default::default()
            },
        )
    };
    assert_eq!(linked(recategorize(alice, TermCategory::General)), e);
    assert_eq!(linked(recategorize(hat, TermCategory::Character)), obj);
    recategorize(alice, TermCategory::Character).unwrap();

    // PATCH 实体：整体替换身份词条（旧的解除关联）与固有属性；改名冲突 409
    let bob_e = create(&h, EntityKind::Character, "Bob", &[bob], &[]).unwrap();
    assert!(matches!(
        h.app.patch_entity(
            bob_e,
            EntityPatch {
                name: Some("Alice".into()),
                ..Default::default()
            }
        ),
        Err(AppError::Conflict(_))
    ));
    h.app
        .patch_entity(
            e,
            EntityPatch {
                terms: Some(vec![alice]),
                intrinsics: Some(vec![dress]),
                note: Some(Some("note".into())),
                ..Default::default()
            },
        )
        .unwrap();
    let s = h.state();
    assert_eq!(s.terms[&alice2].entity, None, "不再是身份词条");
    assert_eq!(
        s.intrinsics
            .iter()
            .filter(|(x, _)| *x == e)
            .map(|(_, t)| *t)
            .collect::<Vec<_>>(),
        [dress]
    );
    assert_eq!(s.entities[&e].note.as_deref(), Some("note"));
    // 只改身份词条时，现有的固有属性（dress）不得与之重叠
    assert_eq!(
        path(h.app.patch_entity(
            e,
            EntityPatch {
                terms: Some(vec![alice, dress]),
                ..Default::default()
            }
        )),
        "intrinsics[0]"
    );
    assert!(matches!(
        h.app
            .patch_entity(EntityId(ulid::Ulid(5)), EntityPatch::default()),
        Err(AppError::NotFound(_))
    ));

    // 等价与实体：同组的资源库词条不能关联到不同实体（两个方向）
    h.app
        .add_equivalence(MemberRef::Library(alice2), MemberRef::Library(bob))
        .unwrap(); // alice2 没有实体，bob 属于 Bob
    assert_eq!(
        linked(h.app.patch_entity(
            e,
            EntityPatch {
                terms: Some(vec![alice, alice2]),
                ..Default::default()
            }
        )),
        bob_e,
        "反方向：把等价组中的词条设为身份词条，而同组另一个词条属于别的实体"
    );
    assert_eq!(
        linked(
            h.app
                .add_equivalence(MemberRef::Library(alice), MemberRef::Library(alice2))
        ),
        bob_e,
        "addEquivalence 的 409 带另一方（b 所在组）的实体"
    );

    // 删除：解除关联、删除固有属性；词条与基准不变
    let a = h.seed_asset(1);
    verify(&h, &a, &["alice", "dress"]);
    let before = h.state();
    h.app.delete_entity(e).unwrap();
    let s = h.state();
    assert!(!s.entities.contains_key(&e));
    assert_eq!(s.terms[&alice].entity, None);
    assert!(s.intrinsics.iter().all(|(x, _)| *x != e));
    assert_eq!(s.baselines, before.baselines);
    assert_eq!(s.revisions, before.revisions);
    assert_eq!(
        s.terms
            .values()
            .map(|t| (&t.name, t.category))
            .collect::<Vec<_>>(),
        before
            .terms
            .values()
            .map(|t| (&t.name, t.category))
            .collect::<Vec<_>>()
    );
    assert!(matches!(h.app.delete_entity(e), Err(AppError::NotFound(_))));
    // 解除关联后可以改分类
    recategorize(alice, TermCategory::General).unwrap();
}
