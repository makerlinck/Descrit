//! `dev-seed` 与查询性能（B5）。
//!
//! 性能测量默认不运行：
//! `cargo test --release -p descrit-server --test perf -- --ignored --nocapture`

mod common;

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

use common::*;
use reqwest::StatusCode;
use serde_json::{Value, json};

const SORTS: [&str; 8] = [
    "imported_desc",
    "imported_asc",
    "title_asc",
    "title_desc",
    "size_desc",
    "size_asc",
    "pixels_desc",
    "pixels_asc",
];

/// 通过命令行 `descrit-server --data-dir DIR dev-seed --count N` 写入合成资源。
fn dev_seed(data_dir: &Path, count: u64) -> String {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_descrit-server"))
        .env_remove("DESCRIT_TOKEN")
        .arg("--data-dir")
        .arg(data_dir)
        .args(["dev-seed", "--count", &count.to_string()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.starts_with(&format!("seeded {count} assets")),
        "{stdout}"
    );
    stdout.trim().to_string()
}

async fn query(s: &TestServer, body: Value) -> Value {
    let (st, page) = s.post("/api/assets/query", "/api/assets/query", body).await;
    assert_eq!(st, StatusCode::OK, "{page}");
    page
}

/// 排序键（与契约一致：同值时按 asset_id 升序）。
fn sort_key(sort: &str, a: &Value) -> (i128, String) {
    let num = |k: &str| i128::from(a[k].as_u64().unwrap());
    let text = |k: &str| a[k].as_str().unwrap().to_string();
    match sort {
        "imported_desc" | "imported_asc" => (0, text("imported_at")),
        "title_asc" | "title_desc" => (0, text("title").to_lowercase()),
        "size_desc" | "size_asc" => (num("byte_size"), String::new()),
        _ => (num("width") * num("height"), String::new()),
    }
}

/// 按游标逐页取完，检查数量、唯一性与顺序，返回 asset_id 列表。
async fn walk(s: &TestServer, filter: Value, sort: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut prev: Option<((i128, String), String)> = None;
    let mut cursor = Value::Null;
    loop {
        let page = query(
            s,
            json!({"filter": filter, "sort": sort, "limit": 500, "cursor": cursor}),
        )
        .await;
        for a in page["items"].as_array().unwrap() {
            let key = sort_key(sort, a);
            let id = a["asset_id"].as_str().unwrap().to_string();
            if let Some((pk, pid)) = &prev {
                let ordered = if sort.ends_with("_desc") {
                    pk > &key
                } else {
                    pk < &key
                };
                assert!(
                    ordered || (pk == &key && pid < &id),
                    "{sort}: {pk:?}/{pid} before {key:?}/{id}"
                );
            }
            prev = Some((key, id.clone()));
            ids.push(id);
        }
        cursor = page["next_cursor"].clone();
        if cursor.is_null() {
            let total = page["total"].as_u64().unwrap();
            assert_eq!(ids.len() as u64, total, "{sort}: total");
            return ids;
        }
    }
}

#[tokio::test]
async fn dev_seed_rows_are_queryable() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    dev_seed(&data, 3000);
    dev_seed(&data, 10); // 再次写入不冲突
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data),
        ..Options::default()
    })
    .await;
    let s = &server;
    let (_, stats) = s.get("/api/library/stats", "/api/library/stats").await;
    let (active, trashed) = (
        stats["active"].as_u64().unwrap(),
        stats["trashed"].as_u64().unwrap(),
    );
    assert_eq!(active + trashed, 3010);
    assert!((50..300).contains(&trashed), "约 5% 在回收站: {trashed}");

    for sort in SORTS {
        let ids = walk(s, json!({}), sort).await;
        assert_eq!(ids.len() as u64, active, "{sort}");
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len());
    }
    let trashed_ids = walk(s, json!({"status": "trashed"}), "imported_desc").await;
    assert_eq!(trashed_ids.len() as u64, trashed);
    let filtered = walk(
        s,
        json!({"mime": ["image/png"], "min_width": 2000}),
        "pixels_desc",
    )
    .await;
    assert!(!filtered.is_empty());
    let text = walk(s, json!({"text": "IMG_00012"}), "title_asc").await;
    assert!(!text.is_empty(), "text 不区分大小写匹配来源文件名");

    // 合成资源没有文件：缩略图与原图都是 404（不是 500）
    let id = &text[0];
    for (template, path) in [
        ("/media/thumbs/{asset_id}", format!("/media/thumbs/{id}")),
        (
            "/media/originals/{asset_id}",
            format!("/media/originals/{id}"),
        ),
    ] {
        let (st, body) = s.get(template, &path).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(body["error"]["code"], "not_found");
    }

    server.stop().await;
}

// ---------- 性能测量 ----------

struct Stat {
    name: String,
    p50: Duration,
    p95: Duration,
    max: Duration,
}

async fn measure(
    name: &str,
    required: bool,
    mut call: impl AsyncFnMut() -> StatusCode,
) -> (Stat, bool) {
    const WARMUP: usize = 20;
    const RUNS: usize = 200;
    for _ in 0..WARMUP {
        assert_eq!(call().await, StatusCode::OK, "{name}");
    }
    let mut samples = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        let t = Instant::now();
        assert_eq!(call().await, StatusCode::OK, "{name}");
        samples.push(t.elapsed());
    }
    samples.sort();
    let pct = |p: f64| samples[((RUNS as f64 * p).ceil() as usize).min(RUNS) - 1];
    (
        Stat {
            name: name.to_string(),
            p50: pct(0.50),
            p95: pct(0.95),
            max: *samples.last().unwrap(),
        },
        required,
    )
}

/// 取排序 `sort` 下第 `position` 项之后的游标（深分页的起点）。
async fn cursor_at(s: &TestServer, sort: &str, position: usize) -> String {
    let mut cursor = Value::Null;
    for _ in 0..position / 500 {
        let page = query(
            s,
            json!({"filter": {}, "sort": sort, "limit": 500, "cursor": cursor}),
        )
        .await;
        cursor = page["next_cursor"].clone();
    }
    cursor.as_str().unwrap().to_string()
}

#[tokio::test]
#[ignore = "性能测量：cargo test --release -p descrit-server --test perf -- --ignored --nocapture"]
async fn query_latency_100k() {
    const COUNT: u64 = 100_000;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let seeded = dev_seed(&data, COUNT);
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data),
        ..Options::default()
    })
    .await;
    let s = &server;
    let deep_imported = cursor_at(s, "imported_desc", 90_000).await;
    let deep_title = cursor_at(s, "title_asc", 90_000).await;
    let deep_size = cursor_at(s, "size_desc", 90_000).await;
    let smart = json!({
        "name": "大图 PNG",
        "kind": "smart",
        "filter": {"mime": ["image/png"], "min_width": 2000},
    });
    let (st, _) = s.post("/api/collections", "/api/collections", smart).await;
    assert_eq!(st, StatusCode::CREATED);

    let post = |body: Value| {
        let rb = s
            .req(reqwest::Method::POST, "/api/assets/query")
            .json(&body);
        async move { rb.send().await.unwrap().status() }
    };
    let get = |path: &'static str| {
        let rb = s.req(reqwest::Method::GET, path);
        async move { rb.send().await.unwrap().status() }
    };
    let mut results = Vec::new();
    results.push(
        measure("GET /api/library/stats", true, async || {
            get("/api/library/stats").await
        })
        .await,
    );
    results.push(
        measure("首页 imported_desc（limit 200）", true, async || {
            post(json!({"filter": {}})).await
        })
        .await,
    );
    results.push(
        measure(
            "深分页 imported_desc（第 90000 项起）",
            true,
            async || post(json!({"filter": {}, "cursor": deep_imported})).await,
        )
        .await,
    );
    results.push(
        measure("首页 title_asc", true, async || {
            post(json!({"filter": {}, "sort": "title_asc"})).await
        })
        .await,
    );
    results.push(
        measure(
            "深分页 title_asc（第 90000 项起）",
            true,
            async || post(json!({"filter": {}, "sort": "title_asc", "cursor": deep_title})).await,
        )
        .await,
    );
    results.push(
        measure(
            "深分页 size_desc（第 90000 项起）",
            true,
            async || post(json!({"filter": {}, "sort": "size_desc", "cursor": deep_size})).await,
        )
        .await,
    );
    results.push(
        measure("首页 pixels_desc", true, async || {
            post(json!({"filter": {}, "sort": "pixels_desc"})).await
        })
        .await,
    );
    results.push(
        measure("首页 回收站", true, async || {
            post(json!({"filter": {"status": "trashed"}})).await
        })
        .await,
    );
    results.push(
        measure("首页 mime=png 且 min_width=2000", false, async || {
            post(json!({"filter": {"mime": ["image/png"], "min_width": 2000}})).await
        })
        .await,
    );
    results.push(
        measure(
            "GET /api/collections（1 个智能集合，计数需扫描）",
            false,
            async || get("/api/collections").await,
        )
        .await,
    );
    results.push(
        measure(
            "首页 text=img_0001（全表扫描）",
            false,
            async || post(json!({"filter": {"text": "img_0001"}})).await,
        )
        .await,
    );

    let ms = |d: Duration| format!("{:.2}", d.as_secs_f64() * 1000.0);
    println!("\n{seeded}");
    println!(
        "profile: {}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    println!("\n| 场景 | p50 (ms) | p95 (ms) | max (ms) | B5 |");
    println!("| --- | ---: | ---: | ---: | --- |");
    for (st, required) in &results {
        println!(
            "| {} | {} | {} | {} | {} |",
            st.name,
            ms(st.p50),
            ms(st.p95),
            ms(st.max),
            if *required { "要求" } else { "参考" }
        );
    }
    server.stop().await;

    if !cfg!(debug_assertions) {
        for (st, required) in &results {
            if *required {
                assert!(
                    st.p95 < Duration::from_millis(50),
                    "{}: p95 {:?}",
                    st.name,
                    st.p95
                );
            }
        }
    }
}
