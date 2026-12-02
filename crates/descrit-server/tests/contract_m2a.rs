//! M2a 契约测试：新增与修改的每个接口，契约声明的全部状态码都被请求到，响应体按契约 schema 校验。
//! 401 由 contract.rs 的 `every_protected_operation_requires_auth` 逐个覆盖。需要真实模型才能得到的响应
//! （测试推理的 200、标注任务真正执行）注入假的推理端口（`descrit_app::testing::FakeModels`）。

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use descrit_app::testing::{FakeModels, TEST_MODEL};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const MISSING_ASSET: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const MISSING_ULID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

async fn fake_server() -> (TestServer, Arc<FakeModels>) {
    let models = Arc::new(FakeModels::default());
    let server = TestServer::start_with(Options {
        models: Some(models.clone()),
        ..Options::default()
    })
    .await;
    (server, models)
}

/// 导入若干张图，返回按标题排序的 asset_id。
async fn seed(s: &TestServer, n: u8) -> Vec<String> {
    for i in 0..n {
        write(
            &s.import_root.join(format!("m2a/{i:02}.png")),
            &png(40 + u32::from(i), 30, i),
        );
    }
    let job = s.import_dir(&s.import_root.join("m2a")).await;
    assert_eq!(job["result"]["added"], u64::from(n), "{job}");
    let mut assets = s.assets(json!({})).await;
    assets.sort_by_key(|a| a["title"].as_str().unwrap().to_string());
    assets
        .iter()
        .map(|a| a["asset_id"].as_str().unwrap().to_string())
        .collect()
}

fn content(tags: &[&str]) -> Value {
    json!({"tags": tags, "nl": null, "nl_links": [], "rating": null, "items": []})
}

async fn commit(s: &TestServer, asset: &str, body: Value) -> (StatusCode, Value) {
    s.post(
        "/api/assets/{asset_id}/baseline",
        &format!("/api/assets/{asset}/baseline"),
        body,
    )
    .await
}

async fn create_term(s: &TestServer, body: Value) -> (StatusCode, Value) {
    s.post("/api/terms", "/api/terms", body).await
}

#[tokio::test]
async fn terms() {
    let mut server = TestServer::start().await;
    let s = &server;
    let (st, hair) = create_term(s, json!({"name": "long_hair", "category": "general"})).await;
    assert_eq!(st, StatusCode::CREATED, "{hair}");
    let hair_id = hair["term_id"].as_u64().unwrap();
    let (st, very) = create_term(
        s,
        json!({"name": "very_long_hair", "category": "general", "traits": ["framing"], "aliases": ["vlh"]}),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(very["aliases"], json!(["vlh"]));
    // 409：同名、近似重复；确认后新建
    let (st, e) = create_term(s, json!({"name": "long_hair", "category": "general"})).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("term_exists"))
    );
    assert_eq!(e["error"]["details"]["term_id"], hair_id);
    let (st, e) = create_term(s, json!({"name": "Long Hair", "category": "general"})).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("near_duplicate"))
    );
    assert_eq!(e["error"]["details"]["term_ids"], json!([hair_id]));
    let (st, _) = create_term(
        s,
        json!({"name": "Long Hair", "category": "general", "allow_near_duplicate": true}),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    for bad in [
        json!({"name": "a,b", "category": "general"}),
        json!({"name": "x", "category": "nope"}),
        json!({"name": "x"}),
        json!({"name": "x", "category": "general", "traits": ["framing", "framing"]}),
        json!({"name": "x", "category": "general", "extra": 1}),
    ] {
        let (st, e) = create_term(s, bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad} {e}");
    }

    // 自动补全：前缀先于包含；`_` 按字面匹配
    let (st, page) = s.get("/api/terms", "/api/terms?q=long").await;
    assert_eq!(st, StatusCode::OK);
    let names: Vec<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["Long Hair", "long_hair", "very_long_hair"]);
    let (_, page) = s.get("/api/terms", "/api/terms?q=g_h").await;
    assert_eq!(
        page["items"].as_array().unwrap().len(),
        3,
        "近似键中的 _ 按字面匹配：{page}"
    );
    let (_, page) = s.get("/api/terms", "/api/terms?q=gxh").await;
    assert!(
        page["items"].as_array().unwrap().is_empty(),
        "不是 LIKE 通配符"
    );
    let (_, page) = s.get("/api/terms", "/api/terms?q=vl").await;
    assert_eq!(page["items"][0]["matched_alias"], "vlh");
    // 浏览：按名称升序、游标分页、分类筛选
    let (_, page) = s.get("/api/terms", "/api/terms?limit=2").await;
    let cursor = page["next_cursor"].as_str().unwrap();
    let (_, page2) = s
        .get("/api/terms", &format!("/api/terms?limit=2&cursor={cursor}"))
        .await;
    assert_eq!(page2["items"].as_array().unwrap().len(), 1);
    let (_, page) = s.get("/api/terms", "/api/terms?category=character").await;
    assert!(page["items"].as_array().unwrap().is_empty());
    for bad in [
        "/api/terms?q=a&limit=51",
        "/api/terms?limit=0",
        "/api/terms?category=nope",
        "/api/terms?cursor=zz",
    ] {
        let (st, _) = s.get("/api/terms", bad).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }

    // 解析：exact / alias_of / near
    let (st, res) = s
        .post(
            "/api/terms/resolve",
            "/api/terms/resolve",
            json!({"names": [" long_hair ", "vlh", "LONG_HAIR", "unknown_x"]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let items = res["items"].as_array().unwrap();
    assert_eq!(items[0]["name"], "long_hair");
    assert_eq!(items[0]["exact"]["term_id"], hair_id);
    assert_eq!(items[0]["near"][0]["name"], "Long Hair");
    assert_eq!(items[1]["alias_of"]["name"], "very_long_hair");
    assert_eq!(items[2]["near"].as_array().unwrap().len(), 2);
    assert!(items[3]["exact"].is_null() && items[3]["near"].as_array().unwrap().is_empty());
    for bad in [json!({"names": []}), json!({"names": ["a,b"]}), json!({})] {
        let (st, e) = s
            .post("/api/terms/resolve", "/api/terms/resolve", bad)
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
    }

    // 详情与修改
    let path = format!("/api/terms/{hair_id}");
    let (st, t) = s.get("/api/terms/{term_id}", &path).await;
    assert_eq!((st, t["usage"].as_u64()), (StatusCode::OK, Some(0)));
    for missing in ["/api/terms/9999", "/api/terms/0", "/api/terms/abc"] {
        let (st, _) = s.get("/api/terms/{term_id}", missing).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{missing}");
    }
    let very_id = very["term_id"].as_u64().unwrap();
    let (st, t) = s
        .json(
            Method::PATCH,
            "/api/terms/{term_id}",
            &format!("/api/terms/{very_id}"),
            Some(json!({"implies": [hair_id], "add_aliases": ["vlhair"], "category": "general"})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(t["implies"][0]["term_id"], hair_id);
    let (st, e) = s
        .json(
            Method::PATCH,
            "/api/terms/{term_id}",
            &path,
            Some(json!({"implies": [very_id]})),
        )
        .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict")),
        "成环"
    );
    let (st, e) = s
        .json(
            Method::PATCH,
            "/api/terms/{term_id}",
            &path,
            Some(json!({"add_aliases": ["vlh"]})),
        )
        .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("term_exists"))
    );
    for bad in [
        json!({}),
        json!({"implies": [hair_id]}),
        json!({"implies": [0]}),
        json!({"add_aliases": ["x,y"]}),
        json!({"name": "renamed"}),
    ] {
        let (st, e) = s
            .json(
                Method::PATCH,
                "/api/terms/{term_id}",
                &path,
                Some(bad.clone()),
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad} {e}");
    }
    let (st, _) = s
        .json(
            Method::PATCH,
            "/api/terms/{term_id}",
            "/api/terms/9999",
            Some(json!({"category": "meta"})),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    server.stop().await;
}

#[tokio::test]
async fn baselines_revisions_and_nl() {
    let mut server = TestServer::start().await;
    let s = &server;
    let ids = seed(s, 2).await;
    let a = &ids[0];
    let path = format!("/api/assets/{a}/baseline");
    let (st, b) = s.get("/api/assets/{asset_id}/baseline", &path).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        (b["revision"].as_u64(), b["review_state"].as_str()),
        (Some(0), Some("empty"))
    );
    assert_eq!(b["reference_size"], json!({"width": 40, "height": 30}));
    assert!(b["updated_at"].is_null() && b["nl_language"].is_null());
    for missing in [MISSING_ASSET, "nothex"] {
        let (st, _) = s
            .get(
                "/api/assets/{asset_id}/baseline",
                &format!("/api/assets/{missing}/baseline"),
            )
            .await;
        assert_eq!(st, StatusCode::NOT_FOUND);
    }

    let mut c = content(&["1girl", "long_hair"]);
    c["nl"] = json!("A girl with long hair stands in the rain on a city street.");
    c["items"] = json!([{"id": "it_1", "label": "object", "text": "girl", "content": null, "bbox": [-10, -10, 10, 10], "terms": ["1girl"]}]);
    let (st, r) = commit(
        s,
        a,
        json!({"action": "verify", "expected_revision": 0, "content": c}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["changed"], true);
    assert_eq!(r["baseline"]["revision"], 1);
    assert_eq!(r["baseline"]["nl_language"], "english");
    assert_eq!(
        r["baseline"]["terms"][0]["category"], "unknown",
        "词表外名称建为 unknown"
    );
    // 409：revision_conflict（details.current_revision）
    let (st, e) = commit(s, a, json!({"action": "clear", "expected_revision": 0})).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("revision_conflict"))
    );
    assert_eq!(e["error"]["details"]["current_revision"], 1);
    // 400：校验（details.path）
    let mut bad = content(&["1girl"]);
    bad["items"] = json!([{"id": "it_1", "label": "border", "text": "", "content": null, "bbox": [-1, -1, 1, 1], "terms": []}]);
    let (st, e) = commit(
        s,
        a,
        json!({"action": "save_draft", "expected_revision": 1, "content": bad}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(e["error"]["details"]["path"], "content.items[0].bbox");
    for bad in [
        json!({"action": "verify", "expected_revision": 1}),
        json!({"action": "verify", "expected_revision": 1, "content": {"tags": ["a,b"], "nl": null, "nl_links": [], "rating": null, "items": []}}),
        json!({"action": "verify", "expected_revision": 1, "content": {"tags": [], "items": []}}),
        json!({"action": "nope", "expected_revision": 1}),
        json!({"action": "revert", "expected_revision": 1, "to_revision": 1}),
        json!({"action": "clear", "expected_revision": -1}),
        json!({"action": "verify", "expected_revision": 1, "content": content(&[]), "reject": [{"proposal_id": MISSING_ULID, "keys": []}]}),
    ] {
        let (st, e) = commit(s, a, bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad} {e}");
    }
    let (st, _) = commit(
        s,
        MISSING_ASSET,
        json!({"action": "clear", "expected_revision": 0}),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // 空操作
    let (_, r) = commit(s, a, json!({"action": "verify", "expected_revision": 1, "content": {"tags": ["1girl", " long_hair "], "nl": r["baseline"]["content"]["nl"], "nl_links": [], "rating": null, "items": r["baseline"]["content"]["items"]}})).await;
    assert_eq!(
        (r["changed"].as_bool(), r["baseline"]["revision"].as_u64()),
        (Some(false), Some(1))
    );
    let (st, r) = commit(s, a, json!({"action": "clear", "expected_revision": 1})).await;
    assert_eq!(
        (st, r["baseline"]["revision"].as_u64()),
        (StatusCode::OK, Some(2))
    );
    let (st, r) = commit(
        s,
        a,
        json!({"action": "revert", "expected_revision": 2, "to_revision": 1}),
    )
    .await;
    assert_eq!(
        (st, r["baseline"]["review_state"].as_str()),
        (StatusCode::OK, Some("verified"))
    );
    // 回收站中的资源 → 409 conflict
    let (st, _) = s
        .post(
            "/api/assets/trash",
            "/api/assets/trash",
            json!({"selection": {"kind": "ids", "ids": [&ids[1]]}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, e) = commit(
        s,
        &ids[1],
        json!({"action": "clear", "expected_revision": 0}),
    )
    .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict"))
    );
    let (st, _) = s
        .get(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{}/baseline", ids[1]),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "回收站中的资源同样可读");

    // 修订历史（倒序、游标分页）与某个修订
    let rev_path = format!("/api/assets/{a}/baseline/revisions");
    let (st, page) = s
        .get(
            "/api/assets/{asset_id}/baseline/revisions",
            &format!("{rev_path}?limit=2"),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let revs: Vec<u64> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["revision"].as_u64().unwrap())
        .collect();
    assert_eq!(revs, vec![3, 2]);
    assert_eq!(page["items"][0]["action"], "revert");
    let cursor = page["next_cursor"].as_str().unwrap();
    let (_, page) = s
        .get(
            "/api/assets/{asset_id}/baseline/revisions",
            &format!("{rev_path}?cursor={cursor}"),
        )
        .await;
    assert_eq!(page["items"][0]["revision"], 1);
    assert!(page["next_cursor"].is_null());
    for bad in ["?limit=0", "?limit=201", "?cursor=zz", "?status=x"] {
        let (st, _) = s
            .get(
                "/api/assets/{asset_id}/baseline/revisions",
                &format!("{rev_path}{bad}"),
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (st, _) = s
        .get(
            "/api/assets/{asset_id}/baseline/revisions",
            &format!("/api/assets/{MISSING_ASSET}/baseline/revisions"),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, d) = s
        .get(
            "/api/assets/{asset_id}/baseline/revisions/{revision}",
            &format!("{rev_path}/1"),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(d["content"]["tags"], json!(["1girl", "long_hair"]));
    for missing in ["/4", "/0", "/x", "/01"] {
        let (st, _) = s
            .get(
                "/api/assets/{asset_id}/baseline/revisions/{revision}",
                &format!("{rev_path}{missing}"),
            )
            .await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{missing}");
    }

    // NL 语言检测
    for (text, verdict) in [
        (
            "A girl with long silver hair in a red dress stands in the rain.",
            "english",
        ),
        ("红色的裙子", "not_english"),
        ("ok", "undetermined"),
    ] {
        let (st, r) = s
            .post(
                "/api/nl/language",
                "/api/nl/language",
                json!({"text": text}),
            )
            .await;
        assert_eq!(
            (st, r["verdict"].as_str()),
            (StatusCode::OK, Some(verdict)),
            "{text}"
        );
    }
    for bad in [
        json!({}),
        json!({"text": "x".repeat(10_001)}),
        json!({"text": 1}),
    ] {
        let (st, _) = s.post("/api/nl/language", "/api/nl/language", bad).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // 资源摘要带基准字段
    let (_, detail) = s
        .get("/api/assets/{asset_id}", &format!("/api/assets/{a}"))
        .await;
    assert_eq!(
        (
            detail["review_state"].as_str(),
            detail["revision"].as_u64(),
            detail["tag_count"].as_u64()
        ),
        (Some("verified"), Some(3), Some(2))
    );
    assert_eq!(detail["tags_preview"], json!(["1girl", "long_hair"]));
    server.stop().await;
}

#[tokio::test]
async fn proposals_and_rejects() {
    let (mut server, _models) = fake_server().await;
    let s = &server;
    let ids = seed(s, 2).await;
    let a = &ids[0];
    let (st, _) = commit(
        s,
        a,
        json!({"action": "verify", "expected_revision": 0, "content": content(&["1girl"])}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, job) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "ids", "ids": [a]}, "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL}]}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(job["result"]["proposed"], 2, "{job}");

    let path = format!("/api/assets/{a}/proposals");
    let (st, list) = s.get("/api/assets/{asset_id}/proposals", &path).await;
    assert_eq!(st, StatusCode::OK);
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let tags = items.iter().find(|p| p["kind"] == "tags").unwrap();
    let rating = items.iter().find(|p| p["kind"] == "rating").unwrap();
    assert_eq!(tags["entries"][0]["key"], "add:alice");
    assert_eq!(
        tags["entries"][0]["category"], "character",
        "标签表导入后的分类"
    );
    assert_eq!(rating["scores"]["general"], 0.8);
    let (_, all) = s
        .get(
            "/api/assets/{asset_id}/proposals",
            &format!("{path}?status=pending&status=superseded"),
        )
        .await;
    assert_eq!(all["items"].as_array().unwrap().len(), 2);
    let (st, _) = s
        .get(
            "/api/assets/{asset_id}/proposals",
            &format!("{path}?status=nope"),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s
        .get(
            "/api/assets/{asset_id}/proposals",
            &format!("/api/assets/{MISSING_ASSET}/proposals"),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 随提交接受与拒绝；被拒绝却被内容满足 → 400
    let tag_id = tags["proposal_id"].as_str().unwrap();
    let (st, e) = commit(
        s,
        a,
        json!({"action": "verify", "expected_revision": 1, "content": content(&["1girl", "solo"]),
               "reject": [{"proposal_id": tag_id, "keys": ["add:solo"]}]}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
    assert_eq!(e["error"]["details"]["path"], "reject[0].keys[0]");
    let (st, r) = commit(
        s,
        a,
        json!({"action": "verify", "expected_revision": 1, "content": content(&["1girl", "alice"]),
               "reject": [{"proposal_id": tag_id, "keys": ["add:solo"]}]}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");

    // 直接拒绝：200 / 400 / 404 / 409
    let reject_path = format!("/api/proposals/{tag_id}/reject");
    for bad in [
        json!({"keys": []}),
        json!({"keys": ["add:nope"]}),
        json!({"keys": ["a", "a"]}),
        json!({"x": 1}),
    ] {
        let (st, e) = s
            .post(
                "/api/proposals/{proposal_id}/reject",
                &reject_path,
                bad.clone(),
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad} {e}");
    }
    let (st, p) = s
        .post(
            "/api/proposals/{proposal_id}/reject",
            &reject_path,
            json!({}),
        )
        .await;
    assert_eq!(
        (st, p["status"].as_str()),
        (StatusCode::OK, Some("accepted")),
        "{p}"
    );
    let (st, e) = s
        .post(
            "/api/proposals/{proposal_id}/reject",
            &reject_path,
            json!({}),
        )
        .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict"))
    );
    for missing in [MISSING_ULID, "not-a-ulid"] {
        let (st, _) = s
            .post(
                "/api/proposals/{proposal_id}/reject",
                &format!("/api/proposals/{missing}/reject"),
                json!({}),
            )
            .await;
        assert_eq!(st, StatusCode::NOT_FOUND);
    }
    let rating_id = rating["proposal_id"].as_str().unwrap();
    let (st, p) = s
        .post(
            "/api/proposals/{proposal_id}/reject",
            &format!("/api/proposals/{rating_id}/reject"),
            json!({"keys": ["set"]}),
        )
        .await;
    assert_eq!(
        (st, p["status"].as_str()),
        (StatusCode::OK, Some("rejected"))
    );

    // 资源库：待审提议计数与筛选
    let (_, stats) = s.get("/api/library/stats", "/api/library/stats").await;
    assert_eq!(stats["with_pending_proposals"], 0);
    assert_eq!(stats["by_review_state"]["verified"], 1);
    server.stop().await;
}

#[tokio::test]
async fn annotate_models_and_settings_without_runtime() {
    let mut server = TestServer::start().await;
    let s = &server;
    let ids = seed(s, 1).await;
    // 运行库缺失：服务照常启动，/api/models 报告 runtime_missing
    let (st, models) = s.get("/api/models", "/api/models").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(models["runtime"]["status"], "unavailable");
    assert_eq!(models["runtime"]["problem"], "runtime_missing");
    assert!(models["items"].as_array().unwrap().is_empty());
    let (st, models) = s
        .post("/api/models/rescan", "/api/models/rescan", json!({}))
        .await;
    assert_eq!(
        (st, models["models_dir"].is_string()),
        (StatusCode::OK, true)
    );
    let (st, a) = s.get("/api/annotators", "/api/annotators").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        a["items"][0],
        json!({"provider": "builtin:wd14", "kinds": ["tags", "rating"], "available": false, "problem": null, "model": null})
    );
    // 模型目录中放一个没有运行库的模型：注册了，但不可用 → 409 model_unavailable
    let dir = s.data_dir.join("models/wd-test");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("model.onnx"), b"not a model").unwrap();
    std::fs::write(
        dir.join("selected_tags.csv"),
        "tag_id,name,category,count\n0,general,9,1\n1,sensitive,9,1\n2,questionable,9,1\n3,explicit,9,1\n4,1girl,0,5\n",
    )
    .unwrap();
    let (_, models) = s
        .post("/api/models/rescan", "/api/models/rescan", json!({}))
        .await;
    assert_eq!(models["items"][0]["model_id"], "wd-test", "{models}");
    assert_eq!(models["items"][0]["problem"], "runtime_missing");
    let (st, e) = s
        .post(
            "/api/models/{model_id}/test",
            "/api/models/wd-test/test",
            json!({}),
        )
        .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("model_unavailable"))
    );
    assert_eq!(e["error"]["details"]["problem"], "runtime_missing");
    let run = json!({"selection": {"kind": "ids", "ids": [&ids[0]]}, "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": "wd-test"}]});
    let (st, e) = s.post("/api/annotate", "/api/annotate", run).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("model_unavailable"))
    );
    for (path, st_expected) in [
        ("/api/models/missing/test", StatusCode::NOT_FOUND),
        ("/api/models/Bad!/test", StatusCode::NOT_FOUND),
    ] {
        let (st, _) = s.post("/api/models/{model_id}/test", path, json!({})).await;
        assert_eq!(st, st_expected, "{path}");
    }
    let (st, _) = s
        .post(
            "/api/models/{model_id}/test",
            "/api/models/wd-test/test",
            json!({"asset_id": "nothex"}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 模型文件或标签表是指向模型目录之外的符号链接：file_rejected（不是 files_missing），模型自身的问题
    // 优先于运行库缺失；测试推理 409 的 details.problem 同样是 file_rejected
    let outside = s.data_dir.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::copy(dir.join("model.onnx"), outside.join("model.onnx")).unwrap();
    std::fs::copy(
        dir.join("selected_tags.csv"),
        outside.join("selected_tags.csv"),
    )
    .unwrap();
    let models_dir = s.data_dir.join("models");
    let linked_model = models_dir.join("wd-linked-model");
    let linked_tags = models_dir.join("wd-linked-tags");
    std::fs::create_dir_all(&linked_model).unwrap();
    std::fs::create_dir_all(&linked_tags).unwrap();
    std::fs::copy(
        dir.join("selected_tags.csv"),
        linked_model.join("selected_tags.csv"),
    )
    .unwrap();
    std::fs::copy(dir.join("model.onnx"), linked_tags.join("model.onnx")).unwrap();
    if try_symlink(
        &outside.join("model.onnx"),
        &linked_model.join("model.onnx"),
    ) && try_symlink(
        &outside.join("selected_tags.csv"),
        &linked_tags.join("selected_tags.csv"),
    ) {
        let (_, models) = s
            .post("/api/models/rescan", "/api/models/rescan", json!({}))
            .await;
        let problem = |id: &str| {
            models["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["model_id"] == id)
                .map(|m| (m["status"].clone(), m["problem"].clone()))
        };
        for id in ["wd-linked-model", "wd-linked-tags"] {
            assert_eq!(
                problem(id),
                Some((json!("unavailable"), json!("file_rejected"))),
                "{id}: {models}"
            );
        }
        let (st, e) = s
            .post(
                "/api/models/{model_id}/test",
                "/api/models/wd-linked-model/test",
                json!({}),
            )
            .await;
        assert_eq!(
            (st, e["error"]["details"]["problem"].as_str()),
            (StatusCode::CONFLICT, Some("file_rejected")),
            "{e}"
        );
    }

    // 设置
    let (st, settings) = s.get("/api/settings", "/api/settings").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        settings["autofill"],
        json!({"tags": "builtin:wd14", "rating": "builtin:wd14", "nl": null, "items": null})
    );
    let (st, settings) = s
        .json(
            Method::PATCH,
            "/api/settings",
            "/api/settings",
            Some(json!({"autofill": {"tags": null}})),
        )
        .await;
    assert_eq!(
        (st, settings["autofill"]["tags"].clone()),
        (StatusCode::OK, Value::Null)
    );
    for bad in [
        json!({}),
        json!({"autofill": {}}),
        json!({"autofill": {"nl": "builtin:wd14"}}),
        json!({"autofill": {"tags": "plugin:none"}}),
        json!({"autofill": {"tags": "bad id"}}),
        json!({"other": 1}),
    ] {
        let (st, e) = s
            .json(
                Method::PATCH,
                "/api/settings",
                "/api/settings",
                Some(bad.clone()),
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad} {e}");
    }
    server.stop().await;
}

#[tokio::test]
async fn annotate_and_test_with_fake_models() {
    let (mut server, _models) = fake_server().await;
    let s = &server;
    let ids = seed(s, 3).await;
    let cookie = s.login().await;
    let mut events = s.events(Some(&cookie)).await.unwrap();

    let (st, t) = s
        .post(
            "/api/models/{model_id}/test",
            &format!("/api/models/{TEST_MODEL}/test"),
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(t["rating"]["value"], "general");
    let (st, t) = s
        .post(
            "/api/models/{model_id}/test",
            &format!("/api/models/{TEST_MODEL}/test"),
            json!({"asset_id": &ids[0]}),
        )
        .await;
    assert_eq!(
        (st, t["load_ms"].as_f64()),
        (StatusCode::OK, Some(0.0)),
        "已常驻"
    );
    let (st, _) = s
        .post(
            "/api/models/{model_id}/test",
            &format!("/api/models/{TEST_MODEL}/test"),
            json!({"asset_id": MISSING_ASSET}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, models) = s.get("/api/models", "/api/models").await;
    assert_eq!(models["items"][0]["loaded"], true);
    // 启动时模型标签表已登记为参考词库（不导入资源库词表）
    let vocabulary = models["items"][0]["reference_vocabulary_id"].clone();
    assert!(vocabulary.is_string(), "{models}");

    // 400 / 404
    let base = |runs: Value| json!({"selection": {"kind": "ids", "ids": [&ids[0]]}, "runs": runs});
    for bad in [
        base(json!([])),
        base(
            json!([{"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL}, {"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL}]),
        ),
        base(
            json!([{"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL, "general_threshold": 1.5}]),
        ),
        base(
            json!([{"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL, "kinds": ["nl"]}]),
        ),
        base(json!([{"type": "tagger", "provider": "plugin:x", "model_id": TEST_MODEL}])),
        json!({"selection": {"kind": "ids", "ids": []}, "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL}]}),
        json!({"runs": []}),
    ] {
        let (st, e) = s.post("/api/annotate", "/api/annotate", bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad} {e}");
    }
    let (st, _) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            base(json!([{"type": "tagger", "provider": "builtin:wd14", "model_id": "nope"}])),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 202：对筛选结果运行
    let (st, job) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "filter", "filter": {}}, "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL}]}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(
        (job["kind"].as_str(), job["subject"].as_str()),
        (Some("annotate"), Some(TEST_MODEL))
    );
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(
        job["result"],
        json!({"kind": "annotate", "auto_filled": 6, "proposed": 0, "unchanged": 0, "failed": 0, "new_terms": 4})
    );
    let (_, items) = s
        .get(
            "/api/jobs/{job_id}/items",
            &format!("/api/jobs/{}/items", job["job_id"].as_str().unwrap()),
        )
        .await;
    assert_eq!(items["items"][0]["asset_id"], json!(&ids[0]));
    let (_, models) = s.get("/api/models", "/api/models").await;
    assert_eq!(models["items"][0]["reference_vocabulary_id"], vocabulary);
    // 事件按契约 Event 校验：任务期间与结束时的基准、提议、词表变化
    let seen = events
        .collect_until(|seen| seen.iter().any(|e| e["type"] == "collections.changed"))
        .await;
    for t in [
        "baseline.changed",
        "proposals.changed",
        "assets.changed",
        "library.changed",
        "terms.changed",
        "settings.changed",
    ] {
        assert!(
            seen.iter().any(|e| e["type"] == t),
            "missing {t}: {seen:#?}"
        );
    }
    // 资源库
    let (_, stats) = s.get("/api/library/stats", "/api/library/stats").await;
    assert_eq!(stats["by_review_state"]["draft"], 3);
    let (_, page) = s
        .post("/api/assets/query", "/api/assets/query", json!({"filter": {"tags_include": ["alice"], "ratings": ["general"], "protected": false, "review_states": ["draft"]}}))
        .await;
    assert_eq!(page["total"], 3);
    assert_eq!(
        page["items"][0]["tags_preview"],
        json!(["alice", "1girl", "solo", "long_hair"])
    );
    // 没有资源：任务立即 done
    let (st, job) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "filter", "filter": {"status": "trashed"}}, "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL}]}),
        )
        .await;
    assert_eq!(
        (
            st,
            job["status"].as_str(),
            job["progress"]["total"].as_u64()
        ),
        (StatusCode::ACCEPTED, Some("done"), Some(0))
    );
    drop(events);
    server.stop().await;
}

/// 修改后的 M1 形状：AssetFilter 的新字段与非法值。
#[tokio::test]
async fn asset_filters_validate_new_fields() {
    let mut server = TestServer::start().await;
    let s = &server;
    seed(s, 1).await;
    for ok in [
        json!({"tags_include": ["x"], "tags_exclude": ["y"]}),
        json!({"ratings": [], "protected": true, "has_pending_proposals": false, "review_states": ["verified"]}),
    ] {
        let (st, _) = s
            .post(
                "/api/assets/query",
                "/api/assets/query",
                json!({"filter": ok}),
            )
            .await;
        assert_eq!(st, StatusCode::OK);
    }
    for bad in [
        json!({"tags_include": ["a,b"]}),
        json!({"ratings": ["safe"]}),
        json!({"protected": "yes"}),
        json!({"tags_exclude": vec!["x"; 51]}),
    ] {
        let (st, _) = s
            .post(
                "/api/assets/query",
                "/api/assets/query",
                json!({"filter": bad.clone()}),
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (st, c) = s
        .post(
            "/api/collections",
            "/api/collections",
            json!({"name": "s", "kind": "smart", "filter": {"tags_include": ["x"]}}),
        )
        .await;
    assert_eq!(
        (st, c["asset_count"].as_u64()),
        (StatusCode::CREATED, Some(0))
    );
    let _ = Duration::ZERO;
    server.stop().await;
}
