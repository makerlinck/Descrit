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
    // net 类（获取）与 cpu 类分别排队
    let mut fetch = Job::new(
        JobId(ulid::Ulid(60)),
        JobParams::Fetch {
            item_id: "wd-vit-tagger-v3".into(),
            source: None,
        },
        Some("wd-vit-tagger-v3".into()),
        t(2),
    );
    fetch.resource_class = descrit_domain::ResourceClass::Net;
    let mut tx = f.store.begin().unwrap();
    for j in [&running, &queued_a, &held, &queued_b, &done, &fetch] {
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
        vec![
            done.id,
            queued_b.id,
            fetch.id,
            held.id,
            queued_a.id,
            running.id
        ],
        "created_at 倒序（相同时按 job_id 倒序）"
    );
    let by_id = |id: JobId| page.items.iter().find(|j| j.job_id == id).unwrap().clone();
    assert_eq!(by_id(queued_a.id).queue_position, Some(1));
    assert_eq!(by_id(queued_b.id).queue_position, Some(2));
    assert_eq!(
        by_id(fetch.id).queue_position,
        Some(1),
        "net 类从 1 开始，与 cpu 类分别编号"
    );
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
    let fourth =
        f.q.jobs(
            &[JobStatus::Queued],
            false,
            Some(1),
            third.next_cursor.as_deref(),
        )
        .unwrap();
    assert_eq!(fourth.items.len(), 1);
    assert!(
        fourth.next_cursor.is_none(),
        "排队中的 4 个（含 held 与 net 类）"
    );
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

/// 获取任务按最近的速率估计剩余时间；超过 10 秒没有新数据（停滞）或没有速率时不估计。
#[test]
fn fetch_eta_is_null_when_the_download_stalls() {
    let f = fixture();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let cases = [
        (Some(100.0), Some(now - 1_000), Some(5.0)),
        (Some(100.0), Some(now - 60_000), None),
        (Some(100.0), None, None),
        (None, Some(now - 1_000), None),
    ];
    let mut tx = f.store.begin().unwrap();
    let mut ids = Vec::new();
    for (n, (rate, received_at, _)) in cases.iter().enumerate() {
        let item = format!("item-{n}");
        let mut job = Job::new(
            JobId(ulid::Ulid(100 + n as u128)),
            JobParams::Fetch {
                item_id: item.clone(),
                source: None,
            },
            Some(item),
            t(0),
        );
        job.resource_class = ResourceClass::Net;
        job.start(t(1)).unwrap();
        job.total = Some(1000);
        job.done = 500;
        job.fetch.rate = *rate;
        job.fetch.received_at = received_at.map(Timestamp::from_unix_millis);
        tx.insert_job(&job).unwrap();
        ids.push(job.id);
    }
    tx.commit().unwrap();
    let page = f.q.jobs(&[], false, None, None).unwrap();
    for (id, (.., eta)) in ids.iter().zip(cases) {
        let view = page.items.iter().find(|j| j.job_id == *id).unwrap();
        assert_eq!(view.eta_seconds, eta, "{id}");
    }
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
    let page =
        f.q.terms(&TermListQuery {
            q: Some("Hair"),
            categories: &[],
            limit: None,
            ..Default::default()
        })
        .unwrap();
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
    let page =
        f.q.terms(&TermListQuery {
            q: Some("r_a"),
            categories: &[],
            limit: None,
            ..Default::default()
        })
        .unwrap();
    let names: Vec<&str> = page.items.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, vec!["hair_a"]);
    let page =
        f.q.terms(&TermListQuery {
            q: Some("rxa"),
            categories: &[],
            limit: None,
            ..Default::default()
        })
        .unwrap();
    assert!(page.items.is_empty());
    // 分类筛选与上限
    let page =
        f.q.terms(&TermListQuery {
            q: Some("hair"),
            categories: &[TermCategory::Character],
            limit: None,
            ..Default::default()
        })
        .unwrap();
    assert!(page.items.is_empty());
    assert!(
        f.q.terms(&TermListQuery {
            q: Some("hair"),
            categories: &[],
            limit: Some(51),
            ..Default::default()
        })
        .is_err()
    );
    let page =
        f.q.terms(&TermListQuery {
            q: Some("hair"),
            categories: &[],
            limit: Some(2),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.items.len(), 2);
}

/// 参考词条建议的合并（每个参考词库各取前 k 个）：顺序靠后的参考词库中 count 更高的同名词条被跳过时，
/// 仍按胜者自己的 count 给出精确的前 limit 个；前缀与包含的两条路径；exclude 与分类筛选。
#[test]
fn reference_suggestions_are_exact_when_duplicates_are_skipped() {
    let f = fixture();
    let vocab = |n: u128, name: &str, priority: u32| descrit_app::ReferenceVocabularyRecord {
        id: VocabularyId(ulid::Ulid(n)),
        name: name.into(),
        origin: VocabularyOrigin::File {
            file_name: None,
            format: ReferenceFormat::Csv,
        },
        enabled: true,
        priority,
        category_map: CategoryMap::from_preset(CategoryPreset::Booru, ["0", "4", "9"]),
        tags_sha256: None,
        verbatim_list: None,
        note: None,
        term_count: 0,
        source_counts: Default::default(),
        created_at: t(0),
        updated_at: t(0),
    };
    let input = |name: &str, src: &str, count: u64| descrit_app::ReferenceTermInput {
        name: name.into(),
        source_category: src.into(),
        count: Some(count),
    };
    let (a, b) = (vocab(1, "a", 0), vocab(2, "b", 1));
    let mut tx = f.store.begin().unwrap();
    tx.insert_reference_vocabulary(&a).unwrap();
    tx.insert_reference_vocabulary(&b).unwrap();
    tx.insert_reference_terms(
        a.id,
        &[
            input("x_a1", "0", 10),
            input("x_a2", "0", 9),
            input("x_dup1", "0", 1),
            input("x_dup2", "0", 1),
            input("x_ex", "9", 5000),
            input("y_x_ab", "4", 3),
        ],
    )
    .unwrap();
    tx.insert_reference_terms(
        b.id,
        &[
            input("x_dup1", "0", 1000),
            input("x_dup2", "0", 900),
            input("x_b3", "0", 800),
            input("y_x_cd", "0", 7),
        ],
    )
    .unwrap();
    tx.commit().unwrap();
    let suggest = |q: &str, limit: u32, cats: &[TermCategory]| -> Vec<(String, String)> {
        f.q.reference_terms(Some(q), &[], cats, Some(limit), None)
            .unwrap()
            .items
            .into_iter()
            .map(|m| (m.name, m.vocabulary_name))
            .collect()
    };
    let pairs = |v: &[(&str, &str)]| -> Vec<(String, String)> {
        v.iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect()
    };
    assert_eq!(suggest("x", 2, &[]), pairs(&[("x_b3", "b"), ("x_a1", "a")]));
    assert_eq!(
        suggest("x", 10, &[]),
        pairs(&[
            ("x_b3", "b"),
            ("x_a1", "a"),
            ("x_a2", "a"),
            ("x_dup1", "a"),
            ("x_dup2", "a"),
            ("y_x_cd", "b"),
            ("y_x_ab", "a"),
        ]),
        "前缀组在前（exclude 的 x_ex 不返回），包含组在后；同名的取 a 的"
    );
    // 三元组索引的包含组
    assert_eq!(
        suggest("_x_", 10, &[]),
        pairs(&[("y_x_cd", "b"), ("y_x_ab", "a")])
    );
    assert_eq!(
        suggest("x", 10, &[TermCategory::Character]),
        pairs(&[("y_x_ab", "a")])
    );
}

fn file_vocabulary(n: u128, name: &str, priority: u32) -> descrit_app::ReferenceVocabularyRecord {
    descrit_app::ReferenceVocabularyRecord {
        id: VocabularyId(ulid::Ulid(n)),
        name: name.into(),
        origin: VocabularyOrigin::File {
            file_name: None,
            format: ReferenceFormat::Csv,
        },
        enabled: true,
        priority,
        category_map: CategoryMap::from_preset(CategoryPreset::Booru, ["0", "4", "9"]),
        tags_sha256: None,
        verbatim_list: None,
        note: None,
        term_count: 0,
        source_counts: Default::default(),
        created_at: t(0),
        updated_at: t(0),
    }
}

fn reference_input(name: &str, src: &str, count: u64) -> descrit_app::ReferenceTermInput {
    descrit_app::ReferenceTermInput {
        name: name.into(),
        source_category: src.into(),
        count: Some(count),
    }
}

fn suggested(f: &Fixture, q: &str, cats: &[TermCategory]) -> Vec<(String, String)> {
    f.q.reference_terms(Some(q), &[], cats, Some(20), None)
        .unwrap()
        .items
        .into_iter()
        .map(|m| (m.name, m.vocabulary_name))
        .collect()
}

/// 契约 `listReferenceTerms` 的处理顺序：先去掉 exclude，再按名称去重（priority 最前的胜出），最后按 category
/// 筛选胜者的分类。前缀、三元组包含与不足 3 个字符的包含三条路径各验证一次。
#[test]
fn reference_suggestions_dedupe_before_the_category_filter() {
    let f = fixture();
    let (a, b) = (file_vocabulary(1, "a", 0), file_vocabulary(2, "b", 1));
    let mut tx = f.store.begin().unwrap();
    tx.insert_reference_vocabulary(&a).unwrap();
    tx.insert_reference_vocabulary(&b).unwrap();
    // hair_x：a 中映射为 exclude；hat_y：a 中为 general、b 中为 character
    tx.insert_reference_terms(
        a.id,
        &[
            reference_input("hair_x", "9", 50),
            reference_input("hat_y", "0", 10),
        ],
    )
    .unwrap();
    tx.insert_reference_terms(
        b.id,
        &[
            reference_input("hair_x", "0", 5),
            reference_input("hat_y", "4", 900),
        ],
    )
    .unwrap();
    tx.commit().unwrap();
    let pair = |n: &str, v: &str| vec![(n.to_string(), v.to_string())];
    let none: Vec<(String, String)> = Vec::new();
    let general = [TermCategory::General];
    let character = [TermCategory::Character];
    // (a) 优先的参考词库把名称映射为 exclude：返回顺序靠后、不是 exclude 的那一条
    for q in ["hair", "ir_", "r_"] {
        assert_eq!(suggested(&f, q, &[]), pair("hair_x", "b"), "{q}");
        assert_eq!(suggested(&f, q, &general), pair("hair_x", "b"), "{q}");
        assert_eq!(suggested(&f, q, &character), none, "{q}");
    }
    // (b) 胜者（a 的 general）不通过分类筛选时不返回这个名称，即使 b 的 character 能通过
    for q in ["hat", "at_", "t_"] {
        assert_eq!(suggested(&f, q, &[]), pair("hat_y", "a"), "{q}");
        assert_eq!(suggested(&f, q, &general), pair("hat_y", "a"), "{q}");
        assert_eq!(suggested(&f, q, &character), none, "{q}");
    }
    // 只查 b 时 b 的词条就是胜者
    let only_b =
        f.q.reference_terms(Some("hat"), &[b.id], &character, None, None)
            .unwrap();
    assert_eq!(only_b.items.len(), 1);
    assert_eq!(only_b.items[0].category, TermCategory::Character);
}

/// 去重按有效分类（契约 `63e3fe3`）：同名的取 priority 最前、分类不是 unknown 的那条（按它的 count
/// 排序），都是 unknown 时取 priority 最前的那条；exclude 的先去掉；之后才按 category 筛选。
#[test]
fn reference_suggestions_dedupe_by_effective_category() {
    let f = fixture();
    // 来源分类 "7" 没有映射：unknown；"9" 映射为 exclude
    let (a, b, c) = (
        file_vocabulary(1, "a", 0),
        file_vocabulary(2, "b", 1),
        file_vocabulary(3, "c", 2),
    );
    let mut tx = f.store.begin().unwrap();
    for v in [&a, &b, &c] {
        tx.insert_reference_vocabulary(v).unwrap();
    }
    tx.insert_reference_terms(
        a.id,
        &[
            reference_input("cap_u", "7", 900), // a 中 unknown、count 很高
            reference_input("cup_u", "7", 3),
            reference_input("cop_x", "9", 50),
        ],
    )
    .unwrap();
    tx.insert_reference_terms(
        b.id,
        &[
            reference_input("cap_u", "7", 800), // b 中同样 unknown
            reference_input("cup_u", "7", 2),
            reference_input("cop_x", "7", 40), // a 中 exclude 先去掉：b 的 unknown 排在 c 的 character 之前也不算
        ],
    )
    .unwrap();
    tx.insert_reference_terms(
        c.id,
        &[
            reference_input("cap_u", "4", 1), // c 中 character：有效分类，胜者，按 1 排序
            reference_input("cop_x", "0", 5),
            reference_input("cz_only", "7", 4),
        ],
    )
    .unwrap();
    tx.commit().unwrap();
    let pairs = |q: &str, cats: &[TermCategory]| suggested(&f, q, cats);
    let p = |n: &str, v: &str| (n.to_string(), v.to_string());
    // 胜者：cap_u → c（character，count 1）；cop_x → c（general，count 5；a 的 exclude 去掉、b 的 unknown 不算）；
    // cup_u → a（都是 unknown，取 priority 最前，count 3）；cz_only → c（只有一条）
    assert_eq!(
        pairs("c", &[]),
        [
            p("cop_x", "c"),
            p("cz_only", "c"),
            p("cup_u", "a"),
            p("cap_u", "c")
        ],
        "按胜者的 count 排序"
    );
    assert_eq!(pairs("cap", &[TermCategory::Character]), [p("cap_u", "c")]);
    assert_eq!(
        pairs("cap", &[TermCategory::Unknown]),
        Vec::<(String, String)>::new(),
        "有效分类是 character，unknown 的筛选不返回它"
    );
    assert_eq!(
        pairs("c", &[TermCategory::Unknown]),
        [p("cz_only", "c"), p("cup_u", "a")]
    );
    assert_eq!(pairs("cop", &[TermCategory::General]), [p("cop_x", "c")]);
    // 包含组（不足 3 个字符与三元组索引两条路径）同样
    assert_eq!(pairs("p_u", &[]), [p("cup_u", "a"), p("cap_u", "c")]);
    assert_eq!(pairs("_u", &[]), [p("cup_u", "a"), p("cap_u", "c")]);
    // 只查 a、b 时没有具体分类：cap_u 的胜者是 a（unknown，count 900）
    let only_ab =
        f.q.reference_terms(Some("cap"), &[a.id, b.id], &[], None, None)
            .unwrap();
    assert_eq!(
        only_ab
            .items
            .iter()
            .map(|i| (i.vocabulary_id, i.category, i.count))
            .collect::<Vec<_>>(),
        [(a.id, TermCategory::Unknown, Some(900))]
    );
}

/// q 中的控制字符（Unicode Cc：U+0000–U+001F、U+007F–U+009F）按空格处理：NUL 曾使三元组索引的
/// MATCH 表达式无法解析（500）。名称中不含控制字符，所以 `long<控制字符>hair` 与 `long hair` 匹配同样的词条。
#[test]
fn reference_suggestions_treat_control_characters_as_spaces() {
    let f = fixture();
    let a = file_vocabulary(1, "a", 0);
    let mut tx = f.store.begin().unwrap();
    tx.insert_reference_vocabulary(&a).unwrap();
    tx.insert_reference_terms(
        a.id,
        &[
            reference_input("long_hair", "0", 10),
            reference_input("very_long_hair", "0", 5),
        ],
    )
    .unwrap();
    tx.commit().unwrap();
    let names =
        |q: &str| -> Vec<String> { suggested(&f, q, &[]).into_iter().map(|(n, _)| n).collect() };
    for c in (0u32..0x20)
        .chain(0x7f..0xa0)
        .map(|c| char::from_u32(c).unwrap())
    {
        assert!(c.is_control());
        for q in [
            format!("long{c}hair"),
            format!("{c}long hair{c}"),
            format!("ng{c}ha"),
        ] {
            assert_eq!(names(&q), ["long_hair", "very_long_hair"], "{q:?}");
        }
        for q in [
            c.to_string(),
            format!("{c}{c}{c}"),
            format!("{c}\"{c}"),
            format!("zz{c}zz"),
        ] {
            assert_eq!(names(&q), Vec::<String>::new(), "{q:?}");
        }
    }
}

/// 不足 3 个字符的包含匹配只在所查参考词库**合计** count 最高的 5 000 个（不是 exclude 的）参考词条中查找。
#[test]
fn short_contains_pool_is_combined_across_vocabularies() {
    let f = fixture();
    let (a, b) = (file_vocabulary(1, "a", 0), file_vocabulary(2, "b", 1));
    let mut tx = f.store.begin().unwrap();
    tx.insert_reference_vocabulary(&a).unwrap();
    tx.insert_reference_vocabulary(&b).unwrap();
    // a：4 998 个不匹配的词条（count 1002..5999），3 个匹配但映射为 exclude、count 很高的词条
    let mut rows: Vec<_> = (2..5000)
        .map(|i| reference_input(&format!("pa{i:04}"), "0", 1000 + i))
        .collect();
    rows.extend((0..3).map(|i| reference_input(&format!("zq_ex{i}"), "9", 1_000_000)));
    tx.insert_reference_terms(a.id, &rows).unwrap();
    tx.insert_reference_terms(
        b.id,
        &[
            reference_input("aq_hi", "0", 100_000),
            reference_input("aq_lo", "0", 999),
        ],
    )
    .unwrap();
    tx.commit().unwrap();
    let names = |f: &Fixture| -> Vec<String> {
        suggested(f, "q_", &[])
            .into_iter()
            .map(|(n, _)| n)
            .collect()
    };
    // 不是 exclude 的合计 5 000 个：a 的 4 998 个 + aq_hi + aq_lo（exclude 的词条不占名额）
    assert_eq!(names(&f), ["aq_hi", "aq_lo"]);
    // a 再多一个 count 高于 999 的词条：aq_lo 落到合计的前 5 000 个之外（按参考词库各取前 5 000 个时仍在其中）
    let mut tx = f.store.begin().unwrap();
    tx.insert_reference_terms(a.id, &[reference_input("pa0001", "0", 1001)])
        .unwrap();
    tx.commit().unwrap();
    assert_eq!(names(&f), ["aq_hi"]);
    // 前缀匹配不受此限
    assert_eq!(suggested(&f, "aq", &[]).len(), 2);
}

/// 筛选与暴力计算一致（加入 has_issues）：随机的基准内容、回收站、多成员的等价组、组内与跨等价类的
/// 蕴含、open 问题；随机组合的条件下，每页的 total、逐页取完的结果与展开选择都等于暴力计算的结果。覆盖计数的各条路径（统计表、词条一侧、
/// 资源列表归并、逐行）与词条条件的两种页面形式（密集的逐行探查、稀疏的 IN）。
#[test]
fn filters_match_brute_force_with_equivalence_and_implication() {
    use std::collections::{BTreeMap, BTreeSet};

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
        fn chance(&mut self, p: f64) -> bool {
            (self.next() >> 11) as f64 / (1u64 << 53) as f64 <= p
        }
    }
    let f = fixture();
    let mut rng = Rng(42);
    const TERMS: usize = 24;
    let names: Vec<String> = (0..TERMS).map(|i| format!("t{i:02}")).collect();
    let groups: [&[usize]; 3] = [&[1, 5], &[2, 9, 13], &[17, 21]];
    // 组内（7→1、11→5）、间接（19→7）、跨等价类（13→17：第二组的类蕴含第三组的类）
    let implications: [(usize, usize); 7] = [
        (7, 1),
        (11, 5),
        (3, 2),
        (13, 17),
        (19, 7),
        (22, 23),
        (15, 9),
    ];

    struct Row {
        id: AssetId,
        trashed: bool,
        state: ReviewState,
        protected: bool,
        rating: Option<Rating>,
        width: u32,
        terms: BTreeSet<usize>,
        /// 有 open 的 pending_proposals 问题（open_issues > 0）
        issues: bool,
    }
    let mut rows: Vec<Row> = Vec::new();
    let mut tx = f.store.begin().unwrap();
    let ids: Vec<TermId> = names
        .iter()
        .map(|n| tx.insert_term(n, TermCategory::General, &[]).unwrap())
        .collect();
    for (i, g) in groups.iter().enumerate() {
        let gid = EquivalenceGroupId(ulid::Ulid(1000 + i as u128));
        tx.insert_equivalence_group(gid, t(0)).unwrap();
        for m in *g {
            tx.insert_equivalence_member(gid, descrit_app::MemberRef::Library(ids[*m]))
                .unwrap();
        }
    }
    let mut by_from: BTreeMap<usize, Vec<TermId>> = BTreeMap::new();
    for (from, to) in implications {
        by_from.entry(from).or_default().push(ids[to]);
    }
    for (from, to) in &by_from {
        tx.set_implications(ids[*from], to).unwrap();
    }
    tx.insert_blob("h", "{}").unwrap();
    for n in 0u8..240 {
        let a = asset(
            n,
            &format!("img{:03}", 239 - n),
            i64::from(n % 17),
            100,
            10 + u32::from(n % 50),
            10,
            MediaType::Png,
        );
        insert(tx.as_mut(), &a);
        let mut row = Row {
            id: a.id.clone(),
            trashed: false,
            state: ReviewState::Empty,
            protected: false,
            rating: None,
            width: a.width,
            terms: BTreeSet::new(),
            issues: false,
        };
        if rng.chance(0.85) {
            for i in 0..TERMS {
                if rng.chance(0.5 / (1.0 + i as f64 * 0.6)) {
                    row.terms.insert(i);
                }
            }
            row.state = [
                ReviewState::Draft,
                ReviewState::Verified,
                ReviewState::Derived,
            ][rng.below(3) as usize];
            row.protected = row.state == ReviewState::Draft && rng.chance(0.3);
            row.rating = rng.chance(0.8).then(|| Rating::ALL[rng.below(4) as usize]);
            let ordered: Vec<usize> = row.terms.iter().copied().collect();
            tx.write_baseline(&descrit_app::BaselineWrite {
                asset_id: a.id.clone(),
                revision: 1,
                review_state: row.state,
                protected: row.protected,
                content_hash: "h".into(),
                content: BaselineContent {
                    tags: ordered.iter().map(|i| names[*i].clone()).collect(),
                    nl: None,
                    nl_links: Vec::new(),
                    rating: row.rating,
                    items: vec![],
                },
                term_ids: ordered.iter().map(|i| ids[*i]).collect(),
                item_terms: vec![],
                updated_at: t(1),
            })
            .unwrap();
        }
        // 问题计数由触发器维护（open_issues 与 library_counts 的 issues 一维）
        if rng.chance(0.25) {
            row.issues = true;
            tx.insert_issue(&Issue::open(
                IssueId(ulid::Ulid(5000 + u128::from(n))),
                IssueKind::PendingProposals,
                IssueSubject::Asset(a.id.clone()),
                None,
                t(1),
            ))
            .unwrap();
        }
        rows.push(row);
    }
    let trashed: Vec<AssetId> = rows
        .iter_mut()
        .filter(|_| rng.chance(0.12))
        .map(|r| {
            r.trashed = true;
            r.id.clone()
        })
        .collect();
    tx.set_asset_status(&trashed, AssetStatus::Active, AssetStatus::Trashed, t(2))
        .unwrap();
    tx.commit().unwrap();

    // 暴力展开：同类的全部词条，再沿蕴含反向，每一步连同所在的类
    let class_of = |t: usize| -> Vec<usize> {
        groups
            .iter()
            .find(|g| g.contains(&t))
            .map(|g| g.to_vec())
            .unwrap_or_else(|| vec![t])
    };
    let expand = |name: &str| -> Option<BTreeSet<usize>> {
        let start = names.iter().position(|n| n == name)?;
        let mut seen = BTreeSet::new();
        let mut stack = Vec::new();
        for m in class_of(start) {
            if seen.insert(m) {
                stack.push(m);
            }
        }
        while let Some(t) = stack.pop() {
            for (from, to) in implications {
                if to == t {
                    for m in class_of(from) {
                        if seen.insert(m) {
                            stack.push(m);
                        }
                    }
                }
            }
        }
        Some(seen)
    };
    let pick_name = |rng: &mut Rng| -> String {
        if rng.chance(0.05) {
            "missing_name".into()
        } else {
            names[rng.below(TERMS as u64) as usize].clone()
        }
    };
    let mut dense_seen = false;
    let mut sparse_seen = false;
    for round in 0..160 {
        let mut filter = AssetFilter::default();
        if rng.chance(0.2) {
            filter.status = Some(AssetStatus::Trashed);
        }
        let includes = rng.below(3);
        if includes > 0 {
            filter.tags_include = Some((0..includes).map(|_| pick_name(&mut rng)).collect());
        }
        if rng.chance(0.35) {
            filter.tags_exclude =
                Some((0..1 + rng.below(2)).map(|_| pick_name(&mut rng)).collect());
        }
        if rng.chance(0.35) {
            let all = [
                ReviewState::Empty,
                ReviewState::Draft,
                ReviewState::Verified,
                ReviewState::Derived,
            ];
            filter.review_states = Some(all.iter().filter(|_| rng.chance(0.4)).copied().collect());
        }
        if rng.chance(0.3) {
            filter.ratings = Some(
                Rating::ALL
                    .iter()
                    .filter(|_| rng.chance(0.5))
                    .copied()
                    .collect(),
            );
        }
        if rng.chance(0.1) {
            filter.protected = Some(rng.chance(0.5));
        }
        if rng.chance(0.15) {
            filter.min_width = Some(10 + rng.below(50) as u32); // 逐行计数的路径
        }
        if rng.chance(0.3) {
            filter.has_issues = Some(rng.chance(0.5));
        }
        let status_trashed = filter.status == Some(AssetStatus::Trashed);
        let inc: Vec<Option<BTreeSet<usize>>> = filter
            .tags_include
            .iter()
            .flatten()
            .map(|n| expand(n))
            .collect();
        let exc: BTreeSet<usize> = filter
            .tags_exclude
            .iter()
            .flatten()
            .filter_map(|n| expand(n))
            .flatten()
            .collect();
        for s in inc.iter().flatten() {
            let usage = rows.iter().filter(|r| !r.terms.is_disjoint(s)).count();
            if usage * 10 >= rows.len() && s.len() <= 16 {
                dense_seen = true;
            } else {
                sparse_seen = true;
            }
        }
        let expected: BTreeSet<String> =
            rows.iter()
                .filter(|r| {
                    r.trashed == status_trashed
                        && filter
                            .review_states
                            .as_ref()
                            .is_none_or(|s| s.is_empty() || s.contains(&r.state))
                        && filter.ratings.as_ref().is_none_or(|s| {
                            s.is_empty() || r.rating.is_some_and(|x| s.contains(&x))
                        })
                        && filter.protected.is_none_or(|p| p == r.protected)
                        && filter.min_width.is_none_or(|m| r.width >= m)
                        && filter.has_issues.is_none_or(|h| h == r.issues)
                        && inc
                            .iter()
                            .all(|s| s.as_ref().is_some_and(|s| !r.terms.is_disjoint(s)))
                        && r.terms.is_disjoint(&exc)
                })
                .map(|r| r.id.to_string())
                .collect();
        for sort in [AssetSort::ImportedDesc, AssetSort::TitleAsc] {
            let mut got = Vec::new();
            let mut cursor = None;
            loop {
                let page =
                    f.q.query_assets(&AssetQuery {
                        filter: filter.clone(),
                        sort,
                        cursor: cursor.clone(),
                        limit: Some(7),
                    })
                    .unwrap();
                assert_eq!(
                    page.total as usize,
                    expected.len(),
                    "round {round} {filter:?}: total"
                );
                got.extend(page.items.into_iter().map(|a| a.asset_id.to_string()));
                match page.next_cursor {
                    Some(c) => cursor = Some(c),
                    None => break,
                }
            }
            let set: BTreeSet<String> = got.iter().cloned().collect();
            assert_eq!(set.len(), got.len(), "round {round}: duplicates");
            assert_eq!(set, expected, "round {round} {filter:?} {sort:?}");
        }
        let selected: BTreeSet<String> =
            f.q.select_asset_ids(&filter, &[])
                .unwrap()
                .into_iter()
                .map(|a| a.to_string())
                .collect();
        assert_eq!(selected, expected, "round {round} {filter:?}: selection");
    }
    assert!(dense_seen && sparse_seen, "两种页面形式都被覆盖");
}

/// 词条浏览：sort=name / usage、contains（名称与别名的近似键，经别名命中时给出 matched_alias）、in_use、
/// include_deprecated、category 的各种组合下，逐页取完的顺序与暴力计算完全相同；游标与 sort 不一致时为错误。
#[test]
fn term_browse_matches_brute_force() {
    let f = fixture();
    let mut tx = f.store.begin().unwrap();
    tx.insert_blob("h", "{}").unwrap();
    struct T {
        id: TermId,
        name: String,
        alias: Option<String>,
        category: TermCategory,
        usage: u64,
        deprecated: bool,
    }
    let mut terms = Vec::new();
    let syllables = ["ab", "b_a", "Ca", "da", "e b", "AB"];
    for i in 0..40usize {
        let name = format!("{}{}{i}", syllables[i % 6], syllables[(i / 6) % 6]);
        let category = [TermCategory::General, TermCategory::Character][i % 2];
        let id = tx.insert_term(&name, category, &[]).unwrap();
        let alias = (i % 5 == 0).then(|| format!("alias_q{i}"));
        if let Some(a) = &alias {
            tx.insert_alias(a, id).unwrap();
        }
        let deprecated = i % 7 == 3;
        if deprecated {
            tx.set_term_deprecation(
                id,
                Deprecation {
                    deprecated: true,
                    replaced_by: None,
                },
            )
            .unwrap();
        }
        terms.push(T {
            id,
            name,
            alias,
            category,
            usage: 0,
            deprecated,
        });
    }
    // usage：0–3（同值很多，检查同值时的顺序）
    let mut n = 0u8;
    for (i, term) in terms.iter_mut().enumerate() {
        for _ in 0..(i * 7 % 4) {
            let a = asset(n, "x", 0, 1, 10, 10, MediaType::Png);
            n += 1;
            insert(tx.as_mut(), &a);
            tx.write_baseline(&descrit_app::BaselineWrite {
                asset_id: a.id.clone(),
                revision: 1,
                review_state: ReviewState::Draft,
                protected: false,
                content_hash: "h".into(),
                content: BaselineContent::default(),
                term_ids: vec![term.id],
                item_terms: vec![],
                updated_at: t(1),
            })
            .unwrap();
            term.usage += 1;
        }
    }
    tx.commit().unwrap();
    let sorts = [TermSort::Name, TermSort::Usage];
    for sort in sorts {
        for contains in [
            None,
            Some("b"),
            Some("B_A"),
            Some("q1"),
            Some("e b"),
            Some("zz"),
        ] {
            for in_use in [false, true] {
                for include_deprecated in [false, true] {
                    for categories in [&[][..], &[TermCategory::Character][..]] {
                        let key = contains.map(descrit_domain::near_key);
                        let mut expected: Vec<(&str, Option<&str>)> = terms
                            .iter()
                            .filter(|t| {
                                (!in_use || t.usage > 0)
                                    && (include_deprecated || !t.deprecated)
                                    && (categories.is_empty() || categories.contains(&t.category))
                            })
                            .filter_map(|t| match &key {
                                None => Some((t, None)),
                                Some(k) if near_key(&t.name).contains(k.as_str()) => {
                                    Some((t, None))
                                }
                                Some(k) => t
                                    .alias
                                    .as_deref()
                                    .filter(|a| near_key(a).contains(k.as_str()))
                                    .map(|a| (t, Some(a))),
                            })
                            .map(|(t, a)| (t.name.as_str(), a))
                            .collect();
                        let usage =
                            |name: &str| terms.iter().find(|t| t.name == name).unwrap().usage;
                        match sort {
                            TermSort::Name => expected.sort_by(|a, b| a.0.cmp(b.0)),
                            TermSort::Usage => expected
                                .sort_by(|a, b| usage(b.0).cmp(&usage(a.0)).then(a.0.cmp(b.0))),
                        }
                        let mut got: Vec<(String, Option<String>)> = Vec::new();
                        let mut cursor: Option<String> = None;
                        loop {
                            let page =
                                f.q.terms(&TermListQuery {
                                    contains,
                                    sort,
                                    in_use,
                                    include_deprecated,
                                    categories,
                                    limit: Some(4),
                                    cursor: cursor.as_deref(),
                                    ..Default::default()
                                })
                                .unwrap();
                            got.extend(page.items.into_iter().map(|m| (m.name, m.matched_alias)));
                            match page.next_cursor {
                                Some(c) => cursor = Some(c),
                                None => break,
                            }
                        }
                        let expected: Vec<(String, Option<String>)> = expected
                            .into_iter()
                            .map(|(n, a)| (n.to_string(), a.map(str::to_string)))
                            .collect();
                        assert_eq!(
                            got, expected,
                            "{sort:?} {contains:?} in_use={in_use} deprecated={include_deprecated} {categories:?}"
                        );
                    }
                }
            }
        }
    }
    // 游标与排序不一致
    let page =
        f.q.terms(&TermListQuery {
            limit: Some(1),
            ..Default::default()
        })
        .unwrap();
    let c = page.next_cursor.unwrap();
    assert!(
        f.q.terms(&TermListQuery {
            sort: TermSort::Usage,
            cursor: Some(&c),
            ..Default::default()
        })
        .is_err()
    );
    assert!(
        f.q.terms(&TermListQuery {
            q: Some("a"),
            contains: Some("a"),
            ..Default::default()
        })
        .is_err()
    );
}

/// 补全的等价分支沿 `equivalence_members_vrid (vrid, near_key, …)` 判断近似键：前缀为覆盖索引上的范围，包含只扫描
/// 这个覆盖索引；参考词条只在命中之后按主键读取（不为每个成员回表，`--review` 的 1 万个成员时省下约 13 ms）。
#[test]
fn autocomplete_equivalents_are_read_along_the_member_index() {
    let f = fixture();
    let conn = rusqlite::Connection::open(f._dir.path().join("q.sqlite")).unwrap();
    let plan = |sql: &str| -> String {
        let mut st = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let nulls = vec![rusqlite::types::Value::Null; st.parameter_count()];
        st.query_map(rusqlite::params_from_iter(nulls), |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .join("; ")
    };
    for (cond, range) in [
        ("m.near_key >= ? AND m.near_key < ?", true),
        ("instr(m.near_key, ?) > 1", false),
    ] {
        let sql = crate::annotation::equivalent_branch(3, cond, " AND t.deprecated = 0");
        let sql = sql.trim_start().strip_prefix("UNION ALL").unwrap();
        let p = plan(sql);
        assert!(
            p.contains("SEARCH m USING COVERING INDEX equivalence_members_vrid (vrid=?"),
            "{p}"
        );
        if range {
            assert!(
                p.contains("near_key>? AND near_key<?"),
                "前缀是索引上的范围：{p}"
            );
        }
        assert!(p.contains("SEARCH rt USING INTEGER PRIMARY KEY"), "{p}");
    }
}

/// 补全：同时匹配已启用参考词库中等价的参考词条（matched_equivalent；停用的参考词库与映射为 exclude 的
/// 不算）；默认不返回已弃用的词条；in_use 只返回 usage > 0 的词条；equivalence_group_id。
#[test]
fn autocomplete_matches_equivalents_and_hides_deprecated() {
    let f = fixture();
    let mut on = file_vocabulary(1, "on", 0);
    on.category_map = CategoryMap::from_preset(CategoryPreset::Booru, ["0", "9"]);
    let mut off = file_vocabulary(2, "off", 1);
    off.enabled = false;
    let mut tx = f.store.begin().unwrap();
    tx.insert_reference_vocabulary(&on).unwrap();
    tx.insert_reference_vocabulary(&off).unwrap();
    tx.insert_reference_terms(
        on.id,
        &[
            reference_input("long_hair", "0", 10),
            reference_input("rating_x", "9", 10),
        ],
    )
    .unwrap();
    tx.insert_reference_terms(off.id, &[reference_input("longer_hair", "0", 1)])
        .unwrap();
    let lib = tx.insert_term("長髪", TermCategory::General, &[]).unwrap();
    let rated = tx.insert_term("評価", TermCategory::Meta, &[]).unwrap();
    let other = tx.insert_term("長い", TermCategory::General, &[]).unwrap();
    let old = tx
        .insert_term("long_old", TermCategory::General, &[])
        .unwrap();
    let lone = tx
        .insert_term("long_unused", TermCategory::General, &[])
        .unwrap();
    tx.set_term_deprecation(
        old,
        Deprecation {
            deprecated: true,
            replaced_by: None,
        },
    )
    .unwrap();
    let r = |tx: &mut Box<dyn descrit_app::Tx + '_>, v: VocabularyId, name: &str| {
        tx.reference_terms_named(name, &[v]).unwrap()[0].id
    };
    let (g1, g2, g3) = (
        EquivalenceGroupId(ulid::Ulid(11)),
        EquivalenceGroupId(ulid::Ulid(12)),
        EquivalenceGroupId(ulid::Ulid(13)),
    );
    use descrit_app::MemberRef::{Library, Reference};
    for (g, members) in [
        (
            g1,
            vec![Library(lib), Reference(r(&mut tx, on.id, "long_hair"))],
        ),
        (
            g2,
            vec![Library(rated), Reference(r(&mut tx, on.id, "rating_x"))],
        ),
        (
            g3,
            vec![Library(other), Reference(r(&mut tx, off.id, "longer_hair"))],
        ),
    ] {
        tx.insert_equivalence_group(g, t(0)).unwrap();
        for m in members {
            tx.insert_equivalence_member(g, m).unwrap();
        }
    }
    tx.insert_blob("h", "{}").unwrap();
    for (n, term) in [(0u8, lib), (1, old), (2, rated)] {
        let a = asset(n, "x", 0, 1, 10, 10, MediaType::Png);
        insert(tx.as_mut(), &a);
        tx.write_baseline(&descrit_app::BaselineWrite {
            asset_id: a.id.clone(),
            revision: 1,
            review_state: ReviewState::Draft,
            protected: false,
            content_hash: "h".into(),
            content: BaselineContent::default(),
            term_ids: vec![term],
            item_terms: vec![],
            updated_at: t(1),
        })
        .unwrap();
    }
    tx.commit().unwrap();
    type Got = Vec<(String, Option<String>, Option<EquivalenceGroupId>)>;
    let suggest = |q: &str, in_use: bool, include_deprecated: bool| -> Got {
        f.q.terms(&TermListQuery {
            q: Some(q),
            in_use,
            include_deprecated,
            ..Default::default()
        })
        .unwrap()
        .items
        .into_iter()
        .map(|m| (m.name, m.matched_equivalent, m.equivalence_group_id))
        .collect()
    };
    let item = |n: &str, eq: Option<&str>, g: Option<EquivalenceGroupId>| {
        (n.to_string(), eq.map(str::to_string), g)
    };
    // 長髪 经已启用参考词库的 long_hair 命中（usage 1 排在前面）；長い 的等价参考词条在停用的参考词库中，不命中
    assert_eq!(
        suggest("long", false, false),
        vec![
            item("長髪", Some("long_hair"), Some(g1)),
            item("long_unused", None, None)
        ]
    );
    assert_eq!(
        suggest("long", false, true),
        vec![
            item("long_old", None, None),
            item("長髪", Some("long_hair"), Some(g1)),
            item("long_unused", None, None)
        ],
        "include_deprecated"
    );
    assert_eq!(
        suggest("long", true, false),
        vec![item("長髪", Some("long_hair"), Some(g1))],
        "in_use"
    );
    assert_eq!(
        suggest("ng_ha", false, false),
        vec![item("長髪", Some("long_hair"), Some(g1))],
        "包含组"
    );
    assert!(
        suggest("rating", false, false).is_empty(),
        "映射为 exclude 的参考词条不算"
    );
    // 直接命中词条名时 matched_equivalent 为 null
    assert_eq!(suggest("長", false, false)[0].1, None);
    let _ = lone;
}
