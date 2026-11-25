//! `dev-seed` 与查询性能（M1 B5、M2a B12 ①–③）。
//!
//! 性能测量默认不运行：
//! `cargo test --release -p descrit-server --test perf -- --ignored --nocapture --test-threads 1`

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

/// 通过命令行 `descrit-server --data-dir DIR dev-seed --count N [--baselines]` 写入合成资源。
fn dev_seed(data_dir: &Path, count: u64, baselines: bool) -> String {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_descrit-server"));
    cmd.env_remove("DESCRIT_TOKEN")
        .arg("--data-dir")
        .arg(data_dir)
        .args(["dev-seed", "--count", &count.to_string()]);
    if baselines {
        cmd.arg("--baselines");
    }
    let out = cmd.output().unwrap();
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
    dev_seed(&data, 3000, true);
    dev_seed(&data, 10, false); // 再次写入不冲突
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
    // M2a：基准状态、词条、提议的筛选逐页取完同样完整、有序
    for filter in [
        json!({"review_states": ["draft"]}),
        json!({"tags_include": ["seed_t00000"]}),
        json!({"tags_exclude": ["seed_t00000"], "has_pending_proposals": false}),
        json!({"tags_exclude": ["seed_t00000"]}),
        json!({"status": "trashed", "tags_include": ["seed_t00000"]}),
        json!({"protected": true}),
    ] {
        let ids = walk(s, filter.clone(), "imported_desc").await;
        assert!(!ids.is_empty(), "{filter}");
    }
    let (_, stats) = s.get("/api/library/stats", "/api/library/stats").await;
    assert!(stats["by_review_state"]["verified"].as_u64().unwrap() > 0);
    assert!(stats["with_pending_proposals"].as_u64().unwrap() > 0);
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
    // dev-seed 直接写入的基准、提议与回收站中的资源同样计入统计表
    assert_counts_consistent(&server.data_dir);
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

fn print_table(title: &str, results: &[(Stat, Option<Duration>)]) {
    let ms = |d: Duration| format!("{:.2}", d.as_secs_f64() * 1000.0);
    println!(
        "\n{title}（{}）",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    println!("\n| 场景 | p50 (ms) | p95 (ms) | max (ms) | 要求 p95 |");
    println!("| --- | ---: | ---: | ---: | --- |");
    for (st, limit) in results {
        println!(
            "| {} | {} | {} | {} | {} |",
            st.name,
            ms(st.p50),
            ms(st.p95),
            ms(st.max),
            limit.map_or("参考".to_string(), |l| format!("< {} ms", l.as_millis()))
        );
    }
}

fn assert_limits(results: &[(Stat, Option<Duration>)]) {
    if cfg!(debug_assertions) {
        return;
    }
    for (st, limit) in results {
        if let Some(limit) = limit {
            assert!(
                st.p95 < *limit,
                "{}: p95 {:?} >= {limit:?}",
                st.name,
                st.p95
            );
        }
    }
}

/// 用量最接近 `target` 的合成词条（按名称浏览全部词条）。
async fn term_with_usage(s: &TestServer, target: u64) -> (String, u64) {
    let mut best: Option<(String, u64)> = None;
    let mut cursor: Option<String> = None;
    loop {
        let path = match &cursor {
            Some(c) => format!("/api/terms?limit=500&cursor={c}"),
            None => "/api/terms?limit=500".to_string(),
        };
        let (_, page) = s.get("/api/terms", &path).await;
        for t in page["items"].as_array().unwrap() {
            let usage = t["usage"].as_u64().unwrap();
            let name = t["name"].as_str().unwrap().to_string();
            if best
                .as_ref()
                .is_none_or(|(_, u)| usage.abs_diff(target) < u.abs_diff(target))
            {
                best = Some((name, usage));
            }
        }
        match page["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_string()),
            None => return best.unwrap(),
        }
    }
}

/// 让 `implier`（一个新词条）蕴含 `target`，使筛选时必须做一次蕴含展开。
async fn add_implication(s: &TestServer, implier: &str, target: &str) {
    let (st, t) = s
        .post(
            "/api/terms",
            "/api/terms",
            json!({"name": implier, "category": "general"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    let (_, r) = s
        .post(
            "/api/terms/resolve",
            "/api/terms/resolve",
            json!({"names": [target]}),
        )
        .await;
    let target_id = r["items"][0]["exact"]["term_id"].as_u64().unwrap();
    let (st, _) = s
        .json(
            reqwest::Method::PATCH,
            "/api/terms/{term_id}",
            &format!("/api/terms/{}", t["term_id"]),
            Some(json!({"implies": [target_id]})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
}

/// B5（M1）与 B12 ①：`dev-seed --count 100000 --baselines` 之后的查询延迟。
#[tokio::test]
#[ignore = "性能测量：cargo test --release -p descrit-server --test perf -- --ignored --nocapture --test-threads 1"]
async fn query_latency_100k() {
    const COUNT: u64 = 100_000;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let started = Instant::now();
    let seeded = dev_seed(&data, COUNT, true);
    let seed_time = started.elapsed();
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
    let common = "seed_t00000".to_string();
    let (rare, rare_usage) = term_with_usage(s, COUNT / 200).await;
    let (_, common_info) = s
        .get("/api/terms", "/api/terms?q=seed_t00000&limit=1")
        .await;
    let common_usage = common_info["items"][0]["usage"].as_u64().unwrap();
    // 各含一次蕴含展开：新词条蕴含被筛选的词条
    add_implication(s, "perf_implies_common", &common).await;
    add_implication(s, "perf_implies_rare", &rare).await;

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
    let m1 = Some(Duration::from_millis(50));
    let m2 = Some(Duration::from_millis(80));
    let mut results = Vec::new();
    let mut push = |r: (Stat, bool), limit: Option<Duration>| results.push((r.0, limit));
    push(
        measure("GET /api/library/stats", true, async || {
            get("/api/library/stats").await
        })
        .await,
        m1,
    );
    push(
        measure("首页 imported_desc（limit 200）", true, async || {
            post(json!({"filter": {}})).await
        })
        .await,
        m1,
    );
    push(
        measure(
            "深分页 imported_desc（第 90000 项起）",
            true,
            async || post(json!({"filter": {}, "cursor": deep_imported})).await,
        )
        .await,
        m1,
    );
    push(
        measure("首页 title_asc", true, async || {
            post(json!({"filter": {}, "sort": "title_asc"})).await
        })
        .await,
        m1,
    );
    push(
        measure(
            "深分页 title_asc（第 90000 项起）",
            true,
            async || post(json!({"filter": {}, "sort": "title_asc", "cursor": deep_title})).await,
        )
        .await,
        m1,
    );
    push(
        measure(
            "深分页 size_desc（第 90000 项起）",
            true,
            async || post(json!({"filter": {}, "sort": "size_desc", "cursor": deep_size})).await,
        )
        .await,
        m1,
    );
    push(
        measure("首页 pixels_desc", true, async || {
            post(json!({"filter": {}, "sort": "pixels_desc"})).await
        })
        .await,
        m1,
    );
    push(
        measure("首页 回收站", true, async || {
            post(json!({"filter": {"status": "trashed"}})).await
        })
        .await,
        m1,
    );
    let filters: Vec<(String, Value)> = vec![
        (
            format!("tags_include 常见词条（{common_usage} 个资源，含蕴含展开）"),
            json!({"tags_include": [&common]}),
        ),
        (
            format!("tags_include 罕见词条 {rare}（{rare_usage} 个资源，含蕴含展开）"),
            json!({"tags_include": [&rare]}),
        ),
        (
            "tags_exclude 常见词条".to_string(),
            json!({"tags_exclude": [&common]}),
        ),
        (
            "review_states=[draft]".to_string(),
            json!({"review_states": ["draft"]}),
        ),
        (
            "has_pending_proposals=true".to_string(),
            json!({"has_pending_proposals": true}),
        ),
    ];
    for (name, filter) in &filters {
        push(
            measure(&format!("首页 {name}"), true, async || {
                post(json!({"filter": filter})).await
            })
            .await,
            m2,
        );
        push(
            measure(
                &format!("深分页（第 90000 项起）{name}"),
                true,
                async || post(json!({"filter": filter, "cursor": deep_imported})).await,
            )
            .await,
            m2,
        );
    }
    push(
        measure("首页 mime=png 且 min_width=2000", false, async || {
            post(json!({"filter": {"mime": ["image/png"], "min_width": 2000}})).await
        })
        .await,
        None,
    );
    push(
        measure(
            "GET /api/collections（1 个智能集合，计数需扫描）",
            false,
            async || get("/api/collections").await,
        )
        .await,
        None,
    );
    push(
        measure(
            "首页 text=img_0001（全表扫描）",
            false,
            async || post(json!({"filter": {"text": "img_0001"}})).await,
        )
        .await,
        None,
    );
    println!("\n{seeded}（{:.1} s）", seed_time.as_secs_f64());
    print_table("资源库查询，10 万资源", &results);
    server.stop().await;
    assert_limits(&results);
}

/// 生成看起来像标签的名称（小写字母，部分带下划线）。
fn word(rng: &mut u64) -> String {
    let mut next = || {
        *rng ^= *rng << 13;
        *rng ^= *rng >> 7;
        *rng ^= *rng << 17;
        *rng
    };
    let syllables = [
        "ka", "ri", "lon", "g", "ha", "ir", "bla", "ck", "re", "d", "sh", "ort", "wh", "ite",
        "eye", "s", "dr", "ess", "sm", "ile", "op", "en", "mo", "ut", "h", "bo", "w",
    ];
    let parts = 2 + next() % 4;
    let mut out = String::new();
    for i in 0..parts {
        if i > 0 && next() % 3 == 0 {
            out.push('_');
        }
        out.push_str(syllables[(next() % syllables.len() as u64) as usize]);
    }
    out
}

/// B12 ②：5 万个词条时 1–3 个字符的自动补全。
#[tokio::test]
#[ignore = "性能测量：cargo test --release -p descrit-server --test perf -- --ignored --nocapture --test-threads 1"]
async fn autocomplete_50k_terms() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    // 2 万个合成词条（带基准用量），再加 3 万个像标签的名称；测试数据直接写库（usage 按 Zipf 分布）
    dev_seed(&data, 2_000, true);
    {
        let db = rusqlite::Connection::open(data.join("descrit.sqlite")).unwrap();
        db.execute_batch("BEGIN").unwrap();
        let mut st = db
            .prepare("INSERT OR IGNORE INTO terms (name, near_key, category, traits, usage_count) VALUES (?1, ?2, 'general', '', ?3)")
            .unwrap();
        let mut rng = 0x9E37_79B9_7F4A_7C15u64;
        let mut n = 0;
        while n < 30_000 {
            let name = word(&mut rng);
            let usage = 100_000 / (1 + n as i64);
            n += st
                .execute(rusqlite::params![
                    name,
                    descrit_domain::near_key(&name),
                    usage
                ])
                .unwrap();
        }
        drop(st);
        db.execute_batch("COMMIT").unwrap();
        let total: i64 = db
            .query_row("SELECT COUNT(*) FROM terms", [], |r| r.get(0))
            .unwrap();
        assert!(total >= 50_000, "{total}");
    }
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data),
        ..Options::default()
    })
    .await;
    let s = &server;
    let mut results = Vec::new();
    for q in ["l", "b", "ha", "re", "lon", "bla", "ite", "_s"] {
        let path = format!("/api/terms?q={q}&limit=20");
        let r = measure(&format!("GET /api/terms?q={q}"), true, async || {
            s.req(reqwest::Method::GET, &path)
                .send()
                .await
                .unwrap()
                .status()
        })
        .await;
        results.push((r.0, Some(Duration::from_millis(20))));
    }
    print_table("自动补全，5 万词条", &results);
    server.stop().await;
    assert_limits(&results);
}

/// B12 ③：提交（100 个词条、10 个条目、500 字符 NL、2 条 reject）与读取基准。
#[tokio::test]
#[ignore = "性能测量：cargo test --release -p descrit-server --test perf -- --ignored --nocapture --test-threads 1"]
async fn commit_and_read_latency() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    dev_seed(&data, 20_000, true);
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data),
        ..Options::default()
    })
    .await;
    let s = &server;
    // 一个有待审提议（至少 2 个条目）的资源
    let (_, page) = s
        .post(
            "/api/assets/query",
            "/api/assets/query",
            json!({"filter": {"has_pending_proposals": true}, "limit": 50}),
        )
        .await;
    let mut chosen = None;
    for a in page["items"].as_array().unwrap() {
        let id = a["asset_id"].as_str().unwrap().to_string();
        let (_, list) = s
            .get(
                "/api/assets/{asset_id}/proposals",
                &format!("/api/assets/{id}/proposals"),
            )
            .await;
        let p = &list["items"][0];
        if p["entries"].as_array().unwrap().len() >= 2 {
            chosen = Some((
                id,
                a["revision"].as_u64().unwrap(),
                p.clone(),
                a["width"].as_u64().unwrap(),
                a["height"].as_u64().unwrap(),
            ));
            break;
        }
    }
    let (asset, mut revision, proposal, w, h) = chosen.expect("asset with a pending proposal");
    let keys: Vec<String> = proposal["entries"]
        .as_array()
        .unwrap()
        .iter()
        .take(2)
        .map(|e| e["key"].as_str().unwrap().to_string())
        .collect();
    let rejected: HashSet<String> = keys
        .iter()
        .map(|k| k.trim_start_matches("add:").to_string())
        .collect();
    let tags: Vec<String> = (1..400)
        .map(|i| format!("seed_t{i:05}"))
        .filter(|t| !rejected.contains(t))
        .take(101)
        .collect();
    let (hw, hh) = (w as f64 / 2.0, h as f64 / 2.0);
    let items: Vec<Value> = (0..10)
        .map(|i| json!({"id": format!("it_{i}"), "label": "object", "text": "a region", "bbox": [-hh / 2.0, -hw / 2.0, hh / 2.0, hw / 2.0], "terms": [&tags[i + 1], &tags[i + 2]]}))
        .collect();
    let nl = "A detailed description of the image. ".repeat(14);
    assert!(nl.len() >= 500);
    let commit_url = s.url(&format!("/api/assets/{asset}/baseline"));
    let mut flip = false;
    let r = measure("POST …/baseline（verify，100 词条、10 条目、500 字符 NL、2 条 reject）", true, async || {
        flip = !flip;
        // 交替两份内容，每次都产生新修订
        let body = json!({
            "action": "verify",
            "expected_revision": revision,
            "content": {"tags": if flip { &tags[..100] } else { &tags[1..101] }, "nl": nl, "rating": "general", "items": items},
            "reject": [{"proposal_id": proposal["proposal_id"], "keys": &keys}],
        });
        let res = s.client.post(&commit_url).bearer_auth(TOKEN).json(&body).send().await.unwrap();
        let status = res.status();
        let v: Value = res.json().await.unwrap();
        assert_eq!(v["changed"], true, "{v}");
        revision = v["baseline"]["revision"].as_u64().unwrap();
        status
    })
    .await;
    let mut results = vec![(r.0, Some(Duration::from_millis(30)))];
    let path = format!("/api/assets/{asset}/baseline");
    let r = measure("GET …/baseline（100 词条）", true, async || {
        s.req(reqwest::Method::GET, &path)
            .send()
            .await
            .unwrap()
            .status()
    })
    .await;
    results.push((r.0, Some(Duration::from_millis(15))));
    print_table("基准的提交与读取（2 万资源的库）", &results);
    server.stop().await;
    assert_limits(&results);
}
