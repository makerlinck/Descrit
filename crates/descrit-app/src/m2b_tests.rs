//! M2b 用例测试（端口的内存实现、假模型）：参考词库、模型标签表的登记、名称解析。

use std::collections::BTreeMap;

use descrit_domain::{
    CategoryMap, CategoryPreset, EquivalenceGroupId, ReferenceCategory, ReferenceFormat,
    ReferenceTermId, TermCategory, TermId, Timestamp, VocabularyId, VocabularyOrigin,
};

use crate::testing::{self, FakeModels, Harness, TEST_MODEL, fake_model};
use crate::{
    AppError, CsvOptions, Event, MemberRef, ReferenceImport, ReferencePatch,
    ReferenceVocabularyRecord, TableTag, TagCategory, TermCreate,
};

/// 内存实现与 SQLite（descrit-store 的同名测试）对同一组操作给出同样的结果。
#[test]
fn reference_port_conformance_in_memory() {
    testing::reference_port_conformance(testing::mem_store().as_ref());
}

pub(crate) fn csv_import(name: &str, body: &str) -> ReferenceImport {
    ReferenceImport {
        name: name.into(),
        format: ReferenceFormat::Csv,
        csv: CsvOptions::default(),
        enabled: true,
        category_preset: CategoryPreset::Booru,
        note: None,
        file_name: Some(format!("{name}.csv")),
        bytes: body.as_bytes().to_vec(),
    }
}

pub(crate) fn vocabularies(h: &Harness) -> Vec<ReferenceVocabularyRecord> {
    let mut v: Vec<_> = h.state().vocabularies.into_values().collect();
    v.sort_by_key(|x| x.priority);
    v
}

fn model_vocabulary(h: &Harness) -> ReferenceVocabularyRecord {
    vocabularies(h)
        .into_iter()
        .find(|v| v.origin.model_id() == Some(TEST_MODEL))
        .expect("the test model is registered")
}

/// 参考词库中各名称的 ID。
fn reference_ids(h: &Harness, vocabulary: VocabularyId) -> BTreeMap<String, ReferenceTermId> {
    h.state()
        .reference_terms
        .values()
        .filter(|r| r.vocabulary == vocabulary)
        .map(|r| (r.name.clone(), r.id))
        .collect()
}

pub(crate) fn term(h: &Harness, name: &str, category: TermCategory) -> TermId {
    h.app
        .create_term(TermCreate {
            name: name.into(),
            category,
            traits: vec![],
            aliases: vec![],
            allow_near_duplicate: true,
        })
        .unwrap()
}

fn category(h: &Harness, name: &str) -> TermCategory {
    h.state().terms[&h.term_id(name).unwrap()].category
}

/// 在内存数据库中直接建一个等价组（等价接口在后续工作包实现）。
pub(crate) fn group(h: &Harness, n: u128, members: &[MemberRef]) -> EquivalenceGroupId {
    let id = EquivalenceGroupId(ulid::Ulid(1 << 100 | n));
    h.edit(|s| {
        s.equivalence_groups
            .insert(id, Timestamp::from_unix_millis(0));
        for m in members {
            s.equivalence_members.insert(*m, id);
        }
    });
    id
}

// ---------- 模型标签表 ----------

/// 启动时登记：默认启用、排在最后、booru 预设（0 → general、4 → character）、verbatim 名单、次数；
/// 资源库词表不增加；再次登记不改变任何东西。
#[test]
fn model_tag_tables_are_registered_without_touching_the_library() {
    let h = Harness::new();
    let v = model_vocabulary(&h);
    assert_eq!(v.name, TEST_MODEL);
    assert!(v.enabled);
    assert_eq!(v.priority, 0);
    assert_eq!(
        v.category_map,
        CategoryMap::new([
            ("0".into(), ReferenceCategory::General),
            ("4".into(), ReferenceCategory::Character)
        ])
    );
    assert_eq!(v.term_count, 7);
    assert_eq!(
        v.source_counts,
        BTreeMap::from([("0".into(), 5), ("4".into(), 2)])
    );
    assert_eq!(v.verbatim_list.as_deref(), Some("wd14-kaomoji"));
    let s = h.state();
    let alice = s
        .reference_terms
        .values()
        .find(|r| r.name == "alice")
        .unwrap();
    assert_eq!(
        (alice.source_category.as_str(), alice.count),
        ("4", Some(996))
    );
    assert!(s.terms.is_empty(), "资源库词表不因登记而增加");

    assert_eq!(h.app.register_model_references().unwrap(), 0);
    assert!(h.events().is_empty(), "没有变化时不推送事件");
    assert_eq!(h.app.rescan_models().unwrap().models.len(), 1);
    assert_eq!(vocabularies(&h), vec![v]);
}

/// 标签表变化（sha256 不同）后按名称更新：仍存在的名称保留 ID 与等价成员，新增的插入，消失的连同等价成员
/// 删除（组只剩一个成员时解散）；用户改过的名称、启用与映射不变；资源库词表不变。模型被移走后参考词库保留。
#[test]
fn model_tag_table_updates_by_name() {
    let h = Harness::new();
    let v = model_vocabulary(&h);
    let before = reference_ids(&h, v.id);
    h.app
        .patch_reference_vocabulary(
            v.id,
            ReferencePatch {
                name: Some("booru".into()),
                enabled: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
    let solo = term(&h, "solo_lib", TermCategory::General);
    let other = term(&h, "other_lib", TermCategory::General);
    // smile 将消失：它所在的两成员组解散；1girl 仍存在：它的组保留
    let g1 = group(
        &h,
        1,
        &[
            MemberRef::Library(solo),
            MemberRef::Reference(before["smile"]),
        ],
    );
    let g2 = group(
        &h,
        2,
        &[
            MemberRef::Library(other),
            MemberRef::Reference(before["1girl"]),
        ],
    );
    let terms_before = h.state().terms.len();
    h.clear_events();
    h.models.update(|m| {
        let model = m.models.get_mut(TEST_MODEL).unwrap();
        model.table.sha256 = "f".repeat(64);
        model.info.tags_sha256 = Some("f".repeat(64));
        model.table.tags.retain(|t| t.name != "smile");
        for t in &mut model.table.tags {
            if t.name == "bob" {
                t.category = TagCategory::General;
                t.count = Some(1);
            }
        }
        model.table.tags.push(TableTag {
            name: "new_tag".into(),
            category: TagCategory::General,
            verbatim: false,
            count: Some(3),
        });
    });
    assert_eq!(h.app.rescan_models().unwrap().models.len(), 1);
    let after = reference_ids(&h, v.id);
    for (name, id) in &before {
        if name != "smile" {
            assert_eq!(after[name], *id, "{name} 的 ID 不变");
        }
    }
    assert!(!after.contains_key("smile"));
    assert!(
        after["new_tag"] > *before.values().max().unwrap(),
        "新 ID 不复用"
    );
    let s = h.state();
    let bob = &s.reference_terms[&after["bob"]];
    assert_eq!((bob.source_category.as_str(), bob.count), ("0", Some(1)));
    assert!(
        !s.equivalence_groups.contains_key(&g1),
        "只剩一个成员的组解散"
    );
    assert!(
        !s.equivalence_members
            .contains_key(&MemberRef::Library(solo))
    );
    assert_eq!(s.equivalence_members[&MemberRef::Library(other)], g2);
    let updated = &s.vocabularies[&v.id];
    assert_eq!((updated.name.as_str(), updated.enabled), ("booru", false));
    assert_eq!(
        updated.tags_sha256.as_deref(),
        Some("f".repeat(64).as_str())
    );
    assert_eq!(updated.term_count, 7);
    assert_eq!(s.terms.len(), terms_before, "资源库词表不变");
    assert!(h.events().contains(&Event::ReferenceVocabulariesChanged));
    // 消失的名称带走了等价成员、组随之解散：资源库词条的 Term.equivalence 变化
    assert!(
        h.events().contains(&Event::TermsChanged),
        "{:?}",
        h.events()
    );
    // 只改次数：没有等价成员变化，不推送 terms.changed
    h.clear_events();
    h.models.update(|m| {
        let model = m.models.get_mut(TEST_MODEL).unwrap();
        model.table.sha256 = "e".repeat(64);
        model.info.tags_sha256 = Some("e".repeat(64));
        model.table.tags[0].count = Some(7);
    });
    h.app.rescan_models().unwrap();
    assert!(h.events().contains(&Event::ReferenceVocabulariesChanged));
    assert!(
        !h.events().contains(&Event::TermsChanged),
        "{:?}",
        h.events()
    );

    // 模型目录被移走：参考词库保留
    h.models.update(|m| m.models.clear());
    assert_eq!(h.app.rescan_models().unwrap().models.len(), 0);
    assert!(h.state().vocabularies.contains_key(&v.id));
}

/// 新扫描到的模型排在最后；名称与已有参考词库相同时加序号。标签表无法读取的模型跳过。
#[test]
fn new_models_are_registered_last_with_unique_names() {
    let h = Harness::new();
    h.app
        .import_reference_vocabulary(csv_import("wd-two", "x,0\n"))
        .unwrap();
    h.models.update(|m| {
        let model = fake_model(
            "wd-two",
            &[("cat", TagCategory::General, 0.5)],
            m.models[TEST_MODEL].rating,
        );
        m.models.insert("wd-two".into(), model);
        m.fail_tag_table = true;
    });
    h.app.rescan_models().unwrap();
    assert_eq!(vocabularies(&h).len(), 2, "标签表无法读取时不登记");
    h.models.update(|m| m.fail_tag_table = false);
    h.app.rescan_models().unwrap();
    let v = vocabularies(&h);
    assert_eq!(
        v.iter()
            .map(|x| (x.name.as_str(), x.priority, x.origin.model_id()))
            .collect::<Vec<_>>(),
        [
            (TEST_MODEL, 0, Some(TEST_MODEL)),
            ("wd-two", 1, None),
            ("wd-two (2)", 2, Some("wd-two")),
        ]
    );
}

/// 模型标签表中超过 i64::MAX 的次数按没有次数处理（端口拒绝这样的次数）；一个模型的标签表登记失败时
/// 只跳过它（它的事务回滚），其余模型照常登记，`register_model_references` 不返回错误；之后可以再登记。
#[test]
fn model_tag_tables_register_independently() {
    let h = Harness::new();
    let rating = h.models.snapshot().models[TEST_MODEL].rating;
    h.models.update(|m| {
        let mut big = fake_model(
            "wd-big",
            &[
                ("x", TagCategory::General, 0.5),
                ("y", TagCategory::General, 0.5),
            ],
            rating,
        );
        big.table.tags[0].count = Some(u64::MAX);
        big.table.tags[1].count = Some(i64::MAX as u64);
        m.models.insert("wd-big".into(), big);
        for id in ["wd-bad", "wd-good"] {
            let model = fake_model(id, &[("cat", TagCategory::General, 0.5)], rating);
            m.models.insert(id.into(), model);
        }
    });
    h.edit(|s| s.fail_vocabulary = Some("wd-bad".into()));
    assert_eq!(h.app.register_model_references().unwrap(), 2);
    let names: Vec<_> = vocabularies(&h).into_iter().map(|v| v.name).collect();
    assert_eq!(names, [TEST_MODEL, "wd-big", "wd-good"], "wd-bad 被跳过");
    let big = vocabularies(&h)
        .into_iter()
        .find(|v| v.name == "wd-big")
        .unwrap();
    let mut counts: Vec<_> = h
        .state()
        .reference_terms
        .values()
        .filter(|r| r.vocabulary == big.id)
        .map(|r| (r.name.clone(), r.count))
        .collect();
    counts.sort();
    assert_eq!(
        counts,
        [("x".into(), None), ("y".into(), Some(i64::MAX as u64))]
    );
    h.edit(|s| s.fail_vocabulary = None);
    assert_eq!(h.app.register_model_references().unwrap(), 1);
    assert_eq!(vocabularies(&h).len(), 4);
}

// ---------- 导入、修改、排序、删除与 unknown 的补全 ----------

#[test]
fn import_completes_unknown_terms_without_changing_existing_categories() {
    let h = Harness::new();
    term(&h, "kitty", TermCategory::Unknown);
    term(&h, "doggo", TermCategory::Unknown);
    term(&h, "rare", TermCategory::Unknown);
    term(&h, "drawn", TermCategory::Artist);
    h.clear_events();
    let id = h
        .app
        .import_reference_vocabulary(csv_import(
            "danbooru",
            "kitty,0,10\ndoggo,9,5\nrare,2,1\ndrawn,0,1\nunused,3,1\n",
        ))
        .unwrap();
    assert_eq!(category(&h, "kitty"), TermCategory::General);
    assert_eq!(category(&h, "doggo"), TermCategory::Unknown, "exclude 跳过");
    assert_eq!(
        category(&h, "rare"),
        TermCategory::Unknown,
        "映射为 unknown"
    );
    assert_eq!(category(&h, "drawn"), TermCategory::Artist, "已有分类不变");
    assert!(h.term_id("unused").is_none(), "参考词库不并入资源库词表");
    assert_eq!(
        h.events(),
        vec![Event::ReferenceVocabulariesChanged, Event::TermsChanged]
    );
    let v = &h.state().vocabularies[&id];
    assert_eq!(v.priority, 1, "排在最后");
    assert_eq!(
        v.origin,
        VocabularyOrigin::File {
            file_name: Some("danbooru.csv".into()),
            format: ReferenceFormat::Csv
        }
    );
    assert_eq!(v.category_map.get("9"), ReferenceCategory::Exclude);
    assert_eq!(v.category_map.get("3"), ReferenceCategory::Copyright);
    assert_eq!(
        v.source_counts,
        BTreeMap::from([
            ("0".into(), 2),
            ("2".into(), 1),
            ("3".into(), 1),
            ("9".into(), 1)
        ])
    );
    // 名称已存在：409
    assert!(matches!(
        h.app
            .import_reference_vocabulary(csv_import("danbooru", "a\n")),
        Err(AppError::Conflict(_))
    ));
    assert!(matches!(
        h.app.import_reference_vocabulary(csv_import("  ", "a\n")),
        Err(AppError::InvalidAt { .. })
    ));
    assert!(matches!(
        h.app
            .import_reference_vocabulary(csv_import("bad", "a,0,x\n")),
        Err(AppError::InvalidLine { line: 1, .. })
    ));

    // 修改映射（整体替换）：doggo 由 exclude 改为 meta，rare 由 unknown 改为 copyright
    h.clear_events();
    h.app
        .patch_reference_vocabulary(
            id,
            ReferencePatch {
                category_map: Some(BTreeMap::from([
                    ("9".into(), ReferenceCategory::Meta),
                    ("2".into(), ReferenceCategory::Copyright),
                ])),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(category(&h, "doggo"), TermCategory::Meta);
    assert_eq!(category(&h, "rare"), TermCategory::Copyright);
    assert_eq!(
        category(&h, "kitty"),
        TermCategory::General,
        "不因映射改变而改动"
    );
    assert_eq!(
        h.state().vocabularies[&id].category_map.get("0"),
        ReferenceCategory::Unknown,
        "整体替换：没有出现的来源分类为 unknown"
    );
    assert_eq!(
        h.events(),
        vec![Event::ReferenceVocabulariesChanged, Event::TermsChanged]
    );
}

/// 停用的参考词库不参与补全；启用之后补全。按优先顺序取第一个具体分类。
#[test]
fn enable_and_order_follow_priority() {
    let h = Harness::new();
    let model = model_vocabulary(&h).id;
    let mut off = csv_import("off", "newname,4\nboth,1\n");
    off.enabled = false;
    let off = h.app.import_reference_vocabulary(off).unwrap();
    let on = h
        .app
        .import_reference_vocabulary(csv_import("on", "both,3\n"))
        .unwrap();
    term(&h, "newname", TermCategory::Unknown);
    term(&h, "both", TermCategory::Unknown);
    h.app
        .order_reference_vocabularies(&[model, on, off])
        .unwrap();
    assert_eq!(
        category(&h, "newname"),
        TermCategory::Unknown,
        "停用的不参与"
    );
    assert_eq!(category(&h, "both"), TermCategory::Copyright);
    term(&h, "both2", TermCategory::Unknown);
    h.app
        .patch_reference_vocabulary(
            off,
            ReferencePatch {
                enabled: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(category(&h, "newname"), TermCategory::Character);
    assert_eq!(
        category(&h, "both"),
        TermCategory::Copyright,
        "已有分类不变"
    );

    // 顺序：缺少、多出、重复都为 400；正确时 priority 为下标
    for bad in [
        vec![model, on],
        vec![model, on, off, VocabularyId(ulid::Ulid(7))],
        vec![model, on, on],
    ] {
        assert!(
            matches!(
                h.app.order_reference_vocabularies(&bad),
                Err(AppError::InvalidAt { .. })
            ),
            "{bad:?}"
        );
    }
    h.app
        .order_reference_vocabularies(&[off, model, on])
        .unwrap();
    let v = vocabularies(&h);
    assert_eq!(v.iter().map(|x| x.id).collect::<Vec<_>>(), [off, model, on]);
    assert_eq!(v.iter().map(|x| x.priority).collect::<Vec<_>>(), [0, 1, 2]);

    // 预设 none：全部 unknown
    let mut none = csv_import("none", "zz,0\n");
    none.category_preset = CategoryPreset::None;
    let none = h.app.import_reference_vocabulary(none).unwrap();
    assert!(
        h.state().vocabularies[&none]
            .category_map
            .entries()
            .is_empty()
    );
}

/// 删除：模型登记的只能停用（409）；文件导入的连同词条与等价成员一并删除，组只剩一个成员时解散；
/// 其余参考词库的顺序保持连续。
#[test]
fn delete_removes_terms_and_equivalence_members() {
    let h = Harness::new();
    let model = model_vocabulary(&h).id;
    assert!(matches!(
        h.app.delete_reference_vocabulary(model),
        Err(AppError::Conflict(_))
    ));
    assert!(matches!(
        h.app
            .delete_reference_vocabulary(VocabularyId(ulid::Ulid(5))),
        Err(AppError::NotFound(_))
    ));
    let a = h
        .app
        .import_reference_vocabulary(csv_import("a", "x,0\ny,0\n"))
        .unwrap();
    let b = h
        .app
        .import_reference_vocabulary(csv_import("b", "x,0\n"))
        .unwrap();
    let lib = term(&h, "lib_x", TermCategory::General);
    let ax = reference_ids(&h, a)["x"];
    let ay = reference_ids(&h, a)["y"];
    let bx = reference_ids(&h, b)["x"];
    let mx = reference_ids(&h, model)["1girl"];
    let keep = group(
        &h,
        1,
        &[
            MemberRef::Library(lib),
            MemberRef::Reference(ax),
            MemberRef::Reference(bx),
        ],
    );
    let gone = group(&h, 2, &[MemberRef::Reference(ay), MemberRef::Reference(mx)]);
    h.clear_events();
    h.app.delete_reference_vocabulary(a).unwrap();
    let s = h.state();
    assert!(!s.vocabularies.contains_key(&a));
    assert!(s.reference_terms.values().all(|r| r.vocabulary != a));
    assert_eq!(
        s.equivalence_members
            .iter()
            .filter(|(_, g)| **g == keep)
            .count(),
        2
    );
    assert!(!s.equivalence_groups.contains_key(&gone));
    assert!(
        !s.equivalence_members
            .contains_key(&MemberRef::Reference(mx))
    );
    assert_eq!(s.vocabularies[&b].priority, 1, "顺序保持连续");
    assert_eq!(
        h.events(),
        vec![Event::ReferenceVocabulariesChanged, Event::TermsChanged]
    );
}

/// 模型登记之后同样补全 unknown 词条（登记前由用户或提交建立的 unknown 词条）。
#[test]
fn model_registration_completes_unknown_terms() {
    let h = Harness::with_models(FakeModels::with_models(vec![]));
    term(&h, "alice", TermCategory::Unknown);
    h.models.update(|m| {
        let model = fake_model(
            TEST_MODEL,
            &[("alice", TagCategory::Character, 0.9)],
            descrit_domain::RatingScores {
                general: 1.0,
                sensitive: 0.0,
                questionable: 0.0,
                explicit: 0.0,
            },
        );
        m.models.insert(TEST_MODEL.into(), model);
    });
    h.app.rescan_models().unwrap();
    assert_eq!(category(&h, "alice"), TermCategory::Character);
}

// ---------- 名称解析 ----------

fn tags(names: &[&str]) -> descrit_domain::BaselineContent {
    descrit_domain::BaselineContent {
        tags: names.iter().map(|s| s.to_string()).collect(),
        nl: None,
        nl_links: Vec::new(),
        rating: None,
        items: vec![],
    }
}

fn verify(h: &Harness, asset: &descrit_domain::AssetId, names: &[&str]) -> Vec<String> {
    let rev = h.state().baselines[asset].revision;
    h.app
        .commit_baseline(
            asset,
            crate::BaselineCommitRequest::Verify {
                expected_revision: rev,
                content: tags(names),
                reject: vec![],
                accept: vec![],
            },
        )
        .unwrap();
    let s = h.state();
    let b = &s.baselines[asset];
    b.term_ids.iter().map(|t| s.terms[t].name.clone()).collect()
}

fn traits(h: &Harness, name: &str) -> Vec<descrit_domain::TermTrait> {
    h.state().terms[&h.term_id(name).unwrap()].traits.clone()
}

fn reference(h: &Harness, vocabulary: VocabularyId, name: &str) -> MemberRef {
    MemberRef::Reference(reference_ids(h, vocabulary)[name])
}

/// 人工提交：词条名、别名、已启用的参考词库中等价的参考词条（按优先顺序，exclude 与停用的不算）、新建；
/// 新词条的分类取自已启用的参考词库（按顺序、跳过 exclude 与 unknown），都没有时为 unknown。
#[test]
fn human_commits_resolve_names_in_order() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    let model = model_vocabulary(&h).id;
    let first = h
        .app
        .import_reference_vocabulary(csv_import(
            "first",
            "kitten,0\nshared,0\nhidden,9\nartist_x,1\nmeh,7\n",
        ))
        .unwrap();
    let second = h
        .app
        .import_reference_vocabulary(csv_import(
            "second",
            "kitten,3\nshared,0\nhidden,0\nmeh,5\n",
        ))
        .unwrap();
    let mut off = csv_import("off", "offname,0\n");
    off.enabled = false;
    let off = h.app.import_reference_vocabulary(off).unwrap();
    let cat = term(&h, "cat", TermCategory::General);
    let both = term(&h, "both_lib", TermCategory::General);
    let excluded = term(&h, "excluded_lib", TermCategory::General);
    let disabled = term(&h, "disabled_lib", TermCategory::General);
    h.app
        .patch_term(
            cat,
            crate::TermPatch {
                add_aliases: vec!["neko".into()],
                ..Default::default()
            },
        )
        .unwrap();
    // second 中的 kitten 与 cat 等价（first 中的 kitten 不在任何组中）：按顺序第一个有等价词条的为准
    group(
        &h,
        1,
        &[MemberRef::Library(cat), reference(&h, second, "kitten")],
    );
    group(
        &h,
        2,
        &[MemberRef::Library(both), reference(&h, first, "shared")],
    );
    // first 中的 hidden 映射为 exclude：不参与解析，second 中的 hidden 不在组中
    group(
        &h,
        3,
        &[MemberRef::Library(excluded), reference(&h, first, "hidden")],
    );
    group(
        &h,
        4,
        &[MemberRef::Library(disabled), reference(&h, off, "offname")],
    );
    let names = verify(
        &h,
        &a,
        &[
            "cat", "neko", "kitten", "shared", "hidden", "offname", "1girl", "artist_x", "meh",
            "nowhere", "^_^",
        ],
    );
    assert_eq!(
        names,
        [
            "cat", "both_lib", "hidden", "offname", "1girl", "artist_x", "meh", "nowhere", "^_^"
        ],
        "别名与等价的参考词条换成资源库词条名、去重"
    );
    assert_eq!(
        category(&h, "hidden"),
        TermCategory::General,
        "exclude 跳过，取 second 的"
    );
    assert_eq!(
        category(&h, "offname"),
        TermCategory::Unknown,
        "停用的参考词库不参与"
    );
    assert_eq!(
        category(&h, "1girl"),
        TermCategory::General,
        "模型的参考词库"
    );
    assert_eq!(category(&h, "artist_x"), TermCategory::Artist);
    assert_eq!(
        category(&h, "meh"),
        TermCategory::Meta,
        "first 映射为 unknown，取 second 的具体分类"
    );
    assert_eq!(category(&h, "nowhere"), TermCategory::Unknown);
    assert_eq!(
        traits(&h, "^_^"),
        [descrit_domain::TermTrait::Verbatim],
        "模型的 verbatim 名单"
    );
    assert!(traits(&h, "1girl").is_empty());

    // 调整顺序后 second 在前：shared 仍按等价解析为 both_lib（first 的 shared 也在组 2 中）
    h.app
        .order_reference_vocabularies(&[second, model, first, off])
        .unwrap();
    let b = h.seed_asset(2);
    assert_eq!(verify(&h, &b, &["kitten", "shared"]), ["cat", "both_lib"]);
}

/// 接受提议时新建的词条分类先取该提供方（模型）的参考词库，即使它已停用；同一次提交中不是来自提议的名称
/// 只看已启用的参考词库。
#[test]
fn accepted_proposals_take_categories_from_the_provider_vocabulary() {
    let h = Harness::new();
    let model = model_vocabulary(&h).id;
    h.app
        .patch_settings(crate::AutofillPatch {
            tags: Some(None),
            rating: Some(None),
            ..Default::default()
        })
        .unwrap();
    h.app
        .patch_reference_vocabulary(
            model,
            ReferencePatch {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
    let a = h.seed_asset(1);
    h.app
        .annotate(crate::AnnotateRequest {
            assets: vec![a.clone()],
            runs: vec![
                crate::RunRequest {
                    provider: descrit_domain::PROVIDER_WD14.into(),
                    model_id: TEST_MODEL.into(),
                    kinds: Some(vec![descrit_domain::ProposalKind::Tags]),
                    general_threshold: None,
                    character_threshold: None,
                }
                .into(),
            ],
        })
        .unwrap();
    h.run_all();
    assert!(h.state().terms.is_empty(), "只进入提议的名称不建词条");
    // 接受 alice（提议中的条目），同时加入不是提议条目的 bob（同在模型的参考词库中）
    let names = verify(&h, &a, &["alice", "bob"]);
    assert_eq!(names, ["alice", "bob"]);
    assert_eq!(category(&h, "alice"), TermCategory::Character);
    assert_eq!(
        category(&h, "bob"),
        TermCategory::Unknown,
        "模型的参考词库已停用"
    );
}

/// 提供方输出：按名称解析（词条名、别名、该模型参考词库中等价的参考词条），其它参考词库的等价关系
/// 不参与；资源库只新增被自动填充写进基准的不同名称，分类取自模型的参考词库；只进入提议的名称不建词条；
/// 重新扫描、标签表更新后资源库词条数不变。
#[test]
fn provider_output_resolves_names_and_creates_only_auto_filled_terms() {
    let h = Harness::new();
    let model = model_vocabulary(&h).id;
    let other = h
        .app
        .import_reference_vocabulary(csv_import("other", "solo,0\n"))
        .unwrap();
    let girl = term(&h, "girl_one", TermCategory::General);
    let alone = term(&h, "alone", TermCategory::General);
    let hair = term(&h, "long hair", TermCategory::General);
    h.app
        .patch_term(
            hair,
            crate::TermPatch {
                add_aliases: vec!["long_hair".into()],
                ..Default::default()
            },
        )
        .unwrap();
    group(
        &h,
        1,
        &[MemberRef::Library(girl), reference(&h, model, "1girl")],
    );
    group(
        &h,
        2,
        &[MemberRef::Library(alone), reference(&h, other, "solo")],
    );
    let before = h.state().terms.len();
    let assets: Vec<_> = (1..=3).map(|n| h.seed_asset(n)).collect();
    let job = h
        .app
        .annotate(crate::AnnotateRequest {
            assets: assets.clone(),
            runs: vec![
                crate::RunRequest {
                    provider: descrit_domain::PROVIDER_WD14.into(),
                    model_id: TEST_MODEL.into(),
                    kinds: None,
                    general_threshold: Some(0.05),
                    character_threshold: None,
                }
                .into(),
            ],
        })
        .unwrap();
    h.run_all();
    let s = h.state();
    let b = &s.baselines[&assets[0]];
    let names: Vec<&str> = b
        .term_ids
        .iter()
        .map(|t| s.terms[t].name.as_str())
        .collect();
    assert_eq!(
        names,
        ["alice", "girl_one", "solo", "long hair", "smile", "^_^"]
    );
    // 新建的恰好是自动填充写进基准、且不在资源库中的名称
    assert_eq!(s.terms.len(), before + 4);
    assert_eq!(category(&h, "alice"), TermCategory::Character);
    assert_eq!(category(&h, "solo"), TermCategory::General);
    assert_eq!(traits(&h, "^_^"), [descrit_domain::TermTrait::Verbatim]);
    assert!(matches!(
        h.state().jobs[&job].result().unwrap(),
        descrit_domain::JobResult::Annotate { new_terms: 4, .. }
    ));

    // 只进入提议：不建词条（bob 的置信度 0.5 低于 character 阈值时不出现；这里把阈值降低）
    let n = h.state().terms.len();
    h.app
        .patch_settings(crate::AutofillPatch {
            tags: Some(None),
            rating: Some(None),
            ..Default::default()
        })
        .unwrap();
    let c = h.seed_asset(9);
    h.app
        .annotate(crate::AnnotateRequest {
            assets: vec![c.clone()],
            runs: vec![
                crate::RunRequest {
                    provider: descrit_domain::PROVIDER_WD14.into(),
                    model_id: TEST_MODEL.into(),
                    kinds: Some(vec![descrit_domain::ProposalKind::Tags]),
                    general_threshold: None,
                    character_threshold: Some(0.4),
                }
                .into(),
            ],
        })
        .unwrap();
    h.run_all();
    let s = h.state();
    assert_eq!(s.terms.len(), n, "只进入提议的名称不建词条");
    let p = s
        .proposals
        .values()
        .find(|p| p.asset_id == c && p.status == descrit_domain::ProposalStatus::Pending)
        .unwrap();
    let entry_tags: Vec<&str> = p.entries.iter().filter_map(|e| e.tag()).collect();
    assert!(entry_tags.contains(&"bob") && entry_tags.contains(&"girl_one"));

    // 重新扫描、标签表更新后资源库词条数不变
    h.models.update(|m| {
        let model = m.models.get_mut(TEST_MODEL).unwrap();
        model.table.sha256 = "e".repeat(64);
        model.info.tags_sha256 = Some("e".repeat(64));
    });
    h.app.rescan_models().unwrap();
    assert_eq!(h.state().terms.len(), n);
}
