//! 测试：用存储层建库与写数据，再用读侧查询（SQLite 文件库，临时目录）。

use descrit_app::Store;
use descrit_domain::*;
use descrit_store::SqliteStore;

use crate::*;

struct Fixture {
    _dir: tempfile::TempDir,
    store: SqliteStore,
    q: Queries,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("q.sqlite");
    let store = SqliteStore::open(&path).unwrap();
    let q = Queries::open(&path, 2).unwrap();
    Fixture {
        _dir: dir,
        store,
        q,
    }
}

/// 写入资源及其初始基准（revision 0、empty），与导入一致。
fn insert(tx: &mut dyn descrit_app::Tx, a: &Asset) {
    tx.insert_asset(a).unwrap();
    let body = descrit_app::empty_document_json(ReferenceSize {
        width: a.width,
        height: a.height,
    });
    let hash = descrit_app::sha256_hex(body.as_bytes());
    tx.insert_blob(&hash, &body).unwrap();
    tx.insert_baseline(&a.id, &hash).unwrap();
}

fn t(s: i64) -> Timestamp {
    Timestamp::from_unix_millis(1_795_581_060_000 + s * 1000)
}

fn cid(n: u128) -> CollectionId {
    CollectionId(ulid::Ulid(n))
}

fn asset(n: u8, title: &str, imported: i64, size: u64, w: u32, h: u32, media: MediaType) -> Asset {
    Asset {
        id: AssetId::from_digest(&[n; 32]),
        media,
        byte_size: size,
        width: w,
        height: h,
        origin: AssetOrigin::Imported,
        title: title.into(),
        imported_at: t(imported),
    }
}

/// 10 个资源：部分排序键相同，用于检查 asset_id 升序的稳定性。
fn seed(f: &Fixture) -> Vec<Asset> {
    let assets: Vec<Asset> = (0u8..10)
        .map(|i| {
            let media = [MediaType::Jpeg, MediaType::Png, MediaType::Webp][usize::from(i % 3)];
            asset(
                i,
                &format!("{}img{}", if i % 2 == 0 { "A" } else { "b" }, i / 2),
                i64::from(i / 3),
                100 + u64::from(i % 4),
                10 + u32::from(i),
                10,
                media,
            )
        })
        .collect();
    let mut tx = f.store.begin().unwrap();
    for (i, a) in assets.iter().enumerate() {
        insert(tx.as_mut(), a);
        tx.insert_source(&Source {
            id: SourceId(ulid::Ulid(i as u128 + 1)),
            asset_id: a.id.clone(),
            importer: IMPORTER_LOCAL.into(),
            original_name: format!("rain/{i}-Street.png"),
            original_path: None,
            fetched_at: t(0),
        })
        .unwrap();
    }
    tx.commit().unwrap();
    assets
}

fn query(f: &Fixture, filter: AssetFilter) -> AssetPage {
    f.q.query_assets(&AssetQuery {
        filter,
        limit: Some(500),
        ..Default::default()
    })
    .unwrap()
}

fn all_pages(f: &Fixture, sort: AssetSort, limit: u32) -> Vec<AssetSummary> {
    let mut out = Vec::new();
    let mut cursor = None;
    loop {
        let page =
            f.q.query_assets(&AssetQuery {
                filter: AssetFilter::default(),
                sort,
                cursor: cursor.clone(),
                limit: Some(limit),
            })
            .unwrap();
        assert_eq!(page.total, 10);
        out.extend(page.items);
        match page.next_cursor {
            Some(c) => cursor = Some(c),
            None => return out,
        }
    }
}

#[test]
fn cursor_pagination_is_complete_and_stable_for_every_sort() {
    let f = fixture();
    let assets = seed(&f);
    let sorts = [
        AssetSort::ImportedDesc,
        AssetSort::ImportedAsc,
        AssetSort::TitleAsc,
        AssetSort::TitleDesc,
        AssetSort::SizeDesc,
        AssetSort::SizeAsc,
        AssetSort::PixelsDesc,
        AssetSort::PixelsAsc,
    ];
    for sort in sorts {
        let mut expected = assets.clone();
        expected.sort_by(|a, b| {
            let ord = match sort {
                AssetSort::ImportedDesc => b.imported_at.cmp(&a.imported_at),
                AssetSort::ImportedAsc => a.imported_at.cmp(&b.imported_at),
                AssetSort::TitleAsc => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
                AssetSort::TitleDesc => b.title.to_lowercase().cmp(&a.title.to_lowercase()),
                AssetSort::SizeDesc => b.byte_size.cmp(&a.byte_size),
                AssetSort::SizeAsc => a.byte_size.cmp(&b.byte_size),
                AssetSort::PixelsDesc => (b.width * b.height).cmp(&(a.width * a.height)),
                AssetSort::PixelsAsc => (a.width * a.height).cmp(&(b.width * b.height)),
            };
            ord.then_with(|| a.id.cmp(&b.id))
        });
        let expected: Vec<_> = expected.into_iter().map(|a| a.id).collect();
        for limit in [1, 3, 10] {
            let got: Vec<_> = all_pages(&f, sort, limit)
                .into_iter()
                .map(|a| a.asset_id)
                .collect();
            assert_eq!(got, expected, "{sort:?} limit {limit}");
        }
    }
}

#[test]
fn cursor_must_match_sort_and_limit_is_bounded() {
    let f = fixture();
    seed(&f);
    let page =
        f.q.query_assets(&AssetQuery {
            limit: Some(2),
            ..Default::default()
        })
        .unwrap();
    let bad = AssetQuery {
        sort: AssetSort::TitleAsc,
        cursor: page.next_cursor,
        ..Default::default()
    };
    assert!(matches!(
        f.q.query_assets(&bad),
        Err(QueryError::Invalid(_))
    ));
    let garbage = AssetQuery {
        cursor: Some("nothex".into()),
        ..Default::default()
    };
    assert!(matches!(
        f.q.query_assets(&garbage),
        Err(QueryError::Invalid(_))
    ));
    for limit in [0, 501] {
        let q = AssetQuery {
            limit: Some(limit),
            ..Default::default()
        };
        assert!(matches!(f.q.query_assets(&q), Err(QueryError::Invalid(_))));
    }
}

#[test]
fn filters_combine() {
    let f = fixture();
    let assets = seed(&f);
    let count = |filter: AssetFilter| query(&f, filter).total;
    assert_eq!(count(AssetFilter::default()), 10);
    assert_eq!(
        count(AssetFilter {
            text: Some("aIMG".into()),
            ..Default::default()
        }),
        5,
        "标题不区分大小写"
    );
    assert_eq!(
        count(AssetFilter {
            text: Some("3-street".into()),
            ..Default::default()
        }),
        1,
        "来源文件名"
    );
    assert_eq!(
        count(AssetFilter {
            text: Some("%".into()),
            ..Default::default()
        }),
        0,
        "通配符按字面匹配"
    );
    assert_eq!(
        count(AssetFilter {
            mime: Some(vec![MediaType::Png]),
            ..Default::default()
        }),
        3
    );
    assert_eq!(
        count(AssetFilter {
            mime: Some(vec![]),
            ..Default::default()
        }),
        10,
        "空数组不限制"
    );
    assert_eq!(
        count(AssetFilter {
            min_width: Some(15),
            ..Default::default()
        }),
        5
    );
    assert_eq!(
        count(AssetFilter {
            min_height: Some(11),
            ..Default::default()
        }),
        0
    );
    assert_eq!(
        count(AssetFilter {
            imported_after: Some(t(1)),
            imported_before: Some(t(3)),
            ..Default::default()
        }),
        6
    );
    assert_eq!(
        count(AssetFilter {
            origin: Some(AssetOrigin::Derived),
            ..Default::default()
        }),
        0
    );
    assert_eq!(
        count(AssetFilter {
            review_states: Some(vec![ReviewState::Verified]),
            ..Default::default()
        }),
        0
    );
    assert_eq!(
        count(AssetFilter {
            review_states: Some(vec![ReviewState::Empty]),
            ..Default::default()
        }),
        10
    );

    let mut tx = f.store.begin().unwrap();
    tx.set_asset_status(
        &[assets[0].id.clone()],
        AssetStatus::Active,
        AssetStatus::Trashed,
        t(9),
    )
    .unwrap();
    tx.commit().unwrap();
    assert_eq!(count(AssetFilter::default()), 9, "默认只看 active");
    let trashed = query(
        &f,
        AssetFilter {
            status: Some(AssetStatus::Trashed),
            ..Default::default()
        },
    );
    assert_eq!(trashed.items.len(), 1);
    assert_eq!(trashed.items[0].trashed_at, Some(t(9)));

    let stats = f.q.library_stats().unwrap();
    assert_eq!(
        (stats.active, stats.trashed, stats.by_review_state.empty),
        (9, 1, 9)
    );

    let except = vec![assets[1].id.clone()];
    let ids =
        f.q.select_asset_ids(
            &AssetFilter {
                mime: Some(vec![MediaType::Png]),
                ..Default::default()
            },
            &except,
        )
        .unwrap();
    assert_eq!(ids, vec![assets[4].id.clone(), assets[7].id.clone()]);
}

/// 文本筛选对非 ASCII 字母同样不区分大小写（标题、来源文件名、修改后的标题）。
#[test]
fn text_filter_folds_unicode_case() {
    let f = fixture();
    let items = [
        (1u8, "Ärger im Büro", "Fotos/ÉTÉ.png"),
        (2, "ΣΊΣΥΦΟΣ", "x.png"),
        (3, "雨の街", "旅行/КИЕВ.jpg"),
        (4, "plain", "plain.png"),
    ];
    let mut tx = f.store.begin().unwrap();
    for (n, title, name) in items {
        let a = asset(n, title, 0, 100, 10, 10, MediaType::Png);
        insert(tx.as_mut(), &a);
        tx.insert_source(&Source {
            id: SourceId(ulid::Ulid(u128::from(n))),
            asset_id: a.id.clone(),
            importer: IMPORTER_LOCAL.into(),
            original_name: name.into(),
            original_path: None,
            fetched_at: t(0),
        })
        .unwrap();
    }
    tx.commit().unwrap();
    let titles = |text: &str| -> Vec<String> {
        query(
            &f,
            AssetFilter {
                text: Some(text.into()),
                ..Default::default()
            },
        )
        .items
        .into_iter()
        .map(|a| a.title)
        .collect()
    };
    assert_eq!(titles("ärger"), vec!["Ärger im Büro"]);
    assert_eq!(titles("BÜRO"), vec!["Ärger im Büro"]);
    assert_eq!(titles("été"), vec!["Ärger im Büro"], "来源文件名");
    assert_eq!(titles("σίσυφος"), vec!["ΣΊΣΥΦΟΣ"]);
    assert_eq!(titles("киев"), vec!["雨の街"]);
    assert_eq!(titles("雨の"), vec!["雨の街"]);

    // 修改标题后按新标题匹配
    let id = AssetId::from_digest(&[4; 32]);
    let mut tx = f.store.begin().unwrap();
    assert!(tx.set_asset_title(&id, "Ölgemälde").unwrap());
    tx.commit().unwrap();
    assert_eq!(titles("ÖLGEMÄLDE"), vec!["Ölgemälde"]);
}

#[test]
fn collections_manual_smart_nested_and_cycles() {
    let f = fixture();
    let assets = seed(&f);
    let manual = Collection::new(
        cid(1),
        "手动".into(),
        CollectionKind::Manual,
        None,
        None,
        t(0),
    )
    .unwrap();
    let png = AssetFilter {
        mime: Some(vec![MediaType::Png]),
        ..Default::default()
    };
    let smart = Collection::new(
        cid(2),
        "PNG".into(),
        CollectionKind::Smart,
        None,
        Some(png),
        t(1),
    )
    .unwrap();
    // 引用智能集合 2，再加宽度条件
    let nested_filter = AssetFilter {
        collection_id: Some(cid(2)),
        min_width: Some(14),
        ..Default::default()
    };
    let nested = Collection::new(
        cid(3),
        "宽 PNG".into(),
        CollectionKind::Smart,
        None,
        Some(nested_filter),
        t(2),
    )
    .unwrap();
    // 4 与 5 互相引用
    let c4 = AssetFilter {
        collection_id: Some(cid(5)),
        ..Default::default()
    };
    let c5 = AssetFilter {
        collection_id: Some(cid(4)),
        ..Default::default()
    };
    let loop4 = Collection::new(
        cid(4),
        "环4".into(),
        CollectionKind::Smart,
        None,
        Some(c4),
        t(3),
    )
    .unwrap();
    let loop5 = Collection::new(
        cid(5),
        "环5".into(),
        CollectionKind::Smart,
        None,
        Some(c5),
        t(4),
    )
    .unwrap();
    let mut tx = f.store.begin().unwrap();
    for c in [&manual, &smart, &nested, &loop4, &loop5] {
        tx.insert_collection(c).unwrap();
    }
    tx.add_members(
        manual.id,
        &[
            assets[1].id.clone(),
            assets[4].id.clone(),
            assets[5].id.clone(),
        ],
        t(5),
    )
    .unwrap();
    tx.set_asset_status(
        &[assets[5].id.clone()],
        AssetStatus::Active,
        AssetStatus::Trashed,
        t(6),
    )
    .unwrap();
    tx.commit().unwrap();

    let in_coll = |id: u128, extra: AssetFilter| {
        query(
            &f,
            AssetFilter {
                collection_id: Some(cid(id)),
                ..extra
            },
        )
        .total
    };
    assert_eq!(
        in_coll(1, AssetFilter::default()),
        2,
        "手动集合的 active 成员"
    );
    assert_eq!(
        in_coll(
            1,
            AssetFilter {
                status: Some(AssetStatus::Trashed),
                ..Default::default()
            }
        ),
        1
    );
    assert_eq!(in_coll(2, AssetFilter::default()), 3);
    assert_eq!(
        in_coll(
            2,
            AssetFilter {
                min_width: Some(14),
                ..Default::default()
            }
        ),
        2,
        "与请求筛选取交集"
    );
    assert_eq!(in_coll(3, AssetFilter::default()), 2, "嵌套引用");
    assert_eq!(in_coll(4, AssetFilter::default()), 0, "循环引用为空");
    assert_eq!(in_coll(99, AssetFilter::default()), 0, "集合不存在");

    let list = f.q.collections().unwrap();
    let counts: Vec<_> = list
        .iter()
        .map(|c| (c.name.as_str(), c.asset_count))
        .collect();
    assert_eq!(
        counts,
        vec![
            ("手动", 2),
            ("PNG", 3),
            ("宽 PNG", 2),
            ("环4", 0),
            ("环5", 0)
        ]
    );
    assert!(list[0].filter.is_none() && list[1].filter.is_some());
    assert_eq!(f.q.collection(cid(3)).unwrap().unwrap().asset_count, 2);

    let detail = f.q.asset(&assets[4].id).unwrap().unwrap();
    assert_eq!(detail.collections.len(), 1);
    assert_eq!(detail.sources.len(), 1);
    assert_eq!(detail.sources[0].original_name, "rain/4-Street.png");
    assert_eq!(
        f.q.asset_media(&assets[4].id).unwrap(),
        Some(MediaType::Png)
    );
    assert!(
        f.q.asset(&AssetId::from_digest(&[99; 32]))
            .unwrap()
            .is_none()
    );
}

#[test]
fn job_views() {
    let f = fixture();
    let mk = |n: u128, s: i64| Job::new(JobId(ulid::Ulid(n)), JobParams::TrashPurge, None, t(s));
    let mut running = mk(1, 0);
    let queued_a = mk(2, 1);
    let mut held = mk(3, 2);
    held.held = true;
    let queued_b = mk(4, 3);
    let mut done = mk(5, 4);
    let mut tx = f.store.begin().unwrap();
    for j in [&running, &queued_a, &held, &queued_b, &done] {
        tx.insert_job(j).unwrap();
    }
    let items: Vec<JobItem> = (0..3)
        .map(|i| JobItem {
            key: format!("k{i}"),
            label: format!("l{i}"),
        })
        .collect();
    tx.insert_items(done.id, &items).unwrap();
    done.plan(3);
    done.start(t(5)).unwrap();
    let ok = ItemResult::Done {
        outcome: ItemOutcome::Purged,
        asset_id: None,
    };
    let bad = ItemResult::Failed(JobError::new(ErrorCode::Internal, "disk"));
    for (key, r) in [("k0", &ok), ("k1", &bad), ("k2", &bad)] {
        tx.set_item_result(done.id, key, r).unwrap();
        done.record(r);
    }
    done.finish(t(6));
    tx.update_job(&done).unwrap();
    running.plan(10);
    running.start(t(0)).unwrap();
    // 与真实时钟比较：开始时间取一个确定在过去的时刻
    running.started_at = Some(Timestamp::from_unix_millis(1_000_000_000_000));
    running.record(&ok);
    tx.update_job(&running).unwrap();
    tx.commit().unwrap();

    let page = f.q.jobs(&[], false, None, None).unwrap();
    let ids: Vec<_> = page.items.iter().map(|j| j.job_id).collect();
    assert_eq!(
        ids,
        vec![done.id, queued_b.id, held.id, queued_a.id, running.id],
        "created_at 倒序"
    );
    let by_id = |id: JobId| page.items.iter().find(|j| j.job_id == id).unwrap().clone();
    assert_eq!(by_id(queued_a.id).queue_position, Some(1));
    assert_eq!(by_id(queued_b.id).queue_position, Some(2));
    assert_eq!(by_id(held.id).queue_position, None, "finish 前不参与排队");
    assert!(by_id(running.id).eta_seconds.is_some());
    let d = by_id(done.id);
    assert_eq!(d.result, Some(JobResult::TrashPurge { purged: 1 }));
    assert_eq!(d.first_item_error.unwrap().message, "disk");
    assert_eq!(d.progress.total, Some(3));
    assert!(d.retryable, "已结束且有可重试的失败项");
    let with_failed = |statuses: &[JobStatus]| -> Vec<JobId> {
        f.q.jobs(statuses, true, None, None)
            .unwrap()
            .items
            .iter()
            .map(|j| j.job_id)
            .collect()
    };
    assert_eq!(with_failed(&[]), vec![done.id], "只返回有失败项的任务");
    assert_eq!(
        with_failed(&[JobStatus::Done]),
        vec![done.id],
        "与 status 取交集"
    );
    assert!(with_failed(&[JobStatus::Queued, JobStatus::Running]).is_empty());
    assert!(!by_id(running.id).retryable && !by_id(queued_a.id).retryable);

    // 失败项只因内容失败时不可重试；整体失败的任务可重试
    let mut content_only = mk(6, 7);
    let mut whole = mk(7, 8);
    let mut tx = f.store.begin().unwrap();
    tx.insert_job(&content_only).unwrap();
    tx.insert_job(&whole).unwrap();
    tx.insert_items(content_only.id, &items[..2]).unwrap();
    content_only.plan(2);
    content_only.start(t(9)).unwrap();
    for (key, code) in [
        ("k0", ErrorCode::UnsupportedMedia),
        ("k1", ErrorCode::MediaTooLarge),
    ] {
        let r = ItemResult::Failed(JobError::new(code, "content"));
        tx.set_item_result(content_only.id, key, &r).unwrap();
        content_only.record(&r);
    }
    content_only.finish(t(10));
    tx.update_job(&content_only).unwrap();
    whole.start(t(9)).unwrap();
    whole.fail(JobError::new(ErrorCode::Internal, "boom"), t(10));
    tx.update_job(&whole).unwrap();
    tx.commit().unwrap();
    assert!(!f.q.job(content_only.id).unwrap().unwrap().retryable);
    assert!(f.q.job(whole.id).unwrap().unwrap().retryable);

    let first =
        f.q.jobs(&[JobStatus::Queued], false, Some(1), None)
            .unwrap();
    assert_eq!(first.items.len(), 1);
    let second =
        f.q.jobs(
            &[JobStatus::Queued],
            false,
            Some(1),
            first.next_cursor.as_deref(),
        )
        .unwrap();
    let third =
        f.q.jobs(
            &[JobStatus::Queued],
            false,
            Some(1),
            second.next_cursor.as_deref(),
        )
        .unwrap();
    assert_eq!(third.items.len(), 1);
    assert!(third.next_cursor.is_none());
    assert!(matches!(
        f.q.jobs(&[], false, Some(0), None),
        Err(QueryError::Invalid(_))
    ));

    let failed =
        f.q.job_items(done.id, &[ItemStatus::Failed], Some(1), None)
            .unwrap()
            .unwrap();
    assert_eq!(failed.items[0].item_key, "k1");
    let rest =
        f.q.job_items(
            done.id,
            &[ItemStatus::Failed],
            Some(1),
            failed.next_cursor.as_deref(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(rest.items[0].item_key, "k2");
    assert!(rest.next_cursor.is_none());
    assert!(
        f.q.job_items(JobId(ulid::Ulid(77)), &[], None, None)
            .unwrap()
            .is_none()
    );
    assert!(f.q.job(JobId(ulid::Ulid(77))).unwrap().is_none());
}

/// 每种排序都应直接走索引，不需要临时排序。
#[test]
fn sorted_pages_use_indexes() {
    let f = fixture();
    seed(&f);
    let conn = rusqlite::Connection::open_with_flags(
        f._dir.path().join("q.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    for (expr, dir) in [
        ("a.imported_at", "DESC"),
        ("a.imported_at", "ASC"),
        ("a.title COLLATE NOCASE", "ASC"),
        ("a.title COLLATE NOCASE", "DESC"),
        ("a.byte_size", "DESC"),
        ("a.byte_size", "ASC"),
        ("(a.width * a.height)", "DESC"),
        ("(a.width * a.height)", "ASC"),
    ] {
        let sql = format!(
            "EXPLAIN QUERY PLAN SELECT a.asset_id FROM assets a WHERE a.status = 'active' ORDER BY {expr} {dir}, a.asset_id ASC LIMIT 201"
        );
        let plan: Vec<String> = conn
            .prepare(&sql)
            .unwrap()
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            !plan.iter().any(|p| p.contains("TEMP B-TREE")),
            "{expr} {dir}: {plan:?}"
        );
    }
}

/// 自动补全：前缀组在前、包含组在后；组内按 usage 降序、name 升序；通过别名命中时带 matched_alias；
/// 同一词条只出现一次；查询中的 `_` 按字面匹配。
#[test]
fn autocomplete_orders_prefix_usage_and_aliases() {
    let f = fixture();
    let mut tx = f.store.begin().unwrap();
    let id = |tx: &mut Box<dyn descrit_app::Tx + '_>, name: &str| {
        tx.insert_term(name, TermCategory::General, &[]).unwrap()
    };
    let hair_a = id(&mut tx, "hair_a");
    let hair_b = id(&mut tx, "hair_b");
    let long = id(&mut tx, "long_hair");
    let fur = id(&mut tx, "fur");
    let both = id(&mut tx, "hair_both");
    tx.insert_alias("hairy", fur).unwrap();
    tx.insert_alias("hair both", both).unwrap();
    tx.insert_alias("x_hair_y", hair_a).unwrap();
    tx.insert_blob("h", "{}").unwrap();
    // usage：hair_b 3、long_hair 4、hair_a 1、fur 1、hair_both 0
    let usage = [(hair_b, 3), (long, 4), (hair_a, 1), (fur, 1)];
    let mut n = 0u8;
    for (term, count) in usage {
        for _ in 0..count {
            n += 1;
            let a = asset(n, "t", 0, 1, 10, 10, MediaType::Png);
            insert(tx.as_mut(), &a);
            tx.write_baseline(&descrit_app::BaselineWrite {
                asset_id: a.id.clone(),
                revision: 1,
                review_state: ReviewState::Verified,
                protected: false,
                content_hash: "h".into(),
                content: BaselineContent::default(),
                term_ids: vec![term],
                item_terms: vec![],
                updated_at: t(1),
            })
            .unwrap();
        }
    }
    tx.commit().unwrap();
    let page = f.q.terms(Some("Hair"), &[], None, None).unwrap();
    let got: Vec<(&str, Option<&str>, u64)> = page
        .items
        .iter()
        .map(|m| (m.name.as_str(), m.matched_alias.as_deref(), m.usage))
        .collect();
    assert_eq!(
        got,
        vec![
            ("hair_b", None, 3),
            ("fur", Some("hairy"), 1),
            ("hair_a", None, 1),
            ("hair_both", None, 0),
            ("long_hair", None, 4),
        ]
    );
    // `_` 不是通配符：「r_a」只命中 hair_a（以及以 _ 为字面字符的别名）
    let page = f.q.terms(Some("r_a"), &[], None, None).unwrap();
    let names: Vec<&str> = page.items.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, vec!["hair_a"]);
    let page = f.q.terms(Some("rxa"), &[], None, None).unwrap();
    assert!(page.items.is_empty());
    // 分类筛选与上限
    let page =
        f.q.terms(Some("hair"), &[TermCategory::Character], None, None)
            .unwrap();
    assert!(page.items.is_empty());
    assert!(f.q.terms(Some("hair"), &[], Some(51), None).is_err());
    let page = f.q.terms(Some("hair"), &[], Some(2), None).unwrap();
    assert_eq!(page.items.len(), 2);
}
