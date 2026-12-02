//! 自动获取的契约测试：`listModels` 的 catalog 与运行库的 origin / verified，`fetchCatalogItem` 的 202 / 400 / 404 /
//! 409，fetch 任务与结果的结构，取消、失败与重试（含 409）。响应体按契约 schema 校验。注入假的推理端口
//! （`descrit_app::testing::FakeModels`），不下载任何东西；真实的下载见 fetch_real.rs。

mod common;

use std::sync::Arc;

use common::*;
use descrit_app::CatalogState;
use descrit_app::testing::{FAKE_CATALOG_MODEL, FakeFetch, FakeModels};
use reqwest::StatusCode;
use serde_json::{Value, json};

const FETCH: &str = "/api/models/catalog/{item_id}/fetch";

async fn fake_server() -> (TestServer, Arc<FakeModels>) {
    let models = Arc::new(FakeModels::default());
    let server = TestServer::start_with(Options {
        models: Some(models.clone()),
        ..Options::default()
    })
    .await;
    (server, models)
}

async fn fetch(s: &TestServer, item: &str, body: Value) -> (StatusCode, Value) {
    s.post(FETCH, &format!("/api/models/catalog/{item}/fetch"), body)
        .await
}

async fn catalog_item(s: &TestServer, item: &str) -> Value {
    let (st, list) = s.get("/api/models", "/api/models").await;
    assert_eq!(st, StatusCode::OK);
    list["catalog"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["item_id"] == item)
        .cloned()
        .unwrap_or_else(|| panic!("{item} not in {list}"))
}

#[tokio::test]
async fn catalog_and_fetch_lifecycle() {
    let (mut server, models) = fake_server().await;
    let s = &server;

    let (st, list) = s.get("/api/models", "/api/models").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["runtime"]["origin"], "configured");
    assert_eq!(list["runtime"]["verified"], false);
    let catalog = list["catalog"].as_array().unwrap();
    assert_eq!(catalog.len(), 2);
    assert_eq!(catalog[0]["item_id"], "onnxruntime-cpu");
    assert_eq!(catalog[0]["kind"], "runtime");
    assert_eq!(catalog[0]["state"], "installed");
    assert_eq!(catalog[1]["item_id"], FAKE_CATALOG_MODEL);
    assert_eq!(catalog[1]["kind"], "model");
    assert_eq!(catalog[1]["state"], "not_installed");
    assert_eq!(catalog[1]["size"], 4000);
    assert_eq!(catalog[1]["job_id"], Value::Null);
    let sources = catalog[1]["sources"].clone();

    // 404：不存在的项、不合法的 ID
    for item in ["missing", "Not..Valid"] {
        let (st, e) = fetch(s, item, json!({})).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{item}: {e}");
    }
    // 400：source 不在 sources 中、未知字段
    let (st, e) = fetch(
        s,
        FAKE_CATALOG_MODEL,
        json!({"source": "https://elsewhere.invalid"}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
    assert_eq!(e["error"]["details"]["path"], "source");
    let (st, _) = fetch(s, FAKE_CATALOG_MODEL, json!({"mirror": "x"})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // 409：已安装（details.state）
    let (st, e) = fetch(s, "onnxruntime-cpu", json!({})).await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["error"]["code"], "conflict");
    assert_eq!(e["error"]["details"]["state"], "installed");

    // 进行中：清单项为 fetching（带 job_id），第二个请求 409（details.job_id）；取消后不可重试
    models.update(|m| m.fetch_outcome = FakeFetch::Block);
    let (st, job) = fetch(s, FAKE_CATALOG_MODEL, json!({"source": sources[1]})).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["kind"], "fetch");
    assert_eq!(job["resource_class"], "net");
    assert_eq!(job["subject"], FAKE_CATALOG_MODEL);
    assert_eq!(job["progress"]["total"], 4000);
    let id = job["job_id"].as_str().unwrap().to_string();
    let running = s
        .poll_job(&id, |j| {
            j["status"] == "running" && j["progress"]["done"].as_u64().unwrap() > 0
        })
        .await;
    assert_eq!(
        running["progress"],
        json!({"done": 1500, "failed": 0, "skipped": 0, "total": 4000})
    );
    let item = catalog_item(s, FAKE_CATALOG_MODEL).await;
    assert_eq!(item["state"], "fetching");
    assert_eq!(item["job_id"], id.as_str());
    let (st, e) = fetch(s, FAKE_CATALOG_MODEL, json!({})).await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["error"]["details"]["job_id"], id.as_str());
    let (st, _) = s
        .post(
            "/api/jobs/{job_id}/cancel",
            &format!("/api/jobs/{id}/cancel"),
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let cancelled = s.wait_job(&id).await;
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["retryable"], false);
    assert_eq!(cancelled["progress"]["skipped"], 0);
    assert!(models.snapshot().staged.is_empty(), "取消时删除下载的部分");
    let (st, _) = s
        .post(
            "/api/jobs/{job_id}/retry",
            &format!("/api/jobs/{id}/retry"),
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(
        catalog_item(s, FAKE_CATALOG_MODEL).await["state"],
        "not_installed"
    );

    // 成功：结果、按字节的进度，之后为 installed
    models.update(|m| m.fetch_outcome = FakeFetch::Succeed);
    let (st, job) = fetch(s, FAKE_CATALOG_MODEL, json!({})).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let done = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(
        done["progress"],
        json!({"done": 4000, "failed": 0, "skipped": 0, "total": 4000})
    );
    assert_eq!(
        done["result"],
        json!({
            "kind": "fetch",
            "item_id": FAKE_CATALOG_MODEL,
            "version": catalog[1]["version"],
            "source": sources[0],
            "downloaded": 1500 + 4000,
            "path": catalog[1]["destination"],
        })
    );
    assert_eq!(done["retryable"], false);
    let item = catalog_item(s, FAKE_CATALOG_MODEL).await;
    assert_eq!(
        (&item["state"], &item["job_id"]),
        (&json!("installed"), &Value::Null)
    );
    server.stop().await;
}

#[tokio::test]
async fn failed_fetch_and_retry() {
    let (mut server, models) = fake_server().await;
    let s = &server;
    for (checksum, code) in [(false, "network_error"), (true, "checksum_mismatch")] {
        models.update(|m| m.fetch_outcome = FakeFetch::Fail { checksum });
        let (st, job) = fetch(s, FAKE_CATALOG_MODEL, json!({})).await;
        assert_eq!(st, StatusCode::ACCEPTED, "{job}");
        let failed = s.wait_job(job["job_id"].as_str().unwrap()).await;
        assert_eq!(failed["status"], "failed");
        assert_eq!(failed["error"]["code"], code, "{failed}");
        assert_eq!(failed["retryable"], true);
        assert_eq!(failed["result"], Value::Null);
        assert_eq!(
            failed["progress"],
            json!({"done": 1500, "failed": 0, "skipped": 0, "total": 4000})
        );
        let (st, _) = s
            .json(
                reqwest::Method::DELETE,
                "/api/jobs/{job_id}",
                &format!("/api/jobs/{}", job["job_id"].as_str().unwrap()),
                None,
            )
            .await;
        assert_eq!(st, StatusCode::NO_CONTENT);
    }
    assert!(
        models.snapshot().staged.is_empty(),
        "移除任务时删除下载的部分"
    );

    // 失败后另一个任务在进行：重试 409（details.job_id）
    let (_, job) = fetch(s, FAKE_CATALOG_MODEL, json!({})).await;
    let failed = job["job_id"].as_str().unwrap().to_string();
    s.wait_job(&failed).await;
    assert!(
        models
            .snapshot()
            .staged
            .contains(&descrit_domain::JobId::parse(&failed).unwrap())
    );
    models.update(|m| m.fetch_outcome = FakeFetch::Block);
    let (_, other) = fetch(s, FAKE_CATALOG_MODEL, json!({})).await;
    let other = other["job_id"].as_str().unwrap().to_string();
    let retry = format!("/api/jobs/{failed}/retry");
    let (st, e) = s.post("/api/jobs/{job_id}/retry", &retry, json!({})).await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["error"]["details"]["job_id"], other.as_str());
    s.post(
        "/api/jobs/{job_id}/cancel",
        &format!("/api/jobs/{other}/cancel"),
        json!({}),
    )
    .await;
    s.wait_job(&other).await;

    // 清单项已被占用（例如用户手动放置）：重试 409（details.state）
    models.update(|m| m.catalog[1].state = CatalogState::Present);
    let (st, e) = s.post("/api/jobs/{job_id}/retry", &retry, json!({})).await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["error"]["details"]["state"], "present");

    // 重试成功
    models.update(|m| {
        m.catalog[1].state = CatalogState::NotInstalled;
        m.fetch_outcome = FakeFetch::Succeed;
    });
    let (st, job) = s.post("/api/jobs/{job_id}/retry", &retry, json!({})).await;
    assert_eq!(st, StatusCode::OK, "{job}");
    // 响应在唤醒调度器之后才读回任务，调度器可能已经开始执行，甚至已经结束
    assert!(
        matches!(job["status"].as_str(), Some("queued" | "running" | "done")),
        "{job}"
    );
    let done = s.wait_job(&failed).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["error"], Value::Null);
    server.stop().await;
}

/// 执行时安装位置已被占用：任务失败（conflict），清单项为 present。
#[tokio::test]
async fn occupied_destination() {
    let (mut server, models) = fake_server().await;
    let s = &server;
    models.update(|m| m.fetch_outcome = FakeFetch::Occupied);
    let (_, job) = fetch(s, FAKE_CATALOG_MODEL, json!({})).await;
    let failed = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["error"]["code"], "conflict");
    assert_eq!(
        catalog_item(s, FAKE_CATALOG_MODEL).await["state"],
        "present"
    );
    let (st, e) = s
        .post(
            "/api/jobs/{job_id}/retry",
            &format!("/api/jobs/{}/retry", job["job_id"].as_str().unwrap()),
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["error"]["details"]["state"], "present");
    server.stop().await;
}
