//! 契约测试：带区域定位与画面描述的标注任务。LLM 与区域提供方指向本机的 mock 服务器（descrit-llm 的 mock），
//! 经真实的 HTTP 客户端访问，不访问任何真实服务；响应体按契约 schema 校验。

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use descrit_app::testing::{FakeModels, TEST_MODEL};
use descrit_llm::mock::{MockLlm, MockRegion, RegionScenario};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const ANNOTATE: &str = "/api/annotate";
const LLM_ONE: &str = "/api/llm/providers/{name}";
const REGION_ONE: &str = "/api/region/providers/{name}";
const CREDENTIAL: &str = "/api/credentials/{name}";
const SETTINGS: &str = "/api/settings";
const PROPOSALS: &str = "/api/assets/{asset_id}/proposals";
const BASELINE: &str = "/api/assets/{asset_id}/baseline";
const CANCEL: &str = "/api/jobs/{job_id}/cancel";
const RETRY: &str = "/api/jobs/{job_id}/retry";

const LLM_ID: &str = "llm:local/m";
const REGION_ID: &str = "region:la";

/// 假的推理端口；出站请求不经代理（CI 的环境变量中可能有代理设置；mock 在本机）。
async fn server() -> TestServer {
    TestServer::start_with(Options {
        models: Some(Arc::new(FakeModels::default())),
        fetch: descrit_runtime::FetchSettings {
            proxy: descrit_net::ProxySetting::Disabled,
            ..Default::default()
        },
        ..Options::default()
    })
    .await
}

/// 导入 n 张图，返回按标题排序的 asset_id。
async fn seed(s: &TestServer, n: u8) -> Vec<String> {
    for i in 0..n {
        write(
            &s.import_root.join(format!("m4/{i:02}.png")),
            &png(64 + u32::from(i), 48, 100 + i),
        );
    }
    let job = s.import_dir(&s.import_root.join("m4")).await;
    assert_eq!(job["result"]["added"], u64::from(n), "{job}");
    let mut assets = s.assets(json!({})).await;
    assets.sort_by_key(|a| a["title"].as_str().unwrap().to_string());
    assets
        .iter()
        .map(|a| a["asset_id"].as_str().unwrap().to_string())
        .collect()
}

/// LLM 提供方 `local`，一个 key 为 `m` 的模型。
async fn llm_provider(s: &TestServer, mock: &MockLlm, model: &str, concurrency: u32) {
    let (st, v) = s
        .json(
            Method::PUT,
            LLM_ONE,
            "/api/llm/providers/local",
            Some(json!({
                "protocol": "openai",
                "base_url": mock.openai_base_url(),
                "concurrency": concurrency,
                "timeout_seconds": 30,
                "models": [{"key": "m", "model": model}]
            })),
        )
        .await;
    assert!(st.is_success(), "{v}");
}

async fn region_provider(s: &TestServer, base_url: String, credential: Option<&str>) {
    let (st, v) = s
        .json(
            Method::PUT,
            REGION_ONE,
            "/api/region/providers/la",
            Some(json!({"base_url": base_url, "credential": credential, "timeout_seconds": 30})),
        )
        .await;
    assert!(st.is_success(), "{v}");
}

fn tagger() -> Value {
    json!({"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL})
}

fn region(fixed: &[&str]) -> Value {
    json!({"type": "region", "provider": REGION_ID, "queries": {"fixed": fixed}})
}

fn description() -> Value {
    json!({"type": "description", "provider": LLM_ID})
}

async fn annotate(s: &TestServer, ids: &[String], runs: Vec<Value>) -> (StatusCode, Value) {
    s.post(
        ANNOTATE,
        ANNOTATE,
        json!({"selection": {"kind": "ids", "ids": ids}, "runs": runs}),
    )
    .await
}

async fn job_action(s: &TestServer, template: &str, id: &str, action: &str) -> StatusCode {
    let (st, v) = s
        .json(
            Method::POST,
            template,
            &format!("/api/jobs/{id}/{action}"),
            None,
        )
        .await;
    assert!(st.is_success(), "{action} {v}");
    st
}

/// 等待条件成立（至多 10 秒）。
async fn eventually(what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn acquisition_autofills_items_and_nl() {
    let mut server = server().await;
    let s = &server;
    let llm = MockLlm::start().unwrap();
    let mock_region = MockRegion::start().unwrap();
    llm_provider(s, &llm, "mock/default", 2).await;
    region_provider(s, mock_region.base_url(), None).await;
    let (st, v) = s
        .json(
            Method::PATCH,
            SETTINGS,
            SETTINGS,
            Some(json!({"autofill": {"nl": LLM_ID, "items": REGION_ID}})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let ids = seed(s, 3).await;

    let (st, job) = annotate(
        s,
        &ids,
        vec![description(), region(&["watermark"]), tagger()],
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["resource_class"], "llm", "{job}");
    assert_eq!(job["subject"], "llm:local/m, region:la, wd-test", "{job}");
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(job["status"], "done", "{job}");
    assert_eq!(job["progress"]["done"], 3, "{job}");
    // 每张图：tags、rating、items、nl 自动填充
    assert_eq!(job["result"]["auto_filled"], 12, "{job}");
    assert_eq!(
        mock_region.stats().count("/info"),
        1,
        "一次执行读取一次 /info"
    );
    assert_eq!(mock_region.stats().count("/locate"), 3);
    for mock in [llm.stats(), mock_region.stats()] {
        assert!(mock.shape_errors().is_empty(), "{:?}", mock.shape_errors());
    }

    for a in &ids {
        let (st, b) = s.get(BASELINE, &format!("/api/assets/{a}/baseline")).await;
        assert_eq!(st, StatusCode::OK);
        let c = &b["content"];
        assert!(c["nl"].as_str().is_some_and(|nl| !nl.is_empty()), "{b}");
        let links = c["nl_links"].as_array().unwrap();
        assert!(!links.is_empty(), "{b}");
        let items = c["items"].as_array().unwrap();
        let watermark = items.iter().find(|i| i["label"] == "watermark").unwrap();
        assert!(watermark["content"].is_string(), "{b}");
        assert!(
            items
                .iter()
                .any(|i| i["terms"] == json!(["alice"]) && i["label"] != "watermark"),
            "{b}"
        );
        // 链接到条目的片段：条目在基准中
        for l in links {
            if let Some(id) = l["item"].as_str() {
                assert!(items.iter().any(|i| i["id"] == id), "{b}");
            }
        }

        let (st, list) = s
            .get(
                PROPOSALS,
                &format!("/api/assets/{a}/proposals?status=applied"),
            )
            .await;
        assert_eq!(st, StatusCode::OK);
        let list = list["items"].as_array().unwrap();
        let nl = list.iter().find(|p| p["kind"] == "nl").unwrap();
        assert_eq!(nl["provider"], LLM_ID);
        assert_eq!(nl["signals"]["gate"]["passed"], true, "{nl}");
        assert_eq!(nl["signals"]["base_nl_empty"], true, "{nl}");
        let it = list.iter().find(|p| p["kind"] == "items").unwrap();
        assert_eq!(it["provider"], REGION_ID);
        assert_eq!(
            it["provider_version"],
            format!(
                "{}@{}",
                descrit_llm::mock::MOCK_REGION_MODEL,
                descrit_llm::mock::MOCK_REGION_REVISION
            )
        );
        assert_eq!(it["signals"]["queries"][0]["kind"], "watermark", "{it}");
    }

    // 同样的运行再来一次：什么都不写
    let (_, job) = annotate(
        s,
        &ids,
        vec![tagger(), region(&["watermark"]), description()],
    )
    .await;
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(
        (
            job["result"]["auto_filled"].as_u64(),
            job["result"]["proposed"].as_u64()
        ),
        (Some(0), Some(0)),
        "{job}"
    );
    server.stop().await;
}

/// 资源待审的 items 提议。
async fn pending_items(s: &TestServer, asset: &str) -> Value {
    let (st, list) = s
        .get(
            PROPOSALS,
            &format!("/api/assets/{asset}/proposals?status=pending"),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{list}");
    list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == "items")
        .cloned()
        .unwrap_or_else(|| panic!("{list}"))
}

/// 相关查询的合并：可定位词条与自定义查询都落在同一处（mock 的 SameBox 场景）。bow 并入 blue bow，兄弟 blue hair
/// 与 yellow hair 互相标记；新字段按契约 schema 校验。关闭合并时只记录重叠对。
#[tokio::test]
async fn related_region_queries_merge_and_flag() {
    let mut server = server().await;
    let s = &server;
    let mock_region = MockRegion::start().unwrap();
    region_provider(s, mock_region.base_url(), None).await;
    let mut term_ids = Vec::new();
    for name in ["bow", "blue_bow", "blue_hair", "yellow_hair"] {
        let (st, t) = s
            .post(
                "/api/terms",
                "/api/terms",
                json!({"name": name, "category": "general", "allow_near_duplicate": true}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{t}");
        // 发色默认不可定位：人工设置
        let (st, t) = s
            .json(
                Method::PATCH,
                "/api/terms/{term_id}",
                &format!("/api/terms/{}", t["term_id"]),
                Some(json!({"localizable": true})),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{t}");
        term_ids.push(t["term_id"].clone());
    }
    write(
        &s.import_root.join("merge/same.png"),
        &solid_png(RegionScenario::SameBox.color()),
    );
    let job = s.import_dir(&s.import_root.join("merge")).await;
    assert_eq!(job["result"]["added"], 1, "{job}");
    let asset = s.assets(json!({})).await[0]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();
    let path = format!("/api/assets/{asset}/baseline");
    let (st, r) = s
        .post(
            BASELINE,
            &path,
            json!({"action": "verify", "expected_revision": 0,
                   "content": {"tags": ["bow", "blue_bow", "blue_hair", "yellow_hair"], "nl": null,
                               "nl_links": [], "rating": null, "items": []}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");

    let run = |merge: bool| {
        json!({"type": "region", "provider": REGION_ID, "queries": {"custom": ["ribbon"]},
               "merge_related": merge, "overlap_iou": 0.8})
    };

    let (st, job) = annotate(s, std::slice::from_ref(&asset), vec![run(true)]).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(job["status"], "done", "{job}");
    assert!(mock_region.stats().shape_errors().is_empty());
    let it = pending_items(s, &asset).await;
    let entries: Vec<(&str, &Value, &Value, &Value)> = it["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["item"]["text"].as_str().unwrap(),
                &e["item"]["terms"],
                &e["also_matched"],
                &e["overlaps"],
            )
        })
        .collect();
    assert_eq!(
        entries,
        [
            ("ribbon", &json!([]), &json!([]), &json!([])),
            (
                "blue bow",
                &json!(["blue_bow", "bow"]),
                &json!([{"text": "bow", "score": 0.8}]),
                &json!([])
            ),
            (
                "blue hair",
                &json!(["blue_hair"]),
                &json!([]),
                &json!(["yellow hair"])
            ),
            (
                "yellow hair",
                &json!(["yellow_hair"]),
                &json!([]),
                &json!(["blue hair"])
            ),
        ],
        "{it}"
    );
    let signals = &it["signals"];
    assert_eq!(signals["merged_boxes"], 1, "{signals}");
    let merged: Vec<&Value> = signals["queries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| &q["merged"])
        .collect();
    assert_eq!(
        merged,
        [&json!(0), &json!(1), &json!(0), &json!(0), &json!(0)]
    );
    assert_eq!(signals["not_located"], json!([]));
    let pairs = signals["overlap_pairs"].as_array().unwrap();
    assert_eq!(pairs.len(), 10, "{signals}");
    let find = |a: &str, b: &str| {
        pairs
            .iter()
            .find(|p| p["a"]["text"] == a && p["b"]["text"] == b)
            .unwrap_or_else(|| panic!("{a} / {b}: {signals}"))
    };
    assert_eq!(
        find("bow", "blue bow"),
        &json!({"a": {"text": "bow", "score": 0.8}, "b": {"text": "blue bow", "score": 0.7},
                "relation": "generic", "via": "suffix", "iou": 1.0, "ios": 1.0,
                "outcome": "merged"})
    );
    let hair = find("blue hair", "yellow hair");
    assert_eq!(
        (&hair["relation"], &hair["via"], &hair["outcome"]),
        (&json!("sibling"), &Value::Null, &json!("flagged"))
    );
    let custom = find("ribbon", "bow");
    assert_eq!(
        (&custom["relation"], &custom["outcome"]),
        (&json!("unrelated"), &json!("none"))
    );

    // 关闭合并：不合并、不标记，重叠对照样记录
    let (_, job) = annotate(s, std::slice::from_ref(&asset), vec![run(false)]).await;
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(job["status"], "done", "{job}");
    let it = pending_items(s, &asset).await;
    let entries = it["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 5, "{it}");
    assert!(
        entries
            .iter()
            .all(|e| e["also_matched"] == json!([]) && e["overlaps"] == json!([])),
        "{it}"
    );
    assert_eq!(it["signals"]["merged_boxes"], 0);
    let pairs = it["signals"]["overlap_pairs"].as_array().unwrap();
    assert_eq!(pairs.len(), 10);
    assert!(pairs.iter().all(|p| p["outcome"] == "none"), "{it}");

    // 人工设置蕴含（只为测试）：yellow_hair 蕴含 blue_hair 之后两者不再是兄弟，下一次执行读取到它并合并；
    // 合并的条目位于 blue hair 的框的位置
    let (st, t) = s
        .json(
            Method::PATCH,
            "/api/terms/{term_id}",
            &format!("/api/terms/{}", term_ids[3]),
            Some(json!({"implies": [term_ids[2]]})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    let (_, job) = annotate(s, std::slice::from_ref(&asset), vec![run(true)]).await;
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(job["status"], "done", "{job}");
    let it = pending_items(s, &asset).await;
    let entries: Vec<(&str, &Value, &Value)> = it["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["item"]["text"].as_str().unwrap(),
                &e["also_matched"],
                &e["overlaps"],
            )
        })
        .collect();
    assert_eq!(
        entries,
        [
            ("ribbon", &json!([]), &json!([])),
            (
                "blue bow",
                &json!([{"text": "bow", "score": 0.8}]),
                &json!([])
            ),
            (
                "yellow hair",
                &json!([{"text": "blue hair", "score": 0.6}]),
                &json!([])
            ),
        ],
        "{it}"
    );
    let pairs = it["signals"]["overlap_pairs"].as_array().unwrap();
    let hair = pairs
        .iter()
        .find(|p| p["a"]["text"] == "blue hair" && p["b"]["text"] == "yellow hair")
        .unwrap_or_else(|| panic!("{it}"));
    assert_eq!(
        (&hair["relation"], &hair["via"], &hair["outcome"]),
        (&json!("generic"), &json!("implication"), &json!("merged"))
    );
    assert_eq!(it["signals"]["merged_boxes"], 2);
    server.stop().await;
}

#[tokio::test]
async fn annotate_rejects_bad_runs_and_unavailable_providers() {
    let mut server = server().await;
    let llm = MockLlm::start().unwrap();
    let mock_region = MockRegion::start().unwrap();
    let ids = seed(&server, 1).await;
    let s = &server;

    for (runs, path) in [
        (
            vec![
                json!({"type": "region", "provider": "region:a"}),
                region(&[]),
            ],
            Some("runs[1]"),
        ),
        (vec![description(), description()], Some("runs[1].provider")),
        (vec![region(&["term"])], Some("runs[0].queries.fixed[0]")),
        (
            vec![
                json!({"type": "region", "provider": REGION_ID, "queries": {"custom": ["cat", "cat"]}}),
            ],
            Some("runs[0].queries.custom[1]"),
        ),
        (
            vec![
                json!({"type": "region", "provider": REGION_ID, "queries": {"localizable_terms": false}}),
            ],
            Some("runs[0].queries"),
        ),
        (
            vec![json!({"type": "region", "provider": REGION_ID, "overlap_iou": 0.45})],
            Some("runs[0].overlap_iou"),
        ),
        (
            vec![json!({"type": "region", "provider": REGION_ID, "overlap_iou": 0.96})],
            Some("runs[0].overlap_iou"),
        ),
        (
            vec![json!({"type": "description", "provider": "llm:local"})],
            Some("runs[0].provider"),
        ),
        (
            vec![json!({"type": "description", "provider": LLM_ID, "max_reference_terms": 129})],
            None,
        ),
        (vec![json!({"provider": LLM_ID})], None),
    ] {
        let (st, v) = annotate(s, &ids, runs.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{runs:?} {v}");
        if let Some(path) = path {
            assert_eq!(v["error"]["details"]["path"], path, "{runs:?} {v}");
        }
    }

    // 提供方或模型不存在
    let (st, v) = annotate(s, &ids, vec![tagger(), description()]).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"]["code"], "llm_unavailable");
    assert_eq!(
        v["error"]["details"],
        json!({"provider": LLM_ID, "problem": "not_found"})
    );
    llm_provider(s, &llm, "mock/default", 2).await;
    let (st, v) = annotate(
        s,
        &ids,
        vec![json!({"type": "description", "provider": "llm:local/other"})],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"]["details"]["problem"], "not_found");

    // 凭据的明文丢失（只恢复了数据库）：credential_missing
    let (st, _) = s
        .json(
            Method::PUT,
            CREDENTIAL,
            "/api/credentials/rk",
            Some(json!({"secret": "sk-region"})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    region_provider(s, mock_region.base_url(), Some("rk")).await;
    server
        .restart_with(|dir| std::fs::remove_file(dir.join("secrets.bin")).unwrap())
        .await;
    let s = &server;
    let (st, v) = annotate(s, &ids, vec![region(&["watermark"])]).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"]["code"], "region_unavailable");
    assert_eq!(
        v["error"]["details"],
        json!({"provider": REGION_ID, "problem": "credential_missing"})
    );
    assert_eq!(mock_region.stats().total(), 0);
    server.stop().await;
}

#[tokio::test]
async fn failures_are_reported_per_item() {
    let mut server = server().await;
    let s = &server;
    let llm = MockLlm::start().unwrap();
    let mock_region = MockRegion::start().unwrap();
    let ids = seed(s, 2).await;

    // 区域提供方总是 503：执行开始时读取 /info 失败，任务整体失败
    region_provider(
        s,
        mock_region.url(descrit_llm::mock::RegionBehavior::Unavailable),
        None,
    )
    .await;
    let (_, job) = annotate(s, &ids, vec![region(&["text"])]).await;
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(job["status"], "failed", "{job}");
    assert_eq!(job["error"]["code"], "region_unavailable", "{job}");
    assert_eq!(job["error"]["provider"], REGION_ID, "出错的提供方：{job}");
    assert_eq!(job["retryable"], true, "{job}");

    // 模型拒绝回答：项失败（不可重试），任务完成
    llm_provider(s, &llm, "mock/refuse", 2).await;
    let (_, job) = annotate(s, &ids, vec![description()]).await;
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(job["status"], "done", "{job}");
    assert_eq!(job["progress"]["failed"], 2, "{job}");
    assert_eq!(job["first_item_error"]["code"], "provider_refused", "{job}");
    assert_eq!(job["first_item_error"]["provider"], LLM_ID, "{job}");
    let id = job["job_id"].as_str().unwrap();
    let (st, page) = s
        .get(
            "/api/jobs/{job_id}/items",
            &format!("/api/jobs/{id}/items?status=failed"),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{page}");
    for item in items {
        assert_eq!(item["error"]["code"], "provider_refused", "{item}");
        assert_eq!(item["error"]["provider"], LLM_ID, "{item}");
    }
    assert_eq!(job["retryable"], false, "{job}");
    server.stop().await;
}

#[tokio::test]
async fn cancel_aborts_hanging_requests_and_retry_continues() {
    let mut server = server().await;
    let s = &server;
    let llm = MockLlm::start().unwrap();
    llm_provider(s, &llm, "mock/hang", 2).await;
    let ids = seed(s, 3).await;
    let (st, job) = annotate(s, &ids, vec![description()]).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let id = job["job_id"].as_str().unwrap().to_string();
    eventually("a request in flight", || llm.stats().in_flight() > 0).await;

    let t = Instant::now();
    job_action(s, CANCEL, &id, "cancel").await;
    let job = s.poll_job(&id, |j| j["status"] == "cancelled").await;
    let elapsed = t.elapsed();
    assert!(elapsed < Duration::from_secs(5), "cancel took {elapsed:?}");
    assert_eq!(job["progress"]["skipped"], 3, "{job}");
    assert_eq!(job["retryable"], true, "被取消的标注任务可以重试：{job}");
    eventually("aborted requests closed", || llm.stats().in_flight() == 0).await;

    // 同一个模型 key 换成正常的模型后重试：跳过的项继续处理
    llm_provider(s, &llm, "mock/default", 2).await;
    job_action(s, RETRY, &id, "retry").await;
    let job = s.wait_job(&id).await;
    assert_eq!(job["status"], "done", "{job}");
    assert_eq!(job["progress"]["done"], 3, "{job}");
    server.stop().await;
}

#[tokio::test]
async fn shutdown_interrupts_requests_and_the_job_resumes() {
    let mut server = server().await;
    let llm = MockLlm::start().unwrap();
    llm_provider(&server, &llm, "mock/slow-500ms", 1).await;
    let ids = seed(&server, 4).await;
    let (_, job) = annotate(&server, &ids, vec![description()]).await;
    let id = job["job_id"].as_str().unwrap().to_string();
    eventually("a request in flight", || llm.stats().in_flight() > 0).await;
    let t = Instant::now();
    server.restart_with(|_| {}).await;
    assert!(
        t.elapsed() < Duration::from_secs(5),
        "restart took {:?}",
        t.elapsed()
    );
    let job = server.wait_job(&id).await;
    assert_eq!(job["status"], "done", "{job}");
    assert_eq!(
        (
            job["progress"]["done"].as_u64(),
            job["progress"]["failed"].as_u64()
        ),
        (Some(4), Some(0)),
        "{job}"
    );
    server.stop().await;
}
