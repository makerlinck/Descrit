//! 真实下载的冒烟测试（默认跳过）：设置 `DESCRIT_TEST_REAL_FETCH=1` 时经真实的来源获取运行库与
//! `wd-vit-tagger-v3`（约 560 MB），之后测试推理。来源与代理取自环境：`HF_ENDPOINT`（例如 `https://hf-mirror.com`）、
//! `HTTPS_PROXY` / `NO_PROXY` 等。用真实的 descrit-ml；不读 `ORT_DYLIB_PATH` 以外的运行库配置。

mod common;

use std::time::Duration;

use common::*;
use descrit_runtime::{FetchFileConfig, FetchSettings, NetFileConfig};
use reqwest::StatusCode;
use serde_json::{Value, json};

fn enabled() -> bool {
    std::env::var_os("DESCRIT_TEST_REAL_FETCH").is_some_and(|v| v == "1")
}

/// 等待任务结束（真实下载可能需要几分钟），返回最后的 Job。
async fn wait_long(s: &TestServer, job_id: &str) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60 * 60);
    let mut last_done = 0;
    loop {
        let (status, job) = s
            .get("/api/jobs/{job_id}", &format!("/api/jobs/{job_id}"))
            .await;
        assert_eq!(status, StatusCode::OK);
        if matches!(
            job["status"].as_str(),
            Some("done" | "failed" | "cancelled")
        ) {
            return job;
        }
        let done = job["progress"]["done"].as_u64().unwrap_or(0);
        if done >= last_done + 50 * 1024 * 1024 {
            eprintln!(
                "{job_id}: {} / {} bytes, eta {}",
                done, job["progress"]["total"], job["eta_seconds"]
            );
            last_done = done;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "job {job_id} did not finish: {job}"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn fetch(s: &TestServer, item: &str) -> Value {
    let (st, job) = s
        .post(
            "/api/models/catalog/{item_id}/fetch",
            &format!("/api/models/catalog/{item}/fetch"),
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let job = wait_long(s, job["job_id"].as_str().unwrap()).await;
    assert_eq!(job["status"], "done", "{job}");
    eprintln!("{item}: {}", job["result"]);
    job
}

#[tokio::test]
async fn real_fetch_and_test_inference() {
    if !enabled() {
        eprintln!("skipping: set DESCRIT_TEST_REAL_FETCH=1 to download the real runtime and model");
        return;
    }
    let hf = std::env::var("HF_ENDPOINT").ok();
    let fetch_settings = FetchSettings::resolve(
        &NetFileConfig::default(),
        &FetchFileConfig::default(),
        hf.as_deref(),
    )
    .unwrap();
    let mut server = TestServer::start_with(Options {
        fetch: fetch_settings,
        ..Options::default()
    })
    .await;
    let s = &server;

    let (_, list) = s.get("/api/models", "/api/models").await;
    let catalog = list["catalog"].as_array().unwrap();
    let ids: Vec<&str> = catalog
        .iter()
        .map(|c| c["item_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "onnxruntime-cpu",
            "wd-vit-tagger-v3",
            "wd-swinv2-tagger-v3",
            "wd-eva02-large-tagger-v3"
        ]
    );
    assert!(
        catalog.iter().all(|c| c["state"] == "not_installed"),
        "{list}"
    );

    let runtime = fetch(s, "onnxruntime-cpu").await;
    assert_eq!(runtime["result"]["version"], "1.32.0");
    fetch(s, "wd-vit-tagger-v3").await;

    let (_, list) = s.get("/api/models", "/api/models").await;
    let state = |id: &str| {
        list["catalog"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["item_id"] == id)
            .unwrap()["state"]
            .clone()
    };
    assert_eq!(state("onnxruntime-cpu"), "installed", "{list}");
    assert_eq!(state("wd-vit-tagger-v3"), "installed", "{list}");
    assert_eq!(list["runtime"]["status"], "available", "{list}");
    if std::env::var_os("ORT_DYLIB_PATH").is_none() {
        assert_eq!(list["runtime"]["origin"], "managed", "{list}");
        assert_eq!(list["runtime"]["verified"], true);
        assert_eq!(list["runtime"]["version"], "1.32.0");
    }
    let model = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["model_id"] == "wd-vit-tagger-v3")
        .unwrap();
    assert_eq!(model["status"], "available", "{model}");
    assert_eq!(model["manifest"], "file");

    let (st, result) = s
        .post(
            "/api/models/{model_id}/test",
            "/api/models/wd-vit-tagger-v3/test",
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{result}");
    eprintln!("test inference: {result}");
    assert!(result["rating"]["value"].is_string());
    server.stop().await;
}
