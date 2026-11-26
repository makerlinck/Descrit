//! M3 场景（真实 SQLite，经 HTTP）：端到端的编译（B3 的语义在 SQLite 上的复核）、缓存与强制重编译（B6）、修补与
//! patch_stale（B7）、预览、漏斗与对比（B8）。每个场景结束时核对计数与不变量（`assert_counts_consistent`）。

mod common;
mod m3;

use std::collections::BTreeMap;

use common::*;
use m3::*;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

/// 一个小的资源库：4 张图，3 张提交了基准（2 张 verified、1 张草稿），实体 alice（身份词条 alice，固有属性
/// blue_eyes），弃用的 old_smile → smile。
struct Library {
    assets: Vec<String>,
    alice: String,
    terms: BTreeMap<&'static str, i64>,
}

async fn library(s: &TestServer) -> Library {
    let assets = import(s, "lib", 4, 1).await;
    let mut terms = BTreeMap::new();
    for (name, cat) in [
        ("1girl", "general"),
        ("long_hair", "general"),
        ("alice", "character"),
        ("blue_eyes", "general"),
        ("signature", "meta"),
        ("smile", "general"),
        ("old_smile", "general"),
        ("kept_(tag)", "general"),
    ] {
        terms.insert(name, term(s, name, cat).await);
    }
    let alice = entity(s, "Alice", &[terms["alice"]], &[terms["blue_eyes"]]).await;
    commit(
        s,
        &assets[0],
        "verify",
        &[
            "1girl",
            "alice",
            "blue_eyes",
            "long_hair",
            "signature",
            "kept_(tag)",
        ],
        Some("general"),
    )
    .await;
    commit(s, &assets[1], "verify", &["1girl", "old_smile"], None).await;
    commit(s, &assets[2], "save_draft", &["1girl"], Some("general")).await;
    patch_term(
        s,
        terms["old_smile"],
        json!({"deprecated": true, "replaced_by": terms["smile"]}),
    )
    .await;
    Library {
        assets,
        alice,
        terms,
    }
}

async fn lora_profile(s: &TestServer) -> String {
    let (st, presets) = s.get(PRESETS, PRESETS).await;
    assert_eq!(st, StatusCode::OK);
    let lora = presets["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["preset_id"] == "character_lora")
        .unwrap()["config"]
        .clone();
    profile(s, "角色 LoRA", lora).await["profile_id"]
        .as_str()
        .unwrap()
        .to_string()
}

/// 端到端：预设 → 目标 → 漏斗 → 预览 → 构建 → 产物与追踪；不改任何东西再建一次全部命中缓存、产物相同；强制
/// 重编译不读缓存、产物仍相同；改一个实体的固有属性只改变相关资源的指纹。
#[tokio::test]
async fn compile_end_to_end_on_sqlite() {
    let mut server = TestServer::start().await;
    let s = &server;
    let lib = library(s).await;
    let profile = lora_profile(s).await;
    let ds = dataset(s, "角色数据集", &lib.assets).await;
    let t = target(
        s,
        &ds,
        "lora",
        &profile,
        json!({"entity": lib.alice, "trigger": "alice_v1"}),
    )
    .await;

    // 漏斗：只读基准的列
    let (st, f) = s.get(FUNNEL, &format!("/api/datasets/{ds}/funnel")).await;
    assert_eq!(st, StatusCode::OK, "{f}");
    assert_eq!(f["members"], 4);
    let tf = &f["targets"][0];
    assert_eq!(
        (
            tf["state_ok"].as_u64(),
            tf["rating_ok"].as_u64(),
            tf["admitted"].as_u64()
        ),
        (Some(2), Some(2), Some(2))
    );

    // 预览：用当前修订编译，结果写入缓存
    let (st, p) = s
        .post(
            PREVIEW,
            &format!("/api/datasets/{ds}/preview"),
            json!({"target_id": t}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert_eq!(
        (
            p["candidates"].as_u64(),
            p["samples"].as_array().unwrap().len()
        ),
        (Some(4), 4)
    );
    assert_eq!(p["skipped"]["review_state"], 2, "{p}");
    let sample = |id: &str| -> Value {
        p["samples"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["asset_id"] == id)
            .unwrap()["trace"]
            .clone()
    };
    let a0 = sample(&lib.assets[0]);
    assert_eq!(
        a0["text"],
        "alice_v1, 1girl, long hair, signature, kept (tag)"
    );
    let deleted: Vec<&str> = a0["tags"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| !t["deleted_by"].as_array().unwrap().is_empty())
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(deleted, ["alice", "blue_eyes"], "身份词条与固有属性");
    assert_eq!(a0["inserted"][0]["token"], "alice_v1");
    let a1 = sample(&lib.assets[1]);
    assert_eq!(a1["text"], "alice_v1, 1girl, smile");
    assert_eq!(
        a1["tags"][1]["renamed"][0],
        json!({"reason": "deprecated", "from": "old_smile", "to": "smile"})
    );
    assert_eq!(sample(&lib.assets[2])["skip_reason"], "review_state");

    // 构建
    let b1 = build(s, &ds, json!({"label": "first"})).await;
    let r1 = run(&b1, "lora");
    assert_eq!(r1["status"], "done", "{b1}");
    let st1 = &r1["stats"];
    assert_eq!(
        (st1["ok"].as_u64(), st1["skipped"]["review_state"].as_u64()),
        (Some(2), Some(2)),
        "{st1}"
    );
    assert_eq!(st1["cache_hits"], 4, "预览写入了缓存（含跳过的）：{st1}");
    assert_eq!(st1["patch_rate"], 0.0);
    let run1 = r1["run_id"].as_str().unwrap();
    let t1 = texts(s, run1).await;
    assert_eq!(
        t1[&lib.assets[0]].as_deref(),
        Some("alice_v1, 1girl, long hair, signature, kept (tag)")
    );
    let d = output(s, run1, &lib.assets[0]).await;
    assert_eq!(
        (d["cache_hit"].as_bool(), d["patch_record"].is_null()),
        (Some(true), true)
    );
    assert_eq!(d["trace"], a0, "预览与产物详情的追踪相同");
    let fp0 = d["input_fingerprint"].as_str().unwrap().to_string();

    // 不改任何东西再建一次：全部命中缓存、产物相同
    let b2 = build(s, &ds, json!({})).await;
    let r2 = run(&b2, "lora");
    assert_eq!(r2["stats"]["cache_hits"], 4);
    assert_eq!(texts(s, r2["run_id"].as_str().unwrap()).await, t1);
    assert_eq!(b2["seq"], 2);
    // 强制重编译：不读缓存、产物仍相同
    let b3 = build(s, &ds, json!({"force": true})).await;
    let r3 = run(&b3, "lora");
    assert_eq!(r3["stats"]["cache_hits"], 0);
    assert!(r3["force"].as_bool().unwrap());
    assert_eq!(texts(s, r3["run_id"].as_str().unwrap()).await, t1);

    // 改实体的固有属性：只有含有相关词条的资源的指纹变化
    let (st, e) = s
        .json(
            Method::PATCH,
            "/api/entities/{entity_id}",
            &format!("/api/entities/{}", lib.alice),
            Some(json!({"intrinsics": [lib.terms["blue_eyes"], lib.terms["long_hair"]]})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{e}");
    let b4 = build(s, &ds, json!({})).await;
    let run4 = run(&b4, "lora")["run_id"].as_str().unwrap().to_string();
    assert_eq!(
        run(&b4, "lora")["stats"]["cache_hits"],
        3,
        "a1、a2、a3 命中"
    );
    let d4 = output(s, &run4, &lib.assets[0]).await;
    assert_ne!(d4["input_fingerprint"], fp0);
    assert_eq!(d4["text"], "alice_v1, 1girl, signature, kept (tag)");
    let a1_fp = |o: &Value| o["input_fingerprint"].clone();
    assert_eq!(
        a1_fp(&output(s, &run4, &lib.assets[1]).await),
        a1_fp(&output(s, run1, &lib.assets[1]).await)
    );

    // 对比：成员不变；产物 1 个变化、1 个相同（跳过的两个不计入）
    let (st, c) = s
        .get(
            COMPARE,
            &format!("/api/builds/{}/compare", b4["build_id"].as_str().unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert_eq!(c["against"]["seq"], 3);
    assert_eq!(
        c["members"],
        json!({"added": 0, "removed": 0, "revised": 0, "unchanged": 4})
    );
    let tc = &c["targets"][0];
    assert_eq!(
        (
            tc["added"].as_u64(),
            tc["removed"].as_u64(),
            tc["changed"].as_u64(),
            tc["unchanged"].as_u64()
        ),
        (Some(0), Some(0), Some(1), Some(1)),
        "{c}"
    );
    let (st, oc) = s
        .get(
            RUN_COMPARE,
            &format!(
                "/api/runs/{run4}/compare?against={}",
                r3["run_id"].as_str().unwrap()
            ),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{oc}");
    assert_eq!(oc["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        oc["items"][0]["against_text"],
        "alice_v1, 1girl, long hair, signature, kept (tag)"
    );
    // 修补改变了产物：对比随之更新（对比的缓存按两次运行的 revision）
    let changed = oc["items"][0]["asset_id"].as_str().unwrap().to_string();
    let same = outputs(s, &run4, "")
        .await
        .into_iter()
        .find(|o| o["status"] == "ok" && o["asset_id"] != changed.as_str())
        .unwrap();
    let (st, _) = put_patch(
        s,
        tc["target_id"].as_str().unwrap(),
        same["asset_id"].as_str().unwrap(),
        &run4,
        "patched",
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (_, c) = s
        .get(
            COMPARE,
            &format!("/api/builds/{}/compare", b4["build_id"].as_str().unwrap()),
        )
        .await;
    assert_eq!(
        (
            c["targets"][0]["changed"].as_u64(),
            c["targets"][0]["unchanged"].as_u64()
        ),
        (Some(2), Some(0)),
        "{c}"
    );
    let (_, oc) = s
        .get(
            RUN_COMPARE,
            &format!(
                "/api/runs/{run4}/compare?against={}&limit=1",
                r3["run_id"].as_str().unwrap()
            ),
        )
        .await;
    let cursor = oc["next_cursor"].as_str().unwrap().to_string();
    let (_, rest) = s
        .get(
            RUN_COMPARE,
            &format!(
                "/api/runs/{run4}/compare?against={}&cursor={cursor}",
                r3["run_id"].as_str().unwrap()
            ),
        )
        .await;
    let mut texts: Vec<&str> = oc["items"]
        .as_array()
        .unwrap()
        .iter()
        .chain(rest["items"].as_array().unwrap())
        .map(|i| i["text"].as_str().unwrap())
        .collect();
    texts.sort();
    assert!(texts.contains(&"patched"), "{texts:?}");
    assert_eq!(texts.len(), 2);

    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 修补（B7）：写入条件；之后的运行指纹相同时应用；基准修改后过期、问题打开；rebase 与丢弃后问题自动解决；
/// 忽略后条件消失保持 dismissed、再出现时开新问题；修补率。
#[tokio::test]
async fn patches_and_patch_stale_on_sqlite() {
    let mut server = TestServer::start().await;
    let s = &server;
    let lib = library(s).await;
    let p = profile(s, "tags", config(json!({}))).await;
    let ds = dataset(s, "修补", &lib.assets).await;
    let t = target(s, &ds, "tags", p["profile_id"].as_str().unwrap(), json!({})).await;
    let b1 = build(s, &ds, json!({})).await;
    let run1 = run(&b1, "tags")["run_id"].as_str().unwrap().to_string();
    let a0 = &lib.assets[0];
    let a2 = &lib.assets[2];

    // 写入条件：运行不是该目标的 400、产物不存在 404、跳过的 409
    let (st, e) = put_patch(s, &t, a0, MISSING, "x").await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_request"))
    );
    let (st, _) = put_patch(s, &t, a2, &run1, "x").await;
    assert_eq!(st, StatusCode::CONFLICT, "草稿被跳过");
    let missing_asset = "f".repeat(64);
    let (st, _) = put_patch(s, &t, &missing_asset, &run1, "x").await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, too_long) = put_patch(s, &t, a0, &run1, &"字".repeat(21846)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{too_long}");

    let (st, patch) = put_patch(s, &t, a0, &run1, "1girl, custom").await;
    assert_eq!(st, StatusCode::OK, "{patch}");
    assert_eq!(
        (patch["stale"].as_bool(), patch["run_id"].as_str()),
        (Some(false), Some(run1.as_str()))
    );
    let o = output(s, &run1, a0).await;
    assert_eq!(
        (
            o["status"].as_str(),
            o["patch"].as_str(),
            o["text"].as_str()
        ),
        (Some("patched"), Some("applied"), Some("1girl, custom"))
    );
    assert_ne!(o["compiled_text"], o["text"]);
    let b1 = get_build(s, b1["build_id"].as_str().unwrap()).await;
    assert_eq!(run(&b1, "tags")["stats"]["patched"], 1);
    assert_eq!(run(&b1, "tags")["stats"]["patch_rate"], 0.5);

    // 之后的运行指纹相同：应用修补
    let b2 = build(s, &ds, json!({})).await;
    let run2 = run(&b2, "tags")["run_id"].as_str().unwrap().to_string();
    assert_eq!(output(s, &run2, a0).await["status"], "patched");
    assert!(issues_of(s, "patch_stale", "open").await.is_empty());

    // 基准修改后过期：产物为编译结果、patch_stale 问题打开
    commit(s, a0, "verify", &["1girl", "smile"], Some("general")).await;
    let b3 = build(s, &ds, json!({})).await;
    let run3 = run(&b3, "tags")["run_id"].as_str().unwrap().to_string();
    let o3 = output(s, &run3, a0).await;
    assert_eq!(
        (
            o3["status"].as_str(),
            o3["patch"].as_str(),
            o3["text"].as_str()
        ),
        (Some("ok"), Some("stale"), Some("1girl, smile"))
    );
    assert_eq!(run(&b3, "tags")["stats"]["patch_stale"], 1);
    let open = issues_of(s, "patch_stale", "open").await;
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0]["run"]["run_id"], run3.as_str());
    assert_eq!(open[0]["target"]["name"], "tags");
    let (st, list) = s
        .get(PATCHES, &format!("/api/targets/{t}/patches?stale=true"))
        .await;
    assert_eq!(
        (st, list["items"].as_array().unwrap().len()),
        (StatusCode::OK, 1)
    );
    // 更早的构建不变
    assert_eq!(output(s, &run1, a0).await["status"], "patched");

    // rebase：不再过期，问题自动解决
    let (st, rb) = s
        .post(
            REBASE,
            &format!("/api/targets/{t}/patches/{a0}/rebase"),
            json!({"run_id": run3}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{rb}");
    assert_eq!(rb["stale"], false);
    assert_eq!(output(s, &run3, a0).await["status"], "patched");
    let resolved = issues_of(s, "patch_stale", "resolved").await;
    assert_eq!(
        (resolved.len(), resolved[0]["resolved_by"].as_str()),
        (1, Some("system"))
    );

    // 再次过期 → 忽略 → 丢弃（条件消失，保持 dismissed）→ 再写入并过期时开新问题
    commit(
        s,
        a0,
        "verify",
        &["1girl", "smile", "long_hair"],
        Some("general"),
    )
    .await;
    let b4 = build(s, &ds, json!({})).await;
    let run4 = run(&b4, "tags")["run_id"].as_str().unwrap().to_string();
    let open = issues_of(s, "patch_stale", "open").await;
    assert_eq!(open.len(), 1);
    let issue = open[0]["issue_id"].as_str().unwrap().to_string();
    let (st, _) = s
        .post(
            "/api/issues/dismiss",
            "/api/issues/dismiss",
            json!({"selection": {"kind": "ids", "ids": [issue]}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = s
        .json(
            Method::DELETE,
            PATCH,
            &format!("/api/targets/{t}/patches/{a0}"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let dismissed = issues_of(s, "patch_stale", "dismissed").await;
    assert_eq!(dismissed.len(), 1, "条件消失后保持 dismissed");
    // 丢弃：应用过它的产物保持历史（patched、applied、当时的文本），修补在其中过期的产物改为 none
    let o4 = output(s, &run4, a0).await;
    assert_eq!(
        (
            o4["status"].as_str(),
            o4["patch"].as_str(),
            o4["patch_record"].clone()
        ),
        (Some("ok"), Some("none"), Value::Null),
        "{o4}"
    );
    assert_eq!(
        run(
            &get_build(s, b4["build_id"].as_str().unwrap()).await,
            "tags"
        )["stats"]["patch_stale"],
        0
    );
    let o3 = output(s, &run3, a0).await;
    assert_eq!(
        (
            o3["status"].as_str(),
            o3["patch"].as_str(),
            o3["text"].as_str()
        ),
        (Some("patched"), Some("applied"), Some("1girl, custom"))
    );
    let (st, _) = put_patch(s, &t, a0, &run4, "custom again").await;
    assert_eq!(st, StatusCode::OK);
    commit(s, a0, "verify", &["1girl"], Some("general")).await;
    build(s, &ds, json!({})).await;
    let open = issues_of(s, "patch_stale", "open").await;
    assert_eq!(open.len(), 1);
    assert_ne!(open[0]["issue_id"], issue.as_str(), "再出现时开新问题");
    let (st, stats) = s.get("/api/issues/stats", "/api/issues/stats").await;
    assert_eq!(
        (st, stats["open_by_kind"]["patch_stale"].as_u64()),
        (StatusCode::OK, Some(1))
    );
    let (st, d) = s.get(DATASET, &format!("/api/datasets/{ds}")).await;
    assert_eq!(
        (st, d["open_patch_stale"].as_u64()),
        (StatusCode::OK, Some(1))
    );

    // 删除目标：修补随之删除，问题自动解决并保留打开时的快照
    let (st, _) = s
        .json(Method::DELETE, TARGET, &format!("/api/targets/{t}"), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let resolved = issues_of(s, "patch_stale", "resolved").await;
    assert_eq!(resolved.len(), 2);
    assert!(
        resolved
            .iter()
            .all(|i| i["target"]["name"] == "tags" && i["dataset"]["name"] == "修补")
    );

    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}
