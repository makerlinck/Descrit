//! `dev-seed` 与查询性能（M1 B5、M2a B12 ①–③；M2b B12 ①–⑤、⑥ 的词条浏览与补全、⑧ 的等价展开与统一、⑨ 的组合
//! 条件）。M2b 的测量用 `dev-seed --count 100000 --baselines --review` 的数据（例外见各测试的说明）。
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
    dev_seed_args(
        data_dir,
        count,
        if baselines { &["--baselines"] } else { &[] },
    )
}

/// `dev-seed --count N --baselines --review`（M2b 计划 §3.4.9；B12 的正式测量用 10 万资源）。
///
/// 写入 10 万资源约需 4 分钟。设置 `DESCRIT_PERF_REVIEW_DATA=<数据目录>`（事先用 `descrit-server --data-dir <目录>
/// dev-seed --count 100000 --baselines --review` 写好、之后没有启动过服务的目录）时，10 万资源的测试改为复制它
/// （测试会修改数据，每个测试一份副本）。
fn dev_seed_review(data_dir: &Path, count: u64) -> String {
    if count == 100_000
        && let Some(template) = std::env::var_os("DESCRIT_PERF_REVIEW_DATA")
    {
        let t = Instant::now();
        copy_dir(Path::new(&template), data_dir);
        return format!(
            "seeded {count} assets (copied from {} in {:.1?})",
            Path::new(&template).display(),
            t.elapsed()
        );
    }
    dev_seed_args(data_dir, count, &["--baselines", "--review"])
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else if entry.file_name() != "descrit.lock" {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn dev_seed_args(data_dir: &Path, count: u64, flags: &[&str]) -> String {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_descrit-server"));
    cmd.env_remove("DESCRIT_TOKEN")
        .arg("--data-dir")
        .arg(data_dir)
        .args(["dev-seed", "--count", &count.to_string()])
        .args(flags);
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

/// `dev-seed --review`（小规模，按 10 万资源的规模等比缩放）：数据经用例写入，启动检查通过（服务能启动），
/// assert_counts_consistent 的全部不变量成立；各类数据都能经接口读到。
#[tokio::test]
async fn dev_seed_review_passes_the_consistency_checks() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let out = dev_seed_review(&data, 3_000);
    assert!(out.contains("review: 60 unknown terms"), "{out}");
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data),
        ..Options::default()
    })
    .await;
    let s = &server;
    let (_, batches) = s.get("/api/review-batches", "/api/review-batches").await;
    let mut statuses: Vec<&str> = batches["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["status"].as_str().unwrap())
        .collect();
    statuses.sort();
    assert_eq!(
        statuses,
        ["cancelled", "failed", "open", "passed", "revoked"]
    );
    let open = batches["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["status"] == "open")
        .unwrap();
    assert_eq!(open["member_count"], 300);
    let decided =
        open["verdicts"]["pass"].as_u64().unwrap() + open["verdicts"]["fixed"].as_u64().unwrap();
    assert_eq!(decided, open["sampled_count"].as_u64().unwrap() / 2);
    let (_, stats) = s.get("/api/issues/stats", "/api/issues/stats").await;
    assert_eq!(stats["open_by_kind"]["unknown_terms"], 60);
    assert_eq!(stats["open_by_kind"]["batch_failed"], 1);
    assert!(
        stats["open_by_kind"]["pending_proposals"].as_u64().unwrap() > 100,
        "{stats}"
    );
    let (_, entities) = s.get("/api/entities", "/api/entities?limit=100").await;
    assert_eq!(entities["items"].as_array().unwrap().len(), 15);
    let (_, vocabularies) = s
        .get("/api/reference-vocabularies", "/api/reference-vocabularies")
        .await;
    assert_eq!(vocabularies["items"].as_array().unwrap().len(), 3);
    assert_eq!(vocabularies["items"][0]["term_count"], 4_500);
    let (_, issues) = s
        .get("/api/issues", "/api/issues?status=resolved&limit=10")
        .await;
    assert!(issues["next_cursor"].is_string());
    server.stop().await;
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

/// B5（M1）与 B12 ①（M2a），M2b B12 ⑧⑨：`dev-seed --count 100000 --baselines --review` 之后的查询延迟。
#[tokio::test]
#[ignore = "性能测量：cargo test --release -p descrit-server --test perf -- --ignored --nocapture --test-threads 1"]
async fn query_latency_100k() {
    const COUNT: u64 = 100_000;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let started = Instant::now();
    // B12 的数据（含 1 万个等价组；组的词条避开最常见的 100 个合成词条，下面自己记录的等价不冲突）
    let seeded = dev_seed_review(&data, COUNT);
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
    // B12 ⑧：另一个常见词条与一个约 2 万个资源的词条等价（组内 2 个资源库词条），筛选前者时展开为两者
    let grouped = "seed_t00002".to_string();
    let (partner, partner_usage) = term_with_usage(s, COUNT / 5).await;
    assert_ne!(partner, grouped);
    let (_, r) = s
        .post(
            "/api/terms/resolve",
            "/api/terms/resolve",
            json!({"names": [&grouped, &partner]}),
        )
        .await;
    let (st, g) = s
        .post(
            "/api/equivalences",
            "/api/equivalences",
            json!({"a": {"kind": "library", "term_id": r["items"][0]["exact"]["term_id"]},
                   "b": {"kind": "library", "term_id": r["items"][1]["exact"]["term_id"]}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{g}");
    let common2 = "seed_t00001".to_string();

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
        (
            format!("⑧ tags_include {grouped}，与 {partner}（{partner_usage} 个资源）等价"),
            json!({"tags_include": [&grouped]}),
        ),
        (
            "⑨ tags_include 常见词条 + review_states=[draft]".to_string(),
            json!({"tags_include": [&common], "review_states": ["draft"]}),
        ),
        (
            "⑨ tags_include 常见词条 + ratings=[general]".to_string(),
            json!({"tags_include": [&common], "ratings": ["general"]}),
        ),
        (
            format!("⑨ tags_include 常见词条 + 另一个常见词条 {common2}"),
            json!({"tags_include": [&common, &common2]}),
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

/// 直接写入 `n` 个像标签的名称（usage 按 Zipf 分布；测试数据，没有对应的基准行）。返回写入后的词条总数。
fn add_tag_like_terms(data: &Path, n: usize) -> i64 {
    let db = rusqlite::Connection::open(data.join("descrit.sqlite")).unwrap();
    db.execute_batch("BEGIN").unwrap();
    let mut st = db
        .prepare("INSERT OR IGNORE INTO terms (name, near_key, category, traits, usage_count) VALUES (?1, ?2, 'general', '', ?3)")
        .unwrap();
    let mut rng = 0x9E37_79B9_7F4A_7C15u64;
    let mut added = 0;
    while added < n {
        let name = word(&mut rng);
        let usage = 100_000 / (1 + added as i64);
        added += st
            .execute(rusqlite::params![
                name,
                descrit_domain::near_key(&name),
                usage
            ])
            .unwrap();
    }
    drop(st);
    db.execute_batch("COMMIT").unwrap();
    db.query_row("SELECT COUNT(*) FROM terms", [], |r| r.get(0))
        .unwrap()
}

/// M2a B12 ② 与 M2b B12 ⑥ 的场景：补全（M2a 的 9 个 q；`in_use=true` 的 5 个），`equivalent_qs` 中的 q 另测两种
/// （它们只经等价的参考词条命中，先断言结果中确有 `matched_equivalent`）；浏览按 name / usage、带 contains 或
/// in_use 的首页与深页。
async fn term_scenarios(s: &TestServer, equivalent_qs: &[&str]) -> Vec<(Stat, Option<Duration>)> {
    let get = |path: String| {
        let rb = s.req(reqwest::Method::GET, &path);
        async move { rb.send().await.unwrap().status() }
    };
    let mut results = Vec::new();
    for q in ["l", "b", "ha", "re", "lon", "bla", "ite", "_s", "zzq"] {
        let path = format!("/api/terms?q={q}&limit=20");
        let r = measure(&format!("GET /api/terms?q={q}"), true, async || {
            get(path.clone()).await
        })
        .await;
        results.push((r.0, Some(Duration::from_millis(20))));
    }
    // B12 ⑥：补全 in_use=true（界面的默认值）；zzq：没有命中（输入一个新名称时常见），包含组要看完全部词条
    for q in ["l", "ha", "lon", "_s", "zzq"] {
        let path = format!("/api/terms?q={q}&limit=20&in_use=true");
        let r = measure(
            &format!("GET /api/terms?q={q}&in_use=true"),
            true,
            async || get(path.clone()).await,
        )
        .await;
        results.push((r.0, Some(Duration::from_millis(20))));
    }
    // 补全的等价分支：从已启用参考词库的等价成员出发
    for q in equivalent_qs {
        for in_use in ["", "&in_use=true"] {
            let path = format!("/api/terms?q={q}&limit=20{in_use}");
            let (st, page) = s.get("/api/terms", &path).await;
            assert_eq!(st, StatusCode::OK, "{page}");
            let via = page["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|t| !t["matched_equivalent"].is_null())
                .count();
            assert!(via > 0, "{path}: 没有经等价命中的项 {page}");
            let r = measure(
                &format!("GET /api/terms?q={q}{in_use}（{via} 项经等价命中）"),
                true,
                async || get(path.clone()).await,
            )
            .await;
            results.push((r.0, Some(Duration::from_millis(20))));
        }
    }
    for browse in [
        "sort=name",
        "sort=usage",
        "sort=name&contains=ha",
        "sort=usage&contains=ha",
        "sort=name&in_use=true",
        "sort=usage&in_use=true",
        "sort=name&contains=zzq",
    ] {
        let first = format!("/api/terms?{browse}&limit=200");
        let far = term_cursor_far(s, browse).await;
        let deep = if far.is_empty() {
            first.clone()
        } else {
            format!("{first}&cursor={far}")
        };
        for (label, path) in [("首页", first), ("深页", deep)] {
            let r = measure(&format!("浏览 {browse} {label}"), true, async || {
                get(path.clone()).await
            })
            .await;
            results.push((r.0, Some(Duration::from_millis(30))));
        }
    }
    results
}

/// M2a B12 ②、M2b B12 ⑥：5 万个词条时 1–3 个字符的自动补全与浏览（没有等价数据）。
#[tokio::test]
#[ignore = "性能测量：cargo test --release -p descrit-server --test perf -- --ignored --nocapture --test-threads 1"]
async fn autocomplete_50k_terms() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    // 2 万个合成词条（带基准用量），再加 3 万个像标签的名称
    dev_seed(&data, 2_000, true);
    let total = add_tag_like_terms(&data, 30_000);
    assert!(total >= 50_000, "{total}");
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data),
        ..Options::default()
    })
    .await;
    let results = term_scenarios(&server, &[]).await;
    print_table(&format!("自动补全与浏览，{total} 个词条"), &results);
    server.stop().await;
    assert_limits(&results);
}

/// M2b B12 ⑥ 在 `dev-seed --count 100000 --baselines --review` 的数据上：2.2 万个资源库词条、3 个已启用的参考词库
/// （各 15 万个名称）、1 万个等价组（1 万个参考成员），再直接写入 3 万个像标签的名称凑够 5 万个词条。补全的等价
/// 分支（`matched_equivalent`）在这份数据上才有规模；ca / gi / sk / ho 只有参考词条以它们开头。
#[tokio::test]
#[ignore = "性能测量：cargo test --release -p descrit-server --test perf -- --ignored --nocapture --test-threads 1"]
async fn autocomplete_review_100k() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let seeded = dev_seed_review(&data, 100_000);
    let total = add_tag_like_terms(&data, 30_000);
    assert!(total >= 50_000, "{total}");
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data),
        ..Options::default()
    })
    .await;
    let results = term_scenarios(&server, &["ca", "gi", "sk", "ho"]).await;
    println!("\n{seeded}");
    print_table(
        &format!("自动补全与浏览，--review 数据 + 3 万个名称（{total} 个词条，1 万个等价组）"),
        &results,
    );
    server.stop().await;
    assert_limits(&results);
}

/// 浏览 `query` 时尽量靠后的游标（每页 500 个，最多走 80 页）；结果不足一页时为空串（与首页相同）。
async fn term_cursor_far(s: &TestServer, query: &str) -> String {
    let mut cursor = String::new();
    for _ in 0..80 {
        let path = if cursor.is_empty() {
            format!("/api/terms?{query}&limit=500")
        } else {
            format!("/api/terms?{query}&limit=500&cursor={cursor}")
        };
        let (_, page) = s.get("/api/terms", &path).await;
        match page["next_cursor"].as_str() {
            Some(c) => cursor = c.to_string(),
            None => break,
        }
    }
    cursor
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

/// 某个问题列表逐页（limit 500）读到第 `position` 项附近，返回那里的游标（深分页的起点）。
async fn issue_cursor_at(s: &TestServer, query: &str, position: usize) -> String {
    let mut cursor: Option<String> = None;
    for _ in 0..position / 500 {
        let mut path = format!("/api/issues?limit=500&{query}");
        if let Some(c) = &cursor {
            path.push_str(&format!("&cursor={c}"));
        }
        let (st, page) = s.get("/api/issues", &path).await;
        assert_eq!(st, StatusCode::OK, "{page}");
        cursor = Some(
            page["next_cursor"]
                .as_str()
                .expect("deep enough")
                .to_string(),
        );
    }
    cursor.unwrap()
}

/// B12 ⑤：问题列表（10 万个历史问题 + 约 1.1 万个 open）首页与深页 p95 < 30 ms，`/api/issues/stats` p95 < 5 ms，
/// `has_issues=true` 的资源首页 p95 < 50 ms。数据为 `dev-seed --count 100000 --baselines --review`（经用例写入，
/// 不再直接改库）。
#[tokio::test]
#[ignore = "性能测量：cargo test --release -p descrit-server --test perf -- --ignored --nocapture --test-threads 1"]
async fn issues_latency_100k() {
    const COUNT: u64 = 100_000;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let started = Instant::now();
    // B12 ⑤ 的数据：约 9 000 个 open 的 pending_proposals 问题（verified 资源的 30% 有待审提议）、2 000 个 open 的
    // unknown_terms 问题与 10 万个已解决的历史问题，都由 dev-seed --review 经用例写入
    let seeded = dev_seed_review(&data, COUNT);
    let seed_time = started.elapsed();
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data),
        ..Options::default()
    })
    .await;
    let s = &server;
    let (_, stats) = s.get("/api/issues/stats", "/api/issues/stats").await;
    let (_, library) = s.get("/api/library/stats", "/api/library/stats").await;
    let open_pending = stats["open_by_kind"]["pending_proposals"].as_u64().unwrap();
    assert!((7_000..11_000).contains(&open_pending), "{stats}");
    println!(
        "open {}，with_issues {}，active {}",
        stats["open"], library["with_issues"], library["active"]
    );
    let deep_open = issue_cursor_at(s, "status=open", 8_000).await;
    let deep_resolved = issue_cursor_at(s, "status=resolved", 90_000).await;
    let all = "status=open&status=dismissed&status=resolved";
    let deep_all = issue_cursor_at(s, all, 95_000).await;
    let deep_kind = issue_cursor_at(s, "kind=unknown_terms&status=resolved", 20_000).await;

    let get = |path: String| {
        let rb = s.req(reqwest::Method::GET, &path);
        async move { rb.send().await.unwrap().status() }
    };
    let post = |body: Value| {
        let rb = s
            .req(reqwest::Method::POST, "/api/assets/query")
            .json(&body);
        async move { rb.send().await.unwrap().status() }
    };
    let list = Some(Duration::from_millis(30));
    let mut results = Vec::new();
    let mut push = |r: (Stat, bool), limit: Option<Duration>| results.push((r.0, limit));
    for (name, path) in [
        ("问题列表 首页 open（limit 100）", "/api/issues".to_string()),
        (
            "问题列表 深页 open（第 8000 项起）",
            format!("/api/issues?cursor={deep_open}"),
        ),
        (
            "问题列表 首页 resolved",
            "/api/issues?status=resolved".to_string(),
        ),
        (
            "问题列表 深页 resolved（第 90000 项起）",
            format!("/api/issues?status=resolved&cursor={deep_resolved}"),
        ),
        ("问题列表 首页 全部状态", format!("/api/issues?{all}")),
        (
            "问题列表 深页 全部状态（第 95000 项起）",
            format!("/api/issues?{all}&cursor={deep_all}"),
        ),
        (
            "问题列表 深页 kind=unknown_terms、resolved（第 20000 项起）",
            format!("/api/issues?kind=unknown_terms&status=resolved&cursor={deep_kind}"),
        ),
        (
            "问题列表 首页 open（limit 500）",
            "/api/issues?limit=500".to_string(),
        ),
    ] {
        push(
            measure(name, true, async || get(path.clone()).await).await,
            list,
        );
    }
    push(
        measure("GET /api/issues/stats", true, async || {
            get("/api/issues/stats".to_string()).await
        })
        .await,
        Some(Duration::from_millis(5)),
    );
    push(
        measure(
            "资源首页 has_issues=true（limit 200）",
            true,
            async || post(json!({"filter": {"has_issues": true}})).await,
        )
        .await,
        Some(Duration::from_millis(50)),
    );
    push(
        measure(
            "资源首页 has_issues=true + review_states=[verified]",
            false,
            async || {
                post(json!({"filter": {"has_issues": true, "review_states": ["verified"]}})).await
            },
        )
        .await,
        None,
    );
    push(
        measure(
            "资源首页 has_issues=true + tags_include 常见词条",
            false,
            async || {
                post(json!({"filter": {"has_issues": true, "tags_include": ["seed_t00000"]}})).await
            },
        )
        .await,
        None,
    );
    push(
        measure("GET /api/library/stats", false, async || {
            get("/api/library/stats".to_string()).await
        })
        .await,
        None,
    );
    println!("\n{seeded}（{:.1} s）", seed_time.as_secs_f64());
    print_table("问题队列，10 万资源、10 万历史问题", &results);
    server.stop().await;
    assert_limits(&results);
}

// ---------- 抽检批次（M2b B12 ①–④ 的快速检查） ----------

/// 采样：`call` 返回本次要计入的耗时（可以在其中做不计时的准备与清理）。
async fn sample(
    name: &str,
    warmup: usize,
    runs: usize,
    mut call: impl AsyncFnMut() -> Duration,
) -> Stat {
    for _ in 0..warmup {
        call().await;
    }
    let mut samples = Vec::with_capacity(runs);
    for _ in 0..runs {
        samples.push(call().await);
    }
    samples.sort();
    let pct = |p: f64| samples[((runs as f64 * p).ceil() as usize).min(runs) - 1];
    Stat {
        name: name.to_string(),
        p50: pct(0.50),
        p95: pct(0.95),
        max: *samples.last().unwrap(),
    }
}

/// 不经契约校验的请求（计时只含服务端与传输）。
async fn raw(
    s: &TestServer,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut rb = s.req(method, path);
    if let Some(b) = body {
        rb = rb.json(&b);
    }
    let res = rb.send().await.unwrap();
    let status = res.status();
    let bytes = res.bytes().await.unwrap();
    let v = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, v)
}

async fn timed(
    s: &TestServer,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
    want: StatusCode,
) -> (Duration, Value) {
    let t = Instant::now();
    let (st, v) = raw(s, method, path, body).await;
    let elapsed = t.elapsed();
    assert_eq!(st, want, "{path}: {v}");
    (elapsed, v)
}

/// 筛选结果的全部 asset_id（逐页，limit 500）。
async fn all_ids(s: &TestServer, filter: Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let page = query(s, json!({"filter": filter, "limit": 500, "cursor": cursor})).await;
        out.extend(
            page["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a["asset_id"].as_str().unwrap().to_string()),
        );
        cursor = page["next_cursor"].clone();
        if cursor.is_null() {
            return out;
        }
    }
}

fn batch_body(title: &str, selection: Value, rate: f64, threshold: f64) -> Value {
    json!({"title": title, "selection": selection, "sample_rate": rate, "pass_threshold": threshold, "sample_seed": title})
}

async fn wait_job_done(s: &TestServer, job: &str) -> Duration {
    let t = Instant::now();
    loop {
        let (_, j) = raw(s, reqwest::Method::GET, &format!("/api/jobs/{job}"), None).await;
        if j["status"] == "done" {
            return t.elapsed();
        }
        assert!(
            ["queued", "running"].contains(&j["status"].as_str().unwrap()),
            "{j}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// 抽中、尚无结论的成员逐个确认（内容不变，记 pass），返回每次提交的耗时。
async fn confirm_sampled(s: &TestServer, batch: &str) -> Vec<Duration> {
    let mut sampled = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut p =
            format!("/api/review-batches/{batch}/members?sampled=true&verdict=pending&limit=1000");
        if let Some(c) = &cursor {
            p.push_str(&format!("&cursor={c}"));
        }
        let (_, page) = raw(s, reqwest::Method::GET, &p, None).await;
        sampled.extend(
            page["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["asset_id"].as_str().unwrap().to_string()),
        );
        match page["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_string()),
            None => break,
        }
    }
    let mut times = Vec::with_capacity(sampled.len());
    for a in &sampled {
        let (_, b) = raw(
            s,
            reqwest::Method::GET,
            &format!("/api/assets/{a}/baseline"),
            None,
        )
        .await;
        let body = json!({"action": "verify", "expected_revision": b["revision"], "content": b["content"]});
        let (t, r) = timed(
            s,
            reqwest::Method::POST,
            &format!("/api/assets/{a}/baseline"),
            Some(body),
            StatusCode::OK,
        )
        .await;
        assert_eq!(r["batch_verdict"], "pass", "{r}");
        times.push(t);
    }
    times
}

fn stat_of(name: &str, mut samples: Vec<Duration>) -> Stat {
    samples.sort();
    let n = samples.len();
    let pct = |p: f64| samples[((n as f64 * p).ceil() as usize).min(n) - 1];
    Stat {
        name: name.to_string(),
        p50: pct(0.5),
        p95: pct(0.95),
        max: *samples.last().unwrap(),
    }
}

/// B12 ① 与 ② 的 10 万成员部分：发起 10 万成员的批次 < 5 s，决定 p95 < 50 ms，升级 10 万成员 < 120 s。
///
/// 只有草稿（与 derived）可以入批，`dev-seed --review` 的 10 万资源中约 3.8 万个草稿，凑不出 10 万个成员；这里用
/// `dev-seed --count 150000 --baselines` 再把 verified 改为 draft（计划 B12 ①：15 万资源、草稿的库；直接写库，计数
/// 由触发器维护，服务启动时的一致性检查核对），使可以入批的草稿至多 10 万个（成员上限；dev-seed 的状态是随机的，
/// 全部改写时有时略多于 10 万）。只改没有待审提议的 verified（改为草稿后不会留下 pending_proposals 问题）。其余
/// B12 ①–④ 的场景在 `review_batches_latency`（`--review` 的数据）。
#[tokio::test]
#[ignore = "性能测量：cargo test --release -p descrit-server --test perf -- --ignored --nocapture --test-threads 1"]
async fn review_batches_100k_members() {
    use reqwest::Method;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let t = Instant::now();
    println!("{}", dev_seed(&data, 150_000, true));
    println!("dev-seed 150k: {:.1} s", t.elapsed().as_secs_f64());
    {
        let db = rusqlite::Connection::open(data.join("descrit.sqlite")).unwrap();
        db.execute_batch(
            "UPDATE baselines SET review_state = 'draft'
              WHERE rid IN (
                SELECT b.rid FROM baselines b JOIN assets a ON a.rid = b.rid
                 WHERE b.review_state = 'verified' AND b.pending_proposals = 0 AND a.status = 'active'
                 ORDER BY b.rid
                 LIMIT max(0, 100000 - (
                   SELECT COUNT(*) FROM baselines b JOIN assets a ON a.rid = b.rid
                    WHERE a.status = 'active' AND b.review_state IN ('draft', 'derived'))))",
        )
        .unwrap();
    }
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data),
        ..Options::default()
    })
    .await;
    let s = &server;
    let mut once: Vec<(String, Duration, Duration)> = Vec::new();

    // ---------- 10 万成员 ----------
    let drafts = json!({"kind": "filter", "filter": {"review_states": ["draft"]}});
    let (_, pre) = raw(
        s,
        Method::POST,
        "/api/review-batches/preview",
        Some(json!({"selection": drafts, "sample_rate": 0.02})),
    )
    .await;
    let eligible = pre["eligible"].as_u64().unwrap();
    println!("eligible drafts: {eligible}");
    assert!((90_000..=100_000).contains(&eligible), "{pre}");
    let mut create_100k = Vec::new();
    for i in 0..3 {
        let (t, b) = timed(
            s,
            Method::POST,
            "/api/review-batches",
            Some(batch_body(&format!("big-{i}"), drafts.clone(), 0.02, 0.9)),
            StatusCode::CREATED,
        )
        .await;
        create_100k.push(t);
        let id = b["batch_id"].as_str().unwrap().to_string();
        if i < 2 {
            timed(
                s,
                Method::POST,
                &format!("/api/review-batches/{id}/cancel"),
                None,
                StatusCode::OK,
            )
            .await;
            continue;
        }
        assert_eq!(b["member_count"], eligible);
        confirm_sampled(s, &id).await;
        let (t, b) = timed(
            s,
            Method::POST,
            &format!("/api/review-batches/{id}/decide"),
            None,
            StatusCode::OK,
        )
        .await;
        once.push((
            format!("决定（{eligible} 个成员，通过）"),
            t,
            Duration::from_millis(50),
        ));
        let job = b["job_id"].as_str().unwrap().to_string();
        let took = wait_job_done(s, &job).await;
        let (_, j) = raw(s, Method::GET, &format!("/api/jobs/{job}"), None).await;
        println!("promote 100k: {:.1} s {}", took.as_secs_f64(), j["result"]);
        once.push((
            format!(
                "升级任务（{} 个未抽中的成员）",
                eligible - b["sampled_count"].as_u64().unwrap()
            ),
            took,
            Duration::from_secs(120),
        ));
        let (_, b) = timed(
            s,
            Method::POST,
            &format!("/api/review-batches/{id}/revoke"),
            None,
            StatusCode::OK,
        )
        .await;
        let took = wait_job_done(s, b["job_id"].as_str().unwrap()).await;
        once.push((
            "撤销任务（同上）".to_string(),
            took,
            Duration::from_secs(120),
        ));
    }
    create_100k.sort();
    once.push((
        format!("发起 {eligible} 个成员的批次（3 次的中位数）"),
        create_100k[1],
        Duration::from_secs(5),
    ));

    println!(
        "\n抽检批次（15 万资源、约 10 万草稿的库）\n\n| 单次 | 耗时 | 要求 |\n| --- | ---: | --- |"
    );
    for (name, took, limit) in &once {
        println!(
            "| {name} | {:.3} s | < {:.3} s |",
            took.as_secs_f64(),
            limit.as_secs_f64()
        );
    }
    server.stop().await;
    if !cfg!(debug_assertions) {
        for (name, took, limit) in &once {
            assert!(took < limit, "{name}: {took:?} >= {limit:?}");
        }
    }
}

/// B12 ①–④（1 万成员）：`dev-seed --count 100000 --baselines --review` 的数据。① 预览 1 万成员 p95 < 200 ms，发起
/// 1 万成员的批次 p95 < 500 ms；② 决定 p95 < 50 ms，升级 1 万成员 < 15 s；③ 读取批次 p95 < 10 ms，成员列表首页与
/// 深页 p95 < 30 ms；④ 记录结论的提交 p95 < 30 ms。③④② 用 dev-seed 建好的 1 万成员的 open 批次（抽中 2%，一半已有
/// 结论）；新建的批次取不在它之中的草稿。10 万成员的部分见 `review_batches_100k_members`。
#[tokio::test]
#[ignore = "性能测量：cargo test --release -p descrit-server --test perf -- --ignored --nocapture --test-threads 1"]
async fn review_batches_latency() {
    use reqwest::Method;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let t = Instant::now();
    println!("{}", dev_seed_review(&data, 100_000));
    println!("dev-seed --review 100k: {:.1} s", t.elapsed().as_secs_f64());
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data),
        ..Options::default()
    })
    .await;
    let s = &server;
    let mut results: Vec<(Stat, Option<Duration>)> = Vec::new();
    let mut once: Vec<(String, Duration, Duration)> = Vec::new();
    let (_, open) = raw(s, Method::GET, "/api/review-batches?status=open", None).await;
    let open_id = open["items"][0]["batch_id"].as_str().unwrap().to_string();
    assert_eq!(open["items"][0]["member_count"], 10_000, "{open}");
    let in_open: HashSet<String> = all_ids(s, json!({"review_batch": {"batch_id": open_id}}))
        .await
        .into_iter()
        .collect();
    assert_eq!(in_open.len(), 10_000);
    let fresh_drafts = async || -> Vec<String> {
        all_ids(s, json!({"review_states": ["draft"]}))
            .await
            .into_iter()
            .filter(|a| !in_open.contains(a))
            .take(10_000)
            .collect()
    };

    // ---------- 1 万成员 ----------
    let ids = fresh_drafts().await;
    assert_eq!(ids.len(), 10_000);
    let selection = json!({"kind": "ids", "ids": ids});
    let preview = json!({"selection": selection, "sample_rate": 0.02});
    let st = sample("预览 1 万成员", 3, 50, async || {
        timed(
            s,
            Method::POST,
            "/api/review-batches/preview",
            Some(preview.clone()),
            StatusCode::OK,
        )
        .await
        .0
    })
    .await;
    results.push((st, Some(Duration::from_millis(200))));
    let mut n = 0;
    let st = sample(
        "发起 1 万成员的批次（之后取消，不计时）",
        3,
        30,
        async || {
            n += 1;
            let (t, b) = timed(
                s,
                Method::POST,
                "/api/review-batches",
                Some(batch_body(&format!("c{n}"), selection.clone(), 0.02, 0.9)),
                StatusCode::CREATED,
            )
            .await;
            let id = b["batch_id"].as_str().unwrap();
            timed(
                s,
                Method::POST,
                &format!("/api/review-batches/{id}/cancel"),
                None,
                StatusCode::OK,
            )
            .await;
            t
        },
    )
    .await;
    results.push((st, Some(Duration::from_millis(500))));
    // 决定：pass_threshold = 1 时一个 fixed 即可提前判定失败（同样释放 1 万个成员的名额）
    let st = sample("决定（1 万成员，提前失败）", 2, 20, async || {
        n += 1;
        let (_, b) = timed(s, Method::POST, "/api/review-batches", Some(batch_body(&format!("d{n}"), selection.clone(), 0.02, 1.0)), StatusCode::CREATED).await;
        let id = b["batch_id"].as_str().unwrap().to_string();
        let (_, m) = raw(s, Method::GET, &format!("/api/review-batches/{id}/members?sampled=true&limit=1"), None).await;
        let a = m["items"][0]["asset_id"].as_str().unwrap();
        let (_, base) = raw(s, Method::GET, &format!("/api/assets/{a}/baseline"), None).await;
        let mut content = base["content"].clone();
        content["tags"].as_array_mut().unwrap().push(json!("perf_fix"));
        let body = json!({"action": "save_draft", "expected_revision": base["revision"], "content": content});
        timed(s, Method::POST, &format!("/api/assets/{a}/baseline"), Some(body), StatusCode::OK).await;
        let (_, base) = raw(s, Method::GET, &format!("/api/assets/{a}/baseline"), None).await;
        let body = json!({"action": "verify", "expected_revision": base["revision"], "content": base["content"]});
        let (_, r) = timed(s, Method::POST, &format!("/api/assets/{a}/baseline"), Some(body), StatusCode::OK).await;
        assert_eq!(r["batch_verdict"], "fixed");
        let (t, b) = timed(s, Method::POST, &format!("/api/review-batches/{id}/decide"), None, StatusCode::OK).await;
        assert_eq!(b["status"], "failed");
        t
    })
    .await;
    results.push((st, Some(Duration::from_millis(50))));
    // ③④②：dev-seed 建好的 open 批次（1 万成员，抽中 200 个，一半已有结论）
    let id = open_id.clone();
    let one = format!("/api/review-batches/{id}");
    let st = sample("GET /api/review-batches/{id}", 20, 200, async || {
        timed(s, Method::GET, &one, None, StatusCode::OK).await.0
    })
    .await;
    results.push((st, Some(Duration::from_millis(10))));
    let first = format!("/api/review-batches/{id}/members?limit=200");
    let st = sample("成员列表 首页（limit 200）", 20, 200, async || {
        timed(s, Method::GET, &first, None, StatusCode::OK).await.0
    })
    .await;
    results.push((st, Some(Duration::from_millis(30))));
    let mut cursor = String::new();
    let mut seen = 0;
    while seen < 9_000 {
        let mut p = format!("/api/review-batches/{id}/members?limit=1000");
        if !cursor.is_empty() {
            p.push_str(&format!("&cursor={cursor}"));
        }
        let (_, page) = raw(s, Method::GET, &p, None).await;
        seen += page["items"].as_array().unwrap().len();
        cursor = page["next_cursor"].as_str().unwrap().to_string();
    }
    let deep = format!("/api/review-batches/{id}/members?limit=200&cursor={cursor}");
    let st = sample(
        "成员列表 深页（第 9000 项起）",
        20,
        200,
        async || timed(s, Method::GET, &deep, None, StatusCode::OK).await.0,
    )
    .await;
    results.push((st, Some(Duration::from_millis(30))));
    let deep_sampled =
        format!("/api/review-batches/{id}/members?limit=50&verdict=pending&verdict=pass");
    let st = sample(
        "成员列表 按结论筛选（pending + pass）",
        20,
        200,
        async || {
            timed(s, Method::GET, &deep_sampled, None, StatusCode::OK)
                .await
                .0
        },
    )
    .await;
    results.push((st, None));
    let st = sample(
        "资源首页 review_batch（1 万成员）",
        20,
        200,
        async || {
            timed(
                s,
                Method::POST,
                "/api/assets/query",
                Some(json!({"filter": {"review_batch": {"batch_id": id}}, "limit": 200})),
                StatusCode::OK,
            )
            .await
            .0
        },
    )
    .await;
    results.push((st, None));
    let st = sample("资源首页 review_batch + sampled=false + review_states=[draft]", 20, 200, async || {
        timed(s, Method::POST, "/api/assets/query", Some(json!({"filter": {"review_batch": {"batch_id": id, "sampled": false}, "review_states": ["draft"]}, "limit": 200})), StatusCode::OK).await.0
    })
    .await;
    results.push((st, None));
    let commits = confirm_sampled(s, &id).await;
    results.push((
        stat_of(
            &format!("记录结论的提交（verify，{} 次）", commits.len()),
            commits,
        ),
        Some(Duration::from_millis(30)),
    ));
    let (t, b) = timed(
        s,
        Method::POST,
        &format!("/api/review-batches/{id}/decide"),
        None,
        StatusCode::OK,
    )
    .await;
    once.push((
        "决定（1 万成员，通过）".to_string(),
        t,
        Duration::from_millis(50),
    ));
    let took = wait_job_done(s, b["job_id"].as_str().unwrap()).await;
    once.push((
        "升级任务（9 800 个未抽中的成员）".to_string(),
        took,
        Duration::from_secs(15),
    ));

    print_table("抽检批次（dev-seed --review，10 万资源）", &results);
    println!("\n| 单次 | 耗时 | 要求 |\n| --- | ---: | --- |");
    for (name, took, limit) in &once {
        println!(
            "| {name} | {:.3} s | < {:.3} s |",
            took.as_secs_f64(),
            limit.as_secs_f64()
        );
    }
    server.stop().await;
    assert_limits(&results);
    if !cfg!(debug_assertions) {
        for (name, took, limit) in &once {
            assert!(took < limit, "{name}: {took:?} >= {limit:?}");
        }
    }
}

// ---------- 统一资源库中的词条记录（M2b B12 ⑧ 的统一部分，快速检查） ----------

/// B12 ⑧：统一预览（约 1 万个基准）p95 < 100 ms，统一任务改写约 1 万个基准 < 30 s。数据为
/// `dev-seed --count 100000 --baselines --review`；取用量最接近 1 万的合成词条，与一个新词条记录等价，再统一到
/// 新词条（被改写的基准中约十分之一是 open 批次的成员，入批修订随之更新）。
#[tokio::test]
#[ignore = "性能测量：cargo test --release -p descrit-server --test perf -- --ignored --nocapture --test-threads 1"]
async fn unify_latency_100k() {
    use reqwest::Method;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let t = Instant::now();
    println!("{}", dev_seed_review(&data, 100_000));
    println!("dev-seed --review 100k: {:.1} s", t.elapsed().as_secs_f64());
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data),
        ..Options::default()
    })
    .await;
    let s = &server;
    let (other, usage) = term_with_usage(s, 10_000).await;
    let (_, r) = s
        .post(
            "/api/terms/resolve",
            "/api/terms/resolve",
            json!({"names": [&other]}),
        )
        .await;
    let other_id = r["items"][0]["exact"]["term_id"].clone();
    let (st, rep) = s
        .post(
            "/api/terms",
            "/api/terms",
            json!({"name": "perf_unify_rep", "category": "general"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{rep}");
    let rep_id = rep["term_id"].clone();
    let (st, g) = s
        .post(
            "/api/equivalences",
            "/api/equivalences",
            json!({"a": {"kind": "library", "term_id": rep_id}, "b": {"kind": "library", "term_id": other_id}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{g}");
    let group = g["group_id"].as_str().unwrap().to_string();
    let body = json!({"representative": rep_id});
    let preview = format!("/api/equivalences/{group}/unify/preview");
    let (_, p) = raw(s, Method::POST, &preview, Some(body.clone())).await;
    assert_eq!(p["total"], usage, "{p}");
    println!(
        "统一 {other}（{usage} 个基准，其中 {} 个是 open 批次的成员）",
        p["open_batch_members"]
    );
    let mut results = Vec::new();
    let r = measure(
        &format!("统一预览（{usage} 个基准）"),
        true,
        async || {
            s.req(Method::POST, &preview)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status()
        },
    )
    .await;
    results.push((r.0, Some(Duration::from_millis(100))));
    let (_, job) = timed(
        s,
        Method::POST,
        &format!("/api/equivalences/{group}/unify"),
        Some(body.clone()),
        StatusCode::ACCEPTED,
    )
    .await;
    let job = job["job_id"].as_str().unwrap().to_string();
    let took = wait_job_done(s, &job).await;
    let (_, j) = raw(s, Method::GET, &format!("/api/jobs/{job}"), None).await;
    assert_eq!(
        j["result"],
        json!({"kind": "term_unify", "rewritten": usage, "skipped": 0})
    );
    print_table(
        "统一资源库中的词条记录（dev-seed --review，10 万资源）",
        &results,
    );
    println!(
        "\n| 单次 | 耗时 | 要求 |\n| --- | ---: | --- |\n| 统一任务改写 {usage} 个基准 | {:.3} s | < 30 s |",
        took.as_secs_f64()
    );
    server.stop().await;
    assert_limits(&results);
    if !cfg!(debug_assertions) {
        assert!(took < Duration::from_secs(30), "{took:?}");
    }
}
