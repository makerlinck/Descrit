//! M3 测试的公共部分：准备资源、词条与基准，新建 profile、数据集、目标与构建，等待编译完成。

#![allow(dead_code)]

use std::collections::BTreeSet;

use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use crate::common::*;

pub const PROFILES: &str = "/api/profiles";
pub const PROFILE: &str = "/api/profiles/{profile_id}";
pub const VERSIONS: &str = "/api/profiles/{profile_id}/versions";
pub const VERSION: &str = "/api/profiles/{profile_id}/versions/{version}";
pub const PRESETS: &str = "/api/profiles/presets";
pub const DATASETS: &str = "/api/datasets";
pub const DATASET: &str = "/api/datasets/{dataset_id}";
pub const MEMBERS_ADD: &str = "/api/datasets/{dataset_id}/members/add";
pub const MEMBERS_REMOVE: &str = "/api/datasets/{dataset_id}/members/remove";
pub const FUNNEL: &str = "/api/datasets/{dataset_id}/funnel";
pub const TARGETS: &str = "/api/datasets/{dataset_id}/targets";
pub const TARGET: &str = "/api/targets/{target_id}";
pub const PREVIEW: &str = "/api/datasets/{dataset_id}/preview";
pub const BUILDS: &str = "/api/datasets/{dataset_id}/builds";
pub const BUILD: &str = "/api/builds/{build_id}";
pub const RUNS: &str = "/api/builds/{build_id}/runs";
pub const OUTPUTS: &str = "/api/runs/{run_id}/outputs";
pub const OUTPUT: &str = "/api/runs/{run_id}/outputs/{asset_id}";
pub const COMPARE: &str = "/api/builds/{build_id}/compare";
pub const COMPARE_MEMBERS: &str = "/api/builds/{build_id}/compare/members";
pub const RUN_COMPARE: &str = "/api/runs/{run_id}/compare";
pub const PATCHES: &str = "/api/targets/{target_id}/patches";
pub const PATCH: &str = "/api/targets/{target_id}/patches/{asset_id}";
pub const REBASE: &str = "/api/targets/{target_id}/patches/{asset_id}/rebase";
pub const EXPORT_ROOTS: &str = "/api/exports/roots";
pub const EXPORTS_CREATE: &str = "/api/runs/{run_id}/exports";
pub const ZIP: &str = "/api/runs/{run_id}/export.zip";
pub const EXPORTS: &str = "/api/exports";
pub const EXPORT: &str = "/api/exports/{export_id}";
pub const MISSING: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

/// `n` 张新图片导入后的资源，按 asset_id 排序。
pub async fn import(s: &TestServer, dir: &str, n: u8, seed: u8) -> Vec<String> {
    for i in 0..n {
        write(
            &s.import_root.join(format!("{dir}/{i:02}.png")),
            &png(20 + u32::from(i), 16, seed.wrapping_add(i)),
        );
    }
    let all = |list: Vec<Value>| -> BTreeSet<String> {
        list.iter()
            .map(|a| a["asset_id"].as_str().unwrap().to_string())
            .collect()
    };
    let before = all(s.assets(json!({"status": "active"})).await)
        .union(&all(s.assets(json!({"status": "trashed"})).await))
        .cloned()
        .collect::<BTreeSet<_>>();
    let job = s.import_dir(&s.import_root.join(dir)).await;
    assert_eq!(job["result"]["added"], u64::from(n), "{job}");
    all(s.assets(json!({})).await)
        .difference(&before)
        .cloned()
        .collect()
}

/// 新建词条，返回 term_id。
pub async fn term(s: &TestServer, name: &str, category: &str) -> i64 {
    let (st, t) = s
        .post(
            "/api/terms",
            "/api/terms",
            json!({"name": name, "category": category}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    t["term_id"].as_i64().unwrap()
}

pub async fn patch_term(s: &TestServer, id: i64, body: Value) {
    let (st, t) = s
        .json(
            Method::PATCH,
            "/api/terms/{term_id}",
            &format!("/api/terms/{id}"),
            Some(body),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{t}");
}

pub async fn baseline(s: &TestServer, asset: &str) -> Value {
    let (st, b) = s
        .get(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{asset}/baseline"),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    b
}

/// 人工提交：`action` 为 verify 或 save_draft，内容为这些词条与分级。
pub async fn commit(
    s: &TestServer,
    asset: &str,
    action: &str,
    tags: &[&str],
    rating: Option<&str>,
) {
    commit_content(
        s,
        asset,
        action,
        json!({"tags": tags, "nl": null, "nl_links": [], "rating": rating, "items": []}),
    )
    .await;
}

pub async fn commit_content(s: &TestServer, asset: &str, action: &str, content: Value) {
    let revision = baseline(s, asset).await["revision"].clone();
    let (st, r) = s
        .post(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{asset}/baseline"),
            json!({"action": action, "expected_revision": revision, "content": content}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
}

/// 新建实体（character），返回 entity_id。
pub async fn entity(s: &TestServer, name: &str, identity: &[i64], intrinsics: &[i64]) -> String {
    let (st, e) = s
        .post(
            "/api/entities",
            "/api/entities",
            json!({"kind": "character", "name": name, "terms": identity, "intrinsics": intrinsics}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{e}");
    e["entity_id"].as_str().unwrap().to_string()
}

/// 最小的合法配置，再合并 `extra` 的顶层字段。
pub fn config(extra: Value) -> Value {
    let mut base = json!({
        "schema": "descrit.profile.v1",
        "admission": {"review_states": ["sampled", "verified"], "require": ["tags"]},
        "render": {"format": "tags"},
    });
    for (k, v) in extra.as_object().unwrap() {
        base[k] = v.clone();
    }
    base
}

pub async fn profile(s: &TestServer, name: &str, config: Value) -> Value {
    let (st, p) = s
        .post(PROFILES, PROFILES, json!({"name": name, "config": config}))
        .await;
    assert_eq!(st, StatusCode::CREATED, "{p}");
    p
}

/// 新建数据集，成员为 `ids`（为空时不带 selection，新建空数据集）。
pub async fn dataset(s: &TestServer, name: &str, ids: &[String]) -> String {
    let body = if ids.is_empty() {
        json!({"name": name})
    } else {
        json!({"name": name, "selection": {"kind": "ids", "ids": ids}})
    };
    let (st, d) = s.post(DATASETS, DATASETS, body).await;
    assert_eq!(st, StatusCode::CREATED, "{d}");
    d["dataset_id"].as_str().unwrap().to_string()
}

pub async fn target(
    s: &TestServer,
    dataset: &str,
    name: &str,
    profile: &str,
    bindings: Value,
) -> String {
    let (st, t) = s
        .post(
            TARGETS,
            &format!("/api/datasets/{dataset}/targets"),
            json!({"name": name, "profile_id": profile, "bindings": bindings}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    t["target_id"].as_str().unwrap().to_string()
}

/// 新建构建并等待全部运行结束，返回构建。
pub async fn build(s: &TestServer, dataset: &str, body: Value) -> Value {
    let (st, b) = s
        .post(BUILDS, &format!("/api/datasets/{dataset}/builds"), body)
        .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    wait_build(s, b["build_id"].as_str().unwrap()).await
}

pub async fn get_build(s: &TestServer, id: &str) -> Value {
    let (st, b) = s.get(BUILD, &format!("/api/builds/{id}")).await;
    assert_eq!(st, StatusCode::OK, "{b}");
    b
}

/// 等待构建的全部运行结束（任务结束），返回构建。
pub async fn wait_build(s: &TestServer, id: &str) -> Value {
    let b = get_build(s, id).await;
    for r in b["runs"].as_array().unwrap() {
        s.wait_job(r["job_id"].as_str().unwrap()).await;
    }
    get_build(s, id).await
}

/// 运行（按目标名）。
pub fn run<'a>(build: &'a Value, target_name: &str) -> &'a Value {
    build["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["target_name"] == target_name)
        .unwrap_or_else(|| panic!("no run for {target_name}: {build}"))
}

/// 运行的全部产物（逐页取完）。
pub async fn outputs(s: &TestServer, run: &str, query: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut path = format!("/api/runs/{run}/outputs?limit=2{query}");
        if let Some(c) = &cursor {
            path.push_str(&format!("&cursor={c}"));
        }
        let (st, page) = s.get(OUTPUTS, &path).await;
        assert_eq!(st, StatusCode::OK, "{page}");
        out.extend(page["items"].as_array().unwrap().iter().cloned());
        match page["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_string()),
            None => return out,
        }
    }
}

pub async fn output(s: &TestServer, run: &str, asset: &str) -> Value {
    let (st, o) = s
        .get(OUTPUT, &format!("/api/runs/{run}/outputs/{asset}"))
        .await;
    assert_eq!(st, StatusCode::OK, "{o}");
    o
}

/// 产物文本（asset_id → text）。
pub async fn texts(
    s: &TestServer,
    run: &str,
) -> std::collections::BTreeMap<String, Option<String>> {
    outputs(s, run, "")
        .await
        .into_iter()
        .map(|o| {
            (
                o["asset_id"].as_str().unwrap().to_string(),
                o["text"].as_str().map(str::to_string),
            )
        })
        .collect()
}

/// 修补与 rebase 的请求。
pub async fn put_patch(
    s: &TestServer,
    target: &str,
    asset: &str,
    run: &str,
    text: &str,
) -> (StatusCode, Value) {
    s.json(
        Method::PUT,
        PATCH,
        &format!("/api/targets/{target}/patches/{asset}"),
        Some(json!({"run_id": run, "text": text})),
    )
    .await
}

/// 当前的问题（全部状态）中这一类型的。
pub async fn issues_of(s: &TestServer, kind: &str, status: &str) -> Vec<Value> {
    let (st, page) = s
        .get(
            "/api/issues",
            &format!("/api/issues?kind={kind}&status={status}&limit=500"),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    page["items"].as_array().unwrap().clone()
}
