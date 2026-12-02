//! 远程标注的性能测量：画面描述的吞吐、取消在途请求的延迟、成批处理大图时的内存峰值。
//! LLM 提供方指向本机的 mock 服务器（descrit-llm 的 mock），不访问任何真实服务。
//!
//! 性能测量默认不运行：
//! `cargo test --release -p descrit-server --test perf_m4 -- --ignored --nocapture --test-threads 1`

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use descrit_app::testing::FakeModels;
use descrit_llm::mock::MockLlm;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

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

async fn llm_provider(s: &TestServer, mock: &MockLlm, model: &str, concurrency: u32, edge: u32) {
    let (st, v) = s
        .json(
            Method::PUT,
            "/api/llm/providers/{name}",
            "/api/llm/providers/local",
            Some(json!({
                "protocol": "openai",
                "base_url": mock.openai_base_url(),
                "concurrency": concurrency,
                "timeout_seconds": 60,
                "models": [{"key": "m", "model": model, "max_image_edge": edge}]
            })),
        )
        .await;
    assert!(st.is_success(), "{v}");
}

/// 导入目录中的文件，返回全部资源的 id。
async fn import(s: &TestServer, files: Vec<(String, Vec<u8>)>) -> Vec<String> {
    let n = files.len();
    for (name, bytes) in files {
        write(&s.import_root.join("perf").join(name), &bytes);
    }
    let job = s.import_dir(&s.import_root.join("perf")).await;
    assert_eq!(job["result"]["added"], n as u64, "{job}");
    s.assets(json!({}))
        .await
        .iter()
        .map(|a| a["asset_id"].as_str().unwrap().to_string())
        .collect()
}

async fn describe(s: &TestServer, ids: &[String]) -> String {
    let (st, job) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "ids", "ids": ids},
                   "runs": [{"type": "description", "provider": "llm:local/m"}]}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    job["job_id"].as_str().unwrap().to_string()
}

fn assert_done(job: &Value, n: u64) {
    assert_eq!(job["status"], "done", "{job}");
    assert_eq!(job["progress"]["done"], n, "{job}");
}

/// 64 张图、每次调用 500 ms、提供方并发 8：从提交到完成的时间（目标 ≤ 6 s）。
#[tokio::test]
#[ignore = "性能测量：cargo test --release -p descrit-server --test perf_m4 -- --ignored --nocapture --test-threads 1"]
async fn description_throughput() {
    let mut s = server().await;
    let mock = MockLlm::start().unwrap();
    llm_provider(&s, &mock, "mock/slow-500ms", 8, 1568).await;
    let files = (0..64u8)
        .map(|i| (format!("{i:02}.png"), png(512, 384, i)))
        .collect();
    let ids = import(&s, files).await;
    let t = Instant::now();
    let id = describe(&s, &ids).await;
    let job = s.poll_job(&id, |j| j["status"] == "done").await;
    let elapsed = t.elapsed();
    assert_done(&job, 64);
    println!(
        "description throughput: 64 items in {elapsed:?} (max in flight {})",
        mock.stats().max_in_flight()
    );
    assert!(elapsed <= Duration::from_secs(6), "{elapsed:?}");
    s.stop().await;
}

/// 请求挂起时取消：从取消请求到任务变为 cancelled 的时间（目标 ≤ 1 s）。
#[tokio::test]
#[ignore = "性能测量：cargo test --release -p descrit-server --test perf_m4 -- --ignored --nocapture --test-threads 1"]
async fn cancel_latency() {
    let mut s = server().await;
    let mock = MockLlm::start().unwrap();
    llm_provider(&s, &mock, "mock/hang", 8, 1568).await;
    let files = (0..16u8)
        .map(|i| (format!("{i:02}.png"), png(256, 256, i)))
        .collect();
    let ids = import(&s, files).await;
    let mut samples = Vec::new();
    for _ in 0..5 {
        let id = describe(&s, &ids).await;
        let deadline = Instant::now() + Duration::from_secs(10);
        while mock.stats().in_flight() < 8 {
            assert!(Instant::now() < deadline, "requests never started");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let t = Instant::now();
        let (st, v) = s
            .json(
                Method::POST,
                "/api/jobs/{job_id}/cancel",
                &format!("/api/jobs/{id}/cancel"),
                None,
            )
            .await;
        assert!(st.is_success(), "{v}");
        s.poll_job(&id, |j| j["status"] == "cancelled").await;
        samples.push(t.elapsed());
        let deadline = Instant::now() + Duration::from_secs(10);
        while mock.stats().in_flight() > 0 {
            assert!(Instant::now() < deadline, "aborted requests never closed");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    let worst = samples.iter().max().unwrap();
    println!("cancel latency with 8 hanging requests: {samples:?} (worst {worst:?})");
    assert!(*worst <= Duration::from_secs(1), "{worst:?}");
    s.stop().await;
}

/// 16 张 24 MP 的 JPEG 一批处理（提供方并发 8、长边上限 2576）：进程常驻内存的峰值比开始前多出多少（目标 ≤ 600 MB）。
/// 用 Linux 的 `/proc/self/clear_refs` 重置峰值（VmHWM）；mock 与服务端在同一进程中，mock 记录的请求体也计入。
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "性能测量：cargo test --release -p descrit-server --test perf_m4 -- --ignored --nocapture --test-threads 1"]
async fn batch_memory_peak() {
    fn status_kib(field: &str) -> u64 {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        status
            .lines()
            .find_map(|l| l.strip_prefix(field))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
            .unwrap()
    }

    let mut s = server().await;
    let mock = MockLlm::start().unwrap();
    llm_provider(&s, &mock, "mock/default", 8, 2576).await;
    // 一张 6000×4000 的 JPEG，各份在 SOI 之后插入不同的注释段（内容不同、像素相同）
    let base = jpeg(6000, 4000, 7, None);
    let files = (0..16u8)
        .map(|i| {
            let mut bytes = base[..2].to_vec();
            bytes.extend_from_slice(&[0xFF, 0xFE, 0x00, 0x03, i]);
            bytes.extend_from_slice(&base[2..]);
            (format!("{i:02}.jpg"), bytes)
        })
        .collect();
    let ids = import(&s, files).await;
    assert_eq!(ids.len(), 16);
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = status_kib("VmRSS:");
    let t = Instant::now();
    let id = describe(&s, &ids).await;
    let job = s.poll_job(&id, |j| j["status"] == "done").await;
    assert_done(&job, 16);
    let peak = status_kib("VmHWM:");
    let increment_mib = peak.saturating_sub(before) / 1024;
    println!(
        "16 × 24 MP JPEG in one batch: {:?}, RSS before {} MiB, peak {} MiB, increment {increment_mib} MiB",
        t.elapsed(),
        before / 1024,
        peak / 1024
    );
    assert!(increment_mib <= 600, "{increment_mib} MiB");
    s.stop().await;
}
