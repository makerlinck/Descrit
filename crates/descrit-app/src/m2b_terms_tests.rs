//! M2b 用例测试（端口的内存实现）：词条的弃用、替代与镜像，等价关系的记录与移除，按等价类的蕴含。

use descrit_domain::{
    BaselineContent, EquivalenceGroupId, ProposalStatus, TermCategory, TermId, VocabularyId,
};

use crate::m2b_tests::{csv_import, term};
use crate::testing::{self, Harness};
use crate::{AppError, AppResult, BaselineCommitRequest, Event, MemberRef, TermPatch};

#[test]
fn term_port_conformance_in_memory() {
    testing::term_port_conformance(testing::mem_store().as_ref());
}

fn patch(h: &Harness, id: TermId, p: TermPatch) -> Result<(), AppError> {
    h.app.patch_term(id, p)
}

fn deprecate(replaced_by: Option<TermId>) -> TermPatch {
    TermPatch {
        deprecated: Some(true),
        replaced_by: Some(replaced_by),
        ..Default::default()
    }
}

fn mirror(m: Option<TermId>) -> TermPatch {
    TermPatch {
        mirror_of: Some(m),
        ..Default::default()
    }
}

fn implies(ids: &[TermId]) -> TermPatch {
    TermPatch {
        implies: Some(ids.to_vec()),
        ..Default::default()
    }
}

fn lib(t: TermId) -> MemberRef {
    MemberRef::Library(t)
}

fn invalid_path(r: Result<(), AppError>) -> String {
    match r {
        Err(AppError::InvalidAt { path, .. }) => path,
        other => panic!("expected 400 with a path, got {other:?}"),
    }
}

fn is_conflict<T: std::fmt::Debug>(r: Result<T, AppError>) -> bool {
    matches!(r, Err(AppError::Conflict(_)))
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

fn verify(h: &Harness, asset: &descrit_domain::AssetId, names: &[&str]) {
    let rev = h.state().baselines[asset].revision;
    h.app
        .commit_baseline(
            asset,
            BaselineCommitRequest::Verify {
                expected_revision: rev,
                content: tags(names),
                reject: vec![],
                accept: vec![],
            },
        )
        .unwrap();
}

/// 弃用与替代：校验（400 / 409）、取消弃用清除替代、只改 deprecated 时保留替代；不改动任何基准与提议。
#[test]
fn deprecation_rules_and_baselines_untouched() {
    let h = Harness::new();
    let old = term(&h, "old", TermCategory::General);
    let new = term(&h, "new", TermCategory::General);
    let other = term(&h, "other", TermCategory::General);
    let asset = h.seed_asset(1);
    verify(&h, &asset, &["old", "other"]);
    let before = h.state();
    h.clear_events();

    // 400：没有弃用时设置替代、替代为自身、不存在、已弃用的替代
    assert_eq!(
        invalid_path(patch(
            &h,
            old,
            TermPatch {
                replaced_by: Some(Some(new)),
                ..Default::default()
            }
        )),
        "replaced_by"
    );
    assert_eq!(
        invalid_path(patch(&h, old, deprecate(Some(old)))),
        "replaced_by"
    );
    assert_eq!(
        invalid_path(patch(&h, old, deprecate(Some(TermId(999))))),
        "replaced_by"
    );
    patch(&h, other, deprecate(None)).unwrap();
    assert_eq!(
        invalid_path(patch(&h, old, deprecate(Some(other)))),
        "replaced_by"
    );
    assert_eq!(
        invalid_path(patch(
            &h,
            old,
            TermPatch {
                deprecated: Some(false),
                replaced_by: Some(Some(new)),
                ..Default::default()
            }
        )),
        "replaced_by"
    );
    assert!(
        !h.state().terms[&old].deprecated,
        "失败的修改不留下任何改动"
    );

    patch(&h, old, deprecate(Some(new))).unwrap();
    let t = &h.state().terms[&old];
    assert_eq!((t.deprecated, t.replaced_by), (true, Some(new)));
    // 409：仍是别的词条的替代时不能弃用
    assert!(is_conflict(patch(&h, new, deprecate(None))));
    // 只改 deprecated 时保留替代；只改替代
    patch(
        &h,
        old,
        TermPatch {
            deprecated: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(h.state().terms[&old].replaced_by, Some(new));
    patch(
        &h,
        old,
        TermPatch {
            replaced_by: Some(None),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(h.state().terms[&old].replaced_by, None);
    patch(&h, old, deprecate(Some(new))).unwrap();
    // 取消弃用清除替代，之后 new 可以弃用
    patch(
        &h,
        old,
        TermPatch {
            deprecated: Some(false),
            ..Default::default()
        },
    )
    .unwrap();
    let t = &h.state().terms[&old];
    assert_eq!((t.deprecated, t.replaced_by), (false, None));
    patch(&h, new, deprecate(None)).unwrap();

    // 不改动任何基准、修订与提议
    let after = h.state();
    assert_eq!(after.baselines, before.baselines);
    assert_eq!(after.revisions, before.revisions);
    assert_eq!(after.proposals, before.proposals);
    assert!(h.events().iter().all(|e| *e == Event::TermsChanged));
    assert!(!h.events().is_empty());

    // 人工提交仍可以包含已弃用的词条（不替换）
    let b = h.seed_asset(2);
    verify(&h, &b, &["old", "new"]);
    let s = h.state();
    assert_eq!(s.baselines[&b].term_ids, [old, new]);
}

/// 镜像：对称设置与清除；任一方已有其它镜像、或两者等价时 409；自身与不存在为 400。
#[test]
fn mirrors_are_symmetric_with_conflicts() {
    let h = Harness::new();
    let left = term(&h, "left_hand", TermCategory::General);
    let right = term(&h, "right_hand", TermCategory::General);
    let up = term(&h, "up", TermCategory::General);
    let same = term(&h, "same", TermCategory::General);
    patch(&h, left, mirror(Some(right))).unwrap();
    let s = h.state();
    assert_eq!(
        (s.terms[&left].mirror_of, s.terms[&right].mirror_of),
        (Some(right), Some(left))
    );
    patch(&h, right, mirror(Some(left))).unwrap(); // 已是：不变
    assert!(
        is_conflict(patch(&h, up, mirror(Some(left)))),
        "目标已有其它镜像"
    );
    assert!(
        is_conflict(patch(&h, left, mirror(Some(up)))),
        "本词条已有其它镜像"
    );
    assert_eq!(invalid_path(patch(&h, up, mirror(Some(up)))), "mirror_of");
    assert_eq!(
        invalid_path(patch(&h, up, mirror(Some(TermId(999))))),
        "mirror_of"
    );
    // null 清除双方
    patch(&h, right, mirror(None)).unwrap();
    let s = h.state();
    assert_eq!(
        (s.terms[&left].mirror_of, s.terms[&right].mirror_of),
        (None, None)
    );
    patch(&h, up, mirror(None)).unwrap(); // 没有镜像时清除：不变
    // 互为镜像的词条不能等价（两个方向）
    h.app.add_equivalence(lib(up), lib(same)).unwrap();
    assert!(is_conflict(patch(&h, up, mirror(Some(same)))));
    patch(&h, left, mirror(Some(right))).unwrap();
    assert!(is_conflict(h.app.add_equivalence(lib(left), lib(right))));
}

/// 等价是对称、可传递的：a≡b、c≡b 后三者同组；两个组合并；已在同一组时不变；a 与 b 相同为 400、不存在为 404。
#[test]
fn equivalences_merge_symmetric_and_transitive() {
    let h = Harness::new();
    let v = h
        .app
        .import_reference_vocabulary(csv_import("danbooru", "long_hair,0\nshort_hair,0\n"))
        .unwrap();
    let w = h
        .app
        .import_reference_vocabulary(csv_import("e621", "long_hair,0\n"))
        .unwrap();
    let r = |vocab: VocabularyId, name: &str| -> MemberRef {
        MemberRef::Reference(
            h.state()
                .reference_terms
                .values()
                .find(|x| x.vocabulary == vocab && x.name == name)
                .unwrap()
                .id,
        )
    };
    let a = term(&h, "長髪", TermCategory::General);
    let b = term(&h, "long hair", TermCategory::General);
    let c = term(&h, "longhair", TermCategory::General);
    let asset = h.seed_asset(1);
    verify(&h, &asset, &["長髪"]);
    let before = h.state();
    h.clear_events();

    let g = h.app.add_equivalence(lib(a), lib(b)).unwrap();
    let g2 = h.app.add_equivalence(lib(c), lib(b)).unwrap();
    assert_eq!(g, g2, "加入已有的组");
    assert_eq!(
        h.app.add_equivalence(lib(a), lib(c)).unwrap(),
        g,
        "已在同一组"
    );
    let events = h.events().len();
    assert_eq!(h.app.add_equivalence(lib(c), lib(a)).unwrap(), g);
    assert_eq!(h.events().len(), events, "没有变化时不推送");
    // 另一组（参考词条 + 参考词条）合并进来
    let other = h
        .app
        .add_equivalence(r(v, "long_hair"), r(w, "long_hair"))
        .unwrap();
    assert_ne!(other, g);
    assert_eq!(
        h.app.add_equivalence(r(w, "long_hair"), lib(a)).unwrap(),
        other
    );
    let s = h.state();
    assert_eq!(s.equivalence_groups.len(), 1, "被合并的组删除");
    let members: Vec<MemberRef> = s
        .equivalence_members
        .iter()
        .filter(|(_, x)| **x == other)
        .map(|(m, _)| *m)
        .collect();
    assert_eq!(members.len(), 5);
    // 不改动任何基准与修订
    assert_eq!(s.baselines, before.baselines);
    assert_eq!(s.revisions, before.revisions);
    assert!(h.events().iter().all(|e| *e == Event::TermsChanged));

    assert!(matches!(
        h.app.add_equivalence(lib(a), lib(a)),
        Err(AppError::Invalid(_))
    ));
    assert!(matches!(
        h.app.add_equivalence(lib(a), lib(TermId(999))),
        Err(AppError::NotFound(_))
    ));
    assert!(matches!(
        h.app.add_equivalence(
            MemberRef::Reference(descrit_domain::ReferenceTermId(9999)),
            lib(a)
        ),
        Err(AppError::NotFound(_))
    ));
}

/// 合并约束：每个参考词库至多一个成员（details 为该参考词库）、资源库词条的实体不同、互为镜像、
/// 按等价类的蕴含成环（直接、经过别的等价类、跨类）。失败时不留下任何改动。
#[test]
fn equivalence_constraints() {
    let h = Harness::new();
    let v = h
        .app
        .import_reference_vocabulary(csv_import("danbooru", "x,0\ny,0\n"))
        .unwrap();
    let rid = |name: &str| {
        MemberRef::Reference(
            h.state()
                .reference_terms
                .values()
                .find(|r| r.vocabulary == v && r.name == name)
                .unwrap()
                .id,
        )
    };
    let a = term(&h, "a", TermCategory::General);
    let b = term(&h, "b", TermCategory::General);
    h.app.add_equivalence(lib(a), rid("x")).unwrap();
    h.app.add_equivalence(lib(b), rid("y")).unwrap();
    let before = h.state();
    match h.app.add_equivalence(lib(a), lib(b)) {
        Err(AppError::VocabularyConflict { vocabulary, .. }) => assert_eq!(vocabulary, v),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        h.app.add_equivalence(rid("x"), rid("y")),
        Err(AppError::VocabularyConflict { .. })
    ));
    assert_eq!(h.state().equivalence_members, before.equivalence_members);

    // 实体
    let e1 = term(&h, "alice", TermCategory::Character);
    let e2 = term(&h, "alice_(other)", TermCategory::Character);
    let e3 = term(&h, "alice_(alt)", TermCategory::Character);
    let (ea, eb) = (
        descrit_domain::EntityId(ulid::Ulid(1)),
        descrit_domain::EntityId(ulid::Ulid(2)),
    );
    h.edit(|s| {
        s.terms.get_mut(&e1).unwrap().entity = Some(ea);
        s.terms.get_mut(&e2).unwrap().entity = Some(eb);
        s.terms.get_mut(&e3).unwrap().entity = Some(ea);
    });
    // 409 带另一方（b 所在的组）的实体
    let other_entity = |r: AppResult<EquivalenceGroupId>| match r {
        Err(AppError::EntityConflict { entity, .. }) => entity,
        other => panic!("expected an entity conflict, got {other:?}"),
    };
    assert_eq!(other_entity(h.app.add_equivalence(lib(e1), lib(e2))), eb);
    assert_eq!(other_entity(h.app.add_equivalence(lib(e2), lib(e1))), ea);
    h.app.add_equivalence(lib(e1), lib(e3)).unwrap(); // 同一实体
    let plain = term(&h, "alice_plain", TermCategory::Character);
    h.app.add_equivalence(lib(plain), lib(e1)).unwrap(); // 没有实体
    assert_eq!(other_entity(h.app.add_equivalence(lib(plain), lib(e2))), eb);
    assert_eq!(other_entity(h.app.add_equivalence(lib(e2), lib(plain))), ea);

    // 按等价类的蕴含成环
    let very = term(&h, "very_long_hair", TermCategory::General);
    let long = term(&h, "long_hair", TermCategory::General);
    let hair = term(&h, "hair", TermCategory::General);
    let lh = term(&h, "長い髪", TermCategory::General);
    patch(&h, very, implies(&[long])).unwrap();
    assert!(
        is_conflict(h.app.add_equivalence(lib(very), lib(long))),
        "直接蕴含"
    );
    patch(&h, long, implies(&[hair])).unwrap();
    assert!(
        is_conflict(h.app.add_equivalence(lib(hair), lib(very))),
        "间接蕴含"
    );
    // 跨类：lh ≡ long，hair → x（新）且 x ≡ very 时成环：very → long ≡ lh … long → hair → x ≡ very
    h.app.add_equivalence(lib(lh), lib(long)).unwrap();
    let x2 = term(&h, "x2", TermCategory::General);
    patch(&h, hair, implies(&[x2])).unwrap();
    assert!(
        is_conflict(h.app.add_equivalence(lib(x2), lib(very))),
        "经过等价类"
    );
    // 没有路径时可以
    let unrelated = term(&h, "unrelated", TermCategory::General);
    h.app.add_equivalence(lib(unrelated), lib(very)).unwrap();
}

/// 修改蕴含时按等价类检查成环：蕴含与自己等价的词条、经过等价类回到自己。
#[test]
fn implications_cycle_by_equivalence_class() {
    let h = Harness::new();
    let a = term(&h, "a", TermCategory::General);
    let a2 = term(&h, "a2", TermCategory::General);
    let b = term(&h, "b", TermCategory::General);
    let c = term(&h, "c", TermCategory::General);
    h.app.add_equivalence(lib(a), lib(a2)).unwrap();
    assert!(
        is_conflict(patch(&h, a, implies(&[a2]))),
        "蕴含与自己等价的词条"
    );
    patch(&h, a, implies(&[b])).unwrap();
    // b → a2 ≡ a → b
    assert!(is_conflict(patch(&h, b, implies(&[a2]))));
    patch(&h, b, implies(&[c])).unwrap();
    assert!(
        is_conflict(patch(&h, c, implies(&[a2]))),
        "经过 b、等价类回到 a"
    );
    assert!(h.state().implications.iter().all(|(from, _)| *from != c));
    // 移除等价后不再成环
    h.app.remove_equivalence(lib(a2)).unwrap();
    patch(&h, c, implies(&[a2])).unwrap();
}

/// 移除成员：组仍有至少 2 个成员时保留，只剩一个时解散；不在组中为 409，不存在为 404。
#[test]
fn remove_and_dissolve() {
    let h = Harness::new();
    let a = term(&h, "a", TermCategory::General);
    let b = term(&h, "b", TermCategory::General);
    let c = term(&h, "c", TermCategory::General);
    let g = h.app.add_equivalence(lib(a), lib(b)).unwrap();
    h.app.add_equivalence(lib(c), lib(a)).unwrap();
    h.clear_events();
    assert_eq!(h.app.remove_equivalence(lib(c)).unwrap(), Some(g));
    assert_eq!(h.events(), [Event::TermsChanged]);
    assert!(is_conflict(h.app.remove_equivalence(lib(c))));
    assert!(matches!(
        h.app.remove_equivalence(lib(TermId(999))),
        Err(AppError::NotFound(_))
    ));
    assert_eq!(h.app.remove_equivalence(lib(a)).unwrap(), None);
    let s = h.state();
    assert!(s.equivalence_groups.is_empty() && s.equivalence_members.is_empty());
}

/// 名称解析与弃用：人工提交保留已弃用的词条、等价的资源库词条中不是已弃用的优先；提供方输出（第 4 步）中
/// 已弃用且有替代的换成替代，没有替代的保持原样。
#[test]
fn resolution_with_deprecated_terms() {
    let h = Harness::new();
    let model = crate::m2b_tests::vocabularies(&h)
        .into_iter()
        .find(|v| v.origin.model_id() == Some(testing::TEST_MODEL))
        .unwrap()
        .id;
    let rid = |name: &str| {
        MemberRef::Reference(
            h.state()
                .reference_terms
                .values()
                .find(|r| r.vocabulary == model && r.name == name)
                .unwrap()
                .id,
        )
    };
    // 1girl 与 a_girl（已弃用、名称更小）、one_girl 等价：解析为 one_girl
    let a_girl = term(&h, "a_girl", TermCategory::General);
    let one_girl = term(&h, "one_girl", TermCategory::General);
    h.app.add_equivalence(lib(a_girl), rid("1girl")).unwrap();
    h.app.add_equivalence(lib(one_girl), lib(a_girl)).unwrap();
    patch(&h, a_girl, deprecate(None)).unwrap();
    // solo 已弃用、替代为 alone；long_hair 已弃用、没有替代
    let solo = term(&h, "solo", TermCategory::General);
    let alone = term(&h, "alone", TermCategory::General);
    let long = term(&h, "long_hair", TermCategory::General);
    patch(&h, solo, deprecate(Some(alone))).unwrap();
    patch(&h, long, deprecate(None)).unwrap();

    let human = h.seed_asset(1);
    verify(&h, &human, &["1girl", "solo", "long_hair"]);
    assert_eq!(
        h.state().baselines[&human].term_ids,
        [one_girl, solo, long],
        "人工提交：等价时不是已弃用的优先，已弃用的词条保留"
    );

    let asset = h.seed_asset(2);
    h.app
        .annotate(crate::AnnotateRequest {
            assets: vec![asset.clone()],
            runs: vec![
                crate::RunRequest {
                    provider: descrit_domain::PROVIDER_WD14.into(),
                    model_id: testing::TEST_MODEL.into(),
                    kinds: None,
                    general_threshold: Some(0.5),
                    character_threshold: None,
                }
                .into(),
            ],
        })
        .unwrap();
    h.run_all();
    let s = h.state();
    let names: Vec<&str> = s.baselines[&asset]
        .term_ids
        .iter()
        .map(|t| s.terms[t].name.as_str())
        .collect();
    assert_eq!(names, ["alice", "one_girl", "alone", "long_hair"]);
    assert!(
        s.proposals
            .values()
            .all(|p| p.asset_id != asset || p.status != ProposalStatus::Pending)
    );
}

/// 等价组的代表资源库词条（契约 addEquivalence）：未弃用的中名称最小的；资源库成员全部弃用时取名称最小的
/// （不是 None，也不是第一个加入的）。人工提交与提供方输出（第 3 步）各一次。
#[test]
fn representative_is_the_smallest_name_when_all_are_deprecated() {
    let h = Harness::new();
    let model = crate::m2b_tests::vocabularies(&h)
        .into_iter()
        .find(|v| v.origin.model_id() == Some(testing::TEST_MODEL))
        .unwrap()
        .id;
    let one_girl = h
        .state()
        .reference_terms
        .values()
        .find(|r| r.vocabulary == model && r.name == "1girl")
        .unwrap()
        .id;
    // b_girl 先加入组，a_girl 名称更小
    let b_girl = term(&h, "b_girl", TermCategory::General);
    let a_girl = term(&h, "a_girl", TermCategory::General);
    h.app
        .add_equivalence(lib(b_girl), MemberRef::Reference(one_girl))
        .unwrap();
    h.app.add_equivalence(lib(a_girl), lib(b_girl)).unwrap();
    patch(&h, a_girl, deprecate(None)).unwrap();
    let first = h.seed_asset(1);
    verify(&h, &first, &["1girl"]);
    assert_eq!(
        h.state().baselines[&first].term_ids,
        [b_girl],
        "未弃用的优先"
    );

    patch(&h, b_girl, deprecate(None)).unwrap();
    let human = h.seed_asset(2);
    verify(&h, &human, &["1girl"]);
    assert_eq!(
        h.state().baselines[&human].term_ids,
        [a_girl],
        "全部弃用：名称最小的"
    );
    let asset = h.seed_asset(3);
    h.app
        .annotate(crate::AnnotateRequest {
            assets: vec![asset.clone()],
            runs: vec![
                crate::RunRequest {
                    provider: descrit_domain::PROVIDER_WD14.into(),
                    model_id: testing::TEST_MODEL.into(),
                    kinds: None,
                    general_threshold: Some(0.5),
                    character_threshold: None,
                }
                .into(),
            ],
        })
        .unwrap();
    h.run_all();
    let s = h.state();
    assert!(
        s.baselines[&asset].term_ids.contains(&a_girl),
        "提供方输出：全部弃用、没有替代时取名称最小的并保持原样"
    );
    assert!(!s.baselines[&asset].term_ids.contains(&b_girl));
}

#[test]
fn entity_issue_port_conformance_in_memory() {
    testing::entity_issue_port_conformance(testing::mem_store().as_ref());
}
