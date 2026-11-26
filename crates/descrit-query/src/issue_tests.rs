//! 测试（WP-B）：问题列表的分页与暴力计算一致、各类型的形状、计数只读统计表；实体列表与详情。用存储层写数据，
//! 读侧查询（SQLite 文件库）。

use std::collections::BTreeMap;

use descrit_app::{EntityRecord, Store};
use descrit_domain::*;
use descrit_store::SqliteStore;

use crate::*;

struct Fixture {
    dir: tempfile::TempDir,
    store: SqliteStore,
    q: Queries,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("q.sqlite");
    let store = SqliteStore::open(&path).unwrap();
    let q = Queries::open(&path, 2).unwrap();
    Fixture { dir, store, q }
}

fn t(s: i64) -> Timestamp {
    Timestamp::from_unix_millis(1_795_581_060_000 + s * 1000)
}

fn asset(n: u8) -> Asset {
    Asset {
        id: AssetId::from_digest(&[n; 32]),
        media: MediaType::Png,
        byte_size: 1,
        width: 4,
        height: 4,
        origin: AssetOrigin::Imported,
        title: format!("asset {n}"),
        imported_at: t(0),
    }
}

fn insert_asset(tx: &mut dyn descrit_app::Tx, a: &Asset) {
    tx.insert_asset(a).unwrap();
    tx.insert_blob("h", "{}").unwrap();
    tx.insert_baseline(&a.id, "h").unwrap();
}

/// 简单的确定性伪随机数。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

/// 300 个问题：pending_proposals（20 个资源）与 unknown_terms（20 个词条）各自按主题依次开、关（解决或忽略
/// 后条件消失），created_at 有大量相同的值；最后几个主题留下 open 或 dismissed 且 current 的问题。
fn seed_issues(f: &Fixture) -> Vec<Issue> {
    let mut rng = Rng(7);
    let mut tx = f.store.begin().unwrap();
    let assets: Vec<Asset> = (0..20).map(asset).collect();
    for a in &assets {
        insert_asset(tx.as_mut(), a);
    }
    let terms: Vec<TermId> = (0..20)
        .map(|i| {
            tx.insert_term(&format!("t{i:02}"), TermCategory::Unknown, &[])
                .unwrap()
        })
        .collect();
    let mut all: Vec<Issue> = Vec::new();
    let mut n = 0u128;
    for round in 0..8 {
        for k in 0..40 {
            let (kind, subject) = if k < 20 {
                (
                    IssueKind::PendingProposals,
                    IssueSubject::Asset(assets[k].id.clone()),
                )
            } else {
                (IssueKind::UnknownTerms, IssueSubject::Term(terms[k - 20]))
            };
            if round == 7 && k % 3 == 0 {
                continue;
            }
            n += 1;
            // 时间只有 30 个不同的值：同一时间有很多问题，靠 issue_id 区分（ID 与时间不同序）
            let created = t((rng.next() % 30) as i64);
            let id = IssueId(ulid::Ulid((rng.next() as u128) << 64 | n));
            let mut issue = Issue::open(id, kind, subject, None, created);
            tx.insert_issue(&issue).unwrap();
            let last = round == 7;
            match rng.next() % 3 {
                0 if !last => {
                    issue.condition_gone(created.add_millis(1));
                }
                1 => {
                    issue.dismiss(created.add_millis(1));
                    if !last {
                        issue.condition_gone(created.add_millis(2));
                    }
                }
                _ if !last => {
                    issue.condition_gone(created.add_millis(1));
                }
                _ => {}
            }
            tx.update_issue(&issue).unwrap();
            all.push(issue);
        }
    }
    tx.commit().unwrap();
    all
}

fn expected(all: &[Issue], kinds: &[IssueKind], statuses: &[IssueStatus]) -> Vec<IssueId> {
    let statuses = if statuses.is_empty() {
        vec![IssueStatus::Open]
    } else {
        statuses.to_vec()
    };
    let mut v: Vec<&Issue> = all
        .iter()
        .filter(|i| statuses.contains(&i.status) && (kinds.is_empty() || kinds.contains(&i.kind)))
        .collect();
    v.sort_by_key(|i| std::cmp::Reverse((i.created_at, i.id)));
    v.into_iter().map(|i| i.id).collect()
}

fn page_all(
    q: &Queries,
    kinds: &[IssueKind],
    statuses: &[IssueStatus],
    limit: u32,
) -> Vec<IssueView> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let page = q
            .issues(kinds, statuses, Some(limit), cursor.as_deref())
            .unwrap();
        assert!(page.items.len() <= limit as usize);
        out.extend(page.items);
        match page.next_cursor {
            Some(c) => cursor = Some(c),
            None => return out,
        }
    }
}

#[test]
fn issue_pages_match_brute_force() {
    let f = fixture();
    let all = seed_issues(&f);
    use IssueKind::*;
    use IssueStatus::*;
    let kind_sets: [&[IssueKind]; 4] = [
        &[],
        &[PendingProposals],
        &[UnknownTerms, PendingProposals],
        &[BatchFailed],
    ];
    let status_sets: [&[IssueStatus]; 5] = [
        &[],
        &[Resolved],
        &[Dismissed, Open],
        &[Open, Resolved, Dismissed],
        &[Open, Open],
    ];
    for kinds in kind_sets {
        for statuses in status_sets {
            let want = expected(&all, kinds, statuses);
            for limit in [1, 7, 500] {
                let got: Vec<IssueId> = page_all(&f.q, kinds, statuses, limit)
                    .iter()
                    .map(|i| i.common().issue_id)
                    .collect();
                assert_eq!(got, want, "{kinds:?} {statuses:?} limit {limit}");
            }
        }
    }
    // 形状：读取时的当前值
    let page =
        f.q.issues(&[], &[Open, Dismissed], Some(500), None)
            .unwrap();
    assert!(!page.items.is_empty());
    for item in &page.items {
        let stored = all.iter().find(|i| i.id == item.common().issue_id).unwrap();
        assert_eq!(item.common().status, stored.status);
        assert_eq!(item.common().closed_at, stored.closed_at);
        match item {
            IssueView::PendingProposals { asset, .. } => {
                assert_eq!(IssueSubject::Asset(asset.asset_id.clone()), stored.subject);
                assert!(asset.title.starts_with("asset "));
                assert_eq!(asset.review_state, ReviewState::Empty);
            }
            IssueView::UnknownTerms { term, usage, .. } => {
                assert_eq!(IssueSubject::Term(term.term_id), stored.subject);
                assert_eq!(*usage, 0);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    // 计数只读统计表，与暴力计算一致
    let stats = f.q.issue_stats().unwrap();
    let count = |kind: IssueKind, status: IssueStatus| {
        all.iter()
            .filter(|i| i.kind == kind && i.status == status)
            .count() as u64
    };
    assert_eq!(
        stats.open,
        count(PendingProposals, Open) + count(UnknownTerms, Open)
    );
    assert_eq!(
        stats.open_by_kind.pending_proposals,
        count(PendingProposals, Open)
    );
    assert_eq!(stats.open_by_kind.unknown_terms, count(UnknownTerms, Open));
    assert_eq!(
        stats.dismissed_by_kind.unknown_terms,
        count(UnknownTerms, Dismissed)
    );
    assert_eq!(stats.open_by_kind.batch_failed, 0);
    // 参数错误
    assert!(matches!(
        f.q.issues(&[], &[], Some(0), None),
        Err(QueryError::Invalid(_))
    ));
    assert!(matches!(
        f.q.issues(&[], &[], None, Some("zz")),
        Err(QueryError::Invalid(_))
    ));
}

/// 每个组合的子查询沿索引按序读（不排序全部匹配的问题），深分页同样。
#[test]
fn issue_keys_are_read_along_the_indexes() {
    let f = fixture();
    seed_issues(&f);
    let conn = rusqlite::Connection::open(f.dir.path().join("q.sqlite")).unwrap();
    let plan = |sql: &str| -> String {
        let mut st = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        st.query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .join("; ")
    };
    for (sql, index) in [
        (
            "SELECT issue_id, created_at FROM issues WHERE status = 'resolved'
             AND (created_at, issue_id) < ('2026', 'Z') ORDER BY created_at DESC, issue_id DESC LIMIT 101",
            "issues_status",
        ),
        (
            "SELECT issue_id, created_at FROM issues WHERE status = 'open' AND kind = 'unknown_terms'
             AND (created_at, issue_id) < ('2026', 'Z') ORDER BY created_at DESC, issue_id DESC LIMIT 101",
            "issues_kind_status",
        ),
    ] {
        let p = plan(sql);
        assert!(p.contains(index), "{p}");
        assert!(p.contains("created_at") && p.contains('<'), "游标是索引上的范围：{p}");
        assert!(!p.contains("TEMP B-TREE"), "{p}");
    }
}

/// batch_failed / batch_defects 的形状：批次的当前标题与状态、阈值，batch_failed 的合格率取自打开时的快照。
#[test]
fn batch_issue_shapes() {
    let f = fixture();
    let conn = rusqlite::Connection::open(f.dir.path().join("q.sqlite")).unwrap();
    let b1 = BatchId(ulid::Ulid(1));
    let b2 = BatchId(ulid::Ulid(2));
    conn.execute_batch(&format!(
        "INSERT INTO review_batches (batch_id, title, sample_rate, sample_seed, pass_threshold,
           defect_threshold, status, member_count, sampled_count, promoted, defects, created_at)
         VALUES ('{b1}', 'first', 0.1, 's', 0.95, 0.05, 'failed', 10, 2, 0, 0, 't'),
                ('{b2}', 'second', 0.1, 's', 0.9, 0.1, 'passed', 100, 10, 40, 4, 't')"
    ))
    .unwrap();
    let mut tx = f.store.begin().unwrap();
    tx.insert_issue(&Issue::open(
        IssueId(ulid::Ulid(10)),
        IssueKind::BatchFailed,
        IssueSubject::Batch(b1),
        Some(r#"{"pass_rate":0.5}"#.into()),
        t(1),
    ))
    .unwrap();
    tx.insert_issue(&Issue::open(
        IssueId(ulid::Ulid(11)),
        IssueKind::BatchDefects,
        IssueSubject::Batch(b2),
        None,
        t(2),
    ))
    .unwrap();
    tx.commit().unwrap();
    let page = f.q.issues(&[], &[], None, None).unwrap();
    let json = serde_json::to_value(&page).unwrap();
    assert_eq!(json["items"][0]["kind"], "batch_defects");
    assert_eq!(json["items"][0]["batch"]["title"], "second");
    assert_eq!(json["items"][0]["batch"]["status"], "passed");
    assert_eq!(json["items"][0]["defects"], 4);
    assert_eq!(json["items"][0]["promoted"], 40);
    assert_eq!(json["items"][0]["defect_rate"], 0.1);
    assert_eq!(json["items"][0]["defect_threshold"], 0.1);
    assert_eq!(json["items"][1]["kind"], "batch_failed");
    assert_eq!(json["items"][1]["pass_rate"], 0.5);
    assert_eq!(json["items"][1]["pass_threshold"], 0.95);
    assert_eq!(json["items"][1]["resolved_by"], serde_json::Value::Null);
    let stats = f.q.issue_stats().unwrap();
    assert_eq!(
        (
            stats.open,
            stats.open_by_kind.batch_failed,
            stats.open_by_kind.batch_defects
        ),
        (2, 1, 1)
    );
}

#[test]
fn entity_list_detail_and_asset_count() {
    let f = fixture();
    let mut tx = f.store.begin().unwrap();
    let assets: Vec<Asset> = (0..4).map(asset).collect();
    for a in &assets {
        insert_asset(tx.as_mut(), a);
    }
    let alice = tx
        .insert_term("alice", TermCategory::Character, &[])
        .unwrap();
    let alice2 = tx
        .insert_term("alice_alt", TermCategory::Character, &[])
        .unwrap();
    let hat = tx.insert_term("hat", TermCategory::General, &[]).unwrap();
    let names = ["Émile", "alice", "Alice", "bob", "ÉCOLE", "carol"];
    let kinds = [
        EntityKind::Character,
        EntityKind::Character,
        EntityKind::Object,
        EntityKind::Artist,
        EntityKind::Copyright,
        EntityKind::Character,
    ];
    let mut ids = BTreeMap::new();
    for (i, (name, kind)) in names.iter().zip(kinds).enumerate() {
        let e = EntityRecord {
            id: EntityId(ulid::Ulid(100 + i as u128)),
            kind,
            name: name.to_string(),
            note: None,
            created_at: t(1),
            updated_at: t(2),
        };
        tx.insert_entity(&e).unwrap();
        ids.insert(*name, e.id);
    }
    let e = ids["alice"];
    tx.set_term_entity(alice, Some(e)).unwrap();
    tx.set_term_entity(alice2, Some(e)).unwrap();
    tx.set_entity_intrinsics(e, &[hat]).unwrap();
    // 资源 0、1 含 alice，资源 1 同时含 alice_alt（去重），资源 2 含 alice_alt 但在回收站，资源 3 都不含
    let write = |tx: &mut dyn descrit_app::Tx, a: &Asset, terms: Vec<TermId>| {
        let names: Vec<String> = terms
            .iter()
            .map(|t| tx.term(*t).unwrap().unwrap().name)
            .collect();
        tx.write_baseline(&descrit_app::BaselineWrite {
            asset_id: a.id.clone(),
            revision: 1,
            review_state: ReviewState::Draft,
            protected: false,
            content_hash: "h".into(),
            content: BaselineContent {
                tags: names,
                ..Default::default()
            },
            term_ids: terms,
            item_terms: vec![],
            updated_at: t(3),
        })
        .unwrap();
    };
    write(tx.as_mut(), &assets[0], vec![alice]);
    write(tx.as_mut(), &assets[1], vec![alice, alice2, hat]);
    write(tx.as_mut(), &assets[2], vec![alice2]);
    write(tx.as_mut(), &assets[3], vec![hat]);
    tx.set_asset_status(
        std::slice::from_ref(&assets[2].id),
        AssetStatus::Active,
        AssetStatus::Trashed,
        t(4),
    )
    .unwrap();
    tx.commit().unwrap();

    // 按 name 升序（字节序）；同名不同 kind 按 entity_id
    let all = |kinds: &[EntityKind], contains: Option<&str>, limit: u32| -> Vec<String> {
        let mut out = Vec::new();
        let mut cursor = None;
        loop {
            let page =
                f.q.entities(kinds, contains, Some(limit), cursor.as_deref())
                    .unwrap();
            out.extend(page.items.into_iter().map(|i| i.name));
            match page.next_cursor {
                Some(c) => cursor = Some(c),
                None => return out,
            }
        }
    };
    let mut sorted: Vec<String> = names.iter().map(|s| s.to_string()).collect();
    sorted.sort();
    for limit in [1, 2, 100] {
        assert_eq!(all(&[], None, limit), sorted, "limit {limit}");
    }
    assert_eq!(all(&[], Some("ALI"), 1), ["Alice", "alice"], "不区分大小写");
    assert_eq!(all(&[], Some("é"), 1), ["ÉCOLE", "Émile"], "Unicode 小写");
    assert_eq!(
        all(&[EntityKind::Character, EntityKind::Artist], None, 2),
        ["alice", "bob", "carol", "Émile"]
    );
    let page =
        f.q.entities(&[EntityKind::Character], Some("alice"), None, None)
            .unwrap();
    let item = &page.items[0];
    assert_eq!(
        item.terms
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>(),
        ["alice", "alice_alt"]
    );
    assert_eq!(
        (item.intrinsic_count, item.asset_count),
        (1, 2),
        "去重、只算 active"
    );

    let detail = f.q.entity(e).unwrap().unwrap();
    assert_eq!(
        detail
            .intrinsics
            .iter()
            .map(|t| t.term_id)
            .collect::<Vec<_>>(),
        [hat]
    );
    assert_eq!(detail.asset_count, 2);
    assert_eq!((detail.created_at, detail.updated_at), (t(1), t(2)));
    assert_eq!(f.q.entity(EntityId(ulid::Ulid(1))).unwrap(), None);
    // Term.entity 为真实值
    let term = f.q.term(alice).unwrap().unwrap();
    assert_eq!(
        term.entity,
        Some(EntityRef {
            entity_id: e,
            kind: EntityKind::Character,
            name: "alice".into()
        })
    );
    assert!(matches!(
        f.q.entities(&[], None, Some(501), None),
        Err(QueryError::Invalid(_))
    ));
}
