//! M3 契约测试：profile、数据集与目标、预览、构建与运行、产物、对比、修补、导出的每个接口，契约声明的全部
//! 状态码都被请求到（401 由 contract.rs 的 `every_protected_operation_requires_auth` 覆盖），响应体按契约 schema
//! 校验；`details` 中供界面使用的字段（pointer、current_revision、target_id、run_id、problems）都有断言；compile 与
//! export 任务的 Job 与结果；三种新事件（datasets / builds / profiles.changed）经 `Events` 客户端按 `Event` 校验。

mod common;
mod m3;

use std::io::{Cursor, Read};
use std::time::Duration;

use common::*;
use m3::*;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

fn code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or("")
}

async fn delete(s: &TestServer, template: &str, path: &str) -> (StatusCode, Value) {
    s.json(Method::DELETE, template, path, None).await
}

async fn patch(s: &TestServer, template: &str, path: &str, body: Value) -> (StatusCode, Value) {
    s.json(Method::PATCH, template, path, Some(body)).await
}

/// 3 张图：前两张 verified（tags 与分级），第三张为草稿。
async fn verified_assets(s: &TestServer, dir: &str, seed: u8) -> Vec<String> {
    let ids = import(s, dir, 3, seed).await;
    commit(s, &ids[0], "verify", &["1girl", "solo"], Some("general")).await;
    commit(s, &ids[1], "verify", &["1girl", "smile"], Some("general")).await;
    commit(s, &ids[2], "save_draft", &["1girl"], None).await;
    ids
}

/// profile：列表、新建（含预设原样保存）、预设、详情、改名、版本（新建、相同配置、冲突、历史与某个版本）、删除。
#[tokio::test]
async fn profiles_every_status() {
    let mut server = TestServer::start().await;
    let s = &server;
    let (st, list) = s.get(PROFILES, PROFILES).await;
    assert_eq!(
        (st, list["items"].as_array().unwrap().len()),
        (StatusCode::OK, 0)
    );

    // 预设可以原样保存
    let (st, presets) = s.get(PRESETS, PRESETS).await;
    assert_eq!(st, StatusCode::OK);
    let ids: Vec<&str> = presets["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["preset_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["booru_tags", "character_lora"]);
    for (i, p) in presets["items"].as_array().unwrap().iter().enumerate() {
        let made = profile(s, &format!("preset {i}"), p["config"].clone()).await;
        assert_eq!(made["config"], p["config"], "预设已是补全后的形式");
        assert_eq!(made["current_version"], 1);
    }

    // 新建：400（配置不合法带 details.pointer、名称为空）、409（名称已存在）
    let p = profile(s, "tags", config(json!({}))).await;
    let id = p["profile_id"].as_str().unwrap().to_string();
    assert_eq!(p["config"]["render"]["separator"], ", ", "补全默认值");
    let (st, e) = s
        .post(
            PROFILES,
            PROFILES,
            json!({"name": "bad", "config": config(json!({"render": {"format": "nl"}}))}),
        )
        .await;
    assert_eq!((st, code(&e)), (StatusCode::BAD_REQUEST, "invalid_request"));
    assert_eq!(e["error"]["details"]["pointer"], "/render/format", "{e}");
    let (st, e) = s
        .post(
            PROFILES,
            PROFILES,
            json!({"name": "bad", "config": config(json!({"delete": [{"type": "entity_intrinsics", "entities": ["${who}"]}]}))}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        e["error"]["details"]["pointer"], "/delete/0/entities/0",
        "{e}"
    );
    let (st, _) = s
        .post(
            PROFILES,
            PROFILES,
            json!({"name": "  ", "config": config(json!({}))}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, e) = s
        .post(
            PROFILES,
            PROFILES,
            json!({"name": "tags", "config": config(json!({}))}),
        )
        .await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));

    // 详情与 404
    let one = format!("/api/profiles/{id}");
    let (st, got) = s.get(PROFILE, &one).await;
    assert_eq!((st, got["name"].as_str()), (StatusCode::OK, Some("tags")));
    for path in [
        format!("/api/profiles/{MISSING}"),
        "/api/profiles/nope".to_string(),
    ] {
        let (st, e) = s.get(PROFILE, &path).await;
        assert_eq!((st, code(&e)), (StatusCode::NOT_FOUND, "not_found"));
    }

    // 改名：不产生版本；400、404、409
    let (st, renamed) = patch(s, PROFILE, &one, json!({"name": "tags v"})).await;
    assert_eq!(
        (st, renamed["current_version"].as_u64()),
        (StatusCode::OK, Some(1))
    );
    let (st, _) = patch(s, PROFILE, &one, json!({"name": ""})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = patch(s, PROFILE, &one, json!({})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = patch(
        s,
        PROFILE,
        &format!("/api/profiles/{MISSING}"),
        json!({"name": "x"}),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, e) = patch(s, PROFILE, &one, json!({"name": "preset 0"})).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));

    // 版本：201 新版本、200 相同配置、409 revision_conflict（details.current_revision）、400、404
    let versions = format!("/api/profiles/{id}/versions");
    let v2 = config(json!({"render": {"format": "tags", "underscore": "space"}}));
    let (st, saved) = s
        .post(
            VERSIONS,
            &versions,
            json!({"config": v2, "expected_version": 1}),
        )
        .await;
    assert_eq!(
        (st, saved["current_version"].as_u64()),
        (StatusCode::CREATED, Some(2))
    );
    let (st, same) = s
        .post(
            VERSIONS,
            &versions,
            json!({"config": v2, "expected_version": 2}),
        )
        .await;
    assert_eq!(
        (st, same["current_version"].as_u64()),
        (StatusCode::OK, Some(2)),
        "相同配置不产生版本"
    );
    let (st, e) = s
        .post(
            VERSIONS,
            &versions,
            json!({"config": v2, "expected_version": 1}),
        )
        .await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "revision_conflict"));
    assert_eq!(e["error"]["details"]["current_revision"], 2, "{e}");
    let (st, e) = s
        .post(VERSIONS, &versions, json!({"config": config(json!({"insert": [{"type": "bucket"}]})), "expected_version": 2}))
        .await;
    assert_eq!(
        (st, e["error"]["details"]["pointer"].as_str()),
        (StatusCode::BAD_REQUEST, Some("/insert/0/type"))
    );
    // 先校验配置再比较版本（0e865cf）：配置不合法且版本过期时为 400
    let (st, e) = s
        .post(VERSIONS, &versions, json!({"config": config(json!({"insert": [{"type": "bucket"}]})), "expected_version": 1}))
        .await;
    assert_eq!(
        (st, e["error"]["details"]["pointer"].as_str()),
        (StatusCode::BAD_REQUEST, Some("/insert/0/type"))
    );
    let (st, _) = s.post(VERSIONS, &versions, json!({"config": v2})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s
        .post(
            VERSIONS,
            &format!("/api/profiles/{MISSING}/versions"),
            json!({"config": v2, "expected_version": 1}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, page) = s.get(VERSIONS, &format!("{versions}?limit=1")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(page["items"][0]["version"], 2);
    let cursor = page["next_cursor"].as_str().unwrap();
    let (st, page) = s
        .get(VERSIONS, &format!("{versions}?limit=1&cursor={cursor}"))
        .await;
    assert_eq!(
        (
            st,
            page["items"][0]["version"].as_u64(),
            page["next_cursor"].is_null()
        ),
        (StatusCode::OK, Some(1), true)
    );
    let (st, _) = s.get(VERSIONS, &format!("{versions}?limit=0")).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s
        .get(VERSIONS, &format!("/api/profiles/{MISSING}/versions"))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, v) = s.get(VERSION, &format!("{versions}/1")).await;
    assert_eq!(
        (st, v["config"]["render"]["underscore"].as_str()),
        (StatusCode::OK, Some("keep"))
    );
    for bad in ["3", "0", "x"] {
        let (st, _) = s.get(VERSION, &format!("{versions}/{bad}")).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{bad}");
    }

    // 删除：被目标引用 409（details.target_id）；没有引用 204；不存在 404
    let ds = dataset(s, "引用", &[]).await;
    let t = target(s, &ds, "t", &id, json!({})).await;
    let (st, e) = delete(s, PROFILE, &one).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));
    assert_eq!(e["error"]["details"]["target_id"], t.as_str(), "{e}");
    let other = profile(s, "unused", config(json!({}))).await;
    let (st, body) = delete(
        s,
        PROFILE,
        &format!("/api/profiles/{}", other["profile_id"].as_str().unwrap()),
    )
    .await;
    assert_eq!((st, body), (StatusCode::NO_CONTENT, Value::Null));
    let (st, _) = delete(s, PROFILE, &format!("/api/profiles/{MISSING}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, list) = s.get(PROFILES, PROFILES).await;
    assert_eq!(st, StatusCode::OK);
    let tags = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["profile_id"] == id.as_str())
        .unwrap();
    assert_eq!(
        (
            tags["target_count"].as_u64(),
            tags["current_version"].as_u64()
        ),
        (Some(1), Some(2))
    );
    server.stop().await;
}

/// 数据集与目标：列表、新建（选择、筛选、空）、详情、修改、成员、漏斗、目标的新建 / 修改 / 删除、预览、删除。
#[tokio::test]
async fn datasets_targets_and_preview_every_status() {
    let mut server = TestServer::start().await;
    let s = &server;
    let ids = verified_assets(s, "d", 1).await;
    let p = profile(s, "tags", config(json!({}))).await;
    let pid = p["profile_id"].as_str().unwrap().to_string();
    let lora = profile(
        s,
        "lora",
        config(json!({
            "params": {"trigger": {"type": "string", "required": true}, "who": {"type": "entity"}},
            "insert": [{"type": "constant", "tokens": ["${trigger}"], "position": "head"}],
        })),
    )
    .await;
    let lid = lora["profile_id"].as_str().unwrap().to_string();

    // 新建：ids 选择、筛选选择（取自集合）、空；400、409
    let (st, d) = s
        .post(
            DATASETS,
            DATASETS,
            json!({"name": "a", "description": "说明", "selection": {"kind": "ids", "ids": ids}}),
        )
        .await;
    assert_eq!(
        (st, d["member_count"].as_u64()),
        (StatusCode::CREATED, Some(3)),
        "{d}"
    );
    let ds = d["dataset_id"].as_str().unwrap().to_string();
    let (st, coll) = s
        .post(
            "/api/collections",
            "/api/collections",
            json!({"name": "c", "kind": "manual"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let cid = coll["collection_id"].as_str().unwrap();
    let (st, _) = s
        .post(
            "/api/collections/{collection_id}/members/add",
            &format!("/api/collections/{cid}/members/add"),
            json!({"selection": {"kind": "ids", "ids": [ids[0]]}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, d2) = s
        .post(
            DATASETS,
            DATASETS,
            json!({"name": "b", "selection": {"kind": "filter", "filter": {"collection_id": cid}}}),
        )
        .await;
    assert_eq!(
        (st, d2["member_count"].as_u64()),
        (StatusCode::CREATED, Some(1))
    );
    let ds2 = d2["dataset_id"].as_str().unwrap().to_string();
    let (st, empty) = s.post(DATASETS, DATASETS, json!({"name": "empty"})).await;
    assert_eq!(
        (
            st,
            empty["member_count"].as_u64(),
            empty["targets"].as_array().unwrap().len()
        ),
        (StatusCode::CREATED, Some(0), 0)
    );
    for bad in [
        json!({"name": ""}),
        json!({"name": "x", "selection": {"kind": "ids", "ids": []}}),
        json!({"name": "x", "extra": 1}),
    ] {
        let (st, e) = s.post(DATASETS, DATASETS, bad.clone()).await;
        assert_eq!(
            (st, code(&e)),
            (StatusCode::BAD_REQUEST, "invalid_request"),
            "{bad}"
        );
    }
    let (st, e) = s.post(DATASETS, DATASETS, json!({"name": "a"})).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));

    // 列表：默认 active，status 可重复；400
    let (st, list) = s.get(DATASETS, &format!("{DATASETS}?limit=2")).await;
    assert_eq!(
        (st, list["items"].as_array().unwrap().len()),
        (StatusCode::OK, 2)
    );
    let cursor = list["next_cursor"].as_str().unwrap().to_string();
    let (st, rest) = s
        .get(DATASETS, &format!("{DATASETS}?limit=2&cursor={cursor}"))
        .await;
    assert_eq!(
        (st, rest["items"].as_array().unwrap().len()),
        (StatusCode::OK, 1)
    );
    for bad in ["status=deleted", "limit=0", "limit=x", "cursor=zz"] {
        let (st, _) = s.get(DATASETS, &format!("{DATASETS}?{bad}")).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }

    // 详情、修改（改名、清空说明、归档）、404、409
    let one = format!("/api/datasets/{ds}");
    let (st, got) = s.get(DATASET, &one).await;
    assert_eq!(
        (st, got["description"].as_str()),
        (StatusCode::OK, Some("说明"))
    );
    let (st, _) = s.get(DATASET, &format!("/api/datasets/{MISSING}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, got) = patch(
        s,
        DATASET,
        &format!("/api/datasets/{ds2}"),
        json!({"description": null, "status": "archived"}),
    )
    .await;
    assert_eq!(
        (st, got["status"].as_str(), got["description"].is_null()),
        (StatusCode::OK, Some("archived"), true)
    );
    let (st, list) = s
        .get(
            DATASETS,
            &format!("{DATASETS}?status=archived&status=active"),
        )
        .await;
    assert_eq!(
        (st, list["items"].as_array().unwrap().len()),
        (StatusCode::OK, 3)
    );
    let (st, _) = patch(s, DATASET, &one, json!({})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = patch(s, DATASET, &one, json!({"status": "deleted"})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = patch(
        s,
        DATASET,
        &format!("/api/datasets/{MISSING}"),
        json!({"name": "z"}),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, e) = patch(s, DATASET, &one, json!({"name": "b"})).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));

    // 成员：加入（已是成员的不计）、移除（不是成员的忽略）；400、404
    let empty_id = empty["dataset_id"].as_str().unwrap();
    let add = format!("/api/datasets/{empty_id}/members/add");
    let (st, n) = s
        .post(
            MEMBERS_ADD,
            &add,
            json!({"selection": {"kind": "ids", "ids": ids}}),
        )
        .await;
    assert_eq!((st, n["count"].as_u64()), (StatusCode::OK, Some(3)));
    let (st, n) = s
        .post(
            MEMBERS_ADD,
            &add,
            json!({"selection": {"kind": "ids", "ids": [ids[0]]}}),
        )
        .await;
    assert_eq!((st, n["count"].as_u64()), (StatusCode::OK, Some(0)));
    let (st, _) = s
        .post(
            MEMBERS_ADD,
            &add,
            json!({"selection": {"kind": "ids", "ids": []}}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s
        .post(
            MEMBERS_ADD,
            &format!("/api/datasets/{MISSING}/members/add"),
            json!({"selection": {"kind": "ids", "ids": [ids[0]]}}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let remove = format!("/api/datasets/{empty_id}/members/remove");
    let (st, n) = s
        .post(MEMBERS_REMOVE, &remove, json!({"selection": {"kind": "filter", "filter": {"dataset_id": empty_id}, "except": [ids[2]]}}))
        .await;
    assert_eq!((st, n["count"].as_u64()), (StatusCode::OK, Some(2)));
    let (st, _) = s
        .post(
            MEMBERS_REMOVE,
            &remove,
            json!({"selection": {"kind": "nope"}}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s
        .post(
            MEMBERS_REMOVE,
            &format!("/api/datasets/{MISSING}/members/remove"),
            json!({"selection": {"kind": "ids", "ids": [ids[0]]}}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 目标：201；400（绑定未声明、entity 绑定不是 ULID、版本为 0）；404（数据集、profile、版本）；409（同名）
    let targets = format!("/api/datasets/{ds}/targets");
    let (st, t) = s
        .post(
            TARGETS,
            &targets,
            json!({"name": "tags", "profile_id": pid}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    assert_eq!(
        t["export"],
        json!({"exporter": "builtin:folder", "subdir": null, "caption_extension": ".txt", "include_images": true})
    );
    assert_eq!(
        (
            t["resolved_version"].as_u64(),
            t["profile_version"].is_null()
        ),
        (Some(1), true)
    );
    let tid = t["target_id"].as_str().unwrap().to_string();
    let (st, l) = s
        .post(
            TARGETS,
            &targets,
            json!({"name": "lora", "profile_id": lid, "profile_version": 1}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(
        l["problems"],
        json!([{"kind": "missing_param", "param": "trigger", "entity_id": null, "vocabulary_id": null}])
    );
    let lt = l["target_id"].as_str().unwrap().to_string();
    for (bad, pointer) in [
        (
            json!({"name": "x", "profile_id": lid, "bindings": {"nope": "1"}}),
            Some("/bindings/nope"),
        ),
        (
            json!({"name": "x", "profile_id": lid, "bindings": {"who": "alice"}}),
            Some("/bindings/who"),
        ),
        (
            json!({"name": "x", "profile_id": lid, "profile_version": 0}),
            None,
        ),
        (
            json!({"name": "x", "profile_id": lid, "export": {"exporter": "builtin:folder", "subdir": ".."}}),
            None,
        ),
        (
            json!({"name": "x", "profile_id": lid, "export": {"exporter": "plugin:x"}}),
            None,
        ),
    ] {
        let (st, e) = s.post(TARGETS, &targets, bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
        if let Some(p) = pointer {
            assert_eq!(e["error"]["details"]["pointer"], p, "{e}");
        }
    }
    for (path, body) in [
        (
            format!("/api/datasets/{MISSING}/targets"),
            json!({"name": "x", "profile_id": pid}),
        ),
        (targets.clone(), json!({"name": "x", "profile_id": MISSING})),
        (
            targets.clone(),
            json!({"name": "x", "profile_id": pid, "profile_version": 9}),
        ),
    ] {
        let (st, _) = s.post(TARGETS, &path, body).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{path}");
    }
    let (st, e) = s
        .post(
            TARGETS,
            &targets,
            json!({"name": "tags", "profile_id": pid}),
        )
        .await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));

    // 修改目标：200（绑定整体替换、改为跟随最新、导出参数）；400；404；409
    let tpath = format!("/api/targets/{lt}");
    let (st, l2) = patch(
        s,
        TARGET,
        &tpath,
        json!({"bindings": {"trigger": "alice_v1"}, "profile_version": null,
                                                  "export": {"exporter": "builtin:jsonl"}}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{l2}");
    assert_eq!(
        (
            l2["problems"].as_array().unwrap().len(),
            l2["profile_version"].is_null()
        ),
        (0, true)
    );
    assert_eq!(
        l2["export"],
        json!({"exporter": "builtin:jsonl", "include_images": true})
    );
    let (st, _) = patch(s, TARGET, &tpath, json!({})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, e) = patch(s, TARGET, &tpath, json!({"bindings": {"zzz": "1"}})).await;
    assert_eq!(
        (st, e["error"]["details"]["pointer"].as_str()),
        (StatusCode::BAD_REQUEST, Some("/bindings/zzz"))
    );
    let (st, _) = patch(
        s,
        TARGET,
        &format!("/api/targets/{MISSING}"),
        json!({"name": "z"}),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, e) = patch(s, TARGET, &tpath, json!({"name": "tags"})).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));

    // 漏斗：200（各级依次为子集）；404
    let (st, f) = s.get(FUNNEL, &format!("/api/datasets/{ds}/funnel")).await;
    assert_eq!(st, StatusCode::OK, "{f}");
    assert_eq!(f["members"], 3);
    assert_eq!(f["targets"].as_array().unwrap().len(), 2);
    let (st, _) = s
        .get(FUNNEL, &format!("/api/datasets/{MISSING}/funnel"))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 预览：200（目标、未保存的配置与绑定、只在指定资源中取样）；400；404；409（details.problems）
    let preview = format!("/api/datasets/{ds}/preview");
    let (st, pv) = s
        .post(
            PREVIEW,
            &preview,
            json!({"target_id": tid, "sample_size": 2, "seed": "s"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{pv}");
    assert_eq!(
        (
            pv["sample_size"].as_u64(),
            pv["samples"].as_array().unwrap().len(),
            pv["profile_version"].as_u64()
        ),
        (Some(2), 2, Some(1))
    );
    // 样本确定：同一种子得到同样的样本（按 sample_key 排序）
    let ids_of = |v: &Value| -> Vec<String> {
        v["samples"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["asset_id"].as_str().unwrap().to_string())
            .collect()
    };
    let (_, again) = s
        .post(
            PREVIEW,
            &preview,
            json!({"target_id": tid, "sample_size": 2, "seed": "s"}),
        )
        .await;
    assert_eq!(ids_of(&again), ids_of(&pv));
    let (st, pv) = s
        .post(
            PREVIEW,
            &preview,
            json!({"profile": {"config": config(json!({"params": {"t": {"type": "string"}},
                     "insert": [{"type": "constant", "tokens": ["${t}"], "position": "tail"}]})), "bindings": {"t": "end"}},
                   "asset_ids": [ids[0], "f".repeat(64)]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{pv}");
    assert_eq!(
        (pv["candidates"].as_u64(), pv["profile_version"].is_null()),
        (Some(1), true)
    );
    assert_eq!(pv["samples"][0]["trace"]["text"], "1girl, solo, end");
    assert_eq!(pv["seed"], ds.as_str(), "seed 默认为数据集 ID");
    let other_target = s
        .post(
            TARGETS,
            &format!("/api/datasets/{ds2}/targets"),
            json!({"name": "t", "profile_id": pid}),
        )
        .await
        .1["target_id"]
        .clone();
    for bad in [
        json!({}),
        json!({"target_id": tid, "profile": {"config": config(json!({}))}}),
        json!({"target_id": tid, "sample_size": 0}),
        json!({"target_id": tid, "sample_size": 201}),
        json!({"target_id": other_target}),
        json!({"profile": {"config": config(json!({"render": {"format": "json"}}))}}),
        json!({"profile": {"config": config(json!({})), "bindings": {"x": "1"}}}),
        json!({"target_id": tid, "asset_ids": []}),
    ] {
        let (st, e) = s.post(PREVIEW, &preview, bad.clone()).await;
        assert_eq!(
            (st, code(&e)),
            (StatusCode::BAD_REQUEST, "invalid_request"),
            "{bad}"
        );
    }
    let (st, _) = s
        .post(
            PREVIEW,
            &format!("/api/datasets/{MISSING}/preview"),
            json!({"target_id": tid}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = s
        .post(PREVIEW, &preview, json!({"target_id": MISSING}))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, e) = s
        .post(PREVIEW, &preview, json!({"profile": {"config": config(json!({"params": {"t": {"type": "string", "required": true}}}))}}))
        .await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));
    assert_eq!(
        e["error"]["details"]["problems"][0]["kind"], "missing_param",
        "{e}"
    );

    // 删除目标与数据集：204；404
    let (st, _) = delete(s, TARGET, &tpath).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = delete(s, TARGET, &tpath).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = delete(s, DATASET, &format!("/api/datasets/{ds2}")).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = delete(s, DATASET, &format!("/api/datasets/{ds2}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 创建编译运行与导出的响应在唤醒调度器之后才读回记录，此时调度器可能已经开始执行，甚至已经结束：
/// 只要求是刚创建的记录可能处于的状态（不会是 cancelled）。需要确定是 queued 时把 CPU 槽位设为 0。
fn just_created(status: &Value) -> bool {
    matches!(
        status.as_str(),
        Some("queued" | "running" | "done" | "failed")
    )
}

/// 构建、补编译、产物、对比与修补：每个接口的全部状态码；compile 任务的 Job 与结果；被运行引用的 profile 不能删除
/// （details.run_id）。
#[tokio::test]
async fn builds_outputs_compare_and_patches_every_status() {
    let mut server = TestServer::start().await;
    let s = &server;
    let ids = verified_assets(s, "b", 2).await;
    let p = profile(s, "tags", config(json!({}))).await;
    let pid = p["profile_id"].as_str().unwrap().to_string();
    let ds = dataset(s, "构建", &ids).await;
    let builds = format!("/api/datasets/{ds}/builds");
    let (st, page) = s.get(BUILDS, &builds).await;
    assert_eq!(
        (st, page["items"].as_array().unwrap().len()),
        (StatusCode::OK, 0)
    );

    // 新建构建：没有目标 409
    let (st, e) = s.post(BUILDS, &builds, json!({})).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));
    let t = target(s, &ds, "tags", &pid, json!({})).await;
    // 有 problems 的目标：409（details.target_id、details.problems），不创建任何东西
    let req = profile(
        s,
        "req",
        config(json!({"params": {"t": {"type": "string", "required": true}}})),
    )
    .await;
    let bad = target(
        s,
        &ds,
        "bad",
        req["profile_id"].as_str().unwrap(),
        json!({}),
    )
    .await;
    let (st, e) = s.post(BUILDS, &builds, json!({})).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));
    assert_eq!(e["error"]["details"]["target_id"], bad.as_str(), "{e}");
    assert_eq!(e["error"]["details"]["problems"][0]["param"], "t");
    // 400：目标不属于该数据集、空的 target_ids；404：数据集不存在
    let other = dataset(s, "另一个", &ids[..1]).await;
    let ot = target(s, &other, "tags", &pid, json!({})).await;
    for body in [
        json!({"target_ids": [ot]}),
        json!({"target_ids": []}),
        json!({"target_ids": [t, t]}),
        json!({"label": "x".repeat(121)}),
    ] {
        let (st, e) = s.post(BUILDS, &builds, body.clone()).await;
        assert_eq!(
            (st, code(&e)),
            (StatusCode::BAD_REQUEST, "invalid_request"),
            "{body}"
        );
    }
    let (st, _) = s
        .post(
            BUILDS,
            &format!("/api/datasets/{MISSING}/builds"),
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // 没有 active 成员 409；已归档 409
    let empty = dataset(s, "空", &[]).await;
    let et = target(s, &empty, "tags", &pid, json!({})).await;
    let (st, _) = s
        .post(BUILDS, &format!("/api/datasets/{empty}/builds"), json!({}))
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = patch(
        s,
        DATASET,
        &format!("/api/datasets/{ds}"),
        json!({"status": "archived"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = s.post(BUILDS, &builds, json!({"target_ids": [t]})).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = patch(
        s,
        DATASET,
        &format!("/api/datasets/{ds}"),
        json!({"status": "active"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 201：只编译 tags；compile 任务的 Job 与结果
    let b1 = build(
        s,
        &ds,
        json!({"target_ids": [t], "label": "one", "note": "n"}),
    )
    .await;
    let b1id = b1["build_id"].as_str().unwrap().to_string();
    let r1 = run(&b1, "tags");
    let run1 = r1["run_id"].as_str().unwrap().to_string();
    let job = r1["job_id"].as_str().unwrap();
    let (st, j) = s
        .get("/api/jobs/{job_id}", &format!("/api/jobs/{job}"))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(j["kind"], "compile");
    assert_eq!(
        j["result"],
        json!({"kind": "compile", "ok": 2, "patched": 0, "skipped": 1, "cache_hits": 0, "patch_stale": 0, "failed": 0})
    );
    assert_eq!(j["subject"], "构建 · tags");
    let (st, items) = s
        .get(
            "/api/jobs/{job_id}/items",
            &format!("/api/jobs/{job}/items"),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        items["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["asset_id"].is_string()),
        "{items}"
    );

    // 构建：详情、列表（游标）、修改、404、400
    let bpath = format!("/api/builds/{b1id}");
    let (st, got) = s.get(BUILD, &bpath).await;
    assert_eq!(
        (st, got["seq"].as_u64(), got["member_count"].as_u64()),
        (StatusCode::OK, Some(1), Some(3))
    );
    let (st, _) = s.get(BUILD, &format!("/api/builds/{MISSING}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, got) = patch(s, BUILD, &bpath, json!({"label": null, "note": "备注"})).await;
    assert_eq!(
        (st, got["label"].is_null(), got["note"].as_str()),
        (StatusCode::OK, true, Some("备注"))
    );
    let (st, _) = patch(s, BUILD, &bpath, json!({})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = patch(
        s,
        BUILD,
        &format!("/api/builds/{MISSING}"),
        json!({"label": "x"}),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 补编译：201（构建之后才可以编译的目标）；400（目标属于其它数据集）；404；409（已有运行、problems、已归档）
    patch(
        s,
        TARGET,
        &format!("/api/targets/{bad}"),
        json!({"bindings": {"t": "x"}}),
    )
    .await;
    let runs = format!("/api/builds/{b1id}/runs");
    let (st, r) = s.post(RUNS, &runs, json!({"target_id": bad})).await;
    assert_eq!(st, StatusCode::CREATED, "{r}");
    assert_eq!(r["target_name"].as_str(), Some("bad"));
    assert!(just_created(&r["status"]), "{r}");
    let bad_run = r["run_id"].as_str().unwrap().to_string();
    s.wait_job(r["job_id"].as_str().unwrap()).await;
    let (st, e) = s.post(RUNS, &runs, json!({"target_id": bad})).await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::CONFLICT, "conflict"),
        "同一构建中每个目标至多一次运行"
    );
    let (st, _) = s.post(RUNS, &runs, json!({"target_id": ot})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s.post(RUNS, &runs, json!({})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s
        .post(
            RUNS,
            &format!("/api/builds/{MISSING}/runs"),
            json!({"target_id": t}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let third = target(
        s,
        &ds,
        "third",
        req["profile_id"].as_str().unwrap(),
        json!({}),
    )
    .await;
    let (st, e) = s.post(RUNS, &runs, json!({"target_id": third})).await;
    assert_eq!(
        (st, e["error"]["details"]["problems"][0]["kind"].as_str()),
        (StatusCode::CONFLICT, Some("missing_param"))
    );
    patch(
        s,
        TARGET,
        &format!("/api/targets/{third}"),
        json!({"bindings": {"t": "y"}}),
    )
    .await;
    patch(
        s,
        DATASET,
        &format!("/api/datasets/{ds}"),
        json!({"status": "archived"}),
    )
    .await;
    let (st, _) = s.post(RUNS, &runs, json!({"target_id": third})).await;
    assert_eq!(st, StatusCode::CONFLICT, "已归档");
    patch(
        s,
        DATASET,
        &format!("/api/datasets/{ds}"),
        json!({"status": "active"}),
    )
    .await;

    // 产物：列表（筛选、游标、total）、详情；400；404
    let out = format!("/api/runs/{run1}/outputs");
    let (st, pg) = s
        .get(
            OUTPUTS,
            &format!("{out}?status=ok&status=patched&patch=none&limit=1"),
        )
        .await;
    assert_eq!(
        (
            st,
            pg["total"].as_u64(),
            pg["items"].as_array().unwrap().len()
        ),
        (StatusCode::OK, Some(2), 1)
    );
    assert!(pg["next_cursor"].is_string());
    let (st, pg) = s.get(OUTPUTS, &format!("{out}?status=skipped")).await;
    assert_eq!(
        (st, pg["items"][0]["skip_reason"].as_str()),
        (StatusCode::OK, Some("review_state"))
    );
    for bad in [
        "status=bogus",
        "patch=bogus",
        "limit=0",
        "limit=501",
        "cursor=zz",
    ] {
        let (st, _) = s.get(OUTPUTS, &format!("{out}?{bad}")).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (st, _) = s
        .get(OUTPUTS, &format!("/api/runs/{MISSING}/outputs"))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let detail = output(s, &run1, &ids[0]).await;
    assert_eq!(
        (detail["text"].as_str(), detail["cache_hit"].as_bool()),
        (Some("1girl, solo"), Some(false))
    );
    for path in [
        format!("/api/runs/{run1}/outputs/{}", "f".repeat(64)),
        format!("/api/runs/{MISSING}/outputs/{}", ids[0]),
        format!("/api/runs/{run1}/outputs/nope"),
    ] {
        let (st, _) = s.get(OUTPUT, &path).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{path}");
    }

    // 对比：第一个构建没有更早的 409
    let (st, e) = s.get(COMPARE, &format!("/api/builds/{b1id}/compare")).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));
    let (st, _) = s
        .get(
            COMPARE_MEMBERS,
            &format!("/api/builds/{b1id}/compare/members"),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    // 修改一个基准、移除一个成员后再建
    commit(
        s,
        &ids[1],
        "verify",
        &["1girl", "smile", "blush"],
        Some("general"),
    )
    .await;
    let (st, _) = s
        .post(
            MEMBERS_REMOVE,
            &format!("/api/datasets/{ds}/members/remove"),
            json!({"selection": {"kind": "ids", "ids": [ids[2]]}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let b2 = build(s, &ds, json!({"target_ids": [t]})).await;
    let b2id = b2["build_id"].as_str().unwrap().to_string();
    let run2 = run(&b2, "tags")["run_id"].as_str().unwrap().to_string();
    let (st, c) = s.get(COMPARE, &format!("/api/builds/{b2id}/compare")).await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert_eq!(
        c["members"],
        json!({"added": 0, "removed": 1, "revised": 1, "unchanged": 1})
    );
    assert_eq!(
        c["targets"].as_array().unwrap().len(),
        1,
        "只有两个构建都有运行的目标"
    );
    let (st, c) = s
        .get(
            COMPARE,
            &format!("/api/builds/{b2id}/compare?against={b1id}"),
        )
        .await;
    assert_eq!(
        (st, c["against"]["build_id"].as_str()),
        (StatusCode::OK, Some(b1id.as_str()))
    );
    let other_build = build(s, &other, json!({})).await;
    let obid = other_build["build_id"].as_str().unwrap();
    for q in [
        format!("against={b2id}"),
        format!("against={obid}"),
        "against=bad".into(),
    ] {
        let (st, _) = s
            .get(COMPARE, &format!("/api/builds/{b2id}/compare?{q}"))
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{q}");
        let (st, _) = s
            .get(
                COMPARE_MEMBERS,
                &format!("/api/builds/{b2id}/compare/members?{q}"),
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{q}");
    }
    for path in [
        format!("/api/builds/{MISSING}/compare"),
        format!("/api/builds/{b2id}/compare?against={MISSING}"),
    ] {
        let (st, _) = s.get(COMPARE, &path).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{path}");
    }
    let members = format!("/api/builds/{b2id}/compare/members");
    let (st, mc) = s.get(COMPARE_MEMBERS, &format!("{members}?limit=1")).await;
    assert_eq!(st, StatusCode::OK, "{mc}");
    assert_eq!(mc["items"].as_array().unwrap().len(), 1);
    let cursor = mc["next_cursor"].as_str().unwrap();
    let (st, mc2) = s
        .get(
            COMPARE_MEMBERS,
            &format!("{members}?limit=1&cursor={cursor}"),
        )
        .await;
    assert_eq!(
        (
            st,
            mc2["items"].as_array().unwrap().len(),
            mc2["next_cursor"].is_null()
        ),
        (StatusCode::OK, 1, true)
    );
    let (st, removed) = s
        .get(COMPARE_MEMBERS, &format!("{members}?change=removed"))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        removed["items"],
        json!([{"asset_id": ids[2], "title": removed["items"][0]["title"], "purged": false,
        "change": "removed", "revision": null, "against_revision": 1}])
    );
    let (st, _) = s
        .get(COMPARE_MEMBERS, &format!("{members}?change=bogus"))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s
        .get(
            COMPARE_MEMBERS,
            &format!("/api/builds/{MISSING}/compare/members"),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 运行对比：200；400（against 缺少、属于其它目标、等于本运行）；404（本运行或 against 不存在）
    let rc = format!("/api/runs/{run2}/compare");
    let (st, ch) = s.get(RUN_COMPARE, &format!("{rc}?against={run1}")).await;
    assert_eq!(st, StatusCode::OK, "{ch}");
    assert_eq!(ch["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        (
            ch["items"][0]["change"].as_str(),
            ch["items"][0]["against_text"].as_str()
        ),
        (Some("changed"), Some("1girl, smile"))
    );
    let (st, ch) = s
        .get(
            RUN_COMPARE,
            &format!("{rc}?against={run1}&change=added&change=removed"),
        )
        .await;
    assert_eq!(
        (st, ch["items"].as_array().unwrap().len()),
        (StatusCode::OK, 0)
    );
    for q in [
        "",
        &format!("?against={bad_run}"),
        &format!("?against={run2}"),
        &format!("?against={run1}&change=x"),
        &format!("?against={run1}&limit=0"),
    ] {
        let (st, _) = s.get(RUN_COMPARE, &format!("{rc}{q}")).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{q}");
    }
    for path in [
        format!("/api/runs/{MISSING}/compare?against={run1}"),
        format!("{rc}?against={MISSING}"),
    ] {
        let (st, _) = s.get(RUN_COMPARE, &path).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{path}");
    }

    // 修补：写入 200；400（运行属于其它目标、文本过长、缺少 run_id）；404（资源不在运行中、目标不存在）；409（跳过的产物）
    let (st, pt) = put_patch(s, &t, &ids[0], &run2, "custom").await;
    assert_eq!(
        (st, pt["text"].as_str(), pt["stale"].as_bool()),
        (StatusCode::OK, Some("custom"), Some(false))
    );
    let (st, e) = put_patch(s, &t, &ids[0], &bad_run, "x").await;
    assert_eq!((st, code(&e)), (StatusCode::BAD_REQUEST, "invalid_request"));
    let (st, _) = put_patch(s, &t, &ids[0], &run2, &"a".repeat(65_537)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s
        .json(
            Method::PUT,
            PATCH,
            &format!("/api/targets/{t}/patches/{}", ids[0]),
            Some(json!({"text": "x"})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = put_patch(s, &t, &ids[2], &run2, "x").await;
    assert_eq!(st, StatusCode::NOT_FOUND, "资源不在该运行的快照中");
    let (st, _) = put_patch(s, MISSING, &ids[0], &run2, "x").await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, e) = put_patch(s, &t, &ids[2], &run1, "x").await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::CONFLICT, "conflict"),
        "草稿被跳过"
    );
    // 409：不是该目标对该资源最近一次的运行（details.run_id 为最近一次的运行）：较早的构建对修补只读
    let (st, e) = put_patch(s, &t, &ids[0], &run1, "x").await;
    assert_eq!(
        (st, code(&e), e["error"]["details"]["run_id"].as_str()),
        (StatusCode::CONFLICT, "conflict", Some(run2.as_str()))
    );
    // OutputDetail.latest_run：同一定义（较早运行的详情也指向最近一次的运行）；全部运行都跳过时为 null
    let latest = output(s, &run1, &ids[0]).await["latest_run"].clone();
    assert_eq!(
        (
            latest["run_id"].as_str(),
            latest["build_id"].as_str(),
            latest["build_seq"].as_u64()
        ),
        (Some(run2.as_str()), Some(b2id.as_str()), b2["seq"].as_u64())
    );
    assert_eq!(
        output(s, &run1, &ids[2]).await["latest_run"],
        Value::Null,
        "草稿在每次运行中都被跳过"
    );

    // 修补列表：200（stale 筛选、游标）；400；404
    let pl = format!("/api/targets/{t}/patches");
    let (st, list) = s.get(PATCHES, &format!("{pl}?stale=false&limit=1")).await;
    assert_eq!(
        (st, list["items"].as_array().unwrap().len()),
        (StatusCode::OK, 1)
    );
    let (st, list) = s.get(PATCHES, &format!("{pl}?stale=true")).await;
    assert_eq!(
        (st, list["items"].as_array().unwrap().len()),
        (StatusCode::OK, 0)
    );
    for bad in ["stale=maybe", "limit=0", "cursor=zz"] {
        let (st, _) = s.get(PATCHES, &format!("{pl}?{bad}")).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (st, _) = s
        .get(PATCHES, &format!("/api/targets/{MISSING}/patches"))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // rebase：200；400（运行属于其它目标）；404（修补不存在）；409（该运行中的产物被跳过）
    let rebase = format!("/api/targets/{t}/patches/{}/rebase", ids[0]);
    let (st, rb) = s.post(REBASE, &rebase, json!({"run_id": run2})).await;
    assert_eq!(
        (st, rb["run_id"].as_str()),
        (StatusCode::OK, Some(run2.as_str()))
    );
    let (st, _) = s.post(REBASE, &rebase, json!({"run_id": bad_run})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s.post(REBASE, &rebase, json!({})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s
        .post(
            REBASE,
            &format!("/api/targets/{t}/patches/{}/rebase", ids[1]),
            json!({"run_id": run2}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "没有修补");
    let (st, e) = s.post(REBASE, &rebase, json!({"run_id": run1})).await;
    assert_eq!(
        (st, code(&e), e["error"]["details"]["run_id"].as_str()),
        (StatusCode::CONFLICT, "conflict", Some(run2.as_str())),
        "rebase 也只针对最近一次的运行"
    );
    // 只改审核状态（内容不变）：指纹含编译读到的审核状态，不沿用之前的缓存（回归测试）
    commit(
        s,
        &ids[0],
        "save_draft",
        &["1girl", "solo"],
        Some("general"),
    )
    .await;
    let b3 = build(s, &ds, json!({"target_ids": [t]})).await;
    let run3 = run(&b3, "tags")["run_id"].as_str().unwrap().to_string();
    assert_eq!(output(s, &run3, &ids[0]).await["status"], "skipped");
    let (st, e) = s.post(REBASE, &rebase, json!({"run_id": run3})).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));

    // 丢弃修补：204；404（不存在、目标不存在）
    let ppath = format!("/api/targets/{t}/patches/{}", ids[0]);
    let (st, body) = delete(s, PATCH, &ppath).await;
    assert_eq!((st, body), (StatusCode::NO_CONTENT, Value::Null));
    let (st, _) = delete(s, PATCH, &ppath).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = delete(
        s,
        PATCH,
        &format!("/api/targets/{MISSING}/patches/{}", ids[0]),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 被运行引用、不被目标引用的 profile 不能删除：409（details.run_id）
    let q = profile(s, "q", config(json!({}))).await;
    patch(
        s,
        TARGET,
        &format!("/api/targets/{t}"),
        json!({"profile_id": q["profile_id"]}),
    )
    .await;
    for other in [&ot, &et] {
        let (st, _) = patch(
            s,
            TARGET,
            &format!("/api/targets/{other}"),
            json!({"profile_id": q["profile_id"]}),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st, e) = delete(s, PROFILE, &format!("/api/profiles/{pid}")).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));
    assert!(e["error"]["details"]["run_id"].is_string(), "{e}");

    // 构建列表的游标；删除构建：204；404
    let (st, page) = s.get(BUILDS, &format!("{builds}?limit=2")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(page["items"][0]["seq"], 3);
    let cursor = page["next_cursor"].as_str().unwrap();
    let (st, page) = s
        .get(BUILDS, &format!("{builds}?limit=2&cursor={cursor}"))
        .await;
    assert_eq!(
        (
            st,
            page["items"][0]["seq"].as_u64(),
            page["next_cursor"].is_null()
        ),
        (StatusCode::OK, Some(1), true)
    );
    for bad in ["limit=0", "cursor=zz"] {
        let (st, _) = s.get(BUILDS, &format!("{builds}?{bad}")).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (st, _) = s
        .get(BUILDS, &format!("/api/datasets/{MISSING}/builds"))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = delete(s, BUILD, &bpath).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = delete(s, BUILD, &bpath).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let b4 = build(s, &ds, json!({"target_ids": [t]})).await;
    assert_eq!(b4["seq"], 4, "seq 不复用");
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 读出 zip 的全部文件（名称 → 内容）。
fn unzip(bytes: &[u8]) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut z = zip::ZipArchive::new(Cursor::new(bytes.to_vec())).unwrap();
    let mut out = std::collections::BTreeMap::new();
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        let mut b = Vec::new();
        f.read_to_end(&mut b).unwrap();
        out.insert(f.name().unwrap().to_string(), b);
    }
    out
}

/// 200 的 zip 下载（不是 JSON，不经 `TestServer::send`）：状态码与响应头按契约声明核对并记入覆盖。
async fn zip_download(
    s: &TestServer,
    run: &str,
    query: &str,
) -> (String, std::collections::BTreeMap<String, Vec<u8>>) {
    let res = s
        .req(Method::GET, &format!("/api/runs/{run}/export.zip{query}"))
        .send()
        .await
        .unwrap();
    let status = res.status();
    assert_eq!(status, StatusCode::OK);
    contract().check_response(&Method::GET, ZIP, status, None);
    assert_eq!(res.headers()["content-type"], "application/zip");
    let disposition = res.headers()["content-disposition"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(disposition.starts_with("attachment;"), "{disposition}");
    let bytes = res.bytes().await.unwrap();
    (disposition, unzip(&bytes))
}

/// 导出：根目录、导出到服务器目录（202；400；403 含符号链接逃逸；404；409 非空目录）、记录的列表与详情、export 任务的
/// Job 与结果、zip 下载（200；400；404）。
#[tokio::test]
async fn exports_every_status() {
    let mut server = TestServer::start().await;
    let s = &server;
    let ids = verified_assets(s, "e", 3).await;
    let p = profile(s, "tags", config(json!({}))).await;
    let ds = dataset(s, "导出", &ids).await;
    let t = target(s, &ds, "tags", p["profile_id"].as_str().unwrap(), json!({})).await;
    let b = build(s, &ds, json!({})).await;
    let run1 = run(&b, "tags")["run_id"].as_str().unwrap().to_string();

    let (st, roots) = s.get(EXPORT_ROOTS, EXPORT_ROOTS).await;
    assert_eq!(st, StatusCode::OK);
    let paths: Vec<String> = roots["roots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["path"].as_str().unwrap().to_string())
        .collect();
    let data_exports = dunce::canonicalize(s.data_dir.join("exports")).unwrap();
    assert_eq!(
        paths,
        [
            data_exports.to_string_lossy().into_owned(),
            s.export_root.to_string_lossy().into_owned()
        ]
    );

    // 202：导出到配置的根目录下不存在的子目录（连同中间目录创建）
    let create = format!("/api/runs/{run1}/exports");
    let dir = s.export_root.join("a/b");
    let (st, rec) = s
        .post(EXPORTS_CREATE, &create, json!({"path": dir.to_str().unwrap(), "export": {"exporter": "builtin:folder", "subdir": "10_x"}}))
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{rec}");
    assert_eq!(
        (rec["target"]["name"].as_str(), rec["build"]["seq"].as_u64()),
        (Some("tags"), Some(1))
    );
    assert!(just_created(&rec["status"]), "{rec}");
    let job = s.wait_job(rec["job_id"].as_str().unwrap()).await;
    assert_eq!(job["kind"], "export");
    assert_eq!(
        job["result"],
        json!({"kind": "export", "exported": 2, "skipped": 0, "failed": 0})
    );
    let id = rec["export_id"].as_str().unwrap();
    let (st, rec) = s.get(EXPORT, &format!("/api/exports/{id}")).await;
    assert_eq!(
        (st, rec["status"].as_str(), rec["exported"].as_u64()),
        (StatusCode::OK, Some("done"), Some(2))
    );
    assert_eq!(
        std::fs::read_to_string(dir.join(format!("10_x/{}.txt", ids[0]))).unwrap(),
        "1girl, solo"
    );
    assert!(dir.join(format!("10_x/{}.png", ids[0])).is_file());
    // 默认取目标上的设置；写到 <data>/exports 本身（为空）
    let (st, rec2) = s
        .post(
            EXPORTS_CREATE,
            &create,
            json!({"path": data_exports.to_str().unwrap()}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{rec2}");
    assert_eq!(rec2["export"]["exporter"], "builtin:folder");
    s.wait_job(rec2["job_id"].as_str().unwrap()).await;
    // jsonl
    let jdir = s.export_root.join("j");
    let (st, rec3) = s
        .post(EXPORTS_CREATE, &create, json!({"path": jdir.to_str().unwrap(), "export": {"exporter": "builtin:jsonl", "include_images": false}}))
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    s.wait_job(rec3["job_id"].as_str().unwrap()).await;
    let lines = std::fs::read_to_string(jdir.join("metadata.jsonl")).unwrap();
    assert_eq!(lines.lines().count(), 2, "{lines}");

    // 400：相对路径、subdir 清理后为空、多余字段；403：根目录之外、符号链接逃逸；404；409：非空目录
    for body in [
        json!({"path": "relative/x"}),
        json!({"path": s.export_root.join("c").to_str().unwrap(), "export": {"exporter": "builtin:folder", "subdir": ".."}}),
        json!({"path": s.export_root.join("c").to_str().unwrap(), "x": 1}),
        json!({"path": ""}),
    ] {
        let (st, e) = s.post(EXPORTS_CREATE, &create, body.clone()).await;
        assert_eq!(
            (st, code(&e)),
            (StatusCode::BAD_REQUEST, "invalid_request"),
            "{body}"
        );
    }
    let (st, e) = s
        .post(
            EXPORTS_CREATE,
            &create,
            json!({"path": s.outside.join("x").to_str().unwrap()}),
        )
        .await;
    assert_eq!((st, code(&e)), (StatusCode::FORBIDDEN, "path_not_allowed"));
    let link = s.export_root.join("link");
    if try_symlink(&s.outside, &link) {
        let (st, e) = s
            .post(
                EXPORTS_CREATE,
                &create,
                json!({"path": link.join("new").to_str().unwrap()}),
            )
            .await;
        assert_eq!(
            (st, code(&e)),
            (StatusCode::FORBIDDEN, "path_not_allowed"),
            "符号链接解析后在根目录之外"
        );
    }
    let (st, _) = s
        .post(
            EXPORTS_CREATE,
            &format!("/api/runs/{MISSING}/exports"),
            json!({"path": dir.to_str().unwrap()}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, e) = s
        .post(
            EXPORTS_CREATE,
            &create,
            json!({"path": dir.to_str().unwrap()}),
        )
        .await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::CONFLICT, "conflict"),
        "非空目录"
    );
    std::fs::write(s.export_root.join("file"), b"x").unwrap();
    let (st, _) = s
        .post(
            EXPORTS_CREATE,
            &create,
            json!({"path": s.export_root.join("file").to_str().unwrap()}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "不是目录");

    // 导出记录：列表（数据集筛选、游标）；400；详情 404
    let (st, list) = s
        .get(EXPORTS, &format!("{EXPORTS}?dataset_id={ds}&limit=2"))
        .await;
    assert_eq!(
        (st, list["items"].as_array().unwrap().len()),
        (StatusCode::OK, 2)
    );
    let cursor = list["next_cursor"].as_str().unwrap();
    let (st, list) = s
        .get(EXPORTS, &format!("{EXPORTS}?limit=2&cursor={cursor}"))
        .await;
    assert_eq!(
        (st, list["items"].as_array().unwrap().len()),
        (StatusCode::OK, 1)
    );
    let (st, list) = s
        .get(EXPORTS, &format!("{EXPORTS}?dataset_id={MISSING}"))
        .await;
    assert_eq!(
        (st, list["items"].as_array().unwrap().len()),
        (StatusCode::OK, 0)
    );
    for bad in ["dataset_id=nope", "limit=0", "limit=201", "cursor=zz"] {
        let (st, _) = s.get(EXPORTS, &format!("{EXPORTS}?{bad}")).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (st, _) = s.get(EXPORT, &format!("/api/exports/{MISSING}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // zip：200（目标上的设置、jsonl、参数）；400；404
    let (disposition, files) = zip_download(s, &run1, "").await;
    assert!(disposition.contains("filename*=UTF-8''"), "{disposition}");
    assert!(
        disposition.ends_with("''%E5%AF%BC%E5%87%BA%20#1%20tags.zip"),
        "<数据集名> #<seq> <目标名>.zip：{disposition}"
    );
    let folder: std::collections::BTreeMap<String, Vec<u8>> = ["png", "txt"]
        .iter()
        .flat_map(|ext| ids[..2].iter().map(move |id| format!("{id}.{ext}")))
        .map(|name| {
            let b = std::fs::read(data_exports.join(&name)).unwrap();
            (name, b)
        })
        .collect();
    assert_eq!(files, folder, "zip 的内容与目录导出相同");
    let (_, files) = zip_download(s, &run1, "?exporter=builtin:jsonl&include_images=false").await;
    assert_eq!(files.keys().collect::<Vec<_>>(), ["metadata.jsonl"]);
    assert_eq!(
        String::from_utf8(files["metadata.jsonl"].clone()).unwrap(),
        lines
    );
    let (_, files) = zip_download(
        s,
        &run1,
        "?exporter=builtin:folder&subdir=10_y&caption_extension=.caption&include_images=false",
    )
    .await;
    assert_eq!(files.len(), 2);
    assert!(
        files.contains_key(&format!("10_y/{}.caption", ids[0])),
        "{:?}",
        files.keys()
    );
    // 带 exporter 时参数全部由查询参数给出：目标上有 subdir，查询参数不给 subdir 即没有子目录
    let (st, _) = s
        .json(
            Method::PATCH,
            TARGET,
            &format!("/api/targets/{t}"),
            Some(json!({"export": {"exporter": "builtin:folder", "subdir": "5_t", "caption_extension": ".txt", "include_images": false}})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (_, files) = zip_download(s, &run1, "").await;
    assert!(
        files
            .keys()
            .all(|k| k.starts_with("5_t/") && k.ends_with(".txt")),
        "目标上的设置：{:?}",
        files.keys()
    );
    let (_, files) = zip_download(s, &run1, "?exporter=builtin:folder").await;
    assert_eq!(
        files, folder,
        "该导出器的默认值（没有子目录、.txt、含图片），与目标上的设置无关"
    );
    let zip = format!("/api/runs/{run1}/export.zip");
    for q in [
        "exporter=plugin:x",
        "exporter=builtin:jsonl&subdir=x",
        "include_images=maybe",
        "caption_extension=.md",
        "exporter=builtin:folder&subdir=..",
        // 只给其它参数而不给 exporter
        "subdir=10_y",
        "include_images=false",
        "caption_extension=.caption",
    ] {
        let (st, e) = s.get(ZIP, &format!("{zip}?{q}")).await;
        assert_eq!(
            (st, code(&e)),
            (StatusCode::BAD_REQUEST, "invalid_request"),
            "{q}"
        );
    }
    let (st, _) = s.get(ZIP, &format!("/api/runs/{MISSING}/export.zip")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let _ = t;
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 任务排队时（cpu 类任务不执行）：有进行中的编译任务时删除构建、目标与数据集 409；运行不是 done 时导出与
/// zip 下载 409；未处理的产物 404；取消后运行为 cancelled，构建可以删除。
#[tokio::test]
async fn queued_jobs_block_deletes_and_exports() {
    let mut server = TestServer::start().await;
    let ids = verified_assets(&server, "q", 4).await;
    let p = profile(&server, "tags", config(json!({}))).await;
    let ds = dataset(&server, "排队", &ids).await;
    let t = target(
        &server,
        &ds,
        "tags",
        p["profile_id"].as_str().unwrap(),
        json!({}),
    )
    .await;
    server.set_cpu_slots(0);
    server.restart_with(|_| {}).await;
    let s = &server;
    let (st, b) = s
        .post(BUILDS, &format!("/api/datasets/{ds}/builds"), json!({}))
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let r = run(&b, "tags");
    assert_eq!(r["status"], "queued");
    assert_eq!(
        (
            r["stats"]["members"].as_u64(),
            r["stats"]["processed"].as_u64(),
            r["stats"]["patch_rate"].is_null()
        ),
        (Some(3), Some(0), true)
    );
    let run_id = r["run_id"].as_str().unwrap().to_string();
    let bid = b["build_id"].as_str().unwrap().to_string();
    for (template, path) in [
        (BUILD, format!("/api/builds/{bid}")),
        (TARGET, format!("/api/targets/{t}")),
        (DATASET, format!("/api/datasets/{ds}")),
    ] {
        let (st, e) = delete(s, template, &path).await;
        assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"), "{path}");
    }
    let (st, e) = s
        .post(
            EXPORTS_CREATE,
            &format!("/api/runs/{run_id}/exports"),
            json!({"path": s.export_root.join("x").to_str().unwrap()}),
        )
        .await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::CONFLICT, "conflict"),
        "运行不是 done"
    );
    let (st, _) = s.get(ZIP, &format!("/api/runs/{run_id}/export.zip")).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, pg) = s.get(OUTPUTS, &format!("/api/runs/{run_id}/outputs")).await;
    assert_eq!(
        (st, pg["total"].as_u64()),
        (StatusCode::OK, Some(0)),
        "只包含已处理的资源"
    );
    let (st, _) = s
        .get(OUTPUT, &format!("/api/runs/{run_id}/outputs/{}", ids[0]))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "尚未处理");
    // 取消：运行随之为 cancelled，可以重试（继续处理剩余的项）
    let job = r["job_id"].as_str().unwrap();
    let (st, j) = s
        .post(
            "/api/jobs/{job_id}/cancel",
            &format!("/api/jobs/{job}/cancel"),
            json!({}),
        )
        .await;
    assert_eq!(
        (st, j["retryable"].as_bool()),
        (StatusCode::OK, Some(true)),
        "{j}"
    );
    let b = get_build(s, &bid).await;
    assert_eq!(run(&b, "tags")["status"], "cancelled");
    let (st, _) = delete(s, BUILD, &format!("/api/builds/{bid}")).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 新事件按 `Event` 校验：profiles.changed（新建、新版本、删除）、datasets.changed（新建数据集与目标、引用的 profile
/// 有新版本、成员移入回收站）、builds.changed（编译、修补）。
#[tokio::test]
async fn m3_events_match_the_contract() {
    let mut server = TestServer::start().await;
    let s = &server;
    let ids = verified_assets(s, "ev", 5).await;
    let cookie = s.login().await;
    let mut events = s.events(Some(&cookie)).await.unwrap();
    let has = |want: &'static str, pred: Box<dyn Fn(&Value) -> bool>| {
        move |seen: &[Value]| seen.iter().any(|e| e["type"] == want && pred(e))
    };

    let p = profile(s, "tags", config(json!({}))).await;
    let pid = p["profile_id"].as_str().unwrap().to_string();
    let pid2 = pid.clone();
    events
        .collect_until(has(
            "profiles.changed",
            Box::new(move |e| e["profile_ids"] == json!([pid2.clone()])),
        ))
        .await;
    let ds = dataset(s, "事件", &ids).await;
    let ds2 = ds.clone();
    events
        .collect_until(has(
            "datasets.changed",
            Box::new(move |e| e["dataset_ids"] == json!([ds2.clone()])),
        ))
        .await;
    let t = target(s, &ds, "tags", &pid, json!({})).await;
    events
        .collect_until(has("datasets.changed", Box::new(|_| true)))
        .await;
    // profile 的新版本：profiles.changed 与引用它的数据集的 datasets.changed
    let (st, _) = s
        .post(VERSIONS, &format!("/api/profiles/{pid}/versions"), json!({"config": config(json!({"render": {"format": "tags", "separator": " "}})), "expected_version": 1}))
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let ds3 = ds.clone();
    let seen = events
        .collect_until(has(
            "datasets.changed",
            Box::new(move |e| e["dataset_ids"] == json!([ds3.clone()])),
        ))
        .await;
    assert!(
        seen.iter().any(|e| e["type"] == "profiles.changed"),
        "{seen:?}"
    );
    // 构建：编译任务的进度推送 builds.changed
    let b = build(s, &ds, json!({})).await;
    let bid = b["build_id"].as_str().unwrap().to_string();
    let (ds4, bid2) = (ds.clone(), bid.clone());
    events
        .collect_until(has(
            "builds.changed",
            Box::new(move |e| {
                e["dataset_id"] == ds4.as_str() && e["build_ids"] == json!([bid2.clone()])
            }),
        ))
        .await;
    // 修补：builds.changed 与 datasets.changed
    let run_id = run(&b, "tags")["run_id"].as_str().unwrap().to_string();
    let (st, _) = put_patch(s, &t, &ids[0], &run_id, "x").await;
    assert_eq!(st, StatusCode::OK);
    events
        .collect_until(has("builds.changed", Box::new(|_| true)))
        .await;
    // 成员移入回收站：datasets.changed
    let (st, _) = s
        .post(
            "/api/assets/trash",
            "/api/assets/trash",
            json!({"selection": {"kind": "ids", "ids": [ids[1]]}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let ds5 = ds.clone();
    events
        .collect_until(has(
            "datasets.changed",
            Box::new(move |e| e["dataset_ids"] == json!([ds5.clone()])),
        ))
        .await;
    // 删除 profile（没有引用的）
    let q = profile(s, "q", config(json!({}))).await;
    let qid = q["profile_id"].as_str().unwrap().to_string();
    let (st, _) = delete(s, PROFILE, &format!("/api/profiles/{qid}")).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let q2 = qid.clone();
    events
        .collect_until(has(
            "profiles.changed",
            Box::new(move |e| e["profile_ids"] == json!([q2.clone()])),
        ))
        .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(events);
    server.stop().await;
}

/// 同一目录的并发导出：与 queued 的导出路径相同、是它的上级或下级时 409（details.export_id），不留下
/// 目录；根目录之外的路径一律 403、不返回其它信息；根目录之内不是目录 409。
#[tokio::test]
async fn concurrent_exports_and_path_errors() {
    let mut server = TestServer::start().await;
    let ids = verified_assets(&server, "cx", 6).await;
    let p = profile(&server, "tags", config(json!({}))).await;
    let ds = dataset(&server, "并发导出", &ids).await;
    target(
        &server,
        &ds,
        "tags",
        p["profile_id"].as_str().unwrap(),
        json!({}),
    )
    .await;
    let b = build(&server, &ds, json!({})).await;
    let run_id = run(&b, "tags")["run_id"].as_str().unwrap().to_string();
    server.set_cpu_slots(0);
    server.restart_with(|_| {}).await;
    let s = &server;
    let run_ref = run_id.as_str();
    let create = |path: String| async move {
        s.post(
            EXPORTS_CREATE,
            &format!("/api/runs/{run_ref}/exports"),
            json!({"path": path}),
        )
        .await
    };
    let root = s.export_root.clone();
    let at = |rel: &str| root.join(rel).to_string_lossy().into_owned();
    let (st, a) = create(at("same/inner")).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{a}");
    let a_id = a["export_id"].as_str().unwrap().to_string();
    for rel in ["same/inner", "same", "same/inner/deeper"] {
        let (st, e) = create(at(rel)).await;
        assert_eq!(
            (st, code(&e), e["error"]["details"]["export_id"].as_str()),
            (StatusCode::CONFLICT, "conflict", Some(a_id.as_str())),
            "{rel}"
        );
    }
    assert!(!root.join("same/inner/deeper").exists(), "冲突时不留下目录");
    let (st, _) = create(at("elsewhere")).await;
    assert_eq!(st, StatusCode::ACCEPTED);
    // 根目录之外：一律 403，不读也不报告那里有什么
    for outside in [
        s.outside.join("missing/deeper"),
        s.outside.clone(),
        root.join("../outside-sibling"),
        // 平台上真实存在、明显在导出根目录之外的绝对路径（Windows 上没有盘符的路径不是绝对路径，会是 400）
        std::path::PathBuf::from(if cfg!(windows) {
            r"C:\Windows\System32"
        } else {
            "/proc/1/root/etc"
        }),
    ] {
        let (st, e) = create(outside.to_string_lossy().into_owned()).await;
        assert_eq!(
            (st, code(&e)),
            (StatusCode::FORBIDDEN, "path_not_allowed"),
            "{}",
            outside.display()
        );
    }
    // 根目录之内：不是目录 409
    write(&root.join("a-file"), b"x");
    let (st, e) = create(at("a-file")).await;
    assert_eq!((st, code(&e)), (StatusCode::CONFLICT, "conflict"));
    let (st, e) = create(at("a-file/below")).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "根目录之内无法使用的路径：{e}");
    // 新建之后、执行之前导出目录被换成指向根目录之外的符号链接：任务开始时再检查，失败，不写到外面
    let elsewhere = s.outside.join("swap-target");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let swapped = std::fs::remove_dir(root.join("same/inner")).is_ok()
        && try_symlink(&elsewhere, &root.join("same/inner"));
    let job = a["job_id"].as_str().unwrap().to_string();
    server.set_cpu_slots(TestServer::default_cpu_slots());
    server.restart_with(|_| {}).await;
    let s = &server;
    let j = s.wait_job(&job).await;
    if swapped {
        assert_eq!(j["status"], "failed", "{j}");
        assert_eq!(
            std::fs::read_dir(&elsewhere).unwrap().count(),
            0,
            "没有写到根目录之外"
        );
    }
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}
