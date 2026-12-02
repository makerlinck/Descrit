//! M2a 场景测试：资源库的新筛选与计数、事件、会话空闲过期。

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use descrit_app::testing::{FakeModels, TEST_MODEL};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

async fn seed(s: &TestServer, n: u8) -> Vec<String> {
    for i in 0..n {
        write(
            &s.import_root.join(format!("lib/{i:02}.png")),
            &png(20 + u32::from(i), 20, i),
        );
    }
    let job = s.import_dir(&s.import_root.join("lib")).await;
    assert_eq!(job["result"]["added"], u64::from(n), "{job}");
    let mut assets = s.assets(json!({})).await;
    assets.sort_by_key(|a| a["title"].as_str().unwrap().to_string());
    assets
        .iter()
        .map(|a| a["asset_id"].as_str().unwrap().to_string())
        .collect()
}

async fn commit(s: &TestServer, asset: &str, body: Value) -> Value {
    let (st, r) = s
        .post(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{asset}/baseline"),
            body,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    r
}

fn content(tags: &[&str], rating: Option<&str>) -> Value {
    json!({"tags": tags, "nl": null, "nl_links": [], "rating": rating, "items": []})
}

async fn ids_for(s: &TestServer, filter: Value) -> BTreeSet<String> {
    let (st, page) = s
        .post(
            "/api/assets/query",
            "/api/assets/query",
            json!({"filter": filter.clone(), "limit": 500}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{filter} {page}");
    assert_eq!(
        page["total"].as_u64().unwrap() as usize,
        page["items"].as_array().unwrap().len()
    );
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["asset_id"].as_str().unwrap().to_string())
        .collect()
}

fn set(ids: &[&String]) -> BTreeSet<String> {
    ids.iter().map(|s| (*s).clone()).collect()
}

async fn term_id(s: &TestServer, name: &str) -> u64 {
    let (st, t) = s
        .post(
            "/api/terms/resolve",
            "/api/terms/resolve",
            json!({"names": [name]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    t["items"][0]["exact"]["term_id"].as_u64().unwrap()
}

async fn usage(s: &TestServer, id: u64) -> u64 {
    let (_, t) = s
        .get("/api/terms/{term_id}", &format!("/api/terms/{id}"))
        .await;
    t["usage"].as_u64().unwrap()
}

/// tags_include / tags_exclude 的蕴含展开、别名、无法解析的名称；ratings、protected、
/// has_pending_proposals、review_states；统计计数；带词条条件的智能集合；清空回收站后词条 usage 与 blob。
#[tokio::test]
async fn library_filters_counts_and_purge() {
    let models = Arc::new(FakeModels::default());
    let mut server = TestServer::start_with(Options {
        models: Some(models),
        ..Options::default()
    })
    .await;
    let s = &server;
    let ids = seed(s, 5).await;
    let (a, b, c, d, e) = (&ids[0], &ids[1], &ids[2], &ids[3], &ids[4]);
    for (name, implies) in [
        ("long_hair", None),
        ("very_long_hair", Some("long_hair")),
        ("absurdly_long_hair", Some("very_long_hair")),
    ] {
        let (st, t) = s
            .post(
                "/api/terms",
                "/api/terms",
                json!({"name": name, "category": "general"}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED);
        if let Some(target) = implies {
            let target = term_id(s, target).await;
            let (st, _) = s
                .json(
                    Method::PATCH,
                    "/api/terms/{term_id}",
                    &format!("/api/terms/{}", t["term_id"]),
                    Some(json!({"implies": [target]})),
                )
                .await;
            assert_eq!(st, StatusCode::OK);
        }
    }
    let long = term_id(s, "long_hair").await;
    let (st, _) = s
        .json(
            Method::PATCH,
            "/api/terms/{term_id}",
            &format!("/api/terms/{long}"),
            Some(json!({"add_aliases": ["lh"]})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    commit(s, a, json!({"action": "verify", "expected_revision": 0, "content": content(&["absurdly_long_hair"], Some("general"))})).await;
    commit(s, b, json!({"action": "save_draft", "expected_revision": 0, "content": content(&["lh", "smile"], Some("sensitive"))})).await;
    commit(s, c, json!({"action": "verify", "expected_revision": 0, "content": content(&["smile"], Some("explicit"))})).await;
    // e：待审提议（自动填充关闭）
    s.json(
        Method::PATCH,
        "/api/settings",
        "/api/settings",
        Some(json!({"autofill": {"tags": null, "rating": null}})),
    )
    .await;
    let (st, job) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "ids", "ids": [e]}, "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL}]}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    s.wait_job(job["job_id"].as_str().unwrap()).await;

    // 蕴含展开（直接与间接）、别名、无法解析的名称
    assert_eq!(
        ids_for(s, json!({"tags_include": ["long_hair"]})).await,
        set(&[a, b])
    );
    assert_eq!(
        ids_for(s, json!({"tags_include": ["lh"]})).await,
        set(&[a, b])
    );
    assert_eq!(
        ids_for(s, json!({"tags_include": ["very_long_hair"]})).await,
        set(&[a])
    );
    assert_eq!(
        ids_for(s, json!({"tags_include": ["long_hair", "smile"]})).await,
        set(&[b])
    );
    assert!(
        ids_for(s, json!({"tags_include": ["no_such_tag"]}))
            .await
            .is_empty()
    );
    assert!(
        ids_for(s, json!({"tags_include": ["Long_Hair"]}))
            .await
            .is_empty(),
        "区分大小写"
    );
    assert_eq!(
        ids_for(s, json!({"tags_exclude": ["long_hair"]})).await,
        set(&[c, d, e])
    );
    assert_eq!(
        ids_for(s, json!({"tags_exclude": ["no_such_tag"]}))
            .await
            .len(),
        5
    );
    assert_eq!(
        ids_for(s, json!({"tags_exclude": ["smile", "very_long_hair"]})).await,
        set(&[d, e])
    );
    // 分级、protected、待审提议、审核状态
    assert_eq!(
        ids_for(s, json!({"ratings": ["explicit", "sensitive"]})).await,
        set(&[b, c])
    );
    assert_eq!(
        ids_for(s, json!({"ratings": []})).await.len(),
        5,
        "空数组不限制"
    );
    assert_eq!(ids_for(s, json!({"protected": true})).await, set(&[b]));
    assert_eq!(
        ids_for(s, json!({"protected": false})).await,
        set(&[a, c, d, e])
    );
    assert_eq!(
        ids_for(s, json!({"has_pending_proposals": true})).await,
        set(&[e])
    );
    assert_eq!(
        ids_for(s, json!({"has_pending_proposals": false}))
            .await
            .len(),
        4
    );
    assert_eq!(
        ids_for(s, json!({"review_states": ["verified"]})).await,
        set(&[a, c])
    );
    assert_eq!(
        ids_for(s, json!({"review_states": ["empty", "draft"]})).await,
        set(&[b, d, e])
    );
    let (_, stats) = s.get("/api/library/stats", "/api/library/stats").await;
    assert_eq!(
        stats["by_review_state"],
        json!({"empty": 2, "draft": 1, "derived": 0, "sampled": 0, "verified": 2})
    );
    assert_eq!(
        (
            stats["draft_protected"].as_u64(),
            stats["with_pending_proposals"].as_u64()
        ),
        (Some(1), Some(1))
    );
    // AssetSummary 的新字段
    let (_, page) = s
        .post(
            "/api/assets/query",
            "/api/assets/query",
            json!({"filter": {"protected": true}}),
        )
        .await;
    let card = &page["items"][0];
    assert_eq!(
        (
            card["review_state"].as_str(),
            card["protected"].as_bool(),
            card["rating"].as_str(),
            card["tag_count"].as_u64()
        ),
        (Some("draft"), Some(true), Some("sensitive"), Some(2))
    );
    assert_eq!(card["tags_preview"], json!(["long_hair", "smile"]));
    let (_, page) = s
        .post(
            "/api/assets/query",
            "/api/assets/query",
            json!({"filter": {"has_pending_proposals": true}}),
        )
        .await;
    assert_eq!(page["items"][0]["pending_proposals"], 2);
    // 带词条条件的智能集合
    let (st, coll) = s
        .post(
            "/api/collections",
            "/api/collections",
            json!({"name": "long", "kind": "smart", "filter": {"tags_include": ["long_hair"], "review_states": ["verified"]}}),
        )
        .await;
    assert_eq!(
        (st, coll["asset_count"].as_u64()),
        (StatusCode::CREATED, Some(1))
    );
    let cid = coll["collection_id"].as_str().unwrap();
    assert_eq!(ids_for(s, json!({"collection_id": cid})).await, set(&[a]));

    // 清空回收站：词条 usage 与 blob
    let absurd = term_id(s, "absurdly_long_hair").await;
    let smile = term_id(s, "smile").await;
    assert_eq!((usage(s, absurd).await, usage(s, smile).await), (1, 2));
    s.post(
        "/api/assets/trash",
        "/api/assets/trash",
        json!({"selection": {"kind": "ids", "ids": [a, b]}}),
    )
    .await;
    assert_eq!(usage(s, smile).await, 2, "回收站中的资源仍计入 usage");
    // 统计只计 active：a（verified）与 b（protected 的 draft）进了回收站
    let after_trash = json!({
        "active": 3, "trashed": 2,
        "by_review_state": {"empty": 2, "draft": 0, "derived": 0, "sampled": 0, "verified": 1},
        "draft_protected": 0, "with_issues": 0, "with_pending_proposals": 1,
    });
    let (_, stats) = s.get("/api/library/stats", "/api/library/stats").await;
    assert_eq!(stats, after_trash);
    // 只有 status 与词条条件时从词条一侧计数（ids_for 核对 total）：回收站中的资源按状态计入
    assert!(
        ids_for(s, json!({"tags_include": ["long_hair"]}))
            .await
            .is_empty()
    );
    assert_eq!(
        ids_for(
            s,
            json!({"status": "trashed", "tags_include": ["long_hair"]})
        )
        .await,
        set(&[a, b])
    );
    assert_eq!(
        ids_for(s, json!({"tags_include": ["smile"]})).await,
        set(&[c])
    );
    assert_eq!(
        ids_for(s, json!({"tags_exclude": ["smile"]})).await,
        set(&[d, e])
    );
    assert_eq!(
        ids_for(s, json!({"status": "trashed", "tags_exclude": ["smile"]})).await,
        set(&[a])
    );
    let (_, job) = s
        .post("/api/trash/empty", "/api/trash/empty", json!({}))
        .await;
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(job["result"]["purged"], 2);
    assert_eq!((usage(s, absurd).await, usage(s, smile).await), (0, 1));
    let (_, stats) = s.get("/api/library/stats", "/api/library/stats").await;
    let mut after_purge = after_trash;
    after_purge["trashed"] = json!(0);
    assert_eq!(stats, after_purge);
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
    let db = rusqlite::Connection::open(server.data_dir.join("descrit.sqlite")).unwrap();
    let count = |sql: &str| -> i64 { db.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(count("SELECT COUNT(*) FROM baselines"), 3);
    // 没有不被引用的 blob（assert_counts_consistent 已核对）：被清除的资源的文档都已删除，c 的空文档在
    // 第一次提交时回收，e 仍在 revision 0、引用自己的空文档
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM blobs b JOIN baselines x ON x.content_hash = b.hash WHERE x.revision = 0"
        ),
        2,
        "d 与 e 仍在 revision 0"
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM proposals WHERE asset_id NOT IN (SELECT asset_id FROM assets)"),
        0
    );
}

/// 对 `ids` 运行一次标注，等任务结束；断言任务 done、没有失败项。
async fn annotate(s: &TestServer, ids: &[&String], run: Value) -> Value {
    let (st, job) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "ids", "ids": ids}, "runs": [run]}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(
        (job["status"].as_str(), job["progress"]["failed"].as_u64()),
        (Some("done"), Some(0)),
        "{job}"
    );
    job
}

/// 资源的提议，`query` 为查询串（如 `status=superseded`）。
async fn proposals(s: &TestServer, asset: &str, query: &str) -> Vec<Value> {
    let (st, list) = s
        .get(
            "/api/assets/{asset_id}/proposals",
            &format!("/api/assets/{asset}/proposals?{query}"),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{list}");
    list["items"].as_array().unwrap().clone()
}

/// 替代 pending 提议的每条路径都在真实的 SQLite 存储上成功（此前违反 proposals 的 CHECK：
/// 回退 / 清空返回 500，改阈值重跑与自动填充时任务整体失败）。
#[tokio::test]
async fn superseding_pending_proposals_on_sqlite() {
    let models = Arc::new(FakeModels::default());
    let mut server = TestServer::start_with(Options {
        models: Some(models),
        ..Options::default()
    })
    .await;
    let s = &server;
    let ids = seed(s, 5).await;
    let (a, b, c, d, e) = (&ids[0], &ids[1], &ids[2], &ids[3], &ids[4]);
    let run = json!({"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL});
    let (st, _) = s
        .json(
            Method::PATCH,
            "/api/settings",
            "/api/settings",
            Some(json!({"autofill": {"tags": null, "rating": null}})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let superseded_open = |list: &[Value]| {
        list.iter().all(|p| {
            p["status"] == "superseded"
                && p["entries"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|e| e["resolution"] == "open")
        })
    };

    // 改阈值重跑：tags 提议被替代（参数不同），rating 不取决于阈值、保持不变
    commit(
        s,
        a,
        json!({"action": "verify", "expected_revision": 0, "content": content(&["1girl"], None)}),
    )
    .await;
    let job = annotate(s, &[a], run.clone()).await;
    assert_eq!(job["result"]["proposed"], 2, "{job}");
    let job = annotate(
        s,
        &[a],
        json!({"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL, "general_threshold": 0.8}),
    )
    .await;
    assert_eq!(
        (
            job["result"]["proposed"].as_u64(),
            job["result"]["unchanged"].as_u64()
        ),
        (Some(1), Some(1)),
        "{job}"
    );
    let old = proposals(s, a, "status=superseded").await;
    assert_eq!(old.len(), 1);
    assert_eq!(old[0]["kind"], "tags");
    assert!(superseded_open(&old), "被替代的提议保留 open 条目: {old:?}");
    let pending = proposals(s, a, "").await;
    assert_eq!(pending.len(), 2);
    let tags = pending.iter().find(|p| p["kind"] == "tags").unwrap();
    let keys: Vec<&str> = tags["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["key"].as_str().unwrap())
        .collect();
    assert_eq!(keys, ["add:alice", "add:solo"], "long_hair 0.7 低于新阈值");

    // 清空：全部待审提议被替代
    let r = commit(s, a, json!({"action": "clear", "expected_revision": 1})).await;
    assert_eq!(
        (r["changed"].as_bool(), r["baseline"]["revision"].as_u64()),
        (Some(true), Some(2))
    );
    assert!(proposals(s, a, "").await.is_empty());
    assert_eq!(proposals(s, a, "status=superseded").await.len(), 3);

    // 回退：全部待审提议被替代
    commit(
        s,
        b,
        json!({"action": "verify", "expected_revision": 0, "content": content(&["1girl"], None)}),
    )
    .await;
    commit(
        s,
        b,
        json!({"action": "verify", "expected_revision": 1, "content": content(&["1girl", "smile"], None)}),
    )
    .await;
    assert_eq!(
        annotate(s, &[b], run.clone()).await["result"]["proposed"],
        2
    );
    let r = commit(
        s,
        b,
        json!({"action": "revert", "expected_revision": 2, "to_revision": 1}),
    )
    .await;
    assert_eq!(
        (r["changed"].as_bool(), r["baseline"]["revision"].as_u64()),
        (Some(true), Some(3))
    );
    assert!(proposals(s, b, "").await.is_empty());
    let old = proposals(s, b, "status=superseded").await;
    assert_eq!(old.len(), 2);
    assert!(superseded_open(&old));

    // 空操作的清空与回退：内容与状态都不变（不写修订），待审提议仍被替代
    assert_eq!(
        annotate(s, &[d], run.clone()).await["result"]["proposed"],
        2
    );
    let r = commit(s, d, json!({"action": "clear", "expected_revision": 0})).await;
    assert_eq!(
        (r["changed"].as_bool(), r["baseline"]["revision"].as_u64()),
        (Some(false), Some(0))
    );
    assert!(proposals(s, d, "").await.is_empty());
    assert_eq!(proposals(s, d, "status=superseded").await.len(), 2);
    commit(
        s,
        e,
        json!({"action": "verify", "expected_revision": 0, "content": content(&["1girl"], None)}),
    )
    .await;
    commit(
        s,
        e,
        json!({"action": "save_draft", "expected_revision": 1, "content": content(&["1girl"], None)}),
    )
    .await;
    commit(
        s,
        e,
        json!({"action": "verify", "expected_revision": 2, "content": content(&["1girl"], None)}),
    )
    .await;
    assert_eq!(
        annotate(s, &[e], run.clone()).await["result"]["proposed"],
        2
    );
    let r = commit(
        s,
        e,
        json!({"action": "revert", "expected_revision": 3, "to_revision": 1}),
    )
    .await;
    assert_eq!(
        (r["changed"].as_bool(), r["baseline"]["revision"].as_u64()),
        (Some(false), Some(3))
    );
    assert!(proposals(s, e, "").await.is_empty());
    assert_eq!(proposals(s, e, "status=superseded").await.len(), 2);

    // 自动填充替代同一提供方的待审提议
    assert_eq!(
        annotate(s, &[c], run.clone()).await["result"]["proposed"],
        2
    );
    let (st, _) = s
        .json(
            Method::PATCH,
            "/api/settings",
            "/api/settings",
            Some(json!({"autofill": {"tags": "builtin:wd14", "rating": "builtin:wd14"}})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let job = annotate(s, &[c], run.clone()).await;
    assert_eq!(job["result"]["auto_filled"], 2, "{job}");
    assert!(proposals(s, c, "").await.is_empty());
    let old = proposals(s, c, "status=superseded").await;
    assert_eq!(old.len(), 2);
    assert!(superseded_open(&old));
    assert_eq!(proposals(s, c, "status=applied").await.len(), 2);
    let (_, baseline) = s
        .get(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{c}/baseline"),
        )
        .await;
    assert_eq!(
        (
            baseline["review_state"].as_str(),
            &baseline["content"]["tags"]
        ),
        (
            Some("draft"),
            &json!(["alice", "1girl", "solo", "long_hair"])
        )
    );

    let (_, stats) = s.get("/api/library/stats", "/api/library/stats").await;
    assert_eq!(stats["with_pending_proposals"], 0);
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 高于阈值的标签超过 MAX_TAGS（500）时，自动填充保留置信度最高的 500 个（顺序不变），提议的
/// 条目同样至多 500 个；写入基准时只取决于内容的校验失败只让这一项不可重试地失败，任务继续（真实 SQLite）。
#[tokio::test]
async fn many_tags_and_invalid_content_on_sqlite() {
    use descrit_app::TagCategory;
    use descrit_app::testing::fake_model;
    use descrit_domain::RatingScores;
    let mut tags: Vec<(String, TagCategory, f32)> = vec![
        ("char_a".into(), TagCategory::Character, 0.9),
        ("char_b".into(), TagCategory::Character, 0.86),
    ];
    for i in 0..700u16 {
        tags.push((
            format!("gen_{i:03}"),
            TagCategory::General,
            0.95 - 0.0008 * f32::from(i),
        ));
    }
    let table: Vec<(&str, TagCategory, f32)> =
        tags.iter().map(|(n, c, s)| (n.as_str(), *c, *s)).collect();
    let rating = RatingScores {
        general: 0.8,
        sensitive: 0.1,
        questionable: 0.05,
        explicit: 0.05,
    };
    let models = Arc::new(FakeModels::with_models(vec![fake_model(
        "wd-many", &table, rating,
    )]));
    let mut server = TestServer::start_with(Options {
        models: Some(models),
        ..Options::default()
    })
    .await;
    let s = &server;
    let ids = seed(s, 3).await;
    let (a, b, c) = (&ids[0], &ids[1], &ids[2]);
    let run = json!({"type": "tagger", "provider": "builtin:wd14", "model_id": "wd-many"});
    // 置信度最高的 500 个：两个 character（0.9、0.86）与 gen_000..gen_497（0.95 降到 0.5516）
    let mut expected = vec!["char_a".to_string(), "char_b".to_string()];
    expected.extend((0..498).map(|i| format!("gen_{i:03}")));

    // 自动填充：702 个高于阈值，写入 500 个
    let job = annotate(s, &[a], run.clone()).await;
    assert_eq!(job["result"]["auto_filled"], 2, "{job}");
    let (_, baseline) = s
        .get(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{a}/baseline"),
        )
        .await;
    assert_eq!(baseline["content"]["tags"], json!(expected));
    let applied = proposals(s, a, "status=applied").await;
    let tags_applied = applied.iter().find(|p| p["kind"] == "tags").unwrap();
    let entries = tags_applied["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 500);
    assert_eq!(
        (entries[0]["tag"].as_str(), entries[0]["category"].as_str()),
        (Some("gen_000"), Some("general")),
        "add 条目按置信度降序；分类按名称批量查询"
    );
    assert!(
        entries
            .iter()
            .any(|e| e["tag"] == "char_a" && e["category"] == "character")
    );

    // 待审提议：条目同样至多 500 个（基准中已有的 gen_000 不进入条目）
    commit(
        s,
        b,
        json!({"action": "verify", "expected_revision": 0, "content": content(&["gen_000"], None)}),
    )
    .await;
    let job = annotate(s, &[b], run.clone()).await;
    assert_eq!(job["result"]["proposed"], 2, "{job}");
    let pending = proposals(s, b, "").await;
    let tags_pending = pending.iter().find(|p| p["kind"] == "tags").unwrap();
    let entries = tags_pending["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 499);
    assert!(entries.iter().all(|e| e["category"] != "unknown"));

    // c 先自动填充，再把它的当前文档改成包含越界的区域（模拟按当前规则不再合法的已有内容）
    annotate(s, &[c], run.clone()).await;
    let c_id = c.clone();
    server
        .restart_with(|dir| {
            let db = rusqlite::Connection::open(dir.join("descrit.sqlite")).unwrap();
            let hash: String = db
                .query_row(
                    "SELECT content_hash FROM baselines WHERE asset_id = ?1",
                    [&c_id],
                    |r| r.get(0),
                )
                .unwrap();
            let body: String = db
                .query_row("SELECT body FROM blobs WHERE hash = ?1", [&hash], |r| {
                    r.get(0)
                })
                .unwrap();
            let mut doc: Value = serde_json::from_str(&body).unwrap();
            doc["items"] = json!([{"id": "it_1", "label": "object", "text": "x", "content": null,
                                   "bbox": [-1000.0, -1000.0, 1000.0, 1000.0], "terms": []}]);
            db.execute(
                "UPDATE blobs SET body = ?2 WHERE hash = ?1",
                [&hash, &doc.to_string()],
            )
            .unwrap();
        })
        .await;
    let s = &server;
    let (_, before) = s
        .get(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{c}/baseline"),
        )
        .await;
    // 阈值改变后两者都要重新自动填充：a 成功，c 的内容校验失败
    let (st, job) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "ids", "ids": [c, a]},
                   "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": "wd-many", "general_threshold": 0.9}]}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let id = job["job_id"].as_str().unwrap().to_string();
    let job = s.wait_job(&id).await;
    assert_eq!(
        (
            job["status"].as_str(),
            job["progress"]["done"].as_u64(),
            job["progress"]["failed"].as_u64(),
            job["retryable"].as_bool()
        ),
        (Some("done"), Some(1), Some(1), Some(false)),
        "{job}"
    );
    assert_eq!(job["first_item_error"]["code"], "invalid_request", "{job}");
    let (_, items) = s
        .get(
            "/api/jobs/{job_id}/items",
            &format!("/api/jobs/{id}/items?status=failed"),
        )
        .await;
    assert_eq!(items["items"][0]["asset_id"], json!(c), "{items}");
    let (st, _) = s
        .post(
            "/api/jobs/{job_id}/retry",
            &format!("/api/jobs/{id}/retry"),
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "不可重试");
    let (_, after) = s
        .get(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{c}/baseline"),
        )
        .await;
    assert_eq!(
        after["revision"], before["revision"],
        "失败的一项不留下修改"
    );
    let (_, a_now) = s
        .get(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{a}/baseline"),
        )
        .await;
    // general ≥ 0.9：gen_000..gen_062；character 阈值仍为 0.85
    let mut high = vec!["char_a".to_string(), "char_b".to_string()];
    high.extend((0..=62).map(|i| format!("gen_{i:03}")));
    assert_eq!(a_now["content"]["tags"], json!(high));
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

fn types(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .map(|e| e["type"].as_str().unwrap().to_string())
        .filter(|t| t != "job.updated")
        .collect()
}

/// 每种写操作推送的事件；标注任务中的合并。
#[tokio::test]
async fn events_for_each_change() {
    let models = Arc::new(FakeModels::default());
    let mut server = TestServer::start_with(Options {
        models: Some(models),
        ..Options::default()
    })
    .await;
    let s = &server;
    let ids = seed(s, 2).await;
    let a = &ids[0];
    let cookie = s.login().await;
    let mut ev = s.events(Some(&cookie)).await.unwrap();
    // 导入结束后的汇总事件可能晚到（同一任务的批量事件至多每秒一条）
    while ev.next(Duration::from_millis(1500)).await.is_some() {}
    let quiet = Duration::from_millis(300);

    // 词条新建、修改 → terms.changed
    let (_, t) = s
        .post(
            "/api/terms",
            "/api/terms",
            json!({"name": "x", "category": "general"}),
        )
        .await;
    assert_eq!(
        types(&ev.collect_until(|e| !e.is_empty()).await),
        vec!["terms.changed"]
    );
    s.json(
        Method::PATCH,
        "/api/terms/{term_id}",
        &format!("/api/terms/{}", t["term_id"]),
        Some(json!({"category": "meta"})),
    )
    .await;
    assert_eq!(
        types(&ev.collect_until(|e| !e.is_empty()).await),
        vec!["terms.changed"]
    );
    ev.assert_quiet(quiet).await;

    // 人工提交产生新修订，含新词条 → baseline.changed、assets.changed、library.changed、terms.changed；
    // 新词条是被使用的 unknown 词条（M2b）→ issues.changed
    commit(s, a, json!({"action": "verify", "expected_revision": 0, "content": content(&["brand_new"], None)})).await;
    let seen = ev
        .collect_until(|e| e.iter().any(|x| x["type"] == "terms.changed"))
        .await;
    assert_eq!(
        types(&seen),
        vec![
            "baseline.changed",
            "assets.changed",
            "library.changed",
            "issues.changed",
            "terms.changed"
        ]
    );
    assert_eq!(seen[0]["items"], json!([{"asset_id": a, "revision": 1}]));
    ev.assert_quiet(quiet).await;

    // 存在智能集合时加 collections.changed
    s.post(
        "/api/collections",
        "/api/collections",
        json!({"name": "s", "kind": "smart", "filter": {}}),
    )
    .await;
    ev.collect_until(|e| !e.is_empty()).await;
    commit(
        s,
        a,
        json!({"action": "verify", "expected_revision": 1, "content": content(&["x"], None)}),
    )
    .await;
    let seen = ev
        .collect_until(|e| e.iter().any(|x| x["type"] == "collections.changed"))
        .await;
    assert_eq!(
        types(&seen),
        vec![
            "baseline.changed",
            "assets.changed",
            "library.changed",
            "issues.changed", // brand_new 不再被使用：unknown_terms 问题解决
            "collections.changed"
        ]
    );
    ev.assert_quiet(quiet).await;

    // 设置修改、重新扫描 → settings.changed
    s.json(
        Method::PATCH,
        "/api/settings",
        "/api/settings",
        Some(json!({"autofill": {"tags": null, "rating": null}})),
    )
    .await;
    assert_eq!(
        types(&ev.collect_until(|e| !e.is_empty()).await),
        vec!["settings.changed"]
    );
    s.post("/api/models/rescan", "/api/models/rescan", json!({}))
        .await;
    assert_eq!(
        types(&ev.collect_until(|e| !e.is_empty()).await),
        vec!["settings.changed"]
    );
    ev.assert_quiet(quiet).await;

    // 标注任务：会话加载 settings.changed、按批的 proposals / assets / library，结束时 collections.changed
    // （模型标签表不再导入资源库词表；verified 的资源只进入提议，不新建词条，所以没有 terms.changed）
    let (_, job) = s
        .post("/api/annotate", "/api/annotate", json!({"selection": {"kind": "ids", "ids": [a]}, "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL}]}))
        .await;
    let seen = ev
        .collect_until(|e| e.iter().any(|x| x["type"] == "collections.changed"))
        .await;
    let got = types(&seen);
    for t in [
        "settings.changed",
        "proposals.changed",
        "assets.changed",
        "library.changed",
        "issues.changed", // verified 的资源有了待审提议：pending_proposals 问题（M2b）
    ] {
        assert!(got.contains(&t.to_string()), "{t}: {got:?}");
    }
    assert!(!got.contains(&"terms.changed".to_string()), "{got:?}");
    assert!(
        !got.contains(&"baseline.changed".to_string()),
        "verified 不被自动填充"
    );
    s.wait_job(job["job_id"].as_str().unwrap()).await;
    ev.assert_quiet(quiet).await;

    // 空操作的提交（只有 reject 生效）→ proposals.changed、assets.changed、library.changed
    let (_, list) = s
        .get(
            "/api/assets/{asset_id}/proposals",
            &format!("/api/assets/{a}/proposals"),
        )
        .await;
    let tags = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == "tags")
        .unwrap()
        .clone();
    let key = tags["entries"][0]["key"].as_str().unwrap();
    let r = commit(
        s,
        a,
        json!({"action": "verify", "expected_revision": 2, "content": content(&["x"], None),
               "reject": [{"proposal_id": tags["proposal_id"], "keys": [key]}]}),
    )
    .await;
    assert_eq!(r["changed"], false);
    assert_eq!(
        types(&ev.collect_until(|e| e.len() >= 3).await),
        vec!["proposals.changed", "assets.changed", "library.changed"]
    );
    ev.assert_quiet(quiet).await;
    // 直接拒绝 → proposals.changed、assets.changed、library.changed（rating 的提议仍待审，pending_proposals
    // 问题不变，没有 issues.changed）
    let pid = tags["proposal_id"].as_str().unwrap();
    s.post(
        "/api/proposals/{proposal_id}/reject",
        &format!("/api/proposals/{pid}/reject"),
        json!({}),
    )
    .await;
    assert_eq!(
        types(&ev.collect_until(|e| e.len() >= 3).await),
        vec!["proposals.changed", "assets.changed", "library.changed"]
    );
    ev.assert_quiet(quiet).await;
    server.stop().await;
}

/// 标注任务中带 ID 列表的事件按批合并，同一任务至多每秒一条。
#[tokio::test]
async fn annotate_events_are_batched_at_most_once_per_second() {
    let models = Arc::new(FakeModels::default());
    let mut server = TestServer::start_with(Options {
        models: Some(models.clone()),
        ..Options::default()
    })
    .await;
    let s = &server;
    let ids = seed(s, 40).await;
    let cookie = s.login().await;
    let mut ev = s.events(Some(&cookie)).await.unwrap();
    while ev.next(Duration::from_millis(1500)).await.is_some() {}
    let (_, job) = s
        .post("/api/annotate", "/api/annotate", json!({"selection": {"kind": "filter", "filter": {}}, "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL}]}))
        .await;
    let mut times: Vec<(Instant, Value)> = Vec::new();
    loop {
        let e = ev.next(Duration::from_secs(30)).await.expect("event");
        let done = e["type"] == "collections.changed";
        times.push((Instant::now(), e));
        if done {
            break;
        }
    }
    s.wait_job(job["job_id"].as_str().unwrap()).await;
    for kind in ["baseline.changed", "assets.changed", "proposals.changed"] {
        let at: Vec<&(Instant, Value)> = times.iter().filter(|(_, e)| e["type"] == kind).collect();
        assert!(!at.is_empty(), "{kind}");
        for pair in at.windows(2) {
            let gap = pair[1].0.duration_since(pair[0].0);
            assert!(gap >= Duration::from_millis(900), "{kind} gap {gap:?}");
        }
        let total: usize = at
            .iter()
            .map(|(_, e)| {
                e.get("items")
                    .or(e.get("asset_ids"))
                    .unwrap()
                    .as_array()
                    .unwrap()
                    .len()
            })
            .sum();
        assert_eq!(total, ids.len(), "{kind}：每个资源一次");
    }
    server.stop().await;
}

/// 会话空闲过期。TTL 内的请求刷新空闲计时；过期后 401；WebSocket 连接被关闭，重连时握手 401；
/// Bearer token 不受影响。
#[tokio::test]
async fn sessions_expire_when_idle() {
    let mut server = TestServer::start_with(Options {
        session_idle: Duration::from_millis(1500),
        session_sweep: Duration::from_millis(100),
        ..Options::default()
    })
    .await;
    let s = &server;
    let cookie = s.login().await;
    let meta = |cookie: &str| {
        s.send(
            "/api/meta",
            s.client
                .get(s.url("/api/meta"))
                .header("cookie", cookie.to_string()),
        )
    };
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(
            meta(&cookie).await.0,
            StatusCode::OK,
            "TTL 内的请求刷新空闲计时"
        );
    }
    let mut ev = s.events(Some(&cookie)).await.unwrap();
    assert!(
        ev.closed_within(Duration::from_secs(4)).await,
        "会话过期后 WebSocket 被关闭"
    );
    assert_eq!(meta(&cookie).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(
        s.events(Some(&cookie)).await.err(),
        Some(StatusCode::UNAUTHORIZED)
    );
    let (st, _) = s.get("/api/meta", "/api/meta").await;
    assert_eq!(st, StatusCode::OK, "Bearer token 不受影响");
    server.stop().await;
}

/// 联调：每个任务结束时恰好推送一次结束状态的 job.updated（此前同一毫秒内两条相同的 done）。
/// 导入、标注与清空回收站三种任务，各跑几次。进度间隔为 0：每处理一项都推送进度（真实模型每项约 1 秒，
/// 默认 250 ms 的间隔下最后一项之后同样会推送），最后一项的进度与结束各推送一次。
#[tokio::test]
async fn each_job_reports_its_final_state_exactly_once() {
    let models = Arc::new(FakeModels::default());
    let mut server = TestServer::start_with(Options {
        models: Some(models),
        progress_interval: Duration::ZERO,
        ..Options::default()
    })
    .await;
    let s = &server;
    let cookie = s.login().await;
    let mut ev = s.events(Some(&cookie)).await.unwrap();
    let mut jobs = Vec::new();
    for round in 0..3u8 {
        let dir = s.import_root.join(format!("round{round}"));
        for i in 0..3u8 {
            write(
                &dir.join(format!("{i}.png")),
                &png(30 + u32::from(i), 20, round * 10 + i),
            );
        }
        let job = s.import_dir(&dir).await;
        jobs.push(job["job_id"].as_str().unwrap().to_string());
    }
    let ids: Vec<String> = s
        .assets(json!({}))
        .await
        .iter()
        .map(|a| a["asset_id"].as_str().unwrap().to_string())
        .collect();
    for chunk in ids.chunks(3) {
        let refs: Vec<&String> = chunk.iter().collect();
        let job = annotate(
            s,
            &refs,
            json!({"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL}),
        )
        .await;
        jobs.push(job["job_id"].as_str().unwrap().to_string());
    }
    s.post(
        "/api/assets/trash",
        "/api/assets/trash",
        json!({"selection": {"kind": "ids", "ids": &ids[..2]}}),
    )
    .await;
    let (_, job) = s
        .post("/api/trash/empty", "/api/trash/empty", json!({}))
        .await;
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    jobs.push(job["job_id"].as_str().unwrap().to_string());

    // 收集到事件流安静下来为止（批量事件至多每秒一条）
    let mut events = Vec::new();
    while let Some(e) = ev.next(Duration::from_millis(1500)).await {
        events.push(e);
    }
    for id in &jobs {
        let finals: Vec<&Value> = events
            .iter()
            .filter(|e| {
                e["type"] == "job.updated"
                    && e["job"]["job_id"] == id.as_str()
                    && e["job"]["status"] == "done"
            })
            .collect();
        assert_eq!(finals.len(), 1, "job {id}: {finals:#?}");
    }
    server.stop().await;
}
