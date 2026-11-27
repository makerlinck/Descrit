//! M3 的性能测量（plans/M3-datasets.md §3.5 B11 ①–⑧）：`dev-seed --count 100000 --baselines --review --datasets`
//! 的数据（10 万资源；「seed · 全部资源」数据集以全部 active 资源为成员，「booru tags · 通用」目标）。
//!
//! 默认不运行：
//! `cargo test --release -p descrit-server --test perf_m3 -- --ignored --nocapture --test-threads 1`
//!
//! 设置 `DESCRIT_PERF_M3_DATA=<数据目录>`（事先用 `descrit-server --data-dir <目录> dev-seed --count 100000
//! --baselines --review --datasets` 写好、之后没有启动过服务的目录）时复制它，否则现场写入（约 5 分钟）。
//! ⑦ 另外为 1 万个资源写入合成的 CAS 文件（每个 `DESCRIT_PERF_M3_FILE_KB` KiB，默认 100），共需约 3 GB 的临时空间
//! （`TMPDIR`）。设置 `DESCRIT_PERF_M3_KEEP=<不存在的目录>` 时数据写在那里、测试结束后保留，用来在同一个库（两次
//! 10 万成员的构建）上测量启动检查：`DESCRIT_STARTUP_CHECK_DB=<目录>/data/descrit.sqlite cargo test --release
//! -p descrit-store startup_checks_on_existing_db -- --ignored --nocapture`。

mod common;
mod m3;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::*;
use m3::*;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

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

fn seed(data_dir: &Path) -> String {
    if let Some(template) = std::env::var_os("DESCRIT_PERF_M3_DATA") {
        let t = Instant::now();
        copy_dir(Path::new(&template), data_dir);
        return format!(
            "copied {} in {:.1?}",
            Path::new(&template).display(),
            t.elapsed()
        );
    }
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_descrit-server"))
        .env_remove("DESCRIT_TOKEN")
        .arg("--data-dir")
        .arg(data_dir)
        .args([
            "dev-seed",
            "--count",
            "100000",
            "--baselines",
            "--review",
            "--datasets",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn db_bytes(data_dir: &Path) -> u64 {
    ["descrit.sqlite", "descrit.sqlite-wal"]
        .iter()
        .filter_map(|f| std::fs::metadata(data_dir.join(f)).ok())
        .map(|m| m.len())
        .sum()
}

/// 数据库的有效大小：页数 × 页大小 − 空闲页（WAL 检查点之后读，删除留下的空闲页会被之后的写入复用）。
fn db_used(data_dir: &Path) -> u64 {
    let db = rusqlite::Connection::open(data_dir.join("descrit.sqlite")).unwrap();
    let _: i64 = db
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
        .unwrap();
    let get = |p: &str| -> u64 {
        db.query_row(&format!("PRAGMA {p}"), [], |r| r.get::<_, i64>(0))
            .unwrap() as u64
    };
    (get("page_count") - get("freelist_count")) * get("page_size")
}

struct Stat {
    name: String,
    p50: Duration,
    p95: Duration,
    max: Duration,
    limit: Option<Duration>,
}

async fn sample(
    name: &str,
    limit: Option<u64>,
    warmup: usize,
    runs: usize,
    mut call: impl AsyncFnMut() -> Duration,
) -> Stat {
    for _ in 0..warmup {
        call().await;
    }
    let mut v = Vec::with_capacity(runs);
    for _ in 0..runs {
        v.push(call().await);
    }
    v.sort();
    let pct = |p: f64| v[((runs as f64 * p).ceil() as usize).min(runs) - 1];
    Stat {
        name: name.into(),
        p50: pct(0.5),
        p95: pct(0.95),
        max: *v.last().unwrap(),
        limit: limit.map(Duration::from_millis),
    }
}

/// 不经契约校验的 GET / POST（计时只含服务端与传输），返回耗时。
async fn timed(
    s: &TestServer,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (Duration, Value) {
    let mut rb = s.req(method, path);
    if let Some(b) = body {
        rb = rb.json(&b);
    }
    let t = Instant::now();
    let res = rb.send().await.unwrap();
    let st = res.status();
    let bytes = res.bytes().await.unwrap();
    let elapsed = t.elapsed();
    assert!(
        st.is_success(),
        "{path}: {st} {}",
        String::from_utf8_lossy(&bytes)
    );
    let v = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (elapsed, v)
}

fn print(title: &str, stats: &[Stat]) {
    let ms = |d: Duration| format!("{:.2}", d.as_secs_f64() * 1000.0);
    println!(
        "\n{title}\n\n| 场景 | p50 (ms) | p95 (ms) | max (ms) | 要求 p95 |\n| --- | ---: | ---: | ---: | --- |"
    );
    for s in stats {
        println!(
            "| {} | {} | {} | {} | {} |",
            s.name,
            ms(s.p50),
            ms(s.p95),
            ms(s.max),
            s.limit
                .map_or("参考".into(), |l| format!("< {} ms", l.as_millis()))
        );
    }
}

/// 新建构建并计时：请求本身（冻结快照）与编译任务（从请求到任务结束）。
async fn timed_build(s: &TestServer, ds: &str, body: Value) -> (Duration, Duration, Value) {
    let t = Instant::now();
    let (create, b) = timed(
        s,
        Method::POST,
        &format!("/api/datasets/{ds}/builds"),
        Some(body),
    )
    .await;
    let job = b["runs"][0]["job_id"].as_str().unwrap().to_string();
    loop {
        let (_, j) = timed(s, Method::GET, &format!("/api/jobs/{job}"), None).await;
        if j["status"] == "done" {
            break;
        }
        assert!(j["status"] == "running" || j["status"] == "queued", "{j}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let compile = t.elapsed();
    let b = get_build(s, b["build_id"].as_str().unwrap()).await;
    (create, compile, b)
}

/// 游标：从开头逐页取到第 `position` 项之后。
async fn cursor_after(s: &TestServer, path: &str, position: usize) -> String {
    let mut cursor: Option<String> = None;
    for _ in 0..position / 500 {
        let sep = if path.contains('?') { '&' } else { '?' };
        let mut p = format!("{path}{sep}limit=500");
        if let Some(c) = &cursor {
            p.push_str(&format!("&cursor={c}"));
        }
        let (_, page) = timed(s, Method::GET, &p, None).await;
        cursor = page["next_cursor"].as_str().map(str::to_string);
    }
    cursor.expect("deep cursor")
}

fn dir_bytes(dir: &Path) -> (u64, u64) {
    let (mut files, mut bytes) = (0, 0);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            } else {
                files += 1;
                bytes += e.metadata().unwrap().len();
            }
        }
    }
    (files, bytes)
}

// 多线程运行时（同服务进程）：服务端与测试中的客户端不在同一个线程上，zip 流的吞吐才有意义
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn m3_latency_100k() {
    let keep = std::env::var_os("DESCRIT_PERF_M3_KEEP").map(PathBuf::from);
    let tmp = match &keep {
        Some(_) => None,
        None => Some(tempfile::tempdir().unwrap()),
    };
    let root = keep
        .clone()
        .unwrap_or_else(|| tmp.as_ref().unwrap().path().to_path_buf());
    let data = root.join("data");
    println!("{}", seed(&data));
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data.clone()),
        progress_interval: Duration::from_millis(250),
        ..Options::default()
    })
    .await;
    let s = &server;
    let (_, list) = timed(s, Method::GET, "/api/datasets", None).await;
    let ds_of = |name: &str| -> String {
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["name"] == name)
            .unwrap()["dataset_id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let ds = ds_of("seed · 全部资源");
    assert!(!ds_of("seed · 角色").is_empty());
    let members = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "seed · 全部资源")
        .unwrap()["member_count"]
        .as_u64()
        .unwrap();
    println!("dataset members: {members}");

    // ① ② ⑧：冷缓存构建、全部命中的构建、数据库增长
    let before = db_used(&data);
    let (create1, compile1, b1) = timed_build(s, &ds, json!({"label": "cold"})).await;
    let after = db_used(&data);
    let r1 = &b1["runs"][0];
    println!(
        "\n① 新建构建（冻结 {} 个成员）{:.2} s；② 冷缓存编译 {:.1} s（stats {}）",
        b1["member_count"],
        create1.as_secs_f64(),
        compile1.as_secs_f64(),
        r1["stats"]
    );
    println!(
        "⑧ 一次构建使数据库增长 {:.1} MB（含编译任务的任务项；文件 {:.1} MB）",
        (after as f64 - before as f64) / 1e6,
        db_bytes(&data) as f64 / 1e6
    );
    let (create2, compile2, b2) = timed_build(s, &ds, json!({"label": "warm"})).await;
    println!(
        "① 新建构建 {:.2} s；② 全部命中 {:.1} s（cache_hits {}）",
        create2.as_secs_f64(),
        compile2.as_secs_f64(),
        b2["runs"][0]["stats"]["cache_hits"]
    );
    let after2 = db_used(&data);
    println!(
        "⑧ 第二次构建（全部命中）使数据库增长 {:.1} MB",
        (after2 as f64 - after as f64) / 1e6
    );
    // 清除已完成的任务记录之后（任务项被删除）的增长
    let (_, _) = timed(s, Method::DELETE, "/api/jobs/finished", None).await;
    let after_clear = db_used(&data);
    println!(
        "⑧ 清除已处理的任务记录后，两次构建合计增长 {:.1} MB",
        (after_clear as f64 - before as f64) / 1e6
    );

    let run1 = r1["run_id"].as_str().unwrap().to_string();
    let run2 = b2["runs"][0]["run_id"].as_str().unwrap().to_string();
    let b2_id = b2["build_id"].as_str().unwrap().to_string();
    let mut stats = Vec::new();
    // ③ 产物表首页与深页（按状态筛选）
    let outputs = format!("/api/runs/{run2}/outputs");
    stats.push(
        sample(
            "③ 产物表首页（limit 200）",
            Some(30),
            20,
            200,
            async || timed(s, Method::GET, &outputs, None).await.0,
        )
        .await,
    );
    let deep = cursor_after(s, &outputs, 90_000).await;
    let deep_path = format!("{outputs}?cursor={deep}");
    stats.push(
        sample(
            "③ 产物表深页（第 90 000 项起）",
            Some(30),
            20,
            200,
            async || timed(s, Method::GET, &deep_path, None).await.0,
        )
        .await,
    );
    let ok_path = format!("{outputs}?status=ok");
    stats.push(
        sample(
            "③ 产物表首页 status=ok",
            Some(30),
            20,
            200,
            async || timed(s, Method::GET, &ok_path, None).await.0,
        )
        .await,
    );
    let deep_ok = cursor_after(s, &ok_path, 50_000).await;
    let deep_ok_path = format!("{ok_path}&cursor={deep_ok}");
    stats.push(
        sample(
            "③ 产物表深页 status=ok（第 50 000 项起）",
            Some(30),
            20,
            200,
            async || timed(s, Method::GET, &deep_ok_path, None).await.0,
        )
        .await,
    );
    let skipped_path = format!("{outputs}?status=skipped");
    stats.push(
        sample(
            "③ 产物表首页 status=skipped",
            Some(30),
            20,
            200,
            async || timed(s, Method::GET, &skipped_path, None).await.0,
        )
        .await,
    );
    // ④ 预览 50 个样本（每次换一个种子，冷的样本）
    let target_id = b2["runs"][0]["target_id"].as_str().unwrap().to_string();
    let mut n = 0u64;
    stats.push(
        sample(
            "④ 预览 50 个样本（每次新种子）",
            Some(300),
            5,
            50,
            async || {
                n += 1;
                timed(
                    s,
                    Method::POST,
                    &format!("/api/datasets/{ds}/preview"),
                    Some(json!({"target_id": target_id, "seed": format!("s{n}")})),
                )
                .await
                .0
            },
        )
        .await,
    );
    stats.push(
        sample(
            "④ 预览 50 个样本（同一种子，命中缓存）",
            None,
            5,
            50,
            async || {
                timed(
                    s,
                    Method::POST,
                    &format!("/api/datasets/{ds}/preview"),
                    Some(json!({"target_id": target_id})),
                )
                .await
                .0
            },
        )
        .await,
    );
    // ⑤ 漏斗
    stats.push(
        sample("⑤ 10 万成员的漏斗", Some(200), 5, 50, async || {
            timed(s, Method::GET, &format!("/api/datasets/{ds}/funnel"), None)
                .await
                .0
        })
        .await,
    );
    // ⑥ 两次 10 万成员构建的对比。第一次请求归并两边并缓存结果（§2.2），之后的摘要与列表页从缓存得出：先各计一次
    // 没有缓存时的耗时（摘要；反过来的一对的列表，由列表请求自己归并）
    let compare = format!("/api/builds/{b2_id}/compare");
    let b1_id = b1["build_id"].as_str().unwrap().to_string();
    let (cold_summary, _) = timed(s, Method::GET, &compare, None).await;
    let (cold_members, _) = timed(
        s,
        Method::GET,
        &format!("/api/builds/{b1_id}/compare/members?against={b2_id}"),
        None,
    )
    .await;
    let (cold_outputs, _) = timed(
        s,
        Method::GET,
        &format!("/api/runs/{run1}/compare?against={run2}"),
        None,
    )
    .await;
    println!(
        "\n⑥ 没有缓存时：对比摘要 {:.1} ms；成员变化列表首页 {:.1} ms；产物变化列表首页 {:.1} ms",
        cold_summary.as_secs_f64() * 1000.0,
        cold_members.as_secs_f64() * 1000.0,
        cold_outputs.as_secs_f64() * 1000.0
    );
    stats.push(
        sample("⑥ 对比摘要", Some(1000), 2, 20, async || {
            timed(s, Method::GET, &compare, None).await.0
        })
        .await,
    );
    let members_path = format!("/api/builds/{b2_id}/compare/members");
    stats.push(
        sample(
            "⑥ 成员变化列表首页（没有变化：扫到末尾）",
            Some(50),
            5,
            50,
            async || timed(s, Method::GET, &members_path, None).await.0,
        )
        .await,
    );
    let changes_path = format!("/api/runs/{run2}/compare?against={run1}");
    stats.push(
        sample(
            "⑥ 产物变化列表首页（没有变化：扫到末尾）",
            Some(50),
            5,
            50,
            async || timed(s, Method::GET, &changes_path, None).await.0,
        )
        .await,
    );
    print("B11 ③–⑥（release，loopback HTTP）", &stats);

    // ⑦ 导出 1 万张图：服务器目录与 zip 流，与 cp -r 同一量级
    let kb: usize = std::env::var("DESCRIT_PERF_M3_FILE_KB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100);
    let mut ids = Vec::new();
    let mut cursor = Value::Null;
    while ids.len() < 10_000 {
        let (_, page) = timed(
            s,
            Method::POST,
            "/api/assets/query",
            Some(json!({"filter": {"has_tags": true, "review_states": ["verified", "sampled"]}, "sort": "imported_asc", "limit": 500, "cursor": cursor})),
        )
        .await;
        ids.extend(
            page["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a["asset_id"].as_str().unwrap().to_string()),
        );
        cursor = page["next_cursor"].clone();
    }
    ids.truncate(10_000);
    let body: Vec<u8> = (0..kb * 1024).map(|i| (i * 31 % 251) as u8).collect();
    for id in &ids {
        let p = data.join(format!("cas/{}/{}/{id}", &id[..2], &id[2..4]));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, &body).unwrap();
    }
    let ten = dataset(s, "seed · 1 万", &ids).await;
    let p = b2["runs"][0]["profile_id"].as_str().unwrap().to_string();
    target(s, &ten, "booru", &p, json!({})).await;
    let (_, _, b10) = timed_build(s, &ten, json!({})).await;
    let run10 = b10["runs"][0]["run_id"].as_str().unwrap().to_string();
    let export_dir = data.join("exports/perf");
    let t = Instant::now();
    let (_, rec) = timed(
        s,
        Method::POST,
        &format!("/api/runs/{run10}/exports"),
        Some(json!({"path": export_dir.to_string_lossy()})),
    )
    .await;
    s.wait_job(rec["job_id"].as_str().unwrap()).await;
    let export_time = t.elapsed();
    let (files, bytes) = dir_bytes(&export_dir);
    let cp_dir = root.join("cp");
    let t = Instant::now();
    let st = std::process::Command::new("cp")
        .arg("-r")
        .arg(&export_dir)
        .arg(&cp_dir)
        .status()
        .unwrap();
    assert!(st.success());
    let cp_time = t.elapsed();
    // 落盘的复制（目录导出每一步写完时落盘，评审第 9 条）
    let cp_sync_dir = root.join("cp-sync");
    let t = Instant::now();
    let st = std::process::Command::new("cp")
        .arg("-r")
        .arg(&export_dir)
        .arg(&cp_sync_dir)
        .status()
        .unwrap();
    assert!(st.success());
    let synced = std::process::Command::new("sync")
        .arg("-f")
        .arg(&cp_sync_dir)
        .status()
        .is_ok_and(|s| s.success());
    if !synced {
        assert!(
            std::process::Command::new("sync")
                .status()
                .unwrap()
                .success()
        );
    }
    let cp_sync_time = t.elapsed();
    let t = Instant::now();
    let mut res = s
        .req(Method::GET, &format!("/api/runs/{run10}/export.zip"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let mut zip_bytes = 0usize;
    while let Some(chunk) = res.chunk().await.unwrap() {
        zip_bytes += chunk.len();
    }
    let zip_time = t.elapsed();
    let mbps = |b: u64, d: Duration| b as f64 / 1e6 / d.as_secs_f64();
    println!(
        "\n⑦ 导出 {files} 个文件（{:.0} MB）：服务器目录 {:.1} s（{:.0} MB/s，含落盘）；cp -r {:.1} s（{:.0} MB/s）；cp -r && sync {:.1} s（{:.0} MB/s）；zip 流 {:.1} s（{:.0} MB/s，{} 字节）",
        bytes as f64 / 1e6,
        export_time.as_secs_f64(),
        mbps(bytes, export_time),
        cp_time.as_secs_f64(),
        mbps(bytes, cp_time),
        cp_sync_time.as_secs_f64(),
        mbps(bytes, cp_sync_time),
        zip_time.as_secs_f64(),
        mbps(zip_bytes as u64, zip_time),
        zip_bytes
    );
    std::fs::remove_dir_all(&cp_dir).unwrap();
    std::fs::remove_dir_all(&cp_sync_dir).unwrap();
    std::fs::remove_dir_all(&export_dir).unwrap();

    // ② 强制重编译、缓存中已有这些指纹（联调发现：替换被引用的缓存行时外键检查扫描整张产物表，§10）：要求同冷缓存
    let (_, forced, bf) = timed_build(s, &ds, json!({"label": "forced", "force": true})).await;
    println!(
        "\n② 强制重编译（缓存已有）{:.1} s（stats {}）",
        forced.as_secs_f64(),
        bf["runs"][0]["stats"]
    );
    assert_eq!(bf["runs"][0]["stats"]["cache_hits"], 0, "强制时不读缓存");
    // 删除这次构建：保留的库与之前一样（两次 10 万成员的构建），启动检查的测量可比
    let (st, _) = s
        .req(
            Method::DELETE,
            &format!("/api/builds/{}", bf["build_id"].as_str().unwrap()),
        )
        .send()
        .await
        .map(|r| (r.status(), ()))
        .unwrap();
    assert_eq!(st, StatusCode::NO_CONTENT);
    if !cfg!(debug_assertions) {
        assert!(forced < Duration::from_secs(60), "② 强制重编译 {forced:?}");
    }

    server.stop().await;
    assert_counts_consistent(&data);
    if let Some(k) = &keep {
        println!("\n数据保留在 {}（启动检查见文件开头的说明）", k.display());
    }
    for st in &stats {
        if let Some(l) = st.limit
            && !cfg!(debug_assertions)
        {
            assert!(st.p95 < l, "{}: p95 {:?}", st.name, st.p95);
        }
    }
}
