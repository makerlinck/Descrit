//! M2b 契约测试：词条（弃用与替代、镜像、浏览与补全的新参数）与等价关系的每个接口，契约声明的全部
//! 状态码都被请求到，响应体按契约 schema 校验（401 由 contract.rs 的 `every_protected_operation_requires_auth`
//! 覆盖）；以及真实 SQLite 上的场景：筛选按等价类展开（与暴力计算比对）、提供方输出的第 4 步、事件。

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use common::*;
use descrit_app::testing::{FakeModels, TEST_MODEL};
use reqwest::multipart::{Form, Part};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const MISSING_ULID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const TERMS: &str = "/api/terms";
const TERM: &str = "/api/terms/{term_id}";
const EQ: &str = "/api/equivalences";
const EQ_REMOVE: &str = "/api/equivalences/remove";
const EQ_ONE: &str = "/api/equivalences/{group_id}";
const QUIET: Duration = Duration::from_millis(300);

async fn fake_server() -> (TestServer, Arc<FakeModels>) {
    let models = Arc::new(FakeModels::default());
    let server = TestServer::start_with(Options {
        models: Some(models.clone()),
        ..Options::default()
    })
    .await;
    (server, models)
}

async fn import_csv(s: &TestServer, name: &str, body: &str) -> String {
    let form = Form::new()
        .part(
            "file",
            Part::bytes(body.as_bytes().to_vec()).file_name(format!("{name}.csv")),
        )
        .part(
            "options",
            Part::text(json!({"name": name, "format": "csv"}).to_string())
                .mime_str("application/json")
                .unwrap(),
        );
    let path = "/api/reference-vocabularies";
    let (st, v) = s
        .send(path, s.req(Method::POST, path).multipart(form))
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    v["vocabulary_id"].as_str().unwrap().to_string()
}

/// 参考词库中名称为 `name` 的参考词条 ID。
async fn reference_id(s: &TestServer, vocabulary: &str, name: &str) -> u64 {
    let (st, page) = s
        .get(
            "/api/reference-terms",
            &format!("/api/reference-terms?vocabulary_id={vocabulary}&q={name}&limit=50"),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == name)
        .unwrap_or_else(|| panic!("{name}: {page}"))["reference_term_id"]
        .as_u64()
        .unwrap()
}

async fn model_vocabulary(s: &TestServer) -> String {
    let (_, models) = s.get("/api/models", "/api/models").await;
    models["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["model_id"] == TEST_MODEL)
        .unwrap()["reference_vocabulary_id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn create(s: &TestServer, name: &str, category: &str) -> u64 {
    let (st, t) = s
        .post(
            TERMS,
            TERMS,
            json!({"name": name, "category": category, "allow_near_duplicate": true}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    t["term_id"].as_u64().unwrap()
}

async fn patch(s: &TestServer, id: u64, body: Value) -> (StatusCode, Value) {
    s.json(Method::PATCH, TERM, &format!("{TERMS}/{id}"), Some(body))
        .await
}

async fn patch_ok(s: &TestServer, id: u64, body: Value) -> Value {
    let (st, t) = patch(s, id, body.clone()).await;
    assert_eq!(st, StatusCode::OK, "{body}: {t}");
    t
}

async fn get_term(s: &TestServer, id: u64) -> Value {
    let (st, t) = s.get(TERM, &format!("{TERMS}/{id}")).await;
    assert_eq!(st, StatusCode::OK, "{t}");
    t
}

async fn list(s: &TestServer, query: &str) -> (StatusCode, Value) {
    s.get(TERMS, &format!("{TERMS}?{query}")).await
}

fn lib(id: u64) -> Value {
    json!({"kind": "library", "term_id": id})
}

fn rf(id: u64) -> Value {
    json!({"kind": "reference", "reference_term_id": id})
}

async fn equal(s: &TestServer, a: Value, b: Value) -> (StatusCode, Value) {
    s.post(EQ, EQ, json!({"a": a, "b": b})).await
}

async fn remove(s: &TestServer, member: Value) -> (StatusCode, Value) {
    s.post(EQ_REMOVE, EQ_REMOVE, json!({"member": member}))
        .await
}

fn code(e: &Value) -> &str {
    e["error"]["code"].as_str().unwrap_or("")
}

fn names(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap().to_string())
        .collect()
}

/// 资源库成员的名称（按组中的顺序）。
fn library_members(group: &Value) -> Vec<String> {
    group["members"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["kind"] == "library")
        .map(|m| m["term"]["name"].as_str().unwrap().to_string())
        .collect()
}

async fn seed(s: &TestServer, n: u8) -> Vec<String> {
    for i in 0..n {
        write(
            &s.import_root.join(format!("terms/{i:02}.png")),
            &png(40 + u32::from(i), 30, i),
        );
    }
    let job = s.import_dir(&s.import_root.join("terms")).await;
    assert_eq!(job["result"]["added"], u64::from(n), "{job}");
    let mut assets = s.assets(json!({})).await;
    assets.sort_by_key(|a| a["title"].as_str().unwrap().to_string());
    assets
        .iter()
        .map(|a| a["asset_id"].as_str().unwrap().to_string())
        .collect()
}

async fn commit(s: &TestServer, asset: &str, action: &str, tags: &[&str], rating: Option<&str>) {
    let (_, b) = s
        .get(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{asset}/baseline"),
        )
        .await;
    let (st, r) = s
        .post(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{asset}/baseline"),
            json!({"action": action, "expected_revision": b["revision"],
                   "content": {"tags": tags, "nl": null, "nl_links": [], "rating": rating, "items": []}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
}

async fn baseline(s: &TestServer, asset: &str) -> Value {
    let (st, b) = s
        .get(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{asset}/baseline"),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    b
}

/// 基准中存储的部分（修订、内容、状态、protected、时间）；`terms` 中的 TermBrief 是读取时词条的当前状态
/// （例如 deprecated），不算基准的改动。
async fn stored_baseline(s: &TestServer, asset: &str) -> Value {
    let b = baseline(s, asset).await;
    json!([
        b["revision"],
        b["content"],
        b["review_state"],
        b["protected"],
        b["updated_at"]
    ])
}

fn terms_changed(e: &[Value]) -> bool {
    e.iter().any(|e| e["type"] == "terms.changed")
}

/// 读掉已经到达的事件（直到一段时间内没有新的）。
async fn drain(events: &mut Events) {
    while events.next(QUIET).await.is_some() {}
}

/// 词条：弃用与替代、镜像、Term 的 replaced_by / implied_by / mirror_of / equivalence；浏览（sort、contains、
/// in_use、include_deprecated、游标）与补全（matched_equivalent、equivalence_group_id、默认隐藏已弃用的）；
/// listTerms / getTerm / patchTerm / resolveTerms 的每个状态码；弃用与镜像推送 terms.changed 且不改动基准。
#[tokio::test]
async fn terms_deprecation_mirror_and_browse_every_status() {
    let (mut server, _models) = fake_server().await;
    let s = &server;
    let cookie = s.login().await;
    let mut events = s.events(Some(&cookie)).await.unwrap();
    let assets = seed(s, 2).await;
    let danbooru = import_csv(s, "danbooru", "long_hair,0,100\nhair,0,50\n").await;
    events
        .collect_until(|e| {
            e.iter()
                .any(|e| e["type"] == "reference_vocabularies.changed")
        })
        .await;
    let old = create(s, "old_tag", "general").await;
    let new = create(s, "new_tag", "general").await;
    let other = create(s, "other_tag", "general").await;
    let left = create(s, "left_hand", "general").await;
    let right = create(s, "right_hand", "general").await;
    let up = create(s, "up_hand", "general").await;
    let long = create(s, "長髪", "general").await;
    let very = create(s, "very_long_hair", "general").await;
    let (st, _) = patch(s, very, json!({"add_aliases": ["vlh_alias"]})).await;
    assert_eq!(st, StatusCode::OK);
    commit(
        s,
        &assets[0],
        "verify",
        &["old_tag", "長髪", "left_hand"],
        None,
    )
    .await;
    commit(s, &assets[1], "save_draft", &["長髪"], None).await;
    let before = (
        stored_baseline(s, &assets[0]).await,
        stored_baseline(s, &assets[1]).await,
    );
    drain(&mut events).await;

    // 弃用并替代：200，Term.replaced_by；推送 terms.changed
    let t = patch_ok(s, old, json!({"deprecated": true, "replaced_by": new})).await;
    assert_eq!(t["deprecated"], true);
    assert_eq!(t["replaced_by"]["term_id"], new);
    assert_eq!(t["replaced_by"]["deprecated"], false);
    events.collect_until(terms_changed).await;
    // 400
    for bad in [
        json!({"replaced_by": new}),
        json!({"deprecated": true, "replaced_by": other}),
        json!({"deprecated": false, "replaced_by": new}),
        json!({"deprecated": true, "replaced_by": 999_999}),
        json!({"deprecated": true, "replaced_by": 0}),
        json!({"deprecated": "yes"}),
        json!({"mirror_of": up}),
        json!({"mirror_of": 999_999}),
        json!({"mirror_of": 0}),
    ] {
        let target = if bad.get("mirror_of") == Some(&json!(up)) {
            up // 自身
        } else if bad.get("replaced_by") == Some(&json!(other)) {
            other // 替代为自身
        } else {
            up
        };
        let (st, e) = patch(s, target, bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
        assert_eq!(code(&e), "invalid_request");
    }
    patch_ok(s, other, json!({"deprecated": true})).await;
    let (st, e) = patch(s, up, json!({"deprecated": true, "replaced_by": other})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "替代词条已弃用：{e}");
    assert_eq!(e["error"]["details"]["path"], "replaced_by");
    // 409：仍是别的词条的替代时不能弃用
    let (st, e) = patch(s, new, json!({"deprecated": true})).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"), "{e}");
    // 404
    let (st, _) = s
        .json(
            Method::PATCH,
            TERM,
            "/api/terms/999999",
            Some(json!({"deprecated": true})),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 镜像：对称；任一方已有其它镜像时 409；null 清除双方
    drain(&mut events).await;
    let t = patch_ok(s, left, json!({"mirror_of": right})).await;
    assert_eq!(t["mirror_of"]["term_id"], right);
    assert_eq!(get_term(s, right).await["mirror_of"]["term_id"], left);
    events.collect_until(terms_changed).await;
    let (st, e) = patch(s, up, json!({"mirror_of": left})).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));
    let (st, e) = patch(s, left, json!({"mirror_of": up})).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));
    patch_ok(s, right, json!({"mirror_of": null})).await;
    assert_eq!(get_term(s, left).await["mirror_of"], Value::Null);
    patch_ok(s, left, json!({"mirror_of": right})).await;

    // 蕴含按等价类成环（409）；implied_by
    let (st, g) = equal(
        s,
        lib(long),
        rf(reference_id(s, &danbooru, "long_hair").await),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{g}");
    let group_id = g["group_id"].as_str().unwrap().to_string();
    let hair = create(s, "髪", "general").await;
    patch_ok(s, very, json!({"implies": [long]})).await;
    patch_ok(s, long, json!({"implies": [hair]})).await;
    let (st, _) = equal(s, lib(hair), lib(very)).await;
    assert_eq!(st, StatusCode::CONFLICT, "按等价类成环");
    let long2 = create(s, "長い髪", "general").await;
    let (st, _) = equal(s, lib(long2), lib(long)).await;
    assert_eq!(st, StatusCode::OK);
    let (st, e) = patch(s, hair, json!({"implies": [long2]})).await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::CONFLICT, "conflict"),
        "髪 → 長い髪 ≡ 長髪 → 髪：{e}"
    );
    let (st, e) = patch(s, long, json!({"implies": [hair, long2]})).await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::CONFLICT, "conflict"),
        "蕴含与自己等价的词条"
    );
    // 互为镜像的词条不能等价；等价的词条不能互为镜像
    let (st, _) = patch(s, long2, json!({"mirror_of": long})).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let t = get_term(s, long).await;
    assert_eq!(t["implied_by"][0]["term_id"], very);
    assert_eq!(t["implies"][0]["term_id"], hair);
    assert_eq!(t["equivalence"]["group_id"], group_id);
    assert_eq!(library_members(&t["equivalence"]), ["長い髪", "長髪"]);

    // 浏览：默认不返回已弃用的；include_deprecated；sort=usage；in_use；contains（经别名命中给出 matched_alias）
    let (st, page) = list(s, "limit=500").await;
    assert_eq!(st, StatusCode::OK);
    let all = names(&page);
    assert!(!all.contains(&"old_tag".to_string()) && !all.contains(&"other_tag".to_string()));
    let (_, page) = list(s, "limit=500&include_deprecated=true").await;
    assert!(names(&page).contains(&"old_tag".to_string()));
    let (_, page) = list(s, "sort=usage&limit=2").await;
    assert_eq!(names(&page), ["長髪", "left_hand"], "usage 降序、名称升序");
    let cursor = page["next_cursor"].as_str().unwrap().to_string();
    let (st, page2) = list(s, &format!("sort=usage&limit=2&cursor={cursor}")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(page2["items"][0]["usage"], 0);
    let (st, e) = list(s, &format!("sort=name&cursor={cursor}")).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "游标与 sort 不一致：{e}");
    let (_, page) = list(s, "in_use=true&include_deprecated=true").await;
    assert_eq!(names(&page), ["left_hand", "old_tag", "長髪"]);
    let (_, page) = list(s, "contains=VLH").await;
    assert_eq!(names(&page), ["very_long_hair"]);
    assert_eq!(page["items"][0]["matched_alias"], "vlh_alias");
    let (_, page) = list(s, "contains=hand&limit=500").await;
    assert_eq!(names(&page), ["left_hand", "right_hand", "up_hand"]);
    assert_eq!(page["items"][0]["matched_alias"], Value::Null);
    // equivalence_group_id：组中的词条非 null、其它为 null
    let (_, page) = list(s, "contains=髪").await;
    for item in page["items"].as_array().unwrap() {
        let grouped = item["name"] == "長髪" || item["name"] == "長い髪";
        assert_eq!(item["equivalence_group_id"].is_string(), grouped, "{item}");
    }
    for bad in [
        "q=a&contains=a",
        "sort=bogus",
        "in_use=maybe",
        "include_deprecated=1",
        "contains=",
    ] {
        let (st, e) = list(s, bad).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
    }
    // 补全：通过等价的参考词条命中（matched_equivalent），默认不返回已弃用的，in_use
    let (st, page) = list(s, "q=long").await;
    assert_eq!(st, StatusCode::OK);
    let item = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == "長髪")
        .unwrap()
        .clone();
    assert_eq!(item["matched_equivalent"], "long_hair");
    assert_eq!(item["equivalence_group_id"], group_id);
    assert_eq!(
        names(&page),
        ["長髪", "長い髪", "very_long_hair"],
        "同组的资源库词条都与参考词条 long_hair 等价；前缀组按 usage"
    );
    let (_, page) = list(s, "q=old").await;
    assert!(names(&page).is_empty(), "已弃用的不出现在补全中");
    let (_, page) = list(s, "q=old&include_deprecated=true").await;
    assert_eq!(names(&page), ["old_tag"]);
    assert_eq!(page["items"][0]["deprecated"], true);
    assert_eq!(page["items"][0]["equivalence_group_id"], Value::Null);
    let (_, page) = list(s, "q=hand&in_use=true").await;
    assert_eq!(names(&page), ["left_hand"]);
    // 解析照常报告已弃用的词条
    let (st, r) = s
        .post(
            "/api/terms/resolve",
            "/api/terms/resolve",
            json!({"names": ["old_tag", "long_hair"]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r["items"][0]["exact"]["deprecated"], true);
    assert_eq!(
        r["items"][1]["equivalent_of"]["name"], "長い髪",
        "同组有多个资源库词条时取名称最小的（都不是已弃用的）"
    );

    // 弃用、镜像与等价都不改动基准
    assert_eq!(
        (
            stored_baseline(s, &assets[0]).await,
            stored_baseline(s, &assets[1]).await
        ),
        before
    );
    // 取消弃用清除替代
    drain(&mut events).await;
    let t = patch_ok(s, old, json!({"deprecated": false})).await;
    assert_eq!(
        (t["deprecated"].clone(), t["replaced_by"].clone()),
        (json!(false), Value::Null)
    );
    events.collect_until(terms_changed).await;
    drop(events);
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 等价接口的每个状态码：记录（新组、加入、合并、已在同一组）、400、404、409（同一参考词库两个成员时
/// details.reference_vocabulary_id、实体、镜像、按等价类成环）；移除（组仍在、解散为 null）、400、404、409；
/// 读取组（200、404）。成员顺序：资源库成员按名称在前，参考成员按 priority 在后。记录与移除推送
/// terms.changed（已在同一组时不推送）；不改动任何基准与修订。
#[tokio::test]
async fn equivalences_every_status() {
    let (mut server, _models) = fake_server().await;
    let assets = seed(&server, 1).await;
    let model = model_vocabulary(&server).await;
    let danbooru = import_csv(&server, "danbooru", "1girl,0\nsolo,0\n").await;
    let a = create(&server, "girl_a", "general").await;
    let b = create(&server, "girl_b", "general").await;
    let c = create(&server, "girl_c", "general").await;
    let e1 = create(&server, "alice_one", "character").await;
    let e2 = create(&server, "alice_two", "character").await;
    commit(&server, &assets[0], "verify", &["girl_b", "girl_a"], None).await;
    // 实体工作包之前没有接口：服务停止期间直接写入两个实体与身份词条
    server
        .restart_with(|dir| {
            let db = rusqlite::Connection::open(dir.join("descrit.sqlite")).unwrap();
            db.execute_batch(&format!(
                "INSERT INTO entities VALUES ('01JE0000000000000000000001', 'character', 'alice', NULL,
                   '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
                 INSERT INTO entities VALUES ('01JE0000000000000000000002', 'character', 'alice2', NULL,
                   '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
                 UPDATE terms SET entity_id = '01JE0000000000000000000001' WHERE term_id = {e1};
                 UPDATE terms SET entity_id = '01JE0000000000000000000002' WHERE term_id = {e2};"
            ))
            .unwrap();
        })
        .await;
    let s = &server;
    let cookie = s.login().await;
    let mut events = s.events(Some(&cookie)).await.unwrap();
    let before = stored_baseline(s, &assets[0]).await;
    let (_, revisions_before) = s
        .get(
            "/api/assets/{asset_id}/baseline/revisions",
            &format!("/api/assets/{}/baseline/revisions", assets[0]),
        )
        .await;
    let model_girl = reference_id(s, &model, "1girl").await;
    let dan_girl = reference_id(s, &danbooru, "1girl").await;
    let dan_solo = reference_id(s, &danbooru, "solo").await;

    // 200：新组（参考成员在后，按 priority：模型的参考词库最先登记）
    let (st, g) = equal(s, rf(dan_girl), lib(b)).await;
    assert_eq!(st, StatusCode::OK, "{g}");
    let gid = g["group_id"].as_str().unwrap().to_string();
    events.collect_until(terms_changed).await;
    let (st, g) = equal(s, lib(a), rf(model_girl)).await;
    assert_eq!(st, StatusCode::OK);
    let (st, g2) = equal(s, lib(c), lib(a)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(g2["group_id"], g["group_id"]);
    // 合并两个组：传递
    let (st, merged) = equal(s, lib(c), rf(dan_girl)).await;
    assert_eq!(st, StatusCode::OK, "{merged}");
    assert_eq!(library_members(&merged), ["girl_a", "girl_b", "girl_c"]);
    let refs: Vec<&Value> = merged["members"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["kind"] == "reference")
        .map(|m| &m["reference_term"]["vocabulary_id"])
        .collect();
    assert_eq!(
        refs,
        [&json!(model), &json!(danbooru)],
        "参考成员按 priority"
    );
    let merged_id = merged["group_id"].as_str().unwrap().to_string();
    events.collect_until(terms_changed).await;
    drain(&mut events).await;
    // 已在同一组：200，不变，不推送
    let (st, same) = equal(s, lib(b), lib(c)).await;
    assert_eq!((st, &same), (StatusCode::OK, &merged));
    events.assert_quiet(QUIET).await;
    // 被合并掉的组不存在了（其中之一）
    let gone = if merged_id == gid {
        g["group_id"].as_str().unwrap().to_string()
    } else {
        gid.clone()
    };
    let (st, _) = s.get(EQ_ONE, &format!("{EQ}/{gone}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, one) = s.get(EQ_ONE, &format!("{EQ}/{merged_id}")).await;
    assert_eq!((st, &one), (StatusCode::OK, &merged));
    let (st, _) = s.get(EQ_ONE, &format!("{EQ}/{MISSING_ULID}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = s.get(EQ_ONE, &format!("{EQ}/not-a-ulid")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 400
    for bad in [
        json!({"a": lib(a), "b": lib(a)}),
        json!({"a": lib(a)}),
        json!({"a": lib(a), "b": {"kind": "entity", "term_id": b}}),
        json!({"a": lib(a), "b": {"kind": "library", "term_id": b, "x": 1}}),
        json!({"a": lib(0), "b": lib(b)}),
        json!({"a": lib(a), "b": lib(b), "extra": true}),
    ] {
        let (st, e) = s.post(EQ, EQ, bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
    }
    // 404
    for (x, y) in [(lib(999_999), lib(a)), (lib(a), rf(999_999))] {
        let (st, e) = equal(s, x, y).await;
        assert_eq!((st, code(&e)), (StatusCode::NOT_FOUND, "not_found"));
    }
    // 409：同一参考词库两个成员（details.reference_vocabulary_id）
    let solo = create(s, "alone", "general").await;
    let (st, _) = equal(s, lib(solo), rf(dan_solo)).await;
    assert_eq!(st, StatusCode::OK);
    let (st, e) = equal(s, lib(solo), lib(a)).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"), "{e}");
    assert_eq!(e["error"]["details"]["reference_vocabulary_id"], danbooru);
    // 409：不同的实体（details.entity_id 为另一方的实体，即 b 关联的实体）
    let (st, e) = equal(s, lib(e1), lib(e2)).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"), "{e}");
    assert_eq!(
        e["error"]["details"]["entity_id"],
        "01JE0000000000000000000002"
    );
    let (st, e) = equal(s, lib(e2), lib(e1)).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"), "{e}");
    assert_eq!(
        e["error"]["details"]["entity_id"],
        "01JE0000000000000000000001"
    );
    let (st, _) = equal(s, lib(e1), lib(a)).await;
    assert_eq!(st, StatusCode::OK, "有实体与没有实体的可以等价");
    // 409：互为镜像
    let l = create(s, "left_x", "general").await;
    let r = create(s, "right_x", "general").await;
    patch_ok(s, l, json!({"mirror_of": r})).await;
    let (st, e) = equal(s, lib(l), lib(r)).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));
    // 409：按等价类的蕴含成环（跨类：x → girl_b（类 G），G ≡ y 且 y → x）
    let x = create(s, "x_term", "general").await;
    let y = create(s, "y_term", "general").await;
    patch_ok(s, x, json!({"implies": [b]})).await;
    patch_ok(s, y, json!({"implies": [x]})).await;
    let (st, e) = equal(s, lib(y), lib(c)).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"), "{e}");

    // 移除：组仍在（200 group）、不在组中（409）、不存在（404）、400、解散（group 为 null）
    drain(&mut events).await;
    let (st, r1) = remove(s, lib(c)).await;
    assert_eq!(st, StatusCode::OK, "{r1}");
    assert_eq!(r1["group"]["group_id"], merged_id);
    assert!(!library_members(&r1["group"]).contains(&"girl_c".to_string()));
    events.collect_until(terms_changed).await;
    let (st, e) = remove(s, lib(c)).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));
    let (st, e) = remove(s, rf(999_999)).await;
    assert_eq!((st, code(&e)), (StatusCode::NOT_FOUND, "not_found"));
    for bad in [json!({}), json!({"member": {"kind": "library"}})] {
        let (st, _) = s.post(EQ_REMOVE, EQ_REMOVE, bad).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, r2) = remove(s, lib(solo)).await;
    assert_eq!(
        (st, r2),
        (StatusCode::OK, json!({"group": null})),
        "只剩一个成员时解散"
    );
    assert_eq!(get_term(s, solo).await["equivalence"], Value::Null);

    // 不改动任何基准与修订
    assert_eq!(stored_baseline(s, &assets[0]).await, before);
    let (_, revisions_after) = s
        .get(
            "/api/assets/{asset_id}/baseline/revisions",
            &format!("/api/assets/{}/baseline/revisions", assets[0]),
        )
        .await;
    assert_eq!(revisions_after, revisions_before);
    drop(events);
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 提供方输出的第 4 步在真实 SQLite 上（FakeModels）：解析结果已弃用且有替代时换成替代，没有替代时
/// 保持原样；该模型参考词库中等价的资源库词条不是已弃用的优先。人工提交保留已弃用的词条；弃用不改动已有基准。
#[tokio::test]
async fn provider_output_replaces_deprecated_terms_on_sqlite() {
    let (mut server, _models) = fake_server().await;
    let s = &server;
    let assets = seed(s, 3).await;
    let model = model_vocabulary(s).await;
    let solo = create(s, "solo", "general").await;
    let alone = create(s, "alone", "general").await;
    let long = create(s, "long_hair", "general").await;
    let a_girl = create(s, "a_girl", "general").await;
    let one_girl = create(s, "one_girl", "general").await;
    commit(s, &assets[2], "verify", &["solo", "long_hair"], None).await;
    let kept = stored_baseline(s, &assets[2]).await;
    let (st, _) = equal(s, lib(a_girl), rf(reference_id(s, &model, "1girl").await)).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = equal(s, lib(one_girl), lib(a_girl)).await;
    assert_eq!(st, StatusCode::OK);
    patch_ok(s, a_girl, json!({"deprecated": true})).await;
    patch_ok(s, solo, json!({"deprecated": true, "replaced_by": alone})).await;
    patch_ok(s, long, json!({"deprecated": true})).await;
    assert_eq!(
        stored_baseline(s, &assets[2]).await,
        kept,
        "弃用不改动已有基准"
    );

    let (st, job) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "ids", "ids": [&assets[0]]},
                   "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL, "general_threshold": 0.5}]}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(job["status"], "done", "{job}");
    let b = baseline(s, &assets[0]).await;
    assert_eq!(
        b["content"]["tags"],
        json!(["alice", "one_girl", "alone", "long_hair"]),
        "solo → alone（替代）、long_hair 保持（没有替代）、1girl → one_girl（不是已弃用的等价词条）"
    );
    assert_eq!(b["revision"], 1);
    // 人工提交保留已弃用的词条
    commit(s, &assets[1], "verify", &["solo", "1girl"], None).await;
    assert_eq!(
        baseline(s, &assets[1]).await["content"]["tags"],
        json!(["solo", "one_girl"])
    );
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 参考词条 `1girl` 对应的资源库词条：解析接口的 equivalent_of、建议与浏览的 library_term。
async fn representative(s: &TestServer, model: &str) -> [Value; 3] {
    let (st, r) = s
        .post(
            "/api/terms/resolve",
            "/api/terms/resolve",
            json!({"names": ["1girl"]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let path = "/api/reference-terms";
    let mut out = vec![r["items"][0]["equivalent_of"]["name"].clone()];
    for query in ["q=1girl", "limit=500"] {
        let (st, page) = s
            .get(path, &format!("{path}?vocabulary_id={model}&{query}"))
            .await;
        assert_eq!(st, StatusCode::OK, "{page}");
        out.push(
            page["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["name"] == "1girl")
                .unwrap_or_else(|| panic!("{query}: {page}"))["library_term"]["name"]
                .clone(),
        );
    }
    out.try_into().unwrap()
}

/// 等价组的代表资源库词条（契约 addEquivalence）：未弃用的中名称最小的；资源库成员全部弃用时取名称最小的。
/// 真实 SQLite 上的三条路径：解析接口的 `equivalent_of`（查询）、参考词条建议与浏览的 `library_term`（查询）、
/// 名称解析第 3 步（人工提交与提供方输出，app 经 SQLite 端口）。
#[tokio::test]
async fn equivalence_representative_when_all_are_deprecated_on_sqlite() {
    let (mut server, _models) = fake_server().await;
    let s = &server;
    let assets = seed(s, 3).await;
    let model = model_vocabulary(s).await;
    // b_girl 先加入组，a_girl 名称更小
    let b_girl = create(s, "b_girl", "general").await;
    let a_girl = create(s, "a_girl", "general").await;
    let (st, _) = equal(s, lib(b_girl), rf(reference_id(s, &model, "1girl").await)).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = equal(s, lib(a_girl), lib(b_girl)).await;
    assert_eq!(st, StatusCode::OK);

    assert_eq!(
        representative(s, &model).await,
        ["a_girl", "a_girl", "a_girl"].map(Value::from)
    );
    patch_ok(s, a_girl, json!({"deprecated": true})).await;
    assert_eq!(
        representative(s, &model).await,
        ["b_girl", "b_girl", "b_girl"].map(Value::from),
        "未弃用的优先"
    );
    patch_ok(s, b_girl, json!({"deprecated": true})).await;
    assert_eq!(
        representative(s, &model).await,
        ["a_girl", "a_girl", "a_girl"].map(Value::from),
        "全部弃用：名称最小的"
    );
    commit(s, &assets[0], "verify", &["1girl"], None).await;
    assert_eq!(
        baseline(s, &assets[0]).await["content"]["tags"],
        json!(["a_girl"]),
        "人工提交的第 3 步"
    );
    let (st, job) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "ids", "ids": [&assets[1]]},
                   "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL, "general_threshold": 0.5}]}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(job["status"], "done", "{job}");
    let tags = baseline(s, &assets[1]).await["content"]["tags"].clone();
    assert!(
        tags.as_array().unwrap().contains(&json!("a_girl"))
            && !tags.as_array().unwrap().contains(&json!("b_girl")),
        "提供方输出的第 3 步：{tags}"
    );
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 筛选按等价类展开（真实 SQLite，经 HTTP）：同组的全部资源库词条、蕴含它们的词条，蕴含在等价类之间计算
/// （含跨类）；回收站；与审核状态、分级、另一个词条组合；每个筛选逐页（limit 2）取完，total 与集合都等于
/// 暴力计算。记录与移除等价不改动基准，筛选结果随之变化。
#[tokio::test]
async fn filters_expand_by_equivalence_class_on_sqlite() {
    let mut server = TestServer::start().await;
    let s = &server;
    let assets = seed(s, 12).await;
    // 词条：A 类 {a1, a2}，B 类 {b1, b2, b3}；x → a2（蕴含进 A 类），b3 → a1（B 类蕴含 A 类），y → b1
    let contents: [(&[&str], &str, Option<&str>); 12] = [
        (&["a1"], "verify", Some("general")),
        (&["a2", "z"], "verify", Some("sensitive")),
        (&["x"], "save_draft", Some("general")),
        (&["b1"], "verify", None),
        (&["b2", "z"], "save_draft", Some("general")),
        (&["b3"], "verify", Some("explicit")),
        (&["y"], "verify", Some("general")),
        (&["z"], "save_draft", Some("general")),
        (&["a1", "b2"], "verify", Some("sensitive")),
        (&[], "verify", None),
        (&["a1", "z"], "verify", Some("general")), // 进回收站
        (&["y", "b1"], "save_draft", None),        // 进回收站
    ];
    for (asset, (tags, action, rating)) in assets.iter().zip(&contents) {
        if !tags.is_empty() {
            commit(s, asset, action, tags, *rating).await;
        }
    }
    let id = |name: &str| {
        let s = &server;
        let name = name.to_string();
        async move {
            let (_, r) = s
                .post(
                    "/api/terms/resolve",
                    "/api/terms/resolve",
                    json!({"names": [name]}),
                )
                .await;
            r["items"][0]["exact"]["term_id"].as_u64().unwrap()
        }
    };
    let ids: BTreeMap<&str, u64> = {
        let mut m = BTreeMap::new();
        for n in ["a1", "a2", "b1", "b2", "b3", "x", "y", "z"] {
            m.insert(n, id(n).await);
        }
        m
    };
    let snapshot = {
        let mut v = Vec::new();
        for a in &assets {
            v.push(stored_baseline(s, a).await);
        }
        v
    };
    let (st, _) = equal(s, lib(ids["a1"]), lib(ids["a2"])).await;
    assert_eq!(st, StatusCode::OK);
    for (p, q) in [("b1", "b2"), ("b2", "b3")] {
        let (st, _) = equal(s, lib(ids[p]), lib(ids[q])).await;
        assert_eq!(st, StatusCode::OK);
    }
    patch_ok(s, ids["x"], json!({"implies": [ids["a2"]]})).await;
    patch_ok(s, ids["b3"], json!({"implies": [ids["a1"]]})).await;
    patch_ok(s, ids["y"], json!({"implies": [ids["b1"]]})).await;
    let mut now = Vec::new();
    for a in &assets {
        now.push(stored_baseline(s, a).await);
    }
    assert_eq!(now, snapshot, "等价与蕴含不改动基准");
    let (st, _) = s
        .post(
            "/api/assets/trash",
            "/api/assets/trash",
            json!({"selection": {"kind": "ids", "ids": [&assets[10], &assets[11]]}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // 暴力计算
    let groups: Vec<BTreeSet<&str>> = vec![
        ["a1", "a2"].into_iter().collect(),
        ["b1", "b2", "b3"].into_iter().collect(),
    ];
    let implications = [("x", "a2"), ("b3", "a1"), ("y", "b1")];
    let class_of = |t: &str| -> BTreeSet<String> {
        groups
            .iter()
            .find(|g| g.contains(t))
            .map(|g| g.iter().map(|s| s.to_string()).collect())
            .unwrap_or_else(|| [t.to_string()].into_iter().collect())
    };
    let expand = |t: &str| -> BTreeSet<String> {
        let mut seen: BTreeSet<String> = class_of(t);
        let mut stack: Vec<String> = seen.iter().cloned().collect();
        while let Some(cur) = stack.pop() {
            for (from, to) in implications {
                if to == cur {
                    for m in class_of(from) {
                        if seen.insert(m.clone()) {
                            stack.push(m);
                        }
                    }
                }
            }
        }
        seen
    };
    assert_eq!(
        expand("a1"),
        ["a1", "a2", "b1", "b2", "b3", "x", "y"]
            .into_iter()
            .map(String::from)
            .collect::<BTreeSet<_>>(),
        "跨类：B 类蕴含 A 类，y 蕴含 B 类"
    );
    let state = |i: usize| {
        if contents[i].1 == "verify" {
            "verified"
        } else {
            "draft"
        }
    };
    let filters: Vec<Value> = vec![
        json!({"tags_include": ["a1"]}),
        json!({"tags_include": ["a2"]}),
        json!({"tags_include": ["b2"]}),
        json!({"tags_include": ["x"]}),
        json!({"tags_include": ["a1", "z"]}),
        json!({"tags_include": ["b1", "a2"]}),
        json!({"tags_include": ["a1"], "review_states": ["draft"]}),
        json!({"tags_include": ["a1"], "ratings": ["general"]}),
        json!({"tags_include": ["b1"], "tags_exclude": ["a2"]}),
        json!({"tags_exclude": ["b1"]}),
        json!({"tags_exclude": ["a1"], "review_states": ["verified"]}),
        json!({"tags_include": ["a1"], "status": "trashed"}),
        json!({"tags_exclude": ["z"], "status": "trashed"}),
        json!({"tags_include": ["a1"], "min_width": 45}),
    ];
    for filter in &filters {
        let trashed = filter["status"] == "trashed";
        let include: Vec<BTreeSet<String>> = filter["tags_include"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|n| expand(n.as_str().unwrap()))
            .collect();
        let exclude: BTreeSet<String> = filter["tags_exclude"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|n| expand(n.as_str().unwrap()))
            .collect();
        let expected: BTreeSet<String> = (0..12)
            .filter(|i| {
                let tags: BTreeSet<String> = contents[*i].0.iter().map(|s| s.to_string()).collect();
                (*i >= 10) == trashed
                    && include.iter().all(|e| !e.is_disjoint(&tags))
                    && exclude.is_disjoint(&tags)
                    && filter["review_states"]
                        .as_array()
                        .is_none_or(|v| !tags.is_empty() && v.contains(&json!(state(*i))))
                    && filter["ratings"]
                        .as_array()
                        .is_none_or(|v| contents[*i].2.is_some_and(|r| v.contains(&json!(r))))
                    && filter["min_width"]
                        .as_u64()
                        .is_none_or(|m| 40 + *i as u64 >= m)
            })
            .map(|i| assets[i].clone())
            .collect();
        let mut got = Vec::new();
        let mut cursor = Value::Null;
        loop {
            let (st, page) = s
                .post(
                    "/api/assets/query",
                    "/api/assets/query",
                    json!({"filter": filter, "limit": 2, "cursor": cursor}),
                )
                .await;
            assert_eq!(st, StatusCode::OK, "{page}");
            assert_eq!(page["total"], expected.len(), "{filter}");
            got.extend(
                page["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|a| a["asset_id"].as_str().unwrap().to_string()),
            );
            cursor = page["next_cursor"].clone();
            if cursor.is_null() {
                break;
            }
        }
        assert_eq!(got.len(), expected.len(), "{filter}");
        assert_eq!(
            got.into_iter().collect::<BTreeSet<_>>(),
            expected,
            "{filter}"
        );
    }
    // 移除等价后不再展开
    let (st, _) = remove(s, lib(ids["a2"])).await;
    assert_eq!(st, StatusCode::OK);
    let (_, page) = s
        .post(
            "/api/assets/query",
            "/api/assets/query",
            json!({"filter": {"tags_include": ["a2"]}}),
        )
        .await;
    let got: BTreeSet<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["asset_id"].as_str().unwrap())
        .collect();
    let expected: BTreeSet<&str> = [1, 2].iter().map(|i| assets[*i].as_str()).collect();
    assert_eq!(got, expected, "a2 与蕴含它的 x");
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}
