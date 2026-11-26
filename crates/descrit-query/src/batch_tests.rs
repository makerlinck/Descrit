//! 测试（WP-C）：抽检批次的读侧——批次视图、成员列表的分页、`AssetFilter.review_batch` 的页面与计数、
//! `Baseline.review_batch`。数据经存储层写入（计数由触发器维护），结果与暴力计算比对。

use std::collections::BTreeSet;

use descrit_app::{BaselineState, BaselineWrite, BatchMemberRecord, ReviewBatchRecord, Store, Tx};
use descrit_domain::*;
use descrit_store::SqliteStore;

use crate::*;

struct Fixture {
    _dir: tempfile::TempDir,
    store: SqliteStore,
    q: Queries,
}

fn t(s: i64) -> Timestamp {
    Timestamp::from_unix_millis(1_795_581_060_000 + s * 1000)
}

fn id(n: u16) -> AssetId {
    let mut d = [0u8; 32];
    d[..2].copy_from_slice(&n.to_be_bytes());
    d[31] = 7;
    AssetId::from_digest(&d)
}

fn bid(n: u128) -> BatchId {
    BatchId(ulid::Ulid(n))
}

/// `n` 个资源（草稿 revision 1），每 7 个中有一个在回收站、每 5 个中有一个 verified。
fn fixture(n: u16) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("q.sqlite");
    let store = SqliteStore::open(&path).unwrap();
    let mut tx = store.begin().unwrap();
    // 读取基准时解析文档：用真实的空文档（哈希在测试中只作为标识）
    let body = descrit_app::empty_document_json(ReferenceSize {
        width: 10,
        height: 10,
    });
    tx.insert_blob("h0", &body).unwrap();
    for i in 0..n {
        let a = id(i);
        tx.insert_asset(&Asset {
            id: a.clone(),
            media: MediaType::Png,
            byte_size: 100,
            width: 10,
            height: 10,
            origin: AssetOrigin::Imported,
            title: format!("asset {i}"),
            imported_at: t(i64::from(i)),
        })
        .unwrap();
        tx.insert_baseline(&a, "h0").unwrap();
        tx.write_baseline(&BaselineWrite {
            asset_id: a.clone(),
            revision: 1,
            review_state: if i.is_multiple_of(5) {
                ReviewState::Verified
            } else {
                ReviewState::Draft
            },
            protected: false,
            content_hash: "h0".into(),
            content: BaselineContent::default(),
            term_ids: Vec::new(),
            item_terms: Vec::new(),
            updated_at: t(1),
        })
        .unwrap();
    }
    tx.commit().unwrap();
    let q = Queries::open(&path, 2).unwrap();
    Fixture {
        _dir: dir,
        store,
        q,
    }
}

fn batch(n: u128, created: i64, status: BatchStatus) -> ReviewBatchRecord {
    ReviewBatchRecord {
        id: bid(n),
        title: format!("batch {n}"),
        sample_rate: 0.3,
        sample_seed: "s".into(),
        pass_threshold: 0.8,
        defect_threshold: 0.2,
        status,
        counts: Default::default(),
        decided_excluded: None,
        job_id: None,
        created_at: t(created),
        decided_at: None,
        closed_at: None,
    }
}

/// 成员 i 的抽中与结论：每 3 个抽中一个，结论按 i 轮换。
fn member(b: BatchId, i: u16, rank: u64) -> BatchMemberRecord {
    let sampled = i.is_multiple_of(3);
    BatchMemberRecord {
        batch: b,
        asset: id(i),
        entry_revision: 1,
        entry_hash: "h0".into(),
        entry_protected: false,
        sampled,
        sample_rank: rank,
        verdict: sampled.then(|| BatchVerdict::ALL[usize::from(i / 3) % 3]),
        verdict_revision: None,
        promotion: None,
        defect: false,
        detached: false,
    }
}

fn with_tx(f: &Fixture, op: impl FnOnce(&mut dyn Tx)) {
    let mut tx = f.store.begin().unwrap();
    op(tx.as_mut());
    tx.commit().unwrap();
}

/// 资源 0..200 中的草稿入批（verified 的不入批）。
fn members_of(n: u16) -> Vec<u16> {
    (0..n).filter(|i| !i.is_multiple_of(5)).collect()
}

#[test]
fn batch_views_and_member_pages_match_brute_force() {
    let f = fixture(200);
    let b = bid(1);
    let ids = members_of(200);
    with_tx(&f, |tx| {
        tx.insert_review_batch(&batch(1, 10, BatchStatus::Open))
            .unwrap();
        let ms: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(rank, &i)| member(b, i, rank as u64))
            .collect();
        tx.insert_batch_members(&ms).unwrap();
        // 回收站：抽中、pending 的成员计入 excluded
        let trashed: Vec<AssetId> = ids
            .iter()
            .filter(|i| i.is_multiple_of(7))
            .map(|&i| id(i))
            .collect();
        tx.set_asset_status(&trashed, AssetStatus::Active, AssetStatus::Trashed, t(5))
            .unwrap();
    });
    let expected: Vec<BatchMemberRecord> = {
        let mut v: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(rank, &i)| member(b, i, rank as u64))
            .collect();
        v.sort_by(|x, y| y.sampled.cmp(&x.sampled).then(x.asset.cmp(&y.asset)));
        v
    };
    let view = f.q.review_batch(b).unwrap().unwrap();
    let sampled: Vec<_> = expected.iter().filter(|m| m.sampled).collect();
    let count = |v: BatchVerdict| sampled.iter().filter(|m| m.verdict == Some(v)).count() as u64;
    let excluded = sampled
        .iter()
        .filter(|m| {
            m.verdict == Some(BatchVerdict::Pending)
                && ids.iter().any(|&i| id(i) == m.asset && i.is_multiple_of(7))
        })
        .count() as u64;
    assert!(excluded > 0);
    assert_eq!(view.member_count, ids.len() as u64);
    assert_eq!(view.sampled_count, sampled.len() as u64);
    assert_eq!(
        (
            view.verdicts.pending,
            view.verdicts.pass,
            view.verdicts.fixed
        ),
        (
            count(BatchVerdict::Pending),
            count(BatchVerdict::Pass),
            count(BatchVerdict::Fixed)
        )
    );
    assert_eq!(view.excluded, excluded);
    let s = view.sampled_count - excluded;
    assert_eq!(
        view.pass_rate,
        Some(count(BatchVerdict::Pass) as f64 / s as f64)
    );
    let u = count(BatchVerdict::Pending) - excluded;
    let can_fail = ((count(BatchVerdict::Pass) + u) as f64 / (s as f64)) < 0.8;
    assert_eq!(view.decidable, can_fail);
    assert_eq!(
        view.outcome_if_decided,
        can_fail.then_some(BatchOutcome::Failed)
    );
    assert_eq!(
        (view.defect_rate, view.issue_id, view.job_id),
        (None, None, None)
    );

    // 成员列表：每种组合、每种 limit 逐页取完，等于暴力计算
    let verdict_sets: Vec<Vec<BatchVerdict>> = vec![
        vec![],
        vec![BatchVerdict::Pending],
        vec![BatchVerdict::Pass, BatchVerdict::Fixed],
        BatchVerdict::ALL.to_vec(),
    ];
    for sampled_filter in [None, Some(true), Some(false)] {
        for verdicts in &verdict_sets {
            let want: Vec<AssetId> = expected
                .iter()
                .filter(|m| sampled_filter.is_none_or(|s| m.sampled == s))
                .filter(|m| verdicts.is_empty() || m.verdict.is_some_and(|v| verdicts.contains(&v)))
                .map(|m| m.asset.clone())
                .collect();
            for limit in [1, 7, 1000] {
                let mut got = Vec::new();
                let mut cursor: Option<String> = None;
                loop {
                    let page =
                        f.q.review_batch_members(
                            b,
                            sampled_filter,
                            verdicts,
                            Some(limit),
                            cursor.as_deref(),
                        )
                        .unwrap()
                        .unwrap();
                    assert!(page.items.len() <= limit as usize);
                    for m in &page.items {
                        let rec = expected.iter().find(|e| e.asset == m.asset_id).unwrap();
                        assert_eq!(
                            (m.sampled, m.verdict, m.entry_revision, m.promotion),
                            (rec.sampled, rec.verdict, 1, None)
                        );
                        assert!(m.title.starts_with("asset "));
                    }
                    got.extend(page.items.into_iter().map(|m| m.asset_id));
                    match page.next_cursor {
                        Some(c) => cursor = Some(c),
                        None => break,
                    }
                }
                assert_eq!(got, want, "{sampled_filter:?} {verdicts:?} limit {limit}");
            }
        }
    }
    assert!(
        f.q.review_batch_members(bid(9), None, &[], None, None)
            .unwrap()
            .is_none(),
        "批次不存在"
    );
    assert!(matches!(
        f.q.review_batch_members(b, None, &[], Some(0), None),
        Err(QueryError::Invalid(_))
    ));
    assert!(matches!(
        f.q.review_batch_members(b, None, &[], None, Some("zz")),
        Err(QueryError::Invalid(_))
    ));
}

#[test]
fn batch_list_orders_by_creation_and_filters_status() {
    let f = fixture(20);
    with_tx(&f, |tx| {
        for (n, created, status) in [
            (1, 5, BatchStatus::Open),
            (2, 5, BatchStatus::Passed),
            (3, 7, BatchStatus::Failed),
            (4, 1, BatchStatus::Open),
            (5, 9, BatchStatus::Cancelled),
        ] {
            tx.insert_review_batch(&batch(n, created, status)).unwrap();
            tx.insert_batch_members(&[BatchMemberRecord {
                sampled: false,
                verdict: None,
                ..member(bid(n), n as u16 + 1, 0)
            }])
            .unwrap();
        }
    });
    let walk = |statuses: &[BatchStatus], limit: u32| -> Vec<u128> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let page =
                f.q.review_batches(statuses, Some(limit), cursor.as_deref())
                    .unwrap();
            out.extend(page.items.iter().map(|b| b.batch_id.0.0));
            match page.next_cursor {
                Some(c) => cursor = Some(c),
                None => return out,
            }
        }
    };
    for limit in [1, 2, 50] {
        assert_eq!(
            walk(&[], limit),
            [5, 3, 2, 1, 4],
            "created_at、batch_id 倒序"
        );
        assert_eq!(walk(&[BatchStatus::Open], limit), [1, 4]);
        assert_eq!(
            walk(&[BatchStatus::Passed, BatchStatus::Failed], limit),
            [3, 2]
        );
    }
    assert!(matches!(
        f.q.review_batches(&[], Some(201), None),
        Err(QueryError::Invalid(_))
    ));
}

/// `AssetFilter.review_batch` 的页面与 total（单独、与审核状态 / 回收站 / 词条组合）与暴力计算一致；批次不存在时
/// 不命中任何资源。
#[test]
fn review_batch_filter_matches_brute_force() {
    let f = fixture(150);
    let b = bid(1);
    let ids = members_of(150);
    with_tx(&f, |tx| {
        tx.insert_review_batch(&batch(1, 1, BatchStatus::Open))
            .unwrap();
        let ms: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(rank, &i)| member(b, i, rank as u64))
            .collect();
        tx.insert_batch_members(&ms).unwrap();
        let trashed: Vec<AssetId> = (0..150u16)
            .filter(|i| i.is_multiple_of(7))
            .map(id)
            .collect();
        tx.set_asset_status(&trashed, AssetStatus::Active, AssetStatus::Trashed, t(5))
            .unwrap();
    });
    let in_batch = |i: u16, filter: &AssetBatchFilter| -> bool {
        if !ids.contains(&i) {
            return false;
        }
        let m = member(b, i, 0);
        filter.sampled.is_none_or(|s| m.sampled == s)
            && (filter.verdicts.is_empty()
                || m.verdict.is_some_and(|v| filter.verdicts.contains(&v)))
    };
    let filters = [
        AssetBatchFilter {
            batch_id: b,
            sampled: None,
            verdicts: vec![],
        },
        AssetBatchFilter {
            batch_id: b,
            sampled: Some(true),
            verdicts: vec![],
        },
        AssetBatchFilter {
            batch_id: b,
            sampled: Some(false),
            verdicts: vec![],
        },
        AssetBatchFilter {
            batch_id: b,
            sampled: None,
            verdicts: vec![BatchVerdict::Pending, BatchVerdict::Fixed],
        },
        AssetBatchFilter {
            batch_id: b,
            sampled: Some(false),
            verdicts: vec![BatchVerdict::Pass],
        },
        AssetBatchFilter {
            batch_id: bid(9),
            sampled: None,
            verdicts: vec![],
        },
    ];
    for bf in &filters {
        for status in [None, Some(AssetStatus::Trashed)] {
            for states in [None, Some(vec![ReviewState::Draft])] {
                let filter = AssetFilter {
                    status,
                    review_states: states.clone(),
                    review_batch: Some(bf.clone()),
                    ..Default::default()
                };
                let want: BTreeSet<AssetId> = (0..150u16)
                    .filter(|&i| in_batch(i, bf) && bf.batch_id == b)
                    .filter(|&i| (i.is_multiple_of(7)) == (status == Some(AssetStatus::Trashed)))
                    .filter(|&i| states.is_none() || !i.is_multiple_of(5))
                    .map(id)
                    .collect();
                let mut got = BTreeSet::new();
                let mut cursor = None;
                loop {
                    let page =
                        f.q.query_assets(&AssetQuery {
                            filter: filter.clone(),
                            sort: AssetSort::ImportedDesc,
                            cursor: cursor.clone(),
                            limit: Some(13),
                        })
                        .unwrap();
                    assert_eq!(page.total, want.len() as u64, "{filter:?}");
                    got.extend(page.items.into_iter().map(|a| a.asset_id));
                    match page.next_cursor {
                        Some(c) => cursor = Some(c),
                        None => break,
                    }
                }
                assert_eq!(got, want, "{filter:?}");
                let selected: BTreeSet<AssetId> =
                    f.q.select_asset_ids(&filter, &[])
                        .unwrap()
                        .into_iter()
                        .collect();
                assert_eq!(selected, want);
            }
        }
    }
}

/// Baseline.review_batch：open 批次的成员为该批次；否则 sampled 时为使它升级的批次；其余为 null。
#[test]
fn baseline_review_batch_follows_membership() {
    let f = fixture(6);
    let (open, passed) = (bid(1), bid(2));
    with_tx(&f, |tx| {
        tx.insert_review_batch(&batch(2, 1, BatchStatus::Passed))
            .unwrap();
        tx.insert_batch_members(&[
            BatchMemberRecord {
                promotion: Some(Promotion::Promoted),
                ..member(passed, 1, 0)
            },
            member(passed, 3, 1),
        ])
        .unwrap();
        tx.set_baseline_state(&BaselineState {
            asset_id: id(1),
            revision: 2,
            review_state: ReviewState::Sampled,
            protected: false,
            review_batch: Some(passed),
            updated_at: t(2),
        })
        .unwrap();
        tx.insert_review_batch(&batch(1, 2, BatchStatus::Open))
            .unwrap();
        tx.insert_batch_members(&[member(open, 2, 0), member(open, 3, 1)])
            .unwrap();
    });
    let rb = |i: u16| f.q.baseline(&id(i)).unwrap().unwrap().review_batch;
    let one = rb(1).unwrap();
    assert_eq!(
        (
            one.batch_id,
            one.status,
            one.sampled,
            one.verdict,
            one.entry_revision
        ),
        (passed, BatchStatus::Passed, false, None, 1)
    );
    let two = rb(2).unwrap();
    assert_eq!(
        (two.batch_id, two.status, two.sampled),
        (open, BatchStatus::Open, false)
    );
    let three = rb(3).unwrap();
    assert_eq!(
        (three.batch_id, three.sampled, three.verdict),
        (open, true, Some(BatchVerdict::Pass)),
        "open 批次优先（之前的批次没有使它升级）"
    );
    assert_eq!(rb(4), None);
}

/// 批次视图（详情与列表的每一行）的 open 问题沿 `issues_subject` 查找，不扫描全部 open 问题。
#[test]
fn batch_issue_is_found_along_the_subject_index() {
    let f = fixture(2);
    f.q.with(|conn| {
        let plan: Vec<String> = conn
            .prepare(&format!(
                "EXPLAIN QUERY PLAN SELECT {} FROM review_batches rb WHERE rb.batch_id = ?1",
                super::batches::COLUMNS
            ))?
            .query_map(["b"], |r| r.get::<_, String>(3))?
            .collect::<rusqlite::Result<_>>()?;
        assert!(
            plan.iter()
                .any(|p| p.contains("SEARCH i USING INDEX issues_subject (kind=? AND subject=?)")),
            "{plan:?}"
        );
        assert!(
            !plan.iter().any(|p| p.contains("issues_status")),
            "{plan:?}"
        );
        Ok(())
    })
    .unwrap();
}

/// 成员列表的每一段沿筛选索引读（不排序全部成员）。
#[test]
fn member_segments_use_the_filter_index() {
    let f = fixture(2);
    f.q.with(|conn| {
        let plan: Vec<String> = conn
            .prepare(
                "EXPLAIN QUERY PLAN SELECT asset_id FROM review_batch_members
                  WHERE batch_id = ?1 AND sampled = 0 AND verdict IS NULL AND asset_id > ?2
                  ORDER BY asset_id LIMIT 5",
            )?
            .query_map(["b", ""], |r| r.get::<_, String>(3))?
            .collect::<rusqlite::Result<_>>()?;
        assert!(
            plan.iter()
                .any(|p| p.contains("COVERING INDEX review_batch_members_filter")),
            "{plan:?}"
        );
        assert!(!plan.iter().any(|p| p.contains("TEMP B-TREE")), "{plan:?}");
        // 资源所在的 open 批次：逐个 open 批次探查成员主键（不扫描资源参加过的全部批次）
        let plan: Vec<String> = conn
            .prepare(&format!(
                "EXPLAIN QUERY PLAN SELECT {} FROM baselines b WHERE b.asset_id = ?1",
                super::batches::OPEN_BATCH_OF
            ))?
            .query_map(["a"], |r| r.get::<_, String>(3))?
            .collect::<rusqlite::Result<_>>()?;
        assert!(
            plan.iter().any(|p| p.contains("review_batches_status")),
            "{plan:?}"
        );
        assert!(
            plan.iter()
                .any(|p| p == "SEARCH om USING PRIMARY KEY (batch_id=? AND asset_id=?)"),
            "成员按 (资源, 批次) 点查：{plan:?}"
        );
        Ok(())
    })
    .unwrap();
}
