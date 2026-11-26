//! 参考词库的性能（M2b B12 ⑦）：导入 15 万行的 CSV，3 个已启用的参考词库（各 15 万个名称）上的参考词条建议。
//!
//! 默认不运行：
//! `cargo test --release -p descrit-server --test perf_references -- --ignored --nocapture`

mod common;

use std::time::{Duration, Instant};

use common::*;
use reqwest::multipart::{Form, Part};
use reqwest::{Method, StatusCode};
use serde_json::json;

/// 确定性的伪随机数（SplitMix64）。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const SYLLABLES: [&str; 40] = [
    "ha", "ir", "lo", "ng", "bl", "ue", "re", "d", "ey", "es", "sk", "t", "ri", "bb", "on", "sm",
    "il", "e", "so", "gi", "rl", "bo", "y", "ca", "ea", "rs", "wh", "ite", "ba", "ck", "gr", "ou",
    "nd", "ho", "ld", "in", "g", "sh", "oe", "dr",
];

/// 像 booru 标签的名称：1–3 个由音节拼成的词，以下划线连接；次数近似 Zipf 分布。
fn vocabulary_csv(seed: u64, n: usize) -> String {
    let mut rng = Rng(seed);
    let mut seen = std::collections::HashSet::new();
    let mut out = String::with_capacity(n * 24);
    let categories = ["0", "0", "0", "0", "0", "0", "4", "4", "1", "9", "3", "5"];
    while seen.len() < n {
        let words = 1 + rng.below(3);
        let mut name = String::new();
        for w in 0..words {
            if w > 0 {
                name.push('_');
            }
            for _ in 0..1 + rng.below(3) {
                name.push_str(SYLLABLES[rng.below(SYLLABLES.len() as u64) as usize]);
            }
        }
        if !seen.insert(name.clone()) {
            continue;
        }
        let rank = seen.len() as f64;
        let count = (1e6 / rank.powf(0.9)) as u64;
        let category = categories[rng.below(categories.len() as u64) as usize];
        out.push_str(&format!("{name},{category},{count}\r\n"));
    }
    out
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    sorted[((sorted.len() as f64 * p).ceil() as usize).clamp(1, sorted.len()) - 1]
}

#[tokio::test]
#[ignore = "性能测量：cargo test --release -p descrit-server --test perf_references -- --ignored --nocapture"]
async fn reference_vocabulary_import_and_suggestions() {
    const NAMES: usize = 150_000;
    let mut s = TestServer::start_with(Options {
        max_upload_batch_bytes: 1024 * 1024,
        ..Options::default()
    })
    .await;
    println!("\n## 参考词库（{NAMES} 个名称 × 3）\n");
    println!("| 导入 | 字节 | 耗时 (s) |\n| --- | ---: | ---: |");
    for (i, seed) in [11u64, 22, 33].into_iter().enumerate() {
        let body = vocabulary_csv(seed, NAMES);
        let bytes = body.len();
        let form = Form::new()
            .part(
                "file",
                Part::bytes(body.into_bytes()).file_name(format!("v{i}.csv")),
            )
            .part(
                "options",
                Part::text(json!({"name": format!("v{i}"), "format": "csv"}).to_string())
                    .mime_str("application/json")
                    .unwrap(),
            );
        let started = Instant::now();
        let (st, v) = s
            .send(
                "/api/reference-vocabularies",
                s.req(Method::POST, "/api/reference-vocabularies")
                    .multipart(form),
            )
            .await;
        let secs = started.elapsed().as_secs_f64();
        assert_eq!(st, StatusCode::CREATED, "{v}");
        assert_eq!(v["term_count"], NAMES);
        println!("| v{i} | {bytes} | {secs:.2} |");
        if cfg!(not(debug_assertions)) {
            assert!(
                secs < 10.0,
                "导入 15 万行的 CSV 要求 < 10 s，实际 {secs:.2} s"
            );
        }
    }

    println!(
        "\n| q | p50 (ms) | p95 (ms) | max (ms) | 项数 |\n| --- | ---: | ---: | ---: | ---: |"
    );
    let queries = [
        "l", "b", "ha", "re", "lon", "bla", "ite", "_s", "hair", "ue_h", "t_sh", "zzq", "xyz_",
        "qz",
    ];
    for q in queries {
        let url = s.url(&format!("/api/reference-terms?q={q}"));
        let mut times = Vec::new();
        let mut n = 0;
        for i in 0..220 {
            let started = Instant::now();
            let res = s.client.get(&url).bearer_auth(TOKEN).send().await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let page: serde_json::Value = res.json().await.unwrap();
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            if i == 0 {
                contract().check_schema("ReferenceTermPage", &page);
                n = page["items"].as_array().unwrap().len();
            }
            if i >= 20 {
                times.push(ms);
            }
        }
        times.sort_by(f64::total_cmp);
        let p95 = percentile(&times, 0.95);
        println!(
            "| {q} | {:.2} | {p95:.2} | {:.2} | {n} |",
            percentile(&times, 0.5),
            times.last().unwrap()
        );
    }
    tokio::time::sleep(Duration::from_millis(10)).await;
    s.stop().await;
}
