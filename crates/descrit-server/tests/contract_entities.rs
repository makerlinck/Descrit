//! M2b 契约测试（WP-B）：实体的每个接口，契约声明的全部状态码都被请求到，响应体按契约 schema 校验（401 由
//! contract.rs 的 `every_protected_operation_requires_auth` 覆盖）；以及真实 SQLite 上的 B5：kind 与分类的对应、
//! 已关联到其它实体、改已关联词条的分类、固有属性不得含身份词条、删除后词条与基准不变、asset_count、
//! Term.entity 与 TermMatch.entity、等价与实体的双向检查、事件。

mod common;

use std::time::Duration;

use common::*;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const ENTITIES: &str = "/api/entities";
const ENTITY: &str = "/api/entities/{entity_id}";
const MISSING_ULID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const QUIET: Duration = Duration::from_millis(300);

async fn seed(s: &TestServer, n: u8) -> Vec<String> {
    for i in 0..n {
        write(
            &s.import_root.join(format!("entities/{i:02}.png")),
            &png(40 + u32::from(i), 30, i),
        );
    }
    let job = s.import_dir(&s.import_root.join("entities")).await;
    assert_eq!(job["result"]["added"], u64::from(n), "{job}");
    let mut assets = s.assets(json!({})).await;
    assets.sort_by_key(|a| a["title"].as_str().unwrap().to_string());
    assets
        .iter()
        .map(|a| a["asset_id"].as_str().unwrap().to_string())
        .collect()
}

async fn term(s: &TestServer, name: &str, category: &str) -> u64 {
    let (st, t) = s
        .post(
            "/api/terms",
            "/api/terms",
            json!({"name": name, "category": category, "allow_near_duplicate": true}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    t["term_id"].as_u64().unwrap()
}

async fn get_term(s: &TestServer, id: u64) -> Value {
    let (st, t) = s
        .get("/api/terms/{term_id}", &format!("/api/terms/{id}"))
        .await;
    assert_eq!(st, StatusCode::OK);
    t
}

async fn commit(s: &TestServer, asset: &str, tags: &[&str]) {
    let path = format!("/api/assets/{asset}/baseline");
    let (_, b) = s.get("/api/assets/{asset_id}/baseline", &path).await;
    let (st, r) = s
        .post(
            "/api/assets/{asset_id}/baseline",
            &path,
            json!({"action": "verify", "expected_revision": b["revision"],
                   "content": {"tags": tags, "nl": null, "rating": null, "items": []}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
}

async fn create(s: &TestServer, body: Value) -> (StatusCode, Value) {
    s.post(ENTITIES, ENTITIES, body).await
}

async fn patch(s: &TestServer, id: &str, body: Value) -> (StatusCode, Value) {
    s.json(
        Method::PATCH,
        ENTITY,
        &format!("{ENTITIES}/{id}"),
        Some(body),
    )
    .await
}

async fn get(s: &TestServer, id: &str) -> (StatusCode, Value) {
    s.get(ENTITY, &format!("{ENTITIES}/{id}")).await
}

fn names(list: &Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect()
}

fn entity_changed(e: &[Value]) -> bool {
    e.iter().any(|e| e["type"] == "entities.changed")
        && e.iter().any(|e| e["type"] == "terms.changed")
}

/// 实体接口的每个状态码，以及 B5 的各条规则（真实 SQLite）。
#[tokio::test]
async fn entities_every_status() {
    let mut server = TestServer::start().await;
    let s = &server;
    let assets = seed(s, 3).await;
    let alice = term(s, "alice", "character").await;
    let alice_alt = term(s, "alice_(alt)", "character").await;
    let bob = term(s, "bob", "character").await;
    let wonder = term(s, "wonderland", "copyright").await;
    let hat = term(s, "hat", "general").await;
    let dress = term(s, "blue_dress", "general").await;
    let old = term(s, "old_hat", "general").await;
    let (st, _) = s
        .json(
            Method::PATCH,
            "/api/terms/{term_id}",
            &format!("/api/terms/{old}"),
            Some(json!({"deprecated": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    commit(s, &assets[0], &["alice", "hat"]).await;
    commit(s, &assets[1], &["alice", "alice_(alt)"]).await;
    commit(s, &assets[2], &["alice_(alt)"]).await;
    let cookie = s.login().await;
    let mut ev = s.events(Some(&cookie)).await.unwrap();
    while ev.next(QUIET).await.is_some() {}

    // createEntity 201：名称去掉首尾空白；固有属性任意分类、可以已弃用、可以是别的实体的身份词条
    let (st, e) = create(
        s,
        json!({"kind": "character", "name": "  Alice ", "note": "the girl",
               "terms": [alice, alice_alt], "intrinsics": [hat, old, dress]}),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{e}");
    let id = e["entity_id"].as_str().unwrap().to_string();
    assert_eq!(e["name"], "Alice");
    assert_eq!(names(&e["terms"]), ["alice", "alice_(alt)"]);
    assert_eq!(
        names(&e["intrinsics"]),
        ["blue_dress", "hat", "old_hat"],
        "按名称"
    );
    assert_eq!(e["asset_count"], 3, "资源 1 含两个身份词条，只算一次");
    assert!(entity_changed(&ev.collect_until(entity_changed).await));
    ev.assert_quiet(QUIET).await;
    // Term.entity 与 TermMatch.entity 为真实值
    let t = get_term(s, alice).await;
    assert_eq!(
        t["entity"],
        json!({"entity_id": id, "kind": "character", "name": "Alice"})
    );
    let (_, matches) = s.get("/api/terms", "/api/terms?q=alic").await;
    for m in matches["items"].as_array().unwrap() {
        assert_eq!(m["entity"]["entity_id"], id.as_str(), "{m}");
    }
    let (_, browse) = s.get("/api/terms", "/api/terms?contains=hat").await;
    for m in browse["items"].as_array().unwrap() {
        assert_eq!(m["entity"], Value::Null, "固有属性不是关联：{m}");
    }
    // asset_count 只算 active
    s.post(
        "/api/assets/trash",
        "/api/assets/trash",
        json!({"selection": {"kind": "ids", "ids": [&assets[2]]}}),
    )
    .await;
    assert_eq!(get(s, &id).await.1["asset_count"], 2);

    // createEntity 400：kind 与分类不对应、词条不存在、固有属性含身份词条、字段错误
    let (_, o) = create(s, json!({"kind": "object", "name": "Hat", "terms": [hat]})).await;
    let obj = o["entity_id"].as_str().unwrap().to_string();
    for (bad, path) in [
        (
            json!({"kind": "object", "name": "x", "terms": [bob]}),
            Some("terms[0]"),
        ),
        (
            json!({"kind": "artist", "name": "x", "terms": [wonder]}),
            Some("terms[0]"),
        ),
        (
            json!({"kind": "character", "name": "x", "terms": [9999]}),
            Some("terms[0]"),
        ),
        (
            json!({"kind": "character", "name": "x", "terms": [bob], "intrinsics": [bob]}),
            Some("intrinsics[0]"),
        ),
        (
            json!({"kind": "character", "name": "x", "intrinsics": [9999]}),
            Some("intrinsics[0]"),
        ),
        (
            json!({"kind": "character", "name": "x", "terms": [0]}),
            Some("terms[0]"),
        ),
        (
            json!({"kind": "character", "name": "x", "terms": [bob, bob]}),
            Some("terms[1]"),
        ),
        (json!({"kind": "character", "name": "   "}), Some("name")),
        (
            json!({"kind": "character", "name": "x".repeat(121)}),
            Some("name"),
        ),
        (
            json!({"kind": "character", "name": "x", "note": "n".repeat(2001)}),
            Some("note"),
        ),
        (
            json!({"kind": "character", "name": "x", "terms": (1..=21).collect::<Vec<u64>>()}),
            Some("terms"),
        ),
        (json!({"kind": "character"}), None),
        (json!({"kind": "person", "name": "x"}), None),
        (json!({"kind": "character", "name": "x", "extra": 1}), None),
    ] {
        let (st, e) = create(s, bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
        if let Some(path) = path {
            assert_eq!(e["error"]["details"]["path"], path, "{bad}: {e}");
        }
    }
    // createEntity 409：同一 kind 同名；词条已关联到其它实体（details.entity_id）
    let (st, e) = create(s, json!({"kind": "character", "name": "Alice"})).await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    let (st, _) = create(s, json!({"kind": "artist", "name": "Alice"})).await;
    assert_eq!(st, StatusCode::CREATED, "不同 kind 可以同名");
    let (st, e) = create(
        s,
        json!({"kind": "character", "name": "Other", "terms": [alice]}),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["error"]["code"], "conflict");
    assert_eq!(e["error"]["details"]["entity_id"], id.as_str());

    // listEntities 200：按 name 升序、kind 可重复、contains 不区分大小写、游标；400
    let (st, b) = create(
        s,
        json!({"kind": "character", "name": "Bob", "terms": [bob]}),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let bob_id = b["entity_id"].as_str().unwrap().to_string();
    let (st, page) = s.get(ENTITIES, ENTITIES).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(names(&page["items"]), ["Alice", "Alice", "Bob", "Hat"]);
    let first = &page["items"][0];
    assert!(first["intrinsic_count"].is_u64() && first["asset_count"].is_u64());
    let (_, page) = s
        .get(
            ENTITIES,
            &format!("{ENTITIES}?kind=character&kind=object&contains=A"),
        )
        .await;
    assert_eq!(names(&page["items"]), ["Alice", "Hat"]);
    assert_eq!(page["items"][0]["intrinsic_count"], 3);
    let (_, p1) = s.get(ENTITIES, &format!("{ENTITIES}?limit=3")).await;
    assert_eq!(p1["items"].as_array().unwrap().len(), 3);
    let cursor = p1["next_cursor"].as_str().unwrap();
    let (_, p2) = s
        .get(ENTITIES, &format!("{ENTITIES}?limit=3&cursor={cursor}"))
        .await;
    assert_eq!(names(&p2["items"]), ["Hat"]);
    assert_eq!(p2["next_cursor"], Value::Null);
    for bad in [
        "kind=person",
        "contains=",
        "limit=0",
        "limit=501",
        "limit=x",
        "cursor=zz",
    ] {
        let (st, e) = s.get(ENTITIES, &format!("{ENTITIES}?{bad}")).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
    }
    let long = "x".repeat(121);
    let (st, _) = s
        .get(ENTITIES, &format!("{ENTITIES}?contains={long}"))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // getEntity 200 / 404
    let (st, e) = get(s, &id).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(e["note"], "the girl");
    for missing in [MISSING_ULID, "not-a-ulid"] {
        let (st, _) = get(s, missing).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{missing}");
    }

    // PATCH /api/terms：改已关联词条的分类、使它不再对应 → 409；同一分类可以
    let recategorize = |t: u64, category: &'static str| async move {
        s.json(
            Method::PATCH,
            "/api/terms/{term_id}",
            &format!("/api/terms/{t}"),
            Some(json!({"category": category})),
        )
        .await
    };
    let (st, e) = recategorize(alice, "general").await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["error"]["details"]["entity_id"], id.as_str());
    let (st, e) = recategorize(hat, "character").await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["error"]["details"]["entity_id"], obj.as_str());
    let (st, _) = recategorize(alice, "character").await;
    assert_eq!(st, StatusCode::OK);

    // patchEntity 200：身份词条与固有属性整体替换（旧的解除关联），改名、备注置空
    while ev.next(QUIET).await.is_some() {}
    let (st, e) = patch(
        s,
        &id,
        json!({"name": "Alice Liddell", "note": null, "terms": [alice], "intrinsics": [dress]}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{e}");
    assert_eq!(
        (e["name"].clone(), e["note"].clone()),
        (json!("Alice Liddell"), Value::Null)
    );
    assert_eq!(names(&e["terms"]), ["alice"]);
    assert_eq!(names(&e["intrinsics"]), ["blue_dress"]);
    assert_eq!(get_term(s, alice_alt).await["entity"], Value::Null);
    assert!(entity_changed(&ev.collect_until(entity_changed).await));
    let (st, e) = patch(s, &id, json!({"note": "again"})).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        names(&e["intrinsics"]),
        ["blue_dress"],
        "只改备注时其它不变"
    );
    // patchEntity 400：空、kind 不能改、分类不对应、固有属性与身份词条重叠、未知字段
    for (bad, path) in [
        (json!({}), None),
        (json!({"kind": "object"}), None),
        (json!({"terms": [hat]}), Some("terms[0]")),
        (json!({"terms": [alice, dress]}), Some("intrinsics[0]")),
        (json!({"intrinsics": [alice]}), Some("intrinsics[0]")),
        (json!({"intrinsics": [0]}), Some("intrinsics[0]")),
        (json!({"name": ""}), Some("name")),
        (json!({"bogus": 1}), None),
    ] {
        let (st, e) = patch(s, &id, bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
        if let Some(path) = path {
            assert_eq!(e["error"]["details"]["path"], path, "{bad}: {e}");
        }
    }
    // patchEntity 404
    for missing in [MISSING_ULID, "not-a-ulid"] {
        let (st, _) = patch(s, missing, json!({"name": "x"})).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{missing}");
    }
    // patchEntity 409：改名冲突；词条已关联到其它实体；等价组中的另一个词条属于别的实体（反方向的检查）
    let (st, _) = patch(s, &bob_id, json!({"name": "Alice Liddell"})).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, e) = patch(s, &bob_id, json!({"terms": [bob, alice]})).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(e["error"]["details"]["entity_id"], id.as_str());
    let (st, _) = s
        .post(
            "/api/equivalences",
            "/api/equivalences",
            json!({"a": {"kind": "library", "term_id": alice_alt},
                   "b": {"kind": "library", "term_id": bob}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "alice_(alt) 没有实体");
    let (st, e) = patch(s, &id, json!({"terms": [alice, alice_alt]})).await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["error"]["details"]["entity_id"], bob_id.as_str());
    let (st, _) = s
        .post(
            "/api/equivalences",
            "/api/equivalences",
            json!({"a": {"kind": "library", "term_id": alice},
                   "b": {"kind": "library", "term_id": alice_alt}}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "记录等价的方向（WP-A2）");

    // deleteEntity 204：解除关联、删除固有属性；词条与基准不变；404
    let before: Vec<Value> = {
        let mut v = Vec::new();
        for a in &assets[..2] {
            let (_, b) = s
                .get(
                    "/api/assets/{asset_id}/baseline",
                    &format!("/api/assets/{a}/baseline"),
                )
                .await;
            v.push(json!([
                b["revision"],
                b["content"],
                b["review_state"],
                b["updated_at"]
            ]));
        }
        v
    };
    while ev.next(QUIET).await.is_some() {}
    let (st, body) = s
        .json(Method::DELETE, ENTITY, &format!("{ENTITIES}/{id}"), None)
        .await;
    assert_eq!((st, body), (StatusCode::NO_CONTENT, Value::Null));
    assert!(entity_changed(&ev.collect_until(entity_changed).await));
    assert_eq!(get(s, &id).await.0, StatusCode::NOT_FOUND);
    let t = get_term(s, alice).await;
    assert_eq!(
        (t["entity"].clone(), t["category"].clone()),
        (Value::Null, json!("character"))
    );
    for (a, want) in assets[..2].iter().zip(&before) {
        let (_, b) = s
            .get(
                "/api/assets/{asset_id}/baseline",
                &format!("/api/assets/{a}/baseline"),
            )
            .await;
        assert_eq!(
            &json!([
                b["revision"],
                b["content"],
                b["review_state"],
                b["updated_at"]
            ]),
            want
        );
    }
    for missing in [id.as_str(), MISSING_ULID, "not-a-ulid"] {
        let (st, _) = s
            .json(
                Method::DELETE,
                ENTITY,
                &format!("{ENTITIES}/{missing}"),
                None,
            )
            .await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{missing}");
    }
    // 解除关联后可以改分类
    let (st, _) = recategorize(alice, "general").await;
    assert_eq!(st, StatusCode::OK);
    drop(ev);
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}
